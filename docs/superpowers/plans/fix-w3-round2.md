# W3 · 第二轮修复单（代码质量审查后）

代码质量审查结论：**⚠️ 4 项严重 + 若干建议**。本轮修 4 项严重 + 6 项值得改的建议，其余推迟或接受。

---

## 严重 1：`Material` 的 `derive(Default)` 违反 `CHECK` 约束

**问题**：`material.source` 的 CHECK 是 `('rss','manual','api')`，但 `Material` 用 derive(Default)，
`source` 落成空串 `""`。审查者已实测：
`INSERT INTO material (ip_id, source, title) VALUES (1, '', 'x')` → `CHECK constraint failed: source IN ('rss','manual','api')`。

S2 采集器按 models.rs 注释推荐的写法（`Material { ip_id: 1, title: "标题".into(), ..Default::default() }`）入库会直接撞约束，
而错误信息里**不出现 "Material" 字样**，排查成本极高。

**修法**：给 `Material` 写手写 `impl Default`，`source: "rss".to_string()`。

```rust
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
            created_at: String::new(),
        }
    }
}
```

## 严重 2：默认值护栏有洞——漏掉了 `Material`

**问题**：两道护栏（单测 `defaulted_entities_use_check_valid_values` + 集成测试
`default_entities_pass_database_check_constraints`）都只覆盖手写 Default 的 4 个实体，
**唯独漏掉还是 derive(Default) 的 `Material`**——护栏的价值全在"枚举齐全"，漏一个等于没有。

**修法**：把 `Material` 补进两道护栏。

单测加一行：
```rust
assert_eq!(Material::default().source, "rss");
```

集成测试加一段真实 INSERT（`material` 的外键父表是 `ip_profile`，上面已插过）：
```rust
// Material::default() 的 source = 'rss'。
let material = Material { ip_id: 1, title: "素材".into(), ..Default::default() };
conn.execute(
    "INSERT INTO material (ip_id, source, title) VALUES (?1, ?2, ?3)",
    rusqlite::params![material.ip_id, material.source, material.title],
)
.expect("Material 默认值应能入库");
```

## 严重 3：生产路径绕过了被测代码

**问题**：`AppState::save_settings()` **只在 state.rs 的单元测试里被调用**，
生产命令 `commands/settings.rs::save_settings` 自己实现了「`store.save()` + `replace_settings()`」两步。

删掉命令里那句 `state.replace_settings(normalized)`，磁盘写对了、内存没更新，
`get_settings` 仍返回旧值——**而 38 个单测 + 1 个集成测试全部照样绿**。

**修法**：命令层必须走被测的那条路径。重构 `AppState`：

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
    /// 返回**实际写盘的那份**（已归一化）——调用方据此更新内存状态，
    /// 否则内存里留的是归一化前的旧值（例如采集间隔 0），与磁盘不一致。
    pub fn save_settings(&self, settings: Settings) -> Result<Settings, String> {
        // 持锁到「写盘 + 写内存」都完成为止。
        let _guard = self.save_lock.lock().map_err(|_| "保存锁已损坏".to_string())?;
        let normalized = self.settings_store.save(&settings)?;
        self.replace_settings(normalized.clone())?;
        Ok(normalized)
    }

    /// 只更新内存状态（磁盘已写好的前提下）。
    pub fn replace_settings(&self, settings: Settings) -> Result<(), String> {
        let mut guard = self
            .settings
            .write()
            .map_err(|_| "设置锁已损坏".to_string())?;
        *guard = settings;
        Ok(())
    }
}
```

命令层随之改成**直接调被测的那条路径**：

```rust
use crate::infra::config::Settings;
use crate::state::AppState;

/// 读取应用设置。API Key 不在此返回——它只在系统钥匙串里。
#[tauri::command]
pub fn get_settings(state: tauri::State<'_, AppState>) -> Result<Settings, String> {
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
```

> `state.inner().clone()` 拿到的是 `AppState` 的廉价克隆（字段全是 Arc / 池句柄），
> 可以搬进 `'static` 闭包。**不要**把 `tauri::State` 本身搬进去——它带生命周期。

## 严重 4：保存流程没有串行化，落盘与更新内存也不是原子的

**问题 A（临时文件互踩）**：`SettingsStore::save` 用**固定**的临时文件名 `settings.json.tmp`。
并发两次保存：T1 写 tmp → T2 写 tmp（截断）→ T1 rename tmp→settings.json（**存进去的是 T2 的内容**）
→ T2 rename 失败 → 前端收到"替换设置文件失败"，但磁盘上留下的是**另一次请求**的值。

**问题 B（内存/磁盘分叉）**：T1 写盘 A，T2 写盘 B（磁盘=B），T2 更新内存=B，T1 更新内存=A
→ **内存=A、磁盘=B**。此刻 `get_settings` 返回 A，重启后又变成 B。

**修法 1：唯一临时文件名**（`infra/config.rs`）：

```rust
use std::sync::atomic::{AtomicU64, Ordering};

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
```

`save()` 里把
```rust
let tmp = self.path.with_extension("json.tmp");
```
改成
```rust
let tmp = unique_tmp_path(&self.path);
```

> 现有的 `save_is_atomic_and_leaves_no_tmp_file` 测试用「文件名以 `.tmp` 结尾」来筛残留，
> 新命名是 `settings.json.tmp.123.456.789`——**不以 `.tmp` 结尾**，该测试会漏检。
> 必须把筛选条件改成 `n.contains(".tmp")`。

**修法 2：保存串行化**（严重 3 的 `save_lock` 已含）：「写盘 + 写内存」在同一把 `Mutex` 的临界区内。

---

## 建议 1：`ping` 查的是行数不是版本号，且把 rusqlite 原始错误抛给前端

**问题**：`ping` 查 `SELECT COUNT(*) FROM schema_version`，得到的是**已应用迁移条数**。
期望 001+002、实际只应用了 001 时，`ping` 仍返回 "ok, migrations=1"——**健康检查给假绿灯**。
且 `format!("查询迁移版本失败: {e}")` 把 rusqlite 原始错误送前端，可能带出本机路径。

**修法**（`infra/db.rs` 加两个公开函数）：

```rust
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
```

（`applied_versions` 保持私有，`applied_versions_sorted` 是它的公开包装。）

`commands/settings.rs` 的 `ping` 改成：

```rust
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
            return Err(format!(
                "数据库迁移版本不完整（已应用 {} 个，期望 {} 个）",
                applied.len(),
                expected.len()
            ));
        }
        let version = applied.last().copied().unwrap_or(0);
        Ok::<String, String>(format!("ok, schema=v{version}"))
    })
    .await
    .map_err(|e| format!("健康检查任务失败: {e}"))?
}
```

> 回前端的文案**不含**本机路径、不含 rusqlite 原始错误；细节进 `tracing::warn!`。

## 建议 2：`save_settings` 不返回归一化后的值

**问题**：用户把采集间隔填成 0，后端 normalize 成 2 并落盘，但命令返回 null，
前端本地状态仍是 0 → 界面显示 0、实际按 2 秒跑。

**修法**：已在严重 3 的命令签名里改掉了——`save_settings` 返回 `Result<Settings, String>`，
返回值就是归一化后的那份。前端 `src/api/settings.ts` 相应改成：

```ts
export const saveSettings = (settings: Settings) =>
  invokeApi<Settings>('save_settings', { settings })
```

## 建议 3：`tracing_subscriber::fmt().init()` 会 panic

**问题**：`init()` 在已有全局 subscriber 时 panic：
`attempted to set a global default tracing subscriber twice`。
`run()` 是 `pub` 的，同进程内二次调用（比如将来加的集成测试起真实 app）就会炸。

**修法**：改用 `try_init()`，失败时只记一行日志（已经有全局 subscriber 说明已经初始化过，不是错误）。

```rust
// try_init 而非 init：init 在已有全局 subscriber 时会 panic。
// 这里失败说明已经初始化过了，记一行即可。
if let Err(e) = tracing_subscriber::fmt()
    .with_max_level(tracing::Level::INFO)
    .try_init()
{
    tracing::debug!("日志 subscriber 已初始化过: {e}");
}
```

## 建议 4：`llmLight` 部分配置会让轻量模型去读**主模型**的钥匙串条目（真 bug）

**问题**：`LlmConfig` 上有容器级 `#[serde(default)]`，缺字段时用 `LlmConfig::default()` 填。
而 `LlmConfig::default()` 的 `keyring_user` 是 `"llm-primary"`、`model` 是 `"qwen3:14b"`。

审查者实测：解析 `{"llmLight":{"model":"x"}}` → `llmLight.keyring_user == "llm-primary"`
（轻量模型去读主模型的钥匙串条目）、`llmLight.model` 也变成 `"qwen3:14b"`（轻量模型用上了大模型）。
而解析 `{}` 得到的是 `"llm-light"`。**"部分对象"与"整体缺失"两条路径结果不同**。

**修法**：把"角色相关"的两个字段（`model` / `keyring_user`）在 `LlmConfig` 里默认成**空串**，
由 `Settings::normalize()` 按角色补齐。空串 = "未指定"，语义明确。

```rust
/// 长文生成模型的默认模型名。
pub const DEFAULT_LLM_MODEL: &str = "qwen3:14b";
/// 轻量任务模型的默认模型名（评论打标、摘要）。
pub const DEFAULT_LLM_LIGHT_MODEL: &str = "qwen2.5:7b-instruct";
/// 长文生成模型在系统钥匙串里的条目名。
pub const DEFAULT_LLM_KEYRING_USER: &str = "llm-primary";
/// 轻量任务模型在系统钥匙串里的条目名。
pub const DEFAULT_LLM_LIGHT_KEYRING_USER: &str = "llm-light";

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: "http://192.168.18.14:11434/v1".to_string(),
            // model 与 keyring_user 与「角色」有关（主模型 vs 轻量模型），
            // 不能在这里定死——否则配置文件里只写了 llmLight 的一部分字段时，
            // 剩下的字段会被填成主模型的值（轻量模型去读主模型的钥匙串条目）。
            // 空串 = 未指定，由 Settings::normalize() 按角色补齐。
            model: String::new(),
            keyring_service: "com.lumen.personip".to_string(),
            keyring_user: String::new(),
            temperature: 0.7,
            timeout_secs: 300,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            llm: LlmConfig {
                model: DEFAULT_LLM_MODEL.to_string(),
                keyring_user: DEFAULT_LLM_KEYRING_USER.to_string(),
                ..LlmConfig::default()
            },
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
```

`normalize()` 里补角色回落：

```rust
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
```

**加测试**：

```rust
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
```

> 现有的 `llm_light_is_separate_from_main_model` 测试断言
> `s.llm.model == "qwen3:14b"`、`s.llm_light.model == "qwen2.5:7b-instruct"`——
> 改成常量引用后仍应通过。

## 建议 5：`config.rs` 注释与代码矛盾

**问题**：注释说轻量模型"不能与主模型共用同一把密钥、同一 endpoint"，
但 `llm_light` 是 `LlmConfig { ..LlmConfig::default() }`，`base_url` 与主模型**完全相同**。

**修法**：把注释改成与代码一致的口径。

```rust
            // 轻量模型用于评论打标/摘要：小模型 + **独立的钥匙串条目**。
            // 密钥条目必须分开（keyring_user 不同）；
            // endpoint 可以与主模型共用——本项目默认就指向同一台 Ollama。
```

## 建议 6：`models.rs` 的 `created_at` / `updated_at` 是空串，会覆盖数据库默认值

**问题**：DB 列是 `TEXT DEFAULT (datetime('now','localtime'))`，但模型的默认值是 `""`。
将来若写一个「结构体全字段入库」的通用插入助手，显式写 `created_at = ''`
会**覆盖掉 DB 的时间默认值**（审查者已实测落盘 `created_at=[]` 为空）。

**本轮修法（不改类型，只立约定 + 加护栏）**：
把 `created_at` / `updated_at` 改成 `Option<String>` 会波及前端类型与全部读取路径，
而真正的问题在**插入语句要不要列这两列**——那是 S1 领域层的事，领域层还不存在。

本轮做两件成本极低、立刻有用的事：

1. `models.rs` 里给这两个字段加文档注释，写清约定。
2. 加一条集成测试，证明"不写这两列时数据库默认值生效"——把约定固化下来。

```rust
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: String,
```

集成测试（加进 `tests/model_defaults.rs`）：

```rust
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

**同时在计划的全局约定里加一条**（`docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md`）：

> **插入语句一律不列 `created_at` / `updated_at` 两列**。
> 显式写空串会覆盖掉 DB 的 `datetime('now','localtime')` 默认值，
> 列表页会出现空的创建时间，且没有任何测试会红。

---

## 本轮不做（推迟或接受）

| 项 | 处置 |
|---|---|
| `created_at`/`updated_at` 改 `Option<String>` | **推迟到 S1**。领域层的插入助手还不存在，届时一并做（改类型会波及前端 `types/models.ts` 与全部读取路径，现在动为时过早） |
| `IpProfile` 的 name/domain/persona 空串默认值 | 推迟到 S1（命令层校验非空） |
| `hot_score`/`sim_score`/`weight` 对应列可空 | 推迟到 S1（届时统一决定 `Option<f64>` 还是列加 NOT NULL；schema 已定稿则不动） |
| 序列化断言用 `text.contains` 弱 | Nit，接受 |
| 给实体加 `FromRow` 行映射助手 | 推迟到 S1（届时统一加，避免散落各切片） |
| `cargo` 的 4 条 `unused_dependencies` 警告 | 接受（`feed-rs`/`scraper`/`sha2`/`tokio-cron-scheduler` 是后续切片预置的依赖，非 rustc lint，`-D warnings` 管不到） |
| `ping` 之外再加工���健康检查项 | 推迟到 S9 |

---

## 验证要求

```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

预期：测试数从 39 增加到 **44**（新增：Material 单测断言 1 + Material 集成 INSERT 1 +
`partial_llm_light_object_does_not_inherit_primary_defaults` 1 +
`missing_llm_light_object_uses_light_defaults` 1 +
`timestamps_are_filled_by_database_default` 1 = 44）；clippy 无 error。

**另外必须做真机启动验证**（W3 第一轮就是因为这个漏了）：

```bash
cargo build --manifest-path src-tauri/Cargo.toml
```

启动 `src-tauri/target/debug/ip-desk.exe`，确认进程存活、无 `panicked at`；
`taskkill //F //IM ip-desk.exe` 收尾。

## 同步文档

把 `docs/superpowers/plans/2026-12-10-s0-foundation.md` 的 Task 6 / Task 7 代码块
同步成本轮实际实现（逐字一致），并更新 Task 8 的 `src/api/settings.ts`
（`saveSettings` 的返回类型从 `void` 改成 `Settings`）。

## 提交

分三次提交：

```
fix(models): Material 默认值补 source，手写 Default 满足 CHECK 约束
fix(app): 保存串行化 + 唯一临时文件名，命令走被测路径
fix(config): llmLight 部分配置不再继承主模型的模型名与钥匙串条目
docs: 同步 S0 Task 6-7 代码块与时间戳插入约定
```
