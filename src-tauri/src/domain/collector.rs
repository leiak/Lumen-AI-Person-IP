use std::time::{Duration, Instant};

use chrono::NaiveDateTime;
use feed_rs::model::Link;
use feed_rs::parser;

use crate::domain::{classify, fingerprint, material, score, source_config};
use crate::infra::db::{brief_db_error, conn, DbPool};
use crate::infra::{http, robots};
use crate::models::{CollectReport, Material, SourceConfig};

/// 单个源最多采集多少条。
///
/// 上限存在的理由：一个订阅源可能有几千条历史条目，全抓一遍既慢又没必要
/// （用户要的是**新**素材）。而且条目越多，单次采集的时长越容易撞上总时长上限。
pub const MAX_ENTRIES_PER_SOURCE: usize = 50;

/// 一次采集的总时长上限（秒）。
pub const COLLECT_TIME_LIMIT_SECS: u64 = 180;

/// 标题缺失时的兜底文案。
///
/// **它同时是「这条本来就没有标题」的标记**——
/// `collapsed_count` 靠它把「解析器补的标题」与「真标题」分开。
const NO_TITLE: &str = "(无标题)";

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
        //
        // **级别是 `warn!` 不是 `debug!`**：`lib.rs` 的 subscriber 钉在
        // `Level::INFO`，`debug!` 的事件**一行都出不来**——
        // 那句「只进日志」就成了一句假话。
        tracing::warn!(error = %e, "解析订阅源失败");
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
            .unwrap_or_else(|| NO_TITLE.to_string());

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
/// 三级优先级：
///
/// 1. `rel = "alternate"`（Atom 惯例）；
/// 2. **无 `rel` 的**——但这一档**只对 RSS 2.0 有效**：
///    `feed-rs` 解析 Atom 时会把**缺失 `rel`** 的 link **默认成 `"alternate"`**
///    （见 `feed-rs-3.1.0/src/parser/atom/mod.rs` 的
///    `// Default "rel" to "alternate" if not set`），
///    所以 Atom 条目里「无 rel」的链接在第 1 档就被挑走了，**永远进不到这一档**。
///    RSS 2.0 的 `<link>` 没有 `rel` 属性，`feed-rs` 也不给它补，
///    于是它的 `rel` 恒为 `None`——这一档就是给 RSS 用的。
/// 3. 兜底取第一条：条目只有 `rel = "self"` 之类的链接时才会走到这里
///    （第 1 档不匹配、第 2 档也不匹配，因为 `rel` 不是 `None`）。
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
        .map_err(|e| format!("开启写入事务失败: {}", brief_db_error(&e)))?;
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
        .map_err(|e| format!("提交写入事务失败: {}", brief_db_error(&e)))?;
    Ok((inserted, updated))
}

/// 抓一个源：robots 判定 → 取内容 → 解析。
async fn fetch_source(source: &SourceConfig) -> Result<Vec<FeedEntry>, String> {
    if !robots::check(&source.url).await? {
        return Err(format!(
            "robots.txt 不允许抓取该路径，已跳过: {}",
            source.url
        ));
    }
    let resp = http::get(&source.url).await?;
    if resp.status >= 400 {
        return Err(format!(
            "采集源返回状态码 {}: {}",
            resp.status, source.url
        ));
    }
    parse_feed(&resp.bytes)
}

/// 跑一轮采集。
///
/// **进度事件契约**（`on_progress` 收到 `(百分比, 说明)`）：
///
/// - **正常结束** → `(100, "采集完成")`；
/// - **一条 RSS 源都没有** → `(100, "没有可采集的源")`；
/// - **撞上总时长上限** → `(100, "采集已停止：达到总时长上限")`；
/// - **有源出错** → `(100, "采集结束：有 N 个源出错")`；
/// - **读源列表失败** → `(0, "采集未能开始：读取采集源失败")` /
///   `(0, "采集未能开始：读取采集源任务失败")`。
///
/// **百分比一律停在 100**——前端靠 `done` 标志判断结束（`Progress.done` 的语义是
/// 「最后一条」），不靠百分比；所以中途撞上限、被掐断，也照样是 100。
///
/// **这几条的 `done` 都是 `false`**——终态的 `done = true` 事件**由调用方
/// （命令层）发**，因为只有调用方知道任务结果（成功还是失败、采到几条）。
/// 本函数只负责把「进度走到哪儿了」讲清楚。
///
/// 百分比是「**已开始**的源数」占比，**不是「已完成」**——
/// 最后一个源一开始进度条就到 100%，随后可能还要等几十秒（下载与解析都在那之后）。
///
/// **必须在 tokio 运行时里调用**：内部用 `tokio::task::spawn_blocking` 做数据库调用。
/// 应用的异步运行时就是 tokio（命令层的任务就跑在上面）；单元测试里用 `#[tokio::test]`。
///
/// **总时长上限**是生产值（`COLLECT_TIME_LIMIT_SECS`）；
/// 想跑别的上限用 `collect_all_with_limit`。
pub async fn collect_all<F>(pool: DbPool, ip_id: i64, on_progress: F) -> CollectReport
where
    F: FnMut(u8, &str) + Send + 'static,
{
    collect_all_with_limit(
        pool,
        ip_id,
        Duration::from_secs(COLLECT_TIME_LIMIT_SECS),
        on_progress,
    )
    .await
}

/// 跑一轮采集，**总时长上限可注入**。
///
/// **为什么要能注入**：上限写死成 180 秒时，「撞上限」这条分支在测试里
/// **根本跑不到**——把「已达上限」那两句文案改成别的字，**没有一条测试会红**。
/// 上限做成参数之后，测试能传一个**明确小于**某个源耗时的值，
/// 把「被掐断」这条分支真的走一遍（并顺带验「已入库的素材保不保留」）。
///
/// **上限的秒数要用实际注入的那个值**：写死 180 的话，
/// 注入「0 秒」的测试会看到「已达总时长上限（180 秒）」——与实际不符。
///
/// 进度事件契约与 `collect_all` **完全一致**（见那个函数的注释）。
pub async fn collect_all_with_limit<F>(
    pool: DbPool,
    ip_id: i64,
    limit: Duration,
    mut on_progress: F,
) -> CollectReport
where
    F: FnMut(u8, &str) + Send + 'static,
{
    let start = Instant::now();
    let mut report = CollectReport::default();
    // 是否因总时长上限被中途掐断——收尾文案要按它区分「采集完成」与「被停止」。
    let mut hit_time_limit = false;
    // 出错的**源**数。
    //
    // 不能拿 `report.errors.len()` 当它：`errors` 里混着**非源级**错误
    // （读源列表失败、撞时长上限这两条也进 `errors`），
    // 拿总数报出来会把「系统级问题」说成「N 个源出错」。
    let mut failed_sources = 0usize;

    // 列出全部源（含停用的）——处理每个源之前再复查它的当前状态。
    let sources: Vec<SourceConfig> = {
        let p = pool.clone();
        match tokio::task::spawn_blocking(move || source_config::list(&p)).await {
            Ok(Ok(v)) => v,
            Ok(Err(msg)) => {
                report.errors.push(format!("读取采集源失败: {msg}"));
                // 提前返回也要发一条终态进度——否则调用方（前端）只看到 0%，
                // 不知道采集是「没能开始」还是「卡住了」。
                on_progress(0, "采集未能开始：读取采集源失败");
                // 源列表都没读到，一个源都没处理过 → 出错的源是 0 个。
                // 仍然显式写一遍：命令层的汇总文案要拿这个数与本函数收尾的
                // 「N 个源出错」对齐，两边必须同源同口径。
                report.failed_sources = failed_sources as i64;
                return report;
            }
            Err(e) => {
                // `JoinError` 的原文是英文的，不许进用户可见的 `errors`——
                // 它会被 `summarize_task` 串成一整句给用户看。原始信息只进日志。
                report.errors.push(crate::error::blocked_task_failed("读取采集源", &e));
                on_progress(0, "采集未能开始：读取采集源任务失败");
                report.failed_sources = failed_sources as i64;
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
        if start.elapsed() >= limit {
            report.errors.push(format!(
                "采集已达总时长上限（{} 秒），已停止",
                limit_secs(limit)
            ));
            hit_time_limit = true;
            break;
        }
        // 「处理过的源」——被停用而跳过的也算处理过（`skipped` 另计）。
        report.sources += 1;

        // 复查状态：用户在采集过程中把源停用了，就跳过它。
        //
        // **「读不到」与「读到但已停用」必须分成两条路**：
        // 连接池被占满 / 数据库忙 / 源被删掉，都会让这里读失败。
        // 若把读失败也当成「源被停用」，这个源会被计入 `skipped` 且**一条错误都不记**——
        // 命令层按 `errors` 是否为空判成败，于是任务被标成「成功」，
        // 用户却一条素材都没采到，而且**没有任何解释**。
        let live: Result<SourceConfig, String> = {
            let p = pool.clone();
            let id = source.id;
            match tokio::task::spawn_blocking(move || source_config::get(&p, id)).await {
                Ok(Ok(v)) => Ok(v),
                Ok(Err(e)) => Err(e),
                // blocking 任务本身失败（线程池炸了、任务被取消）也是「读不到」。
                // `JoinError` 的原文是英文的，不许进用户可见文案；原始信息只进日志。
                Err(e) => {
                    Err(crate::error::blocked_task_failed("读取源状态", &e))
                }
            }
        };
        match live {
            Ok(v) if v.enabled => {}
            Ok(_) => {
                // 读到后、确认它确实被停用了——这才是「跳过」。
                report.skipped += 1;
                done += 1;
                let pct = ((done * 100) / total) as u8;
                on_progress(pct, &format!("已跳过停用的源：{}", source.name));
                continue;
            }
            Err(msg) => {
                // 读不到源的状态——**记错误**，不算「跳过」。
                //
                // 这个源**没有**被计入 `report.skipped`（只有「读到且确实被停用」
                // 才算跳过），所以进度文案也不能说「已跳过」——进度说跳过、
                // 报告说 skipped = 0，两边对不上。改说「已放弃该源」。
                report.errors.push(format!("{}: 读取源状态失败——{msg}", source.name));
                failed_sources += 1;
                done += 1;
                let pct = ((done * 100) / total) as u8;
                on_progress(pct, &format!("读取源状态失败，已放弃该源：{}", source.name));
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
                // 单源条数上限砍掉的部分必须**报出来**：
                // 否则报告会写「抓到 300 条，新增 50 条」，用户以为丢了 250 条。
                report.truncated += truncated_count(entries.len(), materials.len());
                // **塌缩的条目也要报出来**：它们会互相覆盖、只剩一条，
                // 不报的话就是**静默丢数据**。
                //
                // **只数真正处理过的那一段**：`build_materials` 只取前
                // `MAX_ENTRIES_PER_SOURCE` 条，被上限砍掉的那些**根本没入库**，
                // 也就谈不上「合并」——数进去就是说了句假话。
                let taken = entries.len().min(MAX_ENTRIES_PER_SOURCE);
                report.collapsed += collapsed_count(&entries[..taken]) as i64;
                let p = pool.clone();
                let m = materials;
                match tokio::task::spawn_blocking(move || persist(&p, &m)).await {
                    Ok(Ok((ins, upd))) => {
                        report.inserted += ins as i64;
                        report.updated += upd as i64;
                    }
                    // `msg` 本身已经是完整的人话（"写入素材失败: 引用的数据不存在或已被删除"），
                    // 再套一层 "写入失败 " 就成了「写入失败 写入素材失败: …」。
                    Ok(Err(msg)) => {
                        report.errors.push(format!("{}: {msg}", source.name));
                        failed_sources += 1;
                    }
                    Err(e) => {
                        // 同上：`JoinError` 的英文原文只进日志，不进用户可见文案。
                        report.errors.push(format!(
                            "{}: {}",
                            source.name,
                            crate::error::blocked_task_failed("写入素材", &e)
                        ));
                        failed_sources += 1;
                    }
                }
            }
            Err(msg) => {
                report.errors.push(format!("{}: {msg}", source.name));
                failed_sources += 1;
            }
        }
    }

    // 收尾文案按**状态**取，不能一律「采集完成」：
    // - 一条源都没有 → 用户根本没配源，说「采集完成」是误导；
    // - 撞上总时长上限 → 是被**掐断**的，不是采完了；
    // - 有源出错 → 也得让用户知道有几个源没采成。
    //
    // 「撞上限」优先于「没有源」：源列表读得极慢（>180 秒）而撞上限时，
    // `report.sources` 还是 0（源还没轮到处理），此时说「没有可采集的源」
    // 会把「被掐断」说成「没配源」，比原来更糟。
    let final_text = if hit_time_limit {
        "采集已停止：达到总时长上限".to_string()
    } else if report.sources == 0 {
        "没有可采集的源".to_string()
    } else if failed_sources > 0 {
        format!("采集结束：有 {failed_sources} 个源出错")
    } else {
        "采集完成".to_string()
    };
    on_progress(100, &final_text);
    // 出错的源数写进报告：命令层的汇总文案要拿它来措辞，
    // 否则用户会先看到这里的「有 N 个源出错」、紧接着看到命令层的另一个数字。
    report.failed_sources = failed_sources as i64;
    report
}

/// 数一数这个源里有几条「既无标题又无链接」的条目。
///
/// **它们会塌缩成一行**：指纹是 `sha256(source_id || SEP || url || SEP || title)`，
/// 既无标题又无链接的条目指纹完全相同，于是
/// `ON CONFLICT(ip_id, fingerprint) DO UPDATE` 把它们**互相覆盖**——
/// 同一个源里有几条就只剩一条，其余静默消失。
///
/// **不改指纹公式**（改了会让所有现存素材的指纹全变，
/// 下次采集把每一行都重插一遍），改为**显式计数**：至少不静默。
///
/// **标题是解析器兜底出来的也算**：那是「本来就没有标题」的痕迹。
fn collapsed_count(entries: &[FeedEntry]) -> usize {
    entries
        .iter()
        .filter(|e| {
            let no_url = e.url.as_deref().map(str::trim).unwrap_or("").is_empty();
            let no_title = e.title.trim().is_empty() || e.title.trim() == NO_TITLE;
            no_url && no_title
        })
        .count()
}

/// 被单源条数上限砍掉的条目数。
///
/// 报告里必须有这个数：否则用户看到「抓到 300 条，新增 50 条」，
/// 会以为另外 250 条丢了。
fn truncated_count(entries_len: usize, materials_len: usize) -> i64 {
    entries_len.saturating_sub(materials_len) as i64
}

/// 把总时长上限渲染成「秒数」这几个字里的那个数。
///
/// **整数秒就渲染成整数**（180 秒 → `180`，不是 `180.0`），
/// 免得生产文案变成「已达总时长上限（180.0 秒）」。
/// 不到一秒的时限（小数）照实渲染（0.3 秒）——**不取整**，
/// 取整会把「0.3 秒」说成「0 秒」，与实际不符。
fn limit_secs(limit: Duration) -> String {
    let secs = limit.as_secs_f64();
    if secs.fract() == 0.0 {
        format!("{}", secs as u64)
    } else {
        format!("{secs}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::test_support;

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

    /// **被上限砍掉的条目数要算对**。
    ///
    /// 报告里必须有这个数：否则用户看到「抓到 60 条，新增 50 条」，
    /// 会以为另外 10 条丢了。
    ///
    /// 这条只守**算术本身**；`report.truncated` 在真实采集里的非零值，
    /// 由 `tests/collect_pipeline.rs`（端到端）用假 HTTP 服务喂 60 条条目来断言。
    #[test]
    fn truncated_count_is_the_difference_between_entries_and_materials() {
        assert_eq!(truncated_count(60, 50), 10, "砍掉 10 条");
        assert_eq!(truncated_count(50, 50), 0, "没砍就不该有数");
        // 防御：素材数不可能多于条目数（上限只会砍），
        // 但 `saturating_sub` 保证即使传反了也不会变成负数（负数会让报告自相矛盾）。
        assert_eq!(truncated_count(10, 50), 0, "不该算出负数");
    }

    /// 一段 Atom 样本：标题、`rel="alternate"` 链接、HTML 摘要与正文、
    /// 以及**故意不同**的 `<published>` / `<updated>`。
    ///
    /// **两条 link 的顺序是刻意的**：`rel="self"` 在前、`rel="alternate"` 在后——
    /// 只有这样，「优先挑 alternate」才是可测的：
    /// 若实现退化成「取第一条」，挑到的就会是 `self` 那条。
    const ATOM_SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Atom 测试源</title>
  <link href="https://example.com/"/>
  <updated>2026-12-01T08:00:00Z</updated>
  <entry>
    <title>Atom 条目</title>
    <id>tag:example.com,2026:1</id>
    <published>2026-11-15T10:30:00+08:00</published>
    <updated>2026-12-02T09:00:00+08:00</updated>
    <link rel="self" href="https://example.com/self"/>
    <link rel="alternate" href="https://example.com/alt"/>
    <summary type="html">&lt;p&gt;这是&lt;b&gt;摘要&lt;/b&gt;&lt;/p&gt;</summary>
    <content type="html">&lt;div&gt;正文&lt;/div&gt;</content>
  </entry>
</feed>"#;

    /// Atom 里**没有 `rel`** 的 link —— `feed-rs` 会把它默认成 `"alternate"`。
    const ATOM_NO_REL_SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Atom 无 rel</title>
  <link href="https://example.com/"/>
  <id>tag:example.com,2026:9</id>
  <updated>2026-12-03T09:00:00+08:00</updated>
  <entry>
    <title>无 rel 的条目</title>
    <id>tag:example.com,2026:2</id>
    <updated>2026-12-03T09:00:00+08:00</updated>
    <link href="https://example.com/norel"/>
    <link rel="alternate" href="https://example.com/alt"/>
  </entry>
</feed>"#;

    /// RSS 2.0 的条目里有**两条 `<link>`**——RSS 没有 `rel` 属性，
    /// `feed-rs` 也不给它补，于是两条的 `rel` 都是 `None`。
    const RSS_MULTI_LINK_SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>多链接源</title>
    <link>https://example.com</link>
    <description>测试</description>
    <item>
      <title>多链接条目</title>
      <link>https://example.com/first</link>
      <link>https://example.com/second</link>
      <description>描述</description>
    </item>
  </channel>
</rss>"#;

    /// 造一条素材（**不落库**）。
    fn material_stub(ip_id: i64, source_id: i64, title: &str, fp: &str) -> Material {
        Material {
            id: 0,
            ip_id,
            source: source_config::KIND_RSS.to_string(),
            source_id: Some(source_id),
            url: Some(format!("https://example.com/{fp}")),
            title: title.into(),
            summary: None,
            content: None,
            category: Some("干货素材".into()),
            hot_score: Some(1.0),
            used_count: 0,
            fingerprint: Some(fp.into()),
            published_at: Some("2026-12-01 10:00:00".into()),
            created_at: None,
        }
    }

    /// **整批必须回滚**：一条违规就得让这一批全部消失。
    ///
    /// 这条守的是 `persist` 的事务边界。以前把事务去掉（`let tx = &conn`、
    /// 不 commit）也能让所有测试通过——因为**没有一条测试检查过库里到底剩几行**。
    /// 现在造 3 条素材，第 2 条的 `source_id` 指向一个**不存在的源**
    /// （`material.source_id` 有外键指向 `source_config(id)`，
    /// 且每条连接都开了 `PRAGMA foreign_keys = ON`，违规必然触发），
    /// 断言**一条都不能留下**。
    #[test]
    fn persist_rolls_back_the_whole_batch_on_constraint_violation() {
        let (_dir, pool) = temp_pool();
        let ip_id = test_support::insert_ip_profile(&conn(&pool).expect("取连接")).expect("插入人设");
        let source_id = test_support::insert_source_config(
            &conn(&pool).expect("取连接"),
            "rss",
            "测试源",
            "https://example.com/feed.xml",
            true,
        )
        .expect("插入采集源");

        let batch = vec![
            material_stub(ip_id, source_id, "第一条", "fp-1"),
            // 第二条指向一个**不存在的源** → 外键违规
            material_stub(ip_id, 999_999, "第二条", "fp-2"),
            material_stub(ip_id, source_id, "第三条", "fp-3"),
        ];

        let err = persist(&pool, &batch).expect_err("外键违规应让整批失败");
        assert!(
            err.contains("引用的数据不存在或已被删除"),
            "错误文案应为可读中文，实际: {err}"
        );
        assert!(
            !err.contains("FOREIGN KEY"),
            "英文原文不许外泄给用户，实际: {err}"
        );

        let c = conn(&pool).expect("取连接");
        assert_eq!(
            material::count(&c, ip_id).unwrap(),
            0,
            "整批必须回滚：第一条也不能留下"
        );
    }

    /// **源权重真的影响热度分**。
    ///
    /// 把 `hot_score(source.weight, …)` 改成 `hot_score(1.0, …)`（源权重失效）
    /// 以前**所有测试照样绿**——因为没有任何一条断言过权重的效果。
    ///
    /// 用「7 天前发布」：时效系数正好是 `0.5^(7/7) = 0.5`，
    /// 于是分数唯一的变化来源就是权重，断言可以用**精确值**而不是近似值。
    #[test]
    fn source_weight_scales_the_hot_score() {
        let published = (now() - chrono::Duration::days(7))
            .format(score::TS_FORMAT)
            .to_string();
        let entry = FeedEntry {
            title: "同一条".into(),
            url: None,
            summary: None,
            content: None,
            published_at: Some(published),
        };

        let light = build_materials(1, &source_stub(1), std::slice::from_ref(&entry), now());
        let light_score = light[0].hot_score.expect("应打分");
        let mut heavy_source = source_stub(1);
        heavy_source.weight = 2.5;
        let heavy = build_materials(1, &heavy_source, &[entry], now());
        let heavy_score = heavy[0].hot_score.expect("应打分");

        assert!(
            (heavy_score - light_score * 2.5).abs() < 1e-6,
            "权重 2.5 的热度应是权重 1.0 的 2.5 倍，实际: {heavy_score} vs {light_score}"
        );
        // 顺带钉住具体值：0.5（时效）× 1.0 / 2.5（权重）。
        assert!(
            (light_score - 0.5).abs() < 1e-9,
            "权重 1.0 时分数应是 0.5，实际: {light_score}"
        );
        assert!(
            (heavy_score - 1.25).abs() < 1e-9,
            "权重 2.5 时分数应是 1.25，实际: {heavy_score}"
        );
    }

    /// **Atom 也要能解析**——模块注释声称支持 Atom，之前却一条 Atom 测试都没有。
    ///
    /// 断言：
    /// - `title` 取 `<title>`；
    /// - `url` 取 `rel="alternate"` 的 `<link>`；
    /// - `summary` / `content` 是**纯文本**（不含 `<` `>` 标签）；
    /// - `published_at` **优先于** `<updated>`（两者故意给了不同的值）。
    #[test]
    fn atom_feed_is_parsed() {
        let entries = parse_feed(ATOM_SAMPLE.as_bytes()).expect("解析 Atom");
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.title, "Atom 条目");
        assert_eq!(e.url.as_deref(), Some("https://example.com/alt"));

        let summary = e.summary.as_deref().expect("应有摘要");
        assert!(summary.contains("这是"), "摘要应保留文字，实际: {summary}");
        assert!(
            !summary.contains('<') && !summary.contains('>'),
            "摘要应转成纯文本，实际: {summary}"
        );
        let content = e.content.as_deref().expect("应有正文");
        assert!(content.contains("正文"), "正文应保留文字，实际: {content}");
        assert!(
            !content.contains('<') && !content.contains('>'),
            "正文应转成纯文本，实际: {content}"
        );

        // `<published>` 与 `<updated>` 给了不同的时刻，取到的必须是 `<published>`。
        // 期望值用 RFC3339 现场算，不写死本地时间串——那样会依赖跑测试的时区。
        let published_ts = chrono::DateTime::parse_from_rfc3339("2026-11-15T10:30:00+08:00")
            .expect("解析 published")
            .timestamp();
        let updated_ts = chrono::DateTime::parse_from_rfc3339("2026-12-02T09:00:00+08:00")
            .expect("解析 updated")
            .timestamp();
        let expected = score::format_local(published_ts).expect("格式化 published");
        let from_updated = score::format_local(updated_ts).expect("格式化 updated");
        assert_eq!(
            e.published_at.as_deref(),
            Some(expected.as_str()),
            "应取 <published> 而不是 <updated>"
        );
        assert_ne!(
            e.published_at.as_deref(),
            Some(from_updated.as_str()),
            "若取的是 <updated>，这条断言就会红"
        );
    }

    /// `pick_link` 的**第 1 档**：`rel = "alternate"` 优先。
    #[test]
    fn pick_link_prefers_the_alternate_link() {
        let entries = parse_feed(ATOM_SAMPLE.as_bytes()).expect("解析");
        assert_eq!(
            entries[0].url.as_deref(),
            Some("https://example.com/alt"),
            "应挑 rel=\"alternate\" 的那条，而不是 rel=\"self\""
        );
    }

    /// `pick_link` 的**第 2 档**：「无 `rel`」——**只对 RSS 2.0 有效**。
    ///
    /// RSS 2.0 的 `<link>` 没有 `rel` 属性，`feed-rs` 也不补，
    /// 于是两条链接的 `rel` 都是 `None`，第 2 档挑中**第一条**。
    #[test]
    fn pick_link_falls_back_to_the_first_rss_link() {
        let entries = parse_feed(RSS_MULTI_LINK_SAMPLE.as_bytes()).expect("解析");
        assert_eq!(
            entries[0].url.as_deref(),
            Some("https://example.com/first"),
            "RSS 的多条 <link>（都没有 rel）应挑第一条"
        );
    }

    /// `pick_link` 的**第 2 档**（「无 `rel`」）在**纯函数层面**的独立测试。
    ///
    /// 用 `feed-rs` 解析出来的 feed **测不出**这一档：
    /// - Atom 里缺失 `rel` 的 link 会被默认成 `"alternate"`，第 1 档就挑走了；
    /// - RSS 2.0 里所有 link 的 `rel` 都是 `None`，第 2 档挑中的正是第一条，
    ///   与第 3 档（兜底取第一条）**结果相同**，区分不出来。
    ///
    /// 所以这里直接构造 `Link` 列表：一个 `rel = "self"` 的 link 在前，
    /// 一个**无 `rel`** 的 link 在后——只有第 2 档能挑中后者。
    #[test]
    fn pick_link_prefers_a_link_without_rel_over_an_earlier_self_link() {
        let links = vec![
            Link {
                href: "https://example.com/self".into(),
                target: None,
                rel: Some("self".into()),
                media_type: None,
                href_lang: None,
                title: None,
                length: None,
            },
            Link {
                href: "https://example.com/plain".into(),
                target: None,
                rel: None,
                media_type: None,
                href_lang: None,
                title: None,
                length: None,
            },
        ];
        assert_eq!(
            pick_link(&links).as_deref(),
            Some("https://example.com/plain"),
            "「无 rel」的那条应优先于前面的 rel=\"self\""
        );
    }

    /// `pick_link` 的**第 3 档**：兜底取第一条。
    ///
    /// 条目里只有 `rel = "self"` 的链接时，第 1 档不匹配、第 2 档也不匹配
    /// （`rel` 不是 `None`），于是落到兜底。
    #[test]
    fn pick_link_falls_back_to_the_first_link_when_no_rel_matches() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>只有 self</title>
  <link href="https://example.com/"/>
  <id>tag:example.com,2026:8</id>
  <updated>2026-12-03T09:00:00+08:00</updated>
  <entry>
    <title>只有 self 的条目</title>
    <id>tag:example.com,2026:3</id>
    <updated>2026-12-03T09:00:00+08:00</updated>
    <link rel="self" href="https://example.com/self-only"/>
  </entry>
</feed>"#;
        let entries = parse_feed(xml.as_bytes()).expect("解析");
        assert_eq!(
            entries[0].url.as_deref(),
            Some("https://example.com/self-only"),
            "没有 alternate / 无 rel 时应兜底取第一条"
        );
    }

    /// **如实记录 `feed-rs` 的行为**：Atom 里缺失 `rel` 的 link 会被
    /// **默认成 `"alternate"`**，于是 `pick_link` 的第 2 档（「无 rel」）
    /// 对 Atom **永远不可达**——它早在第 1 档就被挑走了。
    ///
    /// 这条测试把「无 rel 的那条排第一时会被选中」钉住：
    /// 说明它是被当成 `alternate` 处理的，而不是掉到第 2 档。
    #[test]
    fn atom_link_without_rel_is_treated_as_alternate() {
        let entries = parse_feed(ATOM_NO_REL_SAMPLE.as_bytes()).expect("解析");
        assert_eq!(
            entries[0].url.as_deref(),
            Some("https://example.com/norel"),
            "Atom 里无 rel 的 link 被 feed-rs 默认成 alternate，应在第 1 档被选中"
        );
    }

    /// `collect_all` 在**一个源都没有**时也要走完流程并发终态进度。
    ///
    /// 这条路径**不联网**（没有源可采）。
    ///
    /// 收尾文案必须是「没有可采集的源」而不是「采集完成」——
    /// 用户没配源就点了采集，进度条瞬间 100% 还写着「采集完成」，
    /// 会以为已经采到东西了。
    #[tokio::test]
    async fn collect_all_with_no_sources_finishes_with_a_final_progress() {
        let (_dir, pool) = temp_pool();
        let ip_id = test_support::insert_ip_profile(&conn(&pool).expect("取连接")).expect("插入人设");

        // 回调签名是 `FnMut(u8, &str) + Send + 'static`，
        // 直接捕获 `&mut Vec` 不满足 `'static`——用 `Arc<Mutex<_>>`。
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u8, String)>::new()));
        let sink = seen.clone();
        let report = collect_all(pool.clone(), ip_id, move |pct, msg| {
            sink.lock().expect("锁进度").push((pct, msg.to_string()));
        })
        .await;

        assert_eq!(report.sources, 0, "没有源就不该处理任何源");
        assert!(report.errors.is_empty(), "不应有错误: {:?}", report.errors);
        assert_eq!(report.fetched, 0);
        assert_eq!(report.inserted, 0);
        assert_eq!(report.updated, 0);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.truncated, 0);

        let seen = seen.lock().expect("锁进度");
        assert!(!seen.is_empty(), "进度回调至少要被调用过一次");
        let last = seen.last().expect("应有最后一条进度");
        assert_eq!(
            *last,
            (100, "没有可采集的源".to_string()),
            "最后一条进度必须是终态 (100, 没有可采集的源)"
        );
    }

    /// **撞上总时长上限**这条分支必须真的被走到。
    ///
    /// 以前上限写死成 180 秒，这条分支在测试里**根本跑不到**——
    /// 把「已达上限」那两句文案改成别的字，全部测试照样全绿。
    ///
    /// 上限做成可注入之后，传 **0 秒**：第一个源还没轮到处理就被掐断。
    /// 于是这里能验三件事：
    /// 1. 收尾进度是「采集已停止：达到总时长上限」（**不是**「采集完成」）；
    /// 2. 报告里记着一条时限错误（**不静默截断**）；
    /// 3. **秒数用的是实际注入的上限**（0），不是写死的 180。
    ///
    /// **这条路径不联网**：上限检查在取内容之前。
    #[tokio::test]
    async fn collect_all_stops_when_the_time_limit_is_reached() {
        let (_dir, pool) = temp_pool();
        let ip_id = test_support::insert_ip_profile(&conn(&pool).expect("取连接")).expect("插入人设");
        // 库里**有一个源**——上限检查在循环**里面**，一个源都没有的话
        // 那个分支根本不会走到。
        test_support::insert_source_config(
            &conn(&pool).expect("取连接"),
            "rss",
            "源A",
            "https://example.com/feed.xml",
            true,
        )
        .expect("插入采集源");

        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u8, String)>::new()));
        let sink = seen.clone();
        let report = collect_all_with_limit(
            pool.clone(),
            ip_id,
            Duration::from_secs(0),
            move |pct, msg| {
                sink.lock().expect("锁进度").push((pct, msg.to_string()));
            },
        )
        .await;

        assert_eq!(report.sources, 0, "撞上限时一个源都没处理");
        assert_eq!(report.fetched, 0, "撞上限时不该抓到任何条目");
        assert_eq!(report.inserted, 0, "撞上限时不该入库任何条目");
        assert_eq!(
            report.errors.len(),
            1,
            "撞上限必须记一条错误（不许静默截断），实际: {:?}",
            report.errors
        );
        assert!(
            report.errors[0].contains("总时长上限"),
            "错误文案要说清是撞了总时长上限，实际: {}",
            report.errors[0]
        );
        assert!(
            report.errors[0].contains("0 秒"),
            "秒数要用**实际注入**的上限（这里是 0），不能写死 180，实际: {}",
            report.errors[0]
        );

        let seen = seen.lock().expect("锁进度");
        assert_eq!(
            *seen.last().expect("应有最后一条进度"),
            (100, "采集已停止：达到总时长上限".to_string()),
            "撞上限的收尾文案必须是「采集已停止：达到总时长上限」"
        );
    }

    /// `limit_secs` 的渲染：**整数秒不拖小数点**，小数照实渲染。
    ///
    /// 生产上限是 180 秒——写成「180.0 秒」的话，生产文案就变了样。
    #[test]
    fn the_time_limit_is_rendered_in_whole_seconds() {
        assert_eq!(limit_secs(Duration::from_secs(180)), "180");
        assert_eq!(limit_secs(Duration::from_secs(0)), "0");
        assert_eq!(limit_secs(Duration::from_millis(300)), "0.3");
    }

    /// `collect_all` 遇到**被停用的源**时：计入 `skipped`、**不记错误**、不发网络请求。
    ///
    /// 这条路径**不联网**：停用源在 fetch 之前就 `continue` 了。
    /// 以前把「复查停用」整段删掉，所有测试照样绿——因为没有一条断言过它。
    #[tokio::test]
    async fn collect_all_skips_a_disabled_source_without_fetching_it() {
        let (_dir, pool) = temp_pool();
        let ip_id = test_support::insert_ip_profile(&conn(&pool).expect("取连接")).expect("插入人设");
        {
            // 插一行 RSS 源，再把它**停用**（`enabled = 0`）。
            let c = conn(&pool).expect("取连接");
            let id = test_support::insert_source_config(
                &c,
                "rss",
                "停用的源",
                "https://example.com/feed.xml",
                true,
            )
            .expect("插入停用源");
            test_support::set_source_config_enabled(&c, id, false).expect("停用源");
        }

        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u8, String)>::new()));
        let sink = seen.clone();
        let report = collect_all(pool.clone(), ip_id, move |pct, msg| {
            sink.lock().expect("锁进度").push((pct, msg.to_string()));
        })
        .await;

        assert_eq!(report.sources, 1, "停用的源也算「处理过」");
        assert_eq!(report.skipped, 1, "停用的源应计入 skipped");
        assert!(
            report.errors.is_empty(),
            "停用不是错误，不该记进 errors: {:?}",
            report.errors
        );
        assert_eq!(report.fetched, 0, "停用源不联网，不该抓到任何条目");

        let seen = seen.lock().expect("锁进度");
        assert!(
            seen.iter().any(|(_, m)| m.contains("已跳过停用的源")),
            "进度里应出现「已跳过停用的源」，实际: {seen:?}"
        );
    }

    /// **空白标题与空白摘要都要被丢掉**。
    ///
    /// `feed-rs` 会把 `<title>   </title>` / `<description>   </description>`
    /// 解析成 `Some("")`（空白已被 trim 掉），于是：
    /// - 标题为空 → 必须退回用链接当标题（否则素材标题是空串）；
    /// - 摘要为空 → 必须整个丢掉（`None`），不能把空串存进库里。
    ///
    /// 以前把这两个 `.filter(|s| !s.is_empty())` 去掉，所有测试照样绿。
    #[test]
    fn blank_title_and_summary_are_dropped() {
        let xml = r#"<?xml version="1.0"?><rss version="2.0"><channel>
          <title>t</title><link>https://e.com</link><description>d</description>
          <item><title>   </title><link>https://e.com/x</link><description>   </description></item>
        </channel></rss>"#;
        let entries = parse_feed(xml.as_bytes()).expect("解析");
        assert_eq!(
            entries[0].title, "https://e.com/x",
            "空白标题应退回用链接，不能是空串"
        );
        assert!(
            entries[0].summary.is_none(),
            "空白摘要应整个丢掉，实际: {:?}",
            entries[0].summary
        );
    }

    /// **空 `href` 的链接不能用**。
    ///
    /// 挑链接时若不滤掉空 `href`，素材的 `url` 会变成空串——
    /// 指纹是按 `url` 算的，空串会让不同条目算出同一个指纹。
    ///
    /// **实际行为如实记录**：空的 `alternate` 会在**挑选阶段**被选中，
    /// 然后在**收尾阶段**被过滤掉，于是这条目的 `url` 是 `None`
    /// （而不是退回用下一条 `self` 链接）。
    #[test]
    fn empty_href_link_is_not_used() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>t</title><link href="https://e.com/"/><id>x</id><updated>2026-12-03T09:00:00+08:00</updated>
  <entry><title>空 href</title><id>y</id><updated>2026-12-03T09:00:00+08:00</updated>
    <link rel="alternate" href=""/>
  </entry>
</feed>"#;
        let entries = parse_feed(xml.as_bytes()).expect("解析");
        assert!(
            entries[0].url.is_none(),
            "空 href 不该变成 url，实际: {:?}",
            entries[0].url
        );
    }

    /// `persist` 的事务必须是 `IMMEDIATE`——否则并发写时会**立刻**失败。
    ///
    /// SQLite 的 `DEFERRED` 事务在「先读后写」时升级写锁**不会**调用 busy
    /// handler（SQLite 为避免死锁直接返回 SQLITE_BUSY），
    /// 于是另一条连接正持着写锁时，写入**立刻**报 "database is locked"；
    /// 而 `IMMEDIATE` 是在 `BEGIN` 处就取写锁，busy handler 会被调用、会**等**对方释放。
    ///
    /// 这条测试用**行为差异**来区分两者：另一条连接先持住写锁 200ms 再放掉，
    /// `persist` 必须**等出来并成功**（`IMMEDIATE` 的行为）；
    /// 换成 `DEFERRED` 就会立刻失败（写锁升级不吃 busy handler）。
    #[test]
    fn persist_waits_for_the_write_lock_instead_of_failing_immediately() {
        let (_dir, pool) = temp_pool();
        let ip_id = test_support::insert_ip_profile(&conn(&pool).expect("取连接")).expect("插入人设");
        let source_id = test_support::insert_source_config(
            &conn(&pool).expect("取连接"),
            "rss",
            "测试源",
            "https://example.com/feed.xml",
            true,
        )
        .expect("插入采集源");

        // 另一条连接（从池里取，但**不是** `persist` 用的那条）持住写锁。
        let blocker = conn(&pool).expect("取连接");
        test_support::begin_immediate(&blocker).expect("持住写锁");
        // 200ms 后放掉写锁。
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            test_support::commit(&blocker).expect("释放写锁");
        });

        let mats = vec![material_stub(ip_id, source_id, "一条", "fp-1")];
        let res = persist(&pool, &mats);
        releaser.join().expect("释放线程不应 panic");

        assert!(
            res.is_ok(),
            "IMMEDIATE 事务应等出写锁并写入成功，实际: {res:?}"
        );
    }

    /// 建一个**连接数极少、超时很短**的池，用来制造「取不到连接」。
    fn tiny_pool(
        path: &std::path::Path,
        max_size: u32,
        timeout: std::time::Duration,
    ) -> DbPool {
        let manager = r2d2_sqlite::SqliteConnectionManager::file(path)
            .with_init(test_support::init_connection);
        let pool = r2d2::Pool::builder()
            .max_size(max_size)
            .connection_timeout(timeout)
            .build_unchecked(manager);
        // 预热：build_unchecked 不等连接建立，先用宽松超时拿一条再放回池里。
        // 不预热的话，机器负载高时第一次 get() 会在短超时内直接超时——
        // 于是「故意制造的超时」和「连接还没建好」混在一起，测试就 flaky 了。
        {
            let warm = pool.get_timeout(std::time::Duration::from_secs(5)).expect("预热取连接");
            drop(warm);
        }
        pool
    }

    /// **读源列表失败时也必须发一条终态进度**。
    ///
    /// 以前这条路径是「一条进度都不发」的静默 return——命令层会补发终态事件，
    /// 但这个不对称没有任何文档说明，照抄这段代码就会做出「进度条永远停在 0%」的版本。
    ///
    /// 制造「读不到」的方式：把池里唯一的一条连接占住，让 `source_config::list`
    /// 取连接时超时。
    #[tokio::test]
    async fn collect_all_reports_a_final_progress_when_the_source_list_cannot_be_read() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("ip.db");
        // 先用正式路径建库并迁移。
        let _pool = crate::infra::db::open(&path).expect("打开数据库");
        // 再建一个只有 1 条连接、超时 100ms 的池。
        let pool = tiny_pool(&path, 1, std::time::Duration::from_millis(100));
        // 占住那唯一的一条连接——`collect_all` 就取不到连接了。
        let _held = pool.get().expect("取连接");

        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u8, String)>::new()));
        let sink = seen.clone();
        let report = collect_all(pool.clone(), 1, move |pct, msg| {
            sink.lock().expect("锁进度").push((pct, msg.to_string()));
        })
        .await;

        assert_eq!(report.errors.len(), 1, "读不到源列表应记一条错误");
        assert!(
            report.errors[0].contains("读取采集源失败"),
            "错误文案应说明原因，实际: {:?}",
            report.errors[0]
        );
        assert!(
            !report.errors[0].contains("timed out"),
            "英文原文不许外泄，实际: {:?}",
            report.errors[0]
        );

        let seen = seen.lock().expect("锁进度");
        assert!(!seen.is_empty(), "至少要发一条进度");
        assert_eq!(
            *seen.last().expect("最后一条进度"),
            (0, "采集未能开始：读取采集源失败".to_string()),
            "读不到源列表也要发一条终态进度"
        );
    }

    /// **读不到源的状态 ≠ 源被停用**。
    ///
    /// 以前这两种情况都走同一条分支（`skipped += 1`，**不记任何错误**），
    /// 于是「用户在采集途中把源删了」会被悄悄算成「跳过了一个停用的源」——
    /// 命令层按 `errors` 是否为空判成败，任务被标成**成功**，
    /// 用户却一条素材都没采到，而且**没有任何解释**。
    ///
    /// 这里用「采集途中把源删掉」复现：源 A 被停用（先被跳过），
    /// 进度回调里把源 B 删掉，于是 B 的状态复查读不到 → 必须**记错误**。
    /// 两条路径都不联网（A 被停用、B 读不到，都在 fetch 之前就 `continue` 了）。
    #[tokio::test]
    async fn collect_all_records_an_error_when_the_source_state_cannot_be_read() {
        let (_dir, pool) = temp_pool();
        let ip_id = test_support::insert_ip_profile(&conn(&pool).expect("取连接")).expect("插入人设");
        let a_id = test_support::insert_source_config(
            &conn(&pool).expect("取连接"),
            "rss",
            "源A",
            "https://example.com/feed.xml",
            true,
        )
        .expect("插入采集源");
        let b_id = test_support::insert_source_config(
            &conn(&pool).expect("取连接"),
            "rss",
            "源B",
            "https://example.com/feed.xml",
            true,
        )
        .expect("插入采集源");
        {
            // A 停用、B 启用。
            let c = conn(&pool).expect("取连接");
            test_support::set_source_config_enabled(&c, a_id, false).expect("停用 A");
        }

        // 回调在「A 已被跳过」的那一刻触发——正好是复查 B 之前。
        let pool_for_cb = std::sync::Arc::new(pool.clone());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u8, String)>::new()));
        let sink = seen.clone();
        let report = collect_all(pool.clone(), ip_id, move |pct, msg| {
            sink.lock().expect("锁进度").push((pct, msg.to_string()));
            // 把源 B 删掉——模拟「用户在采集途中删掉了源」。
            let c = conn(&pool_for_cb).expect("取连接");
            test_support::delete_source_config(&c, b_id).expect("删除源 B");
        })
        .await;

        assert_eq!(report.sources, 2, "两个源都算「处理过」");
        assert_eq!(report.skipped, 1, "只有真正被停用的 A 算 skipped");
        assert_eq!(
            report.errors.len(),
            1,
            "读不到 B 的状态必须记一条错误，实际: {:?}",
            report.errors
        );
        assert!(
            report.errors[0].contains("源B") && report.errors[0].contains("读取源状态失败"),
            "错误文案应指出是哪个源、读状态失败，实际: {:?}",
            report.errors[0]
        );
        assert_eq!(report.fetched, 0, "这两条路径都不联网");

        let seen = seen.lock().expect("锁进度");
        assert!(
            seen.iter().any(|(_, m)| m.contains("已跳过停用的源：源A")),
            "A 应被记成「跳过停用的源」，实际: {seen:?}"
        );
        assert!(
            seen.iter().any(|(_, m)| m.contains("读取源状态失败，已放弃该源：源B")),
            "B 应被记成「读取源状态失败，已放弃该源」，实际: {seen:?}"
        );
        // B 读不到状态 → **没**被计入 skipped（`skipped` 只算「确实被停用」），
        // 所以进度文案也不许说「已跳过」——两处口径必须一致。
        assert!(
            !seen.iter().any(|(_, m)| m.contains("读取源状态失败，已跳过")),
            "读不到状态的源没进 skipped，文案不该说「已跳过」，实际: {seen:?}"
        );
        // 收尾文案：有一个源出错 → 不能说「采集完成」。
        assert_eq!(
            *seen.last().expect("应有最后一条进度"),
            (100, "采集结束：有 1 个源出错".to_string()),
            "有源出错时收尾文案应报出出错源数"
        );
    }

    /// 写两次同一批素材，第二次全部是更新、行数不变。
    ///
    /// 这是 S2 的核心验收点之一（这里测的是写入层，
    /// 端到端的版本在 `tests/collect_pipeline.rs`）。
    #[test]
    fn persist_is_idempotent_for_same_batch() {
        let (_dir, pool) = temp_pool();
        let ip_id = test_support::insert_ip_profile(&conn(&pool).expect("取连接")).expect("插入人设");
        let source_id = test_support::insert_source_config(
            &conn(&pool).expect("取连接"),
            "rss",
            "测试源",
            "https://example.com/feed.xml",
            true,
        )
        .expect("插入采集源");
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

    /// 「既无标题又无链接」的条目会**塌缩成一行**。
    ///
    /// 指纹是 `sha256(source_id || SEP || url || SEP || title)`，
    /// 这类条目的指纹完全相同，于是 upsert 把它们**互相覆盖**——
    /// 同一个源里有几条就只剩一条，其余**静默**消失。
    ///
    /// **不改指纹公式**（改了会让所有现存素材的指纹全变，
    /// 下次采集把每一行都重插一遍），改为**显式计数**：至少不静默。
    #[test]
    fn collapsed_entries_are_counted() {
        let entries = [
            FeedEntry {
                title: "有标题".to_string(),
                url: Some("https://example.com/a".to_string()),
                summary: None,
                content: None,
                published_at: None,
            },
            FeedEntry {
                title: NO_TITLE.to_string(),
                url: None,
                summary: None,
                content: None,
                published_at: None,
            },
            FeedEntry {
                title: NO_TITLE.to_string(),
                url: None,
                summary: None,
                content: None,
                published_at: None,
            },
        ];
        assert_eq!(
            collapsed_count(&entries),
            2,
            "两条既无标题又无链接的条目应被计数"
        );
    }

    /// **有链接的条目不算塌缩**——指纹里有 url，不会撞。
    #[test]
    fn entries_with_a_link_are_not_counted_as_collapsed() {
        let entries = [FeedEntry {
            title: NO_TITLE.to_string(),
            url: Some("https://example.com/a".to_string()),
            summary: None,
            content: None,
            published_at: None,
        }];
        assert_eq!(collapsed_count(&entries), 0, "有链接的条目不该被算成塌缩");
    }

    /// **有标题但没链接的条目不算塌缩**。
    ///
    /// 塌缩的条件是「**既无标题又无链接**」：只有这种条目的指纹才**必然**相同
    /// （`sha256(source_id \x1f url \x1f title)`，url 与 title 都是空）。
    ///
    /// **这条用例是去掉的**：`collapsed_count` 里 `no_url && no_title` 退化成
    /// 只判 `no_url` 的话，原来那两条用例照样全绿——
    /// 「有标题」与「有链接」在样例里恰好同时成立，标题那一半没人盯着。
    /// 这里补上「有标题、没链接」这一种，两半就都钉住了。
    #[test]
    fn entries_with_a_title_but_no_link_are_not_counted_as_collapsed() {
        let entries = [FeedEntry {
            title: "有标题没链接".to_string(),
            url: None,
            summary: None,
            content: None,
            published_at: None,
        }];
        assert_eq!(
            collapsed_count(&entries),
            0,
            "有标题的条目指纹不是必然相同，不该算塌缩"
        );
    }
}
