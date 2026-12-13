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

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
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

/// 假源站的 robots.txt：禁止抓 `/private`。
const ROBOTS: &str = "User-agent: *\nDisallow: /private\n";

/// 生成一个含 `n` 条条目的 RSS。
///
/// 条目的**标题与链接各不相同**——指纹是 `sha256(source_id | url | title)`，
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
fn start_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
    let port = listener.local_addr().expect("读本地地址").port();
    // 60 条条目的源：用来验「单源上限 50」会砍掉 10 条。
    // 用 `Arc` 是因为每个连接一个线程，闭包只能捕获**可共享**的引用。
    let big_feed = std::sync::Arc::new(feed_with_items(60));
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let big_feed = big_feed.clone();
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
                    "/feed.xml" | "/private/feed.xml" => {
                        ("200 OK", "application/rss+xml; charset=utf-8", FEED)
                    }
                    "/big/feed.xml" => (
                        "200 OK",
                        "application/rss+xml; charset=utf-8",
                        big_feed.as_str(),
                    ),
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

/// 建库 + 建人设 + 建源，返回 `(连接池, ip_id)`。
fn setup(port: u16, path: &str) -> (db::DbPool, i64) {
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
        // TempDir 在这里被 drop 会把库文件一起删掉——
        // 而连接池还在用那个文件。所以**泄漏这个目录**，
        // 让它活到测试进程结束（操作系统会回收临时目录）。
        std::mem::forget(dir);
        (pool, ip_id)
    }
}

/// **同一 RSS 重复采集不产生重复行** —— S2 的核心验收点。
#[tokio::test(flavor = "multi_thread")]
async fn repeated_collection_does_not_duplicate_rows() {
    // 限速间隔调短，否则每个请求要等 2 秒
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (pool, ip_id) = setup(port, "/feed.xml");

    // 第一次采集：全部是新增
    let first = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;
    assert!(
        first.errors.is_empty(),
        "首次采集不该有错误，实际: {:?}",
        first.errors
    );
    assert_eq!(first.fetched, 2, "应抓到 2 条，实际报告: {first:?}");
    assert_eq!(first.inserted, 2, "首次应新增 2 条，实际报告: {first:?}");
    assert_eq!(first.updated, 0);

    {
        let conn = db::conn(&pool).expect("取连接");
        assert_eq!(material::count(&conn, ip_id).expect("计数"), 2);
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

    {
        let conn = db::conn(&pool).expect("取连接");
        assert_eq!(
            material::count(&conn, ip_id).expect("计数"),
            2,
            "重复采集后行数不应增加"
        );
    }
}

/// robots.txt 禁止的路径**不能被抓**。
#[tokio::test(flavor = "multi_thread")]
async fn robots_disallow_blocks_collection() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (pool, ip_id) = setup(port, "/private/feed.xml");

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

    let conn = db::conn(&pool).expect("取连接");
    assert_eq!(material::count(&conn, ip_id).expect("计数"), 0);
}

/// 采来的素材要有分类、有热度分、有发布时间。
#[tokio::test(flavor = "multi_thread")]
async fn collected_materials_are_classified_and_scored() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (pool, ip_id) = setup(port, "/feed.xml");
    collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;

    let list = material::list(&pool, ip_id, None, None).expect("列素材");
    assert_eq!(list.len(), 2);

    // 标题含「踩坑」→ 避雷内容
    let avoid = list.iter().find(|m| m.title.contains("踩坑")).expect("应有一条踩坑素材");
    assert_eq!(avoid.category.as_deref(), Some("避雷内容"));
    assert!(avoid.hot_score.is_some(), "采集来的素材应打分");
    assert!(
        avoid.published_at.is_some(),
        "有 pubDate 的条目应存下发布时间"
    );
    assert_eq!(avoid.source, "rss");
    assert!(avoid.fingerprint.is_some(), "采集来的素材必须有指纹");
}

/// **单源条数上限真的会砍条目，而且报告里说得出来**。
///
/// 60 条 → 单源上限 50 → 库里 50 行，报告里 `truncated = 10`。
///
/// `truncated` 的**非零值**只能在端到端里观测到（单元测试里那条纯函数
/// 只能验算术本身）——所以这条是 `truncated` 唯一的真实判别力来源。
#[tokio::test(flavor = "multi_thread")]
async fn entries_beyond_the_per_source_limit_are_truncated_and_reported() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (pool, ip_id) = setup(port, "/big/feed.xml");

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
