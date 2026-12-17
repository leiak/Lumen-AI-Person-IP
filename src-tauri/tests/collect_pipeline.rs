//! 端到端采集测试：本地起一个假 HTTP 服务，跑真实的采集链路。
//!
//! 守的是 S2 的核心验收点：**同一 RSS 重复采集不产生重复行**。
//!
//! 为什么不用 mock HTTP：`collect_all` 的价值恰恰在于把
//! 「robots 判定 → 取内容 → 解析 → 分类 → 打分 → 指纹 → upsert」
//! 串起来跑一遍。mock 掉 HTTP 就等于把最容易出错的那段（指纹与 upsert）
//! 留在测试之外。
//!
//! 为什么不连真实互联网：CI 不该依赖第三方站点，且真实站点会变。
//! 本地假服务的行为完全可控。
//!
//! **限速器是进程级全局的**：`http::set_min_interval` 改的是全局状态，
//! 所以**本文件所有用例必须设成同一个间隔**——不同值会在并行下互相覆盖，
//! 轻则请求被拖慢，重则出现「某个用例把间隔改回去」的时序依赖。
//! 现状：全部 10ms。
//!
//! 这里**刻意不引入锁**：集成测试是**另一个 crate**，
//! 拿不到 `infra/http.rs` 里那把 `#[cfg(test)] pub(crate)` 的 `GLOBAL_LOCK`
//! ——编译 lib 依赖时 `cfg(test)` 不开，那个模块根本不存在。
//! 靠上面那条「所有用例设同一个间隔」的约定就够了。
//!
//! **注意 `set_min_interval` 是「整体替换」限速器**（换成一个全新的
//! `RateLimiter`），不是「改一个间隔值」：在途请求握着旧限速器里的闸门，
//! 替换之后的新请求从新限速器拿到**另一条**闸门——同域名的两个请求
//! 在替换点前后可能重叠，「单域名并发恒为 1」在替换点是断的。
//! 所以本文件只固定间隔的**取值**（5 处都是 10ms），
//! **不靠它断任何时序**——请求间隔不是本文件要守的东西，
//! 这里只断业务结果（抓到几条、入库几条）。

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use ip_desk_lib::domain::{collector, material, source_config};
use ip_desk_lib::infra::{db, http};
use ip_desk_lib::models::SourceConfig;

/// 假源站返回的 RSS。
const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>本地测试源</title>
    <link>http://127.0.0.1/</link>
    <description>测试</description>
    <item>
      <title>踩坑实录：一次线上故障复盘</title>
      <link>http://127.0.0.1/post/1</link>
      <description>&lt;p&gt;这是&lt;b&gt;摘要&lt;/b&gt;&lt;/p&gt;</description>
      <pubDate>Tue, 01 Dec 2026 10:00:00 +0800</pubDate>
    </item>
    <item>
      <title>新版本发布：值得一看</title>
      <link>http://127.0.0.1/post/2</link>
      <description>另一条</description>
    </item>
  </channel>
</rss>"#;

/// 假源站**第 2 次起**都返回的 RSS：标题与链接**完全相同**，只有摘要换了。
///
/// 用来验「二次采集真的把行刷新了」，而不只是「报了个 `updated = 2`」——
/// `updated` 计数来自 upsert 的写前预读，把 `DO UPDATE` 改成 `DO NOTHING`
/// 它照样报 2。只有摘要真的变了，才能证明行被刷新过。
///
/// **指纹必须不变**：同 `source_id` + 同 url + 同 title → 同指纹 →
/// 仍是「更新」而不是「新增」，用例的语义不变。
const FEED_UPDATED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>本地测试源</title>
    <link>http://127.0.0.1/</link>
    <description>测试</description>
    <item>
      <title>踩坑实录：一次线上故障复盘</title>
      <link>http://127.0.0.1/post/1</link>
      <description>&lt;p&gt;这是&lt;b&gt;更新后的摘要&lt;/b&gt;&lt;/p&gt;</description>
      <pubDate>Tue, 01 Dec 2026 10:00:00 +0800</pubDate>
    </item>
    <item>
      <title>新版本发布：值得一看</title>
      <link>http://127.0.0.1/post/2</link>
      <description>另一条（已更新）</description>
    </item>
  </channel>
</rss>"#;

/// 假源站的 robots.txt：禁止抓 `/private`。
const ROBOTS: &str = "User-agent: *\nDisallow: /private\n";

/// **慢端点**返回的 RSS：只有 1 条条目。
///
/// 用来测「撞上总时长上限」那条分支：这个端点会**真的睡够**
/// （见 `start_server` 里的 `SLOW_DELAY`），于是测试可以传一个
/// **明确小于**它耗时的上限，把那条分支真的走一遍。
const SLOW_FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>慢源</title>
    <link>http://127.0.0.1/</link>
    <description>测试</description>
    <item>
      <title>慢源的一条：耗时足够长</title>
      <link>http://127.0.0.1/slow/1</link>
      <description>慢源的摘要</description>
    </item>
  </channel>
</rss>"#;

/// **一个「既无标题又无链接」的源**：两个条目都没有 `<title>`，也没有 `<link>`。
///
/// 这两个条目的指纹**必然相同**（`sha256(source_id \x1f "" \x1f "(无标题)")`）
/// → upsert 会把它们**合并成一行**。
const COLLAPSED_FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
<channel>
<title>无标题无链接源</title>
<link>http://127.0.0.1/</link>
<description>测试</description>
<item><description>第一个没有标题也没有链接的条目</description></item>
<item><description>第二个没有标题也没有链接的条目</description></item>
</channel>
</rss>"#;

/// 慢端点**真的睡多久**。
///
/// **必须真的睡**（而不是「假装慢」）：撞上限这条分支是靠
/// `Instant::elapsed()` 判的，端点不真的慢，测试就永远撞不上上限。
///
/// 取 **1.5 秒**：比测试用的上限（0.8 秒）**明确大**——
/// 不取「刚好卡在边界上」的值，那种值在机器负载高时会 flaky。
const SLOW_DELAY: Duration = Duration::from_millis(1500);

/// 生成一个含 `n` 条条目的 RSS。
///
/// 条目的**标题与链接各不相同**——指纹是 `sha256(source_id \x1f url \x1f title)`
/// （分隔符是单元分隔符 `\x1f`，不是 `|`；见 `domain/fingerprint.rs`），
/// 60 条如果都一样，会被去重成 1 行，就测不出「上限砍掉 10 条」了。
fn feed_with_items(n: usize) -> String {
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<rss version=\"2.0\">\n<channel>\n");
    s.push_str("<title>多条目源</title>\n<link>http://127.0.0.1/</link>\n<description>测试</description>\n");
    for i in 0..n {
        s.push_str(&format!(
            "<item><title>第 {i} 条：批量采集测试条目</title>\
             <link>http://127.0.0.1/post/{i}</link>\
             <description>第 {i} 条的摘要</description></item>\n"
        ));
    }
    s.push_str("</channel>\n</rss>");
    s
}

/// 起一个本地 HTTP 服务，返回端口号。
///
/// 服务是「一次请求一个线程」的极简实现——测试用不着更完整的 HTTP 语义。
///
/// **别把监听 socket 改成非阻塞**：Windows 上非阻塞监听 accept 出来的连接
/// **会继承非阻塞标志**，于是 `read()` 在数据还没到时立刻返回 `WouldBlock`，
/// 服务端读不到请求头就提前回响应再断开，客户端拿到 `ConnectionReset`——
/// 用例**随机变红**，而生产代码一点问题都没有。
/// 这个坑在 Task 9f 踩过一次（回归测试见 `infra/robots.rs` 里的
/// `accepted_connection_is_switched_back_to_blocking`）。
/// 这里的 `TcpListener::bind` 是**默认阻塞**的，结构上躲开了它——
/// 但别为了「性能」改成 `set_nonblocking(true)`。
/// 真要改成轮询式 accept，**必须紧跟一句 `stream.set_nonblocking(false)`**。
fn start_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
    let port = listener.local_addr().expect("读本地地址").port();
    // 60 条条目的源：用来验「单源上限 50」会砍掉 10 条。
    // 用 `Arc` 是因为每个连接一个线程，闭包只能捕获**可共享**的引用。
    let big_feed = Arc::new(feed_with_items(60));
    // `/feed.xml` 被请求了几次：第 1 次回原版，第 2 次起回「摘要换了」的版本。
    // 每次 `start_server()` 都是新实例，各用例互不干扰。
    let feed_hits = Arc::new(AtomicUsize::new(0));
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            // 读写超时：客户端连上却把请求头发一半就断时，
            // `read_line` 会**永久阻塞**，那个线程就泄漏到进程结束。
            // 设 10 秒（与 `infra/http.rs`、`infra/robots.rs` 的假服务同量级）。
            //
            // **必须在 `try_clone` 之前设**：克隆出来的句柄要继承这个超时。
            //
            // 设置失败**不 panic**：这只意味着「这个平台不支持读写超时」，
            // 服务照常工作，只是失去了「客户端半途断开时的线程保护」。
            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
            let big_feed = big_feed.clone();
            let feed_hits = feed_hits.clone();
            thread::spawn(move || {
                let Ok(clone) = stream.try_clone() else { return };
                let mut reader = BufReader::new(clone);
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() {
                    return;
                }
                let path = request_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                // 读掉剩余请求头，直到空行
                loop {
                    let mut header = String::new();
                    match reader.read_line(&mut header) {
                        Ok(0) => break,
                        Ok(_) => {
                            if header == "\r\n" || header == "\n" {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }

                let (status, content_type, body): (&str, &str, &str) = match path.as_str() {
                    "/robots.txt" => ("200 OK", "text/plain; charset=utf-8", ROBOTS),
                    "/feed.xml" => {
                        // 第 1 次回原版；第 2 次起回「同标题同链接、摘要换了」的版本。
                        let n = feed_hits.fetch_add(1, Ordering::SeqCst);
                        (
                            "200 OK",
                            "application/rss+xml; charset=utf-8",
                            if n == 0 { FEED } else { FEED_UPDATED },
                        )
                    }
                    "/private/feed.xml" => {
                        ("200 OK", "application/rss+xml; charset=utf-8", FEED)
                    }
                    "/collapsed/feed.xml" => (
                        "200 OK",
                        "application/rss+xml; charset=utf-8",
                        COLLAPSED_FEED,
                    ),
                    // **慢端点**：先真的睡够，再回响应。
                    // 睡在**这条连接的线程**里——每个连接一个线程，
                    // 所以不会挡住别的请求（`/robots.txt` 照常秒回）。
                    "/slow/feed.xml" => {
                        thread::sleep(SLOW_DELAY);
                        (
                            "200 OK",
                            "application/rss+xml; charset=utf-8",
                            SLOW_FEED,
                        )
                    }
                    "/big/feed.xml" => (
                        "200 OK",
                        "application/rss+xml; charset=utf-8",
                        big_feed.as_str(),
                    ),
                    // 其余路径（含 404 用例的 `/missing/feed.xml`）一律回 404。
                    _ => ("404 Not Found", "text/plain; charset=utf-8", "not found"),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            });
        }
    });
    port
}

/// 建库 + 建人设 + 建源，返回 `(临时目录, 连接池, ip_id)`。
///
/// **临时目录一起返回**，顺序由**调用点**保证：
/// 调用点写 `let (_dir, pool, ip_id) = setup(..)`——局部变量是
/// **逆声明顺序**析构的，于是 `pool` 先于 `_dir` 析构，连接先关、目录后删。
/// （元组本身是**按字段声明顺序**析构的，`TempDir` 排在第一位——
/// 直接把元组丢掉反而是目录先删。调用点必须按 `_dir, pool, ip_id` 的顺序接。）
///
/// 早先这里用 `std::mem::forget` 泄漏目录，理由是「连接池还在用那个文件」，
/// 但那会让每次跑测都往 `%TEMP%` 漏一批 db 文件。
/// `tests/ip_commands.rs` 与 `tests/material_commands.rs` 已经是这个写法。
fn setup(port: u16, path: &str) -> (tempfile::TempDir, db::DbPool, i64) {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let pool = db::open(&dir.path().join("ip.db")).expect("打开数据库");
    {
        let conn = db::conn(&pool).expect("取连接");
        conn.execute(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设')",
            [],
        )
        .expect("插入人设");
        let ip_id = conn.last_insert_rowid();
        source_config::save(
            &pool,
            &SourceConfig {
                id: 0,
                kind: "rss".to_string(),
                name: "本地源".to_string(),
                url: format!("http://127.0.0.1:{port}{path}"),
                category: None,
                weight: 1.0,
                enabled: true,
                created_at: None,
            },
        )
        .expect("保存采集源");
        (dir, pool, ip_id)
    }
}

/// 再加一个采集源，返回它的 id。
///
/// 源按 **id 升序**被采集（`source_config::list` 是 `ORDER BY id`），
/// 所以「先加的源先被采」——这决定了「第一个源很慢、第二个源快」
/// 那种场景的顺序。
fn add_source(pool: &db::DbPool, name: &str, url: &str) -> i64 {
    let saved = source_config::save(
        pool,
        &SourceConfig {
            id: 0,
            kind: "rss".to_string(),
            name: name.to_string(),
            url: url.to_string(),
            category: None,
            weight: 1.0,
            enabled: true,
            created_at: None,
        },
    )
    .expect("保存采集源");
    saved.id
}

/// **同一 RSS 重复采集不产生重复行** —— S2 的核心验收点。
#[tokio::test(flavor = "multi_thread")]
async fn repeated_collection_does_not_duplicate_rows() {
    // 限速间隔调短，否则每个请求要等 2 秒
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (_dir, pool, ip_id) = setup(port, "/feed.xml");

    // 第一次采集：全部是新增
    let first = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;
    assert!(
        first.errors.is_empty(),
        "首次采集不该有错误，实际: {:?}",
        first.errors
    );
    assert_eq!(first.fetched, 2, "应抓到 2 条，实际报告: {first:?}");
    assert_eq!(first.inserted, 2, "首次应新增 2 条，实际报告: {first:?}");
    assert_eq!(first.updated, 0, "首次不该有更新，实际报告: {first:?}");
    // **没砍条目时 `truncated` 就是 0**——守的是「`truncated` 恒非零」那类变异
    // （例如把 `truncated` 直接写成 `entries.len()`：首次采集就是 2 ≠ 0）。
    // 它与下面那句「`truncated` 不是 `fetched - inserted`」**分工不同**，两句都留。
    assert_eq!(
        first.truncated, 0,
        "首次采集没有条目被上限砍掉，truncated 应为 0，实际报告: {first:?}"
    );

    {
        let conn = db::conn(&pool).expect("取连接");
        assert_eq!(
            material::count(&conn, ip_id).expect("计数"),
            2,
            "首次采集后库里应有 2 行"
        );
        // 首次采到的是**原版**摘要（假服务第 1 次请求回 `FEED`）。
        let list = material::list(&pool, ip_id, None, None).expect("列素材");
        let row = list
            .iter()
            .find(|m| m.title.contains("踩坑"))
            .expect("应有一条踩坑素材");
        let summary = row.summary.as_deref().unwrap_or("");
        assert!(
            summary.contains("这是摘要"),
            "首次采集应拿到原始摘要，实际: {summary}"
        );
    }

    // 第二次采集：**全部是更新，行数不变**
    let second = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;
    assert!(
        second.errors.is_empty(),
        "二次采集不该有错误，实际: {:?}",
        second.errors
    );
    assert_eq!(second.fetched, 2, "仍应抓到 2 条，实际报告: {second:?}");
    assert_eq!(second.inserted, 0, "二次采集不应新增任何行，实际报告: {second:?}");
    assert_eq!(second.updated, 2, "二次采集应全部是更新，实际报告: {second:?}");

    // **`truncated` 不是 `fetched - inserted`**。
    //
    // 二次采集抓到 2 条、新增 0 条（全是更新），于是
    // `fetched - inserted = 2`，而正确的 `truncated = 0`
    // （2 条都没被单源上限砍掉）。这个样本**天然区分**两种语义：
    // 若把 `truncated` 算成 `fetched - inserted`，这里会报 2。
    //
    // 60 条那个用例区分不了——它 `fetched = 60 / inserted = 50`，
    // 两种算法都算 10，撞车了。
    //
    // **两条断言分工不同**：
    // - 这一句（`second.truncated == 0`）守的是「`truncated` **不是**
    //   `fetched - inserted`」——**只有它**能杀掉那个变异；
    // - 首次采集那句（`first.truncated == 0`）守的是「**没砍条目时
    //   `truncated` 就是 0**」——它杀掉「`truncated` 恒非零」那类变异。
    assert_eq!(
        second.truncated, 0,
        "没有条目被上限砍掉，truncated 应为 0（fetched - inserted = 2，不是 truncated），实际报告: {second:?}"
    );

    {
        let conn = db::conn(&pool).expect("取连接");
        assert_eq!(
            material::count(&conn, ip_id).expect("计数"),
            2,
            "重复采集后行数不应增加"
        );
        // **二次采集应真的刷新那一行**（假服务第 2 次请求回 `FEED_UPDATED`，
        // 标题与链接不变 → 指纹不变 → 仍是更新；摘要变了 → 行被刷新过）。
        //
        // 只断 `updated = 2` 验不了这件事：`updated` 计数来自 upsert 的写前预读，
        // 把 `DO UPDATE` 改成 `DO NOTHING` 它照样报 2。
        let list = material::list(&pool, ip_id, None, None).expect("列素材");
        let row = list
            .iter()
            .find(|m| m.title.contains("踩坑"))
            .expect("应有一条踩坑素材");
        let summary = row.summary.as_deref().unwrap_or("");
        assert!(
            summary.contains("更新后的摘要"),
            "二次采集应真的刷新摘要（DO UPDATE 生效），实际: {summary}"
        );
    }
}

/// robots.txt 禁止的路径**不能被抓**。
#[tokio::test(flavor = "multi_thread")]
async fn robots_disallow_blocks_collection() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (_dir, pool, ip_id) = setup(port, "/private/feed.xml");

    let report = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;
    assert_eq!(report.inserted, 0, "被 robots 禁止的路径不应入库");
    assert_eq!(report.fetched, 0, "被 robots 禁止的路径不应抓到内容");
    assert_eq!(
        report.errors.len(),
        1,
        "应记录一条错误，实际: {:?}",
        report.errors
    );
    assert!(
        report.errors[0].contains("robots"),
        "错误信息应说清是 robots 拦的，实际: {}",
        report.errors[0]
    );
    // **源级错误要计入 `failed_sources`**——命令层靠它区分
    // 「N 个源出错」与「N 处系统级问题」（`system_errors = errors.len() - failed_sources`）。
    // 这两个数必须同源同口径，否则用户会看到两个对不上的数字。
    assert_eq!(
        report.failed_sources, 1,
        "源级错误要计入 failed_sources（命令层靠它区分「源出错」与「系统级问题」），实际报告: {report:?}"
    );

    let conn = db::conn(&pool).expect("取连接");
    assert_eq!(
        material::count(&conn, ip_id).expect("计数"),
        0,
        "被 robots 禁止时库里不该有行"
    );
}

/// **源返回 404 时要说清是状态码问题**。
///
/// 守卫在 `collector.rs` 的 `resp.status >= 400`。
/// 以前它在整个仓库里**零覆盖**——删掉它，全部测试照样绿。
/// 真实场景：源搬家 / 下线 → 返回 404。
/// 不守的话，用户看到的是「内容不是合法的 RSS」——把「源没了」误报成「内容坏了」；
/// 要是 404 的正文碰巧能当 RSS 解析，垃圾素材还会被入库。
#[tokio::test(flavor = "multi_thread")]
async fn http_error_status_is_reported_as_such() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    // 假服务对这条路径回 404（`start_server` 的兜底分支）。
    let (_dir, pool, ip_id) = setup(port, "/missing/feed.xml");

    let report = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;
    assert_eq!(report.inserted, 0, "404 的源不该入库");
    assert_eq!(report.fetched, 0, "404 的源不该算抓到内容");
    assert_eq!(
        report.errors.len(),
        1,
        "应记录一条错误，实际: {:?}",
        report.errors
    );
    assert!(
        report.errors[0].contains("404"),
        "错误信息应说清是 404，实际: {}",
        report.errors[0]
    );
    // **源级错误要计入 `failed_sources`**——命令层靠它区分
    // 「N 个源出错」与「N 处系统级问题」（`system_errors = errors.len() - failed_sources`）。
    // 这两个数必须同源同口径，否则用户会看到两个对不上的数字。
    assert_eq!(
        report.failed_sources, 1,
        "源级错误要计入 failed_sources（命令层靠它区分「源出错」与「系统级问题」），实际报告: {report:?}"
    );

    let conn = db::conn(&pool).expect("取连接");
    assert_eq!(
        material::count(&conn, ip_id).expect("计数"),
        0,
        "404 的源不该往库里写任何行"
    );
}

/// 采来的素材要有分类、有热度分、有发布时间。
///
/// **两条素材都要断言**：只断第一条的话，分类器恒返回同一个桶（变异）
/// 照样全绿——第二条的分类与「没有 `pubDate` 也要打分」必须一起守。
#[tokio::test(flavor = "multi_thread")]
async fn collected_materials_are_classified_and_scored() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (_dir, pool, ip_id) = setup(port, "/feed.xml");
    let report = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;
    // 先断采集本身没出错：否则采集失败时下面只会报「0 != 2」，看不出根因。
    assert!(
        report.errors.is_empty(),
        "采集不该有错误，实际: {:?}",
        report.errors
    );

    let list = material::list(&pool, ip_id, None, None).expect("列素材");
    assert_eq!(list.len(), 2, "应采到 2 条素材，实际: {list:?}");

    // 标题含「踩坑」→ 避雷内容
    let avoid = list.iter().find(|m| m.title.contains("踩坑")).expect("应有一条踩坑素材");
    assert_eq!(
        avoid.category.as_deref(),
        Some("避雷内容"),
        "标题含「踩坑」应归到避雷内容，实际: {:?}",
        avoid.category
    );
    assert!(avoid.hot_score.is_some(), "采集来的素材应打分");
    assert!(
        avoid.published_at.is_some(),
        "有 pubDate 的条目应存下发布时间"
    );
    assert_eq!(avoid.source, "rss", "采集来的素材来源应是 rss");
    assert!(avoid.fingerprint.is_some(), "采集来的素材必须有指纹");
    // 摘要里的 HTML 要被剥成纯文本。
    let summary = avoid.summary.as_deref().unwrap_or("");
    assert!(summary.contains("这是摘要"), "摘要应被剥成纯文本，实际: {summary}");
    assert!(!summary.contains('<'), "摘要里的 HTML 标签应被剥掉，实际: {summary}");

    // 第二条：标题含「新版本」「发布」→ 热点选题；**没有 `pubDate`**。
    let other = list
        .iter()
        .find(|m| m.title.contains("新版本"))
        .expect("应有一条新版本素材");
    assert_eq!(
        other.category.as_deref(),
        Some("热点选题"),
        "标题含「新版本」「发布」应归到热点选题，实际: {:?}",
        other.category
    );
    assert!(
        other.hot_score.is_some(),
        "没有 pubDate 的条目也要打分（时效未知不等于不打分）"
    );
}

/// **撞上总时长上限**：已经入库的素材**必须保留**，计数不许丢。
///
/// 这条守的是「上限把采集掐断」这条分支的**后果**：
/// 以前上限写死成 180 秒，这条分支在测试里**根本跑不到**——
/// 把「已达上限」的文案改掉，没有一条测试会红。
///
/// **场景**：第一个源很慢（假服务真的睡 1.5 秒），第二个源很快。
/// 上限取 **0.8 秒**——**明确小于**慢源耗时，不取「刚好卡在边界上」的值
/// （那种值在机器负载高时会 flaky）。
///
/// 于是：第一个源处理完（素材入库、`inserted = 1`），
/// 进第二个源之前撞上限 → 第二个源**没被处理**。
///
/// **断言**：
/// - 第一个源的素材**确实在库里**（掐断**不许**回滚已入库的数据）；
/// - `inserted == 1`（计数不许丢）；
/// - `sources == 1`（第二个源没被处理）；
/// - 时限错误已记进报告（**不静默截断**）。
#[tokio::test(flavor = "multi_thread")]
async fn the_time_limit_stops_the_run_but_keeps_what_was_already_collected() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (_dir, pool, ip_id) = setup(port, "/slow/feed.xml");
    // 第二个源排在后面（源按 id 升序被采）。
    add_source(
        &pool,
        "第二个源",
        &format!("http://127.0.0.1:{port}/feed.xml"),
    );

    let report = collector::collect_all_with_limit(
        pool.clone(),
        ip_id,
        Duration::from_millis(800),
        |_pct, _msg| {},
    )
    .await;

    assert_eq!(
        report.inserted, 1,
        "第一个源的素材必须已入库（掐断不许回滚），实际报告: {report:?}"
    );
    assert_eq!(
        report.fetched, 1,
        "第一个源抓到 1 条，实际报告: {report:?}"
    );
    assert_eq!(
        report.sources, 1,
        "撞上限后第二个源不该被处理，实际报告: {report:?}"
    );
    assert!(
        report.errors.iter().any(|e| e.contains("总时长上限")),
        "撞上限必须记进报告的错误里（不许静默截断），实际: {:?}",
        report.errors
    );

    let conn = db::conn(&pool).expect("取连接");
    assert_eq!(
        material::count(&conn, ip_id).expect("计数"),
        1,
        "已入库的素材必须保留在库里"
    );
    let list = material::list(&pool, ip_id, None, None).expect("列素材");
    assert!(
        list.iter().any(|m| m.title.contains("慢源的一条")),
        "留下的是第一个源的素材，实际: {list:?}"
    );
}

/// **单源条数上限真的会砍条目，而且报告里说得出来**。
///
/// 60 条 → 单源上限 50 → 库里 50 行，报告里 `truncated = 10`。
///
/// `truncated` 的**非零值**只能在端到端里观测到（单元测试里那条纯函数
/// 只能验算术本身）——所以这条是 `truncated` 唯一的真实判别力来源。
/// （它验的是**非零值**；`truncated` 的**语义**由
/// `repeated_collection_does_not_duplicate_rows` 里那句 `truncated == 0` 钉住。）
#[tokio::test(flavor = "multi_thread")]
async fn entries_beyond_the_per_source_limit_are_truncated_and_reported() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (_dir, pool, ip_id) = setup(port, "/big/feed.xml");

    let report = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;
    assert!(
        report.errors.is_empty(),
        "采集不该有错误，实际: {:?}",
        report.errors
    );
    assert_eq!(report.fetched, 60, "应抓到 60 条，实际报告: {report:?}");
    assert_eq!(
        report.inserted, 50,
        "单源上限是 50，应只入库 50 条，实际报告: {report:?}"
    );
    assert_eq!(
        report.truncated, 10,
        "被上限砍掉的 10 条必须报出来，实际报告: {report:?}"
    );

    let conn = db::conn(&pool).expect("取连接");
    assert_eq!(
        material::count(&conn, ip_id).expect("计数"),
        50,
        "库里只该有 50 行"
    );
}

/// **既无标题又无链接的条目会合并成一行，报告里说得清合并了几条。**
///
/// 这是 `report.collapsed` 的**唯一真实判别力来源**：
/// `collapsed_count` 那个纯函数只验算术，删掉采集循环里
/// `report.collapsed += …` 那行，现有测试照样全绿。
///
/// **场景**：一个源，两个条目都没有标题也没有链接 → 指纹必然相同
/// → upsert 把它们合并成一行。
///
/// **断言**：
/// - `fetched == 2`（抓到了 2 条）；
/// - `collapsed == 2`（两条都合并了——**报告里那个数不是摆设**）；
/// - 库里只有 **1 行**（真的合并了，不只是报了个数）。
#[tokio::test(flavor = "multi_thread")]
async fn entries_without_title_or_link_are_merged_and_counted() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (_dir, pool, ip_id) = setup(port, "/collapsed/feed.xml");

    let report = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;

    assert_eq!(report.fetched, 2, "应抓到 2 条，实际报告: {report:?}");
    assert_eq!(report.collapsed, 2, "两条都该算合并，实际报告: {report:?}");

    let conn = db::conn(&pool).expect("取连接");
    assert_eq!(
        material::count(&conn, ip_id).expect("计数"),
        1,
        "同指纹的两个条目该合并成一行"
    );
}
