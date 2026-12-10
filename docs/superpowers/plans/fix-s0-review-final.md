# S0 终审修复单（最终轮）

> **来源**：`agent-skills:code-reviewer` 对 `main...feature/s0-foundation` 的整片审查，结论 **REQUEST CHANGES**（4 Must / 7 Should / 若干 Nit）。
> **本单处置**：逐条定夺「改 / 不改 / 推迟」，并写明理由。改的部分拆成两个实施批次（A：Rust 侧；B：文档与前端）。

**审查给出的验证基线**：`cargo test` 44 单测 + 4 集成 = 48 全绿；`cargo clippy --all-targets -- -D warnings` 退出码 0；`pnpm typecheck` 零错误；`pnpm test` 2 passed。

**审查明确无问题的维度**（不需要动）：命令注入、路径穿越、SQL 注入、SQL↔Rust↔TS 三方模型一致性、CHECK 约束与默认值对应、迁移的并发正确性、连接级 PRAGMA、钥匙串通道当前无泄漏路径。

---

## 处置总表

| 编号 | 问题 | 处置 | 落在 |
|---|---|---|---|
| **M1** | 计划文档内嵌的 `001_init.sql` 副本漂移，且副本里是**错误指令**（`Option<i64>` 的 `unwrap_or_default()` 得 `"0"` 不是空串） | **改** | B |
| **M2** | `migrations/` 里的新文件若没注册进 `MIGRATIONS`，迁移静默不执行，`ping` 仍报 ok | **改**（加护栏测试） | A |
| **M3** | 「API Key 只进钥匙串」是头号硬约束，但**零护栏**——加一个 `pub api_key: String` 就能同时泄漏到前端与 settings.json | **改**（加键集护栏测试） | A |
| **M4** | `fs:allow-appdata-write` + fs 插件 → webview 可递归删除应用自身数据目录（`ip.db`、`settings.json`）；而 S0 一行 fs 代码都没用 | **改**（删插件与权限） | A（Rust）+ B（文档同步） |
| **S1** | `save_settings` / `get_settings` / `ping` 的 IPC 契约（命令名 + 参数名）零测试 | **改** | B |
| **S2** | `save_lock` 的「并发保存串行化 / 内存磁盘不分叉」承诺零测试——删掉锁全部测试仍绿 | **改** | A |
| **S3** | 命令层必须返回**归一化后**的那份，但命令边界没测 | **改**（补 `save_settings` 返回值的断言） | A |
| **S4** | `cleanup_stale_tmp_files` 的「不误删正在写的临时文件」保证零测试（现有测试全用 `max_age=0`，把年龄判断整段删掉也不红） | **改** | A |
| **S5** | 「设置文件解析失败」在 release 版对用户完全不可见（唯一线索是 release 看不到的 `tracing::warn!`） | **推迟到 S9** | 见下 |
| **S6** | Rust 时间字段是 `String` 而 SQL 列可空，`get::<_, String>` 遇 NULL 直接报错 | **已在 S1 Task 1 修完** | — |
| **S7** | 分层约定没落到代码注释里，SQL 容易写进 `commands/` 或 `infra/db.rs` | **改**（写进 `commands/mod.rs` 模块注释） | A |
| Nit 1 | 计划文档里的 TS 代码块少两行注释 | **改** | B |
| Nit 2 | 计划文档里 capabilities 的 `"windows": ["main"]` 展开成多行，纯格式 | **改** | B |
| Nit 3 | `get_settings` 是同步命令 → 跑在**主线程**；下一个给它加 DB 查询的人会卡住 UI | **改**（改 async） | A |
| Nit 4 | `Material.source` 在 TS 里是 `string`，同类枚举字段都是字面量联合类型 | **改** | B |
| Nit 5 | `tauri.conf.json` 的 `"pubkey": ""` 看起来像「已配置」 | **不改** | 见下 |
| Nit 6 | `"csp": null` | **推迟到 S2** | 见下 |
| Nit 7 | Cargo.toml 里 5 个声明了但没用到的直接依赖（tokio / chrono / thiserror / anyhow / reqwest） | **改**（加注释说明是留给 S2/S3 的，不删） | A |
| Nit 8 | `keyring_service` 前端可写 → 将来 `set_api_key` 可能把密钥写进任意凭据条目 | **推迟到 S3**，写进 S3 计划的硬约束 | 见下 |
| Nit 9 | 路由没有 catch-all，未知 hash 渲染出只有侧边栏的空壳 | **改** | B |
| Nit 10 | `NMessageProvider` 挂着但没人用 `useMessage()`；提示实际走 `createDiscreteApi` | **改**（加注释点明） | B |
| Nit 11 | `Settings.vue` 的「尚未读到后端配置」把「读失败」和「还没读」混为一谈 | **改** | B |
| Nit 12 | `package.json` 里的 `@tauri-apps/plugin-fs` 无引用 | **不改** | 见下 |

---

## 推迟项的判断

### S5 —— 设置解析失败对用户不可见 → 推迟到 S9

**是真问题**：用户手改 `settings.json` 写坏一个字段 → 整份配置静默归零 → 界面照常显示默认模型名 → 用户以为配置生效了。`config.rs` 自己的注释承认这是「最难排查的一类问题」。

**为什么现在不做**：完整修复要串 4 处——`SettingsStore::load()` 回传警告文本 → `AppState` 存警告 → 新增一个 IPC 命令 → `Settings.vue` 顶部渲染 `n-alert`。这是**功能**，不是护栏；S1 的范围是「人设配置 + 提示词预览」，塞进来会让切片的验收点变模糊。

**为什么不能忘**：S9 做「落盘日志 + 备份」时一并做，届时还有落盘日志兜底，用户能查到「配置为什么丢了」。

### Nit 5 —— updater `pubkey: ""` → 不改

空串是 Tauri 脚手架的默认值。改成 `null` 可能让 `tauri-plugin-updater` 的配置反序列化失败，反而在启动期炸。**等 S9 真做「应用内更新」时**（那时会配置真实的 minisign 公钥）一并处理。

### Nit 6 —— `csp: null` → 推迟到 S2

技术方案的安全章节要求内容合规检查，页面将来会渲染远端 RSS 标题、评论、大模型输出。但**现在加 CSP 会打断 Vite dev server 的 HMR**（需要 `unsafe-inline` 与 `ws:`），得不偿失。

**S2 开始渲染远端内容前**必须落一条 `default-src 'self'`。写进 S2 计划的开工前置条件。

### Nit 8 —— `keyring_service` 前端可写 → 推迟到 S3，但列成硬约束

用户的原始约束是「配置文件里只留 `keyring_service` / `keyring_user` 引用名」，所以 `keyring_service` 出现在配置里是**符合用户规格的**，不是缺陷。

**但**将来写 `set_api_key` 命令时，若直接采用前端传来的 `keyring_service`，被劫持的 webview 就能把密钥写进任意 Windows 凭据条目。S3 落地 `set_api_key` 时必须：**服务名用 Rust 侧常量 `DEFAULT_KEYRING_SERVICE`**，只让 `keyring_user` 可配。

### Nit 12 —— `package.json` 里的 `@tauri-apps/plugin-fs` → 不改

Rust 侧的 fs 插件删掉之后，webview 的 `invoke('plugin:fs|remove', …)` 会直接报「插件未注册」，**安全收益已经拿到**。JS 侧的包从未被 import（`grep` 全项目零引用），留着是纯装饰。

删它要动 `pnpm-lock.yaml`，而本机 pnpm/npm 环境出过问题——为了零收益去碰锁文件不值得。记为 S9 的清理项。

---

## 批次 A：Rust 侧安全与护栏

**Files:**
- Modify: `src-tauri/src/lib.rs`（删 fs 插件；`get_settings` 改 async 在 `commands/settings.rs`）
- Modify: `src-tauri/src/commands/settings.rs`（`get_settings` → `async fn`）
- Modify: `src-tauri/src/commands/mod.rs`（分层约定模块注释）
- Modify: `src-tauri/src/infra/db.rs`（M2 护栏测试）
- Modify: `src-tauri/src/infra/config.rs`（M3 键集护栏测试 + S4 临时文件护栏测试）
- Modify: `src-tauri/src/state.rs`（S2 并发保存测试 + S3 返回值断言）
- Modify: `src-tauri/Cargo.toml`（删 `tauri-plugin-fs`；Nit 7 加注释）
- Modify: `src-tauri/capabilities/default.json`（删 `fs:allow-appdata-write`）

### A1. 删掉 fs 插件与权限（M4）

`src-tauri/src/lib.rs` 删掉这一行：

```rust
        .plugin(tauri_plugin_fs::init())
```

`src-tauri/capabilities/default.json` 的 `permissions` 删掉这一行：

```json
    "fs:allow-appdata-write",
```

`src-tauri/Cargo.toml` 的 `[dependencies]` 删掉这一行：

```toml
tauri-plugin-fs = "2.8.0"
```

> **插件与权限必须同时删**：只删权限而留着插件，是多余攻击面；只删插件而留着权限，Tauri 在运行时初始化 capability 时会报「插件未注册」而启动失败。
>
> **权限的实际危害**：`fs:allow-appdata-write` = 权限集 `write-all`（含 `allow-remove` / `allow-rename`）+ scope `$APPDATA/*`。Tauri 的 fs scope 用 `require_literal_separator: true`，`$APPDATA/*` 只匹配**一级**，正好命中应用自己的 `app_data_dir()`（`$APPDATA\com.lumen.personip`）。而插件的 `remove` 对目录走 `std::fs::remove_dir_all`，是**递归删除**。合起来：webview 里一行 `await invoke('plugin:fs|remove', { path: '$APPDATA/com.lumen.personip' })` 就能把 `ip.db`、`settings.json` 连同整个数据目录删掉。
>
> **为什么现在删**：S0 没有任何代码用到 fs 插件（全项目 `grep` 零引用），这份权限是纯多余的攻击面。真正需要 fs 的切片（S3 导入草稿 / S5 导出清单 / S9 备份）再加回来，且 scope 必须收窄到具体子目录、**绝不能包含数据目录本身**。

验证：

```bash
cargo build --manifest-path src-tauri/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml
```

### A2. `get_settings` 改 async（Nit 3）

`src-tauri/src/commands/settings.rs`：

```rust
/// 读取应用设置。API Key 不在此返回——它只在系统钥匙串里。
///
/// **async**：Tauri v2 里同步命令跑在**主线程**上。同文件的 `save_settings`/`ping`
/// 是 async，这里保持一致——下一个给本命令加数据库查询的人不会踩到
/// 「主线程上跑 rusqlite 阻塞调用」的坑（`infra/db.rs` 里明确警告过这一点）。
#[tauri::command]
pub async fn get_settings(state: tauri::State<'_, AppState>) -> Result<Settings, String> {
    state.settings()
}
```

函数体不变（`state.settings()` 只是 RwLock 读 + clone，不碰数据库）。

### A3. M2 护栏：迁移文件必须都被注册

加在 `src-tauri/src/infra/db.rs` 的 `mod tests` 里：

```rust
    /// `migrations/` 目录下的每个 .sql 文件都必须在 `MIGRATIONS` 里注册。
    ///
    /// 漏注册的后果是**静默**的：迁移不执行、`ping` 依然报 `ok, schema=v1`，
    /// 直到业务代码第一次查那张表才炸 "no such table"，且报错点在业务代码里，
    /// 排查成本极高。已有的 `migrations_are_ordered_by_version` 只保证
    /// 「已注册的按版本升序」，完全不覆盖「磁盘上的文件都注册了」。
    #[test]
    fn every_migration_file_is_registered() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut on_disk: Vec<i64> = std::fs::read_dir(&dir)
            .expect("读 migrations 目录")
            .filter_map(Result::ok)
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                if !name.ends_with(".sql") {
                    return None;
                }
                // 文件名约定：`NNN_描述.sql`，前缀即版本号。
                name.split('_').next()?.parse().ok()
            })
            .collect();
        on_disk.sort_unstable();
        assert_eq!(
            on_disk,
            expected_versions(),
            "migrations/ 目录里的文件与 MIGRATIONS 注册表不一致：有文件没注册，或注册了没文件"
        );
    }
```

### A4. M3 护栏：`Settings` 的序列化键集是钉死的

加在 `src-tauri/src/infra/config.rs` 的 `mod tests` 里：

```rust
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
```

> 键名来自 `#[serde(rename_all = "camelCase")]`。往 `Settings` 加任何字段都会让这条红——**这是有意的**：加字段的人必须同时更新这条断言，从而被迫想清楚「这个字段是不是明文密钥」。

### A5. S4 护栏：未过期的临时文件不能被删

加在 `src-tauri/src/infra/config.rs` 的 `mod tests` 里：

```rust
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
```

### A6. S2 + S3 护栏：并发保存串行化、返回值是归一化后的

加在 `src-tauri/src/state.rs` 的 `mod tests` 里：

```rust
    /// 并发保存必须串行化：内存里的最终内容与磁盘上的最终内容必须来自**同一次**保存。
    ///
    /// `save_lock` 的存在理由就是「并发保存会互相踩」。若把它删掉（或把
    /// `replace_settings` 挪到临界区外），可能出现「内存被 A 更新、磁盘被 B 覆盖」的分叉——
    /// 而这条断言在单线程下**测不出来**，删掉锁也不会让任何现有测试变红。
    #[test]
    fn concurrent_saves_keep_memory_and_disk_in_sync() {
        let (_dir, state) = temp_state();
        let handles: Vec<_> = (0..8)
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
        assert_eq!(mem, state.settings_store.load(), "内存与磁盘必须一致");
    }
```

同时把已有的 `save_settings_updates_memory_with_normalized_value` 改成断言**返回值**（S3）：

```rust
        let returned = state.save_settings(s).expect("保存设置");
        assert_eq!(
            returned.fetch_interval_secs,
            MIN_FETCH_INTERVAL_SECS,
            "返回值必须是归一化后的值——命令层把它原样回传给前端，\
             否则界面显示 0 而实际按 2 秒跑"
        );
```

> 命令 `save_settings` 的返回值就是 `state.save_settings(...)` 的返回值，所以这条断言守着整条链：
> 命令 → state → 返回值 → 前端回显。

### A7. S7：分层约定写进代码注释

`src-tauri/src/commands/mod.rs` 整体替换：

```rust
/// 命令层：**只做参数校验与事务编排**，不写业务规则。
///
/// **SQL 只允许出现在 `domain/<实体>.rs`**；
/// `infra/db.rs` 只留连接池与迁移，不放一行业务查询。
/// 这样切 S1–S9 时分层不会腐化：查询语句有了唯一的落点。
pub mod ip;
pub mod settings;
```

> `pub mod ip;` 那行**在批次 A 里先不加**（`commands/ip.rs` 属于 S1 Task 4，尚未存在）。
> 批次 A 只写注释，`ip` 模块留到 S1 Task 4 一起加。

### A8. Nit 7：Cargo.toml 的保留依赖加注释

`src-tauri/Cargo.toml` 的 `[dependencies]` 里，这几个依赖**留着**（S2/S3 会真用），但加上注释说明，否则它们会以「隐形」的方式留在清单里：

```toml
# 以下依赖当前**尚未被引用**，是为后续切片预留的，先不删——
# 删了再加会让每个切片都改一次 manifest。
# reqwest：S2 采集 RSS / S3 调用模型端点（OpenAI 兼容接口）。
# chrono：S2/S7 的时间戳格式化与调度周期计算。
# thiserror / anyhow：S3 的 LLM 调用错误分类。
# tokio：Tauri 的 async runtime 依赖，S3 起显式使用 spawn_blocking 之外的运行时能力。
tokio = { version = "1.54.1", features = ["full"] }
```

> 这几个依赖之所以没被 `unused_dependencies` lint 报出来，是因为 `tauri` / `tauri-plugin-updater` 已经把它们拉进依赖树——删掉 manifest 行也不会改变构建产物，所以这个洞是**隐形的**。注释是最省事的处置。
>
> `tauri-plugin-fs` **要删**（见 A1），它是真·多余依赖 + 攻击面。

---

## 批次 B：文档同步与前端小改

**Files:**
- Modify: `docs/superpowers/plans/2026-12-10-s0-foundation.md`
- Modify: `docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md`
- Modify: `src/types/models.ts`
- Modify: `src/router/index.ts`
- Modify: `src/App.vue`
- Modify: `src/pages/Settings.vue`
- Create: `src/api/__tests__/settings.test.ts`

### B1. M1：计划文档里的 `001_init.sql` 副本必须逐字一致

`docs/superpowers/plans/2026-12-10-s0-foundation.md` 里内嵌的 `001_init.sql` 代码块，与真实文件 `src-tauri/migrations/001_init.sql` 有**一处实质漂移**：

计划副本写的是：

```
-- 即：source_id 与 url 的 NULL 一律按空串处理（Rust 侧用 unwrap_or_default()，
```

真实文件写的是：

```
-- 即：source_id 与 url 的 NULL 一律按空串处理。Rust 侧写法：
--   let sid = source_id.map(|v| v.to_string()).unwrap_or_default();  // Option<i64> 先转字符串
--   let u   = url.as_deref().unwrap_or_default();                     // Option<&str> 直接用
-- 注意：source_id 是 Option<i64>，直接写 source_id.unwrap_or_default() 会得到 "0"
-- 而非空串，与上表不符；...
```

**副本里的那句是错的**：`source_id: Option<i64>` 的 `unwrap_or_default()` 得到 `0` 而不是空串，照它实现会算出与规格表不符的 fingerprint，去重索引的语义就错了。真实文件已经把这个坑写清楚了，副本却停留在修正前的版本——**照计划实现的人会踩坑**。

改法：把计划里那个 sql 代码块**整体替换**成真实文件 `001_init.sql` 的逐字内容。

做法（不要手改）：写一次性脚本，按围栏前后的上下文定位那个 sql 代码块，替换成文件内容；**脚本用完删掉**，不留残留。完成后用同样的脚本反向校验一致。

### B2. 计划文档里其余的代码块同步

同一份 S0 计划文档里还有几处需要跟着批次 A 一起更新：

| 位置 | 改成 |
|---|---|
| capabilities 的 json 块 | 删掉 `"fs:allow-appdata-write",` |
| `lib.rs` 的 rust 块 | 删掉 `.plugin(tauri_plugin_fs::init()),` |
| `src/types/models.ts` 的 ts 块 | 补上文件开头那两行注释（`// Rust 侧用 Option<String>…` 与 `// 枚举字面量取值来自 001_init.sql 的 CHECK 约束…`），并让第一行末尾的句号与真实文件一致 |
| capabilities 里 `"windows"` | 统一成真实文件的展开格式（多行数组），或统一真实文件成一行——**选一种，两边一致** |

### B3. 设计文档的 capabilities 示例

`docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md` 第 557 行附近：

```json
"permissions": ["core:default", "dialog:default", "fs:allow-appdata-write", "opener:default"]
```

删掉 `fs:allow-appdata-write`，并在该处加一句注记：

> **实现注记（2026-12-10）**：`fs:allow-appdata-write` 已从 capabilities 中移除。
> 它给 webview 了对应用自身数据目录的**递归删除**权（`$APPDATA/*` 恰好匹配
> `app_data_dir()` 一级），而 S0–S1 没有任何代码需要 fs 插件。
> 将来真要用 fs（S3 导入草稿 / S5 导出清单 / S9 备份），scope 必须收窄到
> 具体子目录，**绝不能包含数据目录本身**。

### B4. Nit 4：`Material.source` 改成字面量联合类型

`src/types/models.ts`：

```ts
export interface Material {
  id: number
  ipId: number
  /** SQL 的 CHECK 限定为 'rss' / 'manual' / 'api'。 */
  source: 'rss' | 'manual' | 'api'
```

（与 `Article.status`、`PublishRecord.platform`、`TaskRun.status` 等同类字段保持一致。）

### B5. Nit 9：路由加 catch-all

`src/router/index.ts` 加一条兜底路由，未知 hash 重定向到 `/ip`：

```ts
  // 兜底：未知 hash 重定向到人设页，不渲染只有侧边栏的空壳。
  { path: '/:pathMatch(.*)*', redirect: '/ip' },
```

### B6. Nit 10：`App.vue` 点明提示通道

`src/App.vue` 的 `NMessageProvider` 处加注释：

```vue
    <!--
      这里的 NMessageProvider 目前**没有调用方**：
      全项目唯一的提示通道是 `src/api/client.ts` 里的 `createDiscreteApi`
      （离树 provider，与树内 provider 不是同一个实例）。
      保留它是为了将来在组件里用 `useMessage()`；
      但请注意两者状态不共享，页面里要用 `useMessage()` 时不要再依赖 client.ts 的提示。
    -->
```

### B7. Nit 11：区分「读失败」与「还没读」

`src/pages/Settings.vue`：`withToast` 失败时返回 `null`，与「还没读到」无法区分。加一个 `failed` 状态：

```ts
const settings = ref<Settings | null>(null)
const health = ref('')
const loading = ref(false)
const failed = ref(false)

async function load() {
  loading.value = true
  failed.value = false
  const r = await withToast(getSettings(), '读取设置')
  settings.value = r
  failed.value = r === null
  loading.value = false
}
```

模板里把 `尚未读到后端配置` 改成按 `failed` 区分：

```vue
      <n-text v-else-if="failed" depth="3">读取后端配置失败，请看上方提示</n-text>
      <n-text v-else depth="3">尚未读到后端配置</n-text>
```

### B8. S1：前端 api 命令契约测试

新建 `src/api/__tests__/settings.test.ts`：

```ts
import { describe, expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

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
    expect(vi.mocked(invoke).mock.calls.map((c) => c[0])).toEqual([
      'get_settings',
      'ping',
      'save_settings',
    ])
    expect(vi.mocked(invoke).mock.calls[2][1]).toEqual({ settings: {} })
  })
})
```

> `invokeApi(cmd, args?)` 在 `args` 为 `undefined` 时调的是 `invoke<T>(cmd, undefined)`。
> 断言按实际调用形态写——实现者先跑一遍看 mock 记录的实际形状，再写断言。

---

## 验证

```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
pnpm typecheck
pnpm test
pnpm build
```

Expected：
- Rust 测试数从 49 增至 **56**（新增 M2 ×1、M3 ×1、S4 ×1、S2 ×1；S3 是给已有测试加断言，不新增）。
- Clippy 退出码 0，只剩已知的 4 条 manifest 级 `unused_dependencies`。
- vitest 从 2 增至 **3**。
- `pnpm build` 零错误。

## 硬约束

1. **不改 `src-tauri/migrations/001_init.sql`**。
2. **不改用户的原始输入文档**（根目录那两个 `.md`）——本单的所有偏差记录都写进 `docs/superpowers/` 下的文档。
3. 只用 **pnpm**，禁止 npm。
4. 不新增依赖（`tauri-plugin-fs` 是**删除**）。
5. 不重写已推送的提交；当前分支的提交都还没推送，但**不要** `--amend` 或 rebase。
6. `cargo clippy` 的 4 条 manifest 级 `unused_dependencies`（feed-rs / scraper / sha2 / tokio-cron-scheduler）是**故意留的**，不要动。
