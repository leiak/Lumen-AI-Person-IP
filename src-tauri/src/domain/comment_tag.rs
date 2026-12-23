//! 评论打标：拼提示词、从模型输出里抠 JSON、把标签值映射成库里的取值。
//!
//! **模型客户端只有流式一种形态**（`infra/llm.rs` 的 `TextGenerator`），
//! 没有「让模型直接吐 JSON」的开关——所以这里拿到的是**一整段文本**，
//! **自己从里面抠出 JSON 数组**。
//!
//! **标签值映射**：情感倾向在库里是英文（`positive` / `neutral` / …），
//! 提示词里给的是中文（模型照中文标签给更准），回来要**映射**成英文；
//! 用户意图与话题类型在库里**本来就是中文**，回来直接用。
//!
//! **模型给的标签值不合法 → 那一组落成「没定」**（那一列保持原样）。
//! **模型给的 id 不在这一批里 → 丢掉**（写回去就是给别人的评论贴错标签）。

use std::sync::{Arc, Mutex};

use serde::Deserialize;

use crate::domain::comment::TagAssignment;
use crate::infra::llm::{ChunkSink, LlmRequest, TextGenerator};
use crate::models::Comment;

/// 一次打多少条。
///
/// **为什么是 30**：再多则提示词太长、一次生成的 token 成本高。
pub const BATCH_SIZE: usize = 30;

/// 单次生成的最大 token 数。
pub const MAX_TOKENS: i64 = 2048;

/// 拼提示词。
///
/// **把三组标签的合法取值原样写进提示词**：模型照着给才不会跑偏。
/// **情感倾向给中文**（模型照中文标签给更准），回来再映射成库里的英文。
pub fn build_request(
    comments: &[Comment],
    model: &str,
    temperature: f64,
    max_tokens: i64,
) -> LlmRequest {
    let body = comments
        .iter()
        .map(|c| format!("{}: {}", c.id, c.content))
        .collect::<Vec<_>>()
        .join("\n");
    let user = format!(
        "给下面 {} 条评论各打三组标签。\n\
         情感倾向只能是：正面、负面、中性、提问。\n\
         用户意图只能是：求更新、质疑、纠错、催更、无。\n\
         话题类型只能是：选题、深度、观点、干货、标题。\n\
         只输出一个 JSON 数组，每个元素形如 {{\"id\": 评论id, \"sentiment\": \"正面\", \"intent\": \"无\", \"topic\": \"干货\"}}，不要输出别的。\n\
         评论如下：\n{}",
        comments.len(),
        body
    );
    LlmRequest {
        system: "你是评论分类助手，只输出 JSON，不要解释。".to_string(),
        user,
        model: model.to_string(),
        temperature,
        max_tokens,
    }
}

/// 从模型输出里抠出 JSON 数组的文本。
///
/// **模型常在 JSON 外面套一层 ``` 围栏**，还爱加一句「好的，这是结果：」。
/// 所以这里先去掉围栏，再取**第一个 `[` 到最后一个 `]`** 之间那一段。
pub fn extract_json_array(raw: &str) -> Option<String> {
    let text = strip_fence(raw);
    let start = text.find('[')?;
    let end = text.rfind(']')?;
    if end <= start {
        return None;
    }
    Some(text[start..=end].to_string())
}

/// 去掉 ``` 围栏。
///
/// **连语言名与首尾空白一起剥掉**：```json\n[...]\n``` → `[...]`。
///
/// **只有一个 ``` 时，去掉首尾空白后整段返回**——模型只吐半个围栏是很常见的输出，
/// 那时**不能去切**（`first == last` 时切出来的区间起止颠倒，**会 panic**）。
fn strip_fence(text: &str) -> &str {
    let trimmed = text.trim();
    let Some(first) = trimmed.find("```") else {
        return trimmed;
    };
    let Some(last) = trimmed.rfind("```") else {
        return trimmed;
    };
    if last <= first {
        return trimmed;
    }
    let inner = &trimmed[first + 3..last];
    // 围栏后面可能跟着语言名（```json / ```JSON）。
    let inner = inner.trim_start();
    match inner.find('\n') {
        Some(i) => inner[i..].trim(),
        None => inner.trim(),
    }
}

/// 模型给的一条标签（原始形状）。
#[derive(Debug, Deserialize)]
struct RawTag {
    /// 评论 id。
    id: i64,
    /// 情感倾向（中文或英文）。
    #[serde(default)]
    sentiment: Option<String>,
    /// 用户意图。
    #[serde(default)]
    intent: Option<String>,
    /// 话题类型。
    #[serde(default)]
    topic: Option<String>,
}

/// 把模型的 JSON 变成标签赋值。
///
/// **只认在这一批里的 id**：模型把 id 写错（比如把 12 写成 1）时，
/// 那个 id 可能属于**另一条发布记录**的评论——
/// 写回去就是给别人的评论贴错标签。
///
/// **全被丢掉时返回空列表（不是错误）**——调用方要靠**写入条数**
/// 告诉用户「这一批一条都没打上」，而不是把它当成失败。
pub fn parse_assignments(json: &str, valid_ids: &[i64]) -> Result<Vec<TagAssignment>, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|_| "模型返回的内容不是合法的 JSON".to_string())?;
    let Some(arr) = value.as_array() else {
        return Err("模型返回的内容不是一个数组".to_string());
    };
    let mut out = Vec::new();
    for item in arr {
        // **形状不对的那条直接跳过**，别把整批的结果弄丢。
        let Ok(raw) = serde_json::from_value::<RawTag>(item.clone()) else {
            continue;
        };
        if !valid_ids.contains(&raw.id) {
            continue;
        }
        out.push(TagAssignment {
            comment_id: raw.id,
            sentiment: map_sentiment(raw.sentiment.as_deref()),
            intent: map_intent(raw.intent.as_deref()),
            topic: map_topic(raw.topic.as_deref()),
        });
    }
    Ok(out)
}

/// 情感倾向：模型给中文（也有直接给英文的），映射成库里的取值。
///
/// **英文大小写不敏感**——模型回 `Positive` 与回 `positive` 是一个意思。
///
/// **映射不到就落成「没定」**——那一列保持原样，
/// 不用坏值去撞数据库的 CHECK 约束。
fn map_sentiment(value: Option<&str>) -> Option<String> {
    let v = value?.trim();
    if v.is_empty() {
        return None;
    }
    // **英文大小写不敏感**：模型回 `Positive` 与 `positive` 是一个意思。
    // **中文不受影响**——`to_ascii_lowercase` 只动 ASCII 字母。
    let lower = v.to_ascii_lowercase();
    let mapped = match lower.as_str() {
        "正面" | "积极" | "正向" | "好评" | "正面情绪" | "positive" => "positive",
        "负面" | "消极" | "负向" | "差评" | "负面评价" | "negative" => "negative",
        "中性" | "中立" | "neutral" => "neutral",
        "提问" | "疑问" | "question" => "question",
        _ => return None,
    };
    Some(mapped.to_string())
}

/// 用户意图：库里**本来就是中文**，映射只做同义词的归一。
fn map_intent(value: Option<&str>) -> Option<String> {
    let v = value?.trim();
    if v.is_empty() {
        return None;
    }
    let mapped = match v {
        "求更新" | "求更" | "更新" => "求更新",
        "质疑" | "怀疑" | "疑问" => "质疑",
        "纠错" | "纠正" | "更正" => "纠错",
        "催更" | "催稿" | "催更新" => "催更",
        "无" | "没有" | "无意图" | "none" => "无",
        _ => return None,
    };
    Some(mapped.to_string())
}

/// 话题类型：库里**本来就是中文**，映射只做同义词的归一。
fn map_topic(value: Option<&str>) -> Option<String> {
    let v = value?.trim();
    if v.is_empty() {
        return None;
    }
    let mapped = match v {
        "选题" | "选题类" => "选题",
        "深度" | "深度类" | "深度分析" => "深度",
        "观点" | "观点类" => "观点",
        "干货" | "干货类" | "实用" => "干货",
        "标题" | "标题类" | "标题党" => "标题",
        _ => return None,
    };
    Some(mapped.to_string())
}

/// 给一批评论打标。
///
/// **流式客户端给回的是一整段文本**：这里不需要增量展示，
/// 拼起来最后取 JSON 就行。
pub async fn tag(
    generator: &dyn TextGenerator,
    comments: &[Comment],
    model: &str,
    temperature: f64,
    max_tokens: i64,
) -> Result<Vec<TagAssignment>, String> {
    if comments.is_empty() {
        return Ok(Vec::new());
    }
    let req = build_request(comments, model, temperature, max_tokens);

    // **块与返回值都留着**：返回值是整段文本，
    // 但万一某个生成器只往回调里写，返回值是空的——那时用回调里攒的。
    let buffer: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let sink_buffer = Arc::clone(&buffer);
    let sink: ChunkSink = Arc::new(move |chunk: &str| {
        if let Ok(mut b) = sink_buffer.lock() {
            b.push_str(chunk);
        }
    });

    let returned = generator.generate(req, sink).await?;
    let text = {
        let accumulated = buffer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if returned.trim().is_empty() {
            accumulated
        } else {
            returned
        }
    };

    let json = extract_json_array(&text).ok_or("模型没有返回可解析的结果".to_string())?;
    let valid_ids: Vec<i64> = comments.iter().map(|c| c.id).collect();
    parse_assignments(&json, &valid_ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::future::Future;
    use std::pin::Pin;

    /// 造一条评论。
    fn comment(id: i64, content: &str) -> Comment {
        Comment {
            id,
            record_id: 1,
            external_id: None,
            content: content.to_string(),
            sentiment: None,
            intent: None,
            topic: None,
            created_at: None,
        }
    }

    /// 假生成器：回一段固定的文本，并记下被调了几次。
    ///
    /// **分块回调与返回值分成两个字段**——真模型的返回值就是整段文本，
    /// 而**有些生成器只往回调里写、返回值是空的**；
    /// 两条路径都要能走通，所以这里能造出「**只有块**」与「**块和返回值不一样**」的生成器。
    struct FakeGenerator {
        /// 分块回调里给的文本（每块回调一次）。
        chunks: Vec<String>,
        /// 返回值里给的文本（整段）。
        full: String,
        fail: Option<String>,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl FakeGenerator {
        /// **块与返回值都给同一份文本**——真模型就是这样的。
        fn ok(text: &str) -> Self {
            Self {
                chunks: vec![text.to_string()],
                full: text.to_string(),
                fail: None,
                calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            }
        }

        /// **只往回调里写、返回值是空的**。
        fn chunk_only(text: &str) -> Self {
            Self {
                chunks: vec![text.to_string()],
                full: String::new(),
                fail: None,
                calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            }
        }

        fn failing(msg: &str) -> Self {
            Self {
                chunks: Vec::new(),
                full: String::new(),
                fail: Some(msg.to_string()),
                calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            }
        }
    }

    impl TextGenerator for FakeGenerator {
        fn generate(
            &self,
            _req: LlmRequest,
            on_chunk: ChunkSink,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
            Box::pin(async move {
                self.calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if let Some(msg) = &self.fail {
                    return Err(msg.clone());
                }
                for chunk in &self.chunks {
                    on_chunk(chunk);
                }
                Ok(self.full.clone())
            })
        }
    }

    /// **提示词里要写清三组标签的合法取值**——模型照着给才不会跑偏。
    #[test]
    fn the_prompt_lists_the_allowed_values() {
        let req = build_request(&[comment(7, "写得好")], "qwen2.5:7b-instruct", 0.2, 2048);
        assert!(req.user.contains("正面"), "提示词要列出情感倾向的取值");
        assert!(req.user.contains("求更新"), "提示词要列出用户意图的取值");
        assert!(req.user.contains("干货"), "提示词要列出话题类型的取值");
        assert!(req.user.contains("7: 写得好"), "提示词要带上评论的 id 与内容");
        assert_eq!(req.model, "qwen2.5:7b-instruct");
    }

    /// **模型给的标签读得出来**。
    #[tokio::test]
    async fn the_tags_are_read_out_of_the_models_json() {
        let generator = FakeGenerator::ok(
            r#"[{"id": 7, "sentiment": "正面", "intent": "求更新", "topic": "干货"}]"#,
        );
        let out = tag(&generator, &[comment(7, "写得好")], "m", 0.2, 2048)
            .await
            .expect("打标应成功");
        assert_eq!(out.len(), 1, "实际: {:?}", out);
        assert_eq!(out[0].comment_id, 7);
        assert_eq!(out[0].sentiment.as_deref(), Some("positive"));
        assert_eq!(out[0].intent.as_deref(), Some("求更新"));
        assert_eq!(out[0].topic.as_deref(), Some("干货"));
    }

    /// **JSON 外面套着围栏也要读得出来**。
    #[tokio::test]
    async fn the_json_is_pulled_out_of_the_code_fence() {
        let generator = FakeGenerator::ok(
            "```json\n[{\"id\": 7, \"sentiment\": \"正面\", \"intent\": \"无\", \"topic\": \"观点\"}]\n```",
        );
        let out = tag(&generator, &[comment(7, "写得好")], "m", 0.2, 2048)
            .await
            .expect("打标应成功");
        assert_eq!(out.len(), 1, "实际: {:?}", out);
        assert_eq!(out[0].sentiment.as_deref(), Some("positive"));
    }

    /// **英文大小写不敏感**——模型回 `Positive` 也是「正面」。
    ///
    /// **顺带把两个新同义写法钉住**：「正面情绪」「负面评价」——
    /// 它们是上一轮才加进生产代码的，**不加断言就没人守着**。
    ///
    /// **「 正面情绪 」还带着首尾空格**——模型回带空格的取值很常见，
    /// 映射器里的 `trim()` 就是干这个的，**去掉它这条断言就该红**。
    #[tokio::test]
    async fn the_english_sentiment_is_matched_case_insensitively() {
        let generator = FakeGenerator::ok(
            r#"[{"id": 7, "sentiment": "Positive", "intent": "无", "topic": "干货"}]"#,
        );
        let out = tag(&generator, &[comment(7, "写得好")], "m", 0.2, 2048)
            .await
            .expect("打标应成功");
        assert_eq!(out.len(), 1, "实际: {:?}", out);
        assert_eq!(out[0].sentiment.as_deref(), Some("positive"));

        let generator = FakeGenerator::ok(
            r#"[{"id": 7, "sentiment": " 正面情绪 ", "intent": "无", "topic": "干货"},
                {"id": 8, "sentiment": "负面评价", "intent": "无", "topic": "干货"}]"#,
        );
        let out = tag(
            &generator,
            &[comment(7, "写得好"), comment(8, "写得差")],
            "m",
            0.2,
            2048,
        )
        .await
        .expect("打标应成功");
        assert_eq!(out.len(), 2, "实际: {:?}", out);
        assert_eq!(out[0].sentiment.as_deref(), Some("positive"));
        assert_eq!(out[1].sentiment.as_deref(), Some("negative"));
    }

    /// **围栏之前出现方括号时也要抠得出数组**——
    /// 模型正文里常写「说明：[见下]」这种带方括号的说明。
    ///
    /// **为什么这条重要**：先前**先剥围栏**那一步没有测试覆盖，
    /// 把它去掉也照样绿——而区间会被带偏，整批打标直接失败。
    #[tokio::test]
    async fn the_json_is_found_even_when_a_bracket_comes_before_the_fence() {
        let generator = FakeGenerator::ok(
            "说明：[见下]\n```json\n[{\"id\": 7, \"sentiment\": \"正面\", \"intent\": \"无\", \"topic\": \"干货\"}]\n```",
        );
        let out = tag(&generator, &[comment(7, "写得好")], "m", 0.2, 2048)
            .await
            .expect("围栏前面有方括号时也要抠得出数组");
        assert_eq!(out.len(), 1, "实际: {:?}", out);
        assert_eq!(out[0].sentiment.as_deref(), Some("positive"));
    }

    /// **围栏里的语言名（```json）要一起剥掉**——
    /// 剥完剩下的才是纯 JSON。
    ///
    /// **顺带把两个边界钉住**：
    /// - **只有一个 ``` **（模型只吐半个围栏）→ **原样返回整段**，**不许 panic**；
    /// - **围栏内容里没有换行**（```[1,2]```）→ 也照样剥成 `[1,2]`。
    #[test]
    fn the_language_name_in_the_fence_is_stripped() {
        assert_eq!(
            strip_fence("```json\n[{\"id\": 7}]\n```"),
            "[{\"id\": 7}]"
        );
        assert_eq!(
            strip_fence("```JSON\n[{\"id\": 7}]\n```"),
            "[{\"id\": 7}]"
        );
        // **只有半个围栏**——原样返回，不切（切了会 panic）。
        assert_eq!(
            strip_fence("```json\n[{\"id\": 7}]"),
            "```json\n[{\"id\": 7}]"
        );
        // **围栏内容里没有换行**。
        assert_eq!(strip_fence("```[1,2]```"), "[1,2]");
        // **没有围栏**——**去掉首尾空白后整段返回**（`text.trim()` 那一层）。
        assert_eq!(strip_fence("   没有围栏   "), "没有围栏");
    }

    /// **JSON 前后有闲话也要读得出来**。
    ///
    /// **顺带钉住 `extract_json_array` 的「`]` 早于 `[`」那个守卫**：
    /// 文本里 `]` 在前、`[` 在后时，**抠不出数组**（返回 `None`）——
    /// 那道守卫防的是**切片起止颠倒 → panic**。
    #[tokio::test]
    async fn the_text_around_the_json_is_ignored() {
        let generator = FakeGenerator::ok(
            "好的，结果如下：\n[{\"id\": 7, \"sentiment\": \"中性\", \"intent\": \"无\", \"topic\": \"标题\"}]\n希望有用。",
        );
        let out = tag(&generator, &[comment(7, "写得好")], "m", 0.2, 2048)
            .await
            .expect("打标应成功");
        assert_eq!(out.len(), 1, "实际: {:?}", out);
        assert_eq!(out[0].sentiment.as_deref(), Some("neutral"));

        // **`] ` 早于 `[`**——抠不出数组，**返回 None**（不许 panic）。
        assert_eq!(extract_json_array("]x["), None);
    }

    /// **不在这一批里的 id 要丢掉**。
    ///
    /// **为什么这条重要**：模型把 id 写错时，那个 id 可能属于
    /// **另一条发布记录**的评论——写回去就是给别人的评论贴错标签。
    #[tokio::test]
    async fn an_id_that_is_not_in_this_batch_is_dropped() {
        let generator = FakeGenerator::ok(
            r#"[{"id": 7, "sentiment": "正面", "intent": "无", "topic": "干货"},
                {"id": 999, "sentiment": "负面", "intent": "质疑", "topic": "观点"}]"#,
        );
        let out = tag(&generator, &[comment(7, "写得好")], "m", 0.2, 2048)
            .await
            .expect("打标应成功");
        assert_eq!(out.len(), 1, "不在这一批里的 id 要丢掉，实际: {:?}", out);
        assert_eq!(out[0].comment_id, 7);
    }

    /// **不合法的值让那一组落成「没定」**——
    /// 那一列保持原样，而不是被写坏。
    #[tokio::test]
    async fn an_illegal_value_leaves_that_column_alone() {
        let generator = FakeGenerator::ok(
            r#"[{"id": 7, "sentiment": "很好", "intent": "求更新", "topic": "干货"}]"#,
        );
        let out = tag(&generator, &[comment(7, "写得好")], "m", 0.2, 2048)
            .await
            .expect("打标应成功");
        assert_eq!(out.len(), 1, "实际: {:?}", out);
        assert!(
            out[0].sentiment.is_none(),
            "不合法的情感倾向要落成「没定」，实际: {:?}",
            out[0].sentiment
        );
        assert_eq!(out[0].intent.as_deref(), Some("求更新"));
    }

    /// **不合法的意图与话题类型也落成「没定」**——
    /// 三组标签的兜底是**一视同仁**的：合法的照写，坏的那几列原样保留。
    ///
    /// **为什么这条重要**：先前**只有情感倾向的兜底**被钉住，
    /// 意图与话题类型的兜底**从没被走到**——把它们改成原样返回也照样绿。
    #[tokio::test]
    async fn an_illegal_intent_and_topic_leave_those_columns_alone() {
        let generator = FakeGenerator::ok(
            r#"[{"id": 7, "sentiment": "正面", "intent": "吐槽", "topic": "闲聊"}]"#,
        );
        let out = tag(&generator, &[comment(7, "写得好")], "m", 0.2, 2048)
            .await
            .expect("打标应成功");
        assert_eq!(out.len(), 1, "实际: {:?}", out);
        assert_eq!(out[0].sentiment.as_deref(), Some("positive"));
        assert!(
            out[0].intent.is_none(),
            "不合法的用户意图要落成「没定」，实际: {:?}",
            out[0].intent
        );
        assert!(
            out[0].topic.is_none(),
            "不合法的话题类型要落成「没定」，实际: {:?}",
            out[0].topic
        );
    }

    /// **生成器只往回调里写、返回值是空的**——
    /// 这时要用**回调里攒的那份**文本。
    ///
    /// **为什么这条重要**：两条取文本的路径（返回值 / 回调攒的）
    /// 先前**内容永远相同**——把它们对调、或把其中一条整段删掉，
    /// **都不会有一条测试红**。
    ///
    /// **这条覆盖三个子情形**：
    /// ① **返回值是空的** → 用回调攒的那份；
    /// ② **返回值与回调给的是两份不同的文本** → 以**返回值**为准
    /// （返回值才是整段文本；回调攒的那份只是兜底）；
    /// ③ **返回值只有空白字符**（`"   "`）→ 那也当「没有返回值」，
    /// 用回调攒的那份（**空白不是内容**）。
    #[tokio::test]
    async fn the_chunks_are_used_when_the_generator_returns_nothing() {
        let generator = FakeGenerator::chunk_only(
            r#"[{"id": 7, "sentiment": "正面", "intent": "无", "topic": "干货"}]"#,
        );
        let out = tag(&generator, &[comment(7, "写得好")], "m", 0.2, 2048)
            .await
            .expect("只有回调有内容时也要能打标");
        assert_eq!(out.len(), 1, "实际: {:?}", out);
        assert_eq!(out[0].sentiment.as_deref(), Some("positive"));

        // **回调与返回值给的是两份不同的文本**——这时以**返回值**为准
        // （返回值才是整段文本；回调攒的那份只是兜底）。
        let generator = FakeGenerator {
            chunks: vec!["[]".to_string()],
            full: r#"[{"id": 7, "sentiment": "正面", "intent": "无", "topic": "干货"}]"#.to_string(),
            fail: None,
            calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };
        let out = tag(&generator, &[comment(7, "写得好")], "m", 0.2, 2048)
            .await
            .expect("返回值与回调不一样时也要能打标");
        assert_eq!(out.len(), 1, "实际: {:?}", out);
        assert_eq!(out[0].sentiment.as_deref(), Some("positive"));

        // **返回值只有空白字符**——那也当「没有返回值」，用回调攒的那份。
        let generator = FakeGenerator {
            chunks: vec![
                r#"[{"id": 7, "sentiment": "正面", "intent": "无", "topic": "干货"}]"#.to_string(),
            ],
            full: "   ".to_string(),
            fail: None,
            calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };
        let out = tag(&generator, &[comment(7, "写得好")], "m", 0.2, 2048)
            .await
            .expect("返回值只有空白时也要用回调攒的那份");
        assert_eq!(out.len(), 1, "实际: {:?}", out);
        assert_eq!(out[0].sentiment.as_deref(), Some("positive"));
    }

    /// **模型报错要原样传上去**。
    #[tokio::test]
    async fn a_model_error_is_passed_through() {
        let generator = FakeGenerator::failing("模型服务连不上");
        let err = tag(&generator, &[comment(7, "写得好")], "m", 0.2, 2048)
            .await
            .expect_err("模型报错要被传上去");
        assert!(err.contains("模型服务连不上"), "实际: {err}");
    }

    /// **没有 JSON 要说清楚**。
    #[tokio::test]
    async fn a_response_without_json_is_refused() {
        let generator = FakeGenerator::ok("我没法完成这个任务");
        let err = tag(&generator, &[comment(7, "写得好")], "m", 0.2, 2048)
            .await
            .expect_err("没有 JSON 要被拒");
        assert!(err.contains("没有返回可解析的结果"), "实际: {err}");
    }

    /// **空批次不许去问模型**。
    #[tokio::test]
    async fn an_empty_batch_asks_nothing() {
        let generator = FakeGenerator::ok("[]");
        let out = tag(&generator, &[], "m", 0.2, 2048).await.expect("空批次不算错");
        assert!(out.is_empty());
        assert_eq!(
            generator.calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "空批次不该去问模型"
        );
    }
}
