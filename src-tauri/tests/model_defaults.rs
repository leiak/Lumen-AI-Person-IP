//! 实测证明「实体的 Default 值」与「数据库的 CHECK 约束」一致。
//!
//! 这条护栏在两个模块里各写一半：models.rs 的单元测试断言默认值字符串，
//! 这里断言这些默认值真的能被数据库接受。任一侧漂移都会红。

use ip_desk_lib::infra::db;
use ip_desk_lib::models::{Article, Comment, Material, PublishRecord, SourceConfig, TaskRun};

#[test]
fn default_entities_pass_database_check_constraints() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let pool = db::open(&dir.path().join("defaults.db")).expect("打开数据库");
    let conn = db::conn(&pool).expect("取连接");

    // ip_profile 是 article 的外键父表，先插一条。
    conn.execute_batch(
        "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设');",
    )
    .expect("插入 ip_profile");

    // Article::default() 的 status = 'draft'，必须能通过 CHECK。
    let article = Article {
        id: 0,
        ip_id: 1,
        title: "标题".into(),
        content_md: "正文".into(),
        ..Default::default()
    };
    conn.execute(
        "INSERT INTO article (ip_id, title, content_md, status) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![article.ip_id, article.title, article.content_md, article.status],
    )
    .expect("Article 默认值应能入库");

    // PublishRecord::default() 的 platform = 'wechat'。
    let record = PublishRecord { article_id: 1, ..Default::default() };
    conn.execute(
        "INSERT INTO publish_record (article_id, platform) VALUES (?1, ?2)",
        rusqlite::params![record.article_id, record.platform],
    )
    .expect("PublishRecord 默认值应能入库");

    // TaskRun::default() 的 status = 'queued'。
    let task = TaskRun { job: "collect".into(), ..Default::default() };
    conn.execute(
        "INSERT INTO task_run (job, status) VALUES (?1, ?2)",
        rusqlite::params![task.job, task.status],
    )
    .expect("TaskRun 默认值应能入库");

    // SourceConfig::default() 的 kind = 'rss'、enabled = true。
    let source = SourceConfig { name: "源".into(), url: "http://example.com/rss".into(), ..Default::default() };
    conn.execute(
        "INSERT INTO source_config (kind, name, url, enabled) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![source.kind, source.name, source.url, source.enabled as i64],
    )
    .expect("SourceConfig 默认值应能入库");
}

/// `Material::default()` 的 source = 'rss'，必须能通过 `material.source` 的 CHECK 约束。
///
/// 这条护栏补的是「默认值护栏漏掉了 Material」这个洞：
/// `Material` 曾用 derive(Default)，source 落成空串 `""`，入库直接撞约束，
/// 而错误信息里不出现 "Material" 字样。
#[test]
fn material_default_passes_database_check_constraint() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let pool = db::open(&dir.path().join("material.db")).expect("打开数据库");
    let conn = db::conn(&pool).expect("取连接");
    conn.execute_batch("INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设');")
        .expect("插入 ip_profile");

    // Material::default() 的 source = 'rss'。
    let material = Material { ip_id: 1, title: "素材".into(), ..Default::default() };
    conn.execute(
        "INSERT INTO material (ip_id, source, title) VALUES (?1, ?2, ?3)",
        rusqlite::params![material.ip_id, material.source, material.title],
    )
    .expect("Material 默认值应能入库");
}

/// comment 的 sentiment / intent / topic 三列都有 CHECK 约束。
/// 默认值是 None（走 SQL NULL），必须真跑一遍确认能入库——
/// 将来若有人把 Option<String> 改成 String（derive 默认空串），这里会红。
#[test]
fn comment_defaults_pass_database_check_constraints() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let pool = db::open(&dir.path().join("comment_defaults.db")).expect("打开数据库");
    let conn = db::conn(&pool).expect("取连接");

    conn.execute_batch("INSERT INTO ip_profile (name, domain, persona) VALUES ('t','d','p');")
        .expect("插入 ip_profile");
    conn.execute(
        "INSERT INTO article (ip_id, title, content_md) VALUES (1, 't', 'c')",
        [],
    )
    .expect("插入 article");
    conn.execute(
        "INSERT INTO publish_record (article_id, platform) VALUES (1, 'wechat')",
        [],
    )
    .expect("插入 publish_record");

    let comment = Comment {
        record_id: 1,
        content: "评论".into(),
        ..Default::default()
    };
    conn.execute(
        "INSERT INTO comment (record_id, content, sentiment, intent, topic) VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![
            comment.record_id,
            comment.content,
            comment.sentiment,
            comment.intent,
            comment.topic
        ],
    )
    .expect("Comment 默认值应能入库");
}

/// 时间戳由数据库默认值填充：插入时**不列** created_at/updated_at 两列。
///
/// 反例：显式写空串会覆盖 DB 的默认值，落盘就是空字符串。
#[test]
fn timestamps_are_filled_by_database_default() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let pool = db::open(&dir.path().join("ts.db")).expect("打开数据库");
    let conn = db::conn(&pool).expect("取连接");
    conn.execute_batch("INSERT INTO ip_profile (name, domain, persona) VALUES ('t','d','p');")
        .expect("插入 ip_profile");
    conn.execute(
        "INSERT INTO article (ip_id, title, content_md) VALUES (1, 't', 'c')",
        [],
    )
    .expect("不列时间列插入");
    let created: String = conn
        .query_row("SELECT created_at FROM article WHERE id = 1", [], |r| r.get(0))
        .expect("读回 created_at");
    assert!(!created.is_empty(), "created_at 应由数据库默认值填充，实际: {created:?}");
    assert_eq!(created.len(), 19, "应为 'YYYY-MM-DD HH:MM:SS' 格式，实际: {created:?}");
}

/// `article.sim_score` 的列默认值是 `0`——省略该列的 INSERT 会存成 `0.0`。
///
/// 「没比过」与「比过且相似度为 0」在业务上完全不同，
/// 所以 `domain::article::insert` 必须**显式列出**该列。
/// 这条护栏钉的是**列的默认值**：将来有人给 `001_init.sql` 加迁移改了默认值，
/// 这里会红。
#[test]
fn article_sim_score_column_defaults_to_zero() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let pool = db::open(&dir.path().join("sim_score.db")).expect("打开数据库");
    let conn = db::conn(&pool).expect("取连接");
    conn.execute_batch("INSERT INTO ip_profile (name, domain, persona) VALUES ('t','d','p');")
        .expect("插入 ip_profile");
    conn.execute(
        "INSERT INTO article (ip_id, title, content_md) VALUES (1, 't', 'c')",
        [],
    )
    .expect("省略 sim_score 插入");
    let raw: Option<f64> = conn
        .query_row("SELECT sim_score FROM article WHERE id = 1", [], |r| r.get(0))
        .expect("读回 sim_score");
    assert_eq!(
        raw,
        Some(0.0),
        "sim_score 的列默认值是 0——这正是「省略该列会静默变成 0 分」的陷阱来源"
    );
}
