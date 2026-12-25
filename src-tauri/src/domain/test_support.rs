//! 测试造数的统一入口。
//!
//! **为什么有这一层**：硬约束是「SQL 只出现在 `domain/**`」，
//! 而测试要造数据（插一行人设、插一篇文章、写一列坏 JSON……）——
//! 这些 SQL 原本散在 `domain/<实体>.rs` 的 `mod tests` 与 `src-tauri/tests/**` 里，
//! 等于把「业务 SQL 归 domain」这条约定漏了个窟窿。
//!
//! **它住在 domain 层**：`domain/**` 不许 `use tauri::`，这一层也不引入任何 Tauri 依赖。
//!
//! **为什么进公开 API**：集成测试（`src-tauri/tests/**`）是**外部 crate**，
//! 只能用公开 API 造数据。藏进 `#[cfg(test)]` 的话，集成测试一条都用不上。
//!
//! **它是后门，不是生产路径**：这里的函数**直接写库、不走业务规则**——
//! 不校验、不 upsert、不管时间戳。生产路径一律走各实体模块自己的写入函数。
//! 用它们的只有测试。
//!
//! **插 SQL 不写 `created_at` / `updated_at`**：那两列有 DEFAULT，
//! 显式写空串会覆盖掉 DB 的默认值（见总览计划书 §时间戳插入约定）。

use crate::infra::db::brief_db_error;
use rusqlite::params;

/// **把一条 SQLite 错误翻成中文**，前面拼上「哪一步」。
fn fail(e: &rusqlite::Error, what: &str) -> String {
    format!("{what}: {}", brief_db_error(e))
}

// ---------- 人设 ----------

/// 建一个测试人设，返回它的 id。
///
/// **为什么值是固定的**（'测试' / '技术' / '人设'）：测试断言的是
/// 「有没有这一行」，不是「这一行长什么样」——固定值让失败信息可复现。
pub fn insert_ip_profile(conn: &rusqlite::Connection) -> Result<i64, String> {
    insert_ip_profile_with(conn, "测试", "技术", "人设")
}

/// 建一个**指定名字**的测试人设，返回它的 id。
///
/// **为什么要带参数的那一份**：有些测试要造**两个**人设
/// （「A 人设下有素材、B 人设下没有」），两个都得能区分开。
pub fn insert_ip_profile_with(
    conn: &rusqlite::Connection,
    name: &str,
    domain: &str,
    persona: &str,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO ip_profile (name, domain, persona) VALUES (?1, ?2, ?3)",
        params![name, domain, persona],
    )
    .map_err(|e| fail(&e, "插入测试人设失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 把一个人设的修改时间**钉死**（造「这个人设被改过」的数据）。
pub fn set_ip_updated_at(
    conn: &rusqlite::Connection,
    id: i64,
    updated_at: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE ip_profile SET updated_at = ?1 WHERE id = ?2",
        params![updated_at, id],
    )
    .map_err(|e| fail(&e, "改人设修改时间失败"))?;
    Ok(())
}

// ---------- 采集源 ----------

/// 建一个测试采集源，返回它的 id。
///
/// **`enabled` 要显式传**：有一条测试要验的正是
/// 「实体 `Default` 的 `enabled = true` 能被数据库的 CHECK 接受」——
/// 靠列的默认值蒙混过关就等于没验。
pub fn insert_source_config(
    conn: &rusqlite::Connection,
    kind: &str,
    name: &str,
    url: &str,
    enabled: bool,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO source_config (kind, name, url, enabled) VALUES (?1, ?2, ?3, ?4)",
        params![kind, name, url, enabled],
    )
    .map_err(|e| fail(&e, "插入测试采集源失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 启用 / 停用一个采集源。
pub fn set_source_config_enabled(
    conn: &rusqlite::Connection,
    id: i64,
    enabled: bool,
) -> Result<(), String> {
    conn.execute(
        "UPDATE source_config SET enabled = ?1 WHERE id = ?2",
        params![enabled, id],
    )
    .map_err(|e| fail(&e, "改采集源启用状态失败"))?;
    Ok(())
}

/// 删掉一个采集源（造「用户在采集途中删掉了源」的场景）。
pub fn delete_source_config(conn: &rusqlite::Connection, id: i64) -> Result<(), String> {
    conn.execute(
        "DELETE FROM source_config WHERE id = ?1",
        params![id],
    )
    .map_err(|e| fail(&e, "删除测试采集源失败"))?;
    Ok(())
}

/// 把一个采集源的权重**置空**（造「权重这一列存着 NULL」的数据）。
pub fn set_source_config_weight_null(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE source_config SET weight = NULL WHERE id = ?1",
        params![id],
    )
    .map_err(|e| fail(&e, "把采集源权重置空失败"))?;
    Ok(())
}

// ---------- 素材 ----------

/// 建一条测试素材，返回它的 id。
///
/// **默认**：来源 `rss`、不挂采集源、没有指纹。
pub fn insert_material(
    conn: &rusqlite::Connection,
    ip_id: i64,
    title: &str,
) -> Result<i64, String> {
    insert_material_with(conn, ip_id, "rss", None, title, None)
}

/// 建一条**带来源、采集源与指纹**的测试素材，返回它的 id。
///
/// **为什么单独一个**：有些测试要验「指纹相同的两条素材会被合并」
/// 或「素材挂在某个采集源上」——那两条属性造数时必须能填。
pub fn insert_material_with(
    conn: &rusqlite::Connection,
    ip_id: i64,
    source: &str,
    source_id: Option<i64>,
    title: &str,
    fingerprint: Option<&str>,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO material (ip_id, source, source_id, title, fingerprint)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![ip_id, source, source_id, title, fingerprint],
    )
    .map_err(|e| fail(&e, "插入测试素材失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 改一条素材的使用次数（造「已经用过 N 次」的数据）。
pub fn set_material_used_count(
    conn: &rusqlite::Connection,
    id: i64,
    n: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE material SET used_count = ?1 WHERE id = ?2",
        params![n, id],
    )
    .map_err(|e| fail(&e, "改素材使用次数失败"))?;
    Ok(())
}

/// 改**某个人设下全部素材**的使用次数。
pub fn set_material_used_count_by_ip(
    conn: &rusqlite::Connection,
    ip_id: i64,
    n: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE material SET used_count = ?1 WHERE ip_id = ?2",
        params![n, ip_id],
    )
    .map_err(|e| fail(&e, "改素材使用次数失败"))?;
    Ok(())
}

/// 把一条素材的使用次数**置空**（造「这一列存着 NULL」的数据）。
///
/// **为什么要造这个**：`used_count` 列有 `DEFAULT 0`，
/// 而「列里存着 NULL」与「列里存着 0」读出来**不是一回事**——
/// 领域层必须把 NULL 当成 0。
pub fn set_material_used_count_null(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE material SET used_count = NULL WHERE id = ?1",
        params![id],
    )
    .map_err(|e| fail(&e, "把素材使用次数置空失败"))?;
    Ok(())
}

/// 读回一条素材的使用次数。
///
/// **列里是 NULL 时这次读会失败**（`i64` 装不下 NULL，rusqlite 报
/// `InvalidColumnType`）——这正是「NULL 与 0 不是一回事」的证据：
/// 存着 0 读得出 0，存着 NULL 读不出来。
pub fn material_used_count(conn: &rusqlite::Connection, id: i64) -> Result<i64, String> {
    conn.query_row(
        "SELECT used_count FROM material WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读素材使用次数失败"))
}

/// 读回**某个人设下第一条**素材的使用次数。
///
/// **多行时只返回第一行，不做聚合**：要逐条断言就用按 id 读的
/// [`material_used_count`]。
///
/// **跟 [`set_material_used_count_by_ip`] 是故意配对的**：那条把这个人设下
/// **所有**素材都改成同一个值，所以读第一条就够了。
pub fn material_used_count_by_ip(
    conn: &rusqlite::Connection,
    ip_id: i64,
) -> Result<i64, String> {
    conn.query_row(
        "SELECT used_count FROM material WHERE ip_id = ?1 ORDER BY id LIMIT 1",
        params![ip_id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读素材使用次数失败"))
}

/// 改一条素材的热度（**能造出 NULL，也能造出 0**）。
pub fn set_material_hot_score(
    conn: &rusqlite::Connection,
    id: i64,
    score: Option<f64>,
) -> Result<(), String> {
    conn.execute(
        "UPDATE material SET hot_score = ?1 WHERE id = ?2",
        params![score, id],
    )
    .map_err(|e| fail(&e, "改素材热度失败"))?;
    Ok(())
}

/// 读回一条素材的热度（**分得清 NULL 与 0**）。
pub fn material_hot_score(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<Option<f64>, String> {
    conn.query_row(
        "SELECT hot_score FROM material WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读素材热度失败"))
}

/// 按标题读一条素材的热度。
pub fn material_hot_score_by_title(
    conn: &rusqlite::Connection,
    title: &str,
) -> Result<Option<f64>, String> {
    conn.query_row(
        "SELECT hot_score FROM material WHERE title = ?1",
        params![title],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读素材热度失败"))
}

/// 按指纹读一条素材的热度。
pub fn material_hot_score_by_fingerprint(
    conn: &rusqlite::Connection,
    fingerprint: &str,
) -> Result<Option<f64>, String> {
    conn.query_row(
        "SELECT hot_score FROM material WHERE fingerprint = ?1",
        params![fingerprint],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读素材热度失败"))
}

// ---------- 文章 ----------

/// 建一篇文章，返回它的 id。
pub fn insert_article(
    conn: &rusqlite::Connection,
    ip_id: i64,
    title: &str,
    content_md: &str,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO article (ip_id, title, content_md) VALUES (?1, ?2, ?3)",
        params![ip_id, title, content_md],
    )
    .map_err(|e| fail(&e, "插入测试文章失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 建一篇**指定状态**的文章，返回它的 id。
pub fn insert_article_with_status(
    conn: &rusqlite::Connection,
    ip_id: i64,
    title: &str,
    content_md: &str,
    status: &str,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO article (ip_id, title, content_md, status) VALUES (?1, ?2, ?3, ?4)",
        params![ip_id, title, content_md, status],
    )
    .map_err(|e| fail(&e, "插入测试文章失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 改一篇文章的状态。
pub fn set_article_status(
    conn: &rusqlite::Connection,
    id: i64,
    status: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE article SET status = ?1 WHERE id = ?2",
        params![status, id],
    )
    .map_err(|e| fail(&e, "改文章状态失败"))?;
    Ok(())
}

/// 把一篇文章的修改时间**钉死**（造「这篇文章被改过」的数据）。
pub fn set_article_updated_at(
    conn: &rusqlite::Connection,
    id: i64,
    updated_at: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE article SET updated_at = ?1 WHERE id = ?2",
        params![updated_at, id],
    )
    .map_err(|e| fail(&e, "改文章修改时间失败"))?;
    Ok(())
}

/// **写坏 JSON** 到 `variants` 那一列（造「存量数据损坏」）。
///
/// **为什么要这个后门**：写路径要触发「解码失败」，
/// 就得先把那一列写成**不是合法 JSON** 的东西——
/// 而写入路径自己永远只写合法 JSON，测试没法自己造出这个状态。
pub fn set_article_variants_raw(
    conn: &rusqlite::Connection,
    id: i64,
    raw: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE article SET variants = ?1, updated_at = datetime('now','localtime') WHERE id = ?2",
        params![raw, id],
    )
    .map_err(|e| fail(&e, "写坏版本列失败"))?;
    Ok(())
}

/// 读回 `variants` 那一列的**原始文本**（不解码）。
pub fn article_variants_raw(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT variants FROM article WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读版本列失败"))
}

/// 读回一篇文章的相似度（**分得清 NULL 与 0**）。
pub fn article_sim_score(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<Option<f64>, String> {
    conn.query_row(
        "SELECT sim_score FROM article WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读文章相似度失败"))
}

/// 按标题读一篇文章的相似度（有些测试不关心 id，只关心那一条）。
pub fn article_sim_score_by_title(
    conn: &rusqlite::Connection,
    title: &str,
) -> Result<Option<f64>, String> {
    conn.query_row(
        "SELECT sim_score FROM article WHERE title = ?1",
        params![title],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读文章相似度失败"))
}

/// 读回一篇文章的创建时间（`created_at` 的默认值有没有生效）。
pub fn article_created_at(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT created_at FROM article WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读文章创建时间失败"))
}

// ---------- 发布记录 ----------

/// 建一条发布记录，返回它的 id。
pub fn insert_publish_record(
    conn: &rusqlite::Connection,
    article_id: i64,
    platform: &str,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO publish_record (article_id, platform) VALUES (?1, ?2)",
        params![article_id, platform],
    )
    .map_err(|e| fail(&e, "插入测试发布记录失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 给一条发布记录写发布时间（造「哪天发布的」）。
///
/// **发布时间不写在 `insert_publish_record` 里**：
/// 那个函数是「只造一条发布记录」，发布时间是**另一件事**——
/// 复盘的周期统计要靠它，把两件事混在一起会让「没有发布时间的记录」
/// 造不出来。
pub fn set_publish_record_published_at(
    conn: &rusqlite::Connection,
    id: i64,
    published_at: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE publish_record SET published_at = ?1 WHERE id = ?2",
        params![published_at, id],
    )
    .map_err(|e| fail(&e, "改测试发布记录发布时间失败"))?;
    Ok(())
}

/// 给一条发布记录写平台侧数据（阅读、点赞、收藏、转发、涨粉）。
pub fn set_publish_record_metrics(
    conn: &rusqlite::Connection,
    id: i64,
    views: i64,
    likes: i64,
    saves: i64,
    shares: i64,
    fans: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE publish_record
         SET views = ?1, likes = ?2, saves = ?3, shares = ?4, fans = ?5
         WHERE id = ?6",
        params![views, likes, saves, shares, fans, id],
    )
    .map_err(|e| fail(&e, "改测试发布记录数据失败"))?;
    Ok(())
}

// ---------- 复盘摘要 ----------

/// 建一条复盘摘要，返回它的 id。
pub fn insert_feedback_digest(
    conn: &rusqlite::Connection,
    ip_id: i64,
    period: &str,
    summary: &str,
    directives: &str,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO feedback_digest (ip_id, period, summary, directives)
         VALUES (?1, ?2, ?3, ?4)",
        params![ip_id, period, summary, directives],
    )
    .map_err(|e| fail(&e, "插入测试复盘摘要失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 给一条复盘摘要写话题列表（造「这一列是坏的」）。
///
/// **坏话题列表不该让整条摘要打不开**——那是模型生成的内容，
/// 坏了一列就当它没有。
pub fn set_feedback_digest_topics(
    conn: &rusqlite::Connection,
    id: i64,
    topics: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE feedback_digest SET top_topics = ?1 WHERE id = ?2",
        params![topics, id],
    )
    .map_err(|e| fail(&e, "改测试复盘摘要话题失败"))?;
    Ok(())
}

/// 读回一条复盘摘要的创建时间（`created_at` 的默认值有没有生效）。
pub fn feedback_digest_created_at(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT created_at FROM feedback_digest WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读复盘摘要创建时间失败"))
}

/// 把一条复盘摘要的创建时间**钉死**（造「这行是早先建的」）。
///
/// **为什么要钉死**：`created_at` 的默认值是 `datetime('now','localtime')`，
/// **只精确到秒**——不钉死的话，「建好立刻重跑」两条用例跑在同一秒里，
/// 「创建时间没变」这条断言就是**碰巧**成立：把 `created_at` 改成
/// 「重跑时重新取当前时间」也照样绿。钉成一个早得多的时间，
/// 那个变异才真的打不死。
pub fn set_feedback_digest_created_at(
    conn: &rusqlite::Connection,
    id: i64,
    created_at: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE feedback_digest SET created_at = ?1 WHERE id = ?2",
        params![created_at, id],
    )
    .map_err(|e| fail(&e, "改测试复盘摘要创建时间失败"))?;
    Ok(())
}

// ---------- 任务 ----------

/// 建一条任务记录，返回它的 id。
pub fn insert_task_run(
    conn: &rusqlite::Connection,
    job: &str,
    status: &str,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO task_run (job, status) VALUES (?1, ?2)",
        params![job, status],
    )
    .map_err(|e| fail(&e, "插入测试任务记录失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 把一条任务记录的尝试次数**置空**（造「读回来是 NULL」的数据）。
///
/// **为什么要造这个**：`attempt` 列有 `DEFAULT 0`，
/// 而「列里存着 NULL」与「列里存着 0」读出来**不是一回事**——
/// 领域层必须把 NULL 当成 0。
pub fn set_task_attempt_null(conn: &rusqlite::Connection, id: i64) -> Result<(), String> {
    conn.execute(
        "UPDATE task_run SET attempt = NULL WHERE id = ?1",
        params![id],
    )
    .map_err(|e| fail(&e, "把任务尝试次数置空失败"))?;
    Ok(())
}

/// 把一条任务记录的开始时间挪到**昨天 23:59:59**（造「昨天开始的任务不算今天的」）。
///
/// **时间在 SQL 里算**：测试要的是「**数据库那边的**昨天」——
/// Rust 侧算出来的时间可能与库里那个跨了时区或跨了午夜。
pub fn set_task_started_yesterday(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE task_run
         SET started_at = datetime(date('now','localtime','-1 day'), '23:59:59')
         WHERE id = ?1",
        params![id],
    )
    .map_err(|e| fail(&e, "改任务开始时间失败"))?;
    Ok(())
}

// ---------- 评论 ----------

/// 建一条评论，返回它的 id。
///
/// **`sentiment` / `intent` / `topic` 收 `Option<&str>`**：
/// 那三列的默认值是 `None`（走 SQL NULL），
/// 而「有没有传」正是那条测试要验的东西——传 `&str` 就验不到了。
pub fn insert_comment(
    conn: &rusqlite::Connection,
    record_id: i64,
    content: &str,
    sentiment: Option<&str>,
    intent: Option<&str>,
    topic: Option<&str>,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO comment (record_id, content, sentiment, intent, topic)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![record_id, content, sentiment, intent, topic],
    )
    .map_err(|e| fail(&e, "插入测试评论失败"))?;
    Ok(conn.last_insert_rowid())
}

// ---------- 提示词版本 ----------

/// 改一个提示词版本的参数（**造「参数坏了的版本」用**）。
///
/// **为什么单独一个函数**：`create` 走的是「先解析再插」，
/// 插进去的参数一定是好的——要造一条**坏行**，只能绕过它直接改。
pub fn set_prompt_version_spec(
    conn: &rusqlite::Connection,
    id: i64,
    spec: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE prompt_version SET spec = ?1 WHERE id = ?2",
        params![spec, id],
    )
    .map_err(|e| fail(&e, "改测试提示词版本参数失败"))?;
    Ok(())
}

// ---------- 事务与连接 ----------

/// 开一把 IMMEDIATE 事务（造「另一条连接正持着写锁」的场景）。
///
/// **为什么不用 [`hold_write_lock`]**：那条路走的是「守卫对象」——
/// 守卫持有连接的**借用**，而用得着它的那处要把连接**搬进另一个线程**里提交，
/// 借用搬不过去（`WriteLock<'a>` 不是 `'static`）。
pub fn begin_immediate(conn: &rusqlite::Connection) -> Result<(), String> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| fail(&e, "开 IMMEDIATE 事务失败"))
}

/// 提交一把已经开着的 IMMEDIATE 事务。
pub fn commit(conn: &rusqlite::Connection) -> Result<(), String> {
    conn.execute_batch("COMMIT;")
        .map_err(|e| fail(&e, "提交 IMMEDIATE 事务失败"))
}

/// 给一条连接**开外键约束**并设一个较长的忙等超时。
///
/// **错误类型为什么是 `rusqlite::Error` 而不是 `String`**：
/// 它是给 `r2d2_sqlite` 的 `with_init` 用的——
/// 那个闭包的类型是 `Fn(&mut Connection) -> Result<(), rusqlite::Error>`，
/// 换个错误类型就接不上（`with_init` 不接受 `String`）。
pub fn init_connection(conn: &mut rusqlite::Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
}

// ---------- 表结构 ----------

/// 读一张表的**建表 SQL**（从 `sqlite_master` 读**实际**的结构）。
///
/// **为什么要这个后门**：要验「数据库里的 CHECK 清单与 Rust 侧的清单一致」，
/// 就得先读出数据库**实际**长什么样——照着自己写一份字符串去比对，
/// 比的是「我抄的」与「我抄的」，那种断言永远绿。
pub fn table_create_sql(conn: &rusqlite::Connection, name: &str) -> Result<String, String> {
    conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![name],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读建表 SQL 失败"))
}

// ---------- 通用后门 ----------

/// **删掉一张表**（造「表没了」的场景：查询要真的失败一次）。
///
/// **只给测试用**：它不检查表名，也不确认有没有东西要删。
pub fn drop_table(conn: &rusqlite::Connection, name: &str) -> Result<(), String> {
    conn.execute(&format!("DROP TABLE {name}"), [])
        .map_err(|e| fail(&e, "删测试表失败"))?;
    Ok(())
}

/// **持住一把写锁**，用来造「另一个连接正在写」的并发场景。
///
/// **析构时自动回滚**：测试里最怕的是持着锁忘了放——
/// 那会让后面的断言全部超时或报「database is locked」。
///
/// **但有的测试要中途放锁**（`article.rs` 的并发那条：
/// 四个线程的 UPDATE 要排队等着，而 SELECT 不受写锁影响）——
/// 那就调 [`WriteLock::release`]。
pub struct WriteLock<'a> {
    conn: &'a rusqlite::Connection,
    /// **已经放开了吗**：放开了就不能再回滚（那时已经没有事务了）。
    released: bool,
}

impl WriteLock<'_> {
    /// **提前释放写锁**（不等析构）。
    ///
    /// **为什么需要**：并发那条测试要让「持有写锁」与「别的线程在排队」
    /// **同时成立**一段时间，然后放锁让排队的那几个写进去。
    ///
    /// **放锁失败要报错，不许吞掉**：这是显式调用，失败必须被调用方看见——
    /// 否则测试会表现成「后续语句 database is locked / 超时」，
    /// 排查方向会被带偏。（`Drop` 里吞掉是必须的：析构里 panic 会炸进程。）
    ///
    /// **`released` 只在放锁成功后才置位**：失败时事务可能还开着，
    /// 让 `Drop` 再试一次回滚——`Drop` 那次也失败的话，
    /// 事务就留到**连接关闭**时才回滚。
    pub fn release(&mut self) -> Result<(), String> {
        self.conn
            .execute_batch("ROLLBACK;")
            .map_err(|e| fail(&e, "释放写锁失败"))?;
        self.released = true;
        Ok(())
    }
}

impl Drop for WriteLock<'_> {
    fn drop(&mut self) {
        if !self.released {
            let _ = self.conn.execute_batch("ROLLBACK;");
        }
    }
}

/// 开一把 IMMEDIATE 事务，把写锁持住。
pub fn hold_write_lock(conn: &rusqlite::Connection) -> Result<WriteLock<'_>, String> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| fail(&e, "持写锁失败"))?;
    Ok(WriteLock {
        conn,
        released: false,
    })
}
