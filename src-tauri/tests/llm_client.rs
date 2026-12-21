//! 模型客户端的 **HTTP 路径**集成测试。
//!
//! `infra/llm.rs` 里 `handle_sse_line`（单行 SSE 解析）有单测，
//! 但 `stream()` 那条**真正走网络的路径**一条测试都没有——
//! 重试、非 2xx、分片跨界、`[DONE]` 提前结束，全靠手工验证。
//! 这几条一旦被人改坏，**没有任何测试会红**。
//!
//! **不联网**：所有请求都打本地假服务器。基地址形如
//! `http://127.0.0.1:{port}/v1`，端口由操作系统分配。
//!
//! **不 mock HTTP 客户端**：这条链路要验的就是
//! 「状态码怎么判、SSE 怎么切、错误文案怎么写」，
//! mock 掉 HTTP 客户端等于把要验的东西一起 mock 掉了。
//!
//! **假服务器的三条规矩**（都是踩过的坑）：
//!
//! 1. **先读完请求，再写响应**。不读完 body 就写响应，
//!    客户端可能在 body 还没发完时就收到响应——
//!    那时候断言的请求体是残的，测出来的东西没意义。
//! 2. **响应一律带 `Connection: close`**。reqwest 会复用连接，
//!    复用之后第二次请求落在同一个 socket 上，
//!    「服务端收到了几次请求」就数不清了（400 重试那条正好要数）。
//! 3. **SSE 用 chunked**。`Content-Length` 的响应没法控制分片边界，
//!    而「一行 SSE 被切成两半送到」正是要守的那条路径。
//!
//! 线程里的错误**不许 panic 到测试线程**：那样测试会变成
//! 「莫名其妙失败」。所以服务器线程的错误都收进返回值里，
//! 由测试线程断言。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ip_desk_lib::infra::llm::{ChunkSink, LlmRequest, OpenAiCompatClient};

/// 客户端超时（秒）。**别调长**：测试失败时要快速红掉。
const TIMEOUT_SECS: u64 = 5;

/// 假服务器最多等多久（秒）。客户端要是少发了请求，
/// 服务器线程会在这里超时退出，而不是永远挂着。
const SERVER_WAIT: Duration = Duration::from_secs(10);

/// 一次响应 = 若干次写入。
///
/// 每一项是「写哪些字节」+「写之前先歇多久」。
/// 歇一歇就能让客户端**分两次**收到同一行的两半——
/// 「一行 SSE 被切断」那条测试靠它。
type Response = Vec<(Vec<u8>, Duration)>;

/// 响应脚本：按「这是第几次请求」决定发什么。
type Responder = Arc<dyn Fn(usize) -> Response + Send + Sync>;

/// 一个跑起来的假服务器。
struct FakeServer {
    /// 本地地址。
    addr: SocketAddr,
    /// 收到的请求头（按到达顺序）。
    heads: Arc<Mutex<Vec<String>>>,
    /// 收到的请求体（按到达顺序）。
    bodies: Arc<Mutex<Vec<String>>>,
    /// 后台线程句柄。
    handle: JoinHandle<()>,
}

impl FakeServer {
    /// 客户端的基地址。
    fn base_url(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    /// 收到的全部请求头。
    fn heads(&self) -> Vec<String> {
        self.heads.lock().expect("锁请求头").clone()
    }

    /// 收到的全部请求体。
    fn bodies(&self) -> Vec<String> {
        self.bodies.lock().expect("锁请求体").clone()
    }

    /// 等服务器线程结束，并把它的 panic 变成测试失败。
    fn join(self) {
        self.handle.join().expect("假服务器线程不该 panic");
    }
}

/// 起一个假服务器。
///
/// `requests` 是**预期收到的请求数**：服务器接满这么多连接就收工。
/// 客户端少发请求时，服务器会在 `SERVER_WAIT` 后超时退出——
/// 那样断言「收到的请求数」就会红，而不是让测试永远挂着。
fn start_server(responder: Responder, requests: usize) -> FakeServer {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
    listener.set_nonblocking(true).expect("设为非阻塞");
    let addr = listener.local_addr().expect("读本地地址");
    let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    let heads = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = bodies.clone();
    let recorded_heads = heads.clone();
    let counter = Arc::new(AtomicUsize::new(0));

    let handle = thread::spawn(move || {
        let deadline = Instant::now() + SERVER_WAIT;
        let mut workers = Vec::new();
        let mut accepted = 0usize;
        while accepted < requests && Instant::now() < deadline {
            match listener.accept() {
                Ok((stream, _)) => {
                    accepted += 1;
                    let index = counter.fetch_add(1, Ordering::SeqCst);
                    let responder = responder.clone();
                    let recorded = recorded.clone();
                    let recorded_heads = recorded_heads.clone();
                    workers.push(thread::spawn(move || {
                        let mut stream = stream;
                        let _ = stream.set_read_timeout(Some(SERVER_WAIT));
                        let _ = stream.set_write_timeout(Some(SERVER_WAIT));
                        // **先读完请求（含 body），再写响应**。
                        let (head, body) = read_request(&mut stream);
                        recorded_heads.lock().expect("锁请求头").push(head);
                        recorded.lock().expect("锁请求体").push(body);
                        for (bytes, gap) in responder(index) {
                            if !gap.is_zero() {
                                thread::sleep(gap);
                            }
                            let _ = stream.write_all(&bytes);
                            let _ = stream.flush();
                        }
                    }));
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        for w in workers {
            let _ = w.join();
        }
    });

    FakeServer {
        addr,
        heads,
        bodies,
        handle,
    }
}

/// 读完一次请求，返回它的**请求头**与 **body**。
///
/// **为什么连请求头一起返回**：模型服务的 API Key 走
/// `Authorization: Bearer <key>` 头（`infra/llm.rs` 的 `req.bearer_auth(key)`），
/// 而这条头**只在请求头里**——不把头读出来，就没有任何办法断言它。
///
/// **早先这条护栏整个仓库都缺**：把 `bearer_auth` 那行删掉，
/// 所有测试照样全绿，而真机上就是「401 未授权」。
fn read_request(stream: &mut TcpStream) -> (String, String) {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        match stream.read(&mut chunk) {
            Ok(0) => return (String::new(), String::new()),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
            }
            Err(_) => return (String::new(), String::new()),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut body = buf[head_end..].to_vec();
    if let Some(want) = content_length_of(&head) {
        while body.len() < want {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&chunk[..n]),
                Err(_) => break,
            }
        }
    }
    (
        head,
        String::from_utf8_lossy(&body).into_owned(),
    )
}

/// 从请求头里取 `Content-Length`。
fn content_length_of(head: &str) -> Option<usize> {
    // 跳过请求行（它里面也可能带冒号）。
    head.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case("content-length") {
            value.trim().parse::<usize>().ok()
        } else {
            None
        }
    })
}

/// 从请求头里取某个头的值（**大小写不敏感**）。
fn header_of(head: &str, name: &str) -> Option<String> {
    // 跳过请求行（它里面也可能带冒号）。
    head.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.trim().eq_ignore_ascii_case(name) {
            Some(v.trim().to_string())
        } else {
            None
        }
    })
}

/// 构造一个普通响应（带 `Content-Length`）。
fn plain_response(status: u16, reason: &str, body: &str) -> Response {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    vec![(head.into_bytes(), Duration::ZERO)]
}

/// 构造一个 **chunked 的 SSE 响应**。
///
/// `parts` 的每一项是「一块数据」+「写它之前先歇多久」。
/// 歇一歇就能让客户端**分两次**收到同一行的两半。
///
/// chunked 的帧格式：`<十六进制长度>\r\n<数据>\r\n`，结束是 `0\r\n\r\n`。
fn sse_response(parts: &[(&str, Duration)]) -> Response {
    let mut out = vec![(SSE_HEAD.to_vec(), Duration::ZERO)];
    for (text, gap) in parts {
        let mut frame = format!("{:x}\r\n", text.len()).into_bytes();
        frame.extend_from_slice(text.as_bytes());
        frame.extend_from_slice(b"\r\n");
        out.push((frame, *gap));
    }
    out.push((b"0\r\n\r\n".to_vec(), Duration::ZERO));
    out
}

/// chunked SSE 响应的**响应头**。
const SSE_HEAD: &[u8] = b"HTTP/1.1 200 OK\r\n\
    Content-Type: text/event-stream\r\n\
    Transfer-Encoding: chunked\r\n\
    Connection: close\r\n\r\n";

/// 构造一个 **chunked 的 SSE 响应**（按**字节**）。
///
/// 与 `sse_response` 同构，只是数据是字节而不是字符串——
/// 「把一个汉字的 UTF-8 字节从中间切开」那条测试要用它：
/// 切开后的两半**都不是合法 UTF-8**，没法用 `&str` 表达。
fn sse_response_raw(parts: &[(&[u8], Duration)]) -> Response {
    let mut out = vec![(SSE_HEAD.to_vec(), Duration::ZERO)];
    for (bytes, gap) in parts {
        let mut frame = format!("{:x}\r\n", bytes.len()).into_bytes();
        frame.extend_from_slice(bytes);
        frame.extend_from_slice(b"\r\n");
        out.push((frame, *gap));
    }
    out.push((b"0\r\n\r\n".to_vec(), Duration::ZERO));
    out
}

/// 造一条请求。
fn request() -> LlmRequest {
    LlmRequest {
        system: "系统段".into(),
        user: "用户段".into(),
        model: "本地模型".into(),
        temperature: 0.7,
        max_tokens: 4096,
    }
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

/// 一条 SSE 正文行。
fn content_line(text: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}}}}]}}\n")
}

/// **正常流式**：正文拼得完整，回调每收到一块被调一次。
///
/// 这是「创作台边生成边显示」那条链路的底座：
/// 回调拿到的片段拼起来必须**等于** `stream()` 的返回值。
#[tokio::test]
async fn a_normal_stream_returns_the_whole_text_and_calls_back_per_chunk() {
    let server = start_server(
        Arc::new(|_| {
            sse_response(&[
                (&content_line("第一段"), Duration::ZERO),
                (&content_line("第二段"), Duration::ZERO),
            ])
        }),
        1,
    );
    let client = OpenAiCompatClient::new(server.base_url(), None, TIMEOUT_SECS).expect("建客户端");

    let (seen, cb) = sink();
    let text = client.stream(&request(), cb).await.expect("流式生成应成功");
    server.join();

    assert_eq!(text, "第一段第二段", "正文应拼完整，实际: {text}");
    let parts = seen.lock().expect("锁增量").clone();
    assert_eq!(
        parts,
        vec!["第一段".to_string(), "第二段".to_string()],
        "每收到一块正文应回调一次"
    );
    assert_eq!(parts.concat(), text, "回调片段拼起来应等于返回值");
}

/// **400 → 去掉 `reasoning_effort` 重试一次**。
///
/// 服务端**第一次**返回 400（不认 `reasoning_effort` 这个字段），
/// **第二次**返回 200。客户端必须自动去掉那个字段重试一次。
///
/// 守的是三件事：
/// 1. 第一次请求**带** `"reasoning_effort":"none"`；
/// 2. 第二次请求**不带**这个字段；
/// 3. 服务端一共收到 **2 次**请求，最终拿到正文。
///
/// 没有这条的话，把重试那几行删掉也照样全绿——
/// 而线上表现是「换个 OpenAI 兼容服务就彻底用不了」。
#[tokio::test]
async fn a_400_response_is_retried_once_without_the_reasoning_effort_field() {
    let server = start_server(
        Arc::new(|index| {
            if index == 0 {
                plain_response(400, "Bad Request", "unknown field reasoning_effort")
            } else {
                sse_response(&[(&content_line("重试成功"), Duration::ZERO)])
            }
        }),
        2,
    );
    let client = OpenAiCompatClient::new(server.base_url(), None, TIMEOUT_SECS).expect("建客户端");

    let (_seen, cb) = sink();
    let text = client.stream(&request(), cb).await.expect("400 重试后应成功");
    let bodies = server.bodies();
    server.join();
    assert_eq!(bodies.len(), 2, "服务端应收到两次请求，实际: {bodies:?}");

    let first: serde_json::Value =
        serde_json::from_str(&bodies[0]).expect("第一次请求体应是 JSON");
    assert_eq!(
        first["reasoning_effort"],
        serde_json::json!("none"),
        "第一次请求应带 reasoning_effort=none，实际: {}",
        bodies[0]
    );
    assert!(
        bodies[0].contains(r#""reasoning_effort":"none""#),
        "第一次请求体应含该字段，实际: {}",
        bodies[0]
    );

    let second: serde_json::Value =
        serde_json::from_str(&bodies[1]).expect("第二次请求体应是 JSON");
    assert!(
        second.get("reasoning_effort").is_none(),
        "第二次请求不该带 reasoning_effort，实际: {}",
        bodies[1]
    );
    assert!(
        !bodies[1].contains("reasoning_effort"),
        "第二次请求体里不该出现该字段，实际: {}",
        bodies[1]
    );

    assert_eq!(text, "重试成功", "重试后应拿到正文");
}

/// **非 2xx 且不是 400 → 返回中文错误**。
///
/// 错误文案里**不许出现服务端返回体的英文原文**——
/// 那是服务端自己的报错，漏给用户既看不懂也不是我们的问题。
#[tokio::test]
async fn a_server_error_yields_a_chinese_message_without_the_server_text() {
    let server = start_server(
        Arc::new(|_| {
            plain_response(
                500,
                "Internal Server Error",
                "upstream model service exploded",
            )
        }),
        1,
    );
    let client = OpenAiCompatClient::new(server.base_url(), None, TIMEOUT_SECS).expect("建客户端");

    let (_seen, cb) = sink();
    let err = client
        .stream(&request(), cb)
        .await
        .expect_err("非 2xx 应失败");
    server.join();

    assert!(
        err.contains("模型服务出了故障"),
        "错误文案应说清是模型服务那边出了故障、可以稍后再试，实际: {err}"
    );
    assert!(
        err.contains("稍后"),
        "错误文案要告诉用户可以稍后再试，实际: {err}"
    );
    assert!(
        !err.contains("upstream"),
        "服务端返回体的英文原文不许进错误文案，实际: {err}"
    );
    assert!(
        !err.contains("Internal Server Error"),
        "服务端返回体的英文原文不许进错误文案，实际: {err}"
    );
}

/// **一行 SSE 被切成两半送到**：客户端必须把它拼完整。
///
/// 服务器把一行 SSE 数据拆成两次写入（中间隔 80ms），
/// 客户端要靠自己的缓冲把这一行**完整**拼出来——
/// 不许丢前半截，也不许重复。
///
/// 这是 `stream()` 里那段缓冲逻辑存在的理由，目前零覆盖。
#[tokio::test]
async fn a_sse_line_split_across_two_writes_is_reassembled() {
    let line = content_line("前后两段");
    // 在 ASCII 与汉字的边界处切开——保证两半都是合法的 UTF-8。
    let cut = line.find("前后").expect("应能找到切点");
    let head = line[..cut].to_string();
    let tail_line = format!("{}\n", &line[cut..]);

    let server = start_server(
        Arc::new(move |_| {
            sse_response(&[
                (head.as_str(), Duration::ZERO),
                (tail_line.as_str(), Duration::from_millis(80)),
            ])
        }),
        1,
    );
    let client = OpenAiCompatClient::new(server.base_url(), None, TIMEOUT_SECS).expect("建客户端");

    let (seen, cb) = sink();
    let text = client.stream(&request(), cb).await.expect("流式生成应成功");
    server.join();

    assert_eq!(text, "前后两段", "被切开的一行应拼完整，实际: {text}");
    let parts = seen.lock().expect("锁增量").clone();
    assert_eq!(
        parts,
        vec!["前后两段".to_string()],
        "被切开的一行只应回调一次，且内容完整"
    );
}

/// **`[DONE]` 之后的内容不许收进来**。
///
/// 服务端发完一行正文后发 `data: [DONE]`，**后面再发一行正文**。
/// 客户端必须在 `[DONE]` 处收手。
///
/// 这条守的是 `[DONE]` 的**位置**语义：正文已经结束了，
/// 后面的东西（有的服务端会补发统计信息、心跳）都不属于正文。
#[tokio::test]
async fn the_content_after_the_done_marker_is_not_taken() {
    let server = start_server(
        Arc::new(|_| {
            sse_response(&[
                (&content_line("正文"), Duration::ZERO),
                ("data: [DONE]\n", Duration::ZERO),
                (&content_line("不该收进来"), Duration::ZERO),
            ])
        }),
        1,
    );
    let client = OpenAiCompatClient::new(server.base_url(), None, TIMEOUT_SECS).expect("建客户端");

    let (seen, cb) = sink();
    let text = client.stream(&request(), cb).await.expect("流式生成应成功");
    server.join();

    assert_eq!(text, "正文", "只应收到 [DONE] 之前的正文，实际: {text}");
    assert!(
        !text.contains("不该收进来"),
        "[DONE] 之后的内容不许进正文，实际: {text}"
    );
    let parts = seen.lock().expect("锁增量").clone();
    assert_eq!(
        parts,
        vec!["正文".to_string()],
        "[DONE] 之后不该再回调，实际: {parts:?}"
    );
}

/// **一个汉字被分片边界切成两半时，正文里不许出现替换字符。**
///
/// 这是 `stream()` 里的真 bug：分片各自做一次 UTF-8 容错解码，
/// 半个汉字解码出来是替换字符（U+FFFD），而它会永久留在正文里。
/// 一篇 1200 字的汉字文章必然踩到。
///
/// 守的法子是**按字节累积、切行后再解码**：
/// UTF-8 的多字节序列里不会出现 `0x0A`，所以按换行切出来的每一行
/// 一定落在字符边界上。
///
/// 服务器把一个汉字的 3 个 UTF-8 字节**从中间切开**（前 1 字节、后 2 字节）
/// 分两次写出去，中间歇 80ms——这两半单独看**都不是合法 UTF-8**。
#[tokio::test]
async fn a_character_split_across_two_chunks_is_not_corrupted() {
    let word = "字";
    let bytes = word.as_bytes();
    assert_eq!(bytes.len(), 3, "这个测试要的就是 3 字节的汉字");

    // 一条 SSE 正文行，中间夹着那个被切开的汉字。
    let prefix = b"data: {\"choices\":[{\"delta\":{\"content\":\"";
    let suffix = b"\"}}]}\n";
    let mut head = prefix.to_vec();
    head.extend_from_slice(&bytes[..1]);
    let mut tail = bytes[1..].to_vec();
    tail.extend_from_slice(suffix);

    let server = start_server(
        Arc::new(move |_| {
            sse_response_raw(&[
                (head.as_slice(), Duration::ZERO),
                (tail.as_slice(), Duration::from_millis(80)),
            ])
        }),
        1,
    );
    let client = OpenAiCompatClient::new(server.base_url(), None, TIMEOUT_SECS).expect("建客户端");

    let (_seen, cb) = sink();
    let text = client.stream(&request(), cb).await.expect("流式生成应成功");
    server.join();

    assert_eq!(text, "字", "被切开的一个汉字应拼完整，实际: {text}");
    assert!(
        !text.contains('\u{FFFD}'),
        "正文里不许出现替换字符，实际: {text}"
    );
}

/// **API Key 必须走 `Authorization: Bearer <key>` 头**。
///
/// 这条护栏全仓都缺过：把 `infra/llm.rs` 里的 `req.bearer_auth(key)` 删掉，
/// **所有测试照样全绿**——而真机上就是「401 未授权」，
/// 而且报错是英文的「Incorrect API key」，用户完全看不懂。
///
/// **键用 ASCII**：请求头的值必须是可见 ASCII，
/// 拿中文当 key 会在 reqwest 那边直接构造不出头值。
#[tokio::test]
async fn the_api_key_is_sent_as_a_bearer_token() {
    let server = start_server(
        Arc::new(|_| sse_response(&[(&content_line("正文"), Duration::ZERO)])),
        1,
    );
    let client = OpenAiCompatClient::new(
        server.base_url(),
        Some("sk-test-123456".to_string()),
        TIMEOUT_SECS,
    )
    .expect("建客户端");

    let (_seen, cb) = sink();
    let _text = client.stream(&request(), cb).await.expect("流式生成应成功");
    let heads = server.heads();
    server.join();

    assert_eq!(heads.len(), 1, "服务端应收到一次请求，实际: {heads:?}");
    let auth = header_of(&heads[0], "authorization").expect("请求里应带 Authorization 头");
    assert_eq!(
        auth, "Bearer sk-test-123456",
        "API Key 必须以 Bearer 形式发出去"
    );
}
