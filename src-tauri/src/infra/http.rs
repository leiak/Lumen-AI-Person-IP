use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use reqwest::Client;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// 采集器 User-Agent。
///
/// **必须带 `LumenPersonIP` token**：对方站长能一眼认出这是采集器，
/// 能联系、能解封。用 UA 冒充浏览器既不体面，也会让对方更难识别问题。
///
/// **必须全是 ASCII**：HTTP 请求头的值只允许 ASCII，
/// 带中文会让 `Client::builder().build()` 直接失败
/// （`failed to parse header value`），所有请求都发不出去。
pub const USER_AGENT: &str = "LumenPersonIP/0.1 (personal brand content collector)";

/// UA 里的产品 token。`robots.txt` 的分组也用它来匹配。
pub const UA_TOKEN: &str = "LumenPersonIP";

/// 同一域名的最小请求间隔。
pub const MIN_INTERVAL: Duration = Duration::from_secs(2);

/// 单个请求的超时。
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// 建立 TCP 连接的超时（比整体超时短，避免连接卡死拖住整个采集）。
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// 响应体的字节上限（5 MB）。
///
/// 超限的响应直接丢弃，不把内容读进内存——否则一个异常服务器
/// 就能在 20 秒超时内把桌面进程的内存打爆。
pub const MAX_BODY_BYTES: usize = 5 * 1024 * 1024;

/// 把底层库的错误翻译成可读中文。
///
/// **不把底层英文原文抛给用户**：这些 `Err` 会被 `domain/collector.rs`
/// 原样写进 `task_run.message` 推给前端，用户一定看得见。
///
/// **名字里带 `http`**：仓库里还有另一个 `brief_error`
/// （`infra/db.rs` 的，产出**英文** SQLite 原文）。
/// 同名反义最容易挑错——所以这个叫 `brief_http_error`。
pub fn brief_http_error(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "网络请求超时".to_string()
    } else if e.is_connect() {
        "连接失败，请检查网络连接".to_string()
    } else if e.is_body() {
        // 请求体发送失败：GET 用不上，将来发 POST 才会走到。
        "请求内容发送失败".to_string()
    } else if e.is_decode() {
        // 响应体读取出错：连接中断 / 响应不完整，不是「解码」问题。
        "响应内容不完整".to_string()
    } else if e.is_redirect() {
        "重定向次数过多".to_string()
    } else {
        "网络请求失败".to_string()
    }
}

/// HTTP 响应。
pub struct HttpResponse {
    pub status: u16,
    pub bytes: Vec<u8>,
}

impl HttpResponse {
    /// 按 UTF-8（容错）解码正文。
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

/// 拆解 URL：`(origin, host, path)`。
///
/// - `origin` = `scheme://host[:port]`，用于拼 `robots.txt` 的地址；
/// - `host` = 主机名（不含端口），用于限速分桶；
/// - `path` = 路径 + 查询串，用于 robots 规则匹配。
///
/// 只接受 `http` / `https`：RSS 源只可能是这两种，
/// 别的协议在进入限速与请求之前就该被挡掉。
pub fn split_url(url: &str) -> Result<(String, String, String), String> {
    let u = reqwest::Url::parse(url).map_err(|e| {
        // 英文原文只进日志，不进用户可见文案。
        tracing::debug!(error = %e, "解析地址失败");
        format!("地址格式不正确: {url}")
    })?;
    let scheme = u.scheme().to_string();
    if scheme != "http" && scheme != "https" {
        return Err("仅支持 http:// 或 https:// 地址".to_string());
    }
    let host = u
        .host_str()
        .ok_or_else(|| format!("地址缺少主机名: {url}"))?
        .to_string();
    let origin = match u.port() {
        Some(p) => format!("{scheme}://{host}:{p}"),
        None => format!("{scheme}://{host}"),
    };
    let mut path = u.path().to_string();
    if let Some(q) = u.query() {
        path.push('?');
        path.push_str(q);
    }
    Ok((origin, host, path))
}

/// 单域名限速器。
///
/// 每个域名一把锁：持有许可期间该域名的并发恒为 1。
pub struct RateLimiter {
    gates: Mutex<HashMap<String, Arc<AsyncMutex<Option<Instant>>>>>,
    min_interval: Duration,
}

impl RateLimiter {
    pub fn new(min_interval: Duration) -> Self {
        Self {
            gates: Mutex::new(HashMap::new()),
            min_interval,
        }
    }

    fn gate_for(&self, host: &str) -> Arc<AsyncMutex<Option<Instant>>> {
        // 锁中毒不 panic：中毒的 `Mutex` 里那份 `HashMap` 仍然是一致的，
        // 可以继续用。panic 会被 tokio 吞掉，前端 invoke 永远等不到响应。
        let mut gates = self.gates.lock().unwrap_or_else(|e| e.into_inner());
        gates
            .entry(host.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(None)))
            .clone()
    }

    /// 取得某域名的请求许可。
    ///
    /// **返回的许可必须活到请求结束**（`let _permit = ...` 绑到作用域末尾），
    /// 否则同域名的两个请求会重叠——这把锁正是「单域名并发 1」的唯一保证。
    pub async fn acquire(&self, host: &str) -> HostPermit {
        let gate = self.gate_for(host);
        let mut guard = Arc::clone(&gate).lock_owned().await;
        if let Some(last) = *guard {
            let elapsed = last.elapsed();
            if elapsed < self.min_interval {
                tokio::time::sleep(self.min_interval - elapsed).await;
            }
        }
        // 记下**本次请求的开始时刻**，下一次按它算间隔。
        *guard = Some(Instant::now());
        HostPermit { _guard: guard }
    }
}

/// 域名许可。持有期间该域名不允许第二个请求。
pub struct HostPermit {
    _guard: OwnedMutexGuard<Option<Instant>>,
}

/// 全局限速器。
///
/// 用 `RwLock<Option<Arc<..>>>` 而不是 `OnceLock`：**测试需要把间隔调短**——
/// 2 秒间隔会让每个端到端用例多等好几秒。
/// 集成测试是**独立的进程**（`tests/` 下每个文件一个二进制），
/// 所以在这里改全局限速器不会影响别的测试文件。
static LIMITER: RwLock<Option<Arc<RateLimiter>>> = RwLock::new(None);

/// 取全局限速器（首次调用时按 `MIN_INTERVAL` 创建）。
pub fn limiter() -> Arc<RateLimiter> {
    {
        let guard = LIMITER.read().unwrap_or_else(|e| e.into_inner());
        if let Some(l) = guard.as_ref() {
            return Arc::clone(l);
        }
    }
    let mut guard = LIMITER.write().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(Arc::new(RateLimiter::new(MIN_INTERVAL)));
    }
    match guard.as_ref() {
        Some(l) => Arc::clone(l),
        // 逻辑上不可达：上面刚写入过。保守给一个新实例，不 panic
        //（panic 会被 tokio 吞掉，前端 invoke 会一直转圈）。
        None => Arc::new(RateLimiter::new(MIN_INTERVAL)),
    }
}

/// 覆盖全局限速器的请求间隔。**仅测试用**。
pub fn set_min_interval(interval: Duration) {
    let mut guard = LIMITER.write().unwrap_or_else(|e| e.into_inner());
    *guard = Some(Arc::new(RateLimiter::new(interval)));
}

/// 全局 HTTP 客户端。
///
/// **出网一律走 [`get()`]**，不要直接拿这个 client 发请求——
/// 那样会绕过「单域名并发 1、间隔 2 秒」这两条硬约束。
///
/// 可见性收到 `crate::infra`：`infra/robots.rs` 还能用，
/// `domain/` 拿不到，绕不过限速。
///
/// 复用同一个 client：连接池会被复用，少建 TLS 连接。
pub(in crate::infra) fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .user_agent(USER_AGENT)
                .timeout(REQUEST_TIMEOUT)
                .connect_timeout(CONNECT_TIMEOUT)
                .build()
                .map_err(|e| {
                    tracing::debug!(error = %e, "创建 HTTP 客户端失败");
                    "创建 HTTP 客户端失败: 无法初始化网络组件".to_string()
                })
        })
        .as_ref()
        .map_err(|e| e.clone())
}

/// 发起一次 GET（**自动取得该域名的限速许可**）。
///
/// 许可在函数返回前一直持有，所以同域名的并发被限制为 1。
pub async fn get(url: &str) -> Result<HttpResponse, String> {
    let (_origin, host, _path) = split_url(url)?;
    // 许可必须活到函数结束：`_permit` 在作用域末尾才析构。
    let _permit = limiter().acquire(&host).await;
    let c = client()?;
    let mut resp = c.get(url).send().await.map_err(|e| {
        tracing::debug!(error = %e, url = url, "请求失败");
        format!("请求 {url} 失败: {}", brief_http_error(&e))
    })?;
    let status = resp.status().as_u16();

    // 先看声明的长度：超了就在读 body 之前挡下。
    if let Some(len) = resp.content_length()
        && len > MAX_BODY_BYTES as u64
    {
        return Err("响应内容过大，已跳过".to_string());
    }

    // 再流式收：服务器可以不给 `Content-Length`（chunked 编码），
    // 只看声明的长度会漏掉这一种。
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        let chunk = resp
            .chunk()
            .await
            .map_err(|e| {
                tracing::debug!(error = %e, url = url, "读取响应体失败");
                format!("读取响应体失败: {}", brief_http_error(&e))
            })?;
        let Some(chunk) = chunk else { break };
        if bytes.len() + chunk.len() > MAX_BODY_BYTES {
            return Err("响应内容过大，已跳过".to_string());
        }
        bytes.extend_from_slice(&chunk);
    }

    Ok(HttpResponse { status, bytes })
}

/// 本模块的测试。
///
/// **`pub(crate)` 是给 `infra/robots.rs` 用的**：它那边也有会改动全局限速器
/// 的用例（要访问网络），两边共用同一把 `GLOBAL_LOCK` 才不会互相干扰。
#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::mpsc as std_mpsc;

    /// 串行化会改动全局限速器的用例。
    ///
    /// `get()` 走的是全局限速器，两个用例并发跑会互相改间隔，
    /// 让「许可是否活到响应结束」的断言变得不确定。
    pub(crate) static GLOBAL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[test]
    fn split_url_extracts_origin_host_and_path() {
        let (origin, host, path) = split_url("https://a.com/feed.xml?x=1").expect("拆解");
        assert_eq!(origin, "https://a.com");
        assert_eq!(host, "a.com");
        assert_eq!(path, "/feed.xml?x=1");
    }

    #[test]
    fn split_url_keeps_port() {
        let (origin, host, path) = split_url("http://127.0.0.1:8080/feed.xml").expect("拆解");
        assert_eq!(origin, "http://127.0.0.1:8080");
        assert_eq!(host, "127.0.0.1");
        assert_eq!(path, "/feed.xml");
    }

    #[test]
    fn split_url_rejects_garbage() {
        let err = split_url("不是地址").expect_err("非法地址应失败");
        assert!(err.contains("地址格式不正确"), "错误文案应为中文：{err}");
        assert!(!err.contains("relative URL"), "不应出现英文原文：{err}");
        assert!(split_url("").is_err());
    }

    /// 同域名的两个请求**间隔不小于 min_interval**。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn same_host_requests_are_spaced() {
        let limiter = RateLimiter::new(Duration::from_millis(150));
        let start = Instant::now();
        let a = limiter.acquire("a.com").await;
        let first = start.elapsed();
        drop(a);
        let _b = limiter.acquire("a.com").await;
        let second = start.elapsed();
        let gap = second - first;
        assert!(
            gap >= Duration::from_millis(120),
            "同域名两次请求的间隔应不小于 min_interval，实际: {gap:?}"
        );
    }

    /// 同域名的两个请求**不重叠**：第一个还持有许可时，第二个拿不到。
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn same_host_permits_do_not_overlap() {
        let limiter = Arc::new(RateLimiter::new(Duration::from_millis(50)));
        let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
        let l1 = Arc::clone(&limiter);
        let holder = tokio::spawn(async move {
            let permit = l1.acquire("x.com").await;
            let _ = tx.send(()).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(permit);
        });
        rx.recv().await.expect("第一个请求应拿到许可");

        let l2 = Arc::clone(&limiter);
        let waiter = tokio::spawn(async move {
            let _permit = l2.acquire("x.com").await;
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !waiter.is_finished(),
            "同域名的第二个请求不应与第一个重叠"
        );
        holder.await.expect("持有者不应 panic");
        waiter.await.expect("等待者不应 panic");
    }

    /// 不同域名**不互相阻塞**。
    ///
    /// 间隔故意设成 **2 秒**、断言阈值 1 秒：如果两个域名真的被串行化了，
    /// 耗时会 ≥ 2 秒，断言稳稳地红；而正常情况下两个 `tokio::spawn`
    /// 几乎瞬间就完事，留出近 1 秒的余量——**机器负载高也不会 flaky**。
    ///
    /// （反过来，如果把间隔设成 500ms、阈值设成 400ms，
    /// CI 机器一忙就会假红——那种测试比没有测试更糟。）
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn different_hosts_do_not_serialize() {
        let limiter = Arc::new(RateLimiter::new(Duration::from_secs(2)));
        let start = Instant::now();
        let l1 = Arc::clone(&limiter);
        let l2 = Arc::clone(&limiter);
        let (a, b) = tokio::join!(
            tokio::spawn(async move {
                let _p = l1.acquire("a.com").await;
            }),
            tokio::spawn(async move {
                let _p = l2.acquire("b.com").await;
            })
        );
        a.expect("a 不应 panic");
        b.expect("b 不应 panic");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "不同域名不应互相等待"
        );
    }

    /// UA 里必须带产品 token。
    #[test]
    fn user_agent_carries_product_token() {
        // 先钉死「UA 必须是纯 ASCII」：带中文会让 `Client::builder().build()`
        // 直接失败，那样连请求都发不出去——网络相关的断言根本轮不到，
        // 报错会指不到根因上。
        assert!(
            USER_AGENT.is_ascii(),
            "UA 必须是纯 ASCII——HTTP 头值不允许非 ASCII 字节，否则所有请求都发不出去"
        );
        assert!(USER_AGENT.contains(UA_TOKEN));
    }

    /// `split_url` 的边界行为：方括号主机、默认端口、无路径、查询串。
    #[test]
    fn split_url_handles_edge_cases() {
        // 方括号主机（双栈地址）：host 与 origin 都带方括号。
        let (origin, host, path) = split_url("http://[::1]:8080/feed").expect("拆解");
        assert_eq!(origin, "http://[::1]:8080");
        assert_eq!(host, "[::1]");
        assert_eq!(path, "/feed");

        // 无路径 → 根路径。
        let (origin, host, path) = split_url("https://a.com").expect("拆解");
        assert_eq!(origin, "https://a.com");
        assert_eq!(host, "a.com");
        assert_eq!(path, "/");

        // 查询串原样保留。
        let (_, _, path) = split_url("https://a.com/p?x=1&y=2").expect("拆解");
        assert_eq!(path, "/p?x=1&y=2");

        // 默认端口不重复出现。
        let (origin, _, _) = split_url("http://a.com:80/x").expect("拆解");
        assert_eq!(origin, "http://a.com");
    }

    /// `split_url` 的错误文案必须是中文，且不含底层库的英文原文。
    #[test]
    fn split_url_error_messages_are_chinese() {
        let err = split_url("不是地址").expect_err("非法地址应失败");
        assert!(err.contains("地址格式不正确"), "错误文案应为中文：{err}");
        assert!(!err.contains("relative URL"), "不应出现英文原文：{err}");

        // 非 http/https 一律拒绝，不放行到请求阶段再炸。
        let err = split_url("ftp://a.com/f").expect_err("非 http/https 应失败");
        assert_eq!(err, "仅支持 http:// 或 https:// 地址");
    }

    /// `get()` 对坏地址必须给出中文错误，而不是底层库的英文原文。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn get_rejects_bad_address_with_chinese_message() {
        let err = err_text(get("ftp://a.com/feed").await);
        assert!(
            err.contains("仅支持 http:// 或 https://"),
            "错误文案应为中文：{err}"
        );

        let err = err_text(get("不是地址").await);
        assert!(err.contains("地址格式不正确"), "错误文案应为中文：{err}");
        assert!(!err.contains("relative URL"), "不应出现英文原文：{err}");
    }

    /// `get()` 必须真的把 UA 发出去，而且**许可要活到响应结束**。
    ///
    /// 这条同时钉住两件事：
    ///
    /// 1. **UA 真的发出去了**——只看常量自己包含 token 是假阳性，
    ///    把 builder 里的 `.user_agent(USER_AGENT)` 删掉它照样绿；
    ///    这里从**服务端**断言收到的请求头。
    /// 2. **许可活到了响应结束**——两个请求**并发**发起，
    ///    假服务端故意延迟 300ms 才回响应。许可持有到响应结束，
    ///    第二个请求要等第一个响应回来才发出（间隔 ≈300ms）；
    ///    许可提前释放的话第二个请求 50ms 就走了（间隔 ≈50ms）。
    ///    阈值取 200ms，两种实现的差距拉得开。
    ///
    /// 注意断言的是**到达服务端的时刻差**，不是「≥ min_interval」：
    /// 间隔本来就是按请求**开始**时刻算的，跟许可何时释放无关，
    /// 那样断言两种实现都会过，测试就废了。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn get_sends_user_agent_and_holds_permit_until_response_ends() {
        let _guard = GLOBAL_LOCK.lock().await;
        set_min_interval(Duration::from_millis(50));

        let body = b"<rss>ok</rss>".to_vec();
        let (addr, server) = start_fake_server(
            2,
            Duration::from_millis(300),
            vec![response_with_length(&body), response_with_length(&body)],
        );
        let url = format!("http://{addr}/feed");

        let results = tokio::join!(get(&url), get(&url));
        let recorded = server.join().expect("假服务不应 panic");
        // 先把全局状态恢复，再断言：断言失败时也不会污染别的用例。
        set_min_interval(MIN_INTERVAL);

        let (r1, r2) = (results.0, results.1);
        assert_eq!(r1.expect("第一个请求应成功").status, 200);
        assert_eq!(r2.expect("第二个请求应成功").text(), "<rss>ok</rss>");

        assert_eq!(recorded.len(), 2, "服务端应收到两个请求");

        // UA 真的发出去了（不是只断言常量本身）。
        // 「UA 必须是纯 ASCII」由 `user_agent_carries_product_token` 守着。
        for r in &recorded {
            assert_eq!(
                r.user_agent, USER_AGENT,
                "服务端收到的 User-Agent 应等于 USER_AGENT"
            );
            assert!(
                r.user_agent.contains(UA_TOKEN),
                "User-Agent 应带产品 token：{}",
                r.user_agent
            );
        }

        // 许可活到了响应结束：第二个请求必须等第一个响应回来才发出。
        let gap = recorded[1].at - recorded[0].at;
        assert!(
            gap >= Duration::from_millis(200),
            "第二个请求应等第一个响应结束（≈300ms）后才发出，实际间隔: {gap:?}"
        );
    }

    /// 响应体必须有上限：超了直接报错，不把几百 MB 读进内存。
    ///
    /// 两种情形都要挡住：
    /// - 声明了超大的 `Content-Length` → 读 body 之前就拦下；
    /// - 没声明 `Content-Length`（chunked）→ 只能靠流式累加拦下。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn get_rejects_oversized_body() {
        let _guard = GLOBAL_LOCK.lock().await;
        set_min_interval(Duration::from_millis(50));

        let too_big = vec![b'x'; MAX_BODY_BYTES + 1024];
        // 声明长度超限：客户端在读 body 之前就该拒绝，
        // 所以服务端只回一点点字节就够了。
        let declared = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            MAX_BODY_BYTES + 1024,
            "x".repeat(16)
        )
        .into_bytes();
        // chunked：没有声明长度，只能靠流式累加挡住。
        let chunked = response_chunked(&too_big);

        let (addr, server) = start_fake_server(2, Duration::ZERO, vec![declared, chunked]);
        let url = format!("http://{addr}/feed");

        let results = tokio::join!(get(&url), get(&url));
        let _ = server.join();
        set_min_interval(MIN_INTERVAL);

        for r in [results.0, results.1] {
            let err = err_text(r);
            assert!(
                err.contains("响应内容过大"),
                "应因响应体过大被拒，实际: {err}"
            );
        }
    }

    // ---- 假 HTTP 服务 ----

    /// 取 `Err` 里的文案。
    ///
    /// `HttpResponse` 没实现 `Debug`，所以用不了 `expect_err` / `unwrap_err`。
    fn err_text(r: Result<HttpResponse, String>) -> String {
        match r {
            Ok(_) => panic!("本应失败，却成功了"),
            Err(e) => e,
        }
    }

    /// 一次请求的记录。
    struct Recorded {
        /// 请求到达服务端的时刻。
        at: Instant,
        /// 服务端收到的 `User-Agent` 请求头。
        user_agent: String,
    }

    /// 启动一个假 HTTP 服务。
    ///
    /// 每个连接一个线程：记下到达时刻与 `User-Agent`，延迟 `delay` 后
    /// 原样回写 `responses` 里的 raw HTTP 报文。
    ///
    /// 返回本地地址与后台线程句柄（线程结束时带回全部请求记录）。
    ///
    /// **服务一定会结束**：accept 带截止时间，连接读写带超时。
    /// 否则客户端一旦没连上，测试就会永远挂住而不是报错。
    fn start_fake_server(
        requests: usize,
        delay: Duration,
        responses: Vec<Vec<u8>>,
    ) -> (SocketAddr, std::thread::JoinHandle<Vec<Recorded>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
        listener.set_nonblocking(true).expect("设为非阻塞");
        let addr = listener.local_addr().expect("读本地地址");
        let handle = std::thread::spawn(move || {
            let (tx, rx) = std_mpsc::channel::<Recorded>();
            let mut workers = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut accepted = 0usize;
            while accepted < requests && Instant::now() < deadline {
                match listener.accept() {
                    Ok((stream, _)) => {
                        accepted += 1;
                        let mut stream = stream;
                        // 客户端可能没连上：读写都得带超时，不能无限等。
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                        let tx = tx.clone();
                        let resp = responses.get(accepted - 1).cloned().unwrap_or_default();
                        workers.push(std::thread::spawn(move || {
                            let head = read_request_head(&mut stream);
                            let _ = tx.send(Recorded {
                                at: Instant::now(),
                                user_agent: user_agent_of(&head).unwrap_or_default(),
                            });
                            // 先写响应头，让客户端的 `send()` 立刻返回；
                            // 再延迟，最后写 body —— 只有这样，
                            // 「许可是否活到 body 读完」才在到达时刻上可区分。
                            let sep = [13u8, 10, 13, 10];
                            if let Some(i) = resp.windows(4).position(|w| w == sep).map(|i| i + 4)
                            {
                                let _ = stream.write_all(&resp[..i]);
                                let _ = stream.flush();
                                std::thread::sleep(delay);
                                let _ = stream.write_all(&resp[i..]);
                            } else {
                                std::thread::sleep(delay);
                                let _ = stream.write_all(&resp);
                            }
                            let _ = stream.flush();
                        }));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            drop(tx);
            let mut out: Vec<Recorded> = rx.iter().collect();
            out.sort_by_key(|r| r.at);
            for w in workers {
                let _ = w.join();
            }
            out
        });
        (addr, handle)
    }

    /// 读到 HTTP 请求头结束（`\r\n\r\n`）为止。
    fn read_request_head(stream: &mut TcpStream) -> String {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    /// 从请求头里取出 `User-Agent`。
    fn user_agent_of(head: &str) -> Option<String> {
        // 跳过请求行（它里面也可能带冒号）。
        head.lines().skip(1).find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("user-agent") {
                Some(value.trim().to_string())
            } else {
                None
            }
        })
    }

    /// 构造一个带 `Content-Length` 的响应。
    fn response_with_length(body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    /// 构造一个**不带** `Content-Length` 的 chunked 响应。
    fn response_chunked(body: &[u8]) -> Vec<u8> {
        let mut out =
            Vec::from(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\n\
                         Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                .as_slice());
        // 拆成 64KB 一块，模拟真实的分片传输。
        for part in body.chunks(64 * 1024) {
            out.extend_from_slice(format!("{:x}\r\n", part.len()).as_bytes());
            out.extend_from_slice(part);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"0\r\n\r\n");
        out
    }
}
