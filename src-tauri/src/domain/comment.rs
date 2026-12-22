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
pub fn insert_manual(conn: &DbConn, record_id: i64, content: &str) -> Result<i64, String> {
    let text = content.trim();
    if text.is_empty() {
        return Err("评论内容不能为空".to_string());
    }
    conn.execute(
        "INSERT INTO comment (record_id, external_id, content)
         VALUES (?1, NULL, ?2)
         ON CONFLICT(record_id, content) WHERE external_id IS NULL
         DO UPDATE SET content = excluded.content",
        params![record_id, text],
    )
    .map_err(|e| format!("写入评论失败: {}", brief_db_error(&e)))?;
    conn.query_row(
        "SELECT id FROM comment WHERE record_id = ?1 AND content = ?2 AND external_id IS NULL",
        params![record_id, text],
        |r| r.get(0),
    )
    .map_err(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => "评论写入后读不回来".to_string(),
        other => format!("读取评论失败: {}", brief_db_error(&other)),
    })
}

/// 写入一条**平台来源**的评论（`external_id` 非空）。
///
/// **去重靠平台侧 id**：`ON CONFLICT(record_id, external_id)`。
///
/// **平台侧 id 为空的评论不入库**——设计文档的实现约束写明
/// 「平台来源的评论若取不到 external_id，不应按平台来源入库」。
/// 它会落进「同内容只留一条」的手动分支，
/// 等于退回「同文案不同用户互相覆盖」的老问题。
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
    conn.execute(
        "INSERT INTO comment (record_id, external_id, content)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(record_id, external_id) DO UPDATE SET content = excluded.content",
        params![record_id, ext, text],
    )
    .map_err(|e| format!("写入评论失败: {}", brief_db_error(&e)))?;
    conn.query_row(
        "SELECT id FROM comment WHERE record_id = ?1 AND external_id = ?2",
        params![record_id, ext],
        |r| r.get(0),
    )
    .map_err(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => "评论写入后读不回来".to_string(),
        other => format!("读取评论失败: {}", brief_db_error(&other)),
    })
}

/// 列出某条发布记录下的评论。
pub fn list(conn: &DbConn, record_id: i64, limit: Option<i64>) -> Result<Vec<Comment>, String> {
    let limit = effective_limit(limit);
    let mut stmt = conn
        .prepare(
            "SELECT id, record_id, external_id, content, sentiment, intent, topic, created_at
             FROM comment WHERE record_id = ?1 ORDER BY id LIMIT ?2",
        )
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
pub fn list_untagged(conn: &DbConn, record_id: i64, limit: i64) -> Result<Vec<Comment>, String> {
    let limit = limit.clamp(1, MAX_LIMIT);
    let mut stmt = conn
        .prepare(
            "SELECT id, record_id, external_id, content, sentiment, intent, topic, created_at
             FROM comment
             WHERE record_id = ?1
               AND (sentiment IS NULL OR intent IS NULL OR topic IS NULL)
             ORDER BY id LIMIT ?2",
        )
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
/// **「没打标」= 三个标签里有一个是空的**（与 `list_untagged` 同一个口径）。
pub fn count_untagged(conn: &DbConn, record_id: i64) -> Result<i64, String> {
    conn.query_row(
        "SELECT COUNT(*) FROM comment
         WHERE record_id = ?1
           AND (sentiment IS NULL OR intent IS NULL OR topic IS NULL)",
        params![record_id],
        |r| r.get(0),
    )
    .map_err(|e| format!("统计待打标评论条数失败: {}", brief_db_error(&e)))
}

/// 把打标结果写回库里。返回**真正写进去的评论条数**。
///
/// **只写 `Some` 的那几列**：
/// 模型给不出合法值的那一列**保持原样**（多半是空），
/// 而不是被写成 `NULL`——把已经打好的标签抹掉是数据损坏。
///
/// **标签值在写之前先校验**：那三列有 CHECK 约束，
/// 写坏了数据库会拒掉，但那句报错说清不了「能填哪几个」。
///
/// **一条评论一次 UPDATE**：三个标签用
/// `CASE WHEN ?n IS NULL THEN 列 ELSE ?n END` 合成一句——
/// 分成三句 UPDATE 的话，「写进去的条数」就没法算了
/// （三句 UPDATE 的影响行数是标签数，不是评论数）。
pub fn apply_tags(conn: &DbConn, assignments: &[TagAssignment]) -> Result<usize, String> {
    let mut written = 0usize;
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
        // **三组标签都没定 = 没什么可写的**：跳过，
        // 别让「写进去的条数」把没写任何东西的评论也算进去。
        if a.sentiment.is_none() && a.intent.is_none() && a.topic.is_none() {
            continue;
        }
        let changed = conn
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
}
