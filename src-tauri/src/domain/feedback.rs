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
//!
//! **周期文本必须定宽**（`YYYY-MM-DD`，年份四位、月份与日期各两位）：
//! 周期文本是**排序键**——`list` 与 `latest_directives` 都按 `period` 排，
//! 定宽不成立的话字典序就不是时间序，
//! 唯一索引 `idx_digest_ip_period` 也是**文本**比较，
//! 同一段日期的两种写法会落成两行。
//!
//! **`published` 数的是发布记录，不是文章**：同一篇文章发在两个平台上，
//! 那就是**两次发布**——「发布了多少」是发布记录的事，不是文章的事。
//!
//! **周期排序实际按 `period` 的起始日**：周期文本是 `起始日~结束日`，
//! 字典序排下来就等于按起始日排（**结束日只在两段周期的起始日相同时才参与比较**——
//! 起始日不同的两段周期，字典序先比起始日就分出先后，结束日根本没机会上场）。

use chrono::{Duration, Local, NaiveDate};
use serde::Deserialize;

use crate::domain::llm_json;
use crate::infra::db::{brief_db_error, DbConn};
use crate::infra::llm::LlmRequest;
use crate::models::FeedbackDigest;

/// 一次复盘用多少 token。
pub const MAX_TOKENS: i64 = 2048;

/// 列表条数默认值。
pub const DEFAULT_LIMIT: i64 = 20;

/// 列表条数上限。
pub const MAX_LIMIT: i64 = 200;

/// 把传入的 limit 夹到 `[1, MAX_LIMIT]`；`None` 用默认条数。
///
/// **为什么要夹**：SQLite 里 `LIMIT -1` 是「不限量」——
/// 不夹就等于让前端决定要拉多少条，一个 `-1` 能把整张表拖回来。
///
/// **`Some(0)` 也夹到 1**：「0 条」在这个列表上没有意义
/// （要问「有没有复盘」有专门的 `latest_directives`），
/// 与仓库其它列表（`domain/article.rs` / `domain/material.rs`）用同一把尺子。
fn effective_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// 默认复盘周期：**最近 7 天**（含今天）。
///
/// **含今天**：复盘的是「刚发出去的那批」，不含今天的话，
/// 用户当天发的文章根本不在这次复盘里。
pub fn default_period() -> String {
    let end = Local::now().date_naive();
    let start = end - Duration::days(6);
    format!("{start}~{end}")
}

/// 判断一段日期文本是不是**定宽**的 `YYYY-MM-DD`，且**每一段都是 ASCII 数字**。
///
/// **为什么要自己校验**：chrono 的 `%Y-%m-%d` **照单全收 1~4 位**——
/// `26-12-20` 会被当成公元 26 年，`2026-1-2` 也能过。
/// 周期文本是**排序键**，定宽不成立的话字典序就不是时间序。
///
/// **为什么还要查「是不是数字」（不只是位宽）**：
/// 位宽查的是**字节数**，而一个汉字占 3 个字节——「：6」正好 4 个字节，
/// 能混过位宽检查，一路走到「回显用户输入」那条路，
/// 错误消息里就带进了全角冒号（**一条消息两种冒号**，违反仓库规矩）。
/// 换个带换行的输入（「2026-1\n-18」里的 `"1\n"` 正好 2 个字节），
/// 消息里还会带进裸换行。
/// **「ABCD-EF-GH」过得了位宽，但它压根不是日期。**
///
/// **只管定宽与数字，不管「是不是个存在的日子」**：
/// 那件事交给 chrono 的解析（`2026-02-30` 解析失败就报错）。
fn is_canonical_date(text: &str) -> bool {
    let Some((year, rest)) = text.split_once('-') else {
        return false;
    };
    let Some((month, day)) = rest.split_once('-') else {
        return false;
    };
    is_ascii_digits(year, 4) && is_ascii_digits(month, 2) && is_ascii_digits(day, 2)
}

/// 一段文本是不是**正好 `n` 个 ASCII 数字**。
///
/// **用字节数就够**：全是 ASCII 数字时，字节数与字符数相等。
fn is_ascii_digits(text: &str, n: usize) -> bool {
    text.len() == n && text.bytes().all(|b| b.is_ascii_digit())
}

/// 解析周期文本，返回（起始日，结束日）。
///
/// **格式必须是 `YYYY-MM-DD~YYYY-MM-DD`**：起始日不晚于结束日。
///
/// **日期必须定宽**（年份四位、月份与日期各两位）——
/// 理由见 [`is_canonical_date`]。
///
/// **日期的两种坏法，文案要分开**：
/// - **格式不对**（位宽不对，或某一段不是数字，如 `2026-1-2`、`：6-12-18`）
///   → 说「请写成 2026-12-18 这样的格式」；
/// - **日子不存在**（写法对、但那天不存在，如 `2026-02-30`）→ 说「不存在」。
///
/// **分成两句不是为了啰嗦**：共用一句的话，
/// **把两条路的文案对调，用户就会收到「格式不对」去改一个格式没问题的日期**。
pub fn parse_period(period: &str) -> Result<(NaiveDate, NaiveDate), String> {
    // **整体先 trim 一次**——其实**是冗余的**：`~` 两边各 trim 一次已经吃干净了，
    // 删掉它行为不变（等价变异，没有用例会红）。
    // 留着是因为「先去掉整体空白」这件事一眼看得见。
    let trimmed = period.trim();
    let Some((from, to)) = trimmed.split_once('~') else {
        return Err("复盘周期的格式不对: 请用「起始日~结束日」，例如 2026-12-18~2026-12-24".to_string());
    };
    let from = from.trim();
    let to = to.trim();
    if !is_canonical_date(from) {
        return Err("复盘周期的起始日期不对: 请写成 2026-12-18 这样的格式（年份四位，月份与日期各两位，且全是数字）".to_string());
    }
    if !is_canonical_date(to) {
        return Err("复盘周期的结束日期不对: 请写成 2026-12-24 这样的格式（年份四位，月份与日期各两位，且全是数字）".to_string());
    }
    let start = NaiveDate::parse_from_str(from, "%Y-%m-%d")
        .map_err(|_| format!("复盘周期的起始日期不存在: {from} 不是一个存在的日子"))?;
    let end = NaiveDate::parse_from_str(to, "%Y-%m-%d")
        .map_err(|_| format!("复盘周期的结束日期不存在: {to} 不是一个存在的日子"))?;
    if start > end {
        return Err("复盘周期的起始日期不能晚于结束日期".to_string());
    }
    Ok((start, end))
}

/// 把一段周期写成规范文本（`起始日~结束日`，定宽）。
///
/// **为什么要有这个出口**：存进去的周期文本必须是规范文本——
/// `save` 与 `get_by_period` 都用它把调用方给的文本归一化，
/// 免得同一段日期落成两种写法。
pub fn format_period(start: NaiveDate, end: NaiveDate) -> String {
    format!("{start}~{end}")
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
    /// 发布条数（数的是**发布记录**，不是文章）。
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
/// **`get_by_period` 与 `list` 用的是同一个常量**——
/// 列改一次两处一起改，不会「某个查询少读一列」。
/// **`row_to_digest` 按列名取值**（不是按下标），
/// 所以列的**顺序**改了也不会读错值。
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
    // **并列时按标签升序**：SQL 那边已经排过一次（`ORDER BY COUNT(*) DESC, c.xxx ASC`），
    // 这里是**稳定排序**——条数相同的保持 SQL 给的顺序，也就是标签升序。
    // **注意「标签升序」是 BINARY 字节序，不是拼音序**：
    // SQLite 对 TEXT 的 `ASC` 按 UTF-8 字节比，所以 `'negative'`（`n`=110）
    // 排在 `'positive'`（`p`=112）前面——确定性没问题，但别按拼音去猜顺序。
    out.sort_by_key(|a| std::cmp::Reverse(a.1));
    Ok(out)
}

/// 情感倾向分布。
///
/// **三组标签 SQL 的 `ORDER BY` 里那个 `ASC` 是 BINARY 字节序，不是拼音序**：
/// SQLite 对 TEXT 的 `ASC` 按 UTF-8 字节比（`'n'`=110 < `'p'`=112）。
/// 确定性没问题，但别被「升序」两个字误导成拼音序。
const SENTIMENT_SQL: &str = "
    SELECT c.sentiment, COUNT(*)
    FROM comment c
    JOIN publish_record pr ON pr.id = c.record_id
    JOIN article a ON a.id = pr.article_id
    WHERE a.ip_id = ?1
      AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
      AND c.sentiment IS NOT NULL
    GROUP BY c.sentiment
    ORDER BY COUNT(*) DESC, c.sentiment ASC";

/// 用户意图分布。
const INTENT_SQL: &str = "
    SELECT c.intent, COUNT(*)
    FROM comment c
    JOIN publish_record pr ON pr.id = c.record_id
    JOIN article a ON a.id = pr.article_id
    WHERE a.ip_id = ?1
      AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
      AND c.intent IS NOT NULL
    GROUP BY c.intent
    ORDER BY COUNT(*) DESC, c.intent ASC";

/// 话题类型分布。
const TOPIC_SQL: &str = "
    SELECT c.topic, COUNT(*)
    FROM comment c
    JOIN publish_record pr ON pr.id = c.record_id
    JOIN article a ON a.id = pr.article_id
    WHERE a.ip_id = ?1
      AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
      AND c.topic IS NOT NULL
    GROUP BY c.topic
    ORDER BY COUNT(*) DESC, c.topic ASC";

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
             ORDER BY COALESCE(SUM(pr.views), 0) DESC, a.id ASC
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

    // **每篇文章的评论条数**（单独一条 SQL）。
    // **拆开的原因是浏览量会被 JOIN 放大**：一条发布记录挂了几条评论，
    // JOIN 之后它就被复制成好几行，浏览量合计跟着翻倍。
    // 评论条数本身不会因 JOIN 而放大——它数的就是那些复制出来的行。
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
/// **周期先归一化**：调用方给的文本两边的空格会被去掉，
/// 存进库的是规范文本（`起始日~结束日`）。
/// **周期不合法就直接报错、一条都不写**——
/// 免得库里落下一条永远查不回来的摘要。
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
    // **周期先归一化**：存进去的必须是规范文本。
    let (start, end) = parse_period(period)?;
    let period = format_period(start, end);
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
    get_by_period(conn, ip_id, &period)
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
    // **查询也走同一套归一化**：存的与查的都是规范文本。
    let (start, end) = parse_period(period)?;
    let period = format_period(start, end);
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
/// **读不出来就当没有话题**：这一列是给模型生成的内容，
/// 坏了一列不该让整条复盘摘要打不开。
fn decode_topics(raw: Option<String>) -> Option<Vec<String>> {
    let text = raw?;
    if text.trim().is_empty() {
        return None;
    }
    match serde_json::from_str::<Vec<String>>(&text) {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::warn!(error = %e, "复盘摘要里的话题列表读不出来，当作没有话题");
            None
        }
    }
}

/// 列出这个人设下的复盘摘要（**按周期倒序**：最近的在前）。
///
/// **按 `period` 排，不按 `created_at`**：`created_at` 是「这行第一次建的时间」，
/// 重跑同一个周期时它不动——按它排的话，重跑过的旧周期会排到新周期后面去。
///
/// **条数会夹**（见 [`effective_limit`]）：`None` 用 [`DEFAULT_LIMIT`]，
/// 超出 `[1, MAX_LIMIT]` 的夹到边界。
pub fn list(
    conn: &DbConn,
    ip_id: i64,
    limit: Option<i64>,
) -> Result<Vec<FeedbackDigest>, String> {
    let limit = effective_limit(limit);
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
/// **「没有这一行」与「读行出错」是两条路**：
/// 没有行 → `None`（正常状态）；读行失败 → 报错。
/// **两者混成一条会把用户带偏**——数据库正忙时用户会以为自己的复盘没了。
///
/// **读行失败那一支没有用例钉得住**：`directives` 是 `TEXT NOT NULL`，
/// 库里存的值永远是字符串，**读行失败实际不可达**。
/// 写成两支是为了不把「数据库出错」吞成「没有复盘」，
/// **不是**因为它被测过——改这一支的时候别指望有测试替你把关。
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
        Some(row) => row.map(Some).map_err(|e| {
            tracing::error!(error = %e, "读取最新反馈指令的一行失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        }),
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
        // **前后各取一次**：只取一次的话，跨过午夜的那一瞬间
        // 「取到的今天」和「算出来的今天」会差一天，测试假红。
        let before = Local::now().date_naive();
        let p = default_period();
        let after = Local::now().date_naive();
        let (start, end) = parse_period(&p).expect("默认周期要能解析");
        assert!(
            end == before || end == after,
            "默认周期要含今天（取到的今天：{before} 或 {after}，实际：{end}）"
        );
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
    fn a_digest_with_an_invalid_period_is_not_written() {
        // **周期不合法时，一条都不写**。
        //
        // **这是 `save` 的函数文档承诺**——文档说了就得有用例兜着：
        // 周期坏掉时如果照样落库，库里会留下一条 `period` 是脏文本的摘要，
        // 而 `get_by_period` 也要过 `parse_period`，
        // **那条摘要永远查不回来**。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let content = DigestContent {
            summary: "整体还行".into(),
            directives: "多用反例".into(),
            top_topics: vec!["反例".into()],
            bad_topics: vec!["口号".into()],
        };
        // **少了 `~`**：不是「起始日~结束日」的形状。
        let result = save(&c, ip_id, "2026-12-18", &content);
        // **先验行为，再验文案**：行为坏掉时，
        // 先看到的是「写进去了」这条，而不是被一句文案挡住。
        let all = list(&c, ip_id, Some(10)).expect("列复盘");
        assert!(
            all.is_empty(),
            "周期不合法时不该写进库，实际写进去了: {all:?}"
        );
        let err = result.expect_err("周期不合法应该报错");
        assert!(err.contains("复盘周期的格式不对"), "实际: {err}");
        drop(dir);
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
        assert_eq!(stats.top_articles[0].likes, 2, "点赞也要合计");
        assert_eq!(stats.top_articles[1].title, "单平台");
        assert_eq!(stats.top_articles[1].views, 150, "只发一条的文章不会被另一篇的数盖住");
        assert_eq!(stats.top_articles[1].likes, 1);
        drop(dir);
    }

    #[test]
    fn the_conclusion_given_by_the_model_is_parsed() {
        let raw = "```json\n{\"summary\": \"  整体还行  \", \"directives\": \"多用反例\", \"topTopics\": [\"反例\"], \"badTopics\": []}\n```";
        let out = parse_content(raw).expect("解析");
        assert_eq!(out.summary, "整体还行", "摘要的首尾空格要去掉");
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
        let all = list(&c, ip_id, Some(10)).expect("列");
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
        let all = list(&c, ip_id, Some(10)).expect("列");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].period, "2026-12-18~2026-12-24", "最近的周期要排在前面");
        drop(dir);
    }

    #[test]
    fn the_order_is_by_the_start_date_and_then_by_the_end_date() {
        // **周期排序按 `period` 的字典序**：起始日先比，起始日一样时结束日再比。
        //
        // **两句话都要钉住**：模块文档写着
        // 「结束日只在两段周期的起始日相同时才参与比较」——
        // 「起始日不同时结束日不参与」与「起始日相同时结束日参与」是两句话，
        // 只测一句的话，另一句没人管。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **插入顺序是有意的**：D 先于 C 插入。
        // D 与 C 的起始日一样、结束日不同——
        // **只有真按结束日排，D 才在 C 前面**；
        // 一旦排序退化成「只按起始日排」，并列时就会落成「后插入的在前」，
        // 顺序反过来，本用例变红。
        for p in [
            "2026-12-01~2026-12-31", // 起始日最早，结束日最晚
            "2026-12-02~2026-12-03", // 起始日比上面晚，结束日比上面早
            "2026-12-10~2026-12-20", // 与下一条起始日相同，结束日更晚
            "2026-12-10~2026-12-12", // 与上一条起始日相同，结束日更早
        ] {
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
        let all = list(&c, ip_id, Some(10)).expect("列");
        let periods: Vec<&str> = all.iter().map(|d| d.period.as_str()).collect();
        assert_eq!(
            periods,
            vec![
                "2026-12-10~2026-12-20",
                "2026-12-10~2026-12-12",
                "2026-12-02~2026-12-03",
                "2026-12-01~2026-12-31",
            ],
            "周期要按起始日降序；起始日相同时按结束日降序"
        );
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
        assert!(req.user.contains("点赞合计：30"), "提示词要带上点赞合计");
        assert!(req.user.contains("收藏合计：10"), "提示词要带上收藏合计");
        assert!(req.user.contains("转发合计：5"), "提示词要带上转发合计");
        assert!(req.user.contains("涨粉合计：2"), "提示词要带上涨粉合计");
        assert!(req.user.contains("评论条数：7"), "提示词要带上评论条数");
        assert!(req.user.contains("positive：5 条"), "提示词要带上标签分布");
        assert!(req.user.contains("甲"), "提示词要带上表现最好的文章");
        assert!(req.user.contains("只输出一个 JSON 对象"), "提示词要说明输出格式");
    }

    #[test]
    fn an_empty_stats_says_so_in_the_prompt() {
        // **没有数据时，提示词里要明写「（无）」**。
        //
        // **空段不能就这么空着**：模型看到一段空白，
        // 要么以为「数据漏查了」，要么自己编一个。
        // **四个空段**（三个分布 + 一份阅读最高的几篇）都要写明「（无）」。
        let stats = DigestStats {
            published: 0,
            views: 0,
            likes: 0,
            saves: 0,
            shares: 0,
            fans: 0,
            comments: 0,
            top_articles: vec![],
            sentiments: vec![],
            intents: vec![],
            topics: vec![],
        };
        let req = build_request(&stats, "2026-12-18~2026-12-24", "m", 0.2, MAX_TOKENS);
        assert!(
            req.user.matches("- （无）").count() == 4,
            "四个空段都要写明「（无）」，实际: {}",
            req.user.matches("- （无）").count()
        );
        assert!(req.user.contains("发布条数：0"), "提示词要带上发布条数");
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
    fn the_label_distribution_breaks_ties_by_label() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rid = seed_publish(&c, ip_id, "甲", "2026-12-20 10:00:00", 100, 10);
        // **两条评论的条数相同**（1 : 1），只剩标签这一根能决定次序。
        crate::domain::test_support::insert_comment(
            &c,
            rid,
            "第一条",
            Some("positive"),
            None,
            None,
        )
        .expect("建评论");
        crate::domain::test_support::insert_comment(
            &c,
            rid,
            "第二条",
            Some("negative"),
            None,
            None,
        )
        .expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.sentiments.len(), 2);
        // **标签升序 = BINARY 字节序，不是拼音序**：
        // SQLite 对 TEXT 的 `ASC` 按 UTF-8 字节比，`'n'`(110) < `'p'`(112)，
        // 所以 `negative` 排在 `positive` 前面。
        assert_eq!(
            stats.sentiments[0].0, "negative",
            "条数并列时按标签升序排（BINARY 字节序）"
        );
        assert_eq!(stats.sentiments[1].0, "positive");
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

    /// 造第二个测试人设，返回它的 id。
    fn seed_another_ip(conn: &rusqlite::Connection, name: &str) -> i64 {
        crate::domain::test_support::insert_ip_profile_with(conn, name, "技术", "人设").expect("插入人设")
    }

    #[test]
    fn a_digest_only_counts_the_given_profile() {
        let (dir, pool) = temp_pool();
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let ip_a = seed_ip(&pool);
        let ip_b = seed_another_ip(&c, "另一个人设");
        seed_publish(&c, ip_a, "甲文", "2026-12-20 10:00:00", 100, 10);
        // 乙那篇的阅读**故意更大**：它要是混进来，
        // 就会挤进「表现最好的三篇」里，断言才抓得住。
        let rid_b = seed_publish(&c, ip_b, "乙文", "2026-12-20 10:00:00", 999, 99);
        // **给乙挂一条评论**：一条评论都不造的话，
        // 评论条数那条 SQL 与三组标签分布 SQL 的 `a.ip_id = ?1` 摘掉后
        // **一个字节都不会变**——跨人设隔离就只覆盖了 7 条 SQL 里的 2 条。
        crate::domain::test_support::insert_comment(
            &c,
            rid_b,
            "乙的评论",
            Some("negative"),
            Some("质疑"),
            Some("观点"),
        )
        .expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_a, start, end).expect("统计");
        assert_eq!(stats.published, 1, "别人的人设不该算进来");
        assert_eq!(stats.views, 100, "只统计这个人设下的阅读");
        assert_eq!(stats.top_articles.len(), 1, "表现最好的文章也只算这个人设下的");
        assert_eq!(stats.top_articles[0].title, "甲文");
        assert_eq!(stats.comments, 0, "别人的人设下的评论不该算进来");
        assert!(
            stats.sentiments.is_empty(),
            "别人的人设下的情感标签不该算进来"
        );
        assert!(stats.intents.is_empty(), "别人的人设下的意图标签不该算进来");
        assert!(stats.topics.is_empty(), "别人的人设下的话题标签不该算进来");
        drop(dir);
    }

    #[test]
    fn an_article_keeps_its_own_comment_count() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **两篇文章**：第一篇发在两个平台上（两条发布记录、共 2 条评论），
        // 第二篇只发一条（1 条评论）。
        // **为什么要两篇**：两篇文章的评论数**不一样**，
        // 「评论条数归到自己那篇文章上」这条断言才抓得住归属错。
        // **「把评论 JOIN 进主查询」那个错误实现**：它算出来的评论数
        // 仍然是 2 和 1，**这条用例抓不住它**——
        // 抓住它的是 `a_record_with_many_comments_does_not_inflate_the_views`
        // （那条用例挂 3 条评论，JOIN 之后浏览量会翻成 300）。
        let aid_a = crate::domain::test_support::insert_article(&c, ip_id, "两平台", "正文").expect("建文章");
        for (platform, views, text) in [("zhihu", 100, "第一条"), ("wechat", 50, "第二条")] {
            let rid = crate::domain::test_support::insert_publish_record(&c, aid_a, platform).expect("建发布记录");
            crate::domain::test_support::set_publish_record_published_at(&c, rid, "2026-12-20 10:00:00")
                .expect("写发布时间");
            crate::domain::test_support::set_publish_record_metrics(&c, rid, views, 1, 0, 0, 0)
                .expect("写平台数据");
            crate::domain::test_support::insert_comment(
                &c,
                rid,
                text,
                Some("positive"),
                Some("求更新"),
                Some("干货"),
            )
            .expect("建评论");
        }
        // 第二篇：**阅读比第一篇低**，这样「表现最好的文章」里的次序是确定的
        // （按阅读降序、文章 id 升序），断言才稳。
        let rid_b = seed_publish(&c, ip_id, "单平台", "2026-12-20 10:00:00", 10, 1);
        crate::domain::test_support::insert_comment(
            &c,
            rid_b,
            "第二篇的评论",
            Some("neutral"),
            Some("质疑"),
            Some("观点"),
        )
        .expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.comments, 3, "三条发布记录上的评论都要算");
        assert_eq!(
            stats.top_articles[0].comments, 2,
            "评论条数要归到它自己那篇文章上"
        );
        assert_eq!(
            stats.top_articles[1].comments, 1,
            "另一篇文章只归它自己那一条评论"
        );
        drop(dir);
    }

    #[test]
    fn only_the_three_best_articles_are_returned() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        for (title, views) in [("四百", 400), ("三百", 300), ("两百", 200), ("一百", 100)] {
            seed_publish(&c, ip_id, title, "2026-12-20 10:00:00", views, 1);
        }

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.top_articles.len(), 3, "只取表现最好的三篇");
        assert_eq!(stats.top_articles[0].title, "四百");
        assert_eq!(stats.top_articles[1].title, "三百");
        assert_eq!(stats.top_articles[2].title, "两百");
        drop(dir);
    }

    #[test]
    fn articles_with_the_same_reads_keep_a_stable_order() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        seed_publish(&c, ip_id, "先建的", "2026-12-20 10:00:00", 100, 1);
        seed_publish(&c, ip_id, "后建的", "2026-12-20 10:00:00", 100, 1);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.top_articles.len(), 2);
        assert_eq!(
            stats.top_articles[0].title, "先建的",
            "阅读数并列时按文章 id 升序，先建的排前面"
        );
        assert_eq!(stats.top_articles[1].title, "后建的");
        drop(dir);
    }

    #[test]
    fn one_article_on_two_platforms_counts_as_two_publishes() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let aid = crate::domain::test_support::insert_article(&c, ip_id, "两平台", "正文").expect("建文章");
        for platform in ["zhihu", "wechat"] {
            let rid = crate::domain::test_support::insert_publish_record(&c, aid, platform).expect("建发布记录");
            crate::domain::test_support::set_publish_record_published_at(&c, rid, "2026-12-20 10:00:00")
                .expect("写发布时间");
            crate::domain::test_support::set_publish_record_metrics(&c, rid, 10, 1, 0, 0, 0)
                .expect("写平台数据");
        }

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 2, "发了两次就是两条发布记录");
        assert_eq!(stats.top_articles.len(), 1, "文章还是那一篇");
        drop(dir);
    }

    #[test]
    fn a_digest_with_extra_fields_is_still_readable() {
        let raw = r#"{"summary": "整体还行", "directives": "多用反例", "topTopics": ["反例"], "extraField": 123, "another": {"nested": true}}"#;
        let out = parse_content(raw).expect("多出来的字段不该让整次复盘失败");
        assert_eq!(out.summary, "整体还行");
        assert_eq!(out.directives, "多用反例");
        assert_eq!(out.top_topics, vec!["反例".to_string()]);
    }

    #[test]
    fn re_running_the_same_period_keeps_the_first_created_at() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let id = crate::domain::test_support::insert_feedback_digest(
            &c,
            ip_id,
            "2026-12-18~2026-12-24",
            "第一版",
            "第一版指令",
        )
        .expect("建复盘摘要");
        // **钉成早得多的时间**：默认值只精确到秒，
        // 不钉死的话「建好立刻重跑」跑在同一秒里，这条断言就是碰巧成立。
        crate::domain::test_support::set_feedback_digest_created_at(&c, id, "2020-01-01 00:00:00")
            .expect("钉死创建时间");
        save(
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
        .expect("重跑");
        let d = get_by_period(&c, ip_id, "2026-12-18~2026-12-24").expect("读");
        assert_eq!(
            d.created_at.as_deref(),
            Some("2020-01-01 00:00:00"),
            "重跑不该改创建时间——它是「这行第一次建的时间」"
        );
        assert_eq!(
            crate::domain::test_support::feedback_digest_created_at(&c, d.id).expect("读创建时间"),
            Some("2020-01-01 00:00:00".to_string()),
            "库里那一列还是原来那个时间"
        );
        drop(dir);
    }

    #[test]
    fn a_digest_with_an_empty_topic_list_is_read_as_no_topics() {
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
        crate::domain::test_support::set_feedback_digest_topics(&c, id, "").expect("写空话题列表");
        // 另一条**不写**话题列表（库里是 NULL）。
        crate::domain::test_support::insert_feedback_digest(
            &c,
            ip_id,
            "2026-12-25~2026-12-31",
            "结论二",
            "指令二",
        )
        .expect("建复盘摘要");

        let d1 = get_by_period(&c, ip_id, "2026-12-18~2026-12-24").expect("读");
        let d2 = get_by_period(&c, ip_id, "2026-12-25~2026-12-31").expect("读");
        assert_eq!(d1.top_topics, None, "空串与没写过一样，都是「没有话题」");
        assert_eq!(d2.top_topics, None, "没写过话题列表就是「没有话题」");
        drop(dir);
    }

    #[test]
    fn a_period_with_a_bad_end_date_says_so_in_chinese() {
        let err = parse_period("2026-12-18~2026/12/24").expect_err("应该报错");
        assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
    }

    #[test]
    fn the_list_limit_is_clamped() {
        assert_eq!(effective_limit(None), DEFAULT_LIMIT, "没给条数就用默认的");
        assert_eq!(effective_limit(Some(0)), 1, "0 条没有意义，夹到 1");
        assert_eq!(
            effective_limit(Some(-1)),
            1,
            "负数在 SQLite 里是「不限量」，必须夹住"
        );
        assert_eq!(
            effective_limit(Some(9999)),
            MAX_LIMIT,
            "超出上限就夹到上限"
        );
    }

    #[test]
    fn the_list_limit_is_clamped_end_to_end() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **两条摘要，两个不同的周期**：这里造数用的是
        // `test_support::insert_feedback_digest`——**那是普通 INSERT**，
        // 同一个周期会撞唯一索引**报错**（不是覆盖）。
        // 所以要造两条摘要就得用两个不同周期。
        for p in ["2026-12-18~2026-12-24", "2026-12-25~2026-12-31"] {
            crate::domain::test_support::insert_feedback_digest(&c, ip_id, p, "结论", "指令")
                .expect("建复盘摘要");
        }

        // **这条用例盯的是 `list` 里那一次 `effective_limit` 调用**，
        // 不是 `effective_limit` 这个纯函数——
        // 少了那一次调用，条数就没人夹了。
        assert_eq!(list(&c, ip_id, Some(0)).expect("列").len(), 1, "0 条夹到 1");
        assert_eq!(
            list(&c, ip_id, Some(-1)).expect("列").len(),
            1,
            "SQLite 里 LIMIT -1 是「不限量」，必须夹住"
        );
        assert_eq!(list(&c, ip_id, Some(1)).expect("列").len(), 1);
        assert_eq!(
            list(&c, ip_id, None).expect("列").len(),
            2,
            "没给条数就用默认的（默认大于两条）"
        );
        assert_eq!(list(&c, ip_id, Some(5)).expect("列").len(), 2);
        drop(dir);
    }

    #[test]
    fn the_period_is_normalized_on_the_way_in_and_out() {
        // **归一化不是装饰**：存进去的与查出来的必须是同一份文本，
        // 否则同一段日期会落成两种写法——
        // 存的是「2026-12-18 ~ 2026-12-24」，
        // 查的是「2026-12-18~2026-12-24」，于是「刚复盘完却查不到」。
        // **喂带空格的周期**：`parse_period` 接受首尾空格，
        // 存进库的必须是规范文本。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let content = DigestContent {
            summary: "整体还行".into(),
            directives: "多用反例".into(),
            top_topics: vec!["反例".into()],
            bad_topics: vec!["口号".into()],
        };
        let saved = save(&c, ip_id, " 2026-12-18 ~ 2026-12-24 ", &content).expect("存");
        assert_eq!(
            saved.period, "2026-12-18~2026-12-24",
            "存进去的必须是规范文本"
        );
        // **查的时候也要走同一套归一化**：调用方给的文本同样带空格，
        // 查到的是同一行。
        let read = get_by_period(&c, ip_id, " 2026-12-18 ~ 2026-12-24 ").expect("读");
        assert_eq!(read.id, saved.id, "查的时候也要走同一套归一化");
        assert_eq!(read.period, "2026-12-18~2026-12-24");
        drop(dir);
    }

    #[test]
    fn a_period_with_spaces_around_the_dates_is_accepted() {
        // **周期文本的两边可以有空格**：`parse_period` 把 `~` 两边各 trim 一次——
        // 「 2026-12-18 ~ 2026-12-24 」这种写法不该被拒。
        //
        // **承重的是内层那两次 trim**：`~` 两边各 trim 一次就已经吃干净了，
        // **外层那次整体 trim 是冗余的**（删掉它行为不变）。
        let (start, end) = parse_period(" 2026-12-18 ~ 2026-12-24 ").expect("应该接受");
        assert_eq!(
            start,
            NaiveDate::from_ymd_opt(2026, 12, 18).expect("起始日"),
            "起始日"
        );
        assert_eq!(
            end,
            NaiveDate::from_ymd_opt(2026, 12, 24).expect("结束日"),
            "结束日"
        );
    }

    #[test]
    fn two_articles_with_the_same_title_are_not_merged() {
        // **同标题的两篇文章是两篇文章**：标题会重复，id 不会。
        // `top_articles` 的 `GROUP BY a.id, a.title` 少写一个 `a.id`，
        // 两篇就被并成一行，阅读数被加起来——
        // 那是「表现最好的文章」列表里凭空少一条。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **同标题、不同阅读**：并成一条的话阅读会变成 150。
        seed_publish(&c, ip_id, "同一个标题", "2026-12-20 10:00:00", 100, 10);
        seed_publish(&c, ip_id, "同一个标题", "2026-12-20 10:00:00", 50, 5);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 2, "两篇文章就是两条发布记录");
        assert_eq!(stats.top_articles.len(), 2, "同标题的两篇不能被并成一条");
        // **阅读要分开**：并成一条的话这里是 150。
        let mut views: Vec<i64> = stats.top_articles.iter().map(|a| a.views).collect();
        views.sort_unstable();
        assert_eq!(views, vec![50, 100], "同标题的两篇的阅读要分开算");
        drop(dir);
    }

    #[test]
    fn the_first_day_of_the_period_is_inside_it() {
        // **起始日当天的数据必须算进来**。
        // **默认周期是「最近 7 天含今天」，起始日就是窗口第一天**——
        // 日期条件写成 `> 起始日` 的话，那一天会整段消失，
        // 而**没有一条旧用例造过起始日当天的记录**
        // （旧用例只有 12-10、12-20、12-24）。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // 起始日当天（12-18），挂一条评论。
        let rid_first = seed_publish(&c, ip_id, "第一天", "2026-12-18 00:00:00", 10, 1);
        crate::domain::test_support::insert_comment(
            &c,
            rid_first,
            "第一天的评论",
            Some("positive"),
            Some("求更新"),
            Some("干货"),
        )
        .expect("建评论");
        // 最后一天（12-24）。
        seed_publish(&c, ip_id, "最后一天", "2026-12-24 23:59:59", 20, 2);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 2, "起始日当天的发布也要算进来");
        assert_eq!(stats.views, 30, "两天的阅读都要算进来");
        assert_eq!(stats.likes, 3);
        assert_eq!(stats.comments, 1, "起始日当天那条评论也要算进来");
        assert_eq!(
            stats.top_articles.len(),
            2,
            "起始日当天的文章也要出现在表现最好的文章里"
        );
        assert_eq!(stats.top_articles[0].title, "最后一天", "按阅读降序：20 在前");
        assert_eq!(stats.top_articles[1].title, "第一天");
        assert_eq!(
            stats.top_articles[1].comments, 1,
            "起始日当天那条评论要归到它自己那篇文章上"
        );
        assert_eq!(
            stats.sentiments,
            vec![("positive".to_string(), 1)],
            "起始日当天的评论也要进标签分布"
        );
        assert_eq!(stats.intents, vec![("求更新".to_string(), 1)]);
        assert_eq!(stats.topics, vec![("干货".to_string(), 1)]);
        drop(dir);
    }

    #[test]
    fn the_data_outside_the_period_is_left_out() {
        // **周期外的数据在每一条 SQL 上都要被排除**：
        // 总量、评论条数、三组标签（**三个独立常量**）、各文章评论数、表现最好的文章——
        // **七个 SQL 各有自己的日期条件**，少写一条就漏。
        // **旧用例只盯住了总量那一条**：它造了周期外的「丙」（阅读 999），
        // 却一句都没提 `top_articles`。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **同一篇文章，两条发布记录**：一条在周期外、一条在周期内。
        // **必须同一篇**：只有这样，「各文章评论数」那条 SQL 的日期条件
        // 才看得见——文章在列表里（周期内的那条记录），
        // 评论数却可能把周期外那条记录的评论也算进来。
        let aid = crate::domain::test_support::insert_article(&c, ip_id, "甲", "正文").expect("建文章");
        let rid_out = crate::domain::test_support::insert_publish_record(&c, aid, "zhihu")
            .expect("建发布记录");
        crate::domain::test_support::set_publish_record_published_at(
            &c,
            rid_out,
            "2026-12-10 10:00:00",
        )
        .expect("写发布时间");
        crate::domain::test_support::set_publish_record_metrics(&c, rid_out, 999, 99, 0, 0, 0)
            .expect("写平台数据");
        crate::domain::test_support::insert_comment(
            &c,
            rid_out,
            "周期外的评论",
            Some("negative"),
            Some("质疑"),
            Some("观点"),
        )
        .expect("建评论");
        // 同一篇文章，周期内的那条发布记录。
        let rid_in = crate::domain::test_support::insert_publish_record(&c, aid, "wechat")
            .expect("建发布记录");
        crate::domain::test_support::set_publish_record_published_at(
            &c,
            rid_in,
            "2026-12-20 10:00:00",
        )
        .expect("写发布时间");
        crate::domain::test_support::set_publish_record_metrics(&c, rid_in, 100, 10, 0, 0, 0)
            .expect("写平台数据");
        crate::domain::test_support::insert_comment(
            &c,
            rid_in,
            "周期内的评论",
            Some("positive"),
            Some("求更新"),
            Some("干货"),
        )
        .expect("建评论");
        // 第二篇：周期内，不挂评论。
        seed_publish(&c, ip_id, "乙", "2026-12-20 10:00:00", 50, 5);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 2, "周期外的那条发布不算");
        assert_eq!(stats.views, 150, "周期外的阅读 999 不算进来");
        assert_eq!(stats.likes, 15);
        assert_eq!(stats.comments, 1, "周期外那条发布记录上的评论也不算");
        assert_eq!(
            stats.top_articles.len(),
            2,
            "周期外那条发布记录不进「表现最好的文章」"
        );
        assert_eq!(stats.top_articles[0].title, "甲", "按阅读降序：100 在前");
        assert_eq!(
            stats.top_articles[0].views, 100,
            "甲的阅读只算周期内那条记录（999 不算）"
        );
        assert_eq!(
            stats.top_articles[0].comments, 1,
            "甲的评论数只算周期内那条记录上的那条评论"
        );
        assert_eq!(
            stats.sentiments,
            vec![("positive".to_string(), 1)],
            "周期外那条评论不进标签分布"
        );
        assert_eq!(stats.intents, vec![("求更新".to_string(), 1)]);
        assert_eq!(stats.topics, vec![("干货".to_string(), 1)]);
        drop(dir);
    }

    #[test]
    fn a_record_with_many_comments_does_not_inflate_the_views() {
        // **「拆成两条 SQL 是为了不让浏览量被 JOIN 放大」这个理由得有人守**。
        // 旧用例里**确实有**挂 2~3 条评论的发布记录
        // （`the_label_distribution_is_ordered_by_count` 那条挂了 3 条），
        // 但**没有一条断言过那些记录的阅读合计**——
        // 所以「把评论 JOIN 进主查询」算出来的浏览量没人看见。
        // 这条用例挂 3 条评论**并且断言阅读是 100**：
        // JOIN 之后那条记录变成 3 行，阅读会翻成 300。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rid = seed_publish(&c, ip_id, "挂三条评论", "2026-12-20 10:00:00", 100, 10);
        for text in ["第一条", "第二条", "第三条"] {
            crate::domain::test_support::insert_comment(
                &c,
                rid,
                text,
                Some("positive"),
                Some("求更新"),
                Some("干货"),
            )
            .expect("建评论");
        }

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 1, "一条发布记录就是一条发布");
        assert_eq!(stats.views, 100, "评论不该把浏览量放大成 300");
        assert_eq!(stats.likes, 10, "评论不该把点赞放大成 30");
        assert_eq!(stats.comments, 3, "三条评论都要算");
        assert_eq!(
            stats.top_articles[0].views, 100,
            "表现最好的文章里的阅读也不能被放大"
        );
        assert_eq!(stats.top_articles[0].comments, 3);
        drop(dir);
    }

    #[test]
    fn the_saves_the_shares_and_the_fans_are_counted() {
        // **收藏、转发、涨粉这三项旧用例一次都没碰过**：
        // `seed_publish` 造数时它们全是 0，断言里也从来没出现过。
        // **三个值互不相同**：一样的话「谁是谁」分不出来。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let aid = crate::domain::test_support::insert_article(&c, ip_id, "甲", "正文").expect("建文章");
        let rid = crate::domain::test_support::insert_publish_record(&c, aid, "zhihu")
            .expect("建发布记录");
        crate::domain::test_support::set_publish_record_published_at(&c, rid, "2026-12-20 10:00:00")
            .expect("写发布时间");
        crate::domain::test_support::set_publish_record_metrics(&c, rid, 100, 10, 3, 5, 7)
            .expect("写平台数据");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.saves, 3, "收藏合计");
        assert_eq!(stats.shares, 5, "转发合计");
        assert_eq!(stats.fans, 7, "涨粉合计");
        drop(dir);
    }

    #[test]
    fn a_period_with_a_short_year_is_refused() {
        // **两位**：chrono's `%Y` 照单全收 1~4 位，会被当成公元 26 年。
        // 周期文本是**排序键**——定宽不成立的话字典序就不是时间序。
        let err = parse_period("26-12-20~26-12-24").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
        let err = parse_period("2026-12-18~26-12-24").expect_err("应该报错");
        assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
        // **三位**：公元 126 年也是「存在的日子」，同样得拒。
        let err = parse_period("2026-12-18~126-12-24").expect_err("应该报错");
        assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
    }

    #[test]
    fn a_period_with_a_nonexistent_date_is_refused() {
        // **位宽对、但日子不存在**，也得拒。
        //
        // **`2026-02-30` 的位宽是合法的**（年四位、月两位、日两位），
        // 所以 `is_canonical_date` 放它过关——
        // 它走的是 **chrono 解析失败**那条路，
        // 与 `2026/12/18` 那种（被位宽检查挡下的）**不是同一条路**。
        //
        // **二月没有三十号**。
        //
        // **两条路要有各自的文案**：位宽不对说的是「格式不对」，
        // 日子不存在说的是「不存在」。
        // **断言要能区分这两条路**——
        // 共用一句的话，把两条路的文案对调，测试照样绿，
        // 错话就说不出去了。
        let err = parse_period("2026-02-30~2026-03-05").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不存在"), "实际: {err}");
        assert!(err.contains("2026-02-30"), "要指出用户写的那一天: {err}");
        assert!(
            !err.contains("起始日期不对"),
            "日子不存在不该说「格式不对」: {err}"
        );
        let err = parse_period("2026-01-01~2026-02-30").expect_err("应该报错");
        assert!(err.contains("复盘周期的结束日期不存在"), "实际: {err}");
        assert!(err.contains("2026-02-30"), "要指出用户写的那一天: {err}");
        assert!(
            !err.contains("结束日期不对"),
            "日子不存在不该说「格式不对」: {err}"
        );
    }

    /// **日期里的每一段都必须是 ASCII 数字**。
    ///
    /// **为什么**：位宽查的是**字节数**，一个汉字占 3 个字节——
    /// 「：6」正好 4 个字节，能混过位宽检查，一路走到「回显用户输入」那条路，
    /// 错误消息里就带进了全角冒号（**一条消息两种冒号**），
    /// 换个带换行的输入还会把消息搅乱。
    #[test]
    fn a_date_with_non_digit_characters_is_refused() {
        // **全角冒号**：三个字节的「：」加一个「6」，正好四个字节，过得了位宽。
        let err = parse_period("：6-12-18~2026-12-24").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
        assert!(!err.contains('：'), "错误消息里不许出现全角冒号: {err}");
        // **换行**：「1\n」正好两个字节，也过得了位宽。
        let err = parse_period("2026-1\n-18~2026-12-24").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
        assert!(!err.contains('\n'), "错误消息里不许出现换行: {err}");
        // **压根不是日期**：四段位宽全对，但一个数字都没有。
        let err = parse_period("ABCD-EF-GH~2026-12-24").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
        assert!(!err.contains('：'), "错误消息里不许出现全角冒号: {err}");
    }

    /// **本模块里由用户输入与模型输出驱动的错误文案，一律不许用全角冒号**。
    ///
    /// **为什么这条重要**：全角「：」与半角「:」混用时，
    /// 用户看不出哪句是结论、哪句是补充。
    /// 仓库里 `domain/qc.rs`、`domain/publish_record.rs`、
    /// `domain/comment_fetch.rs` 都有护栏在守这条，**本模块原先没有**——
    /// 第七轮把用户输入回显进消息时，全角冒号就是这么漏过去的。
    ///
    /// **覆盖范围**：`parse_period` 的六条分支（周期格式、起始日、结束日、
    /// 起始日不存在、结束日不存在、起始日晚于结束日）
    /// 与 `parse_content` 的四条分支。
    /// **数据库那几条不在这里**——它们是固定模板拼 `brief_db_error` 的结果，
    /// 那份文案在 `infra/db.rs` 自己的用例里守。
    #[test]
    fn the_error_messages_do_not_use_the_full_width_colon() {
        let mut messages: Vec<String> = Vec::new();

        // **周期格式不对**（少了 `~`）。
        messages.push(parse_period("2026-12-18").expect_err("周期格式不对"));
        // **起始日不对**（位宽不对）。
        messages.push(parse_period("26-12-18~2026-12-24").expect_err("起始日不对"));
        // **结束日不对**（位宽不对）。
        messages.push(parse_period("2026-12-18~2026-12-4").expect_err("结束日不对"));
        // **起始日不存在**（写法对、那天不存在）。
        messages.push(parse_period("2026-02-30~2026-03-05").expect_err("起始日不存在"));
        // **结束日不存在**。
        messages.push(parse_period("2026-01-01~2026-02-30").expect_err("结束日不存在"));
        // **起始日晚于结束日**。
        messages.push(parse_period("2026-12-25~2026-12-24").expect_err("起始日晚于结束日"));

        // **模型那头的四条分支**（`parse_content`）。
        // **第三条走的是「不是一份复盘结论」**：得**字段类型不对**（`summary` 是数字）
        // 才走那一条——**多出来的字段是宽容的**（`RawDigest` 每一项都有默认值，
        // 少一个字段只会被填成空串，走的是第四条）。
        messages.push(parse_content("这不是 JSON").expect_err("没有可解析的结果"));
        messages.push(parse_content(r#"{"summary": }"#).expect_err("不是合法 JSON"));
        messages.push(parse_content(r#"{"summary": 123}"#).expect_err("不是复盘结论"));
        messages.push(
            parse_content(r#"{"summary": "", "directives": ""}"#).expect_err("没有可用结论"),
        );

        for msg in &messages {
            assert!(!msg.contains('：'), "错误文案不该用全角冒号，实际: {msg}");
        }
    }

    #[test]
    fn a_period_with_a_short_month_or_day_is_refused() {
        // **月份与日期也必须定宽**：chrono's `%m` / `%d` 同样收 1 位。
        let err = parse_period("2026-1-2~2026-1-9").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
        let err = parse_period("2026-12-18~2026-1-9").expect_err("应该报错");
        assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
    }

    #[test]
    fn a_period_text_is_written_in_the_canonical_form() {
        // **存进去的周期文本必须是规范文本**：
        // `NaiveDate` 的 `Display` 一定是 `YYYY-MM-DD`（补零），
        // 所以 `format_period` 的输出永远定宽。
        let start = NaiveDate::from_ymd_opt(2026, 1, 2).expect("造起始日");
        let end = NaiveDate::from_ymd_opt(2026, 1, 9).expect("造结束日");
        assert_eq!(format_period(start, end), "2026-01-02~2026-01-09");
    }
}
