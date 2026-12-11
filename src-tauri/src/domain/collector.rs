use std::time::{Duration, Instant};

use chrono::NaiveDateTime;
use feed_rs::model::Link;
use feed_rs::parser;

use crate::domain::{classify, fingerprint, material, score, source_config};
use crate::infra::db::{brief_error, conn, DbPool};
use crate::infra::{http, robots};
use crate::models::{CollectReport, Material, SourceConfig};

/// 单个源最多采集多少条。
///
/// 上限存在的理由：一个订阅源可能有几千条历史条目，全抓一遍既慢又没必要
/// （用户要的是**新**素材）。而且条目越多，单次采集的时长越容易撞上总时长上限。
pub const MAX_ENTRIES_PER_SOURCE: usize = 50;

/// 一次采集的总时长上限（秒）。
pub const COLLECT_TIME_LIMIT_SECS: u64 = 180;

/// 从 RSS / Atom 里解析出来的一条条目。
#[derive(Debug, Clone, PartialEq)]
pub struct FeedEntry {
    pub title: String,
    pub url: Option<String>,
    pub summary: Option<String>,
    pub content: Option<String>,
    /// 原文发布时间（`%Y-%m-%d %H:%M:%S`），解析不出来是 `None`。
    pub published_at: Option<String>,
}

/// 解析 feed 字节流为条目列表（**纯函数**，不联网）。
///
/// 支持 RSS 2.0 与 Atom（`feed-rs` 两种都认）。
pub fn parse_feed(bytes: &[u8]) -> Result<Vec<FeedEntry>, String> {
    let feed = parser::parse(bytes).map_err(|e| {
        // 英文原文只进日志，不进用户可见文案——
        // `CollectReport.errors` 会原样推给前端。
        tracing::debug!(error = %e, "解析订阅源失败");
        "订阅源返回的内容不是合法的 RSS/Atom".to_string()
    })?;
    let mut out = Vec::new();
    for entry in feed.entries {
        let title_raw = entry.title.map(|t| t.content);
        let summary_raw = entry.summary.map(|t| t.content);
        let content_raw = entry.content.and_then(|c| c.body);
        let url = pick_link(&entry.links);
        let published_at = entry
            .published
            .or(entry.updated)
            .and_then(|z| score::format_local(z.timestamp().as_second()));

        let title = title_raw
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .or_else(|| url.clone())
            .unwrap_or_else(|| "(无标题)".to_string());

        out.push(FeedEntry {
            title,
            url,
            summary: summary_raw
                .map(|s| classify::plain_text(&s))
                .filter(|s| !s.is_empty()),
            content: content_raw
                .map(|s| classify::plain_text(&s))
                .filter(|s| !s.is_empty()),
            published_at,
        });
    }
    Ok(out)
}

/// 挑条目的主链接。
///
/// 优先 `rel = "alternate"`（Atom 惯例），其次无 `rel` 的（RSS 惯例），
/// 最后退到第一条。
fn pick_link(links: &[Link]) -> Option<String> {
    links
        .iter()
        .find(|l| l.rel.as_deref() == Some("alternate"))
        .or_else(|| links.iter().find(|l| l.rel.is_none()))
        .or_else(|| links.first())
        .map(|l| l.href.trim().to_string())
        .filter(|h| !h.is_empty())
}

/// 把条目组装成待入库的素材（**纯函数**）。
pub fn build_materials(
    ip_id: i64,
    source: &SourceConfig,
    entries: &[FeedEntry],
    now: NaiveDateTime,
) -> Vec<Material> {
    entries
        .iter()
        .take(MAX_ENTRIES_PER_SOURCE)
        .map(|e| {
            // 标题与摘要都已是**纯文本**（`parse_feed` 用 `plain_text` 剥过），
            // 所以走纯文本入口——类型上不能传 HTML 进来。
            let category = classify::classify(
                classify::PlainText(&e.title),
                classify::PlainText(e.summary.as_deref().unwrap_or("")),
            );
            let hot = score::hot_score(source.weight, e.published_at.as_deref(), now);
            Material {
                id: 0,
                ip_id,
                source: source_config::KIND_RSS.to_string(),
                source_id: Some(source.id),
                url: e.url.clone(),
                title: e.title.clone(),
                summary: e.summary.clone(),
                content: e.content.clone(),
                category: Some(category.to_string()),
                hot_score: Some(hot),
                used_count: 0,
                fingerprint: Some(fingerprint::compute(
                    Some(source.id),
                    e.url.as_deref(),
                    &e.title,
                )),
                published_at: e.published_at.clone(),
                created_at: None,
            }
        })
        .collect()
}

/// 把素材写入数据库（**同步**，调用方负责放进 blocking 线程）。
///
/// 返回 `(新增数, 更新数)`。
///
/// **整批放在一个事务里**，三个理由：
/// - 只 fsync 一次，而不是每条一次（几十条素材的差别很明显）；
/// - 批要么全进要么全不进，不会留下「采了一半」的库；
/// - 「是否新增」的判定与写入在**同一个事务**里，与别的写入者不会打架
///   （SQLite 的写事务是串行的，`IMMEDIATE` 一上来就拿写锁，
///   不会出现「判定时不存在、写入时已被别人插进去」的竞态）。
///
/// 用 `Transaction::new_unchecked`（而不是 `conn.transaction()`）：
/// 它收 `&Connection`，不必把连接借成 `&mut`，而 `material::upsert`
/// 收的正是 `&rusqlite::Connection`——`&Transaction` 靠 deref 转换过去。
pub fn persist(pool: &DbPool, materials: &[Material]) -> Result<(usize, usize), String> {
    let conn = conn(pool)?;
    let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("开启写入事务失败: {}", brief_error(&e)))?;
    let mut inserted = 0usize;
    let mut updated = 0usize;
    for m in materials {
        let (_stored, is_new) = material::upsert(&tx, m)?;
        if is_new {
            inserted += 1;
        } else {
            updated += 1;
        }
    }
    tx.commit()
        .map_err(|e| format!("提交写入事务失败: {}", brief_error(&e)))?;
    Ok((inserted, updated))
}

/// 抓一个源：robots 判定 → 取内容 → 解析。
async fn fetch_source(source: &SourceConfig) -> Result<Vec<FeedEntry>, String> {
    if !robots::check(&source.url).await? {
        return Err(format!(
            "robots.txt 不允许抓取该路径，已跳过：{}",
            source.url
        ));
    }
    let resp = http::get(&source.url).await?;
    if resp.status >= 400 {
        return Err(format!(
            "采集源返回状态码 {}：{}",
            resp.status, source.url
        ));
    }
    parse_feed(&resp.bytes)
}

/// 跑一轮采集。
///
/// `on_progress` 收到 `(百分比, 说明)`，用于向前端推 `task://progress`。
/// 百分比是**粗粒度**的（按源数均分），不是精确到条。
///
/// **必须在 tokio 运行时里调用**：内部用 `tokio::task::spawn_blocking` 做数据库调用。
/// Tauri 的异步运行时就是 tokio，`tauri::async_runtime::spawn` 出来的任务满足这一点；
/// 单元测试里用 `#[tokio::test]`。
pub async fn collect_all<F>(pool: DbPool, ip_id: i64, mut on_progress: F) -> CollectReport
where
    F: FnMut(u8, &str) + Send + 'static,
{
    let start = Instant::now();
    let mut report = CollectReport::default();

    // 列出全部源（含停用的）——处理每个源之前再复查它的当前状态。
    let sources: Vec<SourceConfig> = {
        let p = pool.clone();
        match tokio::task::spawn_blocking(move || source_config::list(&p)).await {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                report.errors.push(format!("读取采集源失败: {e}"));
                return report;
            }
            Err(e) => {
                report.errors.push(format!("读取采集源任务失败: {e}"));
                return report;
            }
        }
    };

    // 百分比分母只算 **RSS 源**：非 RSS 源直接 `continue`，从不占 `done`，
    // 算进分母会让进度永远走不到 100%（最后靠兜底那条 100% 收尾）。
    let total = sources
        .iter()
        .filter(|s| s.kind == source_config::KIND_RSS)
        .count()
        .max(1);
    let mut done = 0usize;

    for source in sources {
        if source.kind != source_config::KIND_RSS {
            continue;
        }
        if start.elapsed() >= Duration::from_secs(COLLECT_TIME_LIMIT_SECS) {
            report.errors.push(format!(
                "采集已达总时长上限（{COLLECT_TIME_LIMIT_SECS} 秒），已停止"
            ));
            break;
        }
        // 「处理过的源」——被停用而跳过的也算处理过（`skipped` 另计）。
        report.sources += 1;

        // 复查状态：用户在采集过程中把源停用了，就跳过它。
        let live: Option<SourceConfig> = {
            let p = pool.clone();
            let id = source.id;
            match tokio::task::spawn_blocking(move || source_config::get(&p, id)).await {
                Ok(Ok(v)) => Some(v),
                _ => None,
            }
        };
        match live {
            Some(v) if v.enabled => {}
            _ => {
                report.skipped += 1;
                done += 1;
                let pct = ((done * 100) / total) as u8;
                on_progress(pct, &format!("已跳过停用的源：{}", source.name));
                continue;
            }
        }

        done += 1;
        let pct = ((done * 100) / total) as u8;
        on_progress(pct, &format!("正在采集：{}", source.name));

        match fetch_source(&source).await {
            Ok(entries) => {
                report.fetched += entries.len() as i64;
                let now = chrono::Local::now().naive_local();
                let materials = build_materials(ip_id, &source, &entries, now);
                let p = pool.clone();
                let m = materials;
                match tokio::task::spawn_blocking(move || persist(&p, &m)).await {
                    Ok(Ok((ins, upd))) => {
                        report.inserted += ins as i64;
                        report.updated += upd as i64;
                    }
                    Ok(Err(e)) => report.errors.push(format!("{}：写入失败 {e}", source.name)),
                    Err(e) => report.errors.push(format!("{}：写入任务失败 {e}", source.name)),
                }
            }
            Err(e) => report.errors.push(format!("{}：{e}", source.name)),
        }
    }

    on_progress(100, "采集完成");
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    const RSS_SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>测试源</title>
    <link>https://example.com</link>
    <description>测试</description>
    <item>
      <title>踩坑实录</title>
      <link>https://example.com/a</link>
      <description>&lt;p&gt;这是&lt;b&gt;摘要&lt;/b&gt;&lt;/p&gt;</description>
      <pubDate>Tue, 01 Dec 2026 10:00:00 +0800</pubDate>
    </item>
    <item>
      <title>普通一篇</title>
      <link>https://example.com/b</link>
      <description>没有时间</description>
    </item>
  </channel>
</rss>"#;

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    fn seed_ip(pool: &DbPool) -> i64 {
        let c = conn(pool).expect("取连接");
        c.execute(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设')",
            [],
        )
        .expect("插入人设");
        c.last_insert_rowid()
    }

    /// 插入一个采集源，返回它的 id。
    ///
    /// **必须真的插一行**：`material.source_id` 有外键指向 `source_config(id)`，
    /// 而每条连接都开了 `PRAGMA foreign_keys = ON`——
    /// 引用一个不存在的 source_id 会直接撞外键约束，素材一条都写不进去。
    fn seed_source(pool: &DbPool, name: &str) -> i64 {
        let c = conn(pool).expect("取连接");
        c.execute(
            "INSERT INTO source_config (kind, name, url)
             VALUES ('rss', ?1, 'https://example.com/feed.xml')",
            rusqlite::params![name],
        )
        .expect("插入采集源");
        c.last_insert_rowid()
    }

    /// 造一个采集源实体（**不落库**）。
    fn source_stub(id: i64) -> SourceConfig {
        SourceConfig {
            id,
            kind: source_config::KIND_RSS.to_string(),
            name: "测试源".into(),
            url: "https://example.com/feed.xml".into(),
            category: None,
            weight: 1.0,
            enabled: true,
            created_at: None,
        }
    }

    fn now() -> NaiveDateTime {
        NaiveDateTime::parse_from_str("2026-12-10 12:00:00", score::TS_FORMAT).unwrap()
    }

    #[test]
    fn parse_feed_reads_titles_links_and_summaries() {
        let entries = parse_feed(RSS_SAMPLE.as_bytes()).expect("解析");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "踩坑实录");
        assert_eq!(entries[0].url.as_deref(), Some("https://example.com/a"));
        assert!(entries[0].summary.as_deref().unwrap().contains("这是"));
    }

    /// 摘要里的 HTML 要转成纯文本再存。
    #[test]
    fn summaries_are_stripped_to_plain_text() {
        let entries = parse_feed(RSS_SAMPLE.as_bytes()).expect("解析");
        let s = entries[0].summary.as_deref().unwrap();
        assert!(!s.contains("<b>"), "摘要应转成纯文本，实际: {s}");
    }

    /// 解析出了发布时间。
    #[test]
    fn published_at_is_parsed() {
        let entries = parse_feed(RSS_SAMPLE.as_bytes()).expect("解析");
        let p = entries[0].published_at.as_deref().expect("应解析出发布时间");
        assert_eq!(p.len(), 19, "格式应为 YYYY-MM-DD HH:MM:SS，实际: {p}");
        assert!(entries[1].published_at.is_none(), "没有 pubDate 时应为 None");
    }

    #[test]
    fn parse_feed_rejects_garbage() {
        // 注意：不能用 `b"这不是 xml"`——字节串字面量只允许 ASCII，
        // 非 ASCII 会直接编译报错（`non-ASCII character in byte string literal`）。
        assert!(parse_feed("这不是 xml".as_bytes()).is_err());
    }

    /// 解析失败的文案必须是中文，且**不含底层库的英文原文**。
    ///
    /// 这条错误会原样进 `CollectReport.errors` 并推给前端，
    /// 用户一定看得见——英文原文（`unable to parse feed: ...`）不许外泄。
    #[test]
    fn parse_error_message_is_chinese() {
        let err = parse_feed("这不是 xml".as_bytes()).expect_err("垃圾内容应报错");
        assert!(err.contains("订阅源"), "错误文案应为中文：{err}");
        assert!(!err.contains("unable to parse"), "不应出现英文原文：{err}");
        assert!(!err.contains("no root element"), "不应出现英文原文：{err}");
        assert!(!err.contains("expected"), "不应出现英文原文：{err}");
    }

    /// 没有标题时退到链接，再没有就退到「(无标题)」。
    #[test]
    fn missing_title_falls_back() {
        let xml = r#"<?xml version="1.0"?><rss version="2.0"><channel>
          <title>t</title><link>https://e.com</link><description>d</description>
          <item><link>https://e.com/x</link></item>
        </channel></rss>"#;
        let entries = parse_feed(xml.as_bytes()).expect("解析");
        assert_eq!(entries[0].title, "https://e.com/x");

        let xml2 = r#"<?xml version="1.0"?><rss version="2.0"><channel>
          <title>t</title><link>https://e.com</link><description>d</description>
          <item><description>只有描述</description></item>
        </channel></rss>"#;
        let entries = parse_feed(xml2.as_bytes()).expect("解析");
        assert_eq!(entries[0].title, "(无标题)");
    }

    /// 组装素材：分类、热度、指纹都要对。
    #[test]
    fn build_materials_sets_category_score_and_fingerprint() {
        let source = source_stub(7);
        let entries = parse_feed(RSS_SAMPLE.as_bytes()).expect("解析");
        let mats = build_materials(1, &source, &entries, now());
        assert_eq!(mats.len(), 2);
        assert_eq!(mats[0].source_id, Some(7));
        assert_eq!(mats[0].category.as_deref(), Some("避雷内容"));
        assert!(mats[0].hot_score.is_some(), "采集来的素材应打分");
        assert_eq!(
            mats[0].fingerprint,
            Some(fingerprint::compute(
                Some(7),
                Some("https://example.com/a"),
                "踩坑实录"
            ))
        );
    }

    /// 热度分必须真的随发布时间衰减——不是恒定值。
    ///
    /// 只断言 `hot_score.is_some()` 的话，写死一个常数也能过；
    /// 这里断言「早发布的更冷」。
    #[test]
    fn hot_score_decays_with_publish_time() {
        let source = source_stub(1);
        let old = FeedEntry {
            title: "旧".into(),
            url: None,
            summary: None,
            content: None,
            published_at: Some("2026-11-01 12:00:00".into()),
        };
        let fresh = FeedEntry {
            title: "新".into(),
            url: None,
            summary: None,
            content: None,
            published_at: Some("2026-12-10 11:00:00".into()),
        };
        let mats = build_materials(1, &source, &[old, fresh], now());
        let old_score = mats[0].hot_score.expect("应打分");
        let fresh_score = mats[1].hot_score.expect("应打分");
        assert!(
            fresh_score > old_score,
            "刚发布的应更热，实际: {fresh_score} vs {old_score}"
        );
    }

    /// 单个源的条目数有上限。
    #[test]
    fn build_materials_truncates_to_max_entries() {
        let source = source_stub(1);
        let entries: Vec<FeedEntry> = (0..(MAX_ENTRIES_PER_SOURCE as i64 + 10))
            .map(|i| FeedEntry {
                title: format!("条目{i}"),
                url: Some(format!("https://example.com/{i}")),
                summary: None,
                content: None,
                published_at: None,
            })
            .collect();
        let mats = build_materials(1, &source, &entries, now());
        assert_eq!(mats.len(), MAX_ENTRIES_PER_SOURCE);
    }

    /// 写两次同一批素材，第二次全部是更新、行数不变。
    ///
    /// 这是 S2 的核心验收点之一（这里测的是写入层，
    /// 端到端的版本在 `tests/collect_pipeline.rs`）。
    #[test]
    fn persist_is_idempotent_for_same_batch() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let source_id = seed_source(&pool, "测试源");
        let source = source_stub(source_id);
        let entries = parse_feed(RSS_SAMPLE.as_bytes()).expect("解析");
        let mats = build_materials(ip_id, &source, &entries, now());

        let (ins, upd) = persist(&pool, &mats).expect("首次写入");
        assert_eq!((ins, upd), (2, 0));
        let (ins2, upd2) = persist(&pool, &mats).expect("二次写入");
        assert_eq!((ins2, upd2), (0, 2), "同一批素材二次写入应全是更新");

        let c = conn(&pool).expect("取连接");
        let n = material::count(&c, ip_id).expect("计数");
        assert_eq!(n, 2, "行数不应增加");
    }
}
