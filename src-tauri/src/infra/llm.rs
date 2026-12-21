use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::infra::http::{brief_http_error, USER_AGENT};

/// 连接超时（比整体超时短，避免连不上时干等）。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// 一次生成请求。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LlmRequest {
    /// 系统段。
    pub system: String,
    /// 用户段：四段提示词拼成的完整提示词。
    pub user: String,
    /// 模型名。
    pub model: String,
    /// 采样温度。
    pub temperature: f64,
    /// 单次生成的最大 token 数（成本闸门的第一道）。
    pub max_tokens: i64,
}

/// 增量回调：每收到一块正文就被调一次。
///
/// **用 `Arc` 而不是裸闭包引用**：回调要跨 `await` 存活，
/// 而 `Send + Sync` 的要求也让 `Arc<dyn Fn(&str) + Send + Sync>` 最省事。
pub type ChunkSink = Arc<dyn Fn(&str) + Send + Sync>;

/// 文本生成器。
///
/// **做成 trait 而不是直接调 HTTP**：领域层与命令层要能在单测里塞一个
/// 假的生成器（不联网、不依赖真实模型），整条链路照样跑通。
///
/// **不用 `async_trait`**：那要加一个依赖。返回 `Pin<Box<dyn Future>>`
/// 就能保持 dyn-safe，且不引入新依赖。
pub trait TextGenerator: Send + Sync {
    /// 生成正文。`on_chunk` 每收到一块正文就被调一次（用于流式展示）。
    fn generate(
        &self,
        req: LlmRequest,
        on_chunk: ChunkSink,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>>;
}

/// OpenAI 兼容端点的流式客户端。
///
/// **只支持 `/v1/chat/completions` 这一种形态**：本项目用的是本地
/// Ollama 的 OpenAI 兼容层，别的形态（SSE 的 `event:` 行、
/// 非流式的 `choices[0].message`）一律不认——认了也用不上。
pub struct OpenAiCompatClient {
    /// 基地址，形如 `http://192.168.18.14:11434/v1`。
    base_url: String,
    /// API Key。**`None` 表示不带头**（本地模型通常不需要）。
    api_key: Option<String>,
    /// HTTP 客户端。
    client: reqwest::Client,
}

impl OpenAiCompatClient {
    /// 建一个客户端。
    ///
    /// `timeout_secs` 是**整篇生成**的超时，不是单次请求的超时：
    /// 一篇 1200-2000 字的长文实测要 125 秒，默认给 300 秒（约 2.4 倍余量）。
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        timeout_secs: u64,
    ) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(timeout_secs))
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(|e| {
                // 英文原文只进日志，不进用户可见文案。
                tracing::warn!(error = %e, "创建模型客户端失败");
                "创建模型客户端失败: 无法初始化网络组件".to_string()
            })?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            client,
        })
    }

    /// 拼请求体。
    ///
    /// `suppress_reasoning` 为真时带 `"reasoning_effort": "none"`——
    /// 这是**唯一实测有效**的关推理开关：`think: false` 与
    /// `reasoning_format: "none"` 都被服务端**静默忽略**
    /// （实测见计划开头「开工前必须知道的十条」第 1 条）。
    pub fn request_body(&self, req: &LlmRequest, suppress_reasoning: bool) -> serde_json::Value {
        let mut body = serde_json::json!({
            "model": req.model,
            "messages": [
                {"role": "system", "content": req.system},
                {"role": "user", "content": req.user},
            ],
            "temperature": req.temperature,
            "max_tokens": req.max_tokens,
            "stream": true,
        });
        if suppress_reasoning {
            body["reasoning_effort"] = serde_json::json!("none");
        }
        body
    }

    /// 发一次请求。**不检查状态码**——状态码由调用方判断。
    async fn post(&self, body: &serde_json::Value) -> Result<reqwest::Response, String> {
        let mut req = self
            .client
            .post(format!("{}/chat/completions", self.base_url))
            .json(body);
        if let Some(key) = &self.api_key {
            let key = key.trim();
            if !key.is_empty() {
                req = req.bearer_auth(key);
            }
        }
        req.send().await.map_err(|e| brief_http_error(&e))
    }

    /// 发起一次流式生成，返回**拼好的完整正文**。
    ///
    /// **每收到一块正文就调一次 `on_chunk`**——创作台靠它边生成边显示。
    pub async fn stream(&self, req: &LlmRequest, on_chunk: ChunkSink) -> Result<String, String> {
        let body = self.request_body(req, true);
        let first = self.post(&body).await?;
        let resp = if first.status().as_u16() == 400 {
            // **服务端不认 `reasoning_effort` 这个字段**：去掉它再试一次。
            // 不重试的话整个生成直接失败，而用户什么都没配错——
            // 换一家 OpenAI 兼容服务就彻底用不了。
            //
            // **注意代价**：去掉之后推理会回来（实测慢 23 倍），
            // 所以这里必须留一条日志，别让它变成「悄悄变慢」。
            tracing::warn!("模型服务不接受 reasoning_effort，去掉后重试一次");
            let body = self.request_body(req, false);
            self.post(&body).await?
        } else {
            first
        };

        let status = resp.status();
        if !status.is_success() {
            // 原始响应体**只进日志**：它是服务端自己的英文报错，
            // 漏给用户既看不懂也不是我们的问题。
            //
            // **只留摘要**：响应体可能几十万字，原样写进日志
            // 一次失败就能把日志文件撑爆（终审 P2-16）。
            //
            // **内存里仍是完整的响应体**：截断只发生在**写日志那一步**——
            // 读的时候还是整段读进来的。
            let detail = resp.text().await.unwrap_or_default();
            let summary = log_summary(&detail);
            // **两个字段不是一个口径**：`body` 是**摘要**（最多 `LOG_SUMMARY_CHARS` 个字），
            // `body_chars` 是**截之前**原响应体的字数（可能几十万）——
            // 看日志的人别把 `body_chars` 当成 `body` 的长度。
            tracing::warn!(
                status = status.as_u16(),
                body = %summary,
                body_chars = detail.chars().count(),
                "模型服务返回错误"
            );
            // **给用户一句能照着改的中文**，不是光一个状态码（终审 P2-15）。
            return Err(error_message(status.as_u16()));
        }

        let mut resp = resp;
        let mut text = String::new();
        // **按字节累积，不按字符累积**：一个汉字是 3 个 UTF-8 字节，
        // 被分片边界切成两半时，半个汉字单独解码会变成 U+FFFD 这个替换字符，
        // 而那个替换字符会永久留在正文里。
        //
        // UTF-8 的多字节序列里不会出现 `0x0A`，所以按 `b'\n'` 切出来的
        // 每一行一定落在字符边界上——切完再解码就是安全的。
        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| brief_http_error(&e))? {
            buf.extend_from_slice(&chunk);
            // **按行切**：SSE 的事件以换行分隔，一行可能同时带来半块正文。
            while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buf.drain(..pos + 1).collect();
                let line = String::from_utf8_lossy(&line);
                if handle_sse_line(&line, &mut text, &on_chunk) {
                    return Ok(text);
                }
            }
        }
        // 最后一行可能没有换行符（服务端直接断流）。
        if !buf.is_empty() {
            let line = String::from_utf8_lossy(&buf);
            if !line.trim().is_empty() {
                handle_sse_line(&line, &mut text, &on_chunk);
            }
        }
        Ok(text)
    }
}

impl TextGenerator for OpenAiCompatClient {
    fn generate(
        &self,
        req: LlmRequest,
        on_chunk: ChunkSink,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
        Box::pin(async move { self.stream(&req, on_chunk).await })
    }
}

/// **日志里响应体的摘要长度上限**。
///
/// **为什么要截断**：错误响应体可能**几十万字**（服务端把整篇报错页
/// 塞了回来）。原样写进日志，一次失败就能把日志文件撑爆——
/// 而出事时人要看的恰恰是日志。
const LOG_SUMMARY_CHARS: usize = 200;

/// 把响应体截成一段**日志摘要**。
///
/// **上限含省略号本身**：摘要最多 `LOG_SUMMARY_CHARS` 个字符。
/// 先截 `LOG_SUMMARY_CHARS - 1` 个字再补 `…`——
/// 不然「截满 + 省略号」会**多出一个**字，超出自己定的上限，
/// 那条按 `LOG_SUMMARY_CHARS` 卡上限的断言就会**红**。
///
/// **截断要留个记号**（`…`）：不然看日志的人会以为那就是全部。
///
/// **只在本模块里用**：不写 `pub`/`pub(crate)`，
/// crate 里的别的模块也用不到它——免得随手把 crate 的 API 面撑大。
fn log_summary(body: &str) -> String {
    let total = body.chars().count();
    if total <= LOG_SUMMARY_CHARS {
        return body.to_string();
    }
    let mut out: String = body.chars().take(LOG_SUMMARY_CHARS - 1).collect();
    out.push('…');
    out
}

/// **按状态码给一句能照着改的中文文案**。
///
/// **为什么按状态码分**：同一个「模型服务报错」，
/// 用户要改的东西完全不同——401 是密钥、404 是模型名或地址、
/// 429 是额度、5xx 是服务方自己的事。一句「状态码 401」把人挡在门外。
///
/// **402 单列**：one-api/new-api、DeepSeek 这类网关在**余额不足**时
/// 返回 402——它**不是** 5xx；也有网关用 429 报同一件事，
/// 所以 402 与 429 都要单列。
/// 落进兜底分支的话，用户会被引去改模型名和接口地址，
/// 而真实原因是**服务方的账务**——照着改到天荒地老也改不对。
///
/// **英文原文只进日志**，不进这里。
///
/// **只在本模块里用**：不写 `pub`/`pub(crate)`。
fn error_message(status: u16) -> String {
    match status {
        400 => "模型服务拒绝了这次请求，请检查模型名与参数配置".to_string(),
        401 => "模型服务的密钥不对，请检查设置里的密钥".to_string(),
        402 => "模型服务的余额不足，请到模型服务方充值后重试".to_string(),
        403 => "模型服务拒绝了这次访问，请检查密钥的权限".to_string(),
        404 => "模型服务找不到这个模型或地址，请检查模型名与接口地址".to_string(),
        408 => "模型服务等得太久，请稍后再试".to_string(),
        413 => "提交给模型服务的内容太长了，请减少内容后重试".to_string(),
        422 => "模型服务认为参数不合法，请检查请求参数".to_string(),
        429 => "模型服务的调用额度用完了，请稍后再试，或到模型服务方查看额度".to_string(),
        500..=599 => "模型服务出了故障，请稍后再试".to_string(),
        _ => "模型服务返回了意外的结果，请检查模型名与接口地址".to_string(),
    }
}

/// 处理一行 SSE 数据。
///
/// 返回 `true` 表示流已结束（收到 `[DONE]`）。
///
/// **只取 `delta.content`**：`delta.reasoning` 是推理增量，
/// **一个字都不许进正文**，也不许显示给用户
/// （见「提示词铁律 #4」，实测见计划开头第 2 条）。
///
/// **一行解析不了就跳过这一行**，不该中断整条流：
/// 服务端偶尔会发心跳行、注释行、非 JSON 的事件行。
pub fn handle_sse_line(line: &str, text: &mut String, on_chunk: &ChunkSink) -> bool {
    let line = line.trim();
    if line.is_empty() || line.starts_with(':') {
        return false;
    }
    let Some(payload) = line.strip_prefix("data:") else {
        // 不是 `data:` 行（事件名、注释等）——不认，跳过。
        return false;
    };
    let payload = payload.trim();
    if payload == "[DONE]" {
        return true;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
        // **不是失败**：SSE 流里混着事件名、注释等非 `data:` 行，
        // 解析不了就跳过——这是**例行事件**，用 `info!` 不用 `warn!`。
        tracing::info!(payload, "跳过无法解析的 SSE 分片");
        return false;
    };
    let Some(choices) = value.get("choices").and_then(|c| c.as_array()) else {
        return false;
    };
    for choice in choices {
        let Some(delta) = choice.get("delta") else {
            continue;
        };
        // **只读 `content`**。`delta.reasoning`（推理增量）在这里被**完全忽略**——
        // 读了它就等于把推理混进正文。
        let Some(content) = delta.get("content").and_then(|c| c.as_str()) else {
            continue;
        };
        if content.is_empty() {
            continue;
        }
        text.push_str(content);
        on_chunk(content);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    fn request() -> LlmRequest {
        LlmRequest {
            system: "系统段".into(),
            user: "用户段".into(),
            model: "qwen3:14b".into(),
            temperature: 0.7,
            max_tokens: 4096,
        }
    }

    fn client() -> OpenAiCompatClient {
        OpenAiCompatClient::new("http://127.0.0.1:1/v1", None, 5).expect("建客户端")
    }

    /// 收增量回调的收集器。
    fn sink() -> (Arc<Mutex<Vec<String>>>, ChunkSink) {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let s = seen.clone();
        let cb: ChunkSink = Arc::new(move |part: &str| {
            s.lock().expect("锁增量").push(part.to_string());
        });
        (seen, cb)
    }

    /// 关推理的开关必须是 `reasoning_effort: "none"`。
    #[test]
    fn the_request_body_carries_reasoning_effort_none() {
        let body = client().request_body(&request(), true);
        assert_eq!(body["reasoning_effort"], serde_json::json!("none"));
    }

    /// **`think` 字段不许出现**。
    ///
    /// 实测 `think: false` 被服务端**静默忽略**（推理字数不降、耗时不变）。
    /// 谁「顺手」把 `think` 加回来，谁就把生成速度打回 1/23。
    /// 这条断言把那个开关钉死在 `reasoning_effort` 上。
    #[test]
    fn the_request_body_never_carries_a_think_field() {
        let body = client().request_body(&request(), true);
        assert!(
            body.get("think").is_none(),
            "think 字段实测无效，不许出现在请求体里，实际: {body}"
        );
    }

    #[test]
    fn the_request_body_is_a_streaming_chat_completion() {
        let body = client().request_body(&request(), true);
        assert_eq!(body["model"], serde_json::json!("qwen3:14b"));
        assert_eq!(body["stream"], serde_json::json!(true));
        assert_eq!(body["max_tokens"], serde_json::json!(4096));
        assert_eq!(body["temperature"], serde_json::json!(0.7));
        let messages = body["messages"].as_array().expect("messages 应是数组");
        assert_eq!(messages.len(), 2, "应有一段系统、一段用户，实际: {messages:?}");
        assert_eq!(messages[0]["role"], serde_json::json!("system"));
        assert_eq!(messages[0]["content"], serde_json::json!("系统段"));
        assert_eq!(messages[1]["role"], serde_json::json!("user"));
        assert_eq!(messages[1]["content"], serde_json::json!("用户段"));
    }

    /// 不抑制推理时**不该**带这个字段（400 重试走这条路）。
    #[test]
    fn the_request_body_can_omit_reasoning_effort() {
        let body = client().request_body(&request(), false);
        assert!(
            body.get("reasoning_effort").is_none(),
            "不抑制推理时不该带该字段，实际: {body}"
        );
    }

    /// **推理增量一个字都不许进正文**。
    ///
    /// 这是「提示词铁律 #4」：SSE 分片里 `delta.reasoning` 与
    /// `delta.content` 是**两个并列字段**，前者是推理、后者才是正文。
    /// 把它当正文拼进去，用户看到的就是一堆自言自语。
    #[test]
    fn reasoning_chunks_never_reach_the_text() {
        let (seen, cb) = sink();
        let mut text = String::new();
        let line = r#"data: {"choices":[{"delta":{"reasoning":"让我想想，幂等是指"}}]}"#;
        assert!(!handle_sse_line(line, &mut text, &cb));
        assert_eq!(text, "", "推理增量不许进正文，实际: {text}");
        assert!(
            seen.lock().expect("锁增量").is_empty(),
            "推理增量不许回调给界面"
        );
    }

    /// 正文增量既进正文，也回调给界面。
    #[test]
    fn content_chunks_reach_both_the_text_and_the_callback() {
        let (seen, cb) = sink();
        let mut text = String::new();
        let line = r#"data: {"choices":[{"delta":{"content":"幂等是指"}}]}"#;
        assert!(!handle_sse_line(line, &mut text, &cb));
        assert_eq!(text, "幂等是指");
        assert_eq!(seen.lock().expect("锁增量").clone(), vec!["幂等是指".to_string()]);
    }

    /// 同一块里既有推理又有正文时，**只取正文**。
    #[test]
    fn a_chunk_with_both_reasoning_and_content_keeps_only_the_content() {
        let (_seen, cb) = sink();
        let mut text = String::new();
        let line = r#"data: {"choices":[{"delta":{"reasoning":"思考中","content":"答案"}}]}"#;
        handle_sse_line(line, &mut text, &cb);
        assert_eq!(text, "答案", "实际: {text}");
    }

    /// `[DONE]` 表示流结束。
    #[test]
    fn the_done_marker_ends_the_stream() {
        let (_seen, cb) = sink();
        let mut text = String::new();
        assert!(handle_sse_line("data: [DONE]", &mut text, &cb));
    }

    /// 空行、注释行、非 `data:` 行都**不该**报错，也**不该**产出内容。
    #[test]
    fn non_data_lines_are_ignored() {
        let (seen, cb) = sink();
        let mut text = String::new();
        for line in ["", "   ", ": ping", "event: message", "id: 42"] {
            assert!(!handle_sse_line(line, &mut text, &cb));
        }
        assert_eq!(text, "");
        assert!(seen.lock().expect("锁增量").is_empty());
    }

    /// 坏 JSON **跳过这一行**就完了，不该把整条流打断。
    #[test]
    fn a_malformed_chunk_is_skipped() {
        let (_seen, cb) = sink();
        let mut text = String::new();
        assert!(!handle_sse_line("data: {不是 JSON", &mut text, &cb));
        assert!(!handle_sse_line("data: {}", &mut text, &cb));
        assert_eq!(text, "");
    }

    /// 一行里多个 choice 时**都要取**。
    #[test]
    fn every_choice_in_a_chunk_is_read() {
        let (_seen, cb) = sink();
        let mut text = String::new();
        let line = r#"data: {"choices":[{"delta":{"content":"甲"}},{"delta":{"content":"乙"}}]}"#;
        handle_sse_line(line, &mut text, &cb);
        assert_eq!(text, "甲乙");
    }

    /// 空正文分片不产出内容（只推一个空串会让界面闪一下）。
    #[test]
    fn an_empty_content_chunk_produces_nothing() {
        let (seen, cb) = sink();
        let mut text = String::new();
        let line = r#"data: {"choices":[{"delta":{"content":""}}]}"#;
        handle_sse_line(line, &mut text, &cb);
        assert_eq!(text, "");
        assert!(seen.lock().expect("锁增量").is_empty());
    }

    /// **按状态码给一句能照着改的中文文案**。
    ///
    /// **为什么要这条**：用户看到「模型服务返回状态码 401」时
    /// **不知道该改什么**——改密钥？改模型名？改地址？
    /// 一句「状态码」把人挡在门外。
    ///
    /// **关键词要互斥**：每条文案各带一个**只有它自己**有的词——
    /// 不然把 404 的文案换成 403 的，断言照样绿，
    /// 「按状态码分流」就成了一句空话。
    ///
    /// **改文案前先看这里**：关键词是**为断言独占**而挑的。
    /// 给某条文案加上别人的关键词，测试会红，
    /// 而报错信息指向的是「混进去的那条」——容易改错地方。
    #[test]
    fn the_error_message_tells_the_user_what_to_check() {
        /// 每条文案一个**独占**的关键词。
        const CASES: [(u16, &str); 11] = [
            (400, "参数配置"),
            (401, "设置里的密钥"),
            (402, "余额"),
            (403, "权限"),
            (404, "找不到"),
            (408, "等得太久"),
            (413, "太长了"),
            (422, "参数不合法"),
            (429, "额度"),
            (503, "出了故障"),
            (418, "意外的结果"),
        ];
        for (code, keyword) in CASES {
            let msg = error_message(code);
            assert!(
                msg.contains(keyword),
                "{code} 的文案要说清是「{keyword}」的事: {msg}"
            );
            // **别人的关键词不许出现在这条里**：
            // 不然换个分支也照样过，分流就白做了。
            for (other_code, other_keyword) in CASES {
                if other_code == code {
                    continue;
                }
                assert!(
                    !msg.contains(other_keyword),
                    "{code} 的文案里混进了 {other_code} 的关键词「{other_keyword}」: {msg}"
                );
            }
        }
    }

    /// **文案里不许出现英文原文**。
    ///
    /// **为什么要这条**：服务端返回的英文报错**只该进日志**——
    /// 漏到界面上既看不懂也不是我们的问题。
    ///
    /// **不许是空串**：空串里没有英文，断言照样过——
    /// 那等于「报错什么都不说」。
    ///
    /// **兜底那一支也要过**：418 落在 `_` 分支上，
    /// 而那一支最容易被人写成一句英文。
    #[test]
    fn the_error_message_is_chinese_only() {
        for code in [400, 401, 402, 403, 404, 408, 413, 418, 422, 429, 500, 502, 503, 504] {
            let msg = error_message(code);
            assert!(!msg.is_empty(), "{code} 的文案不许是空串");
            assert!(
                !msg.chars().any(|c| c.is_ascii_alphabetic()),
                "{code} 的文案里有英文: {msg}"
            );
        }
    }

    /// **日志只留前 N 个字符**——响应体可能有几十万字。
    ///
    /// **边界也要钉**：正好到上限的**一个字都不许动**，
    /// 超一个字的才截——这两条分支不测，
    /// 有人把 `<=` 写成 `<`，测试照样绿。
    #[test]
    fn the_log_summary_is_truncated() {
        // 正好到上限：原样返回，一个字都不动。
        let exact = "x".repeat(LOG_SUMMARY_CHARS);
        assert_eq!(log_summary(&exact), exact, "正好到上限的正文不该动");
        // 超一个字符：截到上限（上限含省略号本身）。
        let over = "x".repeat(LOG_SUMMARY_CHARS + 1);
        let summary = log_summary(&over);
        assert_eq!(
            summary.chars().count(),
            LOG_SUMMARY_CHARS,
            "超限的正文要截到上限（含省略号）"
        );
        assert!(summary.ends_with('…'), "截断要留个记号: {summary}");
        // 空串：空还是空。
        assert_eq!(log_summary(""), "", "空串别变成省略号");
        // 汉字按**字**算，不是按**字节**算。
        let zh = "字".repeat(300);
        assert_eq!(
            log_summary(&zh).chars().count(),
            LOG_SUMMARY_CHARS,
            "要按字算不是按字节算"
        );
        // 长正文：摘要不许超上限。
        let long = "x".repeat(10_000);
        let summary = log_summary(&long);
        assert!(
            summary.chars().count() <= LOG_SUMMARY_CHARS,
            "摘要不许超过 {} 个字符，实际 {}",
            LOG_SUMMARY_CHARS,
            summary.chars().count()
        );
        assert!(summary.contains("…"), "截断要留个记号: {summary}");
    }
}