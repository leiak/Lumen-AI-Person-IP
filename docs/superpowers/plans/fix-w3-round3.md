# W3 · 第三轮修复单（复审后的小修）

上一轮 4 项严重已全部解决（复审用并发探针实测通过）。本轮修 **1 项必须 + 6 项小修**。

---

## 必须 1：`comment` 的三个 CHECK 列没有任何护栏（与 `Material` 同型的洞）

**问题**：`001_init.sql` 共有 **10 个** CHECK 列。上一轮复审用探针逐列枚举后发现：

| 表.列 | CHECK | 实体 Default | 单测 | 真实 INSERT |
|---|---|---|---|---|
| source_config.kind | rss/comment_page | "rss" | ✅ | ✅ |
| source_config.enabled | 0/1 | true | ✅ | ✅ |
| prompt_version.is_active | 0/1 | false | ✅ | ❌ 无 |
| material.source | rss/manual/api | "rss" | ✅ | ✅ |
| article.status | draft/... | "draft" | ✅ | ✅ |
| publish_record.platform | wechat/... | "wechat" | ✅ | ✅ |
| task_run.status | queued/... | "queued" | ✅ | ✅ |
| **comment.sentiment** | positive/... | None | ❌ | ❌ |
| **comment.intent** | 求更新/... | None | ❌ | ❌ |
| **comment.topic** | 选题/... | None | ❌ | ❌ |

`comment` 三列当前**安全**（`Option<String>` → NULL，SQLite 的 CHECK 对 NULL 不判失败，复审已实测 `sentiment=NULL` 可入库），
但**没有任何护栏守着**。将来谁把 `sentiment: Option<String>` 改成 `String`（derive 默认空串），
入库会撞 `CHECK constraint failed: sentiment IN ('positive',...)`，而错误信息里不出现 "Comment" 字样——
这正是上一轮 `Material` 的同型洞。

**修法**：

1. `src-tauri/src/models.rs` 的护栏单测 `defaulted_entities_use_check_valid_values` 补三行：

```rust
        // comment 的三列 CHECK 约束：默认是 None（走 SQL NULL），必须是"未标注"而不是空串。
        assert!(Comment::default().sentiment.is_none());
        assert!(Comment::default().intent.is_none());
        assert!(Comment::default().topic.is_none());
```

2. `src-tauri/tests/model_defaults.rs` 补一条真实 INSERT（外键链：`ip_profile → article → publish_record → comment`）：

```rust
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
```

（需要把 `Comment` 加进该文件的 `use ip_desk_lib::models::{...}` 导入列表。）

3. `src-tauri/src/infra/db.rs` 里 `check_constraints_reject_invalid_enum` 目前只覆盖 4 个 CHECK 列
   （缺 `material.source` / `source_config.enabled` / `prompt_version.is_active` / comment 三列）。
   **把剩下 6 列也补进去**——这个测试是"非法值必须被拒"的另一半护栏，覆盖不全等于有洞。
   补的时候注意外键：`material` 需要 `ip_profile` 父行、`comment` 需要 `publish_record` 父行。

---

## 小修 1：`LlmConfig::default()` 的 model / keyring_user 是空串（新的隐式约定）

**问题**：上一轮把 `LlmConfig::default()` 的 `model` / `keyring_user` 改成空串（"未指定"），
由 `Settings::normalize()` 按角色补齐。这解决了「部分 llmLight 继承主模型」的 bug，
但**把"角色相关字段"的知识从类型里挪到了调用点**。

失败场景：S1 写 `fn build_client(cfg: &LlmConfig) -> Client` 时图省事
`let cfg = LlmConfig::default();`（"先跑通链路再接配置"）→ 客户端拿到 `model=""` 去打 Ollama
→ 服务端返回 `model '' not found`，而设置页明明显示 `qwen3:14b`，排查会绕远路。

**修法**：用 `#[serde(from = "LlmConfigWire")]` 把「反序列化的默认」与「`Default` 的值」分开——
反序列化时缺失的 model / keyring_user 一律空串（由 `normalize()` 按角色补齐），
而 `LlmConfig::default()` 保持返回**主模型的可用值**，可以单独使用。

`src-tauri/src/infra/config.rs`：

```rust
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
```

```rust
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
```

`LlmConfig` 本身改为：

```rust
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
```

`Settings::default()` 相应改成（`llm_light` 仍要显式给轻量模型的值）：

```rust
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
```

`Settings::normalize()` 里的四条角色回落**保持不变**（它们现在接的是 Wire 的空串）。

**加测试**：

```rust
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
```

> **注意**：上一轮的两条测试（`partial_llm_light_object_does_not_inherit_primary_defaults`、
> `missing_llm_light_object_uses_light_defaults`）必须**继续通过**。
> 它们正是「部分 llmLight 不继承主模型」的护栏——如果改成 Wire 之后它们红了，说明改错了。

---

## 小修 2：`TaskRun.started_at` 缺「插入时不要显式写这一列」的注释

`task_run.started_at` 的 schema 是 `TEXT DEFAULT (datetime('now','localtime'))`，同样有 DB 默认值，
但模型默认 `""`，且**没有**那行注释。其它 10 处时间字段都有。

```rust
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 任务列表的"开始时间"会变成空的。
    pub started_at: String,
```

## 小修 3：`replace_settings` 是 `pub`，可以绕过 `save_lock` 直接改内存

失败场景：S2 加一个"重置为默认设置"的命令时顺手调 `state.replace_settings(Settings::default())`（不落盘）
→ 内存变成默认值、磁盘还是旧值，`get_settings` 显示已重置但重启后又变回去；
若与另一个正在进行的 `save_settings` 交错，还会出现内存/磁盘分叉（正是上一轮修掉的那类问题）。

**修法**：改成**私有**方法（当前只有 `save_settings` 内部在用）。

```rust
    /// 只更新内存状态（磁盘已写好的前提下）。
    ///
    /// **私有**：外部调用方必须走 `save_settings`（它持 `save_lock` 临界区），
    /// 否则会绕过串行化，造成内存/磁盘分叉。
    fn replace_settings(&self, settings: Settings) -> Result<(), String> {
```

## 小修 4：崩溃残留的 tmp 文件没有回收机制

`save()` 成功路径会 `remove_file` 掉自己的临时文件，但**进程被强杀/断电**时临时文件会残留。
唯一命名让残留从"最多 1 个"变成"每次崩溃多 1 个"，永不回收。

**修法**：加一个清理函数，在 `save()` 写新临时文件**之前**调用。

```rust
/// 清理上次崩溃残留的临时设置文件。
///
/// 正常路径下 `save` 会 `remove_file` 掉自己的临时文件；
/// 但进程被强杀/断电时临时文件会残留，而唯一命名让残留只增不减。
///
/// 只删「同目录 + 名字含 `.tmp.` + 修改时间早于 1 小时」的，
/// 避免误删其它进程正在写的临时文件。
fn cleanup_stale_tmp_files(path: &Path) {
    let Some(dir) = path.parent() else { return };
    if dir.as_os_str().is_empty() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let Some(cutoff) = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(3600))
    else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.contains(".tmp.") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else { continue };
        if modified < cutoff {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
```

在 `save()` 里，`let tmp = unique_tmp_path(&self.path);` **之前**加一行：

```rust
        cleanup_stale_tmp_files(&self.path);
```

**加测试**：

```rust
/// 崩溃残留的临时文件会被回收（早于 1 小时的）。
#[test]
fn stale_tmp_files_are_cleaned_up_on_save() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let path = dir.path().join("settings.json");
    let store = SettingsStore::new(path.clone());
    // 造一个"很久以前"残留的临时文件
    let stale = dir.path().join("settings.json.tmp.999.1.0");
    std::fs::write(&stale, "{}").expect("写残留文件");
    // 把它的修改时间改到 2 小时前
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
    filetime_set(&stale, old);
    store.save(&Settings::default()).expect("保存设置");
    assert!(!stale.exists(), "过期残留的临时文件应被清理");
}
```

> `filetime_set` 需要一个能改 mtime 的手段。若不想引入依赖，可以改用另一种测法：
> **直接把文件名的 `.tmp.` 换成当前时间戳之前的**不行（名字不含时间语义）。
> 更简单的替代：把清理条件里的"早于 1 小时"改成可注入的阈值，测试时传 0。
> 推荐做法：把 `cleanup_stale_tmp_files(path)` 改成
> `cleanup_stale_tmp_files(path, max_age: Duration)`，
> 生产调用传 `Duration::from_secs(3600)`，测试传 `Duration::from_secs(0)`。
> 这样测试不需要改 mtime，也不引入新依赖。

## 小修 5：`ping` 的错误文案写死"不完整"

集合不等也可能是"应用版本**多于**期望"（降级安装），文案语义不准。

```rust
        if applied != expected {
            tracing::warn!("迁移版本不一致: 已应用 {applied:?}, 期望 {expected:?}");
            let msg = if applied.len() < expected.len() {
                format!(
                    "数据库迁移版本不完整（已应用 {} 个，期望 {} 个）",
                    applied.len(),
                    expected.len()
                )
            } else {
                format!(
                    "数据库迁移版本超出预期（已应用 {} 个，期望 {} 个）",
                    applied.len(),
                    expected.len()
                )
            };
            return Err(msg);
        }
```

## 小修 6：两处注释过时

**(a)** `src-tauri/src/state.rs` 的 `save_settings` 文档注释还写着"调用方据此更新内存状态"，
但现在方法**自己**更新内存、只是把归一化结果**返回**给调用方。改成：

```rust
    /// 落盘设置并更新内存状态。**保存串行化**：并发保存会互相踩。
    ///
    /// 「写盘 + 更新内存」在 `save_lock` 临界区内完成，内存与磁盘不会分叉。
    ///
    /// 返回**实际写盘的那份**（已归一化）——调用方拿它回显，
    /// 否则界面显示的是归一化前的旧值（例如采集间隔 0），与实际生效值不一致。
```

**(b)** `src-tauri/src/models.rs:3` 的注释写"前端 `types/models.ts` 与之一一对应"，
但该文件**还不存在**（Task 8 才建）。改成：

```rust
/// 所有实体统一 camelCase 出参，前端 `src/types/models.ts` 与之一一对应
/// （前端类型定义在 S0 Task 8 建立）。
```

---

## 本轮不做

| 项 | 处置 |
|---|---|
| `created_at`/`updated_at` 改 `Option<String>` | 推迟到 S1（理由同上一轮） |
| `IpProfile` 必填字段校验、`hot_score` 可空、`FromRow` 助手 | 推迟到 S1 |
| `save_lock` 中毒后永久不可写 | 接受。release profile 是 `panic = "abort"`，panic 直接终止进程，中毒不可观测；且临界区内没有 panic 路径（三处失败都是 `Err` 返回）。症状是显式的"保存锁已损坏"，用户重启即恢复 |
| `unique_tmp_path` 的跨进程唯一性 | 接受（pid + 纳秒 + 进程内计数器；单实例插件已禁止两个实例并存） |
| `models.rs` 序列化断言用 `contains` 较弱 | Nit，接受 |
| 4 条 `unused_dependencies` 警告 | 接受（非 rustc lint） |

---

## 验证要求

```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

预期：测试数从 44 增加到 **47**
（新增：comment 集成 INSERT 1 + `llm_config_default_is_directly_usable` 1 + `stale_tmp_files_are_cleaned_up_on_save` 1；
`db.rs` 的 `check_constraints_reject_invalid_enum` 补列不新增用例，只扩覆盖）。

**另外必须做真机启动验证**：

```bash
cargo build --manifest-path src-tauri/Cargo.toml
```

启动 `src-tauri/target/debug/ip-desk.exe`，确认进程存活、无 `panicked at`；`taskkill //F //IM ip-desk.exe` 收尾。

## 同步文档

把 `docs/superpowers/plans/2026-12-10-s0-foundation.md` 的 **Task 3 / Task 4 / Task 6 / Task 7** 代码块
同步成本轮实际实现（逐字一致），并更新测试数文案。

## 提交

```
fix(models): 补 comment 三列 CHECK 护栏与 TaskRun.started_at 注释
fix(config): LlmConfig::default() 恢复可用值，反序列化走 LlmConfigWire
fix(app): replace_settings 私有化、清理崩溃残留 tmp、ping 文案区分方向
docs: 同步 S0 Task 3-4-6-7 代码块
```
