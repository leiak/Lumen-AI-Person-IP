# W2 · 第三轮收尾（4 项 Minor，均为速修）

复审结论：**Approved，无必改项**。以下是复审提的 Minor 里值得在 W3 接入命令层**之前**修掉的 4 项——因为 W3 的 Task 7 会直接依赖 `SettingsStore::save` 的返回值与 `migrate()` 的锁行为，先修干净省得返工。

其余 Minor/Nit（本轮不动）：

| 项 | 处置 |
|---|---|
| #4 keyring 往返测试无无头环境豁免 | 不改。本项目是单机本地桌面应用，无 CI；开发机有 Windows 凭据管理器，测试已实测无残留。 |
| #5 `001_init.sql` 第 4-5 行注释略过时 | 不改 001（已定稿）。已知过时点记在 `db.rs::configure()` 的文档注释里（已记），并在设计文档 schema 小节补一句说明。 |
| #7 原子写未 fsync / #8 临时文件名固定 / #9 钥匙串测试无 Drop guard | 不改（Nit 级，接受）。 |

---

## 修 1：`migrate()` 无待办迁移时也要取写锁（本轮引入的健壮性收窄）

**问题**：旧实现在事务外先查一次已应用版本，无待办时完全不取锁。现在每轮都 `BEGIN IMMEDIATE`。

**实测**：另一连接持写锁时，`migrate()` 等 5.45s 后 `Err("开启 IMMEDIATE 事务失败: database is locked")`——旧代码此时会直接 `Ok`。触发条件苛刻（需另一进程/连接持写锁 >5s 且恰好在启动时调用），但属本轮引入的收窄。

**修法**：进循环前先做一次**事务外**的只读快查——所有版本都已应用就直接返回，不取写锁。

```rust
pub fn migrate(conn: &Connection) -> Result<(), String> {
    // 快查：所有迁移都已应用时直接返回，不取写锁。
    // 否则每次启动都要等一次写锁——别的连接正持锁时会白等满 busy_timeout(5s) 才报错。
    if all_applied(conn)? {
        return Ok(());
    }

    for (version, sql) in MIGRATIONS {
        // ... 与现有实现相同 ...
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
```

> 注意：`all_applied` 是**快查**，不是判据——真正的判据仍是事务内拿锁后的重查（并发首启时两个进程都可能看到「未应用」，后拿到锁的那个会发现已被应用并跳过）。快查只是为了让「本来就没什么可做的」不白等写锁。

**加一条测试**：

```rust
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
```

---

## 修 2：`normalize()` 的文档与实现范围不符

**问题**：文档说"把越界字段拉回合法范围"，实测只有 `fetch_interval_secs` 被 clamp；`max_tokens_per_article=0`、`max_calls_per_day=0`、`temperature=5.0`、`timeout_secs=0` 全部原样通过。这些值会真的坏事：`temperature=5.0` 被 API 拒、`timeout_secs=0` 让每次请求秒超时、`max_calls_per_day=0` 让采集器一次都调不了。

**修法**：补齐 clamp，并让文档与实现一致。

```rust
/// 采集请求的最小间隔（秒）。低于此值就是对源站无限速抓取。
pub const MIN_FETCH_INTERVAL_SECS: u64 = 2;
/// 单篇文章 token 上限的最小值。
pub const MIN_TOKENS_PER_ARTICLE: u32 = 512;
/// 单日调用次数上限的最小值。0 意味着一次都调不了。
pub const MIN_CALLS_PER_DAY: u32 = 1;
/// 请求超时（秒）的最小值。0 会让每次请求立刻超时。
pub const MIN_TIMEOUT_SECS: u64 = 10;
/// 采样温度的合法区间。超出此区间的值会被模型服务拒绝。
pub const TEMPERATURE_RANGE: (f32, f32) = (0.0, 2.0);

impl Settings {
    /// 把越界字段拉回合法范围。
    ///
    /// - `fetch_interval_secs` 不得小于 2 秒：采集器按这个间隔节流，设成 0 是无限速抓取源站。
    /// - `max_tokens_per_article` 不得过小：低于 512 会让长文根本写不完。
    /// - `max_calls_per_day` 不得为 0：否则采集器一次都调不了。
    /// - `timeout_secs` 不得为 0：本地大模型冷启动慢，设成 0 会让每次请求立刻超时。
    /// - `temperature` 必须落在 0.0..=2.0：超出区间的值会被模型服务拒绝。
    pub fn normalize(&mut self) {
        if self.fetch_interval_secs < MIN_FETCH_INTERVAL_SECS {
            self.fetch_interval_secs = MIN_FETCH_INTERVAL_SECS;
        }
        if self.max_tokens_per_article < MIN_TOKENS_PER_ARTICLE {
            self.max_tokens_per_article = MIN_TOKENS_PER_ARTICLE;
        }
        if self.max_calls_per_day < MIN_CALLS_PER_DAY {
            self.max_calls_per_day = MIN_CALLS_PER_DAY;
        }
        if self.llm.timeout_secs < MIN_TIMEOUT_SECS {
            self.llm.timeout_secs = MIN_TIMEOUT_SECS;
        }
        if self.llm_light.timeout_secs < MIN_TIMEOUT_SECS {
            self.llm_light.timeout_secs = MIN_TIMEOUT_SECS;
        }
        let (lo, hi) = TEMPERATURE_RANGE;
        self.llm.temperature = self.llm.temperature.clamp(lo, hi);
        self.llm_light.temperature = self.llm_light.temperature.clamp(lo, hi);
    }
}
```

> `f32::clamp` 在 NaN 输入下返回 NaN（不 panic）。NaN temperature 会被模型服务拒绝，属用户自己填的极端输入，本轮不额外处理。

**加一条测试**：

```rust
#[test]
fn normalize_clamps_every_out_of_range_field() {
    let mut s = Settings::default();
    s.fetch_interval_secs = 0;
    s.max_tokens_per_article = 0;
    s.max_calls_per_day = 0;
    s.llm.timeout_secs = 0;
    s.llm.temperature = 5.0;
    s.llm_light.temperature = -1.0;
    s.normalize();
    assert_eq!(s.fetch_interval_secs, MIN_FETCH_INTERVAL_SECS);
    assert_eq!(s.max_tokens_per_article, MIN_TOKENS_PER_ARTICLE);
    assert_eq!(s.max_calls_per_day, MIN_CALLS_PER_DAY);
    assert_eq!(s.llm.timeout_secs, MIN_TIMEOUT_SECS);
    assert_eq!(s.llm.temperature, 2.0);
    assert_eq!(s.llm_light.temperature, 0.0);
}
```

---

## 修 3：`save()` 只归一化副本，调用方的 Settings 保持原值

**问题**：`save()` 内部 `let mut normalized = settings.clone(); normalized.normalize();`，落盘的是归一化后的值，**调用方手里那份仍是旧值**。实测：调用方持有 `fetch_interval_secs=0`，磁盘上已是 2。若前端回显自己刚传进去的那份对象，界面显示 0、实际生效 2。

**修法**：`save()` **返回实际写盘的那份**，调用方据此更新内存状态。

```rust
/// 写设置。**原子替换**：先写同目录临时文件，再 rename 覆盖。
///
/// 返回**实际写盘的内容**（已归一化）——调用方必须用返回值更新内存状态，
/// 否则内存里留的是归一化前的旧值（例如采集间隔 0），与磁盘不一致。
pub fn save(&self, settings: &Settings) -> Result<Settings, String> {
    // ... 与现有实现相同，归一化后写盘 ...
    Ok(normalized)
}
```

**连带影响**：调用 `save()` 的地方要改成用返回值。`AppState::save_settings`（W3 的 Task 7 才会写）要用返回值更新 `RwLock`。本轮 `infra/config.rs` 里没有其它调用点，W3 写命令层时按此约定。

**加一条测试**：

```rust
#[test]
fn save_returns_the_normalized_content_it_wrote() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let store = SettingsStore::new(dir.path().join("settings.json"));
    let mut s = Settings::default();
    s.fetch_interval_secs = 0;
    let written = store.save(&s).expect("保存设置");
    assert_eq!(written.fetch_interval_secs, MIN_FETCH_INTERVAL_SECS);
    // 磁盘上的内容必须与返回值一致
    let loaded = store.load();
    assert_eq!(loaded.fetch_interval_secs, MIN_FETCH_INTERVAL_SECS);
}
```

---

## 修 4（Nit）：`brief_error` 取首行后残留悬空的 " in"

**问题**：SQLite 原文是 `table source_config already exists in \n\n<sql>`，取首行后残留一个悬空的 `" in"`。

**修法**：剥掉行尾的 `" in"`。

```rust
fn brief_error(e: &rusqlite::Error) -> String {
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
```

---

## 验证要求

```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
# 并发迁移测试仍需 10 连跑全绿
for i in 1 2 3 4 5 6 7 8 9 10; do
  cargo test --manifest-path src-tauri/Cargo.toml concurrent_first_start_does_not_fail || echo "FAIL at $i"
done
```

## 同步文档

把 `docs/superpowers/plans/2026-12-10-s0-foundation.md` 的 Task 3 / Task 4 代码块同步成本轮实际实现（与上一轮同样的要求），并在设计文档 `docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md` 的 schema 小节补一句：

> `001_init.sql` 开头的注释写「运行时真正生效的是 `infra/db.rs` 的连接级 `configure()`」——
> 现在的准确表述是：`journal_mode=WAL` 由 `configure()` 设一次（库文件级），
> `foreign_keys` / `busy_timeout` 由 `open()` 里的 `SqliteConnectionManager::with_init` 在**每条新建连接**上施加。

## 提交

分两次提交：

```
fix(infra): 迁移空跑不取写锁、normalize 补齐越界字段、save 返回写盘内容
docs: 同步 S0 Task 3-4 代码块与 PRAGMA 施加位置的准确表述
```
