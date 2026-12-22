use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::path::Path;
use std::time::Duration;

/// 连接池：Tauri command 跑在 tokio 上，单 Mutex 连接会阻塞 worker。
/// WAL 模式下读并发安全，写由 SQLite 自身串行化。
pub type DbPool = Pool<SqliteConnectionManager>;
pub type DbConn = r2d2::PooledConnection<SqliteConnectionManager>;

const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("../../migrations/001_init.sql")),
    (2, include_str!("../../migrations/002_material_published_at.sql")),
    (3, include_str!("../../migrations/003_qc_options.sql")),
    (4, include_str!("../../migrations/004_task_cancelled.sql")),
    (5, include_str!("../../migrations/005_publish_record_data_cutoff.sql")),
];

/// `schema_version` 建表语句。
///
/// **必须与 `001_init.sql` 里的那份一致**——单元测试
/// `schema_version_ddl_matches_migration_file` 会把两者归一化空白后逐字比对。
/// 提成常量是为了让生产代码和测试引用**同一份**，避免"测试测的是副本、
/// 跑的是另一份"的失效守卫。
pub const SCHEMA_VERSION_DDL: &str = "CREATE TABLE IF NOT EXISTS schema_version (
           version    INTEGER PRIMARY KEY,
           applied_at TEXT DEFAULT (datetime('now','localtime'))
         );";

/// 打开（或创建）数据库文件并应用全部未执行的迁移。
pub fn open(path: &Path) -> Result<DbPool, String> {
    if let Some(parent) = path.parent()
        // 相对路径（如 "ip.db"）的 parent 是空串，create_dir_all("") 会直接 Ok，
        // 但显式跳过更清楚。
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建数据目录失败 ({}): {e}", parent.display()))?;
    }

    // 先探测一次：r2d2 建池失败会一直重试到 connection_timeout 才报错，
    // 数据路径不可用时不能让应用白等 30 秒。
    Connection::open(path)
        .map_err(|e| format!("打开数据库文件失败 ({}): {}", path.display(), brief_db_error(&e)))?;

    // foreign_keys 与 busy_timeout 是**连接级**设置，必须每条新建连接都设；
    // journal_mode=WAL 是**库文件级**设置，持久生效，只需设一次（在 configure 里）。
    let manager = SqliteConnectionManager::file(path).with_init(|c| {
        c.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )
    });

    let pool = Pool::builder()
        .max_size(8)
        .connection_timeout(Duration::from_secs(5))
        .build(manager)
        .map_err(|e| format!("数据库连接池创建失败 ({}): {}", path.display(), brief_pool_error(&e)))?;
    {
        let conn = pool.get().map_err(|e| brief_pool_error(&e))?;
        configure(&conn)?;
        migrate(&conn)?;
    }
    Ok(pool)
}

/// 建库后立刻施加的 PRAGMA。
///
/// - `journal_mode = WAL` 是**库文件级**设置，写进库文件头，持久生效，设一次即可。
/// - `foreign_keys` 与 `busy_timeout` 是**连接级**设置，由
///   `SqliteConnectionManager::with_init` 在**每条新建连接**上施加（见 `open()`）。
///   （此前只在 `open()` 里对取到的那一条连接设置，虽然 bundled SQLite 的
///   `SQLITE_DEFAULT_FOREIGN_KEYS=1` 与 rusqlite 的默认 busy_timeout(5000)
///   恰好兜住了，但那是编译期默认值兜底，不是显式保证——换系统 SQLite 就会静默失效。）
fn configure(conn: &Connection) -> Result<(), String> {
    conn.execute_batch("PRAGMA journal_mode = WAL;")
        .map_err(|e| format!("设置 WAL 模式失败: {}", brief_db_error(&e)))
}

/// 按 schema_version 顺序执行未应用的迁移，可重复调用。
///
/// **并发安全**：全程在 `BEGIN IMMEDIATE` 事务内。
/// IMMEDIATE 在事务开始时立刻取写锁（而不是等到第一次写入才升级），
/// 两个进程同时首启时，后者会等前者提交后再读到已应用的版本，从而跳过该迁移。
/// 若用默认的 DEFERRED，两个进程会同时读到空版本表并同时 CREATE TABLE，
/// 后者报 `table ip_profile already exists`，应用起不来。
///
/// 用 rusqlite 的 `Transaction` 而不是手写 `BEGIN IMMEDIATE` / `COMMIT` / `ROLLBACK`：
///   1. `Transaction::new_unchecked` 接受 `&Connection`，`migrate` 的签名不用改；
///   2. `commit()` 失败时 `tx` 被 drop → `Drop` → `finish_()` → 自动 `ROLLBACK`。
///      手写版本在 `COMMIT` 失败时只 `?` 返回，会留下**悬空事务与未释放的写锁**，
///      连接回池后带着别人的事务写数据，二次 `migrate()` 还会谎报成功。
///
/// **这里的错误文案保留英文原文**（`{e}` 裸插值、`brief_error`），这是**有意的**：
/// - `migrate()` 失败是**应用启动期**的**开发者错误**——release 版用户根本看不到
///   （应用起不来，界面压根没打开），而 SQLite 的英文原文对排查问题有直接价值
///   （"table X already exists"、"database is locked"…）。
/// - 这一层**不做**中文翻译，是与 `brief_db_error` 的分工：
///   `brief_db_error`（用户可见）走中文，`brief_error`（开发者可见）保留原文。
///
/// **为什么它不在静态守卫的扫描范围内**（**不是漏网**）：
/// 守卫扫的是 `domain/**` + `commands/**` + `state.rs` + `error.rs`
/// （清单见测试模块里的 `guarded_source_files`），守的是
/// 「**用户可见文案**不许漏出英文原文」这一条。
/// `infra/db.rs` 是**守卫自己住的地方**，而这里的错误**从不进用户可见文案**——
/// 扫了它只会逼着人把有排查价值的原文翻成中文。
pub fn migrate(conn: &Connection) -> Result<(), String> {
    // 快查：所有迁移都已应用时直接返回，不取写锁。
    // 否则每次启动都要等一次写锁——别的连接正持锁时会白等满 busy_timeout(5s) 才报错。
    //
    // 注意：这只是**快查**，不是判据。真正的判据仍是事务内拿锁后的重查
    // （并发首启时两个进程都可能看到「未应用」，后拿到锁的那个会发现已被应用并跳过）。
    if all_applied(conn)? {
        return Ok(());
    }

    for (version, sql) in MIGRATIONS {
        // IMMEDIATE：事务一开始就拿写锁，避免并发首启时两进程同时建表。
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
            .map_err(|e| format!("开启 IMMEDIATE 事务失败: {e}"))?;
        let step = (|| -> Result<(), String> {
            // 版本表也在同一把写锁内建：并发首启时不会在外层 CREATE 上撞
            // "database is locked"，也不会出现两个进程同时建表。
            tx.execute_batch(SCHEMA_VERSION_DDL)
                .map_err(|e| format!("创建 schema_version 失败: {e}"))?;
            // 拿到写锁后重查一次：等锁期间可能已有别的进程应用了该版本。
            let already: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM schema_version WHERE version = ?1",
                    rusqlite::params![version],
                    |r| r.get(0),
                )
                .map_err(|e| format!("重查版本失败: {e}"))?;
            if already > 0 {
                return Ok(());
            }
            tx.execute_batch(sql)
                .map_err(|e| format!("迁移 {version} 执行失败: {}", brief_error(&e)))?;
            // INSERT OR IGNORE：版本记录幂等，重复写入不报错。
            tx.execute(
                "INSERT OR IGNORE INTO schema_version (version) VALUES (?1)",
                rusqlite::params![version],
            )
            .map_err(|e| format!("记录迁移版本失败: {e}"))?;
            Ok(())
        })();
        match step {
            Ok(()) => {
                // commit() 失败时 tx 被 drop → 自动 ROLLBACK，不留悬空事务。
                tx.commit().map_err(|e| format!("提交迁移失败: {e}"))?;
            }
            Err(e) => {
                // 显式回滚（错误更完整），tx 随后被 drop（此时已 autocommit，drop 不再动作）。
                let _ = tx.rollback();
                return Err(e);
            }
        }
    }
    Ok(())
}

/// 读已应用的版本号。版本表可能还不存在，此时视为「什么都没应用」。
fn applied_versions(conn: &Connection) -> Result<Vec<i64>, String> {
    let exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schema_version'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| format!("检查 schema_version 是否存在失败: {e}"))?;
    if exists == 0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare("SELECT version FROM schema_version")
        .map_err(|e| format!("准备查询失败: {e}"))?;
    let rows = stmt
        .query_map([], |r| r.get::<_, i64>(0))
        .map_err(|e| format!("执行查询失败: {e}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("读取版本失败: {e}"))
}

/// 所有待办迁移是否都已应用。
fn all_applied(conn: &Connection) -> Result<bool, String> {
    let applied = applied_versions(conn)?;
    Ok(MIGRATIONS.iter().all(|(v, _)| applied.contains(v)))
}

/// 期望的迁移版本号（升序）。与 `MIGRATIONS` 一一对应。
pub fn expected_versions() -> Vec<i64> {
    MIGRATIONS.iter().map(|(v, _)| *v).collect()
}

/// 已应用的迁移版本号（升序）。版本表还不存在时返回空 Vec。
pub fn applied_versions_sorted(conn: &Connection) -> Result<Vec<i64>, String> {
    let mut v = applied_versions(conn)?;
    v.sort_unstable();
    Ok(v)
}

/// SQLite 的错误信息会带上出错语句之后的全部 SQL 全文（实测可达 6000+ 字符），
/// 真实原因只在第一行。这里截断，避免把大段文本跨进程送到前端。
///
/// **暴露为 `pub` 是给 domain 层复用**：domain 层自己写 SQL，
/// 失败文案同样要过这条截断，否则原始 SQL 全文会被原样送进前端。
pub fn brief_error(e: &rusqlite::Error) -> String {
    let s = e.to_string();
    let mut first = s.lines().next().unwrap_or("").trim().to_string();
    // SQLite 原文形如 "table X already exists in \n\n<后续 SQL>"，
    // 取首行后会残留一个悬空的 " in"。
    if let Some(stripped) = first.strip_suffix(" in") {
        first = stripped.trim_end().to_string();
    }
    if first.chars().count() > 200 {
        let cut: String = first.chars().take(200).collect();
        format!("{cut}…（已截断）")
    } else {
        first
    }
}

/// 把 SQLite 错误映射成**可读中文**的用户可见文案。
///
/// **为什么不能把英文原文抛给用户**：`CollectReport.errors` 会原样推给前端，
/// 用户会看到 "FOREIGN KEY constraint failed"、"database is locked" 这类
/// 只对开发者有意义的原文。真实原因进 `tracing::warn!`，用户只看到人话。
///
/// **级别是 `warn!` 不是 `debug!`**：`lib.rs` 的 subscriber 钉在
/// `Level::INFO`，`debug!` 的事件**一行都出不来**——
/// 那句「真实原因进日志」就成了一句假话。
///
/// **迁移失败（`migrate()`）不走这里**——那是应用启动期的开发者错误，
/// 保留英文原文（`brief_error`）才有排查价值。
///
/// **错误码怎么取的**（已对着 rusqlite 0.43 / libsqlite3-sys 0.40 的源码核实）：
/// - `ffi::Error.code` 是**主错误码**（`libsqlite3_sys::Error::new` 里
///   `result_code & 0xff` 映射出来的），`DatabaseBusy` / `DatabaseLocked`
///   要用**它**判断——扩展码（`SQLITE_BUSY_SNAPSHOT` = 517 等）对不上主码。
/// - `ffi::Error.extended_code` 是**扩展错误码**，约束类才用它细分：
///   外键 787、唯一 2067、主键 1555、非空 1299、CHECK 275。
/// - `ErrorCode::CannotOpen`（`SQLITE_CANTOPEN`）表示**库文件打不开**：
///   路径不可写、拿目录当文件用、文件被独占……这类错误在启动路径上
///   直接冒泡成 Tauri 启动错误，用户一定看得见，必须单独一档。
pub fn brief_db_error(e: &rusqlite::Error) -> String {
    // 英文原文只进日志，不进用户可见文案。
    tracing::warn!(error = %e, "数据库操作失败");
    if let rusqlite::Error::SqliteFailure(err, _) = e {
        match err.code {
            // 数据库忙 / 被锁：主错误码判断（扩展码对不上主码）。
            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked => {
                return "数据库正忙，请稍后重试".to_string();
            }
            // 约束类：用扩展码细分。
            rusqlite::ErrorCode::ConstraintViolation => {
                let ext = err.extended_code as i64;
                return if ext == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY as i64 {
                    "引用的数据不存在或已被删除".to_string()
                } else if ext == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE as i64
                    || ext == rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY as i64
                {
                    "数据已存在（重复）".to_string()
                } else if ext == rusqlite::ffi::SQLITE_CONSTRAINT_NOTNULL as i64 {
                    "必填项为空".to_string()
                } else {
                    // CHECK 约束（`SQLITE_CONSTRAINT_CHECK` = 275）
                    // 与其余约束类型（触发器、行 id、类型…）都归到这一档。
                    "数据不符合约束要求".to_string()
                };
            }
            // 库文件打不开：路径不存在/不可写、目录当文件用、文件被独占…
            // 兜底的「数据库操作失败」对「路径不可写」这个场景太笼统，
            // 用户看不出问题出在**数据目录**而不是数据库内容。
            rusqlite::ErrorCode::CannotOpen => {
                return "数据库文件打不开（路径不可写或被占用）".to_string();
            }
            _ => {}
        }
    }
    if matches!(e, rusqlite::Error::QueryReturnedNoRows) {
        return "记录不存在".to_string();
    }
    "数据库操作失败".to_string()
}

/// 连接池取连接失败的中文文案。
///
/// **r2d2 0.8.10 没有 `is_timeout()`**（已核对 crate 源码：`r2d2::Error` 是
/// `struct Error(Option<String>)`，只实现了 `Display` / `std::error::Error`），
/// 所以这里按 `Display` 的固定前缀判定超时——
/// r2d2 的 `Error` **只在等连接超时**时产生，`Display` 恒以
/// `"timed out waiting for connection"` 开头（后面可能接 `": {底层错误}"`）。
pub fn brief_pool_error(e: &r2d2::Error) -> String {
    tracing::warn!(error = %e, "取数据库连接失败");
    let text = e.to_string();
    if text.starts_with("timed out waiting for connection") {
        "数据库连接忙，请稍后重试".to_string()
    } else {
        "取数据库连接失败".to_string()
    }
}

/// 取一个连接；调用方负责归还（连接池自动回收）。
///
/// **注意（M1）**：`conn()` 是阻塞调用。Tauri command 跑在 tokio worker 上，
/// 直接在 async fn 里调会阻塞 worker 线程。涉及数据库的命令必须写成 `async fn`，
/// 并用 `tauri::async_runtime::spawn_blocking` 把同步的 rusqlite 调用挪出 worker。
/// 这一条留到 W3（Task 7 命令层）落地。
pub fn conn(pool: &DbPool) -> Result<DbConn, String> {
    pool.get().map_err(|e| brief_pool_error(&e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Platform;

    fn temp_db() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("test.db");
        let pool = open(&path).expect("打开数据库");
        (dir, pool)
    }

    /// 读 `material` 表的列名（按物理顺序）。
    fn material_columns(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("PRAGMA table_info(material)")
            .expect("准备 PRAGMA");
        stmt.query_map([], |r| r.get::<_, String>(1))
            .expect("执行 PRAGMA")
            .collect::<Result<Vec<_>, _>>()
            .expect("读取列名")
    }

    /// 读 `ip_profile` 表的列名（按物理顺序）。
    fn profile_columns(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("PRAGMA table_info(ip_profile)")
            .expect("准备 PRAGMA");
        stmt.query_map([], |r| r.get::<_, String>(1))
            .expect("执行 PRAGMA")
            .collect::<Result<Vec<_>, _>>()
            .expect("读取列名")
    }

    /// 读 `publish_record` 表的列名（按物理顺序）。
    fn publish_record_columns(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("PRAGMA table_info(publish_record)")
            .expect("准备 PRAGMA");
        stmt.query_map([], |r| r.get::<_, String>(1))
            .expect("执行 PRAGMA")
            .collect::<Result<Vec<_>, _>>()
            .expect("读取列名")
    }

    /// 从 `publish_record` 的建表 SQL 里解析出 `platform` 的 CHECK 允许值。
    ///
    /// **只认 `platform IN ('a','b',...)` 这一种形状**：SQL 的 CHECK 表达式
    /// 有无数种写法，这里只处理迁移里实际用的那一种。
    /// 形状变了就**解析不出值**（下面直接 `expect` 炸掉），
    /// 而不是解析出一个空列表、把断言悄悄放过。
    fn platform_check_values(ddl: &str) -> Vec<&str> {
        const MARKER: &str = "platform IN (";
        let start = ddl
            .find(MARKER)
            .expect("publish_record 的建表 SQL 里应有 platform IN (...)")
            + MARKER.len();
        let rest = &ddl[start..];
        let end = rest.find(')').expect("platform IN (...) 没有闭合的右括号");
        rest[..end]
            .split(',')
            .map(|s| s.trim().trim_matches('\''))
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// 读某个索引覆盖的列名（按索引内的顺序）。
    ///
    /// **索引不存在时 PRAGMA 返回 0 行而不是报错**——所以「索引在不在」
    /// 要另外用 `sqlite_master` 断，这条只负责「在的话，它盖住了哪些列」。
    fn index_columns(conn: &Connection, index_name: &str) -> Vec<String> {
        let sql = format!("PRAGMA index_info({index_name})");
        let mut stmt = conn.prepare(&sql).expect("准备 PRAGMA");
        stmt.query_map([], |r| r.get::<_, String>(2))
            .expect("执行 PRAGMA")
            .collect::<Result<Vec<_>, _>>()
            .expect("读取索引列名")
    }

    #[test]
    fn open_creates_file_and_pool_usable() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        let v: i64 = conn
            .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table'", [], |r| r.get(0))
            .expect("统计表数量");
        assert!(v > 0, "建库后应存在表");
    }

    #[test]
    fn wal_mode_enabled() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .expect("读 journal_mode");
        assert_eq!(mode.to_lowercase(), "wal");
    }

    #[test]
    fn migrate_creates_all_business_tables() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        for table in [
            "ip_profile", "material", "article", "publish_record", "comment",
            "feedback_digest", "prompt_version", "task_run", "source_config",
            "schema_version",
        ] {
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    rusqlite::params![table],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            assert_eq!(n, 1, "缺少表 {table}");
        }
    }

    #[test]
    fn migrate_is_idempotent() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("idem.db");
        let pool = open(&path).expect("打开数据库");
        let conn = conn(&pool).expect("取连接");
        migrate(&conn).expect("重复迁移应成功");
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_version", [], |r| r.get(0))
            .expect("统计版本");
        assert_eq!(n, MIGRATIONS.len() as i64, "版本记录不应重复");
    }

    #[test]
    fn material_fingerprint_is_unique_per_ip() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        conn.execute_batch(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设');
             INSERT INTO ip_profile (name, domain, persona) VALUES ('测试2', '技术', '人设2');
             INSERT INTO material (ip_id, source, title, fingerprint) VALUES (1, 'rss', '标题', 'fp1');",
        )
        .expect("插入测试数据");
        // 同 ip_id 同 fingerprint → 拒绝
        let err = conn.execute(
            "INSERT INTO material (ip_id, source, title, fingerprint) VALUES (1, 'rss', '标题2', 'fp1')",
            [],
        );
        assert!(err.is_err(), "同 ip_id 重复 fingerprint 应被唯一索引拒绝");
        // 不同 ip_id 同 fingerprint → 允许（第二个 ip_id 复用同一 RSS 源是合法的）
        conn.execute(
            "INSERT INTO material (ip_id, source, title, fingerprint) VALUES (2, 'rss', '标题3', 'fp1')",
            [],
        )
        .expect("不同 ip_id 同 fingerprint 应允许");
    }

    #[test]
    fn foreign_keys_enforced() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        let err = conn.execute(
            "INSERT INTO material (ip_id, source, title) VALUES (999, 'rss', '孤儿素材')",
            [],
        );
        assert!(err.is_err(), "外键应生效，拒绝不存在的 ip_id");
    }

    #[test]
    fn check_constraints_reject_invalid_enum() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        // task_run.status 非法值
        let err = conn.execute(
            "INSERT INTO task_run (job, status) VALUES ('collect', 'Bogus')",
            [],
        );
        assert!(err.is_err(), "非法 status 应被 CHECK 拒绝");
        // article.status 非法值
        conn.execute_batch(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设');",
        )
        .unwrap();
        let err = conn.execute(
            "INSERT INTO article (ip_id, title, content_md, status) VALUES (1, 't', 'c', 'Bogus')",
            [],
        );
        assert!(err.is_err(), "非法 article.status 应被 CHECK 拒绝");
        // publish_record.platform 非法值
        conn.execute_batch(
            "INSERT INTO article (ip_id, title, content_md) VALUES (1, 't', 'c');",
        )
        .unwrap();
        let err = conn.execute(
            "INSERT INTO publish_record (article_id, platform) VALUES (1, 'Bogus')",
            [],
        );
        assert!(err.is_err(), "非法 platform 应被 CHECK 拒绝");
        // source_config.kind 非法值
        let err = conn.execute(
            "INSERT INTO source_config (kind, name, url) VALUES ('bogus', 'n', 'http://x')",
            [],
        );
        assert!(err.is_err(), "非法 kind 应被 CHECK 拒绝");
        // source_config.enabled 非法值（只允许 0/1）
        let err = conn.execute(
            "INSERT INTO source_config (kind, name, url, enabled) VALUES ('rss', 'n', 'http://x', 2)",
            [],
        );
        assert!(err.is_err(), "非法 enabled 应被 CHECK 拒绝");
        // material.source 非法值（外键父行 ip_profile 已就位）
        let err = conn.execute(
            "INSERT INTO material (ip_id, source, title) VALUES (1, 'Bogus', 't')",
            [],
        );
        assert!(err.is_err(), "非法 material.source 应被 CHECK 拒绝");
        // prompt_version.is_active 非法值（外键父行 ip_profile 已就位）
        let err = conn.execute(
            "INSERT INTO prompt_version (ip_id, version, body, is_active) VALUES (1, 'v1', 'b', 2)",
            [],
        );
        assert!(err.is_err(), "非法 prompt_version.is_active 应被 CHECK 拒绝");
        // comment 三列 CHECK（外键父行 publish_record 需要先有一行合法的）
        conn.execute(
            "INSERT INTO publish_record (article_id, platform) VALUES (1, 'zhihu')",
            [],
        )
        .expect("插入 publish_record");
        let err = conn.execute(
            "INSERT INTO comment (record_id, content, sentiment) VALUES (1, 'c1', 'Bogus')",
            [],
        );
        assert!(err.is_err(), "非法 comment.sentiment 应被 CHECK 拒绝");
        let err = conn.execute(
            "INSERT INTO comment (record_id, content, intent) VALUES (1, 'c2', 'Bogus')",
            [],
        );
        assert!(err.is_err(), "非法 comment.intent 应被 CHECK 拒绝");
        let err = conn.execute(
            "INSERT INTO comment (record_id, content, topic) VALUES (1, 'c3', 'Bogus')",
            [],
        );
        assert!(err.is_err(), "非法 comment.topic 应被 CHECK 拒绝");
        // 合法值应通过
        conn.execute(
            "INSERT INTO task_run (job, status) VALUES ('collect', 'success')",
            [],
        )
        .expect("合法 status 应通过");
    }

    /// `Platform::ALL` 的每个 `as_str()` 都必须能**真插进** `publish_record`。
    ///
    /// **为什么要有这条**：Rust 侧的取值与数据库的 CHECK 约束
    /// （`001_init.sql` 里 `platform IN ('wechat','xiaohongshu','zhihu','toutiao')`）
    /// 是**两份各自写下的清单**，中间没有任何连接。
    /// 上一条 `check_constraints_reject_invalid_enum` 只验了**非法值被拒**，
    /// 四个合法值能不能进去没人验——Rust 侧改了取值而迁移没跟着改，
    /// 插库要到运行时才炸。
    ///
    /// **不许改 schema、不许改迁移**：这里只读现状。
    #[test]
    fn every_platform_value_is_accepted_by_the_publish_record_check() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        // 外键父行：ip_profile → article → publish_record。
        conn.execute_batch(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设');
             INSERT INTO article (ip_id, title, content_md) VALUES (1, 't', 'c');",
        )
        .expect("准备外键父行");
        for platform in Platform::ALL {
            let value = platform.as_str();
            conn.execute(
                "INSERT INTO publish_record (article_id, platform) VALUES (1, ?1)",
                [value],
            )
            .unwrap_or_else(|reason| panic!("平台 {value} 应当被 CHECK 接受: {reason}"));
        }
        // 四条都插进去了（唯一索引是 (article_id, platform)，四个平台互不冲突）。
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM publish_record", [], |r| r.get(0))
            .expect("统计发布记录");
        // **用 `Platform::ALL.len()` 而不是手写 4**：加了第 5 个平台时，
        // 这里不用记得跟着改数字（手写的数字会**误报失败**）。
        assert_eq!(
            n,
            Platform::ALL.len() as i64,
            "每个平台各插一条才对，实际: {n}"
        );
    }

    /// `publish_record` 的 CHECK 允许值与 Rust 侧的 `Platform::ALL`
    /// **必须逐项相等**。
    ///
    /// **为什么要有这条**：上一条只连了「Rust → DB」一个方向——
    /// 有人往迁移里多写一个 `'douyin'`，上一条照样全绿，
    /// 两份清单仍然是漂移的。这条从 `sqlite_master` 里读出**实际的**建表 SQL，
    /// 把 CHECK 里允许的值解析出来，与 Rust 侧逐项比对，
    /// 于是「DB 多了一个值」也会红。
    ///
    /// **迁移文件不许改**：这里只读现状。
    #[test]
    fn the_platform_check_values_match_the_rust_side() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        let ddl: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='publish_record'",
                [],
                |r| r.get(0),
            )
            .expect("读 publish_record 的建表 SQL");
        assert_eq!(
            platform_check_values(&ddl),
            Platform::ALL.map(|p| p.as_str()).to_vec(),
            "publish_record 的 CHECK 允许值与 Rust 侧的 Platform::ALL 不一致：\
             两份清单要同时改（改迁移 + 改 Platform 枚举 + 改这条断言）"
        );
    }

    #[test]
    fn unique_indexes_prevent_duplicates() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        conn.execute_batch(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设');
             INSERT INTO article (ip_id, title, content_md) VALUES (1, 't', 'c');
             INSERT INTO publish_record (article_id, platform) VALUES (1, 'zhihu');
             INSERT INTO feedback_digest (ip_id, period, summary, directives) VALUES (1, '2026-W49', 's', 'd');",
        )
        .unwrap();
        // 同文章同平台 → 拒绝
        let err = conn.execute(
            "INSERT INTO publish_record (article_id, platform) VALUES (1, 'zhihu')",
            [],
        );
        assert!(err.is_err(), "同文章同平台的重复发布记录应被拒绝");
        // 同 ip_id 同周期 digest → 拒绝
        let err = conn.execute(
            "INSERT INTO feedback_digest (ip_id, period, summary, directives) VALUES (1, '2026-W49', 's2', 'd2')",
            [],
        );
        assert!(err.is_err(), "同 ip_id 同周期的重复 digest 应被拒绝");
        // 手动来源（external_id 为 NULL）同记录重复内容 → 拒绝
        conn.execute_batch("INSERT INTO comment (record_id, content) VALUES (1, '评论');")
            .unwrap();
        let err = conn.execute(
            "INSERT INTO comment (record_id, content) VALUES (1, '评论')",
            [],
        );
        assert!(err.is_err(), "手动录入的重复评论应被部分唯一索引拒绝");
        // 平台来源同 external_id → 拒绝
        conn.execute_batch(
            "INSERT INTO comment (record_id, external_id, content) VALUES (1, 'ext1', '求更新');",
        )
        .unwrap();
        let err = conn.execute(
            "INSERT INTO comment (record_id, external_id, content) VALUES (1, 'ext1', '求更新')",
            [],
        );
        assert!(err.is_err(), "同 external_id 的重复评论应被拒绝");
    }

    /// 评论去重语义：平台来源靠 external_id，同文案不同用户互不影响。
    #[test]
    fn comment_dedup_by_external_id_keeps_same_text_from_different_users() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        conn.execute_batch(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设');
             INSERT INTO article (ip_id, title, content_md) VALUES (1, 't', 'c');
             INSERT INTO publish_record (article_id, platform) VALUES (1, 'zhihu');",
        )
        .unwrap();
        // 同文案、不同用户 → 两行都应保留
        conn.execute_batch(
            "INSERT INTO comment (record_id, external_id, content) VALUES (1, 'u1', '求更新');
             INSERT INTO comment (record_id, external_id, content) VALUES (1, 'u2', '求更新');",
        )
        .expect("不同 external_id 的同文案评论应都能入库");
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM comment", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2, "同文案不同用户的评论不应被误杀");
    }

    /// `schema_version` 的 DDL 在 001_init.sql 与 db.rs 各有一份，
    /// 两份必须逐字一致，否则结构漂移且不会报错。这里做归一化空白后的字符串比较。
    ///
    /// 比对的是**生产代码用的 `SCHEMA_VERSION_DDL` 常量**，不是测试体内的第三份副本——
    /// 后者即使生产代码改了也会照样通过，是一道失效的守卫。
    #[test]
    fn schema_version_ddl_matches_migration_file() {
        /// 归一化：去掉注释行、压缩所有空白、转小写。
        fn normalize(s: &str) -> String {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with("--"))
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        }

        let from_migration = MIGRATIONS
            .iter()
            .flat_map(|(_, sql)| sql.lines())
            .collect::<Vec<_>>()
            .join("\n");
        // 抽出 001 里的 schema_version 建表语句
        let start = from_migration
            .find("CREATE TABLE IF NOT EXISTS schema_version")
            .expect("001_init.sql 应含 schema_version 建表语句");
        let rest = &from_migration[start..];
        let end = rest.find(';').expect("schema_version 建表语句应有结尾分号") + 1;
        let from_file = &rest[..end];

        assert_eq!(
            normalize(from_file),
            normalize(SCHEMA_VERSION_DDL),
            "schema_version 的 DDL 两份不一致：001_init.sql 与 db.rs 的 SCHEMA_VERSION_DDL 必须逐字相同"
        );
    }

    /// `MIGRATIONS` 的数组顺序即执行顺序，必须按 version 升序。
    /// 新增 `002_*.sql` 时写错位置会先执行 002。
    #[test]
    fn migrations_are_ordered_by_version() {
        let versions: Vec<i64> = MIGRATIONS.iter().map(|(v, _)| *v).collect();
        let mut sorted = versions.clone();
        sorted.sort_unstable();
        assert_eq!(versions, sorted, "MIGRATIONS 必须按 version 升序排列");
    }

    /// `migrations/` 目录下的每个 .sql 文件都必须在 `MIGRATIONS` 里注册。
    ///
    /// 漏注册的后果是**静默**的：迁移不执行、`ping` 依然报 `ok, schema=v1`，
    /// 直到业务代码第一次查那张表才炸 "no such table"，且报错点在业务代码里，
    /// 排查成本极高。已有的 `migrations_are_ordered_by_version` 只保证
    /// 「已注册的按版本升序」，完全不覆盖「磁盘上的文件都注册了」。
    #[test]
    fn every_migration_file_is_registered() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut on_disk: Vec<i64> = Vec::new();
        for entry in std::fs::read_dir(&dir).expect("读 migrations 目录").flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with(".sql") {
                continue;
            }
            // 文件名约定：`NNN_描述.sql`，前缀即版本号。
            // 前缀解析不出来**必须报错**而不是跳过——跳过的话，一个叫
            // `v2_xxx.sql` 的文件会被静默忽略，这条护栏就漏掉了它。
            let prefix = name.split('_').next().unwrap_or_default();
            let version: i64 = prefix.parse().unwrap_or_else(|e| {
                panic!("迁移文件名 {name} 的版本号前缀 {prefix:?} 不是数字: {e}")
            });
            on_disk.push(version);
        }
        on_disk.sort_unstable();
        assert_eq!(
            on_disk,
            expected_versions(),
            "migrations/ 目录里的文件与 MIGRATIONS 注册表不一致：有文件没注册，或注册了没文件"
        );
    }

    /// 并发首启不应让迁移失败。
    /// 4 个连接同时对同一个库文件跑 migrate()，全部应成功。
    /// 注意：这是时序敏感的测试，若 `migrate()` 退回 DEFERRED，
    /// 会偶发报 `table ip_profile already exists`（实测约 8 次里失败 1 次）。
    #[test]
    fn concurrent_first_start_does_not_fail() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("concurrent.db");
        let url = format!("file:{}?mode=rwc", path.to_string_lossy().replace('\\', "/"));

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let url = url.clone();
                std::thread::spawn(move || {
                    let conn = Connection::open(&url).expect("打开并发连接");
                    conn.execute_batch(
                        "PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;",
                    )
                    .expect("设置 PRAGMA");
                    migrate(&conn)
                })
            })
            .collect();

        for h in handles {
            h.join().expect("线程不应 panic").expect("并发迁移不应失败");
        }
    }

    /// 迁移失败必须整体回滚：不能留下半应用的表，也不能记版本号，事务也不能悬空。
    #[test]
    fn failed_migration_rolls_back_completely() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("fail.db");
        {
            // 预先占用 001 里的第二张表名，让迁移在该语句处失败。
            let conn = Connection::open(&path).expect("打开连接");
            conn.execute_batch("CREATE TABLE source_config (id INTEGER PRIMARY KEY);")
                .expect("预建冲突表");
        }
        let conn = Connection::open(&path).expect("打开连接");
        let err = migrate(&conn).expect_err("迁移应失败");
        assert!(err.contains("迁移"), "错误信息应指出迁移失败，实际: {err}");
        assert!(
            !err.trim_end().ends_with(" in"),
            "错误文案不得残留悬空的 \" in\"，实际: {err}"
        );
        assert!(
            err.contains("table source_config already exists"),
            "错误文案应保留真实原因，实际: {err}"
        );
        assert!(
            conn.is_autocommit(),
            "失败后必须已回滚，事务不得悬空（否则连接回池会带着写锁）"
        );
        let versions: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_version", [], |r| r.get(0))
            .unwrap_or(0);
        assert_eq!(versions, 0, "失败迁移不应记录版本号");
        let tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='ip_profile'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        assert_eq!(tables, 0, "失败迁移应整体回滚，不留半应用的表");
    }

    /// 迁移失败后，同一条连接上再跑一次迁移必须仍然失败——
    /// 不能因为悬空事务里"看得见"v1 就谎报成功。
    #[test]
    fn failed_migration_does_not_poison_later_attempts() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("fail2.db");
        {
            let conn = Connection::open(&path).expect("打开连接");
            conn.execute_batch("CREATE TABLE source_config (id INTEGER PRIMARY KEY);")
                .expect("预建冲突表");
        }
        let conn = Connection::open(&path).expect("打开连接");
        assert!(migrate(&conn).is_err(), "首次迁移应失败");
        assert!(migrate(&conn).is_err(), "二次迁移仍应失败，不能谎报成功");
        assert!(conn.is_autocommit(), "两次失败后事务都必须已回滚");
    }

    /// COMMIT 失败时 rusqlite 的 `Transaction` 会在 drop 时自动 ROLLBACK，
    /// 不留悬空事务与未释放的写锁。
    ///
    /// 这是审查复现「COMMIT 失败 → 事务悬空 → 二次 migrate() 谎报成功」的同一手法：
    /// 用延迟外键把外键检查推迟到 COMMIT，制造 COMMIT 失败。
    /// 手写 `BEGIN/COMMIT` 的旧实现在这里会留下 `is_autocommit() == false`。
    #[test]
    fn transaction_commit_failure_rolls_back_automatically() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("defer.db");
        let conn = Connection::open(&path).expect("打开连接");
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE parent (id INTEGER PRIMARY KEY);
             CREATE TABLE child (id INTEGER PRIMARY KEY, pid INTEGER REFERENCES parent(id));",
        )
        .expect("建表");
        // 外键检查推迟到 COMMIT，于是插入违规行不报错，COMMIT 才失败。
        conn.execute_batch("PRAGMA defer_foreign_keys = ON;")
            .expect("延迟外键检查");

        let tx = Transaction::new_unchecked(&conn, TransactionBehavior::Immediate)
            .expect("开启 IMMEDIATE 事务");
        tx.execute_batch("INSERT INTO child (id, pid) VALUES (1, 999);")
            .expect("插入违规行（此时不报错）");
        assert!(tx.commit().is_err(), "COMMIT 应因外键违规失败");

        assert!(
            conn.is_autocommit(),
            "commit 失败后 tx 被 drop，应自动回滚，不得留下悬空事务"
        );
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM child", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "回滚后不应留下数据");
    }

    /// **启动路径的报错不许把英文原文漏给用户**。
    ///
    /// `open()` 的错误经 `src/lib.rs` 的 `?` 直接冒泡成 **Tauri 启动错误**——
    /// 用户一定看得见（数据目录在只读介质上 → 启动即弹窗）。
    /// 所以这里断言错误里没有 SQLite 的英文原文（"unable to open database file"）。
    #[test]
    fn open_failure_message_is_chinese() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let as_dir = dir.path().join("not_a_file");
        std::fs::create_dir_all(&as_dir).expect("建目录");
        let err = open(&as_dir).expect_err("路径是目录时应报错");
        assert!(
            err.contains("数据库"),
            "错误文案应为中文，实际: {err}"
        );
        assert!(
            err.contains("打不开"),
            "「路径不可写」应命中 CannotOpen 那一档，实际: {err}"
        );
        assert!(
            !err.contains("unable to open database file"),
            "SQLite 英文原文不许外泄给用户，实际: {err}"
        );
        assert!(
            !err.contains("SqliteFailure"),
            "SQLite 英文原文不许外泄给用户，实际: {err}"
        );
    }

    /// 数据路径不可用时应快速失败，而不是让 r2d2 重试到 30 秒超时。
    #[test]
    fn open_fails_fast_on_unusable_path() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let as_dir = dir.path().join("not_a_file");
        std::fs::create_dir_all(&as_dir).expect("建目录");
        let start = std::time::Instant::now();
        let result = open(&as_dir);
        let elapsed = start.elapsed();
        let err = result.expect_err("路径是目录时应报错");
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "不可用路径应快速失败，实际耗时 {elapsed:?}"
        );
        assert!(
            err.contains(&as_dir.display().to_string()),
            "错误信息必须带路径，用户才知道是哪个目录出问题，实际: {err}"
        );
    }

    /// foreign_keys 与 busy_timeout 是连接级设置，必须每条新建连接都生效。
    ///
    /// 必须**同时持有** 8 条连接，连接池才会真的建 8 条不同的连接；
    /// 一条一条取（取完就还）池里始终只有一条连接，测不出问题。
    #[test]
    fn every_pooled_connection_has_pragmas_applied() {
        let (_dir, pool) = temp_db();
        let conns: Vec<DbConn> = (0..8).map(|_| conn(&pool).expect("取连接")).collect();
        assert_eq!(conns.len(), 8);
        for c in &conns {
            let fk: i64 = c
                .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
                .expect("读 foreign_keys");
            let bt: i64 = c
                .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
                .expect("读 busy_timeout");
            assert_eq!(fk, 1, "每条连接都应开启 foreign_keys");
            assert_eq!(bt, 5000, "每条连接都应有 5 秒 busy_timeout");
        }
    }

    /// `material` 表必须有 `published_at` 列，且它在**物理表末尾**。
    ///
    /// 热度分按**发布时间**衰减，`created_at` 是入库时间，不能顶替。
    /// 迁移漏了会怎样：`published_at` 读出来是 NULL，时效衰减退化成 0.5 常数，
    /// 老文章和新文章热度一样——而且**不会报任何错**。
    ///
    /// 「在末尾」这条性质是被 `models.rs` 的 `Material.published_at` 文档承重的
    /// （`ALTER TABLE ADD COLUMN` 只能追加，列的物理顺序与结构体字段顺序不一致）。
    /// 只断言「列存在」钉不住它：将来 003 重建表、或有人改成 `CREATE TABLE ... AS SELECT`，
    /// 文档会静默过期。所以这里显式钉住物理顺序。
    #[test]
    fn material_has_published_at_column() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        let cols = material_columns(&conn);
        assert!(
            cols.iter().any(|c| c == "published_at"),
            "material 表缺少 published_at 列，实际列: {cols:?}"
        );
        assert_eq!(
            cols.last().map(String::as_str),
            Some("published_at"),
            "published_at 应在表末尾（后续迁移再加列会往后排，届时需同步更新此断言）"
        );
    }

    /// `material.hot_score` 的**默认值是 0**（见 `001_init.sql` 第 58 行），
    /// 所以**省略这一列的 INSERT 会存成 0.0**——读回来是「打了 0 分」，
    /// 而不是「未打分」。这两种状态在业务上完全不同，必须区分。
    ///
    /// 这条测试把两条路径都钉住：
    /// - 显式写 `NULL` → 存成 NULL（「未打分」）——**目标行为**；
    /// - 省略该列 → 存成 0.0（「打了 0 分」）——**这是坑，不是目标行为**。
    ///
    /// 写素材的路径（`domain::material::upsert`）必须**始终显式列出**这一列。
    /// 这条测试只钉住**schema 的坑**，它不检查应用的写入路径——
    /// 真正守写入路径的是 Task 4 的 `upsert_keeps_unscored_hot_score_as_null`。
    ///
    /// **为什么不去改 `001_init.sql` 把默认值改成 NULL**：
    /// `001_init.sql` 已定稿，后续切片只能通过新增 `002_*.sql` 迁移改结构；
    /// 而 SQLite 不支持 `ALTER COLUMN`，改默认值只能重建表，
    /// 而 `material` 被 `article.material_id` 外键引用、还带三个索引。
    /// 代价远大于收益——应用自己的写入路径总是显式列出这一列。
    #[test]
    fn hot_score_default_zero_is_a_trap_for_omitted_columns() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        conn.execute(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设')",
            [],
        )
        .expect("插入人设");
        let ip_id = conn.last_insert_rowid();

        // 路径一：显式写 NULL —— 目标行为
        conn.execute(
            "INSERT INTO material (ip_id, source, title, hot_score)
             VALUES (?1, 'rss', '显式空', NULL)",
            rusqlite::params![ip_id],
        )
        .expect("插入显式空");
        // 路径二：省略该列 —— 坑
        conn.execute(
            "INSERT INTO material (ip_id, source, title) VALUES (?1, 'rss', '省略列')",
            rusqlite::params![ip_id],
        )
        .expect("插入省略列");

        let explicit: Option<f64> = conn
            .query_row(
                "SELECT hot_score FROM material WHERE title = '显式空'",
                [],
                |r| r.get(0),
            )
            .expect("读显式空");
        let omitted: Option<f64> = conn
            .query_row(
                "SELECT hot_score FROM material WHERE title = '省略列'",
                [],
                |r| r.get(0),
            )
            .expect("读省略列");

        assert!(
            explicit.is_none(),
            "显式写 NULL 应存成 NULL，实际: {explicit:?}"
        );
        assert_eq!(
            omitted,
            Some(0.0),
            "省略该列会命中 DEFAULT 0——这正是插入路径必须显式列出它的原因"
        );
    }

    /// 已有 v1 数据库升级到最新版本的路径必须走得通。
    ///
    /// 其它迁移测试都是从空库起步，把所有迁移一次性应用——
    /// **增量升级路径一次都没被测过**。而每个真实用户升级时走的正是这条路径。
    ///
    /// 漏了这条测试的代价：将来某个迁移只在空库上能跑，
    /// 测试全绿，而所有老用户升级即崩。
    ///
    /// **版本号断言会随迁移增加而变**（现在到 v3）：这里断言的是
    /// 「老库走完**全部**待办迁移」，不是某一个具体版本。
    #[test]
    fn existing_v1_database_upgrades_through_all_migrations() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("ip.db");

        // **老文章 id**：升级后要靠它读回那条老发布记录
        // （造数在下面的块里，读在块外面，所以先声明）。
        let old_article_id;

        // 造一个「只应用了 001」的 v1 库，并塞进一条真实数据
        {
            let raw = rusqlite::Connection::open(&path).expect("打开数据库");
            raw.execute_batch(MIGRATIONS[0].1).expect("应用 v1");
            raw.execute(
                "INSERT OR IGNORE INTO schema_version (version) VALUES (1)",
                [],
            )
            .expect("记版本 1");
            raw.execute(
                "INSERT INTO ip_profile (name, domain, persona) VALUES ('老用户', '技术', '人设')",
                [],
            )
            .expect("插人设");
            let ip_id = raw.last_insert_rowid();
            // **一条老的发布记录**：v1 里 `publish_record` **还没有**
            // `data_cutoff_at` 那一列——升级时它会被加上，
            // 而老行必须**读出来是 NULL**（用户从没填过截止时间）。
            //
            // **为什么必须造它**：上面那几条新迁移测试跑的都是**空库**，
            // 「老行升级后多出一列」这条路径**一次都没被测过**。
            raw.execute(
                "INSERT INTO article (ip_id, title, content_md) VALUES (?1, '老文章', '正文')",
                rusqlite::params![ip_id],
            )
            .expect("插老文章");
            old_article_id = raw.last_insert_rowid();
            raw.execute(
                "INSERT INTO publish_record (article_id, platform, url)
                 VALUES (?1, 'wechat', 'https://example.com/old')",
                rusqlite::params![old_article_id],
            )
            .expect("插老发布记录");
            raw.execute(
                "INSERT INTO material (ip_id, source, title, fingerprint, hot_score, used_count)
                 VALUES (?1, 'rss', '老素材', 'fp-old', 12.5, 3)",
                rusqlite::params![ip_id],
            )
            .expect("插素材");
            // **一条老任务**：故意覆盖三种边界——`message` 非空、
            // `attempt` 为 NULL、`started_at` 为 NULL、`ended_at` 非空。
            //
            // **为什么要造它**：004 是本仓库**第一个会搬数据的迁移**
            // （重建表 + `INSERT ... SELECT`）。而上面两条新迁移测试
            // 跑的都是**空库**——004 在空表上跑，`INSERT ... SELECT`
            // 一行都没搬。于是「搬运语句漏掉一列」「搬运时把 id 弄错了」
            // 「NULL 被搬成空串」这类改动**没有任何测试会红**。
            //
            // `status` 用 `'failed'`（v1 老库的 CHECK 里**还没有**
            // `'cancelled'`）：老数据搬过去之后，状态值仍然是**合法的旧值**。
            raw.execute(
                "INSERT INTO task_run (id, job, status, message, attempt, started_at, ended_at)
                 VALUES (7, 'generate_article', 'failed', '生成已取消', NULL, NULL, '2026-12-01 10:00:00')",
                [],
            )
            .expect("插老任务");
        }

        // 再走正常路径打开：open() 会把没应用的 002 应用上
        let pool = open(&path).expect("打开数据库");
        let conn = conn(&pool).expect("取连接");

        let versions = applied_versions_sorted(&conn).expect("读版本");
        assert_eq!(
            versions,
            expected_versions(),
            "应记录全部已应用的迁移版本"
        );

        // 新增的列必须在**老库**上也加得上（ALTER TABLE 那条路径），
        // 且老行不受影响：新增列有默认值，老行的读出来是 NULL / 0。
        let ip_cols = profile_columns(&conn);
        assert!(
            ip_cols.iter().any(|c| c == "ending_markers"),
            "升级后 ip_profile 表应有 ending_markers 列，实际列: {ip_cols:?}"
        );
        assert!(
            ip_cols.iter().any(|c| c == "banned_whole_word"),
            "升级后 ip_profile 表应有 banned_whole_word 列，实际列: {ip_cols:?}"
        );

        // **只看列名存在是不够的**：迁移若把新列写成
        // `ADD COLUMN ending_markers TEXT NOT NULL DEFAULT 'x'`，
        // 老行会被**灌进一个凭空的值**（用户从没设过的标志词），
        // 而「列存在」这条断言照样绿。
        // 所以要真去读那条老行，看它拿到的是不是「什么都没设」。
        let (old_markers, old_whole_word): (Option<String>, i64) = conn
            .query_row(
                "SELECT ending_markers, banned_whole_word FROM ip_profile WHERE name = '老用户'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("读老用户的新列");
        assert!(
            old_markers.is_none(),
            "老行的 ending_markers 应是 NULL（用户从没设过），实际: {old_markers:?}"
        );
        assert_eq!(
            old_whole_word, 0,
            "老行的 banned_whole_word 应是 0（列的默认值），实际: {old_whole_word}"
        );

        let cols = material_columns(&conn);
        assert!(
            cols.iter().any(|c| c == "published_at"),
            "升级后 material 表应有 published_at 列，实际列: {cols:?}"
        );

        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM material", [], |r| r.get(0))
            .expect("计数");
        assert_eq!(n, 1, "升级不能丢行：老素材这一行必须还在");

        // 只查行数不够：迁移可能改写字段值而不改行数。
        // fingerprint 是去重键（001_init.sql 上有唯一索引 idx_material_ip_fp），
        // 被静默清空会让老素材集体失去去重保护，而行数断言照样是 1。
        // fingerprint 用 Option<String> 读：被改写成 NULL 时 rusqlite 会抛
        // InvalidColumnType，读不到值，断言也就无从谈起。
        let (fp, hs, uc): (Option<String>, Option<f64>, i64) = conn
            .query_row(
                "SELECT fingerprint, hot_score, used_count FROM material WHERE title = '老素材'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .expect("读老素材字段");
        assert_eq!(
            fp.as_deref(),
            Some("fp-old"),
            "升级不能改写老素材的 fingerprint"
        );
        assert_eq!(hs, Some(12.5), "升级不能改写老素材的 hot_score");
        assert_eq!(uc, 3, "升级不能改写老素材的 used_count");

        let published_at: Option<String> = conn
            .query_row(
                "SELECT published_at FROM material WHERE title = '老素材'",
                [],
                |r| r.get(0),
            )
            .expect("读老素材");
        assert!(
            published_at.is_none(),
            "老素材没有原文发布时间，应为 NULL，实际: {published_at:?}"
        );

        // **老发布记录升级后要「多出一列」，且那一列是 NULL**。
        //
        // **只看列名存在是不够的**：迁移若把新列写成
        // `ADD COLUMN data_cutoff_at TEXT NOT NULL DEFAULT 'x'`，
        // 老行会被**灌进一个凭空的值**（用户从没填过的截止时间），
        // 而「列存在」那条断言照样绿。所以要真去读那条老行。
        let pr_cols = publish_record_columns(&conn);
        assert!(
            pr_cols.iter().any(|c| c == "data_cutoff_at"),
            "升级后 publish_record 表应有 data_cutoff_at 列，实际列: {pr_cols:?}"
        );
        let old_cutoff: Option<String> = conn
            .query_row(
                "SELECT data_cutoff_at FROM publish_record WHERE article_id = ?1",
                rusqlite::params![old_article_id],
                |r| r.get(0),
            )
            .expect("读老发布记录的截止时间");
        assert!(
            old_cutoff.is_none(),
            "老发布记录没有填过截止时间，应为 NULL（不能是空串或别的凭空值），实际: {old_cutoff:?}"
        );

        // **老任务也必须原样搬过去**（004 是本仓库**第一个会搬数据的迁移**）。
        //
        // **漏了这段的代价**：将来某个迁移只在**空库**上能跑，测试全绿，
        // 而所有老用户升级即崩（老数据静默丢失或被改写）。
        //
        // **只看行数不够**：搬运语句漏掉一列（比如漏了 `message`）→
        // 老任务的消息静默变 NULL；`id` 漏掉/写错 → 老任务的 id 变了；
        // `started_at` / `ended_at` 的 NULL 被搬成空串 → 界面时间显示错。
        // 所以要**逐列**断言原样（NULL 就是 NULL，不能变成空串）。
        let task_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM task_run", [], |r| r.get(0))
            .expect("统计任务行");
        assert_eq!(task_rows, 1, "升级不能丢任务行：老任务这一行必须还在");

        /// 老任务那一行的七列（逐列比对用）。
        #[derive(Debug)]
        struct OldTaskRow {
            id: i64,
            job: String,
            status: String,
            message: Option<String>,
            attempt: Option<i64>,
            started_at: Option<String>,
            ended_at: Option<String>,
        }

        let row: OldTaskRow = conn
            .query_row(
                "SELECT id, job, status, message, attempt, started_at, ended_at
                 FROM task_run WHERE id = 7",
                [],
                |r| {
                    Ok(OldTaskRow {
                        id: r.get(0)?,
                        job: r.get(1)?,
                        status: r.get(2)?,
                        message: r.get(3)?,
                        attempt: r.get(4)?,
                        started_at: r.get(5)?,
                        ended_at: r.get(6)?,
                    })
                },
            )
            .expect("读老任务");
        assert_eq!(row.id, 7, "升级不能改写老任务的 id");
        assert_eq!(row.job, "generate_article", "升级不能改写老任务的 job");
        assert_eq!(
            row.status, "failed",
            "老任务的状态必须是**合法的旧值**——迁移后的 CHECK 仍要接受它"
        );
        assert_eq!(
            row.message.as_deref(),
            Some("生成已取消"),
            "升级不能把老任务的 message 搬成 NULL"
        );
        assert_eq!(
            row.attempt, None,
            "老任务的 attempt 是 NULL，搬运后必须**仍然是 NULL**（不能变成 0）"
        );
        assert_eq!(
            row.started_at, None,
            "老任务的 started_at 是 NULL，搬运后必须**仍然是 NULL**（不能变成空串）"
        );
        assert_eq!(
            row.ended_at.as_deref(),
            Some("2026-12-01 10:00:00"),
            "升级不能改写老任务的 ended_at"
        );
    }

    /// 已经迁移完成的库，再跑 migrate() 不应取写锁——
    /// 别的连接正持写锁时也应立刻返回 Ok，而不是等满 busy_timeout。
    #[test]
    fn migrate_is_noop_when_already_applied() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("noop.db");
        let pool = open(&path).expect("打开数据库");
        // 另一个连接持住写锁
        let blocker = Connection::open(&path).expect("打开连接");
        blocker
            .execute_batch("BEGIN IMMEDIATE;")
            .expect("持住写锁");
        let start = std::time::Instant::now();
        let conn = conn(&pool).expect("取连接");
        let r = migrate(&conn);
        let elapsed = start.elapsed();
        blocker.execute_batch("ROLLBACK;").expect("释放写锁");
        assert!(r.is_ok(), "已应用完的库再迁移应成功");
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "无待办迁移时不应等写锁，实际耗时 {elapsed:?}"
        );
    }

    /// 递归收集目录下的所有 `.rs` 文件（按路径排序，保证报错顺序稳定）。
    ///
    /// **读目录失败就 panic**：静默跳过会让守卫**悄悄少扫**——
    /// 而 `assert!(scanned > 0)` 只保证「至少扫到一个」，扫到 1 个也算通过。
    fn collect_rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let entries = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("读目录失败 {}: {e}", dir.display()));
        for entry in entries {
            let path = entry
                .unwrap_or_else(|e| panic!("读目录项失败 {}: {e}", dir.display()))
                .path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
                out.push(path);
            }
        }
        out.sort();
    }

    /// 守卫要扫的源文件清单：`domain/**` + `commands/**`（递归）+ `state.rs` + `error.rs`。
    ///
    /// **两条守卫共用同一份清单**：它们守的是**同一类问题**
    /// （英文原文外泄给用户），扫描范围不一样就是自相矛盾——
    /// 一条扫了 `state.rs`、另一条没扫，等于给 `state.rs` 开了个口子。
    ///
    /// **范围里的路径必须存在**：扫描范围**静默缩小**比误报危险得多——
    /// 文件被改名（比如 `error.rs` → `errors.rs`）时，「存在才扫」会让守卫
    /// 悄悄不再扫它，而违规照样溜过去，而且**没有任何症状**。
    fn guarded_source_files(root: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut files = Vec::new();
        for sub in ["domain", "commands"] {
            let dir = root.join(sub);
            assert!(dir.is_dir(), "守卫要扫的目录必须存在: {}", dir.display());
            collect_rs_files(&dir, &mut files);
        }
        for single in ["state.rs", "error.rs"] {
            let f = root.join(single);
            assert!(f.is_file(), "守卫要扫的文件必须存在: {}", f.display());
            files.push(f);
        }
        files.sort();
        files
    }

    /// 逐行剥离注释，只留下「代码部分」。
    ///
    /// 注释里的 `brief_error(` **不算**「用了这个函数」——
    /// 文档注释里提到函数名是常事，把它们当违规会逼着人删注释。
    ///
    /// 处理：行注释 `//`（含 `///` 与 `//!`）、块注释 `/* … */`（可跨行）。
    /// 字符串字面量里的内容**保留**（含 `//` 的 URL 不能被当成行注释）。
    fn strip_comments(src: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut in_block = false;
        for line in src.lines() {
            let mut code = String::new();
            let mut chars = line.chars().peekable();
            let mut in_string = false;
            let mut escaped = false;
            while let Some(c) = chars.next() {
                if in_block {
                    // 块注释里找 `*/` 收尾。
                    if c == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        in_block = false;
                    }
                    continue;
                }
                if in_string {
                    code.push(c);
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        in_string = false;
                    }
                    continue;
                }
                match c {
                    '/' if chars.peek() == Some(&'/') => {
                        // 行注释：这一行剩下的都不要了。
                        break;
                    }
                    '/' if chars.peek() == Some(&'*') => {
                        chars.next();
                        in_block = true;
                    }
                    '"' => {
                        in_string = true;
                        code.push(c);
                    }
                    _ => code.push(c),
                }
            }
            out.push(code);
        }
        out
    }

    /// 标识符字符（字母、数字、下划线）。
    fn is_ident_char(c: char) -> bool {
        c.is_alphanumeric() || c == '_'
    }

    /// 在一行「已剥离注释的代码」里找 `brief_error` 的**调用**。
    ///
    /// 规则：标识符 `brief_error`（前一个字符不是标识符字符）后跟
    /// **可选空白**再跟 `(`。
    ///
    /// - `brief_error(&e)` 与 `brief_error (&e)` 都能抓住；
    /// - `brief_db_error(&e)` **不会**被误伤（它不含子串 `brief_error(`）；
    /// - `x_brief_error(...)` 不会被误伤（那不是同一个标识符）。
    fn find_brief_error_calls(code: &str) -> bool {
        let chars: Vec<char> = code.chars().collect();
        let target: Vec<char> = "brief_error".chars().collect();
        let mut i = 0usize;
        while i + target.len() <= chars.len() {
            if chars[i..i + target.len()] != target[..] {
                i += 1;
                continue;
            }
            if i > 0 && is_ident_char(chars[i - 1]) {
                i += 1;
                continue;
            }
            let mut j = i + target.len();
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && chars[j] == '(' {
                return true;
            }
            i += 1;
        }
        false
    }

    /// 会被守卫盯住的**裸插值变量名**。
    ///
    /// 都是「错误变量」的常见叫法：`e` / `err` / `error` / `cause`。
    /// 已翻好的错误请改名叫 `msg` / `reason`——那些名字不在名单里。
    const BARE_ERROR_VARS: [&str; 4] = ["e", "err", "error", "cause"];

    /// 在一行「已剥离注释的代码」里找裸插值。
    ///
    /// 匹配 `{e}` / `{err}` / `{error}` / `{cause}`，
    /// **以及它们的带格式说明符形态**（`{e:?}` / `{err:?}` / `{err:>10}`）。
    ///
    /// **为什么按名字盯**：用户可见文案里的错误一律应当**先翻成中文**再插值；
    /// 插值时用 `msg` / `reason` 这样的名字，一眼就能看出它已经是文案。
    fn find_bare_error_interpolations(code: &str) -> bool {
        BARE_ERROR_VARS.iter().any(|name| {
            // `{err}` 与 `{err:?}` / `{err:>10}` 都要抓住——
            // 只判 `{err}` 会漏掉最常见的 Debug 写法 `{err:?}`，
            // 而那恰恰是把错误原文（Debug 形态）漏给用户的高发写法。
            code.contains(&format!("{{{name}}}")) || code.contains(&format!("{{{name}:"))
        })
    }

    /// 判据：这一行**就是一个 `mod tests` 声明**。
    ///
    /// **不能用 `contains("mod tests {")`**：字符串字面量里出现 `"mod tests {"`
    /// 时，`contains` 会把那一行当成测试模块的起点，该行之后的**生产代码
    /// 就再也不会被扫到**——守卫会**静默地**少扫半个文件。
    ///
    /// **残留风险（说明白，不夸大）**：本判据只认**单行**的 `mod tests` 声明；
    /// 跨行的 raw string 里若正好有一行长得像声明，守卫会少扫那一段——
    /// 那种写法在生产代码里不该出现。
    fn is_test_module_start(line: &str) -> bool {
        let mut t = line.trim();
        // 跳过行首的属性：`#[cfg(test)]`。
        while t.starts_with("#[") {
            let Some(end) = t.find(']') else { break };
            t = t[end + 1..].trim();
        }
        // 跳过可见性：`pub` / `pub(crate)`。
        for prefix in ["pub(crate)", "pub"] {
            if let Some(rest) = t.strip_prefix(prefix) {
                t = rest.trim_start();
                break;
            }
        }
        let Some(rest) = t.strip_prefix("mod") else {
            return false;
        };
        let Some(rest) = rest.trim_start().strip_prefix("tests") else {
            return false;
        };
        // `mod tests` 后面只允许空白 + `{`。
        rest.trim_start().starts_with('{')
    }

    /// 掐掉文件里的**测试模块**（从第一个 `mod tests {` 开始的后半截）。
    ///
    /// **为什么**：仓库里大量 `{err}` 出现在**测试的断言消息**里
    /// （`assert!(err.contains("名称"), "实际: {err}")`）——
    /// 那是断言失败时的说明，**不是用户可见文案**。
    /// 判成违规就成了误报；误报一多，守卫会被稀释，最后谁都不看它。
    ///
    /// **保持行号不变**：截断点之后的行**内容清空**、行号照旧，
    /// 这样报出来的行号仍然对得上。
    ///
    /// **定位必须按代码骨架**（[`code_skeleton`]）：
    /// **注释**与**字符串**里出现的 `mod tests {` **不是**声明——
    /// 拿它当起点，就等于把**后面真正的生产代码**静默地排除在扫描之外，
    /// 而守卫**照样绿**，**没有任何症状**。
    ///
    /// - **注释**：[`strip_comments`] 已经剥掉了，所以注释里的那处
    ///   本来就到不了这里；
    /// - **字符串**：`strip_comments` 会**保留**字符串内容
    ///   （`{err}` 就住在字符串里，抹掉就抓不到裸插值了），
    ///   所以**多行原始字符串**（`r#"…"#`）里顶格写的 `mod tests {`
    ///   会被当成声明——**这正是要堵的洞**。
    ///
    /// **与 [`test_module_is_last_item`] 共用同一套定位**：一个判
    /// 「测试模块在哪儿结束」，一个判「从哪儿开始清空」；
    /// 两处若用不同逻辑，守卫就成了摆设。
    ///
    /// **今天行为完全不变**：受扫的 17 个文件里，真声明**之前**
    /// 没有任何一处「注释/字符串里的 `mod tests`」，
    /// 骨架定位与原始行定位找到的是**同一个位置**。
    /// 它拦的是**将来**。
    fn strip_test_module(src: &str) -> Vec<String> {
        let mut out = strip_comments(src);
        let skeleton = code_skeleton(src);
        let cut = skeleton
            .iter()
            .position(|l| is_test_module_start(l))
            .unwrap_or(out.len());
        for l in out.iter_mut().skip(cut) {
            l.clear();
        }
        out
    }

    /// 把跳过的区域（注释、字符串）里的**换行补回**输出。
    ///
    /// **为什么必须补**：跳过一整块多行注释或原始字符串时，
    /// 那些换行若不补回去，输出就比源文件**少了几行**——
    /// 行号会与源文件错位，守卫报出来的行号就指错了地方。
    fn keep_newlines(out: &mut String, b: &[char], from: usize, to: usize) {
        for k in &b[from.min(b.len())..to.min(b.len())] {
            if *k == '\n' {
                out.push('\n');
            }
        }
    }

    /// 清空**注释**与**字符串/字符字面量**，只留下代码骨架。
    ///
    /// **为什么要连字符串一起清空**：算嵌套深度时，字符串里的花括号
    /// （`"{"`）不该被当成代码块。`domain/collector.rs` 的测试里就有
    /// **多行原始字符串**（`r#"…"#`），只处理普通字符串是不够的。
    ///
    /// **行数与源文件一致**（逐行产出），行号因此对得上。
    ///
    /// **按 [`str::lines`] 的口径切分**（`\r\n` 也算一个换行、末尾的换行
    /// 不额外产出一行）——这样骨架的第 i 行就**正好**是源文件的第 i 行，
    /// 可以直接拿行号去索引别的按行处理的列表。
    ///
    /// **这条「行数一致」不是自然成立的**，是各处**逐个补换行**换来的：
    /// 块注释（`keep_newlines`）、原始字符串（`keep_newlines`）、
    /// 以及**普通字符串的 `\` 续行**（[`skip_escape`]）。
    /// 少补一处，骨架就比源文件少 N 行——
    /// [`strip_test_module`] 用骨架算出的截断点去索引**另一个**列表，
    /// 截断点就会**前移 N 行**，紧邻测试模块的那几行生产代码
    /// **根本没进扫描窗口**，守卫**照样绿**。
    fn code_skeleton(src: &str) -> Vec<String> {
        let b: Vec<char> = src.chars().collect();
        let mut out = String::new();
        let mut i = 0usize;
        while i < b.len() {
            let c = b[i];
            // **行注释**：到行尾为止（换行本身留给下一轮）。
            if c == '/' && i + 1 < b.len() && b[i + 1] == '/' {
                while i < b.len() && b[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            // **块注释**：可跨行，里面的换行要补回去。
            if c == '/' && i + 1 < b.len() && b[i + 1] == '*' {
                let start = i;
                i += 2;
                while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                    i += 1;
                }
                let end = (i + 2).min(b.len());
                keep_newlines(&mut out, &b, start, end);
                i = end;
                continue;
            }
            // **原始字符串**：`r"…"` / `r#"…"#` / `r##"…"##`。
            // 结束符是 `"` 后面跟**同样多个** `#`。
            if c == 'r' && (i == 0 || !is_ident_char(b[i - 1])) {
                let mut j = i + 1;
                let mut hashes = 0usize;
                while j < b.len() && b[j] == '#' {
                    hashes += 1;
                    j += 1;
                }
                if j < b.len() && b[j] == '"' {
                    let start = i;
                    let mut k = j + 1;
                    let mut end: Option<usize> = None;
                    while k < b.len() {
                        if b[k] == '"' {
                            let mut h = 0usize;
                            while h < hashes && k + 1 + h < b.len() && b[k + 1 + h] == '#' {
                                h += 1;
                            }
                            if h == hashes {
                                end = Some(k + 1 + hashes);
                                break;
                            }
                        }
                        k += 1;
                    }
                    // 没找到结束符就吞到文件尾（文件本身是坏的）。
                    let end = end.unwrap_or(b.len());
                    keep_newlines(&mut out, &b, start, end);
                    i = end;
                    continue;
                }
            }
            // **普通字符串**：Rust 的字符串可以用 `\` 续行（跨两行）。
            if c == '"' {
                i += 1;
                while i < b.len() {
                    if b[i] == '\\' {
                        i = skip_escape(&b, i, &mut out);
                        continue;
                    }
                    if b[i] == '"' {
                        i += 1;
                        break;
                    }
                    if b[i] == '\n' {
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            // **字符字面量** `'x'` / `'\n'`；**生命周期 `'a` 不算字面量**
            // （`'a` 后面跟的是标识符或 `>`，不是引号）。
            if c == '\'' {
                let is_escape = i + 1 < b.len() && b[i + 1] == '\\';
                let is_quoted = i + 2 < b.len() && b[i + 2] == '\'';
                if is_escape || is_quoted {
                    i += 1;
                    while i < b.len() {
                        if b[i] == '\\' {
                            i = skip_escape(&b, i, &mut out);
                            continue;
                        }
                        if b[i] == '\'' {
                            i += 1;
                            break;
                        }
                        i += 1;
                    }
                    continue;
                }
            }
            out.push(c);
            i += 1;
        }
        out.lines().map(|s| s.to_string()).collect()
    }

    /// 跳过字符串/字符字面量里的**一段转义**，返回**新的下标**。
    ///
    /// **为什么要把被转义的换行补回去**：Rust 的普通字符串可以用 `\` 续行
    /// （`"abc\` + 换行 + `def"` 是**一个**字符串、**占两行**）。
    /// 转义把那个换行**吃掉**了——不补回去，骨架就比源文件**少一行**，
    /// 而 [`strip_test_module`] 的截断点是**按骨架的行号**算的、
    /// 却拿去索引 [`strip_comments`] 的输出（行数与骨架**不一定**相等），
    /// 截断点就会**落错行**，守卫**静默少扫**生产代码。
    ///
    /// `\r\n` 只算**一个**换行（与 [`str::lines`] 的口径一致）。
    fn skip_escape(b: &[char], i: usize, out: &mut String) -> usize {
        let mut j = i + 1; // 跳过反斜杠
        if j >= b.len() {
            return j;
        }
        match b[j] {
            '\r' => {
                j += 1;
                if j < b.len() && b[j] == '\n' {
                    j += 1;
                }
                out.push('\n');
            }
            '\n' => {
                j += 1;
                out.push('\n');
            }
            _ => {
                j += 1;
            }
        }
        j
    }

    /// 一行**代码骨架**里 `{` 与 `}` 的净个数。
    ///
    /// **前提**：传进来的必须是 [`code_skeleton`] 的产物——
    /// 字符串里的花括号已经被清空了，直接数原文件会算错。
    fn brace_delta(code: &str) -> i32 {
        let mut d = 0i32;
        for c in code.chars() {
            if c == '{' {
                d += 1;
            } else if c == '}' {
                d -= 1;
            }
        }
        d
    }

    /// 判据：`mod tests` 必须是文件里的**最后一个 item**。
    ///
    /// **为什么要有这条**：[`strip_test_module`] 从**第一个** `mod tests`
    /// 声明起把后面**全部**清空——于是写在测试模块**后面**的生产代码
    /// 会被**静默地**排除在守卫的扫描范围之外，而守卫**照样绿**，
    /// **没有任何症状**。
    ///
    /// 判法：从 `mod tests` 那行起算**嵌套深度**（字符串里的花括号不算），
    /// 这个 item 结束（深度回到 0）的那一行必须是文件的**最后一行非空代码**。
    ///
    /// **传进来的必须是 [`code_skeleton`] 的产物**：只有抹掉注释与字符串
    /// 之后，「字符串里有个 `}`」才不会把测试模块的**结尾**算到错的地方。
    fn test_module_is_last_item(skeleton: &[String]) -> bool {
        let Some(cut) = skeleton.iter().position(|l| is_test_module_start(l)) else {
            // 文件里没有测试模块 → 没有可逃逸的东西。
            return true;
        };
        let mut depth = 0i32;
        let mut closed_at: Option<usize> = None;
        for (i, line) in skeleton.iter().enumerate().skip(cut) {
            depth += brace_delta(line);
            // 深度回到 0 = 这个 item 结束了（`cut` 那行自己不会让深度为 0）。
            if i > cut && depth == 0 {
                closed_at = Some(i);
                break;
            }
        }
        let Some(closed) = closed_at else {
            // 没闭合：文件本身坏了，判成「不满足」，让守卫去报。
            return false;
        };
        // `mod tests` 之后不许再有代码行。
        skeleton[closed + 1..].iter().all(|l| l.trim().is_empty())
    }

    /// domain 层与命令层都不得再直接用 `brief_error`——那会把 SQLite 英文原文漏给用户。
    ///
    /// **扫描范围**：`src/domain/**` 与 `src/commands/**`（**递归**）
    /// + `src/state.rs` + `src/error.rs`（见 [`guarded_source_files`]）。
    ///
    /// **范围里的路径必须存在**（见 [`guarded_source_files`]）：扫描范围
    /// **静默缩小**比误报危险得多——文件被改名时，「存在才扫」会让守卫
    /// 悄悄不再扫它，而违规照样溜过去，而且**没有任何症状**。
    ///
    /// **匹配**：标识符 `brief_error` + 可选空白 + `(`。
    /// **注释不算违规**：文档注释里提到函数名是常事。
    #[test]
    fn domain_layer_does_not_use_raw_sqlite_error_text() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders: Vec<String> = Vec::new();
        let mut scanned = 0usize;
        let files = guarded_source_files(&root);
        for path in files {
            scanned += 1;
            let src = std::fs::read_to_string(&path).expect("读源文件");
            let lines: Vec<&str> = src.lines().collect();
            // **只扫生产代码**：测试模块里的调用不算违规。
            let code_lines = strip_test_module(&src);
            for (i, code) in code_lines.iter().enumerate() {
                if find_brief_error_calls(code) {
                    offenders.push(format!(
                        "{}:{}: {}",
                        path.display(),
                        i + 1,
                        lines.get(i).copied().unwrap_or("").trim()
                    ));
                }
            }
        }
        assert!(scanned > 0, "守卫本身失效：一个源文件都没扫到");
        assert!(
            offenders.is_empty(),
            "domain 层、命令层、state.rs 与 error.rs 不得直接用 brief_error（会把 SQLite 英文原文漏给用户），\
             应改用 brief_db_error。违规处:\n{}",
            offenders.join("\n")
        );

        // **不得误报**：`brief_db_error(` 不含子串 `brief_error(`，不能被当成违规。
        // 拿 `domain/material.rs` 显式钉住：它满篇都是 `brief_db_error(`。
        let material = root.join("domain/material.rs");
        assert!(material.is_file(), "domain/material.rs 应存在");
        let src = std::fs::read_to_string(&material).expect("读 material.rs");
        assert!(
            src.contains("brief_db_error("),
            "material.rs 里应有 brief_db_error 调用，否则下面这条断言没有意义"
        );
        let hits: Vec<usize> = strip_comments(&src)
            .iter()
            .enumerate()
            .filter(|(_, c)| find_brief_error_calls(c))
            .map(|(i, _)| i + 1)
            .collect();
        assert!(
            hits.is_empty(),
            "domain/material.rs 只用 brief_db_error，不该被判成违规，行: {hits:?}"
        );
    }

    /// **`domain/**`、`commands/**`、`state.rs` 与 `error.rs` 里不许裸插值错误变量。**
    ///
    /// 名单见 [`BARE_ERROR_VARS`]：`e` / `err` / `error` / `cause`。
    /// `{e}` 是「我忘了把这个错误翻译成中文」的签名：
    /// - `e` 若是 `rusqlite::Error` → SQLite 英文原文漏给用户；
    /// - `e` 若是 `JoinError` → tokio 的英文原文漏给用户；
    /// - `e` 已经是中文 `String` → 本身没问题，但**改名**（`msg` / `reason`）
    ///   就能一眼看出它是文案而不是原始错误。
    ///
    /// `{e:?}` / `{err:?}` 这种**带格式说明符**的写法同样算裸插值——
    /// Debug 形态的错误原文比 Display 更长，漏给用户的风险更大。
    ///
    /// 所以规则很简单：**插值时用有语义的名字，不许用裸 `{e}`**。
    /// 上一条守卫只查 `brief_error(` 这个标识符，看不见裸插值——
    /// 这条把那个洞补上。
    ///
    /// **只扫生产代码**：测试模块里的断言消息（`"实际: {err}"`）不是用户可见文案，
    /// 判成违规就是误报（见 [`strip_test_module`]）。
    #[test]
    fn domain_and_command_layers_do_not_interpolate_bare_error_variables() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders: Vec<String> = Vec::new();
        let mut scanned = 0usize;
        let files = guarded_source_files(&root);
        for path in files {
            scanned += 1;
            let src = std::fs::read_to_string(&path).expect("读源文件");
            let lines: Vec<&str> = src.lines().collect();
            // **只扫生产代码**：测试模块里的断言消息不算违规。
            let code_lines = strip_test_module(&src);
            for (i, code) in code_lines.iter().enumerate() {
                if find_bare_error_interpolations(code) {
                    offenders.push(format!(
                        "{}:{}: {}",
                        path.display(),
                        i + 1,
                        lines.get(i).copied().unwrap_or("").trim()
                    ));
                }
            }
        }
        assert!(scanned > 0, "守卫本身失效：一个源文件都没扫到");
        assert!(
            offenders.is_empty(),
            "domain 层、命令层、state.rs 与 error.rs 不许裸插值 {{e}} / {{err}} / {{error}} / {{cause}}: \
             里面的错误多半还没翻译成中文（SQLite / tokio 的英文原文会漏给用户）。\
             已经翻好的错误请改名成 msg / reason 再插值。违规处:\n{}",
            offenders.join("\n")
        );

        // **守卫自身的正确性**：注释里的 `{e}` 不算违规，代码里的必须抓住。
        //
        // `domain/ip_profile.rs` 的文档注释里就写着 `{e}`（那是在说明
        // 上一条守卫的盲区），扫它必须零违规——否则这条守卫会对着
        // 自己的说明文档报错，等于逼着人删注释。
        let ip_profile = root.join("domain/ip_profile.rs");
        assert!(ip_profile.is_file(), "domain/ip_profile.rs 应存在");
        let src = std::fs::read_to_string(&ip_profile).expect("读 ip_profile.rs");
        assert!(
            src.contains("{e}"),
            "ip_profile.rs 里应有 {{e}}（在注释里），否则下面这条断言没有意义"
        );
        let hits: Vec<usize> = strip_comments(&src)
            .iter()
            .enumerate()
            .filter(|(_, c)| c.contains("{e}"))
            .map(|(i, _)| i + 1)
            .collect();
        assert!(
            hits.is_empty(),
            "注释里的 {{e}} 不该被判违规（说明注释确实被剥掉了），行: {hits:?}"
        );

        // 代码里的 `{e}` 必须被抓住——用一段合成样本证明。
        let synthetic = r#"
fn f(e: &str) -> String {
    format!("失败: {e}")
}
"#;
        let codes = strip_comments(synthetic);
        assert!(
            codes.iter().any(|c| c.contains("{e}")),
            "代码里的裸插值必须被抓住：{codes:?}"
        );

        // 变量名集合扩到 err / error / cause 之后，这三个也必须被抓住。
        for name in ["err", "error", "cause"] {
            let sample = format!("fn f({name}: &str) -> String {{ format!(\"失败: {{{name}}}\") }}");
            let codes = strip_comments(&sample);
            assert!(
                codes.iter().any(|c| find_bare_error_interpolations(c)),
                "代码里的裸插值 {{{name}}} 必须被抓住"
            );
        }

        // **带格式说明符的形态同样算裸插值**：`{err:?}` 是最常见的违规写法
        // （Debug 形态的错误原文比 Display 更长，更容易把英文糊到用户脸上）。
        // 只判 `{err}` 会漏掉它——所以这一段是必须的。
        for sample in [
            r#"fn f(err: &str) -> String { format!("失败: {err:?}") }"#,
            r#"fn f(e: &str) -> String { format!("失败: {e:?}") }"#,
            r#"fn f(err: &str) -> String { format!("失败: {err:>10}") }"#,
        ] {
            let codes = strip_comments(sample);
            assert!(
                codes.iter().any(|c| find_bare_error_interpolations(c)),
                "带格式说明符的裸插值必须被抓住: {sample}"
            );
        }

        // **测试模块里的 `{err}` 不算违规**——那是断言消息，不是用户可见文案。
        let in_tests = r#"
fn production() -> i32 { 1 }
#[cfg(test)]
mod tests {
    #[test]
    fn t() {
        let err = "x";
        assert!(err.contains("a"), "实际: {err}");
    }
}
"#;
        let codes = strip_test_module(in_tests);
        assert!(
            !codes.iter().any(|c| find_bare_error_interpolations(c)),
            "测试模块里的断言消息不该被判违规"
        );

        // 反过来：写在 `mod tests {` **之前**的 `{err}` 必须被抓住。
        let in_production = r#"
fn production(err: &str) -> String {
    format!("失败: {err}")
}
#[cfg(test)]
mod tests {
}
"#;
        let codes = strip_test_module(in_production);
        assert!(
            codes.iter().any(|c| find_bare_error_interpolations(c)),
            "生产代码里的裸插值必须被抓住"
        );

        // 字符串字面量里的 "mod tests {" **不得**被当成测试模块的起点——
        // 否则它之后的生产代码就再也不会被扫到（守卫静默地少扫半个文件）。
        let literal_trap = r#"
fn trap() {
    let s = "mod tests {";
    let _ = s;
}
fn production(err: &str) -> String {
    format!("失败: {err}")
}
"#;
        let codes = strip_test_module(literal_trap);
        assert!(
            codes.iter().any(|c| find_bare_error_interpolations(c)),
            "字符串里的 \"mod tests {{\" 不该把后面的生产代码截断掉"
        );

        // 真正的 `mod tests` 声明（各种写法）都要被认出来。
        for decl in [
            "mod tests {",
            "mod tests{",
            "pub mod tests {",
            "pub(crate) mod tests {",
            "#[cfg(test)] mod tests {",
        ] {
            assert!(
                is_test_module_start(decl),
                "这条声明应被认成测试模块起点: {decl}"
            );
        }

        // 反例：不该被认成起点。
        for decl in [
            "let s = \"mod tests {\";",
            "mod testing {",
            "mod tests_extra {",
        ] {
            assert!(
                !is_test_module_start(decl),
                "不该被认成测试模块起点: {decl}"
            );
        }
    }

    /// **定位必须按代码骨架，不能按原始行**。
    ///
    /// **为什么这条独立于上一条**：上一条守的是「单行**字符串字面量**」，
    /// 靠 [`strip_comments`] 保留字符串内容就能绕开；
    /// 而**多行原始字符串**（`r#"…"#`）里顶格写的 `mod tests {`
    /// ——[`strip_comments`] 只认普通字符串，**不认原始字符串**，
    /// 那行会**原样留在**输出里。
    /// 若定位改成「拿原始行去匹配」，守卫就会从那行开始清空，
    /// **中间那段生产代码从此再也扫不到**——
    /// 而且守卫**照样绿**，**没有任何症状**（静默少扫半个文件）。
    ///
    /// **今天行为不变**：受扫的 17 个文件里，真声明之前没有任何一处
    /// 注释/字符串里的 `mod tests`。这条拦的是**将来**。
    #[test]
    fn the_test_module_is_located_by_code_skeleton_not_by_raw_lines() {
        // 原始字符串里顶格的 `mod tests {` **不是**声明；
        // 它与真正的测试模块之间，还夹着一段**生产代码**。
        let source = r##"
const SNIPPET: &str = r#"
mod tests {
    fn never_scanned() {}
"#;

fn production(err: &str) -> String {
    format!("失败: {err}")
}

#[cfg(test)]
mod tests {
}
"##;
        let codes = strip_test_module(source);
        assert!(
            codes.iter().any(|c| find_bare_error_interpolations(c)),
            "原始字符串里的 \"mod tests {{\" 不该把它后面的生产代码截断掉：{codes:?}"
        );
    }

    /// **骨架的行数必须与源文件一致**。
    ///
    /// **为什么这是硬要求**：[`strip_test_module`] 的截断点是
    /// **按骨架的行号**算出来的，却拿去索引 [`strip_comments`] 的输出。
    /// 两者行数一旦不等，截断点就**落错行**——
    /// 紧邻测试模块的那几行生产代码**根本没进扫描窗口**，
    /// 而守卫**照样绿**，**没有任何症状**。
    ///
    /// **曾经的漏检形态**：普通字符串用 `\` 续行
    /// （`"abc\` + 换行 + `def"` 是**一个**字符串、**占两行**）。
    /// 转义把那个换行吃掉，骨架就比源文件**少一行**；
    /// 续行越多，截断点前移得越多——三处续行时，
    /// 生产代码里的裸插值**完全漏检**。
    #[test]
    fn the_skeleton_keeps_the_line_count_when_a_string_uses_a_line_continuation() {
        let src = "fn a() {\n    let s0 = \"abc\\\n    def\";\n    let s1 = \"abc\\\n    def\";\n    let s2 = \"abc\\\n    def\";\n}\nfn production(err: &str) -> String {\n    format!(\"失败: {err}\")\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert!(true); }\n}\n";
        let source_lines = src.lines().count();
        assert_eq!(
            code_skeleton(src).len(),
            source_lines,
            "骨架的行数必须与源文件一致"
        );
        assert_eq!(
            strip_comments(src).len(),
            source_lines,
            "strip_comments 的行数必须与源文件一致"
        );
        // 裸插值在源文件第 10 行；截断点必须落在**真的** `mod tests`（第 13 行）上。
        let codes = strip_test_module(src);
        let found: Vec<usize> = codes
            .iter()
            .enumerate()
            .filter(|(_, c)| find_bare_error_interpolations(c))
            .map(|(i, _)| i + 1)
            .collect();
        assert_eq!(
            found,
            vec![10],
            "续行字符串不该让守卫漏检紧邻测试模块的生产代码，行号也不能偏：{found:?}"
        );
    }

    /// **守卫本身的正确性**：注释里的 `brief_error(` 不算违规，
    /// 代码里的（哪怕 `brief_error (` 中间有空格）必须抓住。
    ///
    /// 这条守的是「扫描器本身」——扫描器写错了，上面那条守卫就形同虚设：
    /// 匹配太松会满屏误报（大家会习惯性忽略它），
    /// 匹配太紧会漏掉真正的违规。
    #[test]
    fn guard_scanner_distinguishes_code_from_comments() {
        // 应抓住：真实调用。
        assert!(
            find_brief_error_calls("let s = brief_error(&e);"),
            "直接调用应被抓住"
        );
        assert!(
            find_brief_error_calls("let s = brief_error (&e);"),
            "括号前有空格也应被抓住"
        );
        assert!(
            find_brief_error_calls("let s = brief_error\t(&e);"),
            "括号前有制表符也应被抓住"
        );
        // 不该抓住：另一个函数名。
        assert!(
            !find_brief_error_calls("let s = brief_db_error(&e);"),
            "brief_db_error 不该被误判"
        );
        assert!(
            !find_brief_error_calls("let s = my_brief_error(&e);"),
            "另一个标识符不该被误判"
        );
        // `brief_http_error(` 不该被当成 `brief_error(` 误伤——
        // 那是 infra/http.rs 的**中文**错误映射（改名就是为了区分两者）。
        assert!(
            !find_brief_error_calls("let s = brief_http_error(&e);"),
            "brief_http_error 不该被误判"
        );
        // 不该抓住：注释里的。
        let commented = "\
// brief_error(&e)
/// brief_error(&e)
fn f() {}
/* brief_error(&e) */
";
        for (i, code) in strip_comments(commented).iter().enumerate() {
            assert!(
                !find_brief_error_calls(code),
                "第 {} 行是注释，不该被判违规：{}",
                i + 1,
                code
            );
        }
        // 跨行块注释：中间那行也要被剥掉。
        let spanning = "\
/* 开头
   brief_error(&e)
   结尾 */
let x = 1;
";
        let codes = strip_comments(spanning);
        assert!(
            !codes.iter().any(|c| find_brief_error_calls(c)),
            "跨行块注释里的调用不该被判违规：{codes:?}"
        );
        // 字符串字面量里的 `//` 不能被当成行注释。
        let url = "let u = \"https://example.com/feed.xml\"; brief_error(&e);";
        let codes = strip_comments(url);
        assert!(
            codes[0].contains("brief_error"),
            "字符串里的 // 不该截断这一行：{}",
            codes[0]
        );
    }

    /// `brief_db_error` 必须把各类 SQLite 错误映射成**中文**文案。
    ///
    /// 这条守的是「错误码 → 文案」的映射表本身：映射写错（例如把外键违规
    /// 说成「数据库操作失败」）时，用户看到的解释会误导他。
    #[test]
    fn brief_db_error_maps_sqlite_errors_to_chinese() {
        use rusqlite::ffi::ErrorCode;

        let cases: Vec<(rusqlite::Error, &str)> = vec![
            // 外键违规
            (
                rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY),
                    None,
                ),
                "引用的数据不存在或已被删除",
            ),
            // 唯一约束
            (
                rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE),
                    None,
                ),
                "数据已存在（重复）",
            ),
            // 非空约束
            (
                rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT_NOTNULL),
                    None,
                ),
                "必填项为空",
            ),
            // CHECK 约束
            (
                rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT_CHECK),
                    None,
                ),
                "数据不符合约束要求",
            ),
            // 数据库忙（用**主**错误码判断）
            (
                rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                    None,
                ),
                "数据库正忙，请稍后重试",
            ),
            // 库文件打不开（路径不可写 / 被占用）
            (
                rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
                    None,
                ),
                "数据库文件打不开（路径不可写或被占用）",
            ),
            // 查无此行
            (rusqlite::Error::QueryReturnedNoRows, "记录不存在"),
        ];
        for (err, expected) in cases {
            let msg = brief_db_error(&err);
            assert_eq!(msg, expected, "错误映射不对：{err}");
        }
        // 未覆盖的错误 → 通用文案，且**不得**含英文原文。
        let other = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
            Some("no such table: xyz".to_string()),
        );
        assert_eq!(brief_db_error(&other), "数据库操作失败");
        assert!(
            !brief_db_error(&other).contains("no such table"),
            "英文原文不许外泄"
        );
        // 主错误码必须是 BUSY 时，即使扩展码是 517 之类也要判成「数据库正忙」。
        let busy_ext = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY_SNAPSHOT),
            None,
        );
        assert_eq!(
            busy_ext.sqlite_error_code(),
            Some(ErrorCode::DatabaseBusy),
            "扩展码应折回主码 Busy"
        );
        assert_eq!(brief_db_error(&busy_ext), "数据库正忙，请稍后重试");
    }

    /// `brief_pool_error` 必须给出中文文案，不许把 r2d2 的英文原文漏出去。
    #[test]
    fn brief_pool_error_is_chinese() {
        // r2d2 的 `Error` 字段是私有的，构造不出来——只能造一个**真的超时**出来：
        // 建一个只有 1 条连接、超时 50ms 的池，把那条连接占住，再 `get()`。
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("pool.db");
        let manager = SqliteConnectionManager::file(&path);
        // 用 `build_unchecked` 而不是 `build`：`build` 会拿**同一个** 50ms 超时去
        // 等首条连接建立，机器负载高时就会在建池这一步直接 panic（假失败）。
        // `build_unchecked` 不等连接建立，所以建池这一步不可能超时。
        // `connection_timeout` 仍是 50ms——这正是下面 `get()` 故意要的超时。
        let pool = Pool::builder()
            .max_size(1)
            .connection_timeout(Duration::from_millis(50))
            .build_unchecked(manager);
        // 预热：连接还在后台建立中，先用宽松超时把那条连接取出来占住。
        let held = pool.get_timeout(Duration::from_secs(5)).expect("预热取连接");
        let err = pool.get().expect_err("连接被占满，应超时");
        let msg = brief_pool_error(&err);
        assert_eq!(msg, "数据库连接忙，请稍后重试");
        assert!(!msg.contains("timed out"), "英文原文不许外泄：{msg}");
        drop(held);
    }

    /// **`mod tests` 必须是受扫文件里的最后一个 item。**
    ///
    /// [`strip_test_module`] 从**第一个** `mod tests` 声明起把后面**全部**清空。
    /// 将来谁在测试模块**后面**追加一个生产函数，那段代码就会**静默地**
    /// 逃出守卫的扫描范围——而守卫**照样绿**，**没有任何症状**。
    ///
    /// 这条断言把那个逃逸口**当场堵死**：追加生产代码 → 这里立刻红。
    ///
    /// **这是一条前瞻性约束**：当前**受扫的每个文件都满足它**（逐个核过，
    /// 17 个文件、11 个带 `mod tests` 的都过），所以它**今天不会红**——
    /// 它拦的是**将来**在 `mod tests` 之后追加生产代码的情况。
    /// **别因为「它一直绿」就以为它没用**：它正是在**第一次**有人
    /// 写出那种代码时才亮的那盏红灯。
    ///
    /// **它是怎么判的**：先把文件清成**代码骨架**（抹掉注释、字符串、
    /// 字符字面量——见 [`code_skeleton`]），再算括号嵌套深度，
    /// 于是「字符串里有个 `}`」不会把测试模块的**结尾**算错位置。
    /// 配套的正反样例见
    /// [`the_lexer_ignores_braces_inside_comments_and_strings`]。
    #[test]
    fn test_module_must_be_the_last_item_in_every_guarded_file() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let files = guarded_source_files(&root);
        assert!(!files.is_empty(), "守卫本身失效：一个源文件都没扫到");
        let mut offenders: Vec<String> = Vec::new();
        for path in &files {
            let src = std::fs::read_to_string(path).expect("读源文件");
            if !test_module_is_last_item(&code_skeleton(&src)) {
                offenders.push(format!("{}", path.display()));
            }
        }
        assert!(
            offenders.is_empty(),
            "受扫文件里 `mod tests` 必须是最后一个 item：\
             写在它后面的生产代码会被静态守卫**静默地**排除在扫描范围之外\
             （守卫照样绿，没有任何症状）。违规文件:\n{}",
            offenders.join("\n")
        );
    }

    /// **守卫自身的正确性**：上面那条断言要**真的能红**。
    ///
    /// 合成样本：把一个生产函数写在 `mod tests` **后面** → 必须判成「不满足」。
    /// 不然那条断言就是「同义反复」——改坏了也看不出来。
    #[test]
    fn the_last_item_guard_detects_production_code_after_the_test_module() {
        let good = r#"
fn production() -> i32 { 1 }
#[cfg(test)]
mod tests {
    #[test]
    fn t() { assert!(true); }
}
"#;
        assert!(
            test_module_is_last_item(&code_skeleton(good)),
            "生产代码在测试模块**之前**时应判成满足"
        );

        let bad = r#"
fn production() -> i32 { 1 }
#[cfg(test)]
mod tests {
    #[test]
    fn t() { assert!(true); }
}
fn after_tests() -> i32 { 2 }
"#;
        assert!(
            !test_module_is_last_item(&code_skeleton(bad)),
            "测试模块**后面**有生产代码时应判成不满足"
        );

        // **原始字符串里的花括号不该被当成代码块**——
        // `domain/collector.rs` 的测试里就有多行原始字符串。
        let raw = r##"
fn production() -> i32 { 1 }
#[cfg(test)]
mod tests {
    const SAMPLE: &str = r#"{"a": 1}"#;
    #[test]
    fn t() { assert!(true); }
}
"##;
        assert!(
            test_module_is_last_item(&code_skeleton(raw)),
            "原始字符串里的花括号不该影响嵌套深度"
        );

        // **字符字面量**同理：`'{'` 不该被当成代码块。
        let ch = r#"
fn production() -> i32 { 1 }
#[cfg(test)]
mod tests {
    #[test]
    fn t() { assert_eq!('}', '}'); }
}
"#;
        assert!(
            test_module_is_last_item(&code_skeleton(ch)),
            "字符字面量里的花括号不该影响嵌套深度"
        );
    }

    /// **词法器自检**：注释与字符串里的花括号**不该**被当成代码块。
    ///
    /// 这些正是「朴素实现」（直接数原文件里的 `{}`）会被骗过的情况：
    /// 注释里出现 `}`、字符串里出现 `}`、转义引号后面的 `}`。
    /// 一旦算错测试模块的**结尾**位置，守卫就会把测试模块**后面**的
    /// 代码误判成「生产代码」——**误报**。
    ///
    /// 顺带钉住**不误报**的几类文件：`mod tests` 之前有**嵌套模块**、
    /// 有**宏**、有 `#[cfg(test)]` 标注的模块；以及**注释/字符串里
    /// 提到 `mod tests`**（那不是真的测试模块，不该被当成起点）。
    #[test]
    fn the_lexer_ignores_braces_inside_comments_and_strings() {
        // **块注释**里的花括号。
        let block_comment = r#"
fn production() -> i32 { 1 }
/* 这里有个 }，还有个 { */
#[cfg(test)]
mod tests {
    /* 测试里也有 } */
    #[test]
    fn t() { assert!(true); }
}
"#;
        assert!(
            test_module_is_last_item(&code_skeleton(block_comment)),
            "块注释里的花括号不该影响嵌套深度"
        );

        // **行注释**里的花括号。
        let line_comment = r#"
fn production() -> i32 { 1 }
// 行注释里有个 }
#[cfg(test)]
mod tests {
    // 也有 }
    #[test]
    fn t() { assert!(true); }
}
"#;
        assert!(
            test_module_is_last_item(&code_skeleton(line_comment)),
            "行注释里的花括号不该影响嵌套深度"
        );

        // **普通字符串**里的花括号，含**转义引号**后面的那个。
        let plain_string = r#"
fn production() -> i32 { 1 }
#[cfg(test)]
mod tests {
    const S: &str = "}";
    const T: &str = "a \" } b";
    #[test]
    fn t() { assert!(true); }
}
"#;
        assert!(
            test_module_is_last_item(&code_skeleton(plain_string)),
            "字符串里的花括号不该影响嵌套深度"
        );

        // **不误报**：`mod tests` 之前有**嵌套模块**。
        let nested_before = r#"
mod outer {
    pub mod inner {
        pub fn f() -> i32 { 1 }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn t() { assert!(true); }
}
"#;
        assert!(
            test_module_is_last_item(&code_skeleton(nested_before)),
            "`mod tests` 之前有嵌套模块时不该误报"
        );

        // **不误报**：`mod tests` 之前有**宏**和 `#[cfg(test)]` 标注的模块。
        let macros_before = r#"
#[macro_export]
macro_rules! make_fn {
    () => { fn made() -> i32 { 1 } };
}
#[cfg(test)]
mod helper {
    pub fn h() -> i32 { 2 }
}
#[cfg(test)]
mod tests {
    #[test]
    fn t() { assert!(true); }
}
"#;
        assert!(
            test_module_is_last_item(&code_skeleton(macros_before)),
            "`mod tests` 之前有宏与标注模块时不该误报"
        );

        // **注释里提到 `mod tests {`**：那不是真的测试模块，
        // 不该被当成起点（否则会从那一行起整片清空）。
        //
        // 注意这里的写法：`mod tests {` **顶格**写在**块注释内部**——
        // 直接数原始行的朴素实现会把它当成真的模块声明。
        let mentioned_in_comment = r#"
/*
mod tests { }
*/
fn production() -> i32 { 1 }
"#;
        assert!(
            test_module_is_last_item(&code_skeleton(mentioned_in_comment)),
            "注释里提到的 `mod tests` 不该被当成测试模块起点"
        );

        // **字符串里提到 `mod tests {`**：同上。
        // 写成**原始字符串**，`mod tests {` 同样**顶格**——
        // 朴素实现也会在这里踩坑。
        let mentioned_in_string = r##"
fn production() -> i32 { 1 }
const NOTE: &str = r#"
mod tests {
"#;
"##;
        assert!(
            test_module_is_last_item(&code_skeleton(mentioned_in_string)),
            "字符串里提到的 `mod tests` 不该被当成测试模块起点"
        );
    }

    /// **迁移 004 之后 `cancelled` 必须是合法状态**。
    ///
    /// **为什么要这条**：`status` 的 CHECK 约束写在**迁移文件**里，
    /// 而迁移文件没有测试的话，改坏了没人知道——
    /// 界面上只会看到「取消任务失败」这种看不懂的报错。
    #[test]
    fn the_cancelled_status_is_accepted_after_the_migration() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        let inserted = conn
            .execute(
                "INSERT INTO task_run (job, status) VALUES ('generate_article', 'cancelled')",
                [],
            )
            .expect("cancelled 必须被 CHECK 接受");
        // **断插入的行数**：若 INSERT 将来被改成 0 行的形式，
        // 下面那句 `query_row` 会因「查无此行」而 panic——
        // 失败信息是「读回状态」，而不是「插入没成功」，可读性差。
        assert_eq!(inserted, 1, "插入必须真的写进去一行，实际: {inserted}");
        // **不用硬编码 id = 1**：那依赖「空库首个自增 id 恰是 1」这个隐含前提。
        let id = conn.last_insert_rowid();
        let status: String = conn
            .query_row(
                "SELECT status FROM task_run WHERE id = ?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .expect("读回状态");
        assert_eq!(status, "cancelled", "状态必须原样存着");
    }

    /// **迁移 004 之后 `idx_taskrun_started` 索引必须还在，且建在 `started_at` 上**。
    ///
    /// **为什么要这条**：004 是**重建表**（`DROP TABLE task_run` +
    /// `ALTER TABLE ... RENAME`）——`DROP TABLE` 会**连带删掉旧索引**，
    /// 所以迁移末尾必须重建它（名字与定义与 `001_init.sql` 里那份一致）。
    ///
    /// **索引没了功能也正常**：只是 `count_started_today` 从
    /// 「走 `idx_taskrun_started` 的范围扫描」退化成**全表扫描**——
    /// 任务记录是随每次采集不断增长的单表，于是成本闸门会越来越慢。
    /// **这种退化不会报任何错**，所以必须有测试盯着。
    ///
    /// **不许只看名字在不在**：名字对、列不对（比如建在了别的列上）
    /// 一样是失效的索引，所以这里从 `sqlite_master` 读**实际**的建表 SQL，
    /// 并用 `PRAGMA index_info` 读**实际的**索引列。
    #[test]
    fn the_task_run_started_index_survives_the_migration() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        let ddl: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='index' AND name='idx_taskrun_started'",
                [],
                |r| r.get(0),
            )
            .expect("迁移后应存在 idx_taskrun_started 索引（004 重建表时把旧索引删了）");
        assert!(
            ddl.contains("started_at"),
            "索引必须建在 started_at 上，实际建表语句: {ddl}"
        );
        // **实际的索引列**（不靠字符串猜）。
        let cols = index_columns(&conn, "idx_taskrun_started");
        assert_eq!(
            cols,
            vec!["started_at".to_string()],
            "索引覆盖的列应只有 started_at，实际: {cols:?}"
        );
    }

    /// **迁移 005 之后 `publish_record` 必须有 `data_cutoff_at` 列**。
    ///
    /// **为什么要这条**：新列是「平台侧的数据截止时间」——
    /// 它与 `fetched_at`（这批数据什么时候写进我们库里）是**两件事**。
    /// 列没加上，回填写进去的值会报「no such column」，
    /// 而界面上只显示一句「回填发布数据失败: 数据库操作失败」，用户看不懂。
    ///
    /// **不靠 `every_migration_file_is_registered` 兜底**：那条守的是
    /// 「文件有没有注册」，守不住「注册的那条迁移到底加没加那一列」——
    /// 迁移文件里写错了列名，它照样绿。
    #[test]
    fn the_data_cutoff_column_is_added_by_the_migration() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        let cols = publish_record_columns(&conn);
        assert!(
            cols.iter().any(|c| c == "data_cutoff_at"),
            "升级后 publish_record 表应有 data_cutoff_at 列，实际列: {cols:?}"
        );
    }
}
