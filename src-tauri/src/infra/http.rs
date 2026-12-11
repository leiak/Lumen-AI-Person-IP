use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::Client;
use std::sync::RwLock;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// 采集器 User-Agent。
///
/// **必须带 `LumenPersonIP` token**：对方站长能一眼认出这是采集器，
/// 能联系、能解封。用 UA 冒充浏览器既不体面，也会让对方更难识别问题。
pub const USER_AGENT: &str = "LumenPersonIP/0.1 (个人品牌内容闭环系统)";

/// UA 里的产品 token。`robots.txt` 的分组也用它来匹配。
pub const UA_TOKEN: &str = "LumenPersonIP";

/// 同一域名的最小请求间隔。
pub const MIN_INTERVAL: Duration = Duration::from_secs(2);

/// 单个请求的超时。
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// 建立 TCP 连接的超时（比整体超时短，避免连接卡死拖住整个采集）。
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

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
pub fn split_url(url: &str) -> Result<(String, String, String), String> {
    let u = reqwest::Url::parse(url).map_err(|e| format!("解析地址失败 ({url}): {e}"))?;
    let scheme = u.scheme().to_string();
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
        let mut gates = self.gates.lock().expect("限速器锁中毒");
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
        let guard = LIMITER.read().expect("限速器锁中毒");
        if let Some(l) = guard.as_ref() {
            return Arc::clone(l);
        }
    }
    let mut guard = LIMITER.write().expect("限速器锁中毒");
    if guard.is_none() {
        *guard = Some(Arc::new(RateLimiter::new(MIN_INTERVAL)));
    }
    Arc::clone(guard.as_ref().expect("刚创建，不可能是 None"))
}

/// 覆盖全局限速器的请求间隔。**仅测试用**。
pub fn set_min_interval(interval: Duration) {
    let mut guard = LIMITER.write().expect("限速器锁中毒");
    *guard = Some(Arc::new(RateLimiter::new(interval)));
}

/// 全局 HTTP 客户端。
///
/// 复用同一个 client：连接池会被复用，少建 TLS 连接。
pub fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .user_agent(USER_AGENT)
                .timeout(REQUEST_TIMEOUT)
                .connect_timeout(CONNECT_TIMEOUT)
                .build()
                .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))
        })
        .as_ref()
        .map_err(|e| e.clone())
}

/// 发起一次 GET（**自动取得该域名的限速许可**）。
///
/// 许可在函数返回前一直持有，所以同域名的并发被限制为 1。
pub async fn get(url: &str) -> Result<HttpResponse, String> {
    let (_origin, host, _path) = split_url(url)?;
    let _permit = limiter().acquire(&host).await;
    let c = client()?;
    let resp = c
        .get(url)
        .send()
        .await
        .map_err(|e| format!("请求 {url} 失败: {e}"))?;
    let status = resp.status().as_u16();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("读取响应体失败 ({url}): {e}"))?;
    Ok(HttpResponse {
        status,
        bytes: bytes.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(split_url("不是地址").is_err());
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
        assert!(USER_AGENT.contains(UA_TOKEN));
    }
}
