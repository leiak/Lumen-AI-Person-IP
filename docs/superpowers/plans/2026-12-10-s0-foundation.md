# S0 地基切片 · 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 搭起可运行的桌面应用骨架：SQLite 建库与迁移、数据模型、设置与密钥存储、命令层与前端六页框架，全链路打通「配置 → 落库 → 读回 → 重启不丢」。

**Architecture:** 四层单向依赖。`infra` 只做技术设施（连接池、迁移、配置、钥匙串），不含业务规则；`commands` 只做参数校验与编排；`domain` 与 `infra` 均可脱离 Tauri 单测。前端 `api/` 薄封装 `invoke`，错误统一 `withToast`。

**Tech Stack:** Rust 2024 edition / rusqlite 0.43 (bundled) / r2d2 0.8 / r2d2_sqlite 0.38 / serde / keyring 4.2 / Vue 3.5 / Pinia 4 / vue-router 5 (hash history) / Naive UI 2.45 / vitest 5

**总览计划：** `docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md`

---

## Task 1: 项目身份与打包配置

**Files:**
- Modify: `package.json`
- Modify: `src-tauri/Cargo.toml`
- Modify: `src-tauri/src/main.rs`
- Modify: `src-tauri/tauri.conf.json`
- Modify: `src-tauri/capabilities/default.json`
- Modify: `.gitignore`
- Modify: `index.html`

- [x] **Step 1: 写入身份配置**

`package.json` 关键字段：

```json
{
  "name": "ip-desk",
  "private": true,
  "version": "0.1.0",
  "type": "module",
  "scripts": {
    "dev": "vite",
    "build": "vue-tsc --noEmit && vite build",
    "preview": "vite preview",
    "tauri": "tauri",
    "test": "vitest run",
    "test:watch": "vitest",
    "typecheck": "vue-tsc --noEmit"
  }
}
```

`src-tauri/Cargo.toml`（完整内容）：

```toml
[package]
name = "ip-desk"
version = "0.1.0"
description = "个人IP内容闭环系统 · 桌面端"
authors = ["lumen"]
edition = "2024"
rust-version = "1.92"

# See more keys and their definitions at https://doc.rust-lang.org/cargo/reference/manifest.html

[lib]
# The `_lib` suffix may seem redundant but it is necessary
# to make the lib name unique and wouldn't conflict with the bin name.
# This seems to be only an issue on Windows, see https://github.com/rust-lang/cargo/issues/8519
name = "ip_desk_lib"
crate-type = ["staticlib", "cdylib", "rlib"]

[build-dependencies]
tauri-build = { version = "2", features = [] }

[dependencies]
tauri = { version = "2", features = [] }
tauri-plugin-opener = "2"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
rusqlite = { version = "0.43.0", features = ["bundled"] }
r2d2 = "0.8.10"
r2d2_sqlite = "0.38.0"
# 以下依赖当前**尚未被引用**，是为后续切片预留的，先不删——
# 删了再加会让每个切片都改一次 manifest。
# reqwest：S2 采集 RSS / S3 调用模型端点（OpenAI 兼容接口）。
# chrono：S2/S7 的时间戳格式化与调度周期计算。
# thiserror / anyhow：S3 的 LLM 调用错误分类。
# tokio：Tauri 的 async runtime 依赖，S3 起显式使用 spawn_blocking 之外的运行时能力。
tokio = { version = "1.54.1", features = ["full"] }
tokio-cron-scheduler = "0.15.1"
keyring = "4.2.0"
sha2 = "0.11.3"
scraper = "0.29.0"
feed-rs = "3.1.0"
chrono = "0.4.45"
thiserror = "2.0.21"
anyhow = "1.0.105"
tracing = "0.1.44"
tracing-subscriber = "0.3.23"
tauri-plugin-dialog = "2.9.0"
tauri-plugin-updater = "2.14.1"
# 单实例锁：避免双击开两个进程同时写库。插件装配在 Task 7 落地，依赖先加上。
tauri-plugin-single-instance = "2"
reqwest = { version = "0.13.5", default-features = false, features = ["json", "stream", "rustls", "http2", "charset"] }


# Read the optimization guideline for more details: https://tauri.app/concept/size/#cargo-configuration
[profile.release]
codegen-units = 1
lto = true
opt-level = 3
panic = "abort"
strip = true

[dev-dependencies]
tempfile = "3.27.0"
```

`src-tauri/src/main.rs`：

```rust
// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    ip_desk_lib::run()
}
```

`src-tauri/tauri.conf.json`：

```json
{
  "$schema": "https://schema.tauri.app/config/2",
  "productName": "个人IP内容闭环系统",
  "version": "0.1.0",
  "identifier": "com.lumen.personip",
  "build": {
    "beforeDevCommand": "pnpm dev",
    "devUrl": "http://localhost:1420",
    "beforeBuildCommand": "pnpm build",
    "frontendDist": "../dist"
  },
  "app": {
    "windows": [
      {
        "title": "个人IP内容闭环系统",
        "width": 1280,
        "height": 840,
        "minWidth": 1024,
        "minHeight": 700,
        "resizable": true
      }
    ],
    "security": {
      "csp": null
    }
  },
  "plugins": {
    "updater": {
      "endpoints": [],
      "pubkey": ""
    }
  },
  "bundle": {
    "active": true,
    "targets": "all",
    "icon": [
      "icons/32x32.png",
      "icons/128x128.png",
      "icons/128x128@2x.png",
      "icons/icon.icns",
      "icons/icon.ico"
    ]
  }
}
```

`src-tauri/capabilities/default.json`：

```json
{
  "$schema": "../gen/schemas/desktop-schema.json",
  "identifier": "default",
  "description": "Capability for the main window",
  "windows": [
    "main"
  ],
  "permissions": [
    "core:default",
    "opener:default",
    "dialog:default",
    "updater:default"
  ]
}
```

`.gitignore` 追加：

```
src-tauri/target/
src-tauri/gen/schemas/
*.db-shm
*.db-wal
```

`index.html`：`<html lang="en">` 改为 `<html lang="zh-CN">`，`<title>Tauri + Vue + Typescript App</title>` 改为 `<title>个人IP内容闭环系统</title>`。

`src-tauri/Cargo.toml`：加 `rust-version = "1.92"`（依赖树的实际最高要求：tauri 2.13 → 1.92、rusqlite 0.43 → 1.89、keyring 4.2 → 1.88；声明 1.85 是虚假承诺）；加 `tauri-plugin-single-instance = "2"` 依赖（单实例锁，插件装配在 Task 7 落地，见 Task 3 计划缺陷 A）。

- [x] **Step 2: 验证编译通过**

Run: `cargo check --manifest-path src-tauri/Cargo.toml --message-format short`
Expected: `Finished` 无 error。

- [x] **Step 3: 提交**

```bash
git add -A
git commit -m "chore: 项目身份与打包配置（ip-desk / com.lumen.personip）"
```

---

## Task 2: 迁移 SQL —— 全量表结构

**Files:**
- Create: `src-tauri/migrations/001_init.sql`

- [x] **Step 1: 写迁移文件**

```sql
-- 001_init.sql · 个人IP内容闭环系统 全量表结构
-- 建表顺序：被引用方先建（source_config → material，prompt_version → article）
--
-- 注意：`PRAGMA foreign_keys = ON` 保留，但运行时真正生效的是
-- `infra/db.rs` 的连接级 `configure()`（每条连接都要单独设置）。
-- SQLite 在事务内修改 foreign_keys 是空操作，故迁移脚本内的这一行
-- 仅在用 sqlite3 CLI 单独执行迁移时起作用。
PRAGMA foreign_keys = ON;

CREATE TABLE ip_profile (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  name          TEXT NOT NULL,
  domain        TEXT NOT NULL,
  persona       TEXT NOT NULL,
  tone          TEXT,
  audience      TEXT,
  fixed_views   TEXT,
  catchphrases  TEXT,
  ending_tpl    TEXT,
  banned_topics TEXT,
  banned_words  TEXT,
  created_at    TEXT DEFAULT (datetime('now','localtime')),
  updated_at    TEXT DEFAULT (datetime('now','localtime'))
);

CREATE TABLE source_config (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  kind       TEXT NOT NULL CHECK (kind IN ('rss','comment_page')),
  name       TEXT NOT NULL,
  url        TEXT NOT NULL,
  category   TEXT,
  weight     REAL DEFAULT 1.0,
  enabled    INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
  created_at TEXT DEFAULT (datetime('now','localtime'))
);

CREATE TABLE prompt_version (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id      INTEGER NOT NULL REFERENCES ip_profile(id),
  version    TEXT NOT NULL,
  body       TEXT NOT NULL,
  spec       TEXT,
  is_active  INTEGER NOT NULL DEFAULT 0 CHECK (is_active IN (0,1)),
  created_at TEXT DEFAULT (datetime('now','localtime'))
);
CREATE INDEX idx_prompt_ip ON prompt_version(ip_id);

CREATE TABLE material (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id       INTEGER NOT NULL REFERENCES ip_profile(id),
  source      TEXT NOT NULL CHECK (source IN ('rss','manual','api')),
  source_id   INTEGER REFERENCES source_config(id),
  url         TEXT,
  title       TEXT NOT NULL,
  summary     TEXT,
  content     TEXT,
  category    TEXT,
  hot_score   REAL DEFAULT 0,
  used_count  INTEGER DEFAULT 0,
  fingerprint TEXT,
  created_at  TEXT DEFAULT (datetime('now','localtime'))
);
-- 素材归属某个 IP，唯一性作用域为 (ip_id, fingerprint)。
-- fingerprint = sha256( source_id || '\x1f' || (url ?? '') || '\x1f' || title )
-- NULL 语义（Rust 侧必须照此实现，否则 fingerprint 会变成 NULL，唯一索引静默失效）：
--   source_id=12, url='https://a.com/p', title='标题' → "12\x1fhttps://a.com/p\x1f标题"
--   source_id=NULL, url='https://a.com/p', title='标题' → "\x1fhttps://a.com/p\x1f标题"
--   source_id=NULL, url=NULL, title='标题'             → "\x1f\x1f标题"
-- 即：source_id 与 url 的 NULL 一律按空串处理。Rust 侧写法：
--   let sid = source_id.map(|v| v.to_string()).unwrap_or_default();  // Option<i64> 先转字符串
--   let u   = url.as_deref().unwrap_or_default();                     // Option<&str> 直接用
-- 注意：source_id 是 Option<i64>，直接写 source_id.unwrap_or_default() 会得到 "0"
-- 而非空串，与上表不符；也不要把 Option 直接交给 format!——
-- format!("{:?}", opt) 会得到 "None"，而 format!("{}", opt) 根本编译不过
-- （Option 未实现 Display）；更不要让 None 参与 + 拼接（会得到 None）。
CREATE UNIQUE INDEX idx_material_ip_fp ON material(ip_id, fingerprint);
CREATE INDEX idx_material_ip_hot ON material(ip_id, hot_score DESC);
CREATE INDEX idx_material_ip_category ON material(ip_id, category);

CREATE TABLE article (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id         INTEGER NOT NULL REFERENCES ip_profile(id),
  material_id   INTEGER REFERENCES material(id),
  prompt_id     INTEGER REFERENCES prompt_version(id),
  title         TEXT NOT NULL,
  content_md    TEXT NOT NULL,
  variants      TEXT,
  status        TEXT NOT NULL DEFAULT 'draft' CHECK (status IN ('draft','approved','published','archived')),
  quality_note  TEXT,
  content_words INTEGER DEFAULT 0,
  sim_score     REAL DEFAULT 0,
  created_at    TEXT DEFAULT (datetime('now','localtime')),
  updated_at    TEXT DEFAULT (datetime('now','localtime'))
);
CREATE INDEX idx_article_ip_status ON article(ip_id, status);

CREATE TABLE publish_record (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  article_id   INTEGER NOT NULL REFERENCES article(id),
  platform     TEXT NOT NULL CHECK (platform IN ('wechat','xiaohongshu','zhihu','toutiao')),
  url          TEXT,
  published_at TEXT,
  views  INTEGER DEFAULT 0,
  likes  INTEGER DEFAULT 0,
  saves  INTEGER DEFAULT 0,
  shares INTEGER DEFAULT 0,
  fans   INTEGER DEFAULT 0,
  fetched_at   TEXT,
  created_at   TEXT DEFAULT (datetime('now','localtime'))
);
-- 一篇文章在同一平台只应有一条发布记录，防止数据重复累加
-- （该唯一索引的左前缀已覆盖 article_id 查询，故不另建 idx_publish_article）
CREATE UNIQUE INDEX idx_publish_article_platform ON publish_record(article_id, platform);
-- 看板 S8 需要「按平台 + 时间段」统计
CREATE INDEX idx_publish_platform_time ON publish_record(platform, published_at);

CREATE TABLE comment (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  record_id   INTEGER NOT NULL REFERENCES publish_record(id),
  external_id TEXT,                -- 平台侧评论 id；手动录入为 NULL
  content     TEXT NOT NULL,
  sentiment   TEXT CHECK (sentiment IN ('positive','neutral','negative','question')),
  intent      TEXT CHECK (intent IN ('求更新','质疑','纠错','催更','无')),
  topic       TEXT CHECK (topic IN ('选题','深度','观点','干货','标题')),
  created_at  TEXT DEFAULT (datetime('now','localtime'))
);
-- 平台抓取的评论：按平台评论 id 去重，同文案不同用户互不影响
-- （该唯一索引的左前缀已覆盖 record_id 查询，故不另建 idx_comment_record）
CREATE UNIQUE INDEX idx_comment_record_external ON comment(record_id, external_id);
-- 手动录入的评论（无平台 id）：同记录下同内容只留一条
CREATE UNIQUE INDEX idx_comment_manual_dup ON comment(record_id, content) WHERE external_id IS NULL;

CREATE TABLE feedback_digest (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id      INTEGER NOT NULL REFERENCES ip_profile(id),
  period     TEXT NOT NULL,
  summary    TEXT NOT NULL,
  directives TEXT NOT NULL,
  top_topics TEXT,
  bad_topics TEXT,
  created_at TEXT DEFAULT (datetime('now','localtime'))
);
-- 同 IP 同周期只应有一条，重跑 digest 应覆盖而非追加
CREATE UNIQUE INDEX idx_digest_ip_period ON feedback_digest(ip_id, period);

CREATE TABLE task_run (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  job        TEXT NOT NULL,
  status     TEXT NOT NULL CHECK (status IN ('queued','running','success','failed')),
  message    TEXT,
  attempt    INTEGER DEFAULT 0,
  started_at TEXT DEFAULT (datetime('now','localtime')),
  ended_at   TEXT
);
CREATE INDEX idx_taskrun_started ON task_run(started_at DESC);

-- schema_version 会被迁移执行器（infra/db.rs）在跑迁移前先行创建，
-- 故此处用 IF NOT EXISTS，避免重复建表报错。
CREATE TABLE IF NOT EXISTS schema_version (
  version    INTEGER PRIMARY KEY,
  applied_at TEXT DEFAULT (datetime('now','localtime'))
);
```

> **为什么是 `IF NOT EXISTS`**：`infra/db.rs::migrate()` 必须先查询已应用的版本号，因此它会先用 `CREATE TABLE IF NOT EXISTS schema_version` 预建该表，再执行本迁移文件。若此处写成裸 `CREATE TABLE schema_version`，会报 `table schema_version already exists`，且因迁移在事务内执行，错误会导致事务回滚——**所有业务表都建不出来**，数据库永久性损坏。故此处必须用 `IF NOT EXISTS`。
> 两处 DDL 必须保持逐字一致，防止结构漂移。**Task 3 要加一个单元测试比对这两份 DDL**（见 Task 3 计划缺陷 B）。

> 建表顺序：`source_config` 已移到 `material` 之前，`prompt_version` 已移到 `article` 之前（外键前向引用）。

> **指纹计算规格（S2 实现时必须照此实现）**：
> ```
> fingerprint = sha256( source_id || '\x1f' || (url ?? '') || '\x1f' || title )
> ```
> `source_id` 与 `url` 的 NULL 一律按空串处理。**Rust 侧写法**：
> ```rust
> let sid = source_id.map(|v| v.to_string()).unwrap_or_default();  // Option<i64> 先转字符串
> let u   = url.as_deref().unwrap_or_default();                     // Option<&str> 直接用
> ```
> 不要把 `Option` 直接交给 `format!`——`format!("{:?}", opt)` 会得到字面量 `"None"`，而 `format!("{}", opt)` 根本编译不过（`Option` 未实现 `Display`）；也不要让 `None` 参与 `+` 拼接（会得到 `None`）。一旦 fingerprint 变成 NULL，SQLite 唯一索引遇 NULL 互不相等，去重会**静默失效**。
>
> | source_id | url | title | fingerprint 输入 |
> |---|---|---|---|
> | 12 | `https://a.com/p` | `标题` | `"12\x1fhttps://a.com/p\x1f标题"` |
> | NULL | `https://a.com/p` | `标题` | `"\x1fhttps://a.com/p\x1f标题"` |
> | NULL | NULL | `标题` | `"\x1f\x1f标题"` |
>
> 注意 `source_id` 是 `Option<i64>`：直接写 `source_id.unwrap_or_default()` 会得到 `"0"` 而不是空串，与上表的 NULL→空串语义不符（实测两者结果不同）。上表是规范。
>
> 唯一性作用域是 `(ip_id, fingerprint)`（`CREATE UNIQUE INDEX idx_material_ip_fp`），不是全局唯一——素材归属某个 IP，第二个 IP 复用同一 RSS 源是合法的。旧规格 `sha256(title + source)` 会让两个不同 RSS 源的同名标题碰撞，造成假去重、真实条目被静默丢弃。

> **表数量**：9 张业务表 + `schema_version` = **10 张表**。`sqlite_master` 里另有 AUTOINCREMENT 自动创建的 `sqlite_sequence`，统计 table 总数时是 **11** 个。断言表结构按表名逐个查，不要用数量。

- [x] **Step 2: 提交**

```bash
git add src-tauri/migrations/001_init.sql
git commit -m "feat(db): 迁移 001 全量表结构（10 张表：9 业务表 + 迁移版本表）"
```

> 历史提交 `3e06998` 用的措辞是「11 张表」（当时把 `sqlite_sequence` 也算进去了），已推送，**不 rewrite**；后续提交用准确措辞。

---

## Task 3: SQLite 基础设施（infra/db.rs）

**Files:**
- Create: `src-tauri/src/infra/mod.rs`
- Create: `src-tauri/src/infra/db.rs`
- Modify: `src-tauri/src/lib.rs`

- [x] **Step 1: 写失败的测试**

`src-tauri/src/infra/db.rs`：

```rust
use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::path::Path;
use std::time::Duration;

/// 连接池：Tauri command 跑在 tokio 上，单 Mutex 连接会阻塞 worker。
/// WAL 模式下读并发安全，写由 SQLite 自身串行化。
pub type DbPool = Pool<SqliteConnectionManager>;
pub type DbConn = r2d2::PooledConnection<SqliteConnectionManager>;

const MIGRATIONS: &[(i64, &str)] = &[(1, include_str!("../../migrations/001_init.sql"))];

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
/// 真实原因只在第一行。这里截断，避免把大段文本跨 IPC 送到前端。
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

/// 取一个连接；调用方负责归还（连接池自动回收）。
///
/// **注意（M1）**：`conn()` 是阻塞调用。Tauri command 跑在 tokio worker 上，
/// 直接在 async fn 里调会阻塞 worker 线程。涉及数据库的命令必须写成 `async fn`，
/// 并用 `tauri::async_runtime::spawn_blocking` 把同步的 rusqlite 调用挪出 worker。
/// 这一条留到 W3（Task 7 命令层）落地。
pub fn conn(pool: &DbPool) -> Result<DbConn, String> {
    pool.get().map_err(|e| format!("取数据库连接失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("test.db");
        let pool = open(&path).expect("打开数据库");
        (dir, pool)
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
        // 同 IP 同 fingerprint → 拒绝
        let err = conn.execute(
            "INSERT INTO material (ip_id, source, title, fingerprint) VALUES (1, 'rss', '标题2', 'fp1')",
            [],
        );
        assert!(err.is_err(), "同 IP 重复 fingerprint 应被唯一索引拒绝");
        // 不同 IP 同 fingerprint → 允许（第二个 IP 复用同一 RSS 源是合法的）
        conn.execute(
            "INSERT INTO material (ip_id, source, title, fingerprint) VALUES (2, 'rss', '标题3', 'fp1')",
            [],
        )
        .expect("不同 IP 同 fingerprint 应允许");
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
        // 同 IP 同周期 digest → 拒绝
        let err = conn.execute(
            "INSERT INTO feedback_digest (ip_id, period, summary, directives) VALUES (1, '2026-W49', 's2', 'd2')",
            [],
        );
        assert!(err.is_err(), "同 IP 同周期的重复 digest 应被拒绝");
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
}
```

`src-tauri/src/infra/mod.rs`：

```rust
pub mod config;
pub mod db;
pub mod keyring;
```

- [x] **Step 2: 运行测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml infra::db -- --nocapture`
Expected: FAIL —— `mod config; mod keyring;` 尚不存在，或 `migrate` 未定义。

- [x] **Step 3: 补上 config 与 keyring 的空模块使其可编译**

`src-tauri/src/infra/config.rs` 与 `keyring.rs` 本 Task 先建占位（内容见 Task 4、Task 5），此处先写：

```rust
// config.rs 占位，Task 4 填充
```

```rust
// keyring.rs 占位，Task 5 填充
```

- [x] **Step 4: 运行测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml infra::db -- --nocapture`
Expected: PASS，19 个测试全绿（含 CHECK 约束、唯一约束、DDL 一致性、并发首启、失败回滚、快速失败、每连接 PRAGMA、空跑不取写锁、迁移文件必须全部注册进 MIGRATIONS）。

- [x] **Step 5: 提交**

```bash
git add src-tauri/src/infra
git commit -m "feat(infra): SQLite 连接池、PRAGMA 配置与幂等迁移执行器"
```

### 计划缺陷 A：并发首启会让应用启动失败（已在 Task 1 加依赖，此处定方案）

`migrate()` 原本是「SELECT 已应用版本 → 执行 → INSERT schema_version」，全程无写锁。两个进程同时首次启动（用户双击两次、更新后重启窗口）会同时读到空版本表并同时 `CREATE TABLE`，后者报 `table ip_profile already exists`，应用起不来。

**修正方案（已实测）**：`migrate()` 改用 `BEGIN IMMEDIATE` 立即取写锁，版本记录用 `INSERT OR IGNORE` 幂等写入，拿锁后重查一次版本。**实现上用 rusqlite 的 `Transaction::new_unchecked(&Connection, TransactionBehavior::Immediate)`**——它接受 `&Connection`（原注释说"`transaction_with_behavior` 要 `&mut Connection`"是错的），且 `commit()` 失败时 `tx` 被 drop → `Drop` → `finish_()` → 自动 `ROLLBACK`。

> **为什么不能手写 `BEGIN`/`COMMIT`/`ROLLBACK`**：手写版在 `COMMIT` 失败时只 `?` 返回，会留下**悬空事务与未释放的写锁**。连接带着未提交事务回到连接池后，该连接后续所有写入都落进别人的事务；二次 `migrate()` 会因"在悬空事务里看得见 v1"而**谎报成功**，迁移却从未落盘。用延迟外键制造 COMMIT 失败即可复现。单元测试 `transaction_commit_failure_rolls_back_automatically` 守着这条不变量。

实测对照（同一库文件 4 线程并发跑迁移）：
- DEFERRED 版：8 次跑有 1 次出现 3/4 线程失败（`table ip_profile already exists`）
- IMMEDIATE 版：10 次跑全部通过

**单实例锁**：`src-tauri/Cargo.toml` 已加 `tauri-plugin-single-instance = "2"` 依赖。插件装配在 Task 7 落地，在 `lib.rs` 的 `setup` 之前：

```rust
.plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
    let _ = app.get_webview_window("main").map(|w| { let _ = w.set_focus(); });
}))
```

### 计划缺陷 B：`schema_version` DDL 双份维护（已在 Task 1 定方案）

`001_init.sql` 里有一份 `CREATE TABLE IF NOT EXISTS schema_version`，`infra/db.rs::migrate()` 里还要建一份（因为必须先查版本号，存在鸡生蛋问题）。两份必须逐字一致，否则结构漂移且不会报错。

**修正方案（已实测）**：DDL 提成生产代码里的**共享常量** `db::SCHEMA_VERSION_DDL`，`migrate()` 与单元测试 `schema_version_ddl_matches_migration_file` 引用**同一份**；测试读取 `migrations/001_init.sql`，抽出其中 `schema_version` 的 CREATE 语句，与该常量做归一化空白后的字符串比较，不一致就 fail。归一化规则：去注释行、压缩所有空白、转小写。

> **不要把 DDL 抄进测试体**：那样测试比的是"测试内的副本 vs 迁移文件"，而生产代码用的是另一份——改坏生产代码测试照样通过，是一道**失效的守卫**。

### M1：`conn()` 是阻塞调用（W3 / Task 7 处理）

`db::conn()` 内部是 `pool.get()`（阻塞等待连接）。Tauri command 跑在 tokio worker 上，直接在 `async fn` 里调会阻塞 worker 线程。

**涉及数据库的命令必须写成 `async fn`，并用 `tauri::async_runtime::spawn_blocking` 把同步的 rusqlite 调用挪出 worker**（Task 7 命令层落地，本轮只在 `db::conn()` 上留注释提示）。

### 唯一约束与 upsert 约定（后续切片照此实现）

`001_init.sql` 给下列表加了唯一约束，**重复写入会抛 UNIQUE 错误**。S2 采集、S5 发布回填、S7 复盘必须用 upsert：

| 表 | 冲突目标 | 重复写入时的正确做法 |
|---|---|---|
| `material` | `(ip_id, fingerprint)` | `INSERT ... ON CONFLICT(ip_id, fingerprint) DO UPDATE SET hot_score=excluded.hot_score, content=excluded.content`——采集到更新素材时刷新内容与热度，不新增行 |
| `publish_record` | `(article_id, platform)` | `INSERT ... ON CONFLICT(article_id, platform) DO UPDATE SET views=excluded.views, likes=excluded.likes, ...`——数据回填是更新，不是追加，避免数值重复累加 |
| `feedback_digest` | `(ip_id, period)` | `INSERT ... ON CONFLICT(ip_id, period) DO UPDATE SET summary=excluded.summary, directives=excluded.directives`——同周期重跑 digest 是覆盖 |
| `comment` | `(record_id, external_id)` | 平台来源：`ON CONFLICT(record_id, external_id) DO UPDATE`——同 `external_id` 视为同一条评论的更新 |
| `comment` | `(record_id, content) WHERE external_id IS NULL` | 手动来源：`ON CONFLICT(record_id, content) WHERE external_id IS NULL DO UPDATE`——见下方说明 |

> **手动评论的 upsert 写法（实测可行，勿再用「先 SELECT 查重再 INSERT」）**：
>
> ```sql
> INSERT INTO comment(record_id, external_id, content) VALUES (?, ?, ?)
> ON CONFLICT(record_id, content) WHERE external_id IS NULL
> DO UPDATE SET content = excluded.content
> ```
>
> SQLite **支持**在冲突目标里带上部分索引的谓词（`WHERE external_id IS NULL`）。
> 冲突目标必须与索引谓词**完全一致**：写成 `ON CONFLICT(record_id, content)`（漏掉 WHERE 子句）
> 会报 `ON CONFLICT clause does not match any PRIMARY KEY or UNIQUE constraint`。
>
> 「先 `SELECT` 查重、再 `INSERT`」是 TOCTOU 竞态——并发导入两条相同的手动评论时，
> 两条都通过 SELECT 检查，后一条仍会撞唯一约束报错。带谓词的 `ON CONFLICT` 由数据库原子仲裁，天然免疫。

> `001_init.sql` 已定稿，后续切片只能通过新增 `002_*.sql` 迁移改结构，**不能再改 001**。

---

## Task 4: 设置存储（infra/config.rs）

**Files:**
- Create: `src-tauri/src/infra/config.rs`

- [x] **Step 1: 写失败的测试**

```rust
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// 长文生成模型的默认 endpoint。
pub const DEFAULT_LLM_BASE_URL: &str = "http://192.168.18.14:11434/v1";
/// 钥匙串服务名（Windows 凭据管理器的 target 前缀）。
pub const DEFAULT_KEYRING_SERVICE: &str = "com.lumen.personip";
/// 长文生成模型的默认模型名。
pub const DEFAULT_LLM_MODEL: &str = "qwen3:14b";
/// 轻量任务模型的默认模型名（评论打标、摘要）。
pub const DEFAULT_LLM_LIGHT_MODEL: &str = "qwen2.5:7b-instruct";
/// 长文生成模型在系统钥匙串里的条目名。
pub const DEFAULT_LLM_KEYRING_USER: &str = "llm-primary";
/// 轻量任务模型在系统钥匙串里的条目名。
pub const DEFAULT_LLM_LIGHT_KEYRING_USER: &str = "llm-light";

/// 应用设置。API Key 不落此处，只存钥匙串里的引用名。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// 长文生成模型配置
    pub llm: LlmConfig,
    /// 轻量任务模型配置（评论打标、摘要）
    pub llm_light: LlmConfig,
    /// 是否让模型输出推理过程（仅调试用）
    pub show_reasoning: bool,
    /// 单篇文章 token 上限
    pub max_tokens_per_article: u32,
    /// 单日调用次数上限
    pub max_calls_per_day: u32,
    /// 采集请求间隔（秒），不得小于 2
    pub fetch_interval_secs: u64,
    /// 各定时任务开关
    pub schedule: ScheduleConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", from = "LlmConfigWire")]
pub struct LlmConfig {
    pub base_url: String,
    pub model: String,
    /// 钥匙串中存放密钥的服务名 + 账号名，前端永远拿不到明文
    pub keyring_service: String,
    pub keyring_user: String,
    pub temperature: f32,
    pub timeout_secs: u64,
}

/// 反序列化用的中间结构。
///
/// 为什么需要它：`model` / `keyring_user` 与「角色」有关（主模型 vs 轻量模型），
/// 两者的默认值不同。若 `LlmConfig` 直接用容器级 `#[serde(default)]`，
/// 缺失字段会填成 `LlmConfig::default()` 的值，于是配置里只写了 `llmLight` 的部分字段时，
/// 剩下的字段会继承**主模型**的值——轻量模型会去读主模型的钥匙串条目（`llm-primary`）。
///
/// 这里让**缺失的 model / keyring_user 一律是空串**（"未指定"），
/// 再由 `Settings::normalize()` 按角色补齐；
/// 同时 `LlmConfig::default()` 保持返回主模型的可用值，可以单独使用。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct LlmConfigWire {
    base_url: String,
    model: String,
    keyring_service: String,
    keyring_user: String,
    temperature: f32,
    timeout_secs: u64,
}

impl Default for LlmConfigWire {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_LLM_BASE_URL.to_string(),
            model: String::new(),
            keyring_service: DEFAULT_KEYRING_SERVICE.to_string(),
            keyring_user: String::new(),
            temperature: 0.7,
            timeout_secs: 300,
        }
    }
}

impl From<LlmConfigWire> for LlmConfig {
    fn from(w: LlmConfigWire) -> Self {
        Self {
            base_url: w.base_url,
            model: w.model,
            keyring_service: w.keyring_service,
            keyring_user: w.keyring_user,
            temperature: w.temperature,
            timeout_secs: w.timeout_secs,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ScheduleConfig {
    pub collect_enabled: bool,
    pub fetch_stats_enabled: bool,
    pub digest_enabled: bool,
    pub backup_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            llm: LlmConfig {
                model: DEFAULT_LLM_MODEL.to_string(),
                keyring_user: DEFAULT_LLM_KEYRING_USER.to_string(),
                ..LlmConfig::default()
            },
            // 轻量模型用于评论打标/摘要：小模型 + **独立的钥匙串条目**。
            // 密钥条目必须分开（keyring_user 不同）；
            // endpoint 可以与主模型共用——本项目默认就指向同一台 Ollama。
            llm_light: LlmConfig {
                model: DEFAULT_LLM_LIGHT_MODEL.to_string(),
                keyring_user: DEFAULT_LLM_LIGHT_KEYRING_USER.to_string(),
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

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_LLM_BASE_URL.to_string(),
            // 默认给**主模型**的值：`LlmConfig::default()` 要能单独用。
            // 「部分 llmLight 不继承主模型」由 LlmConfigWire 保证（反序列化缺失 → 空串）。
            model: DEFAULT_LLM_MODEL.to_string(),
            keyring_service: DEFAULT_KEYRING_SERVICE.to_string(),
            keyring_user: DEFAULT_LLM_KEYRING_USER.to_string(),
            temperature: 0.7,
            timeout_secs: 300,
        }
    }
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self {
            collect_enabled: true,
            fetch_stats_enabled: true,
            digest_enabled: true,
            backup_enabled: true,
        }
    }
}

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
        // 角色相关字段的回落：空串 = 未指定。
        // 配置文件里只写了部分字段时，不能让轻量模型继承主模型的模型名/钥匙串条目。
        if self.llm.model.trim().is_empty() {
            self.llm.model = DEFAULT_LLM_MODEL.to_string();
        }
        if self.llm.keyring_user.trim().is_empty() {
            self.llm.keyring_user = DEFAULT_LLM_KEYRING_USER.to_string();
        }
        if self.llm_light.model.trim().is_empty() {
            self.llm_light.model = DEFAULT_LLM_LIGHT_MODEL.to_string();
        }
        if self.llm_light.keyring_user.trim().is_empty() {
            self.llm_light.keyring_user = DEFAULT_LLM_LIGHT_KEYRING_USER.to_string();
        }
    }
}

/// 设置文件读写。文件缺失或损坏时回落到默认值，不让应用起不来。
#[derive(Clone)]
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
    ///
    /// 返回**实际写盘的内容**（已归一化）——调用方必须用返回值更新内存状态，
    /// 否则内存里留的是归一化前的旧值（例如采集间隔 0），与磁盘不一致。
    pub fn save(&self, settings: &Settings) -> Result<Settings, String> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建设置目录失败 ({}): {e}", parent.display()))?;
        }
        let mut normalized = settings.clone();
        normalized.normalize();
        let text = serde_json::to_string_pretty(&normalized)
            .map_err(|e| format!("序列化设置失败: {e}"))?;
        cleanup_stale_tmp_files(&self.path, STALE_TMP_MAX_AGE);
        let tmp = unique_tmp_path(&self.path);
        std::fs::write(&tmp, text)
            .map_err(|e| format!("写入临时设置文件失败 ({}): {e}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("替换设置文件失败 ({}): {e}", self.path.display())
        })?;
        Ok(normalized)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// 崩溃残留的临时设置文件的回收阈值：1 小时。
///
/// 小于它的临时文件可能是别的进程正在写的，不能删。
const STALE_TMP_MAX_AGE: Duration = Duration::from_secs(3600);

/// 清理上次崩溃残留的临时设置文件。
///
/// 正常路径下 `save` 会 `remove_file` 掉自己的临时文件；
/// 但进程被强杀/断电时临时文件会残留，而唯一命名让残留只增不减。
///
/// 只删「同目录 +（名字含 `.tmp.` **或**是旧版固定临时名 `{stem}.tmp`）+ 修改时间早于 `max_age`」的，
/// 避免误删其它进程正在写的临时文件。
///
/// `max_age` 以参数注入：生产传 1 小时，测试传 0（秒），
/// 这样测试不必改文件 mtime，也不用引入 `filetime` 之类的依赖。
fn cleanup_stale_tmp_files(path: &Path, max_age: Duration) {
    let Some(dir) = path.parent() else { return };
    if dir.as_os_str().is_empty() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    // 系统时钟异常（早于 UNIX 纪元）时 checked_sub 返回 None —— 宁可不清理，也不能误删。
    let Some(cutoff) = std::time::SystemTime::now().checked_sub(max_age) else {
        return;
    };
    // 老版本（唯一命名改造之前）用的是固定临时名 `{stem}.tmp`，没有 `.tmp.` 后缀。
    // 它同样可能是崩溃残留，一并回收——但用精确相等判断，不放宽成 contains(".tmp")。
    let legacy_tmp_name = path
        .file_name()
        .map(|s| format!("{}.tmp", s.to_string_lossy()))
        .unwrap_or_default();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name != legacy_tmp_name && !name.contains(".tmp.") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else { continue };
        if modified < cutoff {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// 临时文件名的进程内计数器。与 pid + 纳秒时间戳一起保证临时文件名唯一——
/// 固定文件名在并发保存时会互相踩（后写的截断先写的，先写的 rename 走的是后写的内容）。
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_tmp_path(path: &Path) -> PathBuf {
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stem = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "settings".to_string());
    path.with_file_name(format!("{stem}.tmp.{}.{nanos}.{seq}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_are_sane() {
        let s = Settings::default();
        assert_eq!(s.fetch_interval_secs, 2, "采集间隔不得低于 2 秒");
        assert_eq!(s.llm.timeout_secs, 300, "本地大模型冷启动慢，超时须给足");
        assert!(s.llm.base_url.starts_with("http"));
    }

    #[test]
    fn round_trip_preserves_fields() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let store = SettingsStore::new(dir.path().join("settings.json"));
        let mut s = Settings::default();
        s.llm.model = "qwen3:30b".to_string();
        s.show_reasoning = true;
        store.save(&s).expect("保存设置");
        let loaded = store.load();
        assert_eq!(loaded.llm.model, "qwen3:30b");
        assert!(loaded.show_reasoning);
    }

    #[test]
    fn missing_file_falls_back_to_default() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let store = SettingsStore::new(dir.path().join("none.json"));
        assert_eq!(store.load(), Settings::default());
    }

    #[test]
    fn corrupt_file_falls_back_to_default() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("bad.json");
        std::fs::write(&path, "{ 不是合法 JSON").expect("写坏文件");
        let store = SettingsStore::new(path);
        assert_eq!(store.load(), Settings::default());
    }

    #[test]
    fn serializes_to_camel_case_for_frontend() {
        let text = serde_json::to_string(&Settings::default()).expect("序列化");
        assert!(text.contains("maxTokensPerArticle"), "前端读 camelCase 字段");
        assert!(text.contains("llmLight"));
    }

    /// 采集间隔不得被写成 0（等于无限速抓取源站）。
    #[test]
    fn fetch_interval_is_clamped_to_minimum() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let store = SettingsStore::new(dir.path().join("settings.json"));
        let s = Settings {
            fetch_interval_secs: 0,
            ..Default::default()
        };
        store.save(&s).expect("保存设置");
        let loaded = store.load();
        assert_eq!(
            loaded.fetch_interval_secs, MIN_FETCH_INTERVAL_SECS,
            "保存时越界值应被夹到最小间隔"
        );

        // 直接手改文件写 0，读回来也必须被夹住。
        let path = store.path().to_path_buf();
        std::fs::write(&path, r#"{"fetchIntervalSecs":0}"#).expect("手写配置");
        let loaded = store.load();
        assert_eq!(
            loaded.fetch_interval_secs, MIN_FETCH_INTERVAL_SECS,
            "读取时越界值也必须被夹住"
        );
    }

    /// 轻量模型与主模型必须分开：不同模型名，不同钥匙串条目。
    #[test]
    fn llm_light_is_separate_from_main_model() {
        let s = Settings::default();
        assert_eq!(s.llm.model, DEFAULT_LLM_MODEL);
        assert_eq!(s.llm_light.model, DEFAULT_LLM_LIGHT_MODEL);
        assert_ne!(s.llm.keyring_user, s.llm_light.keyring_user);
        assert_eq!(s.llm.keyring_user, DEFAULT_LLM_KEYRING_USER);
        assert_eq!(s.llm_light.keyring_user, DEFAULT_LLM_LIGHT_KEYRING_USER);
    }

    /// 配置文件里只写了 llmLight 的部分字段时，剩下的字段**不能**继承主模型的值——
    /// 尤其 keyring_user：继承成 "llm-primary" 会让轻量模型去读主模型的钥匙串条目。
    #[test]
    fn partial_llm_light_object_does_not_inherit_primary_defaults() {
        let s: Settings = serde_json::from_str(r#"{"llmLight":{"model":"x"}}"#).expect("解析");
        let mut s = s;
        s.normalize();
        assert_eq!(s.llm_light.keyring_user, DEFAULT_LLM_LIGHT_KEYRING_USER);
        assert_eq!(s.llm_light.model, "x", "显式指定的值应保留");
        assert_eq!(s.llm.keyring_user, DEFAULT_LLM_KEYRING_USER);
        assert_eq!(s.llm.model, DEFAULT_LLM_MODEL);
    }

    /// 整个 llmLight 对象缺失时，走 Settings::default() 的值。
    #[test]
    fn missing_llm_light_object_uses_light_defaults() {
        let s: Settings = serde_json::from_str("{}").expect("解析");
        assert_eq!(s.llm_light.keyring_user, DEFAULT_LLM_LIGHT_KEYRING_USER);
        assert_eq!(s.llm_light.model, DEFAULT_LLM_LIGHT_MODEL);
    }

    /// `LlmConfig::default()` 要能**单独使用**——model 与 keyring_user 都不能是空串。
    /// 空串只在反序列化「未指定」时出现。
    #[test]
    fn llm_config_default_is_directly_usable() {
        let c = LlmConfig::default();
        assert_eq!(c.model, DEFAULT_LLM_MODEL);
        assert_eq!(c.keyring_user, DEFAULT_LLM_KEYRING_USER);
        assert!(!c.model.is_empty());
        assert!(!c.keyring_user.is_empty());
    }

    /// 崩溃残留的临时文件会被回收。
    ///
    /// 阈值以参数注入：生产调用传 1 小时，测试传 0（秒）。
    /// 这样测试不必改文件 mtime，也不用引入 `filetime` 之类的依赖。
    #[test]
    fn stale_tmp_files_are_cleaned_up_on_save() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("settings.json");
        let store = SettingsStore::new(path.clone());
        // 造一个"很久以前"残留的临时文件（阈值取 0，任何残留都算过期）。
        let stale = dir.path().join("settings.json.tmp.999.1.0");
        std::fs::write(&stale, "{}").expect("写残留文件");
        cleanup_stale_tmp_files(&path, std::time::Duration::from_secs(0));
        assert!(!stale.exists(), "过期残留的临时文件应被清理");
        // 正常保存路径不受影响：不会误删自己的临时文件，落盘后也不留残留。
        store.save(&Settings::default()).expect("保存设置");
        assert!(path.exists(), "保存应成功");
    }

    /// 旧版本（唯一命名改造之前）的固定临时名 `settings.json.tmp` 同样是崩溃残留，
    /// 也必须被回收——它没有 `.tmp.` 后缀，只靠 contains(".tmp.") 匹配不到。
    #[test]
    fn legacy_fixed_name_tmp_file_is_cleaned_up() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("settings.json");
        // 老版本写盘时用的固定临时名（无 `.tmp.` 后缀）。
        let legacy = dir.path().join("settings.json.tmp");
        std::fs::write(&legacy, "{}").expect("写旧版残留文件");
        cleanup_stale_tmp_files(&path, std::time::Duration::from_secs(0));
        assert!(!legacy.exists(), "旧版固定名残留的临时文件应被清理");
    }

    /// 未过期的临时文件**不能**被删——它可能是另一个进程正在写的。
    ///
    /// 现有三个相关测试全部用 `max_age = 0`（删光），也就是说：
    /// 把年龄判断整段删掉，所有测试依然全绿，而生产行为退化成
    /// 「每次保存都删掉同目录所有 `.tmp.` 文件」，包括别人正在写的那个。
    #[test]
    fn fresh_tmp_files_are_kept() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("settings.json");
        let fresh = dir.path().join("settings.json.tmp.123.1.0");
        std::fs::write(&fresh, "{}").expect("写临时文件");
        cleanup_stale_tmp_files(&path, std::time::Duration::from_secs(3600));
        assert!(
            fresh.exists(),
            "未过期的临时文件可能是别的进程正在写的，不能删"
        );
    }

    /// 原子写：保存后不留临时文件，且内容是完整的一份 JSON。
    #[test]
    fn save_is_atomic_and_leaves_no_tmp_file() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("settings.json");
        let store = SettingsStore::new(path.clone());
        store.save(&Settings::default()).expect("保存设置");

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .expect("读目录")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "不应留下临时文件，实际: {leftovers:?}");

        let text = std::fs::read_to_string(&path).expect("读回设置文件");
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("应是完整 JSON");
        assert!(parsed.get("llm").is_some(), "落盘内容应完整，实际: {text}");
    }

    /// 单个字段类型写错不应让整份配置静默归零——文件保持原样，
    /// 读回时退回默认值并留下 warn 日志（这里只断言行为，不抓日志）。
    #[test]
    fn bad_single_field_falls_back_to_defaults_without_data_loss() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("settings.json");
        let store = SettingsStore::new(path.clone());
        let mut s = Settings::default();
        s.llm.model = "m1".to_string();
        store.save(&s).expect("保存设置");

        // 模拟用户手改出一个类型错误的字段。
        let text = std::fs::read_to_string(&path).expect("读设置");
        let broken = text.replace("\"maxTokensPerArticle\": 4096", "\"maxTokensPerArticle\": \"oops\"");
        std::fs::write(&path, broken).expect("写坏字段");

        let loaded = store.load();
        assert_eq!(loaded.llm.model, "qwen3:14b", "解析失败应整体退回默认值");
        // 坏文件不被自动改写，用户还能手工修复。
        let after = std::fs::read_to_string(&path).expect("读设置");
        assert!(after.contains("oops"), "不应擅自改写用户的配置文件");
    }

    /// `normalize()` 的文档承诺"把越界字段拉回合法范围"——
    /// 每个被承诺的字段都要真的被夹住。
    #[test]
    fn normalize_clamps_every_out_of_range_field() {
        let mut s = Settings {
            fetch_interval_secs: 0,
            max_tokens_per_article: 0,
            max_calls_per_day: 0,
            ..Default::default()
        };
        s.llm.timeout_secs = 0;
        s.llm_light.timeout_secs = 0;
        s.llm.temperature = 5.0;
        s.llm_light.temperature = -1.0;
        s.normalize();
        assert_eq!(s.fetch_interval_secs, MIN_FETCH_INTERVAL_SECS);
        assert_eq!(s.max_tokens_per_article, MIN_TOKENS_PER_ARTICLE);
        assert_eq!(s.max_calls_per_day, MIN_CALLS_PER_DAY);
        assert_eq!(s.llm.timeout_secs, MIN_TIMEOUT_SECS);
        assert_eq!(s.llm_light.timeout_secs, MIN_TIMEOUT_SECS);
        assert_eq!(s.llm.temperature, 2.0);
        assert_eq!(s.llm_light.temperature, 0.0);
    }

    /// `save()` 必须返回**实际写盘的那份**（已归一化），
    /// 否则调用方手里的内存状态与磁盘不一致（界面显示 0、实际生效 2）。
    #[test]
    fn save_returns_the_normalized_content_it_wrote() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let store = SettingsStore::new(dir.path().join("settings.json"));
        let s = Settings {
            fetch_interval_secs: 0,
            ..Default::default()
        };
        let written = store.save(&s).expect("保存设置");
        assert_eq!(written.fetch_interval_secs, MIN_FETCH_INTERVAL_SECS);
        // 磁盘上的内容必须与返回值一致
        let loaded = store.load();
        assert_eq!(loaded.fetch_interval_secs, MIN_FETCH_INTERVAL_SECS);
        assert_eq!(loaded, written, "返回值必须与磁盘内容一致");
    }

    /// `Settings` 的序列化键集是**钉死的**：只允许出现下面这 7 个键。
    ///
    /// 守的是头号硬约束：API Key 只能进系统钥匙串，绝不能落到前端或配置文件。
    /// 若有人往 `Settings` 里加 `pub api_key: String`，这条会红——
    /// 否则它会被 `get_settings` 原样送到前端，并被 `save` 明文写进 settings.json，
    /// 而现有测试**全部不会红**。
    #[test]
    fn settings_serialized_keys_are_exactly_the_allowed_set() {
        let v = serde_json::to_value(Settings::default()).expect("序列化");
        let obj = v.as_object().expect("应是对象");
        let mut keys: Vec<&str> = obj.keys().map(|k| k.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "fetchIntervalSecs",
                "llm",
                "llmLight",
                "maxCallsPerDay",
                "maxTokensPerArticle",
                "schedule",
                "showReasoning",
            ],
            "Settings 的字段集被改动：新增字段必须先确认它不是明文密钥"
        );

        // 嵌套的 LlmConfig 同样钉死：只能有钥匙串**引用名**，不能有明文密钥。
        let llm = v.get("llm").expect("llm 字段");
        let lobj = llm.as_object().expect("llm 应是对象");
        let mut lkeys: Vec<&str> = lobj.keys().map(|k| k.as_str()).collect();
        lkeys.sort_unstable();
        assert_eq!(
            lkeys,
            [
                "baseUrl",
                "keyringService",
                "keyringUser",
                "model",
                "temperature",
                "timeoutSecs",
            ],
            "LlmConfig 只能有钥匙串引用名，不能有明文密钥"
        );
    }
}
```

- [x] **Step 2: 运行测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml infra::config -- --nocapture`
Expected: FAIL —— `Settings` 未定义。

- [x] **Step 3: 确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml infra::config -- --nocapture`
Expected: PASS，18 个测试全绿（含字段规范化夹取、原子写、轻量模型独立配置、normalize 补齐越界字段、save 返回写盘内容、LlmConfig 默认值可直接用、崩溃残留 tmp 回收含旧版固定名、未过期的临时文件不能被删、Settings 序列化键集钉死）。

- [x] **Step 4: 提交**

```bash
git add src-tauri/src/infra/config.rs
git commit -m "feat(infra): 设置文件读写与默认值兜底"
```

---

## Task 5: 密钥存储（infra/keyring.rs）

**Files:**
- Create: `src-tauri/src/infra/keyring.rs`

- [x] **Step 1: 写实现**

```rust
use keyring::Entry;

/// 系统钥匙串读写。密钥明文只存在于钥匙串，配置文件里只留服务名与账号名。
pub fn set_secret(service: &str, user: &str, secret: &str) -> Result<(), String> {
    Entry::new(service, user)
        .map_err(|e| format!("打开钥匙串条目失败: {e}"))?
        .set_password(secret)
        .map_err(|e| format!("写入钥匙串失败: {e}"))
}

pub fn get_secret(service: &str, user: &str) -> Result<String, String> {
    Entry::new(service, user)
        .map_err(|e| format!("打开钥匙串条目失败: {e}"))?
        .get_password()
        .map_err(|e| format!("读取钥匙串失败: {e}"))
}

pub fn delete_secret(service: &str, user: &str) -> Result<(), String> {
    Entry::new(service, user)
        .map_err(|e| format!("打开钥匙串条目失败: {e}"))?
        .delete_credential()
        .map_err(|e| format!("删除钥匙串条目失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 钥匙串依赖操作系统凭据库，在 CI / 无头环境可能不可用，
    /// 故只做不依赖系统能力的健全性检查，实际读写在应用内手工验证。
    #[test]
    fn error_messages_are_human_readable() {
        let err = get_secret("com.lumen.personip.test", "nonexistent-entry-xyz")
            .unwrap_err();
        assert!(err.contains("钥匙串"), "错误文案须含「钥匙串」，实际: {err}");
    }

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
}
```

- [x] **Step 2: 运行测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml infra::keyring -- --nocapture`
Expected: PASS，2 个测试全绿（错误文案 + 真实 set/get/delete 往返）。

- [x] **Step 3: 提交**

```bash
git add src-tauri/src/infra/keyring.rs
git commit -m "feat(infra): 系统钥匙串存取 API Key"
```

---

## Task 6: 数据模型（models.rs）

**Files:**
- Create: `src-tauri/src/models.rs`
- Create: `src-tauri/tests/model_defaults.rs`（集成测试：默认值必须真的能入库）

> **必读（N11）：带 CHECK 约束的字段不能用 `derive(Default)`。**
> `Article` / `PublishRecord` / `TaskRun` / `SourceConfig` 若 `#[derive(Default)]`，
> 则 `status` / `platform` / `kind` 默认是空串 `""`，而 CHECK 不接受空串——
> 命令层用 `..Default::default()` 组装实体入库会抛一条难懂的 CHECK 错误。
> 这四个类型改为**手写 `impl Default`**（逐字段列出，不要写 `..Default::default()`，那会无限递归）。
>
> | 类型 | 字段 | 默认值 |
> |---|---|---|
> | `Article` | `status` | `"draft"` |
> | `PublishRecord` | `platform` | `"wechat"` |
> | `TaskRun` | `status` | `"queued"` |
> | `SourceConfig` | `kind` | `"rss"` |
> | `SourceConfig` | `enabled` | `true` |
> | `PromptVersion` | `is_active` | `false`（derive 默认即 `false`，符合预期，无需手写） |
>
> `Comment` 增加 `external_id: Option<String>` 字段（平台侧评论 id，手动录入为 `None`），与 `001_init.sql` 的 `comment` 表对齐。

- [x] **Step 1: 写模型**

```rust
use serde::{Deserialize, Serialize};

/// 所有实体统一 camelCase 出参，前端 `src/types/models.ts` 与之一一对应
/// （前端类型定义在 S0 Task 8 建立）。

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct IpProfile {
    pub id: i64,
    pub name: String,
    pub domain: String,
    pub persona: String,
    pub tone: Option<String>,
    pub audience: Option<String>,
    pub fixed_views: Option<String>,
    pub catchphrases: Option<String>,
    pub ending_tpl: Option<String>,
    pub banned_topics: Option<String>,
    pub banned_words: Option<String>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Material {
    pub id: i64,
    pub ip_id: i64,
    pub source: String,
    pub source_id: Option<i64>,
    pub url: Option<String>,
    pub title: String,
    pub summary: Option<String>,
    pub content: Option<String>,
    pub category: Option<String>,
    pub hot_score: f64,
    pub used_count: i64,
    pub fingerprint: Option<String>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
}

/// `source` 有 CHECK 约束（'rss'/'manual'/'api'），不能用 derive(Default) 的空串。
/// 素材入库时大概率来自采集器，默认按 'rss' 处理。
impl Default for Material {
    fn default() -> Self {
        Self {
            id: 0,
            ip_id: 0,
            source: "rss".to_string(),
            source_id: None,
            url: None,
            title: String::new(),
            summary: None,
            content: None,
            category: None,
            hot_score: 0.0,
            used_count: 0,
            fingerprint: None,
            created_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Article {
    pub id: i64,
    pub ip_id: i64,
    pub material_id: Option<i64>,
    pub prompt_id: Option<i64>,
    pub title: String,
    pub content_md: String,
    pub variants: Option<String>,
    pub status: String,
    pub quality_note: Option<String>,
    pub content_words: i64,
    pub sim_score: f64,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub updated_at: Option<String>,
}

/// `status` 有 CHECK 约束，不能用 derive(Default) 的空串。
/// 注意：这里**不能**写 `..Default::default()`——那会无限递归。
/// 全部字段显式列出，或用 `..fields::default()` 之类的独立基结构。
impl Default for Article {
    fn default() -> Self {
        Self {
            id: 0,
            ip_id: 0,
            material_id: None,
            prompt_id: None,
            title: String::new(),
            content_md: String::new(),
            variants: None,
            status: "draft".to_string(),
            quality_note: None,
            content_words: 0,
            sim_score: 0.0,
            created_at: None,
            updated_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PublishRecord {
    pub id: i64,
    pub article_id: i64,
    pub platform: String,
    pub url: Option<String>,
    pub published_at: Option<String>,
    pub views: i64,
    pub likes: i64,
    pub saves: i64,
    pub shares: i64,
    pub fans: i64,
    pub fetched_at: Option<String>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
}

/// `platform` 有 CHECK 约束，不能用 derive(Default) 的空串。
impl Default for PublishRecord {
    fn default() -> Self {
        Self {
            id: 0,
            article_id: 0,
            platform: "wechat".to_string(),
            url: None,
            published_at: None,
            views: 0,
            likes: 0,
            saves: 0,
            shares: 0,
            fans: 0,
            fetched_at: None,
            created_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub id: i64,
    pub record_id: i64,
    /// 平台侧评论 id；手动录入为 None。去重靠它，不靠 content。
    pub external_id: Option<String>,
    pub content: String,
    pub sentiment: Option<String>,
    pub intent: Option<String>,
    pub topic: Option<String>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackDigest {
    pub id: i64,
    pub ip_id: i64,
    pub period: String,
    pub summary: String,
    pub directives: String,
    pub top_topics: Option<String>,
    pub bad_topics: Option<String>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PromptVersion {
    pub id: i64,
    pub ip_id: i64,
    pub version: String,
    pub body: String,
    pub spec: Option<String>,
    pub is_active: bool,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TaskRun {
    pub id: i64,
    pub job: String,
    pub status: String,
    pub message: Option<String>,
    pub attempt: i64,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub started_at: Option<String>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub ended_at: Option<String>,
}

/// `status` 有 CHECK 约束，不能用 derive(Default) 的空串。
impl Default for TaskRun {
    fn default() -> Self {
        Self {
            id: 0,
            job: String::new(),
            status: "queued".to_string(),
            message: None,
            attempt: 0,
            started_at: None,
            ended_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SourceConfig {
    pub id: i64,
    pub kind: String,
    pub name: String,
    pub url: String,
    pub category: Option<String>,
    pub weight: f64,
    pub enabled: bool,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
}

/// `kind` 有 CHECK 约束；`enabled` 的 derive 默认 false 不合语义，应为 true。
impl Default for SourceConfig {
    fn default() -> Self {
        Self {
            id: 0,
            kind: "rss".to_string(),
            name: String::new(),
            url: String::new(),
            category: None,
            weight: 1.0,
            enabled: true,
            created_at: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn article_serializes_camel_case() {
        let a = Article {
            id: 1,
            ip_id: 2,
            material_id: Some(3),
            title: "标题".into(),
            content_md: "正文".into(),
            content_words: 123,
            status: "draft".into(),
            ..Default::default()
        };
        let text = serde_json::to_string(&a).expect("序列化");
        assert!(text.contains("\"contentMd\""), "实际: {text}");
        assert!(text.contains("\"contentWords\""));
        assert!(text.contains("\"materialId\""));
    }

    #[test]
    fn prompt_version_is_active_is_bool() {
        let p = PromptVersion { is_active: true, ..Default::default() };
        let text = serde_json::to_string(&p).expect("序列化");
        assert!(text.contains("\"isActive\":true"), "实际: {text}");
    }

    #[test]
    fn article_round_trips() {
        let a = Article { id: 7, title: "T".into(), content_words: 42, ..Default::default() };
        let back: Article = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert_eq!(back, a);
    }

    /// N11 的直接护栏：带 CHECK 约束的字段，其默认值必须**本身就是合法枚举值**。
    /// 否则命令层用 `..Default::default()` 组装实体入库时，会抛一条难懂的 CHECK 错误。
    #[test]
    fn defaulted_entities_use_check_valid_values() {
        assert_eq!(Article::default().status, "draft");
        assert_eq!(PublishRecord::default().platform, "wechat");
        assert_eq!(TaskRun::default().status, "queued");
        assert_eq!(SourceConfig::default().kind, "rss");
        assert!(SourceConfig::default().enabled);
        assert!(!PromptVersion::default().is_active);
        assert_eq!(Material::default().source, "rss");
        // comment 的三列 CHECK 约束：默认是 None（走 SQL NULL），必须是"未标注"而不是空串。
        assert!(Comment::default().sentiment.is_none());
        assert!(Comment::default().intent.is_none());
        assert!(Comment::default().topic.is_none());
    }

    /// 采集器按 models.rs 注释推荐的写法组装素材：
    /// `Material { ip_id: 1, title: "标题".into(), ..Default::default() }`。
    ///
    /// 这条写法必须能通过 `material.source` 的 CHECK 约束——
    /// 否则入库直接报错，且错误信息里**不出现 "Material" 字样**，排查成本极高。
    #[test]
    fn material_default_is_usable_with_struct_update_syntax() {
        let m = Material {
            ip_id: 1,
            title: "标题".into(),
            ..Default::default()
        };
        assert_eq!(
            m.source, "rss",
            "Material::default() 的 source 必须是合法枚举值，否则入库撞 CHECK 约束"
        );
    }

    /// `Comment` 的 `external_id` 必须是 `Option`——手动录入没有平台评论 id。
    #[test]
    fn comment_external_id_is_optional() {
        let c = Comment::default();
        assert!(c.external_id.is_none());
        let text = serde_json::to_string(&c).expect("序列化");
        assert!(text.contains("\"externalId\""), "实际: {text}");
    }

    /// 时间字段必须是 `Option`：`None` 表示「尚未持久化，交给 DB 默认值」，
    /// `Some(s)` 表示「DB 已经填了真实时间」。
    ///
    /// 用 `String` + 空串默认会让「忘了填」与「DB 没填」不可区分——
    /// 而空串会覆盖掉 DB 的 `datetime('now','localtime')` 默认值。
    #[test]
    fn timestamp_fields_are_optional() {
        assert!(IpProfile::default().created_at.is_none());
        assert!(IpProfile::default().updated_at.is_none());
        assert!(Material::default().created_at.is_none());
        assert!(Article::default().created_at.is_none());
        assert!(Article::default().updated_at.is_none());
        assert!(PublishRecord::default().created_at.is_none());
        assert!(Comment::default().created_at.is_none());
        assert!(FeedbackDigest::default().created_at.is_none());
        assert!(PromptVersion::default().created_at.is_none());
        assert!(SourceConfig::default().created_at.is_none());
        assert!(TaskRun::default().started_at.is_none());
        assert!(TaskRun::default().ended_at.is_none());
    }
}
```

- [x] **Step 2: 写集成测试：默认值必须真的能入库**

`src-tauri/tests/model_defaults.rs`：

```rust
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
```

> 这条集成测试用到了 `rusqlite::params!` 宏。`rusqlite` 已是直接依赖，无需改 Cargo.toml。
> `ip_desk_lib::models` / `ip_desk_lib::infra` 要能 pub 访问——由 Task 7 的 `pub mod models;` 保证
> （`infra` 在 Task 3 已经是 `pub mod infra;`）。

- [x] **Step 3: 运行测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: PASS，models.rs 的 7 个单元测试 + 集成测试 `model_defaults`（4 个用例）全绿。

> 集成测试需要 `pub mod models;`（Task 7 才有）。所以本 Task 先只写文件，
> Task 7 装配完 `lib.rs` 后再回来跑集成测试。**顺序：Task 6 写代码 → Task 7 装配 → 一起跑测试。**
>
> 实测（Task 6 + Task 7 一起装配后）：
> ```
> running 49 tests ... test result: ok. 49 passed; 0 failed
> running 4 tests  ... test result: ok. 4 passed; 0 failed
> ```
> 即 49 个单元测试（原有 38 + 第二轮 models 1 + config 2 + 第三轮 config 2 + 本轮 config 1 + 时间字段 Option 化 1 + S0 终审批次 A 护栏 4）+ 4 个集成测试 = 53 个，全绿。
>
> 批次 A 新增的 4 条护栏测试：
> - `db::tests::every_migration_file_is_registered` —— `migrations/` 里的文件必须都注册进 `MIGRATIONS`，漏一个就是静默不执行
> - `config::tests::fresh_tmp_files_are_kept` —— 未过期的临时文件不能被当残留回收掉
> - `config::tests::settings_serialized_keys_are_exactly_the_allowed_set` —— 序列化出去的键集钉死，防明文密钥混入 `settings.json`
> - `state::tests::concurrent_saves_keep_memory_and_disk_in_sync` —— 并发保存串行化，内存与磁盘保持一致
>
> 第三轮补的 comment 三列断言是加在**已有**测试 `defaulted_entities_use_check_valid_values` 里的，不新增测试数。

- [x] **Step 4: 提交**

Task 6 与 Task 7 紧密耦合（集成测试要靠 Task 7 的 `pub mod models;`），
实际实施时**合并为一次代码提交**：

```bash
git add src-tauri/src/models.rs src-tauri/tests/model_defaults.rs \
        src-tauri/src/state.rs src-tauri/src/commands \
        src-tauri/src/lib.rs src-tauri/src/infra/config.rs
git commit -m "feat(app): 实体模型、应用状态与设置命令"
```

---

## Task 7: 应用状态与设置命令

**Files:**
- Create: `src-tauri/src/state.rs`
- Create: `src-tauri/src/commands/mod.rs`
- Create: `src-tauri/src/commands/settings.rs`
- Modify: `src-tauri/src/lib.rs`
- Modify: `src-tauri/src/infra/config.rs`（`SettingsStore` 加 `#[derive(Clone)]`）
- Modify: `src-tauri/tauri.conf.json`（加 `plugins.updater` 段，否则启动即 panic）

- [x] **Step 1: 写 AppState**

> **前置改动**：给 `src-tauri/src/infra/config.rs` 的 `SettingsStore` 加 `#[derive(Clone)]`
> （它只含一个 `PathBuf`，可克隆）。命令层要把写盘动作移进 `spawn_blocking`，
> 需要把 store 克隆一份带进那个 `'static` 闭包。

`src-tauri/src/state.rs`：

```rust
use crate::infra::config::{Settings, SettingsStore};
use crate::infra::db::DbPool;
use std::sync::{Arc, Mutex, RwLock};

/// 全局应用状态。数据库连接池无锁共享；设置用 RwLock 以便运行时热更新。
///
/// `AppState` 是 `Clone` 的：字段全是 `Arc` / 克隆即引用计数 +1，
/// 命令层要把状态搬进 `spawn_blocking` 的 `'static` 闭包。
#[derive(Clone)]
pub struct AppState {
    db: DbPool,
    settings: Arc<RwLock<Settings>>,
    settings_store: SettingsStore,
    /// 保存串行化锁：把「写盘 + 写内存」放进同一个临界区。
    save_lock: Arc<Mutex<()>>,
}

impl AppState {
    pub fn new(db: DbPool, settings_store: SettingsStore) -> Self {
        let settings = settings_store.load();
        Self {
            db,
            settings: Arc::new(RwLock::new(settings)),
            settings_store,
            save_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn db(&self) -> &DbPool {
        &self.db
    }

    /// 读设置的快照，避免把 RwLock 借出命令边界。
    ///
    /// 锁中毒（某个持写锁的调用 panic 了）时**返回错误**，不静默回落默认值——
    /// 静默回落会让界面看起来"配置全丢了"，而用户重填保存时又会收到
    /// "设置锁已损坏"而无法恢复。
    pub fn settings(&self) -> Result<Settings, String> {
        self.settings
            .read()
            .map(|s| s.clone())
            .map_err(|_| "设置锁已损坏，无法读取配置".to_string())
    }

    /// 落盘设置并更新内存状态。**保存串行化**：并发保存会互相踩。
    ///
    /// 「写盘 + 更新内存」在 `save_lock` 临界区内完成，内存与磁盘不会分叉。
    ///
    /// 返回**实际写盘的那份**（已归一化）——调用方拿它回显，
    /// 否则界面显示的是归一化前的旧值（例如采集间隔 0），与实际生效值不一致。
    pub fn save_settings(&self, settings: Settings) -> Result<Settings, String> {
        // 持锁到「写盘 + 写内存」都完成为止。
        let _guard = self.save_lock.lock().map_err(|_| "保存锁已损坏".to_string())?;
        let normalized = self.settings_store.save(&settings)?;
        self.replace_settings(normalized.clone())?;
        Ok(normalized)
    }

    /// 只更新内存状态（磁盘已写好的前提下）。
    ///
    /// **私有**：外部调用方必须走 `save_settings`（它持 `save_lock` 临界区），
    /// 否则会绕过串行化，造成内存/磁盘分叉。
    fn replace_settings(&self, settings: Settings) -> Result<(), String> {
        let mut guard = self
            .settings
            .write()
            .map_err(|_| "设置锁已损坏".to_string())?;
        *guard = settings;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::config::MIN_FETCH_INTERVAL_SECS;

    /// 造一个带真实数据库池与设置文件的 AppState。
    fn temp_state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("state.db")).expect("打开数据库");
        let store = SettingsStore::new(dir.path().join("settings.json"));
        (dir, AppState::new(pool, store))
    }

    /// `save_settings()` 必须把**归一化后**的值写进内存状态。
    ///
    /// 若内存里留的是归一化前的 0（无限速抓取源站的间隔），界面显示与实际生效值不一致。
    #[test]
    fn save_settings_updates_memory_with_normalized_value() {
        let (_dir, state) = temp_state();
        let s = Settings {
            fetch_interval_secs: 0,
            ..Default::default()
        };
        let returned = state.save_settings(s).expect("保存设置");
        assert_eq!(
            returned.fetch_interval_secs,
            MIN_FETCH_INTERVAL_SECS,
            "返回值必须是归一化后的值——命令层把它原样回传给前端，\
             否则界面显示 0 而实际按 2 秒跑"
        );
        assert_eq!(
            state.settings().expect("读取设置").fetch_interval_secs,
            MIN_FETCH_INTERVAL_SECS,
            "内存里的设置必须是归一化后的值"
        );
        // 磁盘与内存必须一致
        assert_eq!(
            state.settings().expect("读取设置"),
            state.settings_store.load()
        );
    }

    /// 并发保存必须串行化：内存里的最终内容与磁盘上的最终内容必须来自**同一次**保存。
    ///
    /// `save_lock` 的存在理由就是「并发保存会互相踩」。若把它删掉（或把
    /// `replace_settings` 挪到临界区外），可能出现「内存被 A 更新、磁盘被 B 覆盖」的分叉——
    /// 而这条断言在单线程下**测不出来**，删掉锁也不会让任何现有测试变红。
    ///
    /// **为什么跑 20 轮**：单轮并发是有**竞态**的——实测删掉锁后单轮只有约 7 成
    /// 概率暴露分叉，也就是说这条护栏本身会「时灵时不灵」，给出虚假的安心感。
    /// 跑满 20 轮后，删锁几乎必红；而**有锁时每轮都必然一致**（写盘与写内存
    /// 在同一临界区内串行），所以这条测试是确定性的，不会 flaky。
    #[test]
    fn concurrent_saves_keep_memory_and_disk_in_sync() {
        const ROUNDS: usize = 20;
        const THREADS: usize = 8;
        let (_dir, state) = temp_state();
        for round in 0..ROUNDS {
            let handles: Vec<_> = (0..THREADS)
                .map(|i| {
                    let state = state.clone();
                    std::thread::spawn(move || {
                        let mut s = Settings::default();
                        s.llm.model = format!("model-{i}");
                        state.save_settings(s).expect("保存设置");
                    })
                })
                .collect();
            for h in handles {
                h.join().expect("线程不应 panic");
            }
            let mem = state.settings().expect("读设置");
            let disk = state.settings_store.load();
            assert_eq!(
                mem, disk,
                "第 {round} 轮：内存与磁盘必须来自同一次保存（并发保存未被串行化）"
            );
        }
    }

    /// `settings()` 返回快照副本——改副本不影响内存状态。
    #[test]
    fn settings_returns_a_snapshot_copy() {
        let (_dir, state) = temp_state();
        let mut snapshot = state.settings().expect("读取设置");
        snapshot.llm.model = "被篡改的模型".to_string();
        snapshot.fetch_interval_secs = 9999;
        assert_ne!(
            state.settings().expect("读取设置").llm.model,
            "被篡改的模型",
            "改快照不应影响内存状态"
        );
        assert_eq!(
            state.settings().expect("读取设置").fetch_interval_secs,
            MIN_FETCH_INTERVAL_SECS,
            "改快照不应影响内存状态"
        );
    }
}
```

- [x] **Step 2: 写设置命令**

> **M1（务必照做）：凡是要碰数据库或文件的命令，必须是 `async fn` 且把阻塞部分
> 放进 `tauri::async_runtime::spawn_blocking`。**
> `infra::db::conn()` 是阻塞调用（最坏等满 `busy_timeout` 5 秒），
> 直接在 async 命令里调会占住 tokio worker。后续所有切片的数据库命令都照这个模式写。

`src-tauri/src/commands/settings.rs`：

```rust
use crate::infra::config::Settings;
use crate::state::AppState;

/// 读取应用设置。API Key 不在此返回——它只在系统钥匙串里。
///
/// **async**：Tauri v2 里同步命令跑在**主线程**上。同文件的 `save_settings`/`ping`
/// 是 async，这里保持一致——下一个给本命令加数据库查询的人不会踩到
/// 「主线程上跑 rusqlite 阻塞调用」的坑（`infra/db.rs` 里明确警告过这一点）。
#[tauri::command]
pub async fn get_settings(state: tauri::State<'_, AppState>) -> Result<Settings, String> {
    state.settings()
}

/// 保存应用设置并落盘。
///
/// 写盘是阻塞操作，整个「写盘 + 更新内存」放进 `spawn_blocking`——
/// 直接在 async 命令里调 `std::fs::write` 会占住 tokio worker。
///
/// 返回**归一化后**的设置：用户填了非法值（如采集间隔 0）时，
/// 后端会夹到合法值，前端据此回显，避免界面显示 0 而实际按 2 秒跑。
#[tauri::command]
pub async fn save_settings(
    state: tauri::State<'_, AppState>,
    settings: Settings,
) -> Result<Settings, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.save_settings(settings))
        .await
        .map_err(|e| format!("保存设置任务失败: {e}"))?
}

/// 健康检查：确认数据库连接可用，且**已应用的迁移集合 == 期望集合**。
#[tauri::command]
pub async fn ping(state: tauri::State<'_, AppState>) -> Result<String, String> {
    let db = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = crate::infra::db::conn(&db)?;
        let applied = crate::infra::db::applied_versions_sorted(&conn)?;
        let expected = crate::infra::db::expected_versions();
        if applied != expected {
            tracing::warn!("迁移版本不一致: 已应用 {applied:?}, 期望 {expected:?}");
            // 版本号集合不含本机路径，可以安全地展示给用户。
            let msg = if applied.len() < expected.len() {
                format!("数据库迁移版本不完整（已应用 {applied:?}，期望 {expected:?}）")
            } else if applied.len() > expected.len() {
                format!("数据库迁移版本超出预期（已应用 {applied:?}，期望 {expected:?}）")
            } else {
                format!("数据库迁移版本不匹配（已应用 {applied:?}，期望 {expected:?}）")
            };
            return Err(msg);
        }
        let version = applied.last().copied().unwrap_or(0);
        Ok::<String, String>(format!("ok, schema=v{version}"))
    })
    .await
    .map_err(|e| format!("健康检查任务失败: {e}"))?
}
```

`src-tauri/src/commands/mod.rs`：

```rust
/// 命令层：**只做参数校验与事务编排**，不写业务规则。
///
/// **SQL 只允许出现在 `domain/<实体>.rs`**；
/// `infra/db.rs` 只留连接池与迁移，不放一行业务查询。
/// 这样切 S1–S9 时分层不会腐化：查询语句有了唯一的落点。
pub mod settings;
```

- [x] **Step 3: 重写 lib.rs 装配**

`src-tauri/src/lib.rs`：

```rust
pub mod commands;
pub mod infra;
pub mod models;
pub mod state;

use infra::config::SettingsStore;
use infra::db;
use state::AppState;
use std::path::PathBuf;
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // 单实例锁：用户双击两次 / 更新后重启窗口时，第二个进程聚焦已有窗口而不是再开一份。
        // 与 `infra/db.rs::migrate()` 的 BEGIN IMMEDIATE 一起构成并发首启的双重保险。
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            let _ = app.get_webview_window("main").map(|w| { let _ = w.set_focus(); });
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        // 这里刻意**不装**文件系统插件：S0–S1 没有任何代码需要文件读写，
        // 而它的 `remove` 对目录走 `std::fs::remove_dir_all`（递归删除）。
        // 配合曾经存在的「appdata 写权限」（scope `$APPDATA/*` 恰好匹配
        // 应用自己的 `app_data_dir()` 一级），webview 里一行
        // `invoke('plugin:fs|remove', { path: '$APPDATA/com.lumen.personip' })`
        // 就能把 ip.db / settings.json 连同整个数据目录删掉。
        // 将来真要用文件读写（S3 导入草稿 / S5 导出清单 / S9 备份）再加回来，
        // 且 scope 必须收窄到具体子目录，**绝不能包含数据目录本身**。
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            // 日志：tracing-subscriber 必须装上，否则 infra 层的 tracing::warn!
            // （设置文件解析失败、读不动等）全部静默丢失，用户改了设置却不知道没生效。
            // 已知局限：release 包没有控制台（main.rs 设了 windows_subsystem），
            // 日志只在 dev 模式可见；落盘日志由 S9 的 infra/log 负责。
            // try_init 而非 init：init 在已有全局 subscriber 时会 panic。
            // 这里失败说明已经初始化过了，记一行即可。
            if let Err(e) = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .try_init()
            {
                tracing::debug!("日志 subscriber 已初始化过: {e}");
            }

            let data_dir: PathBuf = app.path().app_data_dir()?;
            let db_path = data_dir.join("ip.db");
            let pool = db::open(&db_path)?;
            let store = SettingsStore::new(data_dir.join("settings.json"));
            app.manage(AppState::new(pool, store));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::settings::get_settings,
            commands::settings::save_settings,
            commands::settings::ping,
        ])
        .run(tauri::generate_context!())
        .expect("启动 Tauri 应用失败");
}
```

> `models` 声明为 `pub mod`：`src-tauri/tests/` 下的集成测试要用
> `ip_desk_lib::models::*` 验证实体默认值确实满足数据库 CHECK 约束。

> **必须给 `tauri.conf.json` 加 `plugins.updater` 段**，否则应用启动时插件初始化失败、
> `lib.rs` 的 `.expect` 直接 panic，应用起不来。
> 失败点**不在** `generate_context!()`（它只在编译期解析 `tauri.conf.json`，不初始化插件），
> 而在**运行期插件初始化**——所以 `cargo check` / `cargo test` 全绿也发现不了，
> **必须真跑一次 exe** 才能暴露。
>
> `tauri.conf.json` 加（`plugins` 是**顶层段**，与 `app` / `bundle` 同级）：
> ```json
> "plugins": { "updater": { "endpoints": [], "pubkey": "" } }
> ```
> 更新器配置留空即禁用，不影响 S0。后续 S9 接更新器时再填真实 endpoints 与 minisign pubkey。
>
> **实测复现（未加配置段时）**：
> ```
> thread 'main' panicked at src/lib.rs:46:10:
> 启动 Tauri 应用失败: PluginInitialization("updater",
> "Error deserializing 'plugins.updater' within your Tauri configuration: invalid type: null, expected struct Config")
> EXITCODE=101
> ```
> 根因：tauri 2.13.0 `src/plugin.rs:1011` 用
> `config.0.get(plugin.name()).cloned().unwrap_or_default()` 取插件配置，
> 段缺失时传 `Value::Null`，插件初始化时 `serde_json::from_value::<Config>(Null)` 报错。
>
> **实测（加配置段后）**：`cargo build` 后启动 exe，进程存活、无 panic 输出，
> `%APPDATA%\com.lumen.personip\ip.db` 被创建且含 9 张业务表 + `schema_version`（共 10 张表；
> `sqlite_master` 里另有 AUTOINCREMENT 自动建的 `sqlite_sequence`，table 总数为 11）。

- [x] **Step 4: 编译、全量测试与真机启动验证**

Run:
```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```
Expected: 测试全绿（49 单元 + 4 集成 = 53），clippy 无 error。

若报 `app.path()` 未找到，导入 `use tauri::Manager;`。

> **`cargo check` / `cargo test` 不足以验证插件初始化**——必须真跑一次 exe：
> ```bash
> cargo build --manifest-path src-tauri/Cargo.toml
> ./src-tauri/target/debug/ip-desk.exe   # 应保持运行、不 panic
> ```
> 启动后确认进程存活（`tasklist | grep ip-desk`）、无 `panicked at` 输出，
> 并确认 `%APPDATA%\com.lumen.personip\ip.db` 已创建。验证完 `taskkill //F //IM ip-desk.exe`。

> **关于 `unused dependency` 警告**：`cargo` 会为后续切片才用到的依赖
> （`feed-rs` / `scraper` / `sha2` / `tokio-cron-scheduler`）报
> `warning: unused dependency`。这是 **cargo 的 manifest 级警告**，不是 rustc lint，
> `-D warnings`（传给 clippy/rustc）不会把它变成 error，因此不阻塞。
> 依赖保留不删——它们在 S1+ 的采集器 / 指纹 / 定时任务里会被真正用到。

- [x] **Step 5: 提交**

与 Task 6 合并为一次代码提交（见 Task 6 Step 4），文档另起一次提交。

---

## Task 8: 前端骨架

**Files:**
- Modify: `src/main.ts`（整体替换：装 Pinia + router）
- Modify: `src/App.vue`（整体替换：去掉 Tauri 脚手架样板与全局样式，改 Naive UI Provider）
- Create: `src/router/index.ts`
- Create: `src/layouts/AppShell.vue`
- Create: `src/pages/IpProfile.vue`
- Create: `src/pages/Materials.vue`
- Create: `src/pages/Studio.vue`
- Create: `src/pages/Publish.vue`
- Create: `src/pages/Dashboard.vue`
- Create: `src/pages/Settings.vue`
- Create: `src/types/models.ts`
- Create: `src/api/client.ts`
- Create: `src/api/settings.ts`

- [x] **Step 1: 写类型定义**

`src/types/models.ts`：

```ts
// 与 src-tauri/src/models.rs 一一对应（camelCase）。
// Rust 侧用 `Option<String>` / `Option<f64>` 的字段，这里对应 `T | null`。
// 枚举字面量取值来自 001_init.sql 的 CHECK 约束——非法值入库会被数据库拒绝。

export interface LlmConfig {
  baseUrl: string
  model: string
  keyringService: string
  keyringUser: string
  temperature: number
  timeoutSecs: number
}

export interface ScheduleConfig {
  collectEnabled: boolean
  fetchStatsEnabled: boolean
  digestEnabled: boolean
  backupEnabled: boolean
}

export interface Settings {
  llm: LlmConfig
  llmLight: LlmConfig
  showReasoning: boolean
  maxTokensPerArticle: number
  maxCallsPerDay: number
  fetchIntervalSecs: number
  schedule: ScheduleConfig
}

export interface IpProfile {
  id: number
  name: string
  domain: string
  persona: string
  tone: string | null
  audience: string | null
  fixedViews: string | null
  catchphrases: string | null
  endingTpl: string | null
  bannedTopics: string | null
  bannedWords: string | null
  createdAt: string | null
  updatedAt: string | null
}

export interface Material {
  id: number
  ipId: number
  /** SQL 的 CHECK 限定为 'rss' / 'manual' / 'api'。 */
  source: 'rss' | 'manual' | 'api'
  sourceId: number | null
  url: string | null
  title: string
  summary: string | null
  content: string | null
  category: string | null
  hotScore: number
  usedCount: number
  fingerprint: string | null
  createdAt: string | null
}

export interface Article {
  id: number
  ipId: number
  materialId: number | null
  promptId: number | null
  title: string
  contentMd: string
  variants: string | null
  status: 'draft' | 'approved' | 'published' | 'archived'
  qualityNote: string | null
  contentWords: number
  simScore: number
  createdAt: string | null
  updatedAt: string | null
}

export interface PublishRecord {
  id: number
  articleId: number
  platform: 'wechat' | 'xiaohongshu' | 'zhihu' | 'toutiao'
  url: string | null
  publishedAt: string | null
  views: number
  likes: number
  saves: number
  shares: number
  fans: number
  fetchedAt: string | null
  createdAt: string | null
}

export interface Comment {
  id: number
  recordId: number
  /** 平台侧评论 id；手动录入为 null。去重靠它，不靠 content。 */
  externalId: string | null
  content: string
  sentiment: 'positive' | 'neutral' | 'negative' | 'question' | null
  intent: '求更新' | '质疑' | '纠错' | '催更' | '无' | null
  topic: '选题' | '深度' | '观点' | '干货' | '标题' | null
  createdAt: string | null
}

export interface FeedbackDigest {
  id: number
  ipId: number
  period: string
  summary: string
  directives: string
  topTopics: string | null
  badTopics: string | null
  createdAt: string | null
}

export interface PromptVersion {
  id: number
  ipId: number
  version: string
  body: string
  spec: string | null
  isActive: boolean
  createdAt: string | null
}

export interface TaskRun {
  id: number
  job: string
  status: 'queued' | 'running' | 'success' | 'failed'
  message: string | null
  attempt: number
  startedAt: string | null
  endedAt: string | null
}

export interface SourceConfig {
  id: number
  kind: 'rss' | 'comment_page'
  name: string
  url: string
  category: string | null
  weight: number
  enabled: boolean
  createdAt: string | null
}
```

- [x] **Step 2: 写 api 客户端**

`src/api/client.ts`：

```ts
import { invoke } from '@tauri-apps/api/core'
import { createDiscreteApi } from 'naive-ui'
import type { MessageApi } from 'naive-ui'

/**
 * naive-ui 2.45.3 的根入口**没有**导出独立的 `message`——
 * 它只导出 `useMessage`（必须在组件 setup 里调用）与 `createDiscreteApi`。
 * `import { message } from 'naive-ui'` 在本版本编译不过（TS2614）。
 *
 * 这里用官方的 discrete API：它自己挂一个脱离组件树的 Provider，
 * 于是 `withToast` 这种非组件里的函数也能弹提示。
 *
 * **懒创建**：模块被 import 时不产生副作用（不挂 DOM），
 * 第一次真的需要弹提示时才创建。
 */
let discrete: { message: MessageApi } | null = null

function messageApi(): MessageApi {
  if (!discrete) {
    discrete = createDiscreteApi(['message'])
  }
  return discrete.message
}

/**
 * 统一的 invoke 包装：成功返回结果，失败弹一次中文提示并返回 null。
 * 错误处理只写这一处，页面层不再重复 try/catch。
 */
export async function withToast<T>(p: Promise<T>, label: string): Promise<T | null> {
  try {
    return await p
  } catch (e) {
    messageApi().error(`${label}失败：${String(e)}`)
    return null
  }
}

export function invokeApi<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return invoke<T>(cmd, args)
}
```

`src/api/settings.ts`：

```ts
import { invokeApi } from './client'
import type { Settings } from '../types/models'

export const getSettings = () => invokeApi<Settings>('get_settings')

/**
 * 保存设置。后端会做归一化（夹紧非法值），返回的是**实际生效**的那份，
 * 调用方必须用返回值回显，而不是把入参原样塞回表单。
 */
export const saveSettings = (settings: Settings) =>
  invokeApi<Settings>('save_settings', { settings })

export const ping = () => invokeApi<string>('ping')
```

- [x] **Step 3: 写路由**

`src/router/index.ts`：

```ts
import { createRouter, createWebHashHistory } from 'vue-router'

/**
 * 必须用 hash history：Tauri 打包后以 file:// 协议加载页面，
 * history 模式在生产包中无法匹配路由。
 */
const router = createRouter({
  history: createWebHashHistory(),
  routes: [
    { path: '/', redirect: '/ip' },
    { path: '/ip', name: 'ip', component: () => import('../pages/IpProfile.vue'), meta: { title: '人设配置' } },
    { path: '/materials', name: 'materials', component: () => import('../pages/Materials.vue'), meta: { title: '素材库' } },
    { path: '/studio', name: 'studio', component: () => import('../pages/Studio.vue'), meta: { title: '创作台' } },
    { path: '/publish', name: 'publish', component: () => import('../pages/Publish.vue'), meta: { title: '发布管理' } },
    { path: '/dashboard', name: 'dashboard', component: () => import('../pages/Dashboard.vue'), meta: { title: '数据看板' } },
    { path: '/settings', name: 'settings', component: () => import('../pages/Settings.vue'), meta: { title: '设置' } },
    // 兜底：未知 hash 重定向到人设页，不渲染只有侧边栏的空壳。
    { path: '/:pathMatch(.*)*', redirect: '/ip' },
  ],
})

export default router
```

- [x] **Step 4: 写应用外壳**

`src/layouts/AppShell.vue`：

```vue
<script setup lang="ts">
import { computed } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { NLayout, NLayoutHeader, NLayoutSider, NLayoutContent, NMenu, NText } from 'naive-ui'
import type { MenuOption } from 'naive-ui'

const route = useRoute()
const router = useRouter()

/**
 * Naive UI 的 NMenu 不做路由跳转——必须在 update:value 里自己 push。
 * 路径放进 key（不是 option 上写 path，那个字段无效）。
 */
const menuOptions: MenuOption[] = [
  { label: '人设配置', key: '/ip' },
  { label: '素材库', key: '/materials' },
  { label: '创作台', key: '/studio' },
  { label: '发布管理', key: '/publish' },
  { label: '数据看板', key: '/dashboard' },
  { label: '设置', key: '/settings' },
]

const activeKey = computed(() => route.path)

function handleUpdateValue(key: string | number | null | undefined) {
  if (typeof key === 'string') {
    router.push(key)
  }
}
</script>

<template>
  <n-layout position="absolute">
    <n-layout-header bordered style="padding: 0 20px; display: flex; align-items: center; gap: 12px">
      <n-text strong style="font-size: 16px">个人IP内容闭环系统</n-text>
      <n-text depth="3" style="font-size: 12px">数据驱动创作 · 闭环持续迭代</n-text>
    </n-layout-header>
    <n-layout has-sider style="position: absolute; top: 64px; bottom: 0; left: 0; right: 0">
      <n-layout-sider bordered collapse-mode="width" :collapsed-width="48" :width="168" show-trigger>
        <n-menu :options="menuOptions" :value="activeKey" @update:value="handleUpdateValue" />
      </n-layout-sider>
      <n-layout-content style="padding: 16px; overflow: auto">
        <router-view />
      </n-layout-content>
    </n-layout>
  </n-layout>
</template>
```

> **两处实测结论，别改回去**：
>
> 1. **不能 import `RouterLink` / `RouterView`**。`tsconfig.json` 开了 `noUnusedLocals`，
>    而 vue-router 是通过 `GlobalComponents` 增强把 `<router-view>` 注册为**全局组件**的
>    （见 `node_modules/vue-router/dist/createDataLoader-*.d.ts` 的 `GlobalComponents` 块），
>    所以模板里的 `<router-view />` 不需要 import——import 了反而报 TS6133 未使用。
> 2. **菜单项上的 `path` 字段是无效的**。naive-ui 2.45.3 的 `NMenu` 自己不做路由跳转
>    （`node_modules/naive-ui/es/menu/src/MenuOption.mjs` 里既不认 `path` 也不认 `href`），
>    必须把路径放进 `key`，再在 `@update:value` 里 `router.push()`。

- [x] **Step 5: 写入口与根组件**

> **不要 import naive-ui 的 CSS**。naive-ui 2.45.3 已全面改用 CSS-in-JS——
> `node_modules/naive-ui/es/` 下**没有任何 `.css` 文件**，`es/style/` 目录也不存在。
> 旧版本教程里的 `import 'naive-ui/lib/styles/index.css'` 在本版本会直接构建失败。

`src/main.ts`：

```ts
import { createApp } from 'vue'
import { createPinia } from 'pinia'
import App from './App.vue'
import router from './router'

const app = createApp(App)
app.use(createPinia())
app.use(router)
app.mount('#app')
```

`src/App.vue`：

```vue
<script setup lang="ts">
import { NConfigProvider, NMessageProvider, NDialogProvider, NNotificationProvider, zhCN, dateZhCN } from 'naive-ui'
import AppShell from './layouts/AppShell.vue'
</script>

<template>
  <n-config-provider :locale="zhCN" :date-locale="dateZhCN">
    <n-dialog-provider>
      <!--
        这里的 NMessageProvider 目前**没有调用方**：
        全项目唯一的提示通道是 `src/api/client.ts` 里的 `createDiscreteApi`
        （离树 provider，与树内 provider 不是同一个实例）。
        保留它是为了将来在组件里用 `useMessage()`；
        但请注意两者状态不共享，页面里要用 `useMessage()` 时不要再依赖 client.ts 的提示。
      -->
      <n-message-provider>
        <n-notification-provider>
          <app-shell />
        </n-notification-provider>
      </n-message-provider>
    </n-dialog-provider>
  </n-config-provider>
</template>
```

- [x] **Step 6: 写六个占位页面**

> **Naive UI 不做全局注册**：模板里的 `<n-card>` / `<n-empty>` 若不在 `<script setup>` 里 import，
> 会被当成未知元素（`vue-tsc` 报错，运行时也渲染不出）。每个页面都要显式 import 用到的组件。

每个页面用统一模板。以 `src/pages/IpProfile.vue` 为例：

```vue
<script setup lang="ts">
import { NCard, NEmpty } from 'naive-ui'
</script>

<template>
  <n-card title="人设配置" :bordered="false">
    <n-empty description="S1 切片实现：人设表单 + 提示词实时预览" />
  </n-card>
</template>
```

`Materials.vue` / `Studio.vue` / `Publish.vue` / `Dashboard.vue` 同构，`title` 与 `description` 分别替换为：
- 素材库 / S2 切片实现：素材表格、分类筛选、RSS 采集
- 创作台 / S3 切片实现：左素材右编辑器、流式生成、局部重写
- 发布管理 / S5 切片实现：待发布清单、回填数据、评论导入
- 数据看板 / S8 切片实现：平台对比、趋势图、爆款扑街清单

**`Settings.vue` 不是纯占位页**：S0 的完成标志要求「后端配置能读回」，
而 `NEmpty` 占位页读不回任何东西。所以这一页在 S0 就要**真正调后端**：

- `onMounted` 调 `getSettings()`，用 `NDescriptions` 显示归一化后的
  长文/轻量模型名、Endpoint、超时、采集间隔、token 上限、钥匙串条目名；
- 一个「健康检查」按钮调 `ping()`，把 `ok, schema=v1` 显示出来。

```vue
<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { NButton, NCard, NDescriptions, NDescriptionsItem, NSpace, NSpin, NText } from 'naive-ui'
import { getSettings, ping } from '../api/settings'
import { withToast } from '../api/client'
import type { Settings } from '../types/models'

/**
 * S0 阶段这一页只做两件事：**把后端的配置读回来**（验证前后端联通、
 * 归一化后的默认值确实是设计值），以及跑一次健康检查。
 * 真正的设置表单在 S1 之后补。
 */
const settings = ref<Settings | null>(null)
const health = ref('')
const loading = ref(false)
/**
 * 「读失败」与「还没读」要分开：`withToast` 失败时返回 `null`，
 * 与「尚未读到后端配置」无法区分——用户看到的是同一句话，
 * 既不知道是读失败了，还是根本没去读。
 */
const failed = ref(false)

async function load() {
  loading.value = true
  failed.value = false
  const r = await withToast(getSettings(), '读取设置')
  settings.value = r
  failed.value = r === null
  loading.value = false
}

async function check() {
  const r = await withToast(ping(), '健康检查')
  health.value = r ?? ''
}

onMounted(load)
</script>

<template>
  <n-card title="设置" :bordered="false">
    <template #header-extra>
      <n-space>
        <n-button size="small" @click="load">重新读取</n-button>
        <n-button size="small" @click="check">健康检查</n-button>
      </n-space>
    </template>

    <n-spin :show="loading">
      <n-descriptions v-if="settings" label-placement="left" bordered :column="2" size="small">
        <n-descriptions-item label="长文模型">{{ settings.llm.model }}</n-descriptions-item>
        <n-descriptions-item label="轻量模型">{{ settings.llmLight.model }}</n-descriptions-item>
        <n-descriptions-item label="Endpoint">{{ settings.llm.baseUrl }}</n-descriptions-item>
        <n-descriptions-item label="超时（秒）">{{ settings.llm.timeoutSecs }}</n-descriptions-item>
        <n-descriptions-item label="采集间隔（秒）">{{ settings.fetchIntervalSecs }}</n-descriptions-item>
        <n-descriptions-item label="单篇 token 上限">{{ settings.maxTokensPerArticle }}</n-descriptions-item>
        <n-descriptions-item label="单日调用上限">{{ settings.maxCallsPerDay }}</n-descriptions-item>
        <n-descriptions-item label="钥匙串条目">
          <n-text depth="3">{{ settings.llm.keyringUser }} / {{ settings.llmLight.keyringUser }}</n-text>
        </n-descriptions-item>
      </n-descriptions>
      <n-text v-else-if="failed" depth="3">读取后端配置失败，请看上方提示</n-text>
      <n-text v-else depth="3">尚未读到后端配置</n-text>
    </n-spin>

    <n-text v-if="health" depth="3" style="display: block; margin-top: 12px">健康检查：{{ health }}</n-text>
  </n-card>
</template>
```

> 注意这里**读的是 `getSettings()` 而不是本地默认值**——这样才能验证
> 「后端归一化后真正生效的那份配置」（例如采集间隔 2 秒、超时 300 秒）。
> 设置表单（S1 之后）才写回。

- [x] **Step 7: 类型检查**

Run: `pnpm typecheck`
Expected: 无错误。

- [x] **Step 8: 提交**

```bash
git add src
git commit -m "feat(web): 前端骨架、hash 路由、Naive UI 外壳与六页框架"
```

---

## Task 9: 前端测试基建

**Files:**
- Create: `vitest.config.ts`
- Create: `src/api/__tests__/client.test.ts`
- Create: `src/api/__tests__/settings.test.ts`（S0 终审批次 B 新增，见本 Task 末尾「补充：api 命令契约测试」）
- Modify: `tsconfig.json`

- [x] **Step 1: 写 vitest 配置**

`vitest.config.ts`：

```ts
import { defineConfig } from 'vitest/config'
import vue from '@vitejs/plugin-vue'

export default defineConfig({
  plugins: [vue()],
  test: {
    /**
     * 默认用 node 环境。
     *
     * 本机 Node 是 22.13.1，缺 `zlib.createZstdDecompress`（Node ≥ 22.15 才有），
     * 而 jsdom 31 依赖的 undici 8 在 **import 阶段**就会解引用它并抛
     * `Cannot read properties of undefined (reading 'bind')`——
     * 也就是 jsdom 环境一加载就崩，与测试内容无关。
     *
     * S0 的测试（api 层的错误处理）不需要 DOM，所以先用 node 环境。
     * 将来写 Vue 组件测试时，在该测试文件顶部加一行
     * `// @vitest-environment jsdom`，并先把 Node 升到 ≥ 22.15
     * （或把 jsdom 降到不依赖 undici 8 的版本）。
     */
    environment: 'node',
    globals: true,
    include: ['src/**/*.test.ts'],
  },
})
```

`tsconfig.json` 的 `compilerOptions` 增加：

```json
"types": ["vitest/globals"]
```

> 注意：`types` 会**替换**默认的全局 types 列表（当前没有 `types` 字段，默认包含全部 `@types/*`）。
> 本项目没装 `@types/node`，`vite.config.ts` 里 `process` 那行本来就带 `// @ts-expect-error`，所以不影响。
> 以后装了 `@types/node` 要记得把它也列进来。

`tsconfig.node.json` 的 `include` 也要加上 `vitest.config.ts`（否则它在 tsconfig 覆盖范围外）：

```json
"include": ["vite.config.ts", "vitest.config.ts"]
```

- [x] **Step 2: 写失败测试**

`src/api/__tests__/client.test.ts`：

```ts
import { describe, expect, it, vi } from 'vitest'

const { errorMock } = vi.hoisted(() => ({ errorMock: vi.fn() }))

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}))

// naive-ui 2.45.3 不导出独立的 `message`，client.ts 走的是 createDiscreteApi。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: errorMock } })),
}))

import { invoke } from '@tauri-apps/api/core'
import { withToast } from '../client'

describe('withToast', () => {
  it('成功时原样返回结果', async () => {
    vi.mocked(invoke).mockResolvedValue({ ok: 1 })
    const r = await withToast(invoke('x'), '加载')
    expect(r).toEqual({ ok: 1 })
    expect(errorMock).not.toHaveBeenCalled()
  })

  it('失败时弹出中文提示并返回 null', async () => {
    vi.mocked(invoke).mockRejectedValue('连接失败')
    const r = await withToast(invoke('x'), '加载')
    expect(r).toBeNull()
    expect(errorMock).toHaveBeenCalledWith('加载失败：连接失败')
  })
})
```

> `vi.hoisted` 的作用：`vi.mock` 的工厂函数会被**提升**到 import 之前执行，
> 直接在工厂里引用模块级 `const errorMock` 会拿到 undefined（TDZ）。
> `vi.hoisted` 声明的变量与 mock 工厂同在提升区，能被工厂闭包捕获。

- [x] **Step 3: 运行测试确认通过**

Run: `pnpm test`
Expected: PASS，3 个测试（`client.test.ts` 2 个 + `settings.test.ts` 1 个）。

- [x] **Step 4: 提交**

```bash
git add vitest.config.ts src/api/__tests__ tsconfig.json tsconfig.node.json
git commit -m "test(web): vitest 基建与 api 层错误处理测试"
```

#### 补充：api 命令契约测试（S0 终审批次 B 新增）

`client.test.ts` 测的是**错误处理**（`withToast` 的成功/失败分支），
但没人钉住「前端调的命令名」和「参数键名」——Rust 侧一改名，
前端单测全绿、运行时才报 `command not found`。补一条契约测试：

`src/api/__tests__/settings.test.ts`：

```ts
import { describe, expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 这里替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { invoke } from '@tauri-apps/api/core'
import { getSettings, saveSettings, ping } from '../settings'

/**
 * IPC 契约护栏：命令名与参数键不得漂移。
 *
 * Rust 侧命令改名 / 参数改名时，前端单测全绿、运行时才报 "command not found"。
 * 这条测试把契约钉死。
 */
describe('api/settings 命令契约', () => {
  it('get_settings / ping / save_settings 的命令名与参数键不得漂移', async () => {
    vi.mocked(invoke).mockResolvedValue({} as never)
    await getSettings()
    await ping()
    await saveSettings({} as never)

    // invokeApi(cmd, args?) 在 args 为 undefined 时调的是 invoke<T>(cmd, undefined)，
    // 所以前两个调用的第二个实参是 undefined，而不是 {}。
    expect(vi.mocked(invoke).mock.calls.map((c) => c[0])).toEqual([
      'get_settings',
      'ping',
      'save_settings',
    ])
    expect(vi.mocked(invoke).mock.calls[0][1]).toBeUndefined()
    expect(vi.mocked(invoke).mock.calls[1][1]).toBeUndefined()
    expect(vi.mocked(invoke).mock.calls[2][1]).toEqual({ settings: {} })
  })
})
```

> `invokeApi(cmd, args?)` 在 `args` 为 `undefined` 时调的是 `invoke<T>(cmd, undefined)`，
> 不是 `invoke<T>(cmd, {})`——断言要按实际调用形态写。

---

## Task 10: S0 验收

- [x] **Step 1: 全量后端测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: 全部 PASS，无 ignored 之外的失败。

- [x] **Step 2: Clippy 零警告**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings`
Expected: 无输出。有警告就修，不要加 `#[allow]` 掩盖。

- [x] **Step 3: 前端测试与构建**

Run: `pnpm test && pnpm build`
Expected: vitest 全绿；vite 构建成功产出 `dist/`。

- [x] **Step 4: 桌面端冒烟**

> **`cargo test` 全绿不代表应用能起来。** Tauri 插件的配置错误只在**运行期**暴露——
> W3 就因为 `tauri.conf.json` 缺 `plugins.updater` 段，导致插件初始化失败、
> `lib.rs` 的 `.expect("启动 Tauri 应用失败")` 直接 panic（退出码 101）。
> 而 `generate_context!()` 与 `cargo test` 都发现不了（前者只在编译期解析配置）。
> 所以这一步**必须真跑一次**。

先跑开发模式（能顺带验证前端热更与后端联通）：

Run: `pnpm tauri dev`
Expected: 窗口打开，侧边栏六个菜单可点击切换页面，「设置」页显示后端返回的默认配置（模型 `qwen3:14b`、超时 300 秒、采集间隔 2 秒）。

再跑一次**独立 exe**，验证脱离 dev server 也能启动（这才是生产路径）：

```bash
cargo build --manifest-path src-tauri/Cargo.toml
```

启动 `src-tauri/target/debug/ip-desk.exe`，确认：
- 进程存活（`tasklist | grep ip-desk` 能看到），**没有 `panicked at` 输出**
- 窗口正常显示
- 验证完 `taskkill //F //IM ip-desk.exe` 收尾

- [x] **Step 5: 落库验证**

在 `pnpm tauri dev` 运行期间，检查 `%APPDATA%\com.lumen.personip\ip.db` 存在且含 9 张业务表 + `schema_version`（共 10 张表；`sqlite_master` 里另有 AUTOINCREMENT 自动建的 `sqlite_sequence`，table 总数为 11）；关闭应用重启后设置仍在。

Run: `sqlite3` 不可用时，用一段一次性 Rust 测试或直接看 `%APPDATA%\com.lumen.personip\settings.json` 被写入。

- [x] **Step 6: 提交**

```bash
git add -A
git commit -m "chore(s0): 地基切片验收通过"
```

### S0 验收实测记录（2026-12-10）

| 项 | 实测 |
|---|---|
| `cargo test` | **49 单测 + 4 集成 = 53 全绿**（0 failed / 0 ignored） |
| `cargo clippy --all-targets -- -D warnings` | 退出码 **0**；只剩 4 条 manifest 级 `unused_dependencies`（feed-rs / scraper / sha2 / tokio-cron-scheduler，留给后续切片用） |
| `pnpm test` | vitest **3 passed**（2 个测试文件） |
| `pnpm build` | `vue-tsc --noEmit` 零错误；vite 产出 `dist/`（6 个页面 chunk + index 405 kB / gzip 125 kB） |
| `pnpm tauri dev` | vite dev server `HTTP 200`，`ip-desk.exe` 进程存活，无 panic |
| 独立 exe | `cargo build` 后启动，进程存活（PID 35444），**stdout/stderr 无 `panicked at`**，退出前 `taskkill` 干净 |
| 落库 | `%APPDATA%\com.lumen.personip\ip.db` 已创建；`sqlite_master` 共 **11** 张表 = 9 张业务表 + `schema_version` + `sqlite_sequence`；`schema_version` 表 1 行（version=1） |
| 重启持久化 | kill 后重启，`schema_version` 仍是 `(1, '2026-12-10 16:17:58')`——**没有重复迁移**，时间戳未被刷新 |
| 钥匙串 | `set_get_delete_round_trip` 测试通过——Windows 凭据管理器通道可用（写→读→删→读不到），用专用测试条目名，没碰任何真实凭据 |

> **注意 `settings.json` 在 S0 结束时还不存在**：设置文件只在 `save_settings` 落盘时才写，
> 而 S0 的「设置」页只有读取、没有保存按钮。S1 补上表单后才会有这个文件。

---

## S0 完成标志

- [x] `cargo test` / `cargo clippy -D warnings` / `pnpm test` / `pnpm build` 四项全绿
- [x] 桌面端能启动，六页可切换，后端配置能读回
- [x] 数据库文件落在 `%APPDATA%\com.lumen.personip\ip.db`，迁移记录为 1，重启后数据仍在
- [x] API Key 存储通道可用（钥匙串条目），配置文件里只有引用名
