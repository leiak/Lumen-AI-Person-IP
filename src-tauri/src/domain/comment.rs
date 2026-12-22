//! 评论：入库、去重、列表与打标写回。
//!
//! **两种来源的去重口径不一样**（`001_init.sql` 里两个唯一索引）：
//! - **手动录入**（`external_id IS NULL`）：同一条发布记录下**同内容只留一条**
//!   （部分唯一索引 `idx_comment_manual_dup`）；
//! - **平台来源**（`external_id` 非空）：按**平台侧评论 id** 去重
//!   （`idx_comment_record_external`）——同文案不同用户互不影响。
//!
//! **为什么不用「先 SELECT 查重、再 INSERT」**：那是 TOCTOU 竞态——
//! 并发导入两条相同的手动评论时，两条都通过 SELECT 检查，后一条仍会撞唯一约束。
//! 带谓词的 `ON CONFLICT` 由数据库原子仲裁，天然免疫。
//!
//! **冲突时只更新正文，不动标签**：重新导入同一条评论**不许**把它已经打好的标签抹掉。
//!
//! **跨来源不去重是「有意为之」**：手动录入的一条评论与平台抓来的同一条评论
//! （文案一样）**会并存两条**——两个唯一索引的口径本来就不同
//! （手动按内容去重、平台按平台侧 id 去重）。
//! 规格没有定义跨来源去重，强行合并要把两边的 id 语义搅在一起。
//! **列表展示时不要把两者混作一谈**：手动那条没有平台侧 id。

use crate::domain::publish_record;
use crate::infra::db::{brief_db_error, DbConn};
use crate::models::Comment;
use rusqlite::params;

/// 情感倾向的合法取值（与 `001_init.sql` 的 CHECK 一致）。
pub const SENTIMENTS: [&str; 4] = ["positive", "neutral", "negative", "question"];

/// 用户意图的合法取值（与 `001_init.sql` 的 CHECK 一致）。
pub const INTENTS: [&str; 5] = ["求更新", "质疑", "纠错", "催更", "无"];

/// 话题类型的合法取值（与 `001_init.sql` 的 CHECK 一致）。
pub const TOPICS: [&str; 5] = ["选题", "深度", "观点", "干货", "标题"];

/// 列表默认条数。
pub const DEFAULT_LIMIT: i64 = 200;

/// 列表条数上限。
pub const MAX_LIMIT: i64 = 1000;

/// 列表要读的列（`list` 与 `list_untagged` **共用这一份**）。
///
/// **为什么提出来**：两份列清单手抄两遍，改了一处忘了另一处，
/// 症状是「列表少一列」——而两处的列名一模一样，肉眼很难发现。
const COLUMNS: &str = "id, record_id, external_id, content, sentiment, intent, topic, created_at";

/// 「还没打标」的谓词（`list_untagged` 与 `count_untagged` **共用这一份**）。
///
/// **三个标签里有一个是空的**就算没打标。
/// **为什么提出来**：`count_untagged` 的文档承诺「与 `list_untagged` 同一个口径」，
/// 而这个一致性只靠两段手抄的 SQL 撑着——抄错一处，条数与列表就对不上了。
const UNTAGGED_PRED: &str = "(sentiment IS NULL OR intent IS NULL OR topic IS NULL)";

/// 一条评论的打标结果。
///
/// **`None` = 那一组标签没定**：
/// 模型没给、给了非法值、或者压根没解析出来——都落成 `None`。
#[derive(Debug, Clone, PartialEq)]
pub struct TagAssignment {
    /// 评论 id（`comment.id`）。
    pub comment_id: i64,
    /// 情感倾向。
    pub sentiment: Option<String>,
    /// 用户意图。
    pub intent: Option<String>,
    /// 话题类型。
    pub topic: Option<String>,
}

/// 把 limit 夹到 `[1, MAX_LIMIT]`；`None` 用默认条数。
///
/// **只给 `list` 用**：`list_untagged` 的条数是**必填**的
/// （打标时一次喂一批，条数由调用方定），
/// 它自己夹 `[1, MAX_LIMIT]`、没有「不填就用默认」这一档。
fn effective_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// 确认这条发布记录在库里。
///
/// **评论挂在发布记录上**（`comment.record_id` 有外键）——
/// 记录不存在时插评论会被数据库拒掉，但那句报错说的是「外键约束」，
/// 用户看不懂。**先查一次**，给一句能照着改的话。
pub fn ensure_record(conn: &DbConn, record_id: i64) -> Result<(), String> {
    if record_id <= 0 {
        return Err("发布记录 id 不对".to_string());
    }
    if !publish_record::exists(conn, record_id)? {
        return Err("这条发布记录不存在，可能已被删除".to_string());
    }
    Ok(())
}

/// 写入一条**手动录入**的评论（`external_id` 为空）。
///
/// **去重靠内容**：`ON CONFLICT(record_id, content) WHERE external_id IS NULL`。
/// 冲突目标必须与索引谓词**完全一致**——写成 `ON CONFLICT(record_id, content)`
/// （漏掉 `WHERE` 子句）会报「ON CONFLICT clause does not match any ...」。
///
/// **冲突时只更新正文**：已经打好的标签**不许**被重新导入抹掉。
///
/// **写入与回读在同一个事务里**：回读落空（并发删掉了发布记录）时，
/// 报「读不回来」的同时库里**并没有**那条评论——
/// 两步各自提交的话，报错与实际状态就对不上了。
///
/// **本函数自带事务，调用方不要在外层再开事务**：
/// SQLite 不许在事务里再开事务（会报「不能在事务里开事务」）。
///
/// **每条评论一次 fsync 不是这次改动带来的回退**：
/// 改动前那句 `conn.execute` 本身就是一次隐式事务 = 一次 fsync，
/// 前后 fsync 次数完全一样——这次只是把「写 + 回读」变成了原子的。
pub fn insert_manual(conn: &DbConn, record_id: i64, content: &str) -> Result<i64, String> {
    let text = content.trim();
    if text.is_empty() {
        return Err("评论内容不能为空".to_string());
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("开启写入事务失败: {}", brief_db_error(&e)))?;
    tx.execute(
        "INSERT INTO comment (record_id, external_id, content)
         VALUES (?1, NULL, ?2)
         ON CONFLICT(record_id, content) WHERE external_id IS NULL
         DO UPDATE SET content = excluded.content",
        params![record_id, text],
    )
    .map_err(|e| format!("写入评论失败: {}", brief_db_error(&e)))?;
    let id = tx
        .query_row(
            "SELECT id FROM comment WHERE record_id = ?1 AND content = ?2 AND external_id IS NULL",
            params![record_id, text],
            |r| r.get::<_, i64>(0),
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "评论写入后读不回来".to_string(),
            other => format!("读取评论失败: {}", brief_db_error(&other)),
        })?;
    tx.commit()
        .map_err(|e| format!("提交写入事务失败: {}", brief_db_error(&e)))?;
    Ok(id)
}

/// 写入一条**平台来源**的评论（`external_id` 非空）。
///
/// **去重靠平台侧 id**：`ON CONFLICT(record_id, external_id)`。
///
/// **平台侧 id 为空的评论不入库**——设计文档的实现约束写明
/// 「平台来源的评论若取不到 external_id，不应按平台来源入库」。
/// 它会落进「同内容只留一条」的手动分支，
/// 等于退回「同文案不同用户互相覆盖」的老问题。
///
/// **写入与回读在同一个事务里**：理由与 [`insert_manual`] 一样——
/// 回读落空时，报错与库里的实际状态要一致。
///
/// **本函数自带事务，调用方不要在外层再开事务**：
/// SQLite 不许在事务里再开事务（会报「不能在事务里开事务」）。
///
/// **每条评论一次 fsync 不是这次改动带来的回退**：
/// 改动前那句 `conn.execute` 本身就是一次隐式事务 = 一次 fsync，
/// 前后 fsync 次数完全一样——这次只是把「写 + 回读」变成了原子的。
pub fn insert_external(
    conn: &DbConn,
    record_id: i64,
    external_id: &str,
    content: &str,
) -> Result<i64, String> {
    let ext = external_id.trim();
    if ext.is_empty() {
        return Err("平台侧评论 id 不能为空".to_string());
    }
    let text = content.trim();
    if text.is_empty() {
        return Err("评论内容不能为空".to_string());
    }
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("开启写入事务失败: {}", brief_db_error(&e)))?;
    tx.execute(
        "INSERT INTO comment (record_id, external_id, content)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(record_id, external_id) DO UPDATE SET content = excluded.content",
        params![record_id, ext, text],
    )
    .map_err(|e| format!("写入评论失败: {}", brief_db_error(&e)))?;
    let id = tx
        .query_row(
            "SELECT id FROM comment WHERE record_id = ?1 AND external_id = ?2",
            params![record_id, ext],
            |r| r.get::<_, i64>(0),
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "评论写入后读不回来".to_string(),
            other => format!("读取评论失败: {}", brief_db_error(&other)),
        })?;
    tx.commit()
        .map_err(|e| format!("提交写入事务失败: {}", brief_db_error(&e)))?;
    Ok(id)
}

/// 列出某条发布记录下的评论。
///
/// **条数**：不填用默认条数（200），超上限夹到 1000，最少 1 条。
pub fn list(conn: &DbConn, record_id: i64, limit: Option<i64>) -> Result<Vec<Comment>, String> {
    let limit = effective_limit(limit);
    let sql = format!("SELECT {COLUMNS} FROM comment WHERE record_id = ?1 ORDER BY id LIMIT ?2");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备评论查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![record_id, limit], row_to_comment)
        .map_err(|e| format!("查询评论失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取评论出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 列出**还没打标**的评论（打标时喂给模型的那一批）。
///
/// **「没打标」= 三个标签里有一个是空的**：
/// 只要有一组缺，那条评论就还需要模型再看一眼。
///
/// **条数是必填的**（与 [`list`] 不同，没有「不填用默认」这一档）：
/// 夹到 `[1, MAX_LIMIT]`——**传 0 会被夹成 1 条**。
pub fn list_untagged(conn: &DbConn, record_id: i64, limit: i64) -> Result<Vec<Comment>, String> {
    let limit = limit.clamp(1, MAX_LIMIT);
    let sql = format!(
        "SELECT {COLUMNS} FROM comment WHERE record_id = ?1 AND {UNTAGGED_PRED} ORDER BY id LIMIT ?2"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备待打标评论查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![record_id, limit], row_to_comment)
        .map_err(|e| format!("查询待打标评论失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取评论出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 这条发布记录下**一共**有多少条评论。
///
/// **为什么要它**：导入与抓取都要报「新增了几条」——
/// 新增 = 导入后的条数 − 导入前的条数。
/// 没有它就只能报「处理了几条」，那会把**早就有的**也算成新的。
pub fn count(conn: &DbConn, record_id: i64) -> Result<i64, String> {
    conn.query_row(
        "SELECT COUNT(*) FROM comment WHERE record_id = ?1",
        params![record_id],
        |r| r.get(0),
    )
    .map_err(|e| format!("统计评论条数失败: {}", brief_db_error(&e)))
}

/// 这条发布记录下**还没打标**的评论有多少条。
///
/// **「没打标」= 三个标签里有一个是空的**（与 `list_untagged` 同一个口径，
/// 两边引用的是同一份谓词常量 `UNTAGGED_PRED`）。
pub fn count_untagged(conn: &DbConn, record_id: i64) -> Result<i64, String> {
    let sql = format!("SELECT COUNT(*) FROM comment WHERE record_id = ?1 AND {UNTAGGED_PRED}");
    conn.query_row(&sql, params![record_id], |r| r.get(0))
        .map_err(|e| format!("统计待打标评论条数失败: {}", brief_db_error(&e)))
}

/// 把打标结果写回库里。返回本次 UPDATE **命中**的评论条数。
///
/// **命中 ≠ 改动了标签**：标签值与原来完全相同的那条**也算一条**
/// （SQLite 把匹配到的行都算进影响行数）。
/// 三组标签都没定的**跳过不计**；
/// **评论不存在时静默跳过、不计入条数**（不报错）。
///
/// **调用方报「还剩几条没打标」时以 [`count_untagged`] 为准**——
/// 本函数的「命中条数」里可能有标签没变的那条，两者不是一回事。
///
/// **只写 `Some` 的那几列**：
/// 模型给不出合法值的那一列**保持原样**（多半是空），
/// 而不是被写成 `NULL`——把已经打好的标签抹掉是数据损坏。
///
/// **整批先校验、再整批写**（两趟）：
/// 那三列有 CHECK 约束，写坏了数据库会拒掉，
/// 但那句报错说清不了「能填哪几个」——
/// 所以**先把这批全校验一遍**，撞到非法值就返回，
/// 此时**一条都还没写**。
/// 校验过了才开事务写：**要么整批写进去，要么一条不写**。
///
/// **本函数自带事务，调用方不要在外层再开事务**：
/// SQLite 不许在事务里再开事务（会报「不能在事务里开事务」）。
///
/// **一条评论一次 UPDATE**：三个标签用
/// `CASE WHEN ?n IS NULL THEN 列 ELSE ?n END` 合成一句——
/// 分成三句 UPDATE 的话，「命中条数」就没法算了
/// （三句 UPDATE 的影响行数是标签数，不是评论数）。
///
/// **逐条调用 [`insert_manual`] / [`insert_external`] 时每条一次 fsync**，
/// **那不是本模块引入的性能回退**：改动前那句 `conn.execute`
/// 本身就是一次隐式事务 = 一次 fsync，前后 fsync 次数完全一样——
/// 那次改动只是把「写 + 回读」变成了原子的。
/// 要一次导入几十条评论时，**省 fsync 的办法是让本函数整批写**
/// （一批一个事务），而不是在调用方外面再套一把事务。
pub fn apply_tags(conn: &DbConn, assignments: &[TagAssignment]) -> Result<usize, String> {
    // **第一趟：只校验，一个字都不写。**
    //
    // **为什么单独一趟**：校验与写入交错的话，第 5 条标签非法时
    // 前 4 条**已经入库**了——调用方收到「打标失败」，
    // 却分不清「完全没写」与「写了一半」。
    for a in assignments {
        if let Some(v) = &a.sentiment
            && !is_valid_sentiment(v)
        {
            return Err(format!("情感倾向的取值不对: {v}"));
        }
        if let Some(v) = &a.intent
            && !is_valid_intent(v)
        {
            return Err(format!("用户意图的取值不对: {v}"));
        }
        if let Some(v) = &a.topic
            && !is_valid_topic(v)
        {
            return Err(format!("话题类型的取值不对: {v}"));
        }
    }
    if assignments.is_empty() {
        return Ok(0);
    }

    // **第二趟：整批写在一个事务里**——要么全写要么全不写，
    // 而且只 fsync 一次（几十条评论一次落盘，而不是每条一次）。
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("开启写入事务失败: {}", brief_db_error(&e)))?;
    let mut written = 0usize;
    for a in assignments {
        // **三组标签都没定 = 没什么可写的**：跳过，
        // 别让「命中条数」把没写任何东西的评论也算进去。
        if a.sentiment.is_none() && a.intent.is_none() && a.topic.is_none() {
            continue;
        }
        let changed = tx
            .execute(
                "UPDATE comment SET
                   sentiment = CASE WHEN ?2 IS NULL THEN sentiment ELSE ?2 END,
                   intent    = CASE WHEN ?3 IS NULL THEN intent    ELSE ?3 END,
                   topic     = CASE WHEN ?4 IS NULL THEN topic     ELSE ?4 END
                 WHERE id = ?1",
                params![a.comment_id, a.sentiment, a.intent, a.topic],
            )
            .map_err(|e| format!("写入评论标签失败: {}", brief_db_error(&e)))?;
        written += changed;
    }
    tx.commit()
        .map_err(|e| format!("提交写入事务失败: {}", brief_db_error(&e)))?;
    Ok(written)
}

/// 情感倾向的值合法吗。
pub fn is_valid_sentiment(value: &str) -> bool {
    SENTIMENTS.contains(&value)
}

/// 用户意图的值合法吗。
pub fn is_valid_intent(value: &str) -> bool {
    INTENTS.contains(&value)
}

/// 话题类型的值合法吗。
pub fn is_valid_topic(value: &str) -> bool {
    TOPICS.contains(&value)
}

/// 一行 → 一条评论。
fn row_to_comment(row: &rusqlite::Row<'_>) -> rusqlite::Result<Comment> {
    Ok(Comment {
        id: row.get("id")?,
        record_id: row.get("record_id")?,
        external_id: row.get("external_id")?,
        content: row.get("content")?,
        sentiment: row.get("sentiment")?,
        intent: row.get("intent")?,
        topic: row.get("topic")?,
        created_at: row.get("created_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::domain::test_support;
    use crate::infra::db::{conn, DbPool};

    /// 建一个临时库。
    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造一条发布记录，返回它的 id。
    fn record(conn: &rusqlite::Connection) -> i64 {
        let ip_id = test_support::insert_ip_profile(conn).expect("插人设");
        let article_id = test_support::insert_article(conn, ip_id, "标题", "正文").expect("插文章");
        test_support::insert_publish_record(conn, article_id, "wechat").expect("插发布记录")
    }

    /// **同一条手动评论只留一条**。
    ///
    /// **为什么这条重要**：用户把同一段评论粘贴两遍，不该在库里看到两条。
    /// 而「查重后插入」是**两趟**（先 SELECT 再 INSERT），
    /// 并发导入时两趟之间会插进来一条一样的——
    /// 所以实现必须靠 `ON CONFLICT` 让数据库原子仲裁。
    #[test]
    fn the_same_manual_comment_is_stored_once() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        let first = insert_manual(&c, record_id, "写得好").expect("第一次写入");
        let second = insert_manual(&c, record_id, "写得好").expect("第二次写入");

        assert_eq!(first, second, "同一条评论应是同一个 id");
        let rows = list(&c, record_id, None).expect("列评论");
        assert_eq!(rows.len(), 1, "同内容只留一条，实际: {rows:?}");
    }

    /// **重新导入不许抹掉已经打好的标签**。
    ///
    /// **为什么这条重要**：打标是**贵的**（要调模型）。
    /// 用户重新导入一次评论就丢掉标签，等于让用户再付一次钱。
    #[test]
    fn re_importing_does_not_wipe_the_tags() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        let id = insert_manual(&c, record_id, "写得好").expect("写入");
        apply_tags(
            &c,
            &[TagAssignment {
                comment_id: id,
                sentiment: Some("positive".to_string()),
                intent: Some("无".to_string()),
                topic: Some("干货".to_string()),
            }],
        )
        .expect("打标");

        insert_manual(&c, record_id, "写得好").expect("再导入一次");

        let rows = list(&c, record_id, None).expect("列评论");
        assert_eq!(
            rows[0].sentiment.as_deref(),
            Some("positive"),
            "重新导入不许抹掉已打好的标签"
        );
        assert_eq!(
            rows[0].topic.as_deref(),
            Some("干货"),
            "重新导入不许抹掉已打好的标签"
        );
    }

    /// **同文案不同用户是两条**——平台来源按平台侧 id 去重。
    ///
    /// **为什么这条重要**：两个人说同一句话是两条评论。
    /// 按内容去重会把其中一条吞掉，用户看到「只有一个用户赞我」。
    #[test]
    fn the_same_content_with_different_platform_ids_stays_separate() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        insert_external(&c, record_id, "c-1", "同一条话").expect("第一个用户");
        insert_external(&c, record_id, "c-2", "同一条话").expect("第二个用户");

        let rows = list(&c, record_id, None).expect("列评论");
        assert_eq!(rows.len(), 2, "同文案不同用户应是两条，实际: {rows:?}");
    }

    /// **同一个平台侧 id 重复抓只留一条**。
    #[test]
    fn the_same_platform_id_is_stored_once() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        let first = insert_external(&c, record_id, "c-1", "第一次抓到的").expect("写入");
        let second = insert_external(&c, record_id, "c-1", "第二次抓到的").expect("再写");

        assert_eq!(first, second, "同一平台侧 id 应是同一条");
        let rows = list(&c, record_id, None).expect("列评论");
        assert_eq!(rows.len(), 1, "同平台侧 id 只留一条，实际: {rows:?}");
        assert_eq!(rows[0].content, "第二次抓到的", "内容要更新成最新的");
    }

    /// **评论是按发布记录分的**——A 记录的评论不许出现在 B 记录下。
    #[test]
    fn the_comments_of_one_record_are_not_visible_from_another() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let first = record(&c);
        let second = record(&c);

        insert_manual(&c, first, "第一条的评论").expect("写入");

        let rows = list(&c, second, None).expect("列评论");
        assert!(rows.is_empty(), "别的记录的评论不该出现在这儿，实际: {rows:?}");
    }

    /// **发布记录不存在时要给一句能照着改的话**。
    #[test]
    fn a_missing_publish_record_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");

        let err = ensure_record(&c, 999).expect_err("不存在的记录要被拒");
        assert!(
            err.contains("发布记录不存在"),
            "错误文案要说清是发布记录没了，实际: {err}"
        );
    }

    /// **三组标签要一起写进去**。
    #[test]
    fn the_tags_are_written_into_the_library() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);
        let id = insert_manual(&c, record_id, "写得好").expect("写入评论");

        let written = apply_tags(
            &c,
            &[TagAssignment {
                comment_id: id,
                sentiment: Some("positive".to_string()),
                intent: Some("求更新".to_string()),
                topic: Some("干货".to_string()),
            }],
        )
        .expect("写标签");
        assert_eq!(written, 1, "一条评论应算一条");

        let rows = list(&c, record_id, None).expect("列评论");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].sentiment.as_deref(), Some("positive"));
        assert_eq!(rows[0].intent.as_deref(), Some("求更新"));
        assert_eq!(rows[0].topic.as_deref(), Some("干货"));
    }

    /// **没给的标签列保持原样**。
    ///
    /// **为什么这条重要**：模型只给了情感倾向时，
    /// 那一列必须保持**空**（还没定），
    /// 而不是被写成 `NULL` 之外的东西、
    /// 更不能把先前打好的意图**抹掉**。
    #[test]
    fn a_missing_tag_keeps_the_old_value() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);
        let id = insert_manual(&c, record_id, "写得好").expect("写入评论");

        apply_tags(
            &c,
            &[TagAssignment {
                comment_id: id,
                sentiment: Some("positive".to_string()),
                intent: None,
                topic: None,
            }],
        )
        .expect("第一次打标");
        apply_tags(
            &c,
            &[TagAssignment {
                comment_id: id,
                sentiment: None,
                intent: Some("催更".to_string()),
                topic: None,
            }],
        )
        .expect("第二次打标");

        let rows = list(&c, record_id, None).expect("列评论");
        assert_eq!(
            rows[0].sentiment.as_deref(),
            Some("positive"),
            "后一次没给情感倾向，不许把已有的抹掉"
        );
        assert_eq!(rows[0].intent.as_deref(), Some("催更"));
    }

    /// **非法标签值要拒**——那三列有 CHECK 约束，
    /// 写坏了数据库会拒掉整条写入，但那句报错说清不了「能填哪几个」。
    #[test]
    fn an_illegal_tag_value_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);
        let id = insert_manual(&c, record_id, "写得好").expect("写入评论");

        let err = apply_tags(
            &c,
            &[TagAssignment {
                comment_id: id,
                sentiment: Some("很好".to_string()),
                intent: None,
                topic: None,
            }],
        )
        .expect_err("非法标签值要被拒");
        assert!(
            err.contains("情感倾向的取值不对"),
            "错误文案要说清是哪个标签坏了，实际: {err}"
        );
    }

    /// **没打标的评论要能被单独列出来**（打标时喂给模型的那一批）。
    #[test]
    fn the_comments_without_tags_are_listed_separately() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        let tagged = insert_manual(&c, record_id, "已打标").expect("写入");
        apply_tags(
            &c,
            &[TagAssignment {
                comment_id: tagged,
                sentiment: Some("positive".to_string()),
                intent: Some("无".to_string()),
                topic: Some("干货".to_string()),
            }],
        )
        .expect("打标");
        insert_manual(&c, record_id, "没打标").expect("写入");

        let untagged = list_untagged(&c, record_id, 10).expect("列待打标");
        assert_eq!(untagged.len(), 1, "只有没打标的那条该在里面");
        assert_eq!(untagged[0].content, "没打标");
    }

    /// **条数要数得准**——「新增几条」是导入后减导入前。
    ///
    /// **为什么要它**：把「早就有的」也算成「新增的」，
    /// 用户粘一遍同样的评论，就会看到「又导入了 20 条」——
    /// 而实际上库里一条也没多。
    #[test]
    fn the_number_of_comments_is_counted() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        insert_manual(&c, record_id, "第一条").expect("写入");
        insert_manual(&c, record_id, "第二条").expect("写入");

        assert_eq!(count(&c, record_id).expect("计数"), 2, "应有两条评论");
    }

    /// **还没打标的条数要数得准**。
    #[test]
    fn the_number_of_untagged_comments_is_counted() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        let tagged = insert_manual(&c, record_id, "已打标").expect("写入");
        apply_tags(
            &c,
            &[TagAssignment {
                comment_id: tagged,
                sentiment: Some("positive".to_string()),
                intent: Some("无".to_string()),
                topic: Some("干货".to_string()),
            }],
        )
        .expect("打标");
        insert_manual(&c, record_id, "没打标").expect("写入");

        assert_eq!(
            count_untagged(&c, record_id).expect("计数"),
            1,
            "只有没打标的那条该算进去"
        );
    }

    /// **平台侧评论 id 为空要拒**。
    ///
    /// **为什么这条重要**：平台来源的评论**靠平台侧 id 去重**——
    /// 没有它就只能退回「同内容只留一条」，
    /// 等于把「同文案不同用户是两条」的老问题又请回来。
    #[test]
    fn a_comment_without_a_platform_id_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);
        insert_manual(&c, record_id, "先有一条").expect("写入");

        for bad in ["", "   "] {
            let err = insert_external(&c, record_id, bad, "内容")
                .expect_err("平台侧 id 为空的评论要被拒");
            assert!(
                err.contains("平台侧评论 id 不能为空"),
                "错误文案要说清是平台侧 id 没了，实际: {err}"
            );
        }
        assert_eq!(
            count(&c, record_id).expect("计数"),
            1,
            "被拒的评论不许入库"
        );
    }

    /// **评论内容为空要拒**（空串与全空格都算空）。
    #[test]
    fn an_empty_comment_content_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        for bad in ["", "  "] {
            let err = insert_manual(&c, record_id, bad).expect_err("空内容要被拒");
            assert!(
                err.contains("评论内容不能为空"),
                "错误文案要说清是内容空了，实际: {err}"
            );
            let err = insert_external(&c, record_id, "c-1", bad).expect_err("空内容要被拒");
            assert!(
                err.contains("评论内容不能为空"),
                "错误文案要说清是内容空了，实际: {err}"
            );
        }
        assert_eq!(
            count(&c, record_id).expect("计数"),
            0,
            "空内容的评论不许入库"
        );
    }

    /// **发布记录 id 不对要拒**（0 与负数都不行）。
    #[test]
    fn a_non_positive_record_id_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");

        for bad in [0, -1] {
            let err = ensure_record(&c, bad).expect_err("不对的 id 要被拒");
            assert!(
                err.contains("发布记录 id 不对"),
                "错误文案要说清是 id 不对，实际: {err}"
            );
        }
    }

    /// **发布记录在时要放行**。
    #[test]
    fn an_existing_publish_record_passes_the_check() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        ensure_record(&c, record_id).expect("存在的发布记录该放行");
    }

    /// **平台来源重新抓一次，也不许抹掉已经打好的标签**。
    ///
    /// **为什么这条重要**：打标是**贵的**（要调模型）。
    /// 平台每隔一段时间就要重抓一遍，抓到的新内容覆盖旧的没问题，
    /// 但标签不该跟着没。
    #[test]
    fn re_importing_from_the_platform_does_not_wipe_the_tags() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        let id = insert_external(&c, record_id, "c-1", "写得好").expect("写入");
        apply_tags(
            &c,
            &[TagAssignment {
                comment_id: id,
                sentiment: Some("positive".to_string()),
                intent: Some("求更新".to_string()),
                topic: Some("干货".to_string()),
            }],
        )
        .expect("打标");

        insert_external(&c, record_id, "c-1", "写得好（改过了）").expect("再抓一次");

        let rows = list(&c, record_id, None).expect("列评论");
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].sentiment.as_deref(),
            Some("positive"),
            "重新抓不许抹掉已打好的标签"
        );
        assert_eq!(rows[0].intent.as_deref(), Some("求更新"));
        assert_eq!(rows[0].topic.as_deref(), Some("干货"));
    }

    /// **首尾的空格不该造出第二条评论**。
    ///
    /// **为什么要钉住**：去重是按**内容**做的，
    /// 而写入前会 trim——不 trim 的话，
    /// 「写得好」与「写得好 」会被当成两条。
    #[test]
    fn the_surrounding_spaces_do_not_create_a_second_comment() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        let first = insert_manual(&c, record_id, "  写得好  ").expect("写入");
        let second = insert_manual(&c, record_id, "写得好").expect("再写一次");

        assert_eq!(first, second, "trim 之后是同一条");
        let rows = list(&c, record_id, None).expect("列评论");
        assert_eq!(rows.len(), 1, "只该有一条，实际: {rows:?}");
        assert_eq!(rows[0].content, "写得好", "存的是 trim 过的内容");
    }

    /// **三组标签都没定的评论要跳过**——不算进条数。
    #[test]
    fn a_comment_with_no_tags_at_all_is_skipped() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);
        let id = insert_manual(&c, record_id, "写得好").expect("写入");

        let written = apply_tags(
            &c,
            &[TagAssignment {
                comment_id: id,
                sentiment: None,
                intent: None,
                topic: None,
            }],
        )
        .expect("打标");
        assert_eq!(written, 0, "三组都没定的评论不该算进条数");

        let rows = list(&c, record_id, None).expect("列评论");
        assert_eq!(rows[0].sentiment, None);
        assert_eq!(rows[0].intent, None);
        assert_eq!(rows[0].topic, None);
    }

    /// **只缺一组标签也算「没打标」**（三组里有一组空的就是没打标）。
    ///
    /// **为什么要钉住**：这是「没打标」口径的**中间档**——
    /// 全齐的算打标过、全空的算没打标，**只差一组的呢**？
    /// 口径含糊的话，列表与条数会对不上。
    #[test]
    fn a_comment_with_only_one_tag_is_still_untagged() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);
        let id = insert_manual(&c, record_id, "写得好").expect("写入");

        apply_tags(
            &c,
            &[TagAssignment {
                comment_id: id,
                sentiment: Some("positive".to_string()),
                intent: None,
                topic: None,
            }],
        )
        .expect("打标");

        let untagged = list_untagged(&c, record_id, 10).expect("列待打标");
        assert_eq!(untagged.len(), 1, "只打了一组也算没打标");
        assert_eq!(untagged[0].id, id);
        assert_eq!(
            count_untagged(&c, record_id).expect("计数"),
            1,
            "只打了一组的也算没打标"
        );
    }

    /// **列表与条数必须用同一个口径**。
    ///
    /// **为什么要钉住**：「全齐 / 缺一组 / 全空」三档各来一条，
    /// 列表与计数必须一一对应——两处各写一份谓词，抄错一处就对不上了。
    #[test]
    fn the_count_and_the_list_use_the_same_definition() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        let full = insert_manual(&c, record_id, "全齐").expect("写入");
        apply_tags(
            &c,
            &[TagAssignment {
                comment_id: full,
                sentiment: Some("positive".to_string()),
                intent: Some("无".to_string()),
                topic: Some("干货".to_string()),
            }],
        )
        .expect("打标");

        let partial = insert_manual(&c, record_id, "缺一组").expect("写入");
        apply_tags(
            &c,
            &[TagAssignment {
                comment_id: partial,
                sentiment: Some("positive".to_string()),
                intent: None,
                topic: None,
            }],
        )
        .expect("打标");

        insert_manual(&c, record_id, "全空").expect("写入");

        let listed = list_untagged(&c, record_id, 100).expect("列待打标");
        assert_eq!(listed.len(), 2, "缺一组与全空的那两条该在里面");
        assert_eq!(
            count_untagged(&c, record_id).expect("计数"),
            listed.len() as i64,
            "条数与列表必须一致"
        );
        let ids: Vec<i64> = listed.iter().map(|row| row.id).collect();
        assert!(ids.contains(&partial), "缺一组的该在里面");
        assert!(!ids.contains(&full), "全齐的不该在里面");
    }

    /// **非法的用户意图要拒**。
    #[test]
    fn an_illegal_intent_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);
        let id = insert_manual(&c, record_id, "写得好").expect("写入评论");

        let err = apply_tags(
            &c,
            &[TagAssignment {
                comment_id: id,
                sentiment: None,
                intent: Some("很好".to_string()),
                topic: None,
            }],
        )
        .expect_err("非法的意图要被拒");
        assert!(
            err.contains("用户意图的取值不对"),
            "错误文案要说清是哪个标签坏了，实际: {err}"
        );
        assert!(
            !is_valid_intent("positive"),
            "情感倾向的取值不算合法的用户意图"
        );
    }

    /// **非法的话题类型要拒**。
    #[test]
    fn an_illegal_topic_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);
        let id = insert_manual(&c, record_id, "写得好").expect("写入评论");

        let err = apply_tags(
            &c,
            &[TagAssignment {
                comment_id: id,
                sentiment: None,
                intent: None,
                topic: Some("很好".to_string()),
            }],
        )
        .expect_err("非法的话题类型要被拒");
        assert!(
            err.contains("话题类型的取值不对"),
            "错误文案要说清是哪个标签坏了，实际: {err}"
        );
        assert!(
            !is_valid_topic("positive"),
            "情感倾向的取值不算合法的话题类型"
        );
    }

    /// **常量里的取值要与数据库的 CHECK 约束对得上**。
    ///
    /// **为什么要钉住**：那三列有 CHECK 约束，
    /// 常量数组与约束**各写一份**的话，改了一边另一边就漂了——
    /// 症状是「模型给的标签值入库时被拒」，而报错只有一句「不符合约束要求」。
    #[test]
    fn the_tag_values_match_the_database_constraints() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        for (i, v) in SENTIMENTS.iter().enumerate() {
            test_support::insert_comment(&c, record_id, &format!("情感{i}"), Some(v), None, None)
                .expect("常量里的情感取值该被数据库接受");
        }
        for (i, v) in INTENTS.iter().enumerate() {
            test_support::insert_comment(&c, record_id, &format!("意图{i}"), None, Some(v), None)
                .expect("常量里的意图取值该被数据库接受");
        }
        for (i, v) in TOPICS.iter().enumerate() {
            test_support::insert_comment(&c, record_id, &format!("话题{i}"), None, None, Some(v))
                .expect("常量里的话题取值该被数据库接受");
        }

        // **不在常量里的值，数据库要拒**——这正是上面那些常量必须全对的理由。
        let err = test_support::insert_comment(&c, record_id, "非法情感", Some("很好"), None, None)
            .expect_err("不在常量里的情感取值要被数据库拒");
        assert!(
            err.contains("数据不符合约束要求"),
            "错误文案要说清是约束不满足，实际: {err}"
        );
    }

    /// **条数要夹进一个说得过去的范围**。
    ///
    /// **为什么要钉住**：0 会变成 SQLite 的「不限」，
    /// 超大的数会把整张表拉出来。
    #[test]
    fn the_limit_is_clamped_into_a_sane_range() {
        assert_eq!(effective_limit(None), DEFAULT_LIMIT, "不填就用默认条数");
        assert_eq!(effective_limit(Some(30)), 30, "正常的条数原样用");
        assert_eq!(effective_limit(Some(0)), 1, "0 不是合法条数，夹到 1");
        assert_eq!(effective_limit(Some(-1)), 1, "负数会变成 SQLite 的「不限」，必须夹住");
        assert_eq!(effective_limit(Some(9999)), MAX_LIMIT, "超上限要夹住");
    }

    /// **LIMIT 真的要生效**。
    #[test]
    fn the_list_respects_the_limit() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        for i in 0..5 {
            insert_manual(&c, record_id, &format!("第{i}条")).expect("写入");
        }

        assert_eq!(
            list(&c, record_id, Some(2)).expect("列评论").len(),
            2,
            "list 要照 LIMIT 截断"
        );
        assert_eq!(
            list_untagged(&c, record_id, 3).expect("列待打标").len(),
            3,
            "list_untagged 要照 LIMIT 截断"
        );
    }

    /// **多条评论的条数要累加**。
    #[test]
    fn the_number_of_written_comments_accumulates() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        let first = insert_manual(&c, record_id, "第一条").expect("写入");
        let second = insert_manual(&c, record_id, "第二条").expect("写入");
        let third = insert_manual(&c, record_id, "第三条").expect("写入");

        let written = apply_tags(
            &c,
            &[
                TagAssignment {
                    comment_id: first,
                    sentiment: Some("positive".to_string()),
                    intent: None,
                    topic: None,
                },
                TagAssignment {
                    comment_id: second,
                    sentiment: Some("neutral".to_string()),
                    intent: None,
                    topic: None,
                },
                TagAssignment {
                    comment_id: third,
                    sentiment: Some("negative".to_string()),
                    intent: None,
                    topic: None,
                },
            ],
        )
        .expect("打标");
        assert_eq!(written, 3, "三条评论应算三条");
    }

    /// **评论不存在时静默跳过**（不报错，也不计入条数）。
    ///
    /// **为什么要钉住当前行为**：模型回传的 id 可能是库里已经没有的评论，
    /// 那时**不该把整批判失败**——但也不能算进「打标了几条」里。
    #[test]
    fn a_missing_comment_id_is_not_counted_as_written() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);
        insert_manual(&c, record_id, "写得好").expect("写入");

        let written = apply_tags(
            &c,
            &[TagAssignment {
                comment_id: 999_999,
                sentiment: Some("positive".to_string()),
                intent: None,
                topic: None,
            }],
        )
        .expect("评论不存在不算错");
        assert_eq!(written, 0, "评论不存在时不计入条数");
    }

    /// **手动与平台的同文案评论会并存**——跨来源不去重是**有意为之**。
    ///
    /// **为什么要钉住**：两个唯一索引的口径本来就不同
    /// （手动按内容、平台按平台侧 id），
    /// 规格没有定义跨来源去重。真要合并，得先想清楚「谁是谁」。
    #[test]
    fn a_manual_and_a_platform_comment_with_the_same_text_coexist() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let record_id = record(&c);

        insert_manual(&c, record_id, "同一条话").expect("手动写入");
        insert_external(&c, record_id, "c-1", "同一条话").expect("平台写入");

        let rows = list(&c, record_id, None).expect("列评论");
        assert_eq!(rows.len(), 2, "跨来源不去重是有意为之，实际: {rows:?}");
        assert_eq!(rows[0].external_id, None, "手动那条没有平台侧 id");
        assert_eq!(rows[1].external_id.as_deref(), Some("c-1"));
    }
}
