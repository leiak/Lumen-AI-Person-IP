//! 实测证明「实体的 Default 值」与「数据库的 CHECK 约束」一致。
//!
//! 这条护栏在两个模块里各写一半：models.rs 的单元测试断言默认值字符串，
//! 这里断言这些默认值真的能被数据库接受。任一侧漂移都会红。

use ip_desk_lib::infra::db;
use ip_desk_lib::models::{Article, PublishRecord, SourceConfig, TaskRun};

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
