//! 复盘：把周期内的发布数据与评论标签交给模型解读，产出一条「下一轮该怎么写」的指令。
//!
//! **模型只做解读，不做算数**：条数、阅读、点赞这些数字**由 Rust 侧查好**再写进提示词——
//! 模型算数会把 3 篇说成「很多篇」，而且没人能核对。
//!
//! **周期是一段日期区间**（`YYYY-MM-DD~YYYY-MM-DD`），不是 ISO 周号：
//! 周号对用户没有直观含义，而区间能一眼看懂「复盘的是哪几天」。
//!
//! **按日期部分比较，不按整串比较**：`substr(published_at, 1, 10) BETWEEN 起 AND 止`。
//! 整串比较时 `2026-12-24 10:00:00 > '2026-12-24'`——**区间最后一天会被整段漏掉**。

use chrono::{Duration, Local, NaiveDate};
use serde::Deserialize;

use crate::domain::llm_json;
use crate::infra::db::{brief_db_error, DbConn};
use crate::infra::llm::LlmRequest;
use crate::models::FeedbackDigest;

/// 一次复盘用多少 token。
pub const MAX_TOKENS: i64 = 2048;

/// 默认复盘周期：**最近 7 天**（含今天）。
///
/// **含今天**：复盘的是「刚发出去的那批」，不含今天的话，
/// 用户当天发的文章根本不在这次复盘里。
pub fn default_period() -> String {
    let end = Local::now().date_naive();
    let start = end - Duration::days(6);
    format!("{start}~{end}")
}

/// 解析周期文本，返回（起始日，结束日）。
///
/// **格式必须是 `YYYY-MM-DD~YYYY-MM-DD`**：起始日不晚于结束日。
pub fn parse_period(period: &str) -> Result<(NaiveDate, NaiveDate), String> {
    let trimmed = period.trim();
    let Some((from, to)) = trimmed.split_once('~') else {
        return Err("复盘周期的格式不对: 请用「起始日~结束日」，例：2026-12-18~2026-12-24".to_string());
    };
    let start = NaiveDate::parse_from_str(from.trim(), "%Y-%m-%d")
        .map_err(|_| "复盘周期的起始日期不对: 请写成 2026-12-18 这样的格式".to_string())?;
    let end = NaiveDate::parse_from_str(to.trim(), "%Y-%m-%d")
        .map_err(|_| "复盘周期的结束日期不对: 请写成 2026-12-24 这样的格式".to_string())?;
    if start > end {
        return Err("复盘周期的起始日期不能晚于结束日期".to_string());
    }
    Ok((start, end))
}

/// 周期里的一篇表现最好的文章。
#[derive(Debug, Clone, PartialEq)]
pub struct TopArticle {
    /// 文章标题。
    pub title: String,
    /// 阅读数（这个周期内该文章所有发布记录的合计）。
    pub views: i64,
    /// 点赞数。
    pub likes: i64,
    /// 评论条数。
    pub comments: i64,
}

/// 周期内的统计（**模型看到的全部事实**）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DigestStats {
    /// 发布条数。
    pub published: i64,
    /// 阅读合计。
    pub views: i64,
    /// 点赞合计。
    pub likes: i64,
    /// 收藏合计。
    pub saves: i64,
    /// 转发合计。
    pub shares: i64,
    /// 涨粉合计。
    pub fans: i64,
    /// 评论条数。
    pub comments: i64,
    /// 阅读最高的三篇。
    pub top_articles: Vec<TopArticle>,
    /// 情感倾向分布（中文标签 → 条数）。
    pub sentiments: Vec<(String, i64)>,
    /// 用户意图分布。
    pub intents: Vec<(String, i64)>,
    /// 话题类型分布。
    pub topics: Vec<(String, i64)>,
}

/// 复盘摘要的列。
///
/// **`get_by_period` 与 `list` 各查一遍同一组列**——
/// 列顺序改一次要改两处，少改一处就是「某个查询少读一列」的静默 bug。
const DIGEST_COLUMNS: &str =
    "id, ip_id, period, summary, directives, top_topics, bad_topics, created_at";

/// 把一行读成一条复盘摘要。
fn row_to_digest(row: &rusqlite::Row<'_>) -> rusqlite::Result<FeedbackDigest> {
    Ok(FeedbackDigest {
        id: row.get("id")?,
        ip_id: row.get("ip_id")?,
        period: row.get("period")?,
        summary: row.get("summary")?,
        directives: row.get("directives")?,
        top_topics: decode_topics(row.get("top_topics")?),
        bad_topics: decode_topics(row.get("bad_topics")?),
        created_at: row.get("created_at")?,
    })
}

/// 统计周期内的发布数据与评论标签。
///
/// **发布时间落在周期外的记录不计入**——`published_at` 是 `NULL` 的记录
/// **也算作「不在周期内」**：不知道哪天发的，就不能算进任何一段周期。
///
/// **评论按它所属的发布记录的时间算**：评论没有自己的发布时间列，
/// 只能挂在它那条发布记录上。
pub fn collect_stats(
    conn: &DbConn,
    ip_id: i64,
    start: NaiveDate,
    end: NaiveDate,
) -> Result<DigestStats, String> {
    let from = start.format("%Y-%m-%d").to_string();
    let to = end.format("%Y-%m-%d").to_string();

    let mut stats = DigestStats::default();

    // **总量**：一条发布记录算一条发布。
    {
        let mut stmt = conn
            .prepare(
                "SELECT COUNT(*),
                        COALESCE(SUM(pr.views), 0),
                        COALESCE(SUM(pr.likes), 0),
                        COALESCE(SUM(pr.saves), 0),
                        COALESCE(SUM(pr.shares), 0),
                        COALESCE(SUM(pr.fans), 0)
                 FROM publish_record pr
                 JOIN article a ON a.id = pr.article_id
                 WHERE a.ip_id = ?1
                   AND pr.published_at IS NOT NULL
                   AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3",
            )
            .map_err(|e| {
                tracing::error!(error = %e, "准备统计发布数据失败");
                format!("统计复盘数据失败: {}", brief_db_error(&e))
            })?;
        let row = stmt
            .query_row(rusqlite::params![ip_id, from, to], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })
            .map_err(|e| {
                tracing::error!(error = %e, "统计发布数据失败");
                format!("统计复盘数据失败: {}", brief_db_error(&e))
            })?;
        stats.published = row.0;
        stats.views = row.1;
        stats.likes = row.2;
        stats.saves = row.3;
        stats.shares = row.4;
        stats.fans = row.5;
    }

    // **评论条数**。
    {
        let mut stmt = conn
            .prepare(
                "SELECT COUNT(*)
                 FROM comment c
                 JOIN publish_record pr ON pr.id = c.record_id
                 JOIN article a ON a.id = pr.article_id
                 WHERE a.ip_id = ?1
                   AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3",
            )
            .map_err(|e| {
                tracing::error!(error = %e, "准备统计评论条数失败");
                format!("统计复盘数据失败: {}", brief_db_error(&e))
            })?;
        stats.comments = stmt
            .query_row(rusqlite::params![ip_id, from, to], |r| r.get::<_, i64>(0))
            .map_err(|e| {
                tracing::error!(error = %e, "统计评论条数失败");
                format!("统计复盘数据失败: {}", brief_db_error(&e))
            })?;
    }

    // **三组标签的分布**。
    stats.sentiments = label_distribution(conn, ip_id, &from, &to, SENTIMENT_SQL)?;
    stats.intents = label_distribution(conn, ip_id, &from, &to, INTENT_SQL)?;
    stats.topics = label_distribution(conn, ip_id, &from, &to, TOPIC_SQL)?;

    // **阅读最高的三篇**。
    stats.top_articles = top_articles(conn, ip_id, &from, &to)?;

    Ok(stats)
}

/// 查一组标签的分布。
///
/// **`sql` 是本文件里的三个常量之一**，不是用户输入——
/// 列名要拼进 SQL，所以不许拿外部字符串往里塞。
fn label_distribution(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
    sql: &str,
) -> Result<Vec<(String, i64)>, String> {
    let mut stmt = conn.prepare(sql).map_err(|e| {
        tracing::error!(error = %e, "准备统计标签分布失败");
        format!("统计复盘数据失败: {}", brief_db_error(&e))
    })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "统计标签分布失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取标签分布的一行失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?);
    }
    // **按条数从多到少**：模型先看到最常见的那种反馈。
    out.sort_by_key(|a| std::cmp::Reverse(a.1));
    Ok(out)
}

/// 情感倾向分布。
const SENTIMENT_SQL: &str = "
    SELECT c.sentiment, COUNT(*)
    FROM comment c
    JOIN publish_record pr ON pr.id = c.record_id
    JOIN article a ON a.id = pr.article_id
    WHERE a.ip_id = ?1
      AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
      AND c.sentiment IS NOT NULL
    GROUP BY c.sentiment";

/// 用户意图分布。
const INTENT_SQL: &str = "
    SELECT c.intent, COUNT(*)
    FROM comment c
    JOIN publish_record pr ON pr.id = c.record_id
    JOIN article a ON a.id = pr.article_id
    WHERE a.ip_id = ?1
      AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
      AND c.intent IS NOT NULL
    GROUP BY c.intent";

/// 话题类型分布。
const TOPIC_SQL: &str = "
    SELECT c.topic, COUNT(*)
    FROM comment c
    JOIN publish_record pr ON pr.id = c.record_id
    JOIN article a ON a.id = pr.article_id
    WHERE a.ip_id = ?1
      AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
      AND c.topic IS NOT NULL
    GROUP BY c.topic";

/// 查阅读最高的三篇。
fn top_articles(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
) -> Result<Vec<TopArticle>, String> {
    // **每篇文章的合计**：同一篇文章可能发在多个平台上，
    // 那是多条发布记录——要按文章合计，不是取最大的一条。
    let mut stmt = conn
        .prepare(
            "SELECT a.id, a.title,
                    COALESCE(SUM(pr.views), 0),
                    COALESCE(SUM(pr.likes), 0)
             FROM publish_record pr
             JOIN article a ON a.id = pr.article_id
             WHERE a.ip_id = ?1
               AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
             GROUP BY a.id, a.title
             ORDER BY 3 DESC, a.id ASC
             LIMIT 3",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备查表现最好的文章失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "查表现最好的文章失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?;
    let mut picked = Vec::new();
    for r in rows {
        picked.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取表现最好的文章的一行失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?);
    }
    if picked.is_empty() {
        return Ok(Vec::new());
    }

    // **每篇文章的评论条数**（单独一条 SQL：JOIN 之后再 GROUP 会把评论数放大）。
    let mut cstmt = conn
        .prepare(
            "SELECT pr.article_id, COUNT(*)
             FROM comment c
             JOIN publish_record pr ON pr.id = c.record_id
             JOIN article a ON a.id = pr.article_id
             WHERE a.ip_id = ?1
               AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
             GROUP BY pr.article_id",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备统计各文章评论数失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?;
    let crows = cstmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "统计各文章评论数失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?;
    let mut counts = Vec::new();
    for r in crows {
        counts.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取各文章评论数的一行失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?);
    }

    Ok(picked
        .into_iter()
        .map(|(id, title, views, likes)| {
            let comments = counts
                .iter()
                .find(|(aid, _)| *aid == id)
                .map(|(_, n)| *n)
                .unwrap_or(0);
            TopArticle {
                title,
                views,
                likes,
                comments,
            }
        })
        .collect())
}

/// 一条复盘结论（**模型给的内容**）。
#[derive(Debug, Clone, PartialEq)]
pub struct DigestContent {
    /// 整体情况。
    pub summary: String,
    /// 给下一轮的写作指令。
    pub directives: String,
    /// 表现好的话题。
    pub top_topics: Vec<String>,
    /// 表现差的话题。
    pub bad_topics: Vec<String>,
}

/// 模型给的那份 JSON（原始形状）。
///
/// **不用 `deny_unknown_fields`**：模型爱多给字段，
/// 那种多出来的东西不该让整次复盘失败。
/// （版本参数 `spec` 相反——那一份是**用户**给的，拼错键名必须报错。）
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawDigest {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    directives: String,
    #[serde(default)]
    top_topics: Vec<String>,
    #[serde(default)]
    bad_topics: Vec<String>,
}

/// 从模型输出里解析出复盘结论。
///
/// **模型客户端只有流式一种形态**（`infra/llm.rs`），没有「直接吐 JSON」的开关——
/// 所以先从整段文本里**抠出 JSON 对象**，再解析。
///
/// **`summary` 与 `directives` 都必须有内容**：空的话这份结论没法用，
/// 存进库后下一轮提示词里会出现一句空话。
pub fn parse_content(raw: &str) -> Result<DigestContent, String> {
    let json = llm_json::extract_json_object(raw)
        .ok_or_else(|| "模型没有返回可解析的结果".to_string())?;
    let value: serde_json::Value =
        serde_json::from_str(&json).map_err(|_| "模型返回的内容不是合法的 JSON".to_string())?;
    let parsed: RawDigest =
        serde_json::from_value(value).map_err(|_| "模型返回的内容不是一份复盘结论".to_string())?;
    let summary = parsed.summary.trim().to_string();
    let directives = parsed.directives.trim().to_string();
    if summary.is_empty() || directives.is_empty() {
        return Err("模型没有给出可用的复盘结论".to_string());
    }
    Ok(DigestContent {
        summary,
        directives,
        top_topics: clean_list(parsed.top_topics),
        bad_topics: clean_list(parsed.bad_topics),
    })
}

/// 去掉列表里的空白项。
fn clean_list(items: Vec<String>) -> Vec<String> {
    items
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 把复盘结论写进库（**同一个周期重跑就覆盖**）。
///
/// **`created_at` 不动**：它是「这行第一次建的时间」，不是「最后一次复盘的时间」。
/// `feedback_digest` **没有 `updated_at` 列**——加一列要写迁移 006，
/// **本切片不做**（登记成推迟项）。
pub fn save(
    conn: &DbConn,
    ip_id: i64,
    period: &str,
    content: &DigestContent,
) -> Result<FeedbackDigest, String> {
    // **话题列表存成 JSON 数组文本**：那一列是 TEXT。
    let top = serde_json::to_string(&content.top_topics).map_err(|e| {
        tracing::error!(error = %e, "序列化表现好的话题失败");
        "写入复盘摘要失败".to_string()
    })?;
    let bad = serde_json::to_string(&content.bad_topics).map_err(|e| {
        tracing::error!(error = %e, "序列化表现差的话题失败");
        "写入复盘摘要失败".to_string()
    })?;
    conn.execute(
        "INSERT INTO feedback_digest (ip_id, period, summary, directives, top_topics, bad_topics)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(ip_id, period) DO UPDATE SET
             summary = excluded.summary,
             directives = excluded.directives,
             top_topics = excluded.top_topics,
             bad_topics = excluded.bad_topics",
        rusqlite::params![
            ip_id,
            period,
            content.summary,
            content.directives,
            top,
            bad
        ],
    )
    .map_err(|e| {
        tracing::error!(error = %e, "写入复盘摘要失败");
        format!("写入复盘摘要失败: {}", brief_db_error(&e))
    })?;
    get_by_period(conn, ip_id, period)
}

/// 读某个周期的那一条复盘。
///
/// **「没有这一行」与「数据库出错」是两条不同的文案**——
/// 照 `domain/ip_profile.rs:105-111` 的成例：
/// 前者是「这个周期还没复盘过」，后者是「数据库正忙」，
/// 混成一条会把用户带偏。
fn get_by_period(
    conn: &DbConn,
    ip_id: i64,
    period: &str,
) -> Result<FeedbackDigest, String> {
    let sql = format!(
        "SELECT {DIGEST_COLUMNS} FROM feedback_digest WHERE ip_id = ?1 AND period = ?2"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| {
        tracing::error!(error = %e, "准备读取复盘摘要失败");
        format!("读取复盘摘要失败: {}", brief_db_error(&e))
    })?;
    let mut rows = stmt
        .query_map(rusqlite::params![ip_id, period], row_to_digest)
        .map_err(|e| {
            tracing::error!(error = %e, "读取复盘摘要失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        })?;
    match rows.next() {
        Some(row) => row.map_err(|e| {
            tracing::error!(error = %e, "读取复盘摘要的一行失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        }),
        None => Err("复盘摘要不存在".to_string()),
    }
}

/// 把库里那一列的 JSON 数组文本读回列表。
///
/// **读不出来就当空列表**：这一列是给模型生成的内容，
/// 坏了一列不该让整条复盘摘要打不开。
fn decode_topics(raw: Option<String>) -> Option<Vec<String>> {
    let text = raw?;
    if text.trim().is_empty() {
        return None;
    }
    match serde_json::from_str::<Vec<String>>(&text) {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::warn!(error = %e, "复盘摘要里的话题列表读不出来，当作空列表");
            None
        }
    }
}

/// 列出这个人设下的复盘摘要（**按周期倒序**：最近的在前）。
///
/// **按 `period` 排，不按 `created_at`**：`created_at` 是「这行第一次建的时间」，
/// 重跑同一个周期时它不动——按它排的话，重跑过的旧周期会排到新周期后面去。
pub fn list(conn: &DbConn, ip_id: i64, limit: i64) -> Result<Vec<FeedbackDigest>, String> {
    let sql = format!(
        "SELECT {DIGEST_COLUMNS} FROM feedback_digest
         WHERE ip_id = ?1 ORDER BY period DESC, id DESC LIMIT ?2"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| {
        tracing::error!(error = %e, "准备查询复盘摘要失败");
        format!("读取复盘摘要失败: {}", brief_db_error(&e))
    })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, limit], row_to_digest)
        .map_err(|e| {
            tracing::error!(error = %e, "查询复盘摘要失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取复盘摘要的一行失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        })?);
    }
    Ok(out)
}

/// 最近一条复盘的**反馈指令**（给下一轮提示词用）。
///
/// **没有复盘就返回 `None`**（不是错误）：那是「第一次生成」的正常状态。
///
/// **按 `period` 倒序取第一条**：周期是这段反馈真正对应的那段时间，
/// 比「哪一行先建的」更贴近语义。
pub fn latest_directives(conn: &DbConn, ip_id: i64) -> Result<Option<String>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT directives FROM feedback_digest
             WHERE ip_id = ?1 AND directives IS NOT NULL AND trim(directives) <> ''
             ORDER BY period DESC, id DESC LIMIT 1",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备查询最新反馈指令失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        })?;
    let mut rows = stmt
        .query_map([ip_id], |row| row.get::<_, String>(0))
        .map_err(|e| {
            tracing::error!(error = %e, "查询最新反馈指令失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        })?;
    match rows.next() {
        Some(row) => Ok(row.ok()),
        None => Ok(None),
    }
}

/// 拼复盘提示词。
///
/// **统计是 Rust 侧算好的**：模型只做解读。
pub fn build_request(
    stats: &DigestStats,
    period: &str,
    model: &str,
    temperature: f64,
    max_tokens: i64,
) -> LlmRequest {
    let mut body = String::new();
    body.push_str(&format!("发布条数：{}\n", stats.published));
    body.push_str(&format!(
        "阅读合计：{}　点赞合计：{}　收藏合计：{}　转发合计：{}　涨粉合计：{}\n",
        stats.views, stats.likes, stats.saves, stats.shares, stats.fans
    ));
    body.push_str(&format!("评论条数：{}\n", stats.comments));
    body.push_str("评论情感倾向分布：\n");
    body.push_str(&format_distribution(&stats.sentiments));
    body.push_str("评论用户意图分布：\n");
    body.push_str(&format_distribution(&stats.intents));
    body.push_str("评论话题类型分布：\n");
    body.push_str(&format_distribution(&stats.topics));
    body.push_str("阅读最高的几篇：\n");
    for a in &stats.top_articles {
        body.push_str(&format!(
            "- {}（阅读 {}，点赞 {}，评论 {}）\n",
            a.title, a.views, a.likes, a.comments
        ));
    }
    if stats.top_articles.is_empty() {
        body.push_str("- （无）\n");
    }

    let user = format!(
        "下面是 {period} 这一段时间的发布数据与评论标签统计。\n\
         请解读这些数据，给出下一轮写作的调整建议。\n\
         只输出一个 JSON 对象，形如 {{\"summary\": \"整体情况\", \"directives\": \"给下一轮的写作指令\", \"topTopics\": [\"表现好的话题\"], \"badTopics\": [\"表现差的话题\"]}}，不要输出别的。\n\
         数据如下：\n{body}"
    );
    LlmRequest {
        system: "你是内容复盘助手，只输出 JSON，不要解释。".to_string(),
        user,
        model: model.to_string(),
        temperature,
        max_tokens,
    }
}

/// 把一组分布写成「标签：条数」的行。
fn format_distribution(items: &[(String, i64)]) -> String {
    if items.is_empty() {
        return "- （无）\n".to_string();
    }
    let mut out = String::new();
    for (label, n) in items {
        out.push_str(&format!("- {label}：{n} 条\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::db::DbPool;

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造一个测试人设，返回它的 id。
    ///
    /// **造数走 `domain::test_support.rs`**：不调生产函数
    /// `ip_profile::save`——那是生产路径，将来它一变，
    /// 这个测试失败的原因就变成「人设保存失败」而不是「复盘行为不对」。
    fn seed_ip(pool: &DbPool) -> i64 {
        let c = crate::infra::db::conn(pool).expect("取连接");
        crate::domain::test_support::insert_ip_profile(&c).expect("插入人设")
    }

    /// 造一条「某天发布过、有一组平台数据」的文章。
    fn seed_publish(
        conn: &rusqlite::Connection,
        ip_id: i64,
        title: &str,
        published_at: &str,
        views: i64,
        likes: i64,
    ) -> i64 {
        let aid = crate::domain::test_support::insert_article(conn, ip_id, title, "正文").expect("建文章");
        let rid = crate::domain::test_support::insert_publish_record(conn, aid, "zhihu").expect("建发布记录");
        crate::domain::test_support::set_publish_record_published_at(conn, rid, published_at)
            .expect("写发布时间");
        crate::domain::test_support::set_publish_record_metrics(conn, rid, views, likes, 0, 0, 0)
            .expect("写平台数据");
        rid
    }

    fn period_of(s: &str) -> (NaiveDate, NaiveDate) {
        parse_period(s).expect("解析周期")
    }

    #[test]
    fn the_default_period_is_the_last_seven_days_including_today() {
        let p = default_period();
        let (start, end) = parse_period(&p).expect("默认周期要能解析");
        assert_eq!(end, Local::now().date_naive(), "默认周期要含今天");
        assert_eq!((end - start).num_days(), 6, "默认周期是 7 天（含今天）");
    }

    #[test]
    fn a_malformed_period_is_refused() {
        let err = parse_period("2026-12-18").expect_err("应该报错");
        assert!(err.contains("复盘周期的格式不对"), "实际: {err}");
        let err = parse_period("2026/12/18~2026/12/24").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
        let err = parse_period("2026-12-24~2026-12-18").expect_err("应该报错");
        assert!(err.contains("不能晚于结束日期"), "实际: {err}");
    }

    #[test]
    fn the_publish_data_inside_the_period_is_counted() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        seed_publish(&c, ip_id, "甲", "2026-12-20 10:00:00", 100, 10);
        seed_publish(&c, ip_id, "乙", "2026-12-24 10:00:00", 50, 5);
        seed_publish(&c, ip_id, "丙", "2026-12-10 10:00:00", 999, 99);

        let stats = collect_stats(&c, ip_id, period_of("2026-12-18~2026-12-24").0, period_of("2026-12-18~2026-12-24").1)
            .expect("统计");
        assert_eq!(stats.published, 2, "周期外的那篇不该算进来");
        assert_eq!(stats.views, 150);
        assert_eq!(stats.likes, 15);
        drop(dir);
    }

    #[test]
    fn an_article_on_the_last_day_of_the_period_is_not_missed() {
        // **按整串比较时 `2026-12-24 10:00:00 > '2026-12-24'`**，
        // 区间最后一天会被整段漏掉——这条钉住「按日期部分比较」。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        seed_publish(&c, ip_id, "最后一天", "2026-12-24 23:59:59", 10, 1);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 1, "最后一天那篇必须算进来");
        drop(dir);
    }

    #[test]
    fn a_record_without_a_publish_time_is_not_counted() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let aid = crate::domain::test_support::insert_article(&c, ip_id, "不知道哪天发的", "正文")
            .expect("建文章");
        crate::domain::test_support::insert_publish_record(&c, aid, "zhihu").expect("建发布记录");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 0, "不知道哪天发的，不该算进任何一段周期");
        drop(dir);
    }

    #[test]
    fn the_comments_are_counted_by_their_publish_record() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rid = seed_publish(&c, ip_id, "甲", "2026-12-20 10:00:00", 100, 10);
        crate::domain::test_support::insert_comment(&c, rid, "写得好", Some("positive"), Some("求更新"), Some("干货"))
            .expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.comments, 1);
        assert_eq!(stats.sentiments, vec![("positive".to_string(), 1)]);
        assert_eq!(stats.intents, vec![("求更新".to_string(), 1)]);
        assert_eq!(stats.topics, vec![("干货".to_string(), 1)]);
        drop(dir);
    }

    #[test]
    fn the_best_articles_are_totalled_per_article() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // 同一篇文章发在两个平台上：120 + 80 = 200。
        let aid = crate::domain::test_support::insert_article(&c, ip_id, "两平台", "正文").expect("建文章");
        for (platform, views) in [("zhihu", 120), ("wechat", 80)] {
            let rid = crate::domain::test_support::insert_publish_record(&c, aid, platform).expect("建发布记录");
            crate::domain::test_support::set_publish_record_published_at(&c, rid, "2026-12-20 10:00:00")
                .expect("写发布时间");
            crate::domain::test_support::set_publish_record_metrics(&c, rid, views, 1, 0, 0, 0)
                .expect("写平台数据");
        }
        seed_publish(&c, ip_id, "单平台", "2026-12-20 10:00:00", 150, 1);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.top_articles.len(), 2);
        assert_eq!(stats.top_articles[0].title, "两平台");
        assert_eq!(stats.top_articles[0].views, 200, "同一篇文章的多条发布记录要合计");
        drop(dir);
    }

    #[test]
    fn the_conclusion_given_by_the_model_is_parsed() {
        let raw = "```json\n{\"summary\": \"整体还行\", \"directives\": \"多用反例\", \"topTopics\": [\"反例\"], \"badTopics\": []}\n```";
        let out = parse_content(raw).expect("解析");
        assert_eq!(out.summary, "整体还行");
        assert_eq!(out.directives, "多用反例");
        assert_eq!(out.top_topics, vec!["反例".to_string()]);
        assert!(out.bad_topics.is_empty());
    }

    #[test]
    fn a_conclusion_without_the_essentials_is_refused() {
        let err = parse_content(r#"{"summary": "整体还行", "directives": "  "}"#).expect_err("应该报错");
        assert!(err.contains("模型没有给出可用的复盘结论"), "实际: {err}");
        let err = parse_content("模型只说了一句话").expect_err("应该报错");
        assert!(err.contains("模型没有返回可解析的结果"), "实际: {err}");
    }

    #[test]
    fn a_digest_conclusion_can_be_stored_and_read_back() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let content = DigestContent {
            summary: "整体还行".into(),
            directives: "多用反例".into(),
            top_topics: vec!["反例".into()],
            bad_topics: vec!["口号".into()],
        };
        let saved = save(&c, ip_id, "2026-12-18~2026-12-24", &content).expect("存");
        assert_eq!(saved.summary, "整体还行");
        assert_eq!(saved.top_topics, Some(vec!["反例".to_string()]));
        assert_eq!(saved.bad_topics, Some(vec!["口号".to_string()]));
        assert!(saved.created_at.is_some(), "创建时间应由数据库默认值填上");
        drop(dir);
    }

    #[test]
    fn re_running_the_same_period_overwrites_the_row() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let first = save(
            &c,
            ip_id,
            "2026-12-18~2026-12-24",
            &DigestContent {
                summary: "第一版".into(),
                directives: "第一版指令".into(),
                top_topics: vec![],
                bad_topics: vec![],
            },
        )
        .expect("存");
        let second = save(
            &c,
            ip_id,
            "2026-12-18~2026-12-24",
            &DigestContent {
                summary: "第二版".into(),
                directives: "第二版指令".into(),
                top_topics: vec![],
                bad_topics: vec![],
            },
        )
        .expect("存");
        assert_eq!(first.id, second.id, "同一个周期重跑要落在同一行");
        assert_eq!(second.summary, "第二版");
        let all = list(&c, ip_id, 10).expect("列");
        assert_eq!(all.len(), 1, "重跑不该多出一行");
        drop(dir);
    }

    #[test]
    fn the_list_is_ordered_by_period_descending() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        for p in ["2026-12-01~2026-12-07", "2026-12-18~2026-12-24"] {
            save(
                &c,
                ip_id,
                p,
                &DigestContent {
                    summary: "结论".into(),
                    directives: "指令".into(),
                    top_topics: vec![],
                    bad_topics: vec![],
                },
            )
            .expect("存");
        }
        let all = list(&c, ip_id, 10).expect("列");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].period, "2026-12-18~2026-12-24", "最近的周期要排在前面");
        drop(dir);
    }

    #[test]
    fn the_latest_directives_come_from_the_most_recent_period() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        assert!(latest_directives(&c, ip_id).expect("读").is_none(), "没有复盘时是「没有」，不是错误");
        for (p, d) in [
            ("2026-12-01~2026-12-07", "老指令"),
            ("2026-12-18~2026-12-24", "新指令"),
        ] {
            save(
                &c,
                ip_id,
                p,
                &DigestContent {
                    summary: "结论".into(),
                    directives: d.into(),
                    top_topics: vec![],
                    bad_topics: vec![],
                },
            )
            .expect("存");
        }
        assert_eq!(
            latest_directives(&c, ip_id).expect("读").as_deref(),
            Some("新指令")
        );
        drop(dir);
    }

    #[test]
    fn the_prompt_carries_the_figures() {
        let stats = DigestStats {
            published: 3,
            views: 300,
            likes: 30,
            saves: 10,
            shares: 5,
            fans: 2,
            comments: 7,
            top_articles: vec![TopArticle {
                title: "甲".into(),
                views: 100,
                likes: 10,
                comments: 3,
            }],
            sentiments: vec![("positive".into(), 5)],
            intents: vec![("求更新".into(), 2)],
            topics: vec![("干货".into(), 4)],
        };
        let req = build_request(&stats, "2026-12-18~2026-12-24", "m", 0.2, MAX_TOKENS);
        assert!(req.user.contains("2026-12-18~2026-12-24"), "提示词要带上周期");
        assert!(req.user.contains("发布条数：3"), "提示词要带上发布条数");
        assert!(req.user.contains("阅读合计：300"), "提示词要带上阅读合计");
        assert!(req.user.contains("positive：5 条"), "提示词要带上标签分布");
        assert!(req.user.contains("甲"), "提示词要带上表现最好的文章");
        assert!(req.user.contains("只输出一个 JSON 对象"), "提示词要说明输出格式");
    }

    #[test]
    fn a_missing_digest_says_so_in_chinese() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let err = get_by_period(&c, ip_id, "2026-12-18~2026-12-24").expect_err("应该报错");
        assert!(err.contains("复盘摘要不存在"), "实际: {err}");
        drop(dir);
    }

    #[test]
    fn a_digest_with_a_broken_topic_list_is_still_readable() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let id = crate::domain::test_support::insert_feedback_digest(
            &c,
            ip_id,
            "2026-12-18~2026-12-24",
            "结论",
            "指令",
        )
        .expect("建复盘摘要");
        crate::domain::test_support::set_feedback_digest_topics(&c, id, "{坏掉的")
            .expect("写坏话题列表");
        let d = get_by_period(&c, ip_id, "2026-12-18~2026-12-24").expect("读");
        assert!(
            d.top_topics.is_none(),
            "话题列表坏了一列，不该让整条复盘摘要打不开"
        );
        assert_eq!(d.summary, "结论", "坏的是话题列表，不是整条摘要");
        drop(dir);
    }

    #[test]
    fn the_empty_items_in_a_topic_list_are_dropped() {
        let raw = r#"{"summary": "整体还行", "directives": "多用反例", "topTopics": ["  反例  ", "   ", ""], "badTopics": []}"#;
        let out = parse_content(raw).expect("解析");
        assert_eq!(
            out.top_topics,
            vec!["反例".to_string()],
            "空项与首尾空格都要清掉"
        );
    }

    #[test]
    fn the_label_distribution_is_ordered_by_count() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rid = seed_publish(&c, ip_id, "甲", "2026-12-20 10:00:00", 100, 10);
        crate::domain::test_support::insert_comment(
            &c,
            rid,
            "第一条",
            Some("positive"),
            Some("求更新"),
            Some("干货"),
        )
        .expect("建评论");
        crate::domain::test_support::insert_comment(
            &c,
            rid,
            "第二条",
            Some("positive"),
            Some("求更新"),
            Some("干货"),
        )
        .expect("建评论");
        crate::domain::test_support::insert_comment(
            &c,
            rid,
            "第三条",
            Some("negative"),
            Some("质疑"),
            Some("观点"),
        )
        .expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.sentiments.len(), 2);
        assert_eq!(stats.sentiments[0].0, "positive", "条数多的要排在前面");
        assert_eq!(stats.sentiments[0].1, 2);
        assert_eq!(stats.sentiments[1].0, "negative");
        drop(dir);
    }

    #[test]
    fn a_digest_with_empty_directives_is_not_the_latest_one() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        save(
            &c,
            ip_id,
            "2026-12-01~2026-12-07",
            &DigestContent {
                summary: "旧结论".into(),
                directives: "老指令".into(),
                top_topics: vec![],
                bad_topics: vec![],
            },
        )
        .expect("存");
        save(
            &c,
            ip_id,
            "2026-12-18~2026-12-24",
            &DigestContent {
                summary: "新结论".into(),
                directives: "   ".into(),
                top_topics: vec![],
                bad_topics: vec![],
            },
        )
        .expect("存");
        assert_eq!(
            latest_directives(&c, ip_id).expect("读").as_deref(),
            Some("老指令"),
            "空的反馈指令不该被当成「最新指令」"
        );
        drop(dir);
    }
}
