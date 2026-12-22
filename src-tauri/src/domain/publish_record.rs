//! 发布记录：回填写入（upsert）与列表读取。
//!
//! **为什么这一层自己开事务**：「回填发布数据」是**两个写动作**——
//! 写一条发布记录 + 把文章标成已发布。两者必须**同时**成功或同时失败：
//! 只成功一个的话，库里就有一篇「状态是已发布却没有发布记录」的文章，
//! 或者一条「文章还是待发布却已经有数据了」的记录。
//!
//! **回填是更新，不是插入**：同一篇文章在同一平台**永远只有一条记录**
//! （`001_init.sql` 的唯一索引 `idx_publish_article_platform`），
//! 数值**不重复累加**——回填的是「这个平台截至此刻的累计数据」。
//!
//! **平台那一列的类型是 `String`**（不是 `Platform` 枚举）：
//! 那一列直接承载库里的原始值，收紧类型会波及读库那一层
//! （推迟项 P2-22 已登记）。**校验**照旧做——用的就是
//! `Platform::from_value`，那四个值一个不多一个不少。

use crate::domain::article;
use crate::infra::db::{brief_db_error, DbConn, DbPool};
use crate::models::{Platform, PublishRecord, PublishRecordInput, PublishRecordRow};
use chrono::{Datelike, NaiveDate, NaiveDateTime};
use rusqlite::params;

const COLUMNS: &str = "id, article_id, platform, url, published_at, data_cutoff_at, \
                       views, likes, saves, shares, fans, fetched_at, created_at";

/// 列表默认条数。
pub const DEFAULT_LIMIT: i64 = 100;

/// 列表条数上限。
pub const MAX_LIMIT: i64 = 1000;

/// 把传入的 limit 夹到 `[1, MAX_LIMIT]`；`None` 用默认条数。
fn effective_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// 时间字段能接受的写法。
///
/// **接受三种**：`2026-12-20 10:00:00`、`2026-12-20 10:00`、`2026-12-20`。
/// **只给日期**时按当天 00:00:00 记。
const DATETIME_FORMATS: [&str; 3] = ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M", "%Y-%m-%d"];

/// 归一化一个时间字段。
///
/// **为什么后端要做这件事**：发布时间是用户手填的自由文本，
/// 填成 `2026/12/20` 不会被拦——坏值一路存进库，
/// 将来做「按时间排序」「按时间段统计」时才发现数据是脏的。
/// **填错就拒**，并给一个能照着改的示例。
///
/// **归一化成什么**：`YYYY-MM-DD HH:MM:SS`。
/// 库里存的是同一种格式，字符串序才是时间序（`ORDER BY published_at` 才排得对）。
///
/// **空串当没填**：前端表单没填时发的是空串或 `null`。
fn normalize_datetime(field: &str, value: &str) -> Result<Option<String>, String> {
    let v = value.trim();
    if v.is_empty() {
        return Ok(None);
    }
    // **年份必须正好四位数字**：chrono 的 `%Y` 照单全收 1~4 位
    // （`26-12-20` 会被当成公元 26 年），也收 `-` / `+` 前缀
    // （`-2026-12-20` 变成公元前 2026 年）——那不是「格式不对」，
    // 那是**把一个错的时间存进库**。
    //
    // **为什么不能只靠下面的年份范围**：`+2026-12-20` 解析出来是
    // **公元 2026 年**（chrono 带正号时**不限制位数**），
    // 年份范围那道**挡不住它**——只有这道挡得住。
    let b = v.as_bytes();
    if b.len() < 4 || !b[..4].iter().all(u8::is_ascii_digit) {
        return Err(format!("{field}格式不对: 请按 2026-12-20 10:00:00 这样填"));
    }
    for fmt in DATETIME_FORMATS {
        // **只有日期没有时间**时补 00:00:00——
        // 否则同一天的两条记录排序会打架，而用户以为它们是同一时刻。
        let parsed = if fmt == "%Y-%m-%d" {
            NaiveDate::parse_from_str(v, fmt)
                .ok()
                .and_then(|d| d.and_hms_opt(0, 0, 0))
        } else {
            NaiveDateTime::parse_from_str(v, fmt).ok()
        };
        if let Some(dt) = parsed {
            // **年份要在公元 1000 年之后**：`0000-01-01` 这种「四位数字、
            // 但不是公元后的年份」照样能过上面那道检查。
            if !(1000..=9999).contains(&dt.year()) {
                break;
            }
            return Ok(Some(dt.format("%Y-%m-%d %H:%M:%S").to_string()));
        }
    }
    Err(format!("{field}格式不对: 请按 2026-12-20 10:00:00 这样填"))
}

/// 回填发布数据，**并把文章标成已发布**。
///
/// **两件事必须一起成功**：只成功一个的话，库里就有一篇
/// 「状态是已发布却没有发布记录」的文章，或者一条
/// 「文章还是待发布却已经有数据了」的记录。
///
/// **回填是更新，不是插入**：同一篇文章在同一平台永远只有一条记录。
///
/// **没填的数值覆盖成 0**（不是「不填就保留旧值」）：
/// 回填的是「这个平台截至此刻的累计数据」——用户把阅读数改小了就是改小了。
///
/// **`data_cutoff_at` 与那些数值是同一个口径**：这次不填截止时间，
/// 老值会被**覆盖成空**（NULL），不是「不填就保留旧值」。
/// **为什么**：这次没填截止时间，就是「这次没拿到那个截止点」——
/// 留着上次的值等于把两次回填的数据混成一条，
/// 而这一列记的正是「这批数字统计到什么时候」，混了就答不出问题了。
///
/// **两个时间字段在入库前归一化**：`published_at` 与 `data_cutoff_at`
/// 一律归一化成 `YYYY-MM-DD HH:MM:SS`（只给日期时按当天 00:00:00 记）。
/// **格式不对直接拒**，错误文案里带一个能照着改的示例。
/// **拒的时候整条回填都不落库**：归一化在**开事务之前**做，
/// 坏值一个字节都没写进去——数值与时间一起不落库，不留半截状态。
///
/// **「已批准」与「已发布」的文章都能回填**：状态机是
/// `draft → approved → published`，「已发布」由**这个动作**触发——
/// 而它前面的「已批准」是用户说「可以发」的那一步。跳过它，
/// 「已批准」这个状态就没有意义了。
///
/// **为什么「已发布」也能回填**：回填是**更新**——
/// 第一次回填之后文章就变成「已发布」了，而用户要把阅读数**改小**
/// （上次填错了）时**必须还能再回填一次**。只认「已批准」的话，
/// 回填这个功能一辈子只能用一次——那不叫回填。
pub fn upsert(pool: &DbPool, input: &PublishRecordInput) -> Result<PublishRecord, String> {
    // **平台不能是空串**：前端表单还没选平台时会发空串或 `null`
    // （`null` 已被 serde 归一成空串），那句「「」不是可用平台」读着别扭。
    if input.platform.is_empty() {
        return Err("回填发布数据失败: 平台不能为空".to_string());
    }
    // **平台值先自己拦一道**：那一列有 CHECK 约束，写坏了数据库会拒掉——
    // 但数据库给的是「数据不符合约束要求」，**说清不了能填哪几个**。
    // 先拦一道，给用户一句「可用平台: 公众号 / 小红书 / 知乎 / 头条」。
    //
    // **存的是枚举自己的规范值**（`platform.as_str()`）：解析通过了，
    // 它与用户填的那个字符串**逐字相同**（`from_value` 只认那四个值），
    // 用规范值入库，那一列里就只可能是那四个值之一。
    let Some(platform) = Platform::from_value(&input.platform) else {
        return Err(format!(
            "回填发布数据失败: 「{}」不是可用平台（可用平台: {}）",
            input.platform,
            available_platforms()
        ));
    };
    if input.article_id <= 0 {
        return Err("回填发布数据失败: 文章 id 不对".to_string());
    }

    // **时间字段在这里归一化**：手填的自由文本可能写成 `2026/12/20`。
    // 归一化成一个格式之后，库里的时间列才是可排序、可比较的。
    //
    // **插值用 `msg` 不用 `e`**：domain 层的守卫测试
    // （`infra::db::tests::domain_and_command_layers_do_not_interpolate_bare_error_variables`）
    // **不许裸插值 `{e}`**——已经翻好的错误要改名再插。
    let published_at = normalize_datetime("发布时间", input.published_at.as_deref().unwrap_or(""))
        .map_err(|msg| format!("回填发布数据失败: {msg}"))?;
    let data_cutoff_at =
        normalize_datetime("数据截至时间", input.data_cutoff_at.as_deref().unwrap_or(""))
            .map_err(|msg| format!("回填发布数据失败: {msg}"))?;

    let mut c = crate::infra::db::conn(pool).map_err(|msg| format!("回填发布数据失败: {msg}"))?;
    let tx = c
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("回填发布数据失败: {}", brief_db_error(&e)))?;

    // **文章必须在，而且必须已经批准或已发布**。
    //
    // **两个都放行**：回填是**更新**——第一次回填之后文章就变成
    // 「已发布」了，用户要改一个填错的数字时**必须还能再回填一次**。
    // 只认「已批准」的话，回填一辈子只能用一次。
    //
    // **状态从 `article::read_status` 读**：article 表的 SQL 只留在
    // `domain/article.rs` 一处——这里自己再写一遍，
    // 迟早会把「查无此行」与「真出错」混成一句。
    let status = article::read_status(&tx, input.article_id)?
        .ok_or_else(|| "文章不存在，可能已被删除".to_string())?;
    if status != article::STATUS_APPROVED && status != article::STATUS_PUBLISHED {
        return Err(format!(
            "回填发布数据失败: 文章当前是「{}」，只有「已批准」或「已发布」的文章才能回填",
            article::status_label(&status)
        ));
    }

    // **插 SQL 不写 `created_at`**：那一列由数据库默认值填充。
    // **冲突时也不改 `created_at`**：它是「这条记录第一次建的时间」，
    // 覆盖成回填时间就丢了「这条记录是什么时候开始有的」。
    //
    // **`fetched_at` 每次都更新**：它是「这批数据是什么时候抓回来的」。
    //
    // **`data_cutoff_at` 冲突时也要更新**：它是「这次填的截止时间」——
    // 用户发现上次填错了，改一下就该生效。
    //
    // **不填就覆盖成空（NULL）**，与那些数值同一个口径（回填是覆盖，不是保留）：
    // 这次没填截止时间就是「这次没拿到那个截止点」，
    // 留着上次的值等于把两次回填的数据混成一条。
    tx.execute(
        "INSERT INTO publish_record
           (article_id, platform, url, published_at, data_cutoff_at, views, likes, saves, shares, fans, fetched_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, datetime('now','localtime'))
         ON CONFLICT(article_id, platform) DO UPDATE SET
           url = excluded.url,
           published_at = excluded.published_at,
           data_cutoff_at = excluded.data_cutoff_at,
           views = excluded.views,
           likes = excluded.likes,
           saves = excluded.saves,
           shares = excluded.shares,
           fans = excluded.fans,
           fetched_at = excluded.fetched_at",
        params![
            input.article_id,
            platform.as_str(),
            input.url,
            published_at,
            data_cutoff_at,
            input.views,
            input.likes,
            input.saves,
            input.shares,
            input.fans,
        ],
    )
    .map_err(|e| format!("回填发布数据失败: {}", brief_db_error(&e)))?;

    // **把文章标成已发布**（**同一把事务里**）：人已经发出去了，
    // 库里的状态要跟上现实。
    //
    // **已经是「已发布」就别再标一遍**：`mark_published` 只认
    // 「已批准」→「已发布」，对已发布的再调一次会报错——
    // 而这次回填**不该**因为「它本来就是已发布」而失败。
    if status == article::STATUS_APPROVED {
        article::mark_published(&tx, input.article_id)?;
    }

    let id: i64 = tx
        .query_row(
            "SELECT id FROM publish_record WHERE article_id = ?1 AND platform = ?2",
            params![input.article_id, platform.as_str()],
            |r| r.get(0),
        )
        .map_err(|e| format!("回填发布数据失败: {}", brief_db_error(&e)))?;
    let record = get_by_id(&tx, id)?;

    // **出错时 `Transaction` 析构自动回滚**，不留半截状态。
    tx.commit()
        .map_err(|e| format!("回填发布数据失败: {}", brief_db_error(&e)))?;
    Ok(record)
}

/// 列出某人设下的发布记录（**连文章标题与状态一起带出来**）。
///
/// **为什么按人设筛**：发布记录本身没有 `ip_id`——
/// 它挂在文章上，而文章挂在人设上。发布页是「某个人设的发布情况」，
/// 所以从 `article` 那边join 过来筛。
pub fn list(
    conn: &DbConn,
    ip_id: i64,
    limit: Option<i64>,
) -> Result<Vec<PublishRecordRow>, String> {
    let limit = effective_limit(limit);
    let sql = "SELECT r.id, r.article_id, a.title, a.status, r.platform, r.url, r.published_at,
                      r.data_cutoff_at, r.views, r.likes, r.saves, r.shares, r.fans,
                      r.fetched_at, r.created_at
               FROM publish_record r
               JOIN article a ON a.id = r.article_id
               WHERE a.ip_id = ?1
               ORDER BY r.created_at DESC, r.id DESC
               LIMIT ?2";
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("准备发布记录查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![ip_id, limit], row_to_row)
        .map_err(|e| format!("查询发布记录失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取发布记录出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 读一条发布记录。
fn get_by_id(conn: &rusqlite::Connection, id: i64) -> Result<PublishRecord, String> {
    let sql = format!("SELECT {COLUMNS} FROM publish_record WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备发布记录查询失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_record)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "发布记录不存在".to_string(),
            other => format!("读取发布记录失败: {}", brief_db_error(&other)),
        })?;
    Ok(row)
}

/// 这条发布记录在不在库里。
///
/// **为什么需要它**：评论挂在发布记录上（`comment.record_id` 有外键）——
/// 记录不存在时插评论会被数据库拒掉，但那句报错说的是「外键约束」，
/// 用户看不懂。先查一次，给一句能照着改的话。
pub fn exists(conn: &DbConn, id: i64) -> Result<bool, String> {
    let mut stmt = conn
        .prepare("SELECT 1 FROM publish_record WHERE id = ?1")
        .map_err(|e| format!("准备发布记录查询失败: {}", brief_db_error(&e)))?;
    match stmt.query_row(params![id], |r| r.get::<_, i64>(0)) {
        Ok(_) => Ok(true),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
        Err(e) => Err(format!("查询发布记录失败: {}", brief_db_error(&e))),
    }
}

/// 一行 → 一条发布记录。
fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<PublishRecord> {
    Ok(PublishRecord {
        id: row.get("id")?,
        article_id: row.get("article_id")?,
        platform: row.get("platform")?,
        url: row.get("url")?,
        published_at: row.get("published_at")?,
        data_cutoff_at: row.get("data_cutoff_at")?,
        views: row.get("views")?,
        likes: row.get("likes")?,
        saves: row.get("saves")?,
        shares: row.get("shares")?,
        fans: row.get("fans")?,
        fetched_at: row.get("fetched_at")?,
        created_at: row.get("created_at")?,
    })
}

/// 一行 → 一条「连着文章」的发布记录。
fn row_to_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PublishRecordRow> {
    Ok(PublishRecordRow {
        id: row.get("id")?,
        article_id: row.get("article_id")?,
        article_title: row.get("title")?,
        article_status: row.get("status")?,
        platform: row.get("platform")?,
        url: row.get("url")?,
        published_at: row.get("published_at")?,
        data_cutoff_at: row.get("data_cutoff_at")?,
        views: row.get("views")?,
        likes: row.get("likes")?,
        saves: row.get("saves")?,
        shares: row.get("shares")?,
        fans: row.get("fans")?,
        fetched_at: row.get("fetched_at")?,
        created_at: row.get("created_at")?,
    })
}

/// **四个平台的中文名**（拼成「公众号 / 小红书 / 知乎 / 头条」）。
///
/// **为什么在这里拼**：错误文案要告诉用户「能填哪几个」，
/// 而那四个中文名已经有一份了（`domain::platform::display_name`）——
/// 再抄一份就会分叉。
fn available_platforms() -> String {
    Platform::ALL
        .iter()
        .map(|p| crate::domain::platform::display_name(*p))
        .collect::<Vec<_>>()
        .join(" / ")
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::domain::test_support;
    use crate::infra::db::conn;

    /// 建一个临时库。
    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造一份回填输入。
    fn input(article_id: i64, platform: &str, views: i64) -> PublishRecordInput {
        PublishRecordInput {
            article_id,
            platform: platform.to_string(),
            url: Some("https://example.com/a".to_string()),
            published_at: Some("2026-12-20 10:00:00".to_string()),
            data_cutoff_at: None,
            views,
            likes: 1,
            saves: 2,
            shares: 3,
            fans: 4,
        }
    }

    /// 造一篇**已批准**的文章，返回它的 id。
    fn approved_article(conn: &rusqlite::Connection) -> i64 {
        let ip_id = test_support::insert_ip_profile(conn).expect("插人设");
        test_support::insert_article_with_status(conn, ip_id, "标题", "正文", article::STATUS_APPROVED)
            .expect("插已批准的文章")
    }

    /// **回填是「更新」不是「插入」**：同一篇文章在同一平台回填两次，
    /// 库里**只有一条**记录，数值是**后者**不是两者之和。
    ///
    /// **为什么要钉这条**：唯一索引只保证「不会插出两条」，
    /// 但如果实现写成 `INSERT OR REPLACE`，第二次回填会把 `id` 换掉——
    /// 而 `comment` 表有外键指向 `publish_record(id)`，
    /// 换 id 等于**把已有的评论变成孤儿**。
    ///
    /// **断言里查了 `id`**：不查的话，「实现写成 `INSERT OR REPLACE`」
    /// 这一种回归**照样会绿**（还是一行、数值还是后者）——
    /// 只有把 id 也钉住，才真的抓得住它。
    #[test]
    fn the_second_backfill_updates_instead_of_inserting() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        // **必须是「已批准」**：草稿不许回填（那条另有测试守着）。
        let article_id = test_support::insert_article_with_status(
            &c,
            ip_id,
            "标题",
            "正文",
            article::STATUS_APPROVED,
        )
        .expect("插一篇已批准的");

        let first = input(article_id, "wechat", 10);
        let first_rec = upsert(&pool, &first).expect("第一次回填");
        let second = input(article_id, "wechat", 35);
        let rec = upsert(&pool, &second).expect("第二次回填");

        assert_eq!(rec.views, 35, "数值要是后者，不是 10 + 35");
        // **id 不许换**：换了等于把已有的评论变成孤儿。
        assert_eq!(
            rec.id, first_rec.id,
            "回填不许换 id（换了等于把评论变成孤儿）"
        );
        let rows = list(&c, ip_id, None).expect("列发布记录");
        assert_eq!(rows.len(), 1, "同一篇文章在同一平台只能有一条记录: {rows:?}");
        assert_eq!(rows[0].id, rec.id, "列表里那一条就是刚回填的那一条: {rows:?}");
        assert_eq!(rows[0].views, 35, "数值要被覆盖: {rows:?}");
    }

    /// **草稿不许回填**。
    ///
    /// **为什么要这条**：状态机是 `draft → approved → published`，
    /// 「已发布」由**回填**触发——而它前面的「已批准」是用户说「可以发」的那一步。
    /// 跳过它，「已批准」这个状态就没有意义了。
    #[test]
    fn a_draft_article_cannot_be_backfilled() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article_id =
            test_support::insert_article(&c, ip_id, "草稿", "正文").expect("插草稿");

        let err = upsert(&pool, &input(article_id, "wechat", 10))
            .expect_err("草稿不许回填");
        assert!(
            err.contains("已批准"),
            "错误文案要说清是哪一步不对: {err}"
        );
    }

    /// **文章 id 不对要当场拒掉**。
    ///
    /// **为什么要这条**：id 是 0 或负数时，那不是「这篇文章」，
    /// 而是一个根本没进过数据库的值——放它过去只会拿到一句
    /// 「文章不存在」，说清不了真正的原因。
    #[test]
    fn an_invalid_article_id_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let _ = approved_article(&c); // 插一篇，让库不是空的

        let err = upsert(&pool, &input(0, "wechat", 10)).expect_err("id 不对必须被拒");
        assert!(
            err.contains("文章 id 不对"),
            "错误文案要说清是 id 不对: {err}"
        );
    }

    /// **文章不存在要说「不存在」**。
    ///
    /// **为什么这条要钉**：回填的文章早就被人删掉是常事——
    /// 但「不存在」与「数据库坏了」是两回事，说混了用户会以为数据没了。
    #[test]
    fn a_missing_article_is_refused_with_a_missing_article_message() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let _ = approved_article(&c); // 插一篇，让库不是空的
        let missing = 999_999;

        let err = upsert(&pool, &input(missing, "wechat", 10)).expect_err("文章不存在必须被拒");
        assert!(
            err.contains("可能已被删除"),
            "文章不存在要说「可能已被删除」: {err}"
        );
        assert!(
            !err.contains("读取文章状态失败"),
            "文章不存在不是数据库故障，不许说成故障: {err}"
        );
    }

    /// **平台不能是空串**。
    ///
    /// **为什么**：前端还没选平台时会发空串或 `null`——
    /// 说一句「平台不能为空」比说「「」不是可用平台」清楚。
    #[test]
    fn an_empty_platform_is_refused_with_a_clear_message() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let article_id = approved_article(&c);

        let err = upsert(&pool, &input(article_id, "", 10)).expect_err("空平台必须被拒");
        assert!(
            err.contains("平台不能为空"),
            "空平台要说清是平台没填: {err}"
        );
    }

    /// **平台值不对要拦下来，并说清能填哪几个**。
    #[test]
    fn an_unknown_platform_is_refused_with_a_chinese_message() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let article_id = approved_article(&c);

        let err = upsert(&pool, &input(article_id, "douyin", 10))
            .expect_err("未知平台必须被拒");
        assert!(err.contains("douyin"), "错误文案要带上用户填的值: {err}");
        assert!(err.contains("公众号"), "错误文案要说清能填哪几个: {err}");
    }

    /// **回填完，文章的状态必须是「已发布」**。
    ///
    /// **为什么要这条**：「已发布」由回填这个动作触发——
    /// 人已经发出去了，库里的状态要跟上现实。
    /// 这一步与「写发布记录」在**同一把事务**里，所以要么都成，要么都不成。
    #[test]
    fn backfilling_marks_the_article_as_published() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let article_id = approved_article(&c);

        upsert(&pool, &input(article_id, "wechat", 10)).expect("回填");
        let article = article::get(&c, article_id).expect("读回文章");
        assert_eq!(
            article.status, article::STATUS_PUBLISHED,
            "回填之后文章必须是已发布"
        );
    }

    /// **列表要连着文章标题一起带出来**。
    ///
    /// **为什么**：发布记录自己只有 `article_id`——
    /// 光有 id 没人认得出是哪篇。
    #[test]
    fn the_list_carries_the_article_title() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article_id = test_support::insert_article_with_status(
            &c, ip_id, "认得出的标题", "正文", article::STATUS_APPROVED,
        )
        .expect("插已批准的文章");

        upsert(&pool, &input(article_id, "zhihu", 12)).expect("回填");
        let rows = list(&c, ip_id, None).expect("列发布记录");
        assert_eq!(rows.len(), 1, "应该有且只有一条: {rows:?}");
        assert_eq!(rows[0].article_title, "认得出的标题");
        assert_eq!(rows[0].platform, "zhihu");
        assert_eq!(rows[0].views, 12);
        assert_eq!(rows[0].article_status, article::STATUS_PUBLISHED);
    }

    /// **别人的文章不许出现在列表里**。
    #[test]
    fn the_list_is_scoped_to_one_persona() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_a = test_support::insert_ip_profile(&c).expect("插人设 A");
        let ip_b = test_support::insert_ip_profile_with(&c, "人设B", "技术", "人设")
            .expect("插人设 B");
        let article_id =
            test_support::insert_article_with_status(&c, ip_a, "A 的文章", "正文", article::STATUS_APPROVED)
                .expect("插文章");

        upsert(&pool, &input(article_id, "wechat", 10)).expect("回填");
        let rows = list(&c, ip_b, None).expect("列 B 的发布记录");
        assert!(rows.is_empty(), "B 名下不该看到 A 的记录: {rows:?}");
    }

    /// **limit 要夹到 `[1, MAX_LIMIT]`**。
    ///
    /// **为什么要钉这条**：`LIMIT -1` 在 SQLite 里表示「不限」——
    /// 负数漏过去的话，一次就把该人设的全部记录都拉出来了。
    #[test]
    fn the_limit_is_clamped_into_a_sane_range() {
        assert_eq!(effective_limit(None), DEFAULT_LIMIT, "不填就用默认条数");
        assert_eq!(effective_limit(Some(30)), 30, "正常的条数原样用");
        assert_eq!(effective_limit(Some(0)), 1, "0 不是合法条数，夹到 1");
        assert_eq!(effective_limit(Some(-1)), 1, "负数会变成 SQLite 的「不限」，必须夹住");
        assert_eq!(effective_limit(Some(999_999)), MAX_LIMIT, "超上限要夹住");
    }

    /// **`null` 的数值要当 0**。
    ///
    /// **为什么**：前端可能发 `null` 而不是省略那个键——
    /// serde 收到 `null` 本来会让**整条**反序列化失败，回一句英文的报错。
    #[test]
    fn a_null_counter_is_read_as_zero() {
        use serde_json::json;

        let raw = json!({
            "articleId": null,
            "platform": null,
            "views": null,
            "likes": null,
            "saves": 7
        });
        let input: PublishRecordInput =
            serde_json::from_value(raw).expect("null 的数值要当 0，不许整条失败");
        assert_eq!(input.article_id, 0, "null 的文章 id 当 0");
        assert_eq!(input.platform, "", "null 的平台当空串（后面那道校验会说清「平台不能为空」）");
        assert_eq!(input.views, 0, "null 的数值当 0");
        assert_eq!(input.likes, 0, "null 的数值当 0");
        // **正常的数字要照常解析**：否则 `null_as_zero` 改成永远返回 0，
        // 这条用例照样绿，而所有从 JSON 来的计数都会变成 0。
        assert_eq!(input.saves, 7, "正常的数字要照原样解析: {input:?}");
    }

    /// **三个可空文本列不许写错列**。
    ///
    /// **为什么要这条**：`url` / `published_at` / `data_cutoff_at`
    /// **都是 `Option<String>`**，类型一模一样——把 `params!` 里的三个值
    /// **换个位置**，**编译照样通过、现有测试照样全绿**，
    /// 而库里每一行的「链接」「发布时间」「数据截至」全落在了**别的列**。
    ///
    /// **所以要真去读回来**，逐列断言值落在对的列上。
    #[test]
    fn the_optional_text_columns_are_not_swapped() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article_id = test_support::insert_article_with_status(
            &c,
            ip_id,
            "标题",
            "正文",
            article::STATUS_APPROVED,
        )
        .expect("插已批准的文章");
        let mut inp = input(article_id, "wechat", 10);
        inp.url = Some("https://example.com/url".to_string());
        inp.published_at = Some("2026-12-20 10:00:00".to_string());
        inp.data_cutoff_at = Some("2026-12-19 23:59:59".to_string());
        let rec = upsert(&pool, &inp).expect("回填");
        // **返回值也逐列断言**：返回值走的是 `row_to_record` 这条读路径，
        // 与 `list` 走的 `row_to_row` **不是同一条**——
        // 这里写错列，列表那边照样全绿，而**给前端的那条记录是错的**。
        assert_eq!(
            rec.url.as_deref(),
            Some("https://example.com/url"),
            "url 写错列了: {rec:?}"
        );
        assert_eq!(
            rec.published_at.as_deref(),
            Some("2026-12-20 10:00:00"),
            "发布时间写错列了: {rec:?}"
        );
        assert_eq!(
            rec.data_cutoff_at.as_deref(),
            Some("2026-12-19 23:59:59"),
            "截止时间没存进去或写错列了: {rec:?}"
        );
        let rows = list(&c, ip_id, None).expect("列发布记录");
        assert_eq!(rows.len(), 1, "应该只有一条: {rows:?}");
        assert_eq!(
            rows[0].url.as_deref(),
            Some("https://example.com/url"),
            "url 写错列了: {rows:?}"
        );
        assert_eq!(
            rows[0].published_at.as_deref(),
            Some("2026-12-20 10:00:00"),
            "发布时间写错列了: {rows:?}"
        );
        assert_eq!(
            rows[0].data_cutoff_at.as_deref(),
            Some("2026-12-19 23:59:59"),
            "截止时间没存进去或写错列了: {rows:?}"
        );
    }

    /// **这次不填截止时间，老的值要被抹成空（NULL）**。
    ///
    /// **为什么要钉这条**：回填的口径是**覆盖，不是保留**——
    /// 那些数值「没填就是 0」，这一列「没填就是空」，是同一个口径。
    /// 这次没填截止时间就是「这次没拿到那个截止点」，
    /// 留着上次的值等于把两次回填的数据混成一条。
    ///
    /// **钉住「不是保留」**：若哪天有人改成
    /// `COALESCE(excluded.data_cutoff_at, publish_record.data_cutoff_at)`，
    /// 界面上的截止时间会一直停在上一次——
    /// 用户看到的是「这批数字统计到哪天」被**默默地写成了另一个时间**，
    /// 而那件事根本没发生。
    #[test]
    fn a_backfill_without_a_cutoff_clears_the_previous_one() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article_id = test_support::insert_article_with_status(
            &c,
            ip_id,
            "标题",
            "正文",
            article::STATUS_APPROVED,
        )
        .expect("插已批准的文章");

        let mut first = input(article_id, "wechat", 10);
        first.data_cutoff_at = Some("2026-12-19 23:59:59".to_string());
        upsert(&pool, &first).expect("第一次回填");
        let rows = list(&c, ip_id, None).expect("列发布记录");
        assert_eq!(
            rows[0].data_cutoff_at.as_deref(),
            Some("2026-12-19 23:59:59"),
            "第一次回填的截止时间要存进去: {rows:?}"
        );

        // 第二次**不填**截止时间：老值必须被抹成空。
        let second = input(article_id, "wechat", 20);
        upsert(&pool, &second).expect("第二次回填");
        let rows = list(&c, ip_id, None).expect("再列发布记录");
        assert_eq!(rows.len(), 1, "回填是更新，不该多出一行: {rows:?}");
        assert!(
            rows[0].data_cutoff_at.is_none(),
            "这次没填截止时间，老值就该被抹成空（不是保留），实际: {rows:?}"
        );
    }

    /// **填错格式的时间要被拒**——不许把坏值存进库。
    ///
    /// **为什么这条重要**：发布时间是手填的自由文本。
    /// `2026/12/20` 这种写法看着像日期，但字符串排序排在 `2026-12-20` **后面**
    /// （`/` 的码位比 `-` 大）——放它进库，「按时间排序」立刻排错，
    /// 而错得很**安静**：列表看上去还是有顺序的，只是顺序不对。
    #[test]
    fn a_wrongly_formatted_published_at_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article_id = test_support::insert_article_with_status(
            &c,
            ip_id,
            "标题",
            "正文",
            article::STATUS_APPROVED,
        )
        .expect("插一篇已批准的");

        let mut bad = input(article_id, "wechat", 1);
        bad.published_at = Some("2026/12/20".to_string());
        let err = upsert(&pool, &bad).expect_err("填错格式应被拒");
        assert!(
            err.contains("发布时间格式不对"),
            "错误文案要说清是哪个字段坏了，实际: {err}"
        );
        assert!(
            !err.contains("："),
            "错误文案不该用全角冒号，实际: {err}"
        );

        // **库里不许有这一条**。
        let rows = list(&c, ip_id, None).expect("列发布记录");
        assert!(rows.is_empty(), "填错的时间不该落库，实际: {rows:?}");
    }

    /// **数据截至时间填错也要被拒**——它是另一个字段，各拒各的。
    #[test]
    fn a_wrongly_formatted_data_cutoff_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article_id = test_support::insert_article_with_status(
            &c,
            ip_id,
            "标题",
            "正文",
            article::STATUS_APPROVED,
        )
        .expect("插一篇已批准的");

        let mut bad = input(article_id, "wechat", 1);
        bad.data_cutoff_at = Some("昨天下午".to_string());
        let err = upsert(&pool, &bad).expect_err("填错格式应被拒");
        assert!(
            err.contains("数据截至时间格式不对"),
            "错误文案要说清是哪个字段坏了，实际: {err}"
        );
    }

    /// **三种写法都要收，归一化成同一个格式**。
    #[test]
    fn the_three_accepted_formats_are_normalized_to_one() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article_id = test_support::insert_article_with_status(
            &c,
            ip_id,
            "标题",
            "正文",
            article::STATUS_APPROVED,
        )
        .expect("插一篇已批准的");

        for (raw, want) in [
            ("2026-12-20 10:00:00", "2026-12-20 10:00:00"),
            ("2026-12-20 10:00", "2026-12-20 10:00:00"),
            ("2026-12-20", "2026-12-20 00:00:00"),
            ("  2026-12-20 10:00:00  ", "2026-12-20 10:00:00"),
        ] {
            let mut one = input(article_id, "wechat", 1);
            one.published_at = Some(raw.to_string());
            let rec = upsert(&pool, &one).expect("回填");
            assert_eq!(
                rec.published_at.as_deref(),
                Some(want),
                "「{raw}」应归一化成「{want}」"
            );
        }
    }

    /// **数据截至时间也要归一化**。
    #[test]
    fn the_data_cutoff_is_normalized_too() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article_id = test_support::insert_article_with_status(
            &c,
            ip_id,
            "标题",
            "正文",
            article::STATUS_APPROVED,
        )
        .expect("插一篇已批准的");

        let mut one = input(article_id, "wechat", 1);
        one.data_cutoff_at = Some("2026-12-20".to_string());
        let rec = upsert(&pool, &one).expect("回填");
        assert_eq!(
            rec.data_cutoff_at.as_deref(),
            Some("2026-12-20 00:00:00"),
            "只给日期时要补 00:00:00"
        );
    }

    /// **年份不对的时间要被拒**——两位数年份、带符号的年份、公元前的年份。
    ///
    /// **为什么这条重要**：chrono 的 `%Y` **不是「4 位年份」**——
    /// 它照单全收 1~4 位（`26-12-20` 会被当成**公元 26 年**），
    /// 也收 `-` / `+` 前缀（`-2026-12-20` 变成**公元前 2026 年**）。
    ///
    /// **这些是「错得很安静」的脏数据**：用户明明填的是 2026 年，
    /// 库里落成 `0026-12-20`——列表显示得出来，
    /// 但排序与「按时间段统计」全歪，而且**没人会发现**。
    ///
    /// **四个坏值各自被哪道检查挡住**（两道都要在，少一道就有漏网的）：
    /// - `26-12-20`：位数不够 → 「开头四位是数字」那道挡住；
    /// - `-2026-12-20`：负年份 → 同样被那道挡住（`-` 不是数字）；
    /// - `+2026-12-20`：**带正号**，chrono 会照收且**不限制位数**——
    ///   它解析出来是**公元 2026 年**，年份范围那道**挡不住**，
    ///   只有「开头四位是数字」那道挡得住；
    /// - `0000-01-01`：四位数字、却不是公元后的年份 →
    ///   能过「开头四位是数字」那道，得靠**年份范围**再挡一道。
    ///
    /// **为什么在入库前拒**：坏值一旦落库，事后要清洗的是**所有历史行**，
    /// 而用户已经看着 `0026-12-20` 做过一轮判断了。
    #[test]
    fn a_two_digit_signed_or_zero_year_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article_id = test_support::insert_article_with_status(
            &c,
            ip_id,
            "标题",
            "正文",
            article::STATUS_APPROVED,
        )
        .expect("插一篇已批准的");

        for bad in ["26-12-20", "-2026-12-20", "+2026-12-20", "0000-01-01"] {
            let mut one = input(article_id, "wechat", 1);
            one.published_at = Some(bad.to_string());
            let err = upsert(&pool, &one).expect_err("年份不对必须被拒");
            assert!(
                err.contains("发布时间格式不对"),
                "错误文案要说清是哪个字段坏了，实际: {err}"
            );
            assert!(
                !err.contains("："),
                "错误文案不该用全角冒号，实际: {err}"
            );
            // **库里不许留下这一条**。
            let rows = list(&c, ip_id, None).expect("列发布记录");
            assert!(rows.is_empty(), "「{bad}」不该落库，实际: {rows:?}");
        }
    }

    /// **两个时间都不填，也要能正常回填**——两列都是 NULL。
    ///
    /// **为什么这条重要**：前端最常见的路径恰恰是「发布时间不填」。
    ///
    /// **为什么钉住「是 NULL 不是空串」**：空串与 NULL 在库里是两样东西——
    /// 空串是「填了一个空的」，NULL 是「没填」。
    /// 存成空串的话，「没填时间」与「时间被清空成空」就分不开了。
    #[test]
    fn a_backfill_without_any_datetime_leaves_both_columns_null() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article_id = test_support::insert_article_with_status(
            &c,
            ip_id,
            "标题",
            "正文",
            article::STATUS_APPROVED,
        )
        .expect("插一篇已批准的");

        let mut one = input(article_id, "wechat", 1);
        one.published_at = None;
        one.data_cutoff_at = None;
        let rec = upsert(&pool, &one).expect("两个时间都不填也要能回填");
        assert_eq!(rec.published_at, None, "发布时间要是 NULL，不是空串: {rec:?}");
        assert_eq!(
            rec.data_cutoff_at, None,
            "数据截至时间要是 NULL，不是空串: {rec:?}"
        );

        let rows = list(&c, ip_id, None).expect("列发布记录");
        assert_eq!(rows.len(), 1, "应该只有一条: {rows:?}");
        assert_eq!(rows[0].published_at, None, "发布时间要是 NULL: {rows:?}");
        assert_eq!(
            rows[0].data_cutoff_at, None,
            "数据截至时间要是 NULL: {rows:?}"
        );
    }

    /// **存在性要分得出「有」与「没有」**。
    ///
    /// **为什么要这条**：`exists()` 是给评论那层用的——
    /// 评论挂在发布记录上，记录不在时插评论会被外键拒掉，
    /// 而那句报错用户看不懂。查一次、给一句人话，是这条 API 的全部用处。
    #[test]
    fn an_existing_publish_record_is_found() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article_id = test_support::insert_article(&c, ip_id, "标题", "正文").expect("插文章");
        let record_id =
            test_support::insert_publish_record(&c, article_id, "wechat").expect("插发布记录");

        assert!(
            exists(&c, record_id).expect("查存在"),
            "刚插进去的发布记录该被认出来"
        );
        assert!(
            !exists(&c, record_id + 1000).expect("查存在"),
            "不存在的发布记录该被认出来"
        );
    }
}
