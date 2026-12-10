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

- [ ] **Step 1: 写入身份配置**

`package.json` 关键字段：

```json
{
  "name": "ip-desk",
  "version": "0.1.0",
  "private": true,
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

`src-tauri/Cargo.toml` 头部：

```toml
[package]
name = "ip-desk"
version = "0.1.0"
description = "个人IP内容闭环系统 · 桌面端"
authors = ["lumen"]
edition = "2024"

[lib]
name = "ip_desk_lib"
crate-type = ["staticlib", "cdylib", "rlib"]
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
    "security": { "csp": null }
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
  "windows": ["main"],
  "permissions": [
    "core:default",
    "opener:default",
    "dialog:default",
    "fs:allow-appdata-write",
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

- [ ] **Step 2: 验证编译通过**

Run: `cargo check --manifest-path src-tauri/Cargo.toml --message-format short`
Expected: `Finished` 无 error。

- [ ] **Step 3: 提交**

```bash
git add -A
git commit -m "chore: 项目身份与打包配置（ip-desk / com.lumen.personip）"
```

---

## Task 2: 迁移 SQL —— 全量表结构

**Files:**
- Create: `src-tauri/migrations/001_init.sql`

- [ ] **Step 1: 写迁移文件**

```sql
-- 001_init.sql · 个人IP内容闭环系统 全量表结构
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

CREATE TABLE material (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id       INTEGER NOT NULL REFERENCES ip_profile(id),
  source      TEXT NOT NULL,
  source_id   INTEGER REFERENCES source_config(id),
  url         TEXT,
  title       TEXT NOT NULL,
  summary     TEXT,
  content     TEXT,
  category    TEXT,
  hot_score   REAL DEFAULT 0,
  used_count  INTEGER DEFAULT 0,
  fingerprint TEXT UNIQUE,
  created_at  TEXT DEFAULT (datetime('now','localtime'))
);
CREATE INDEX idx_material_ip_hot ON material(ip_id, hot_score DESC);
CREATE INDEX idx_material_category ON material(category);

CREATE TABLE article (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id         INTEGER NOT NULL REFERENCES ip_profile(id),
  material_id   INTEGER REFERENCES material(id),
  prompt_id     INTEGER REFERENCES prompt_version(id),
  title         TEXT NOT NULL,
  content_md    TEXT NOT NULL,
  variants      TEXT,
  status        TEXT DEFAULT 'draft',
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
  platform     TEXT NOT NULL,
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
CREATE INDEX idx_publish_article ON publish_record(article_id);

CREATE TABLE comment (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  record_id  INTEGER NOT NULL REFERENCES publish_record(id),
  content    TEXT NOT NULL,
  sentiment  TEXT,
  intent     TEXT,
  topic      TEXT,
  created_at TEXT DEFAULT (datetime('now','localtime'))
);
CREATE INDEX idx_comment_record ON comment(record_id);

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
CREATE INDEX idx_digest_ip_period ON feedback_digest(ip_id, period);

CREATE TABLE prompt_version (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id      INTEGER NOT NULL REFERENCES ip_profile(id),
  version    TEXT NOT NULL,
  body       TEXT NOT NULL,
  spec       TEXT,
  is_active  INTEGER DEFAULT 0,
  created_at TEXT DEFAULT (datetime('now','localtime'))
);
CREATE INDEX idx_prompt_ip ON prompt_version(ip_id);

CREATE TABLE task_run (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  job        TEXT NOT NULL,
  status     TEXT NOT NULL,
  message    TEXT,
  attempt    INTEGER DEFAULT 0,
  started_at TEXT DEFAULT (datetime('now','localtime')),
  ended_at   TEXT
);
CREATE INDEX idx_taskrun_started ON task_run(started_at DESC);

CREATE TABLE source_config (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  kind       TEXT NOT NULL,
  name       TEXT NOT NULL,
  url        TEXT NOT NULL,
  category   TEXT,
  weight     REAL DEFAULT 1.0,
  enabled    INTEGER DEFAULT 1,
  created_at TEXT DEFAULT (datetime('now','localtime'))
);

CREATE TABLE schema_version (
  version    INTEGER PRIMARY KEY,
  applied_at TEXT DEFAULT (datetime('now','localtime'))
);
```

> 注意：`material.source_id` 引用 `source_config(id)`，而 `source_config` 建表在后。SQLite 在默认 deferred foreign key 下允许前向引用（外键检查发生在插入时而非建表时），但为稳妥，`source_config` 应先于 `material` 建表。**执行 Task 3 时把 `source_config` 的 CREATE 移到 `material` 之前。**

- [ ] **Step 2: 提交**

```bash
git add src-tauri/migrations/001_init.sql
git commit -m "feat(db): 迁移 001 全量表结构（11 张表）"
```

---

## Task 3: SQLite 基础设施（infra/db.rs）

**Files:**
- Create: `src-tauri/src/infra/mod.rs`
- Create: `src-tauri/src/infra/db.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: 写失败的测试**

`src-tauri/src/infra/db.rs`：

```rust
use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::Connection;
use std::path::Path;

/// 连接池：Tauri command 跑在 tokio 上，单 Mutex 连接会阻塞 worker。
/// WAL 模式下读并发安全，写由 SQLite 自身串行化。
pub type DbPool = Pool<SqliteConnectionManager>;
pub type DbConn = r2d2::PooledConnection<SqliteConnectionManager>;

const MIGRATIONS: &[(i64, &str)] = &[(1, include_str!("../../migrations/001_init.sql"))];

/// 打开（或创建）数据库文件并应用全部未执行的迁移。
pub fn open(path: &Path) -> Result<DbPool, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建数据目录失败: {e}"))?;
    }
    let manager = SqliteConnectionManager::file(path);
    let pool = Pool::builder()
        .max_size(8)
        .build(manager)
        .map_err(|e| format!("数据库连接池创建失败: {e}"))?;
    {
        let conn = pool.get().map_err(|e| format!("取数据库连接失败: {e}"))?;
        configure(&conn)?;
        migrate(&conn)?;
    }
    Ok(pool)
}

/// 建库后立刻施加的 PRAGMA：WAL 提升并发，外键约束必须显式开启。
fn configure(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )
    .map_err(|e| format!("设置 PRAGMA 失败: {e}"))
}

/// 按 schema_version 顺序执行未应用的迁移，可重复调用。
pub fn migrate(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_version (
           version    INTEGER PRIMARY KEY,
           applied_at TEXT DEFAULT (datetime('now','localtime'))
         );",
    )
    .map_err(|e| format!("创建 schema_version 失败: {e}"))?;

    let applied: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT version FROM schema_version")
            .map_err(|e| format!("准备查询失败: {e}"))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, i64>(0))
            .map_err(|e| format!("执行查询失败: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("读取版本失败: {e}"))?
    };

    for (version, sql) in MIGRATIONS {
        if applied.contains(version) {
            continue;
        }
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| format!("开启事务失败: {e}"))?;
        tx.execute_batch(sql)
            .map_err(|e| format!("迁移 {version} 执行失败: {e}"))?;
        tx.execute(
            "INSERT INTO schema_version (version) VALUES (?1)",
            rusqlite::params![version],
        )
        .map_err(|e| format!("记录迁移版本失败: {e}"))?;
        tx.commit().map_err(|e| format!("提交迁移失败: {e}"))?;
    }
    Ok(())
}

/// 取一个连接；调用方负责归还（连接池自动回收）。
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
    fn material_fingerprint_is_unique() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        conn.execute_batch(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设');
             INSERT INTO material (ip_id, source, title, fingerprint) VALUES (1, 'rss', '标题', 'fp1');",
        )
        .expect("插入测试数据");
        let err = conn.execute(
            "INSERT INTO material (ip_id, source, title, fingerprint) VALUES (1, 'rss', '标题2', 'fp1')",
            [],
        );
        assert!(err.is_err(), "重复 fingerprint 应被唯一索引拒绝");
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
}
```

`src-tauri/src/infra/mod.rs`：

```rust
pub mod config;
pub mod db;
pub mod keyring;
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml infra::db -- --nocapture`
Expected: FAIL —— `mod config; mod keyring;` 尚不存在，或 `migrate` 未定义。

- [ ] **Step 3: 补上 config 与 keyring 的空模块使其可编译**

`src-tauri/src/infra/config.rs` 与 `keyring.rs` 本 Task 先建占位（内容见 Task 4、Task 5），此处先写：

```rust
// config.rs 占位，Task 4 填充
```

```rust
// keyring.rs 占位，Task 5 填充
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml infra::db -- --nocapture`
Expected: PASS，6 个测试全绿。

- [ ] **Step 5: 提交**

```bash
git add src-tauri/src/infra
git commit -m "feat(infra): SQLite 连接池、PRAGMA 配置与幂等迁移执行器"
```

---

## Task 4: 设置存储（infra/config.rs）

**Files:**
- Create: `src-tauri/src/infra/config.rs`

- [ ] **Step 1: 写失败的测试**

```rust
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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
#[serde(rename_all = "camelCase", default)]
pub struct LlmConfig {
    pub base_url: String,
    pub model: String,
    /// 钥匙串中存放密钥的服务名 + 账号名，前端永远拿不到明文
    pub keyring_service: String,
    pub keyring_user: String,
    pub temperature: f32,
    pub timeout_secs: u64,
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
            llm: LlmConfig::default(),
            llm_light: LlmConfig::default(),
            show_reasoning: false,
            max_tokens_per_article: 4096,
            max_calls_per_day: 200,
            fetch_interval_secs: 2,
            schedule: ScheduleConfig::default(),
        }
    }
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: "http://192.168.18.14:11434/v1".to_string(),
            model: "qwen3:14b".to_string(),
            keyring_service: "com.lumen.personip".to_string(),
            keyring_user: "llm-primary".to_string(),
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

/// 设置文件读写。文件缺失或损坏时回落到默认值，不让应用起不来。
pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn load(&self) -> Settings {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Settings::default(),
        }
    }

    pub fn save(&self, settings: &Settings) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建设置目录失败: {e}"))?;
        }
        let text = serde_json::to_string_pretty(settings)
            .map_err(|e| format!("序列化设置失败: {e}"))?;
        std::fs::write(&self.path, text).map_err(|e| format!("写入设置失败: {e}"))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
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
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml infra::config -- --nocapture`
Expected: FAIL —— `Settings` 未定义。

- [ ] **Step 3: 确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml infra::config -- --nocapture`
Expected: PASS，5 个测试全绿。

- [ ] **Step 4: 提交**

```bash
git add src-tauri/src/infra/config.rs
git commit -m "feat(infra): 设置文件读写与默认值兜底"
```

---

## Task 5: 密钥存储（infra/keyring.rs）

**Files:**
- Create: `src-tauri/src/infra/keyring.rs`

- [ ] **Step 1: 写实现**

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
}
```

- [ ] **Step 2: 运行测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml infra::keyring -- --nocapture`
Expected: PASS。

- [ ] **Step 3: 提交**

```bash
git add src-tauri/src/infra/keyring.rs
git commit -m "feat(infra): 系统钥匙串存取 API Key"
```

---

## Task 6: 数据模型（models.rs）

**Files:**
- Create: `src-tauri/src/models.rs`

- [ ] **Step 1: 写模型**

```rust
use serde::{Deserialize, Serialize};

/// 所有实体统一 camelCase 出参，前端 `types/models.ts` 与之一一对应。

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
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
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
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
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
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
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
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub id: i64,
    pub record_id: i64,
    pub content: String,
    pub sentiment: Option<String>,
    pub intent: Option<String>,
    pub topic: Option<String>,
    pub created_at: String,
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
    pub created_at: String,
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
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct TaskRun {
    pub id: i64,
    pub job: String,
    pub status: String,
    pub message: Option<String>,
    pub attempt: i64,
    pub started_at: String,
    pub ended_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SourceConfig {
    pub id: i64,
    pub kind: String,
    pub name: String,
    pub url: String,
    pub category: Option<String>,
    pub weight: f64,
    pub enabled: bool,
    pub created_at: String,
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
}
```

- [ ] **Step 2: 运行测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml models:: -- --nocapture`
Expected: PASS，3 个测试全绿。

- [ ] **Step 3: 提交**

```bash
git add src-tauri/src/models.rs
git commit -m "feat(models): 实体结构体定义与 camelCase 序列化"
```

---

## Task 7: 应用状态与设置命令

**Files:**
- Create: `src-tauri/src/state.rs`
- Create: `src-tauri/src/commands/mod.rs`
- Create: `src-tauri/src/commands/settings.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: 写 AppState**

`src-tauri/src/state.rs`：

```rust
use crate::infra::config::{Settings, SettingsStore};
use crate::infra::db::DbPool;
use std::sync::RwLock;

/// 全局应用状态。数据库连接池无锁共享；设置用 RwLock 以便运行时热更新。
pub struct AppState {
    pub db: DbPool,
    pub settings: RwLock<Settings>,
    pub settings_store: SettingsStore,
}

impl AppState {
    pub fn new(db: DbPool, settings_store: SettingsStore) -> Self {
        let settings = settings_store.load();
        Self { db, settings: RwLock::new(settings), settings_store }
    }

    /// 读设置的快照，避免把 RwLock 借出命令边界。
    pub fn settings(&self) -> Settings {
        self.settings.read().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn save_settings(&self, settings: Settings) -> Result<(), String> {
        self.settings_store.save(&settings)?;
        let mut guard = self
            .settings
            .write()
            .map_err(|_| "设置锁已损坏".to_string())?;
        *guard = settings;
        Ok(())
    }
}
```

- [ ] **Step 2: 写设置命令**

`src-tauri/src/commands/settings.rs`：

```rust
use crate::infra::config::Settings;
use crate::state::AppState;

/// 读取应用设置。API Key 不在此返回——它只在系统钥匙串里。
#[tauri::command]
pub fn get_settings(state: tauri::State<'_, AppState>) -> Result<Settings, String> {
    Ok(state.settings())
}

/// 保存应用设置并落盘。
#[tauri::command]
pub fn save_settings(
    state: tauri::State<'_, AppState>,
    settings: Settings,
) -> Result<(), String> {
    state.save_settings(settings)
}

/// 健康检查：确认数据库连接可用且迁移已应用。
#[tauri::command]
pub fn ping(state: tauri::State<'_, AppState>) -> Result<String, String> {
    let conn = crate::infra::db::conn(&state.db)?;
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM schema_version", [], |r| r.get(0))
        .map_err(|e| format!("查询迁移版本失败: {e}"))?;
    Ok(format!("ok, migrations={n}"))
}
```

`src-tauri/src/commands/mod.rs`：

```rust
pub mod settings;
```

- [ ] **Step 3: 重写 lib.rs 装配**

`src-tauri/src/lib.rs`：

```rust
mod commands;
mod infra;
mod models;
mod state;

use infra::config::SettingsStore;
use infra::db;
use state::AppState;
use std::path::PathBuf;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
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

> 若 `tauri::generate_context!()` 因缺少 `tauri.conf.json` 中的 `plugins.updater` 段报错，在 `tauri.conf.json` 增加：
> ```json
> "plugins": { "updater": { "endpoints": [], "pubkey": "" } }
> ```
> 更新器配置留空即禁用，不影响 S0。

- [ ] **Step 4: 编译验证**

Run: `cargo check --manifest-path src-tauri/Cargo.toml --message-format short`
Expected: 无 error。若报 `app.path()` 未找到，导入 `use tauri::Manager;`。

- [ ] **Step 5: 提交**

```bash
git add src-tauri/src/state.rs src-tauri/src/commands src-tauri/src/lib.rs
git commit -m "feat(app): AppState、设置命令与 Tauri 装配"
```

---

## Task 8: 前端骨架

**Files:**
- Create: `src/main.ts`（改）
- Create: `src/App.vue`（改）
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

- [ ] **Step 1: 写类型定义**

`src/types/models.ts`：

```ts
// 与 src-tauri/src/models.rs 一一对应（camelCase）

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
  createdAt: string
  updatedAt: string
}

export interface Material {
  id: number
  ipId: number
  source: string
  sourceId: number | null
  url: string | null
  title: string
  summary: string | null
  content: string | null
  category: string | null
  hotScore: number
  usedCount: number
  fingerprint: string | null
  createdAt: string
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
  createdAt: string
  updatedAt: string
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
  createdAt: string
}

export interface Comment {
  id: number
  recordId: number
  content: string
  sentiment: 'positive' | 'neutral' | 'negative' | 'question' | null
  intent: '求更新' | '质疑' | '纠错' | '催更' | '无' | null
  topic: '选题' | '深度' | '观点' | '干货' | '标题' | null
  createdAt: string
}

export interface FeedbackDigest {
  id: number
  ipId: number
  period: string
  summary: string
  directives: string
  topTopics: string | null
  badTopics: string | null
  createdAt: string
}

export interface PromptVersion {
  id: number
  ipId: number
  version: string
  body: string
  spec: string | null
  isActive: boolean
  createdAt: string
}

export interface TaskRun {
  id: number
  job: string
  status: 'queued' | 'running' | 'success' | 'failed'
  message: string | null
  attempt: number
  startedAt: string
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
  createdAt: string
}
```

- [ ] **Step 2: 写 api 客户端**

`src/api/client.ts`：

```ts
import { invoke } from '@tauri-apps/api/core'
import { message } from 'naive-ui'

/**
 * 统一的 invoke 包装：成功返回结果，失败弹一次中文提示并返回 null。
 * 错误处理只写这一处，页面层不再重复 try/catch。
 */
export async function withToast<T>(p: Promise<T>, label: string): Promise<T | null> {
  try {
    return await p
  } catch (e) {
    message.error(`${label}失败：${String(e)}`)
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

export const saveSettings = (settings: Settings) =>
  invokeApi<void>('save_settings', { settings })

export const ping = () => invokeApi<string>('ping')
```

- [ ] **Step 3: 写路由**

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
  ],
})

export default router
```

- [ ] **Step 4: 写应用外壳**

`src/layouts/AppShell.vue`：

```vue
<script setup lang="ts">
import { computed } from 'vue'
import { RouterLink, RouterView, useRoute } from 'vue-router'
import { NLayout, NLayoutHeader, NLayoutSider, NLayoutContent, NMenu, NText } from 'naive-ui'
import type { MenuOption } from 'naive-ui'

const route = useRoute()

const menuOptions: MenuOption[] = [
  { label: '人设配置', key: 'ip', path: '/ip' },
  { label: '素材库', key: 'materials', path: '/materials' },
  { label: '创作台', key: 'studio', path: '/studio' },
  { label: '发布管理', key: 'publish', path: '/publish' },
  { label: '数据看板', key: 'dashboard', path: '/dashboard' },
  { label: '设置', key: 'settings', path: '/settings' },
]

const activeKey = computed(() => String(route.name ?? 'ip'))
</script>

<template>
  <n-layout position="absolute">
    <n-layout-header bordered style="padding: 0 20px; display: flex; align-items: center; gap: 12px">
      <n-text strong style="font-size: 16px">个人IP内容闭环系统</n-text>
      <n-text depth="3" style="font-size: 12px">数据驱动创作 · 闭环持续迭代</n-text>
    </n-layout-header>
    <n-layout has-sider style="position: absolute; top: 64px; bottom: 0; left: 0; right: 0">
      <n-layout-sider bordered collapse-mode="width" :collapsed-width="48" :width="168" show-trigger>
        <n-menu :options="menuOptions" :value="activeKey" />
      </n-layout-sider>
      <n-layout-content style="padding: 16px; overflow: auto">
        <router-view />
      </n-layout-content>
    </n-layout>
  </n-layout>
</template>
```

- [ ] **Step 5: 写入口与根组件**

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
      <n-message-provider>
        <n-notification-provider>
          <app-shell />
        </n-notification-provider>
      </n-message-provider>
    </n-dialog-provider>
  </n-config-provider>
</template>
```

- [ ] **Step 6: 写六个占位页面**

每个页面用统一模板。以 `src/pages/IpProfile.vue` 为例：

```vue
<template>
  <n-card title="人设配置" :bordered="false">
    <n-empty description="S1 切片实现：人设表单 + 提示词实时预览" />
  </n-card>
</template>
```

`Materials.vue` / `Studio.vue` / `Publish.vue` / `Dashboard.vue` / `Settings.vue` 同构，`title` 与 `description` 分别替换为：
- 素材库 / S2 切片实现：素材表格、分类筛选、RSS 采集
- 创作台 / S3 切片实现：左素材右编辑器、流式生成、局部重写
- 发布管理 / S5 切片实现：待发布清单、回填数据、评论导入
- 数据看板 / S8 切片实现：平台对比、趋势图、爆款扑街清单
- 设置 / S0 实现 LLM 配置与调度开关，S7 追加提示词版本管理

- [ ] **Step 7: 类型检查**

Run: `pnpm typecheck`
Expected: 无错误。

- [ ] **Step 8: 提交**

```bash
git add src
git commit -m "feat(web): 前端骨架、hash 路由、Naive UI 外壳与六页框架"
```

---

## Task 9: 前端测试基建

**Files:**
- Create: `vitest.config.ts`
- Create: `src/api/__tests__/client.test.ts`
- Modify: `tsconfig.json`

- [ ] **Step 1: 写 vitest 配置**

`vitest.config.ts`：

```ts
import { defineConfig } from 'vitest/config'
import vue from '@vitejs/plugin-vue'

export default defineConfig({
  plugins: [vue()],
  test: {
    environment: 'jsdom',
    globals: true,
    include: ['src/**/*.test.ts'],
  },
})
```

`tsconfig.json` 的 `compilerOptions` 增加：

```json
"types": ["vitest/globals"]
```

- [ ] **Step 2: 写失败测试**

`src/api/__tests__/client.test.ts`：

```ts
import { describe, expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}))

vi.mock('naive-ui', () => ({
  message: { error: vi.fn() },
}))

import { invoke } from '@tauri-apps/api/core'
import { message } from 'naive-ui'
import { withToast } from '../client'

describe('withToast', () => {
  it('成功时原样返回结果', async () => {
    vi.mocked(invoke).mockResolvedValue({ ok: 1 })
    const r = await withToast(invoke('x'), '加载')
    expect(r).toEqual({ ok: 1 })
    expect(message.error).not.toHaveBeenCalled()
  })

  it('失败时弹出中文提示并返回 null', async () => {
    vi.mocked(invoke).mockRejectedValue('连接失败')
    const r = await withToast(invoke('x'), '加载')
    expect(r).toBeNull()
    expect(message.error).toHaveBeenCalledWith('加载失败：连接失败')
  })
})
```

- [ ] **Step 3: 运行测试确认通过**

Run: `pnpm test`
Expected: PASS，2 个测试。

- [ ] **Step 4: 提交**

```bash
git add vitest.config.ts src/api/__tests__ tsconfig.json
git commit -m "test(web): vitest 基建与 api 层错误处理测试"
```

---

## Task 10: S0 验收

- [ ] **Step 1: 全量后端测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: 全部 PASS，无 ignored 之外的失败。

- [ ] **Step 2: Clippy 零警告**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings`
Expected: 无输出。有警告就修，不要加 `#[allow]` 掩盖。

- [ ] **Step 3: 前端测试与构建**

Run: `pnpm test && pnpm build`
Expected: vitest 全绿；vite 构建成功产出 `dist/`。

- [ ] **Step 4: 桌面端冒烟**

Run: `pnpm tauri dev`
Expected: 窗口打开，侧边栏六个菜单可点击切换页面，「设置」页显示后端返回的默认配置（模型 `qwen3:14b`、超时 300 秒、采集间隔 2 秒）。

- [ ] **Step 5: 落库验证**

在 `pnpm tauri dev` 运行期间，检查 `%APPDATA%\com.lumen.personip\ip.db` 存在且含 10 张业务表 + `schema_version`；关闭应用重启后设置仍在。

Run: `sqlite3` 不可用时，用一段一次性 Rust 测试或直接看 `%APPDATA%\com.lumen.personip\settings.json` 被写入。

- [ ] **Step 6: 提交**

```bash
git add -A
git commit -m "chore(s0): 地基切片验收通过"
```

---

## S0 完成标志

- [ ] `cargo test` / `cargo clippy -D warnings` / `pnpm test` / `pnpm build` 四项全绿
- [ ] 桌面端能启动，六页可切换，后端配置能读回
- [ ] 数据库文件落在 `%APPDATA%\com.lumen.personip\ip.db`，迁移记录为 1，重启后数据仍在
- [ ] API Key 存储通道可用（钥匙串条目），配置文件里只有引用名
