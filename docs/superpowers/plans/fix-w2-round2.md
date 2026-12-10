# W2 代码质量审查 · 第二轮修复单

代码质量审查提出 **3 项必改 + 9 项建议**。控制器已逐条裁决，**必改全部采纳**，建议项采纳 8 条（见文末裁决表）。

本轮只动 `src-tauri/src/infra/` 三个文件 + `Cargo.toml` 的 `rust-version`，**不改 `001_init.sql`**。

---

## 必改 1：`migrate()` 的 COMMIT 失败路径不回滚 —— 事务悬空

**问题**：`step` 失败走了 `ROLLBACK`，但 `COMMIT` 失败是 `?` 直接返回，没有 ROLLBACK。

**实测后果**（审查代理用延迟外键制造 COMMIT 失败复现）：

```
migrate() = Err("提交迁移失败: FOREIGN KEY constraint failed")
is_autocommit() = false          ← 事务悬空，写锁仍被持有
second migrate() = Ok(())        ← 谎报成功：v1 在悬空事务里可见，被判定"已应用"
later COMMIT = Ok(())            ← 失败迁移被真正提交
```

即：连接带着未提交事务和写锁回到连接池 → 该连接后续所有写入都落进别人的事务；二次 `migrate()` 返回 `Ok(())` 而迁移从未落盘。

**裁决**：改用 rusqlite 的 `Transaction`。已读 rusqlite-0.43 源码确认：

- `Transaction::new_unchecked(conn: &Connection, behavior: TransactionBehavior::Immediate)` —— **接受 `&Connection`**（原实现注释说"要 `&mut Connection`"是错的），签名不用改。
- `Transaction::commit()` 内部是 `self.conn.execute_batch("COMMIT")?`；失败时 `self` 被 drop → `Drop` → `finish_()` → `drop_behavior == DropBehavior::Rollback` → 自动 `ROLLBACK()`。

**写法**：

```rust
use rusqlite::{Connection, TransactionBehavior};

pub fn migrate(conn: &Connection) -> Result<(), String> {
    for (version, sql) in MIGRATIONS {
        // IMMEDIATE：事务一开始就拿写锁，避免并发首启时两进程同时建表。
        //
        // 用 rusqlite 的 Transaction 而不是手写 BEGIN/COMMIT/ROLLBACK：
        //   1. new_unchecked 接受 &Connection（手写 BEGIN IMMEDIATE 也要 &Connection，
        //      但 Transaction 额外保证「COMMIT 失败 → Drop 自动 ROLLBACK」，
        //      手写版本在 COMMIT 失败时会留下悬空事务与未释放的写锁）。
        //   2. Drop 走 finish_()：若已 autocommit（COMMIT 成功）则什么都不做；
        //      若仍在事务里（COMMIT 失败）则 ROLLBACK。
        let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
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
```

**注意**：`migrate()` 里原先在事务**外**执行的 `CREATE TABLE IF NOT EXISTS schema_version` 与「先查一次 applied 列表」两段代码**整体删掉**——前者移进事务（见上），后者不再需要（每个版本在拿到写锁后重查即可，那就是唯一的判据）。

---

## 必改 2：`open()` 在数据库文件不可用时阻塞 30 秒才报错

**问题**：r2d2 默认 `connection_timeout = 30s`，`build()` 会一直重试建连接直到超时。

**实测**：目标路径是一个目录 → `elapsed = 30.00576s`，错误为 `数据库连接池创建失败: timed out waiting for connection: unable to open database file: <path>`。数据目录配错、路径被占成目录、权限不足时，应用会"卡住"30 秒才报错，且文案误导。

**裁决**：建池前先探测一次，并把 `connection_timeout` 收紧到 5 秒。

```rust
pub fn open(path: &Path) -> Result<DbPool, String> {
    if let Some(parent) = path.parent() {
        // 相对路径（如 "ip.db"）的 parent 是空串，create_dir_all("") 会直接 Ok，
        // 但显式跳过更清楚。
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建数据目录失败 ({}): {e}", parent.display()))?;
        }
    }

    // 先探测一次：r2d2 建池失败会一直重试到 connection_timeout 才报错，
    // 数据路径不可用时不能让应用白等 30 秒。
    Connection::open(path)
        .map_err(|e| format!("打开数据库文件失败 ({}): {e}", path.display()))?;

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
        .map_err(|e| format!("数据库连接池创建失败 ({}): {e}", path.display()))?;
    {
        let conn = pool.get().map_err(|e| format!("取数据库连接失败: {e}"))?;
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
        .map_err(|e| format!("设置 WAL 模式失败: {e}"))
}
```

`use std::time::Duration;` 需要新增。

---

## 必改 3：`schema_version_ddl_matches_migration_file` 是一道失效的守卫

**问题**：该测试把 `001_init.sql` 与**测试体内硬编码的第三份副本**比较，从不引用 `migrate()` 实际使用的 DDL。**实测**：把 `migrate()` 里的内联 DDL 改成多一列 `note TEXT`（与 001 漂移），该测试**仍然通过**。它声称守护的不变量实际上没有守护。

**裁决**：把 DDL 提成共享常量，生产代码与测试引用同一份。

```rust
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
```

测试改为比对 `SCHEMA_VERSION_DDL`（而不是测试体内的第三份副本）：

```rust
#[test]
fn schema_version_ddl_matches_migration_file() {
    /// 归一化：去掉注释行、压缩所有空白、转小写。
    fn normalize(s: &str) -> String { /* 与现有实现相同 */ }

    let from_migration = MIGRATIONS
        .iter()
        .flat_map(|(_, sql)| sql.lines())
        .collect::<Vec<_>>()
        .join("\n");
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
```

---

## 建议项（同样本轮修掉）

### 建议 1（I3）：迁移错误串塞进整份 001 脚本（实测 6472 字符）

SQLite 的错误自带后续 SQL 全文，真实原因（首行）被埋在 6KB 文本后面，还要跨 Tauri IPC 送到前端。

```rust
/// SQLite 的错误信息会带上出错语句之后的全部 SQL 全文（实测可达 6000+ 字符），
/// 真实原因只在第一行。这里截断，避免把大段文本跨 IPC 送到前端。
fn brief_error(e: &rusqlite::Error) -> String {
    let s = e.to_string();
    let first = s.lines().next().unwrap_or("").trim().to_string();
    if first.chars().count() > 200 {
        let cut: String = first.chars().take(200).collect();
        format!("{cut}…（已截断）")
    } else {
        first
    }
}
```

### 建议 2（I4）：`fetch_interval_secs` 声称"不得小于 2"但无任何校验

**实测**：写入 `{"fetchIntervalSecs":0}` → `load()` 返回 0，无报错无 clamp → 采集间隔可被设为 0，变成无限速抓取源站。

```rust
/// 采集请求的最小间隔（秒）。低于此值就是对源站无限速抓取。
pub const MIN_FETCH_INTERVAL_SECS: u64 = 2;

impl Settings {
    /// 把越界字段拉回合法范围。
    ///
    /// `fetch_interval_secs` 不得小于 2 秒——采集器按这个间隔节流，
    /// 设成 0 会变成无限速抓取源站。
    pub fn normalize(&mut self) {
        if self.fetch_interval_secs < MIN_FETCH_INTERVAL_SECS {
            self.fetch_interval_secs = MIN_FETCH_INTERVAL_SECS;
        }
    }
}
```

`save()` 与 `load()` 都要调用 `normalize()`（见建议 3）。

### 建议 3（I5）：设置写入非原子 + 单字段类型错误导致整份设置静默丢失

**实测**：`{"llm":{...,"model":"m1"},"maxTokensPerArticle":"not-a-number"}` → 整个文件解析失败 → `unwrap_or_default()` → `llm.model` 从 `"m1"` 退回 `"qwen3:14b"`，无日志无提示。且 `std::fs::write` 是原地截断写，进程在截断与写完之间崩溃会留下空文件，下次启动整份配置归零。

```rust
pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// 读设置。文件不存在 → 默认值；读不动或解析失败 → 默认值 + 一条 warn 日志。
    ///
    /// 解析失败必须留痕：某个字段类型写错会让整份配置归零，
    /// 用户改了设置却不知道它没生效，是最难排查的一类问题。
    pub fn load(&self) -> Settings {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
            Err(e) => {
                tracing::warn!("读取设置文件失败 ({}): {e}", self.path.display());
                return Settings::default();
            }
        };
        let mut settings = match serde_json::from_str::<Settings>(&text) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("设置文件解析失败 ({}): {e}", self.path.display());
                Settings::default()
            }
        };
        settings.normalize();
        settings
    }

    /// 写设置。**原子替换**：先写同目录临时文件，再 rename 覆盖。
    ///
    /// 直接 `fs::write` 是原地截断写，进程在截断与写完之间崩溃会留下空文件，
    /// 下次启动整份配置归零。
    pub fn save(&self, settings: &Settings) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建设置目录失败 ({}): {e}", parent.display()))?;
            }
        }
        let mut normalized = settings.clone();
        normalized.normalize();
        let text = serde_json::to_string_pretty(&normalized)
            .map_err(|e| format!("序列化设置失败: {e}"))?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, text)
            .map_err(|e| format!("写入临时设置文件失败 ({}): {e}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("替换设置文件失败 ({}): {e}", self.path.display())
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}
```

> Windows 上 `std::fs::rename` 用 `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`，会覆盖已存在的目标文件。

### 建议 4（I7）：错误信息不带路径

`创建数据目录失败: 系统找不到指定的路径。 (os error 3)` —— 用户无从判断是哪个目录。所有涉及路径的错误信息都要带 `path.display()`（已在必改 2 与建议 3 里体现）。

### 建议 5（M3）：每条连接显式设置 PRAGMA

已在必改 2 里用 `with_init` 落实。**`001_init.sql` 不用改**——它第 4-5 行的注释「运行时真正生效的是 `infra/db.rs` 的连接级 `configure()`（每条连接都要单独设置）」在改完之后正好成立。

### 建议 6（M6）：`llm_light` 与 `llm` 默认完全相同，连钥匙串条目都是同一个

`llm_light` 是轻量模型（评论打标、摘要），按项目「环境约定」表应当是 `qwen2.5:7b-instruct`，且钥匙串条目应与主模型分开。

```rust
impl Default for Settings {
    fn default() -> Self {
        Self {
            llm: LlmConfig::default(),
            // 轻量模型用于评论打标/摘要：小模型 + 独立的钥匙串条目，
            // 不能与主模型共用同一把密钥、同一 endpoint。
            llm_light: LlmConfig {
                model: "qwen2.5:7b-instruct".to_string(),
                keyring_user: "llm-light".to_string(),
                ..LlmConfig::default()
            },
            show_reasoning: false,
            max_tokens_per_article: 4096,
            max_calls_per_day: 200,
            fetch_interval_secs: MIN_FETCH_INTERVAL_SECS,
            schedule: ScheduleConfig::default(),
        }
    }
}
```

### 建议 7（M8）：`MIGRATIONS` 的数组顺序即执行顺序，无任何保护

新增 `002_*.sql` 时写错位置会先执行 002。加一条测试：

```rust
#[test]
fn migrations_are_ordered_by_version() {
    let versions: Vec<i64> = MIGRATIONS.iter().map(|(v, _)| *v).collect();
    let mut sorted = versions.clone();
    sorted.sort_unstable();
    assert_eq!(versions, sorted, "MIGRATIONS 必须按 version 升序排列");
}
```

### 建议 8（M5）：`rust-version = "1.85"` 与实际依赖要求不符

实测依赖树的 rust-version 要求最高到 **1.92**（tauri 2.13 → 1.92、rusqlite 0.43 → 1.89、keyring 4.2 → 1.88）。声明 1.85 是虚假承诺。

改 `src-tauri/Cargo.toml`：

```toml
rust-version = "1.92"
```

---

## 建议项（留到后续，本轮不动）

| 项 | 处置 |
|---|---|
| **M1** `conn()` 是阻塞调用，在 async command 里直接调会阻塞 tokio worker | **W3（Task 7）处理**：涉及数据库的命令改为 `async fn` + `tauri::async_runtime::spawn_blocking`。本轮只加一行注释提示。 |
| **M2** keyring 的 `error_messages_are_human_readable` 是恒真断言 | 本轮补一个真实的 set/get/delete 往返测试（见下），保留原测试。 |
| M7 `base_url` 硬编码内网 IP | **不改**：这是用户自己的 Ollama 服务器地址，且设置页可改。 |
| M4 / Nit 若干 | 不改。 |

**M2 的补充测试**（写在 `keyring.rs` 的 tests 里，用专用 service/user 名，跑完删除）：

```rust
/// 钥匙串往返：写入 → 读出 → 删除 → 读不到。
/// 用专用测试条目名，不碰任何真实凭据。
#[test]
fn set_get_delete_round_trip() {
    let service = "com.lumen.personip.test";
    let user = "round-trip-test";
    let secret = "test-secret-value";
    let _ = delete_secret(service, user); // 清掉可能的残留
    set_secret(service, user, secret).expect("写入钥匙串");
    let got = get_secret(service, user).expect("读取钥匙串");
    assert_eq!(got, secret, "读出的密钥应与写入一致");
    delete_secret(service, user).expect("删除钥匙串");
    assert!(get_secret(service, user).is_err(), "删除后应读不到");
}
```

---

## 验证要求（必须实跑，不要只靠看代码）

```bash
# 1. 全量测试
cargo test --manifest-path src-tauri/Cargo.toml
#    期望：原有 17 个 + 新增测试全绿

# 2. clippy 零警告
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
#    只允许出现 manifest 级的 unused dependency 警告（后续任务才用到那些依赖）

# 3. 并发迁移测试连跑 10 次
for i in 1 2 3 4 5 6 7 8 9 10; do
  cargo test --manifest-path src-tauri/Cargo.toml concurrent_first_start_does_not_fail || echo "FAIL at $i"
done
#    期望：10/10 全绿

# 4. 新增测试要真的跑
cargo test --manifest-path src-tauri/Cargo.toml infra::db -- --nocapture
cargo test --manifest-path src-tauri/Cargo.toml infra::config -- --nocapture
cargo test --manifest-path src-tauri/Cargo.toml infra::keyring -- --nocapture
```

**必加的两条测试**（覆盖必改项）：

```rust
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
```

```rust
/// 数据路径不可用时应快速失败，而不是让 r2d2 重试到 30 秒超时。
#[test]
fn open_fails_fast_on_unusable_path() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let as_dir = dir.path().join("not_a_file");
    std::fs::create_dir_all(&as_dir).expect("建目录");
    let start = std::time::Instant::now();
    let result = open(&as_dir);
    let elapsed = start.elapsed();
    assert!(result.is_err(), "路径是目录时应报错");
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "不可用路径应快速失败，实际耗时 {elapsed:?}"
    );
}
```

**还要验证 `with_init` 真的对每条连接生效**（写个临时探针或在测试里加）：

```rust
/// foreign_keys 与 busy_timeout 是连接级设置，必须每条新建连接都生效。
#[test]
fn every_pooled_connection_has_pragmas_applied() {
    let (_dir, pool) = temp_db();
    for _ in 0..8 {
        let c = conn(&pool).expect("取连接");
        let fk: i64 = c.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
        let bt: i64 = c.query_row("PRAGMA busy_timeout", [], |r| r.get(0)).unwrap();
        assert_eq!(fk, 1, "每条连接都应开启 foreign_keys");
        assert_eq!(bt, 5000, "每条连接都应有 5 秒 busy_timeout");
    }
}
```

---

## 同步文档（必须做）

本计划的 Task 3 / Task 4 / Task 5 代码块是后续切片的事实来源，实施完成后**必须**把 `docs/superpowers/plans/2026-12-10-s0-foundation.md` 里这三处代码块更新成本轮实际实现的代码（否则计划与实现漂移，后续切片会照着旧代码写）。

同时在 Task 3 区域补一句：**`conn()` 是阻塞调用，W3 的数据库命令必须用 `async fn` + `spawn_blocking`**。

---

## 提交

分三次提交：

```
fix(infra): 迁移事务改用 rusqlite Transaction，COMMIT 失败自动回滚
fix(infra): 连接池快速失败、每连接显式设置 PRAGMA、错误信息带路径
fix(infra): 设置原子写与字段规范化、schema_version DDL 提为共享常量
```

外加一次文档同步提交：

```
docs: 同步 S0 Task 3-5 代码块到本轮实现
```

## 报告

- **Status:** DONE | DONE_WITH_CONCERNS | BLOCKED | NEEDS_CONTEXT
- 逐条落地情况（必改 3 + 建议 8）
- 验证命令与**实际输出**（尤其并发 10 连跑、新增的回滚/快速失败/每连接 PRAGMA 三条测试）
- 文件清单
- 提交列表
- 遗留疑虑
