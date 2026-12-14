# S2 切片：素材录入 + RSS 采集 + 去重 + 打分 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让桌面端能录入/采集「素材」——手动录入一条素材，或从配置的 RSS 源拉取条目，按指纹去重、按分类与热度打分，最终在「素材库」页面里看到一张可筛选的表格。

**Architecture:** 三层新增，`src-tauri/src/domain/{fingerprint,classify,score,material,source_config,task_run,collector}.rs` 全部是**纯逻辑 + SQL**（不含 `tauri::` 依赖）；`src-tauri/src/infra/{http,robots}.rs` 是**出网**层（限速 + robots.txt）；`src-tauri/src/commands/{material,task}.rs` 只做**参数校验与编排**。采集是异步任务：`collect_materials` 立刻返回一条 `task_run` 行，实际抓取在后台 `spawn`，通过 `task://progress` 事件把进度推给前端。

**Tech Stack:** Rust 2024 / Tauri 2.13 / rusqlite 0.43 + r2d2 / reqwest 0.13 / feed-rs 3.1 / scraper 0.29 / sha2 0.11 / chrono 0.4 / Vue 3.5 + TS + Naive UI + Pinia + vitest

---

## 上下文

- 上一切片：**S1 人设与提示词**（已完成并终审通过）。本切片是 S2，与 S1 无耦合。
- 整体切片地图见 `docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md`。
- 设计文档见 `docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md`（§4 指纹规格、§5 采集链路、§6 IPC 表）。
- S1 切片计划见 `docs/superpowers/plans/2026-12-10-s1-ip-profile.md`——**格式与代码风格照它抄**。

## 切片验收标准（来自整体计划）

> 素材录入 + RSS 采集 + 去重 + 打分 ｜ **同一 RSS 重复采集不产生重复行**

「同一 RSS 重复采集不产生重复行」必须由**自动化测试**证明（`src-tauri/tests/collect_pipeline.rs`，用本地 `TcpListener` 起假 HTTP 服务，不依赖互联网）。

---

## 开工前必须知道的十条

### 1. 本切片必须先落 CSP，否则远程内容无法安全渲染

`src-tauri/tauri.conf.json` 现在是 `"csp": null`。S2 开始把 RSS 的标题/摘要渲染到界面上，必须先把 CSP 落下来。

最小可用形式（tauri-utils 2.11 `config.rs:3296` 官方示例）：

```json
"csp": "default-src 'self'; connect-src ipc: http://ipc.localhost"
```

- `ipc:` 与 `http://ipc.localhost` **一个都不能省**。省掉后 IPC 静默失败——界面全白、不报错，最难查。
- `devCsp` 需要额外放行 Vite 的 HMR WebSocket 与内联脚本：

```json
"devCsp": "default-src 'self'; connect-src ipc: http://ipc.localhost ws://localhost:1420 ws://127.0.0.1:1420 ws://localhost:1421 ws://127.0.0.1:1421; script-src 'self' 'unsafe-inline' 'unsafe-eval'; style-src 'self' 'unsafe-inline'"
```

> **端口是 1420，不是 1421**：`vite.config.ts` 里 `server.port = 1420`，
> HMR 的 WebSocket 默认就���在**同一个端口**（`ws://localhost:1420`）。
> 1421 只在设了 `TAURI_DEV_HOST`（手机/远程调试）时才启用——
> `vite.config.ts` 里 `hmr: host ? { protocol: 'ws', host, port: 1421 } : undefined`。
> 只放行 1421 的话，本机 `pnpm tauri dev` 的热更新连不上（页面能开，但改动不刷新），
> 而且控制台只报一条 CSP 报错，很容易被当成「HMR 坏了」而查不到 CSP 上。

### 2. 前端 invoke 的参数名是 camelCase

tauri-macros 默认 `argument_case = ArgumentCase::Camel`。Rust 侧的 `ip_id` → 前端传 `ipId`；`source_id` → `sourceId`。`category` / `limit` / `title` / `content` / `url` / `id` / `profile` / `directives` 都是单词，不变。

传错键名的后果分两种：必填参数 → `missing required key`；`Option<T>` 参数 → **静默变成 `None`**（不报错，只是这个参数没生效）。所以本切片每个命令的参数名都写一条契约测试。

### 3. 指纹公式不得改动

```
sha256(source_id || '\x1f' || (url ?? '') || '\x1f' || title)
```

- `source_id` 与 `url` 的 NULL 一律按**空串**处理。
- Rust 侧必须写 `source_id.map(|v| v.to_string()).unwrap_or_default()`——**不能**写 `source_id.unwrap_or_default()`（`Option<i64>` 的 `unwrap_or_default()` 得到 `0`，会变成字符串 `"0"`，与规格表不符）。
- 也不能把 `Option` 直接交给 `format!`。

### 4. upsert 不用「先 SELECT 查重再 INSERT」

那是 TOCTOU 竞态：两个采集任务同时跑同一源，会插出两行。必须用

```sql
INSERT INTO material (...) VALUES (...)
ON CONFLICT(ip_id, fingerprint) DO UPDATE SET
  summary      = COALESCE(excluded.summary, summary),
  content      = COALESCE(excluded.content, content),
  category     = excluded.category,
  hot_score    = COALESCE(excluded.hot_score, hot_score),
  published_at = COALESCE(excluded.published_at, published_at)
```

- **不要**更新 `used_count`——那是 S3 选题消费时累加的，采集器碰它就是越权。
- `ON CONFLICT` 依赖 `001_init.sql` 里的 `CREATE UNIQUE INDEX idx_material_ip_fp ON material(ip_id, fingerprint)`。
- **`excluded.x` 必须包一层 `COALESCE(excluded.x, x)`**（last-non-null wins）。
  直接写 `excluded.x` 是「last-write-wins」：**NULL 会把已有值抹成空**。
  手动录入（`add_manual`）的 `summary` 与 `hot_score` 恒为 `None`，
  所以用户第二次录入同一个 url+标题、这次没填正文时，
  第一次存的正文会被静默清空——用户存了两条内容不同的素材，只剩一条空壳。
  采集路径不受影响：采集器每轮都带 `Some(hot_score)` 与内容摘要，`COALESCE` 取新值。
- upsert 里**不写 `title` / `url` / `source`**：它们是行的身份，不是可更新字段。
- 「是否新增」标志位是**尽力而为**：它来自写库**前**的一次预读 SELECT，
  与随后的 INSERT 之间没有事务，极端并发下可能把「更新」报成「新增」。
  它只用来填采集报表的计数，**不影响数据正确性**（去重靠 `ON CONFLICT` 保证）。
  要精确得把预读与写入放进同一个 `BEGIN IMMEDIATE` 事务，代价与收益不成比例。

### 5. `domain/**` 不得 `use tauri::`

SQL 只允许出现在 `domain/<entity>.rs` 里。`infra/db.rs` 只负责连接池与迁移。`commands/` 只做参数校验与编排。

`domain` 里可以 `use crate::models;` 与 `use crate::infra::db;`。

**写库的连接必须来自连接池**（`infra::db::conn`），或自行开过 `PRAGMA foreign_keys = ON`：
`foreign_keys` 与 `busy_timeout` 都是**连接级**设置，裸 `rusqlite::Connection` 默认不开外键，
`material.ip_id → ip_profile(id)` 的外键保护会被静默放松。

### 6. 时间戳约定

- **插入语句一律不列 `created_at` / `updated_at`**（交给 DB 的 `datetime('now','localtime')` 默认值）。
- **UPDATE 必须显式写** `updated_at = datetime('now','localtime')`。
- `material` 表**没有** `updated_at` 列——只有 `created_at`。所以 material 的 UPDATE **不能**写 `updated_at`（会报 "no such column"）。这条是本切片最容易踩的坑之一。

### 7. 采集自律（硬约束）

- 单域名**并发 1**，请求间隔 **≥ 2 秒**。
- 遵守 `robots.txt`。
- 总时长上限（180 秒）+ 可一键停用（把 `source_config.enabled` 置 0 即停用该源）。
- **不携带登录态**：只用公开可访问的 URL，不做登录态抓取。
- 用户 Agent 里带可识别的 `LumenPersonIP` token，便于对方站长识别与封禁。

### 8. 环境约定

- **只用 pnpm**（本机 npm 是坏的）。
- vitest 是 `environment: 'node'`，`include: ['src/**/*.test.ts']`——**不要写组件测试**（本机 jsdom 31 是坏的）。
- cargo 命令一律带 `--manifest-path src-tauri/Cargo.toml`。
- 跑 Rust 测试：`cargo test --manifest-path src-tauri/Cargo.toml`。
- 跑 clippy：`cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings`。

### 9. 给用户看的错误必须是中文，SQLite 英文原文一律不许外泄

`infra/db.rs` 里有**两个**错误包装函数，用途不同，别混：

| 函数 | 用途 | 文案 |
|---|---|---|
| `brief_error` | **诊断**用：迁移失败、启动失败等**给开发者看**的场景 | 保留英文原文 |
| `brief_db_error` | **给用户看**：`domain/**` 与 `commands/**` 里所有的 SQLite 错误 | 一律中文 |
| `brief_pool_error` | **给用户看**：r2d2 取连接失败 | 一律中文 |

- `domain/**` 与 `commands/**` **不得**调用 `brief_error`——它把 SQLite 原文（如 "unable to open database file"、"UNIQUE constraint failed: material.ip_id, material.fingerprint"）直接抛给用户。
- `brief_db_error` 按错误码分档：外键 787 → "引用的数据不存在或已被删除"；唯一 2067 / 主键 1555 → "数据已存在（重复）"；非空 1299 → "必填项为空"；`SQLITE_BUSY`/`LOCKED` → "数据库正忙，请稍后重试"；`SQLITE_CANTOPEN` → "数据库文件打不开（路径不可写或被占用）"；查无此行 → "记录不存在"；其余 → "数据库操作失败"。
- **英文原文只进 `tracing::debug!`**，日志里留痕、界面上不出现。
- **裸插值也要挡**：`format!("...{e}")` 里那个 `e` 若是 `rusqlite::Error`，就是原文外泄。
  静态守卫 `domain_layer_does_not_use_raw_sqlite_error_text` **只查 `brief_error(` 这个标识符**，
  看不见裸插值——所以这类位置要用**运行时测试**钉住（把表删掉让查询真的失败一次，断言文案是中文）。
  Task 9b 就是干这个的：`domain/ip_profile.rs` 曾有 7 处裸插值。
- **错误文案要有「动作」前缀**：`brief_db_error` 给的是**原因**（"数据库操作失败"），光有原因没有主语——用户看不懂是谁失败了。所以调用处统一拼成「读取采集源失败: {原因}」。调用方（采集器）再叠一层源名：「{源名}：读取源状态失败——{原因}」，两层不冲突。
- `infra/db.rs` 里有一条守卫测试（`domain_layer_does_not_use_raw_sqlite_error_text`）会**递归扫描** `src/domain/**` 与 `src/commands/**`，注释里的函数名不算违规（只剥离注释后再匹配标识符 `brief_error` + 可选空白 + `(`）。别绕过它。
- `spawn_blocking` 的 `JoinError`（"task 3 panicked with message ..." / "task join failed"）**也是英文原文**，同样不许进用户可见文案。统一走 `crate::error::blocked_task_failed(ctx, &e)`：返回中文「{ctx}的任务失败」，原始信息只进 `tracing::debug!`。Task 9c + Task 9d 把 `commands/**` 与 `domain/collector.rs` 里 16 处裸插值全换掉。
- **插值时用有语义的名字，不许用裸 `{e}`**。`{e}` 是「我忘了把这个错误翻译成中文」的 signature——里面的 `e` 可能是 `rusqlite::Error`（SQLite 英文原文）、可能是 `JoinError`（tokio 英文原文），也可能已经是中文 `String`。前两种会漏给用户，第三种肉眼看不出区别。**统一改名成 `msg` / `reason`**：光看插值就知道它是一句文案。守卫测试 `domain_and_command_layers_do_not_interpolate_bare_error_variables` 守着这条。
- **`infra/**` 里也有同类的英文外泄**，Task 9e 修掉了两处：`infra/config.rs::save()` 的 IO / 序列化错误（`save_settings` 把它**原样**弹给用户）、`infra/keyring.rs` 的 `keyring::Error`（目前还没调用方，但「填 API 密钥」功能一落地就会漏）。**启动期**的错误（`infra/db.rs` 的迁移失败、创建数据目录失败）按既有约定**保留英文**——那是给开发者看的，不是给用户看的。
- **用户可见文案的冒号分两类，不要混**：
  - **错误文案**（「动作: 原因」这一类，如「读取采集源失败: 数据库正忙」）→ **半角「: 」**（冒号 + 一个空格）。`domain/ip_profile.rs` / `source_config.rs` / `task_run.rs` / `material.rs` 本来都是半角，`domain/collector.rs` 原来混着全角「：」，Task 9c 统一成半角。
  - **进度文案**（「状态：细节」这一类，如「正在采集：阮一峰周刊」）→ **保持全角「：」**。这类句子不是「动作: 原因」，改半角反而别扭。
  判据：**冒号后面是「出了什么问题」就用半角，是「具体是什么」就用全角。**
- **前端是最后一道防线**：`src/api/client.ts` 的 `withToast` 原本把 `String(e)` **原文**弹给用户。Tauri 框架自己产生的错误（`invalid args ... missing field \`kind\``）是英文，会直接糊在用户脸上。收紧成：**含中文才原样显示，否则显示「未知原因」**，原始错误只进 `console.error`。

### 10. 任务状态机、进度事件与「缺字段」的契约

这几条是 Task 9 评审时被真实缺陷逼出来的，写在这里防止复发：

- **写库的失败不许被 `let _ =` 吞掉**。`mark_running` / `finish` 一旦失败，任务行会**永远停在 `running`**，而用户收到的终态进度却说「做完了」——数据库与界面互相矛盾，而且连一行日志都没有。正确做法：**重试一次** + `tracing::warn!` / `tracing::error!` 留痕 + 终态文案说实话（「任务结果未能写入数据库：…」）。
- **后台任务的编排必须不依赖 Tauri**。把进度出口做成注入的 sink（`Arc<dyn Fn(Progress) + Send + Sync>`），命令层只负责把 `AppHandle::emit` 适配成 sink。这样任务状态机（queued → running → success/failed）能被单测直接驱动——否则它零覆盖，上一条缺陷就是这么溜进来的。
- **`Progress` 必须带 `task_id`**（`task_run.id`）。同一个 `job` 可能对应多个任务（用户连点两次采集），没有 `task_id` 前端无法区分两条进度流。
- **前端只订阅一次进度事件**，按 `task_id` 路由，不在每次采集时退订重订。早先「每次 collect 都 `stopListening()` 再订阅」的写法，第二次采集会把第一次的监听退掉——第一条流的 `done` 永远收不到，转圈永远不消失。
- **采集器的收尾文案与命令层的汇总文案必须同源同口径**（都用 `CollectReport.failed_sources`）。一个数「N 个源出错」、另一个数「N 处出错」，用户会看到两个对不上的数字。
- **结构体缺字段要能反序列化成功**（容器级 `#[serde(default)]`）。serde 缺字段的报错原文是 `missing field \`kind\``，会**原样**从 IPC 层漏给用户。默认值由 `Default` impl 提供，非法值再由 `validate` 出**中文**错误。

---

## 文件结构

```
src-tauri/src/
├── domain/
│   ├── fingerprint.rs      ← 新建：指纹计算（纯函数，无依赖）
│   ├── classify.rs         ← 新建：关键词分类 + HTML 转纯文本
│   ├── score.rs            ← 新建：时效衰减 + 热度分
│   ├── material.rs         ← 新建：material 的 SQL（list/upsert/add_manual）
│   ├── source_config.rs    ← 新建：采集源的 SQL（list/save/delete）
│   ├── task_run.rs         ← 新建：任务记录的 SQL（start/mark_running/finish/list）
│   └── collector.rs        ← 新建：采集编排（纯解析 + 落库）
├── infra/
│   ├── http.rs             ← 新建：reqwest 客户端 + 单域名限速
│   └── robots.rs           ← 新建：robots.txt 解析与判定
├── commands/
│   ├── material.rs         ← 新建：素材与采集源命令
│   └── task.rs             ← 新建：任务列表命令
├── models.rs               ← 改：Material 加 published_at、hot_score 改 Option<f64>；加 Progress / SourceConfig 相关
├── error.rs                ← 新建：用户可见错误的统一措辞（blocked_task_failed）
├── state.rs                ← 不改
└── lib.rs                  ← 改：注册 7 个新命令 + `mod error;`
src-tauri/migrations/
└── 002_material_published_at.sql   ← 新建
src-tauri/tests/
├── material_persistence.rs  ← 新建：入库/去重/列表的 DB 契约
├── material_commands.rs     ← 新建：IPC 契约（参数名 camelCase）
└── collect_pipeline.rs      ← 新建：端到端「重复采集不产生重复行」
src/
├── api/material.ts          ← 新建：前端调用封装
├── api/events.ts            ← 新建：事件订阅包一层（便于测试替换）
├── api/__tests__/material.test.ts    ← 新建：前端 invoke 形状契约
├── stores/material.ts       ← 新建：Pinia store
├── stores/__tests__/material.test.ts ← 新建：store 单测
├── types/models.ts          ← 改：Material 字段 + Progress 类型
└── pages/Materials.vue      ← 改：素材库页面
src-tauri/tauri.conf.json    ← 改：CSP
```

---

## Task 1: 迁移 002 + `Material` 模型加 `published_at`、`hot_score` 可空

**背景：** 热度分要按**发布时间**衰减，而 `material.created_at` 是**入库时间**——手动录入的素材入库即「现在」，按它算热度等于永远新鲜，采集来的素材也会被算成「刚发布」。所以必须新增一列 `published_at` 存原文发布时间。

`hot_score` 为什么改成 `Option<f64>`：手动录入、未经打分的素材，热度是「**未打分**」，不是「0 分」。用 `f64` 的话这两种状态无法区分——`Some(0.0)` 与 `None` 语义完全不同。（SQL 侧 `hot_score REAL DEFAULT 0` 本来就允许 NULL，所以**这一步不需要 SQL 迁移**，只改 Rust 类型。）

**Files:**
- Create: `src-tauri/migrations/002_material_published_at.sql`
- Modify: `src-tauri/src/infra/db.rs`（`MIGRATIONS` 常量 + 新增一个测试）
- Modify: `src-tauri/src/models.rs`（`Material` 字段 + `Default` impl + 新增测试）

- [ ] **Step 1: 写失败测试**

在 `src-tauri/src/infra/db.rs` 的 `mod tests` 里追加：

```rust
    /// 读 `material` 表的列名（按物理顺序）。
    ///
    /// 两处测试都要读列——抽成辅助函数，免得两段 PRAGMA 各写一遍、改一处漏一处。
    fn material_columns(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("PRAGMA table_info(material)")
            .expect("准备 PRAGMA");
        stmt.query_map([], |r| r.get::<_, String>(1))
            .expect("执行 PRAGMA")
            .collect::<Result<Vec<_>, _>>()
            .expect("读取列名")
    }

    /// `material` 表必须有 `published_at` 列。
    ///
    /// 热度分按**发布时间**衰减，`created_at` 是入库时间，不能顶替。
    /// 迁移漏了会怎样：`published_at` 读出来是 NULL，时效衰减退化成 0.5 常数，
    /// 老文章和新文章热度一样——而且**不会报任何错**。
    #[test]
    fn material_has_published_at_column() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        let cols = material_columns(&conn);
        assert!(
            cols.iter().any(|c| c == "published_at"),
            "material 表缺少 published_at 列，实际列: {cols:?}"
        );
        // `published_at` 必须在**物理表末尾**——`ALTER TABLE ADD COLUMN` 是追加的。
        // `Material` 结构体的 doc 注释把这条当依据（按下标取值会错位），
        // 所以这条性质本身也得被钉住，不能只靠文档撑着。
        assert_eq!(
            cols.last().map(String::as_str),
            Some("published_at"),
            "published_at 应在表末尾（后续迁移再加列会往后排，届时需同步更新此断言）"
        );
    }
```

在 `src-tauri/src/models.rs` 的 `mod tests` 里追加：

```rust
    /// 手动录入、未经打分的素材，热度是「未打分」而不是「0 分」。
    ///
    /// 用 `f64` 的话这两者无法区分：`Some(0.0)` 与 `None` 语义完全不同。
    #[test]
    fn material_hot_score_is_optional() {
        let m = Material::default();
        assert!(m.hot_score.is_none(), "默认应是「未打分」");
        assert!(m.published_at.is_none(), "默认应无发布时间");
    }
```

**还要追加两条测试**（这两条是代码质量审查补出来的护栏，别省）：

在 `src-tauri/src/models.rs` 的 `mod tests` 里再追加：

```rust
    /// 「未打分」与「打了 0 分」必须在**序列化之后**仍然是两回事。
    ///
    /// 整个 `Option<f64>` 改动的意义就在这里：如果序列化之后两者都变成 `0`，
    /// 前端就分不出「没打过」和「打了 0 分」，这个类型改动就白做了。
    #[test]
    fn unscored_and_zero_score_serialize_differently() {
        // 用结构体更新语法而不是「先 default 再赋值」：
        // 后者会触发 clippy::field_reassign_with_default，且读起来更像「事后改」。
        let unscored = Material { hot_score: None, ..Default::default() };
        let zero = Material { hot_score: Some(0.0), ..Default::default() };

        let a = serde_json::to_value(&unscored).expect("序列化未打分");
        let b = serde_json::to_value(&zero).expect("序列化 0 分");
        // **不能用 `a["hotScore"].is_null()`**：`serde_json::Value` 的
        // `Index<&str>` 对**不存在的键返回 `&Value::Null`**（不是 panic），
        // 所以旧写法在「键整个缺失」时也判绿——将来谁给 hot_score 加了
        // `#[serde(skip_serializing_if = "Option::is_none")]`，
        // 前端拿到的就是 `undefined` 而不是 `null`，`x === null` 不成立，
        // 这个回归会静默溜过去。必须用 `get()` 把「键缺失」和「值为 null」分开。
        assert_eq!(
            a.as_object().expect("应是对象").get("hotScore"),
            Some(&serde_json::Value::Null),
            "未打分应序列化为显式的 null（键必须存在），实际: {a}"
        );
        assert_eq!(
            b["hotScore"],
            serde_json::json!(0.0),
            "0 分应序列化为 0，实际: {b}"
        );
    }
```

在 `src-tauri/src/infra/db.rs` 的 `mod tests` 里再追加：

```rust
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
```

再追加一条**增量升级路径**的测试（同一个 `mod tests` 里）：

```rust
    /// 已有 v1 数据库升级到 v2 的路径必须走得通。
    ///
    /// 其它迁移测试都是从空库起步，把所有迁移一次性应用——
    /// **增量升级路径一次都没被测过**。而每个真实用户升级时走的正是这条路径。
    ///
    /// 漏了这条测试的代价：将来某个迁移只在空库上能跑，
    /// 测试全绿，而所有老用户升级即崩。
    #[test]
    fn existing_v1_database_upgrades_to_v2() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("ip.db");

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
            // **显式写非默认值**：省略 `hot_score` 会命中 `DEFAULT 0`，
            // 那条「老素材」落库就变成「打了 0 分」而不是「未打分」——
            // 同一个坑在另一条测试里被警告，在这里却没人断言。
            // 写 12.5 / 3 是为了让升级前后有可比对的「真实数据」。
            raw.execute(
                "INSERT INTO material (ip_id, source, title, fingerprint, hot_score, used_count)
                 VALUES (?1, 'rss', '老素材', 'fp-old', 12.5, 3)",
                rusqlite::params![ip_id],
            )
            .expect("插素材");
        }

        // 再走正常路径打开：open() 会把没应用的 002 应用上
        let pool = open(&path).expect("打开数据库");
        let conn = conn(&pool).expect("取连接");

        let versions = applied_versions_sorted(&conn).expect("读版本");
        assert_eq!(versions, vec![1, 2], "应记录版本 1 与 2");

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
    }
```

- [ ] **Step 2: 跑测试确认失败**

```bash
cargo test --manifest-path src-tauri/Cargo.toml material_has_published_at_column
```

Expected: FAIL —— `material 表缺少 published_at 列`

```bash
cargo test --manifest-path src-tauri/Cargo.toml material_hot_score_is_optional
```

Expected: 编译失败 —— `no field 'hot_score' on type 'Material'` / `no field 'published_at'`

- [ ] **Step 3: 写迁移文件**

创建 `src-tauri/migrations/002_material_published_at.sql`：

```sql
-- 002_material_published_at.sql
-- 给 material 增加「原文发布时间」列。
--
-- 为什么不能复用 created_at：created_at 是**入库时间**，手动录入的素材
-- 入库即「现在」，按它算热度等于永远新鲜；采集来的素材也会被误判成刚发布。
-- 热度必须按原文发布时间衰减，所以单独存一列。
--
-- 本次只加一列，不涉及约束：SQLite 也不支持 ALTER TABLE ... ADD CONSTRAINT，
-- 要加约束只能重建表，而 material 被 article.material_id 外键引用、
-- 还带三个索引，重建会牵动一大片。所以新增列用 ADD COLUMN，不加约束。
ALTER TABLE material ADD COLUMN published_at TEXT;
```

- [ ] **Step 4: 注册迁移**

`src-tauri/src/infra/db.rs` 第 12 行，把

```rust
const MIGRATIONS: &[(i64, &str)] = &[(1, include_str!("../../migrations/001_init.sql"))];
```

改成

```rust
const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("../../migrations/001_init.sql")),
    (2, include_str!("../../migrations/002_material_published_at.sql")),
];
```

> `every_migration_file_is_registered` 这条测试会扫 `migrations/` 目录，**漏注册会直接红**。文件名前缀必须是 `002_`。

- [ ] **Step 5: 改模型**

`src-tauri/src/models.rs` 的 `Material` 结构体，把

```rust
    pub hot_score: f64,
```

改成

```rust
    /// 热度分。`None` = **未打分**（手动录入、或采集时无法确定发布时间）。
    /// 与 `Some(0.0)` 语义不同：0 分是「打过分且得 0」，`None` 是「没打过」。
    ///
    /// **写入时必须显式列出这一列**，未打分就写 `NULL`。
    /// 省略它会命中 `001_init.sql` 里的 `DEFAULT 0`，存成 `0.0`——
    /// 读回来就成了「打了 0 分」，与「未打分」混为一谈，而且不报任何错。
    /// 护栏见 `crate::infra::db` 里的 `hot_score_default_zero_is_a_trap_for_omitted_columns`
    /// （钉 schema 的坑），写入路径由 Task 4 的 `upsert_keeps_unscored_hot_score_as_null` 守。
    pub hot_score: Option<f64>,
```

并在 `used_count` 之后插入

```rust
    /// 原文发布时间（`%Y-%m-%d %H:%M:%S`）。
    ///
    /// 热度分按它衰减。手动录入通常为 `None`。
    /// **注意**：这不是 `created_at`（那是入库时间）。
    ///
    /// SQL 里这一列的**物理位置在表末尾**（`ALTER TABLE ADD COLUMN` 是追加的），
    /// 与本结构体里的字段顺序不一致。按列名取值没问题，按下标取值会错位。
    /// 后续迁移再加列会往后排，届时需同步更新这里的说明与
    /// `material_has_published_at_column` 里的「应在表末尾」断言。
    pub published_at: Option<String>,
```

`impl Default for Material` 里对应改两行：

```rust
            hot_score: None,
            published_at: None,
```

- [ ] **Step 6: 跑测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml
```

Expected: 全绿（原有 80 条 + 新增 5 条 = 85 条）

- [ ] **Step 7: 提交**

```bash
git add src-tauri/migrations/002_material_published_at.sql src-tauri/src/infra/db.rs src-tauri/src/models.rs
git commit -m "feat(schema): material 增加 published_at 列，hot_score 改为可空"
```

---

## Task 2: `domain/fingerprint.rs` —— 指纹计算

**Files:**
- Create: `src-tauri/src/domain/fingerprint.rs`
- Modify: `src-tauri/src/domain/mod.rs`（加 `pub mod fingerprint;`）

- [ ] **Step 1: 写失败测试**

创建 `src-tauri/src/domain/fingerprint.rs`：

```rust
use sha2::{Digest, Sha256};

/// 指纹原文的分隔符。
///
/// 用 `\x1f`（单元分隔符）而不是 `\n`/`|`：这些字符可能出现在标题里，
/// 分隔符被内容包含就会让不同的三元组拼出同一个原文——
/// `("12", "a", "b\nc")` 与 `("12", "a\nb", "c")` 都拼成 `"12\na\nb\nc"`。
///
/// 但这只是**降低**碰撞概率，不是消除：前提是 `source_id`/`url`/`title`
/// 本身不含 `\x1f`（RSS 标题与 URL 实际不会出现）。若真含 `\x1f`，
/// 仍会跨字段碰撞——`compute(Some(12), Some("a"), "b\x1fc")` 与
/// `compute(Some(12), Some("a\x1fb"), "c")` 的原文都是
/// `"12\x1fa\x1fb\x1fc"`，指纹完全相同。
/// 算法已由 `001_init.sql` 冻结，要改必须新开迁移。
const SEP: char = '\x1f';

/// 计算素材指纹。
///
/// 公式见 `migrations/001_init.sql` 第 64 行的规格：
/// `sha256(source_id || '\x1f' || (url ?? '') || '\x1f' || title)`
///
/// **NULL 一律按空串处理**：`source_id` 为 `None` → 空串，不是 `"0"`。
///
/// **`source` 不参与指纹键**：键里只有 `source_id`/`url`/`title`，
/// 不含 `material.source`（`'rss'`/`'manual'`/`'api'`）。因此在同一个
/// `ip_id` 下，`source='manual'`、`source_id=NULL`、`title='X'`、`url=NULL`
/// 的素材与 `source='api'`、`source_id=NULL`、`title='X'`、`url=NULL` 的素材
/// 指纹相同——S2 的 `INSERT ... ON CONFLICT(ip_id, fingerprint) DO UPDATE`
/// 会把先插入的那条**静默覆盖**。只要 `source_id` 非空就没有这个问题
/// （`source_config` 的行 id 全局唯一）。公式由 `001_init.sql` 冻结，
/// 本任务不改——S2 的 upsert 逻辑需知情此前提。
pub fn compute(source_id: Option<i64>, url: Option<&str>, title: &str) -> String {
    let sid = source_id.map(|v| v.to_string()).unwrap_or_default();
    let u = url.unwrap_or_default();
    sha256_hex(&format!("{sid}{SEP}{u}{SEP}{title}"))
}

/// SHA-256 的十六进制小写表示。
///
/// **不能写 `format!("{:x}", out)`**——`sha2` 0.11 的输出类型是
/// `hybrid_array::Array`，它没有实现 `LowerHex`，编译不过。
pub fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let out = hasher.finalize();
    out.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SHA-256("abc") 的标准值。用它锁住哈希实现本身。
    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn sha256_hex_is_lowercase_and_64_chars() {
        let h = sha256_hex("任意输入");
        assert_eq!(h.len(), 64, "SHA-256 十六进制应为 64 字符，实际: {h}");
        assert!(h.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }

    /// 指纹原文必须严格是 `source_id \x1f url \x1f title`。
    #[test]
    fn fingerprint_input_matches_spec() {
        let expected = sha256_hex("12\u{1f}https://a.com/p\u{1f}标题");
        assert_eq!(
            compute(Some(12), Some("https://a.com/p"), "标题"),
            expected,
            "指纹原文必须是 source_id \\x1f url \\x1f title"
        );
    }

    /// `source_id` 为 NULL 时按**空串**处理，不是 "0"。
    ///
    /// 这条最容易写错：`Option<i64>` 的 `unwrap_or_default()` 得到 `0`，
    /// 拼进字符串就是 `"0"`——于是「无源素材」和「来源 id 为 0 的素材」
    /// 撞成同一个指纹，后者会把前者静默覆盖掉。
    #[test]
    fn null_source_id_is_not_zero() {
        assert_ne!(
            compute(None, None, "标题"),
            compute(Some(0), None, "标题"),
            "None 与 Some(0) 必须产生不同指纹"
        );
        assert_eq!(
            compute(None, Some("https://a.com/p"), "标题"),
            sha256_hex("\u{1f}https://a.com/p\u{1f}标题"),
            "source_id 为 NULL 时应拼空串"
        );
    }

    #[test]
    fn null_url_is_empty_string() {
        assert_eq!(
            compute(None, None, "标题"),
            sha256_hex("\u{1f}\u{1f}标题"),
            "url 为 NULL 时应拼空串"
        );
    }

    /// 不同来源的同标题素材不能撞指纹——否则一个源的采集会覆盖另一个源的。
    #[test]
    fn different_sources_do_not_collide() {
        assert_ne!(compute(Some(1), None, "标题"), compute(Some(2), None, "标题"));
    }

    /// 同一组输入必须永远得到同一个指纹（去重依赖这一点）。
    ///
    /// 同时把**值**钉死：只断言「两次调用相等」的话，除非实现里引入了
    /// 随机盐或时间戳，否则恒真——NULL 语义、参数顺序、分隔符换成什么、
    /// hex 丢前导零，这一条全都抓不住。
    ///
    /// 为什么用 `Some(12)` / `Some("https://a.com/p")` / `"标题"` 这组输入：
    /// 它的摘要里含 `05`、`06` 两个**小于 0x10 的字节**。
    /// 上面那条 `sha256_matches_known_vector`（用 `"abc"`）能抓住「hex 丢前导零」
    /// 纯属**运气**——`"abc"` 的摘要恰好也含低位字节；换一个不含低位字节的
    /// 输入，那条测试就再也抓不住这个变异了。而本条 golden 值是**确定性地**
    /// 能抓住的：`05` → `5`、`06` → `6`，长度也从 64 变成 62。
    #[test]
    fn fingerprint_is_deterministic() {
        let a = compute(Some(12), Some("https://a.com/p"), "标题");
        let b = compute(Some(12), Some("https://a.com/p"), "标题");
        assert_eq!(a, b, "同样的入参必须永远算出同样的指纹");
        // 顺带把**值**钉死：只断言 a == b 的话，
        // 将来有人无意中改了公式（换分隔符、调拼接顺序）这条照样绿。
        assert_eq!(
            a,
            "61b1c966bca0b4299ef87959ee9daf23a6fc796d057106c8e6a34a2637a7419f",
            "指纹值必须与规格一致"
        );
    }
}
```

- [ ] **Step 2: 注册模块**

`src-tauri/src/domain/mod.rs` 改成：

```rust
pub mod fingerprint;
pub mod ip_profile;
pub mod prompt;
```

- [ ] **Step 3: 跑测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml domain::fingerprint
```

Expected: PASS（**7 条**）

> **必须先注册再跑测试**：没在 `mod.rs` 里 `pub mod` 声明的 `.rs` 文件
> **根本不会被 rustc 编译**，`cargo test domain::fingerprint` 会匹配到 **0 条测试**、
> 打印 `ok`——**静默空跑**，看着像通过，其实什么都没测。
> 认这条：**输出里的 passed 条数必须等于预期数**，不是「命令退出码为 0」。

- [ ] **Step 4: 跑全量测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml
```

Expected: 全绿（基线 85 + 本任务 7 = **92 条**）

- [ ] **Step 5: 提交**

```bash
git add src-tauri/src/domain/fingerprint.rs src-tauri/src/domain/mod.rs
git commit -m "feat(domain): 素材指纹计算，严格对齐 001_init.sql 的规格"
```

---

## Task 3: `domain/classify.rs`（分类）+ `domain/score.rs`（打分）

**分类的五个桶**（来自业务方案 模块二·3）：`热点选题` / `干货素材` / `用户痛点` / `争议话题` / `避雷内容`。

**为什么不列「干货素材」的关键词表**：干货是**兜底桶**——四个特征桶都不命中就是干货。再维护一张干货词表，既要保证它跟另外四张不重叠，又要保证「不重叠」的素材最终能落到干货——写成兜底就没有这个维护负担。

**优先级**（先到先得）：`避雷内容` > `用户痛点` > `争议话题` > `热点选题` > `干货素材`（兜底）。
避雷排第一：踩坑类内容的行动价值最高，不能被「热点」抢走。

**两个入口，用 newtype 把它们在类型上分开**：
- `classify(PlainText, PlainText)`——**入参是纯文本**。库里读出来的摘要、用户手打的标题都是纯文本。
- `classify_html(Markup, Markup)`——**入参是 HTML**，先剥标签再判定。

**为什么用 newtype 而不是裸 `&str`**：两个入口若签名都是 `&str`，
编译器**分不出**调用方传的是哪一种——把 HTML 传进 `classify` 不会报错，
只是让 `<script>` 里的字参与了判定，**静默误判分类**。
用 `PlainText` / `Markup` 两个 newtype 把入参类型分开，传错**编译不过**。

为什么 `classify` 不做 HTML 解析：html5ever 会把 `<T>` 当成未知标签，
**标签名里的字符凭空消失**——`"Rust<T> 泛型"` 被读成 `"Rust 泛型"`。
把纯文本硬塞进 HTML 解析器，只会白白丢字。RSS 那条链路上 HTML 在
`collector::parse_feed` 里已经被 `plain_text` 剥过一次了，
`classify` 再剥一遍是**重复处理**，而且第二次会把 `<` 后面的字吃掉。

**返回类型保持 `&'static str`**：S3 要换成 LLM 打标时，只换实现、不换调用点。

**标签边界处的空格规则**（`plain_text` 拼接文本节点时）：
- 两边都是 ASCII 字母数字 → 插空格（`hello` + `world` → `hello world`）
- 中文之间 → **不**插空格（`<b>怎么</b>办` → `怎么办`）
- 句末标点（`. ! ? ; : ,` 以及闭合类 `) ] } " '`）之后 → 插空格
- **例外**：前一块本身是「裸数字字面量」时，句末点后接数字**不**插空格
  （`3.` + `14` → `3.14`）——但 `today.` + `50% off` 是**两句**，必须留空格。
  只看「下一段是不是数字开头」分不开这两种情形，会把句子粘成 "today.50% off"。

**Files:**
- Create: `src-tauri/src/domain/classify.rs`
- Create: `src-tauri/src/domain/score.rs`
- Modify: `src-tauri/src/domain/mod.rs`

- [ ] **Step 1: 写失败测试**

创建 `src-tauri/src/domain/classify.rs`：

```rust
use scraper::{Html, Node};

/// 五个分类桶。取值即写进 `material.category` 列。
pub const CATEGORY_HOT: &str = "热点选题";
pub const CATEGORY_DRY: &str = "干货素材";
pub const CATEGORY_PAIN: &str = "用户痛点";
pub const CATEGORY_CONTROVERSY: &str = "争议话题";
pub const CATEGORY_AVOID: &str = "避雷内容";

/// 避雷词。排在优先级第一位。
const WORDS_AVOID: &[&str] = &[
    "避雷", "踩坑", "翻车", "千万别", "不要买", "后悔", "坑位", "血泪", "教训", "警惕",
];

/// 用户痛点词。
const WORDS_PAIN: &[&str] = &[
    "怎么办", "求助", "卡住", "解决不了", "不会用", "报错", "异常", "求教", "疑难",
];

/// 争议话题词。
const WORDS_CONTROVERSY: &[&str] = &[
    "争议", "反对", "质疑", "到底是", "反驳", "不认同", "对立", "扯淡", "打脸",
];

/// 热点选题词。
const WORDS_HOT: &[&str] = &[
    "热点", "最新", "发布", "上线", "首发", "官宣", "新版本", "重磅", "突发", "刷屏", "爆火",
];

/// 整棵摘掉的子树：这些标签里的文字不是正文。
///
/// `title` / `iframe` / `noscript` / `template` 也在内——
/// 有些 RSS 源直接塞整页 HTML，`<title>` 里的站点名、`iframe` 里的嵌入内容
/// 混进正文会误判分类。
///
/// `svg` / `textarea` / `select` / `object` 也在内：内联 SVG 的 `<text>`
/// 会把图标里的字当正文；后三个是表单控件，RSS 摘要里几乎不可能出现，
/// 出现即噪声。
const SKIP_TAGS: &[&str] = &[
    "script", "style", "title", "iframe", "noscript", "template", "svg", "textarea", "select",
    "object",
];

/// 纯文本入参。
///
/// **为什么要 newtype 而不是裸 `&str`**：`classify`（纯文本入口）与
/// `classify_html`（HTML 入口）若签名都是 `&str`，编译器**分不出**调用方
/// 传的是哪一种。传错不会报错——把 HTML 传进 `classify` 只是让
/// `<script>` 里的字参与了判定，**静默误判分类**。
///
/// 用 newtype 把两种入参在**类型上**分开，传错就编译不过。
#[derive(Debug, Clone, Copy)]
pub struct PlainText<'a>(pub &'a str);

/// HTML 入参。与 [`PlainText`] 配对，理由见那里。
///
/// （不能叫 `Html`——那个名字属于 `scraper::Html`。）
#[derive(Debug, Clone, Copy)]
pub struct Markup<'a>(pub &'a str);

/// 把 HTML 摘要转成纯文本。
///
/// **用 scraper 而不是自己剥标签**：手写标签剥离器会漏掉 `<script>` 里的内容、
/// 实体（`&amp;`）也不会解码，RSS 摘要里这两样都不罕见。
///
/// **必须摘掉 script / style 子树**：scraper 的 `ElementRef::text()` 遍历**所有**后代文本节点，
/// 而 html5ever 把 `<script>` 的内容也存成文本节点——不摘掉的话，
/// `<script>var x = '避雷';</script>` 会把「避雷」算进正文，直接误判分类。
/// （scraper 0.29 的 `Text` 迭代器只判断 `Node::Text`，不做 script/style 过滤——
/// 见 `scraper-0.29.0/src/element_ref/mod.rs` 的 `impl Iterator for Text`。）
///
/// **中文之间不插空格**：标签边界经常落在词中间（`<b>怎么</b>办`），
/// 插空格会把「怎么办」切成「怎么 办」，分类就漏判了。
/// 但两边都是 ASCII 字母数字时必须插空格，否则 "hello" + "world" 会粘成 "helloworld"。
///
/// **只按 ASCII 空白切分**（`split_ascii_whitespace` 而不是 `split_whitespace`）：
/// `&nbsp;`（U+00A0）也算 Unicode 空白，`split_whitespace` 会把它当分隔符——
/// 「不要&nbsp;买这款」被切成「不要 买这款」，正文里凭空多个空格。
/// U+00A0 是**不换行空格**，语义上属于词内部，不该被切。
///
/// 注意：**关键词匹配**那侧另有 `bucket_of` 里的去空白兜底，与这里无关——
/// 这里影响的是**落库正文的空白保真度**（`material.summary` / `content`
/// 原样展示给用户）：`&nbsp;` 会被保留成 NBSP，而不是被换成普通空格。
pub fn plain_text(html: &str) -> String {
    let mut doc = Html::parse_document(html);

    // 摘掉 script / style 子树
    let skip_ids: Vec<_> = doc
        .tree
        .nodes()
        .filter(|n| match n.value() {
            Node::Element(el) => SKIP_TAGS.contains(&el.name()),
            _ => false,
        })
        .map(|n| n.id())
        .collect();
    for id in skip_ids {
        if let Some(mut node) = doc.tree.get_mut(id) {
            node.detach();
        }
    }

    // 逐个文本节点拼接（各自折叠连续空白，去掉纯空白的节点）
    //
    // **判空要看「有没有非空白字符」，不能只看 `is_empty()`**：
    // `split_ascii_whitespace` 只切 ASCII 空白，所以一个只含 `&nbsp;`（U+00A0）
    // 或全角空格（U+3000）的节点会**原样留下**，拼出「hello\u{a0}world」。
    // 这类节点不承载任何内容，应当整块剔掉——否则它既污染落库的正文，
    // 又在相邻两块之间充当「粘合剂」，让本该有的空格消失。
    let chunks: Vec<String> = doc
        .root_element()
        .text()
        .map(|s| s.split_ascii_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| s.chars().any(|c| !c.is_whitespace()))
        .collect();

    let mut out = String::new();
    for (i, chunk) in chunks.iter().enumerate() {
        if i > 0 && needs_space(&chunks[i - 1], chunk) {
            out.push(' ');
        }
        out.push_str(chunk);
    }
    out
}

/// 句末标点。
///
/// 只有这些标点后面才可能在块边界处补空格。**刻意不含** `- _ + / =` 等
/// 词内标点——`well-` + `known` 是 `well-known`，切成 `well- known`
/// 会把词改坏。
///
/// **闭合类标点（`)` `]` `}` `"` `'`）也在内**：规则是「**以该标点收尾的块**」
/// 与下一块之间视为词边界，所以 `<span>(note)</span><span>hello</span>`
/// 该是 "(note) hello" 而不是 "(note)hello"。
///
/// **代价**：撇号 `'` 其实可以出现在词**内部**，所以标签边界正好落在撇号后面时
/// 会被切开（`don'` + `t` → `don' t`）。这与既有的「英文词在标签边界处被切开」
/// （`hello` + `world` → `hello world`）是同一类行为，不是新缺陷；
/// 撤掉 `'` 只会把 `James'` + `book` 粘成 `James'book`，更糟。
const SENTENCE_PUNCT: &[char] = &['.', '!', '?', ';', ':', ',', ')', ']', '}', '"', '\''];

/// 前一块是不是「裸数字字面量」（只有数字、小数点、千分位逗号，且**至少有一位数字**）。
///
/// **这是「小数」与「句末」的分界**：同样是「以 `.` 结尾」，
/// `3.` + `14` 是小数 `3.14`，而 `Buy now.` + `50% off` 是两句之间。
/// 只看「下一段是不是数字开头」分不开这两种情形——
/// 那会把句子粘成 "Buy now.50% off"，正文被改坏还要落库展示。
///
/// **要求至少一位数字**：只由标点组成的块（`.` / `,` / `..`）不是数字字面量，
/// 否则 `<span>.</span><span>5</span>` 会被拼成 ".5"。
///
/// **取舍（有意为之）**：整块是裸数字时按小数续写，所以 `<p>1.</p><p>5 reasons</p>`
/// 会得到 "1.5 reasons"（有序列表编号与后文粘连）。「小数」与「句末」在这类输入上
/// 本来就是二选一的歧义，选「小数」是因为 `3.14` 这类真实小数比列表编号常见得多。
fn is_numeric_literal(s: &str) -> bool {
    let mut has_digit = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            has_digit = true;
        } else if c != '.' && c != ',' {
            return false;
        }
    }
    has_digit
}

/// 两个相邻文本块之间要不要插空格。
///
/// **中文标点不受影响**：中文标点（`，。！？`）不是 ASCII，
/// `SENTENCE_PUNCT` 里没有它们，中文词不会被切开。
///
/// **句末标点后接数字时，只有「前一块本身是数字字面量」才不插空格**：
/// `3.` + `14` 是小数 `3.14`，不是词边界；
/// `end.` + `2024` / `Buy now.` + `50% off` 是句与句的边界，必须留空格。
fn needs_space(prev: &str, next: &str) -> bool {
    let (Some(a), Some(b)) = (prev.chars().last(), next.chars().next()) else {
        return false;
    };
    // 两个 ASCII 字母数字之间：英文单词边界。
    if a.is_ascii_alphanumeric() && b.is_ascii_alphanumeric() {
        return true;
    }
    if !SENTENCE_PUNCT.contains(&a) {
        return false;
    }
    // 句末标点之后：只有「小数续写」例外（`3.` + `14` → `3.14`）。
    let decimal_continuation = b.is_ascii_digit() && is_numeric_literal(prev);
    !decimal_continuation
}

/// 判定素材分类（**入参必须是纯文本**）。
///
/// **为什么不做 HTML 解析**：html5ever 会把 `<T>` 当成未知标签，
/// 标签名里的字符就凭空消失了——`"Rust<T> 泛型"` 会被读成 `"Rust 泛型"`。
/// 用户手打的标题、库里读出来的摘要**都是纯文本**，塞进 HTML 解析器只会丢字。
///
/// HTML 一律走 [`classify_html`]。入参类型由 [`PlainText`] / [`Markup`] 区分，
/// 传错**编译不过**。
///
/// 返回值是 `'static str`——桶是编译期固定的五个常量。
pub fn classify(title: PlainText<'_>, summary: PlainText<'_>) -> &'static str {
    bucket_of(title.0, summary.0)
}

/// 判定素材分类（**入参是 HTML**）。
///
/// 与 `classify` 的区别只有一处：先剥掉 HTML（含 `<script>` / `<style>` 子树）。
pub fn classify_html(title: Markup<'_>, summary: Markup<'_>) -> &'static str {
    let t = plain_text(title.0);
    let s = plain_text(summary.0);
    classify(PlainText(&t), PlainText(&s))
}

/// 按关键词把标题与摘要归到某个桶。
///
/// 优先级：避雷 > 痛点 > 争议 > 热点 > 干货（兜底）。
///
/// **匹配前先去掉所有空白**：词表里的词都不含空白，去空白只会**新增**匹配、
/// 不会破坏原有匹配。而不去空白的话，RSS 摘要里的 `&nbsp;` 或换行会把
/// 多字中文词切碎——「不要&nbsp;买这款」在去空白前是「不要 买这款」，
/// 匹配不上「不要买」，这条素材就被丢进兜底桶「干货素材」，
/// 避雷内容被埋掉，**且不报任何错**。
///
/// **标题与摘要之间用 `\0` 连接**：去空白后若直接拼接，
/// 「不要」（标题）+「买这款」（摘要）会拼成「不要买这款」，
/// 凭空造出一个跨字段的关键词命中。两段之间必须留一个**词表里不可能出现**的隔断。
fn bucket_of(title: &str, summary: &str) -> &'static str {
    let compact = |s: &str| -> String { s.chars().filter(|c| !c.is_whitespace()).collect() };
    let text = format!("{}\0{}", compact(title), compact(summary));
    if WORDS_AVOID.iter().any(|w| text.contains(w)) {
        return CATEGORY_AVOID;
    }
    if WORDS_PAIN.iter().any(|w| text.contains(w)) {
        return CATEGORY_PAIN;
    }
    if WORDS_CONTROVERSY.iter().any(|w| text.contains(w)) {
        return CATEGORY_CONTROVERSY;
    }
    if WORDS_HOT.iter().any(|w| text.contains(w)) {
        return CATEGORY_HOT;
    }
    CATEGORY_DRY
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 纯文本入口的简写。
    fn pt(s: &str) -> PlainText<'_> {
        PlainText(s)
    }

    /// HTML 入口的简写。
    fn mk(s: &str) -> Markup<'_> {
        Markup(s)
    }

    #[test]
    fn avoid_wins_over_everything() {
        assert_eq!(
            classify(pt("最新发布，但千万别买这款"), pt("")),
            CATEGORY_AVOID
        );
    }

    #[test]
    fn pain_beats_controversy_and_hot() {
        assert_eq!(classify(pt("求助：报错怎么办"), pt("")), CATEGORY_PAIN);
        assert_eq!(classify(pt("新版本上线，用户卡住求助"), pt("")), CATEGORY_PAIN);
    }

    #[test]
    fn controversy_beats_hot() {
        assert_eq!(
            classify(pt("最新发布被质疑，到底是炒作吗"), pt("")),
            CATEGORY_CONTROVERSY
        );
    }

    #[test]
    fn hot_is_detected() {
        assert_eq!(classify(pt("官方重磅发布新版本"), pt("")), CATEGORY_HOT);
    }

    #[test]
    fn dry_is_the_fallback_bucket() {
        assert_eq!(classify(pt("如何写好一篇技术文章"), pt("")), CATEGORY_DRY);
        assert_eq!(classify(pt(""), pt("")), CATEGORY_DRY);
    }

    /// 摘要也要参与判定——很多信号只出现在摘要里。
    #[test]
    fn summary_participates_in_classification() {
        assert_eq!(
            classify(pt("标题很普通"), pt("正文提到了踩坑")),
            CATEGORY_AVOID
        );
    }

    /// 优先级是**跨字段的全局优先级**，不是「先标题后摘要」。
    ///
    /// 摘要里的「踩坑」（避雷）要压过标题里的「争议」（争议）——
    /// 否则同一条素材会因为标题摘要各命中一个桶而落到**较轻**的那个桶上，
    /// 避雷内容被埋掉。
    #[test]
    fn priority_is_global_across_title_and_summary() {
        assert_eq!(
            classify(pt("这件事有争议"), pt("前人踩坑")),
            CATEGORY_AVOID,
            "摘要里的避雷词应压过标题里的争议词"
        );
    }

    /// 四张词表必须**两两不相交**（干货是兜底桶，本来就没有词表）。
    ///
    /// 相交的话同一条素材可能被两个桶命中，分类结果取决于词表顺序——
    /// 而词表顺序是没有业务含义的，改一次词表就会静默改变一批老素材的分类。
    ///
    /// 注意这条只查「子串包含」关系，查不出同义近义的重叠
    /// （比如避雷的「翻车」与争议的「打脸」）——近义重叠靠人工看。
    #[test]
    fn word_lists_are_pairwise_disjoint() {
        let lists: [(&str, &[&str]); 4] = [
            ("avoid", WORDS_AVOID),
            ("pain", WORDS_PAIN),
            ("controversy", WORDS_CONTROVERSY),
            ("hot", WORDS_HOT),
        ];
        for i in 0..lists.len() {
            for j in (i + 1)..lists.len() {
                for a in lists[i].1 {
                    for b in lists[j].1 {
                        assert!(
                            !a.contains(b) && !b.contains(a),
                            "词表 {} 与 {} 的词互相包含: {a:?} / {b:?}",
                            lists[i].0,
                            lists[j].0
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn plain_text_strips_tags_and_decodes_entities() {
        let html = "<p>踩坑<br/>指南 &amp; 避雷</p>";
        let text = plain_text(html);
        assert!(text.contains("踩坑"), "实际: {text}");
        assert!(text.contains("&"), "实体应被解码，实际: {text}");
        assert!(!text.contains("<p>"), "标签应被剥掉，实际: {text}");
    }

    /// 标签里的文字不算内容——否则 `<b>避雷</b>` 这种装饰性用法会误判。
    #[test]
    fn plain_text_ignores_script_content() {
        let html = "<div><script>var x = '避雷';</script>正文</div>";
        let text = plain_text(html);
        assert!(!text.contains("避雷"), "script 内容不应进入正文，实际: {text}");
    }

    /// 标签边界落在词中间时，中文**不能**被切开。
    ///
    /// `<b>怎么</b>办` 若被拼成「怎么 办」，「怎么办」这个词就匹配不到了——
    /// 用户痛点桶会漏判。而英文相反：`hello` + `world` 必须留空格，
    /// 否则粘成 "helloworld"。
    #[test]
    fn tag_boundaries_do_not_split_chinese_words() {
        assert_eq!(
            plain_text("<b>怎么</b>办"),
            "怎么办",
            "中文词不应被标签边界切开"
        );
        assert_eq!(
            plain_text("<b>hello</b>world"),
            "hello world",
            "英文单词之间应留空格"
        );
    }

    /// 英文句末标点后面要留空格——`end.` + `Next` 不该粘成 "end.Next"。
    #[test]
    fn ascii_punctuation_boundary_keeps_a_space() {
        assert_eq!(
            plain_text("<p>end.<b>Next</b></p>"),
            "end. Next",
            "英文标点后应留空格"
        );
    }

    /// 小数点**不是**词边界：`3.` + `14` 是 `3.14`。
    ///
    /// 「凡是标点后面就插空格」会把小数拆成 "3. 14"——
    /// 这段文本会作为 `material.summary` **落库并展示**给用户，数字被改坏了。
    #[test]
    fn decimal_number_is_not_split_at_a_tag_boundary() {
        assert_eq!(
            plain_text("<span>3.</span><span>14</span>"),
            "3.14",
            "小数不应被标签边界切开"
        );
    }

    /// 但**句末**的点后面接数字，仍然是句与句的边界，必须留空格。
    ///
    /// 「下一段以数字开头就不插空格」这条规则分不开「小数」和「句末」——
    /// `Save 20% today.` + `50% off` 是两句，会被粘成 "Save 20% today.50% off"，
    /// 同样是要落库展示的正文，不能被改坏。
    ///
    /// 分界靠**前一块是不是裸数字字面量**：`3.` 是，`today.` 不是。
    #[test]
    fn sentence_boundary_before_a_number_keeps_a_space() {
        assert_eq!(
            plain_text("<p>Save 20% today.</p><p>50% off</p>"),
            "Save 20% today. 50% off",
            "句末点后面接数字仍是句边界"
        );
        assert_eq!(
            plain_text("<p>end.</p><p>2024年新版</p>"),
            "end. 2024年新版",
            "句末点后面接数字仍是句边界"
        );
        // 千分位逗号同理：1,000 是一个数字，不是两个。
        assert_eq!(
            plain_text("<span>1,</span><span>000</span>"),
            "1,000",
            "千分位逗号不应被切开"
        );
        // 只由标点组成的块**不是**数字字面量——「数字字面量」至少要有一位数字。
        assert_eq!(
            plain_text("<span>.</span><span>5</span>"),
            ". 5",
            "单独的标点不该被当数字字面量"
        );
    }

    /// 闭合类标点后面要留空格。
    ///
    /// `)` `]` `}` `"` `'` 只出现在词的**末尾**，不会出现在词内部，
    /// 所以 `<span>(note)</span><span>hello</span>` 该是 "(note) hello"。
    #[test]
    fn closing_punctuation_keeps_a_space() {
        assert_eq!(
            plain_text("<span>(note)</span><span>hello</span>"),
            "(note) hello",
            "右括号后应留空格"
        );
        assert_eq!(
            plain_text("<span>\"Hello\"</span><span>world</span>"),
            "\"Hello\" world",
            "引号后应留空格"
        );
        // **取舍**：撇号可以出现在词内部，标签边界正好落在它后面时会被切开。
        // 这与「英文词在标签边界处被切开」（`hello` + `world`）是同一类行为，
        // 不是新缺陷——撤掉 `'` 只会把 `James'` + `book` 粘成 `James'book`。
        assert_eq!(
            plain_text("<span>don'</span><span>t</span>"),
            "don' t",
            "词内撇号在标签边界处会被切开（已知取舍）"
        );
    }

    /// 词内标点（连字符、下划线、斜杠、等号）同样**不是**词边界。
    #[test]
    fn hyphenated_word_is_not_split_at_a_tag_boundary() {
        assert_eq!(
            plain_text("<span>well-</span><span>known</span>"),
            "well-known",
            "连字符词不应被切开"
        );
        assert_eq!(
            plain_text("<span>foo_</span><span>bar</span>"),
            "foo_bar",
            "下划线词不应被切开"
        );
        assert_eq!(
            plain_text("<span>a/</span><span>b</span>"),
            "a/b",
            "斜杠不应被切开"
        );
        assert_eq!(
            plain_text("<span>a=</span><span>b</span>"),
            "a=b",
            "等号不应被切开"
        );
    }

    /// `<style>` 里的文字同样不是正文——CSS 里出现关键词会误判分类。
    #[test]
    fn plain_text_ignores_style_content() {
        let html = "<style>.a{content:'避雷'}</style><p>正文</p>";
        let text = plain_text(html);
        assert!(!text.contains("避雷"), "style 内容不应进入正文，实际: {text}");
    }

    /// `<title>` / `<iframe>` 里的文字也不是正文。
    ///
    /// 有些 RSS 源直接塞整页 HTML，`<title>` 里的站点名会混进正文。
    #[test]
    fn plain_text_ignores_title_and_iframe_content() {
        let html = "<title>避雷</title><iframe>内嵌避雷</iframe><p>正文</p>";
        let text = plain_text(html);
        assert!(!text.contains("避雷"), "title/iframe 内容不应进入正文，实际: {text}");
    }

    /// 内联 SVG 的 `<text>` 也不是正文。
    ///
    /// 图标里的字恰好含关键词时，会把一条普通素材误判成避雷/热点。
    #[test]
    fn inline_svg_text_is_not_body_text() {
        let text = plain_text("<p>正文</p><svg><text>避雷</text></svg>");
        assert!(!text.contains("避雷"), "SVG 里的文字不应进入正文，实际: {text}");
    }

    /// 连续空白折叠成一个空格。
    #[test]
    fn plain_text_collapses_runs_of_whitespace() {
        assert_eq!(plain_text("<p>a   \n  b</p>"), "a b");
    }

    /// **只含非 ASCII 空白的节点要整块剔掉**。
    ///
    /// `split_ascii_whitespace` 只切 ASCII 空白，所以一个只含 `&nbsp;`（U+00A0）
    /// 的节点会原样留下，拼成 "hello\u{a0}world"——
    /// 正文里凭空多个不可见字符，而且这块「空白」还把两侧该有的空格也吃掉了。
    #[test]
    fn whitespace_only_blocks_are_dropped() {
        assert_eq!(
            plain_text("<p>hello</p><p>&nbsp;</p><p>world</p>"),
            "hello world",
            "纯空白的节点应被剔掉"
        );
        assert_eq!(
            plain_text("<p>a</p><p>　</p><p>b</p>"),
            "a b",
            "全角空格节点应被剔掉"
        );
    }

    /// `classify` 是**纯文本**入口：它不剥 HTML，也不该丢字。
    ///
    /// 这条同时钉住两个语义：`<script>` 里的字**算**正文
    /// （调用方自己负责先剥 HTML），而纯文本里的尖括号内容**不丢**。
    #[test]
    fn classify_treats_input_as_plain_text() {
        // 纯文本入口不做 HTML 解析：`<script>` 里的字照样参与判定。
        assert_eq!(
            classify(pt("标题"), pt("<script>var x='避雷'</script>")),
            CATEGORY_AVOID,
            "纯文本入口不剥标签"
        );
        // 而 HTML 入口要先剥——同一段输入，两个入口结论不同。
        assert_eq!(
            classify_html(mk("标题"), mk("<script>var x='避雷'</script>")),
            CATEGORY_DRY,
            "HTML 入口要剥掉 script 子树"
        );
    }

    /// 纯文本入口**不丢字**——这正是拆成两个入口的理由。
    ///
    /// html5ever 会把 `<a争议>` 当成一个标签（标签名允许含非 ASCII 字符），
    /// 剥成纯文本后整段消失，连带「争议」这个词也没了。
    /// 纯文本入口不做解析，字符原样保留，判定照常生效。
    #[test]
    fn plain_text_entry_does_not_swallow_tag_like_content() {
        assert_eq!(
            classify(pt("<a争议>"), pt("")),
            CATEGORY_CONTROVERSY,
            "纯文本入口不该丢字"
        );
        assert_eq!(
            classify_html(mk("<a争议>"), mk("")),
            CATEGORY_DRY,
            "HTML 入口里 `<a争议>` 整个是标签名，正文为空"
        );
    }

    /// HTML 入口必须先剥标签再判定。
    ///
    /// 这条守一个变异：把 `classify_html` 里的 `plain_text` 调用去掉
    /// （直接拿原始 HTML 匹配），本条会红。
    #[test]
    fn classify_html_strips_html_before_matching() {
        assert_eq!(classify_html(mk("<p>踩坑指南</p>"), mk("")), CATEGORY_AVOID);
        assert_eq!(
            classify_html(mk("标题很普通"), mk("<div><script>var x='避雷'</script>正文</div>")),
            CATEGORY_DRY,
            "script 里的词不能算进正文"
        );
    }

    /// `&nbsp;`（U+00A0）**不能**把多字中文词切开。
    ///
    /// 「不要&nbsp;买这款」若被切成「不要 买这款」，「不要买」就匹配不上，
    /// 这条避雷素材会被丢进兜底桶「干货素材」——而且**不报任何错**。
    #[test]
    fn nbsp_does_not_split_a_chinese_keyword() {
        assert_eq!(
            classify_html(mk("<p>不要&nbsp;买这款</p>"), mk("")),
            CATEGORY_AVOID,
            "不换行空格不该把「不要买」切开"
        );
        let text = plain_text("<p>不要&nbsp;买这款</p>");
        assert!(
            !text.contains("不要 买这款"),
            "正文里不该凭空多出普通空格，实际: {text}"
        );
    }

    /// 纯文本入口同样不受空白影响。
    ///
    /// 用户手打的标题、库里读出来的摘要都可能是「不要 买这款」这种形态。
    #[test]
    fn whitespace_does_not_split_a_chinese_keyword() {
        assert_eq!(
            classify(pt("不要 买这款"), pt("")),
            CATEGORY_AVOID,
            "空白不该把「不要买」切开"
        );
    }

    /// 关键词**不能跨字段**命中。
    ///
    /// 「不要」（标题）+「买这款」（摘要）不能被拼成「不要买这款」——
    /// 否则一条普通素材会因为标题摘要恰好相邻而落到避雷桶。
    #[test]
    fn keywords_do_not_span_title_and_summary() {
        assert_eq!(
            classify(pt("不要"), pt("买这款")),
            CATEGORY_DRY,
            "关键词不应跨标题与摘要拼接命中"
        );
    }
}
```

- [ ] **Step 2: 写 `domain/score.rs`**

创建 `src-tauri/src/domain/score.rs`：

```rust
use chrono::{Local, NaiveDateTime, TimeZone};

/// 热度半衰期（天）。7 天前的素材，热度减半。
pub const HALF_LIFE_DAYS: f64 = 7.0;

/// 时间未知时的时效系数。
///
/// 取 0.5 而不是 0 或 1：时间未知不代表「很旧」也不代表「很新」，
/// 取中位数让它既不占便宜也不吃亏。
pub const UNKNOWN_RECENCY: f64 = 0.5;

/// 来源权重的下界。
pub const MIN_WEIGHT: f64 = 0.1;

/// 来源权重的上界。
pub const MAX_WEIGHT: f64 = 3.0;

/// 时间戳的存储格式（**本地时间**，与 DB 的 `datetime('now','localtime')` 对齐）。
pub const TS_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// 解析用的格式：比 `TS_FORMAT` 多一段**可选**的小数秒。
///
/// `%.f` 的「可选」是关键：它既能吃下 `2026-12-10 12:00:00.123`，
/// 也能吃下不带小数秒的 `2026-12-10 12:00:00`——
/// 所以解析只用这一个格式就够，不必先试标准格式再试带小数的。
const TS_PARSE_FORMAT: &str = "%Y-%m-%d %H:%M:%S%.f";

/// 热度分保留的小数位数的缩放因子（`10^4`）。
///
/// 用来把分数四舍五入到 4 位小数，避免浮点噪声
/// （`0.30000000000000004` 这种）写进库里。
const SCORE_SCALE: f64 = 10_000.0;

/// 一天有多少秒。算「小数天」时用。
const SECS_PER_DAY: f64 = 86_400.0;

/// 解析时间戳。解析不了返回 `None`。
///
/// 接受 `%Y-%m-%d %H:%M:%S` 与 `%Y-%m-%d %H:%M:%S%.f` 两种形态。
///
/// **不接受 RFC 3339**（`2026-12-10T12:00:00Z`）：那是带时区的，
/// 与库里存的**本地时间**不是一个基准，混着算会让热度整体偏一个时区。
/// 要用 RFC 3339 就先转成本地时间再存。
///
/// **解析失败与「没有时间」同归 `UNKNOWN_RECENCY`，且不报错**——
/// 所以写入方必须用本模块的 `format_local` 产出时间戳，别自己拼字符串。
pub fn parse_published_at(s: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(s.trim(), TS_PARSE_FORMAT).ok()
}

/// 把 Unix 秒级时间戳格式化成本地时间字符串。
///
/// **不能用 `single()`**：夏令时回拨的那一小时里，同一个 Unix 秒对应
/// 两个合法本地时间，`single()` 会返回 `None`——调用方分不清
/// 「没有时间戳」和「这个时刻有两个解释」。`earliest()` 取第一个。
/// 返回 `None` 只剩一种情况：这个本地时刻**不存在**（夏令时前跳跳过的那一小时）。
pub fn format_local(secs: i64) -> Option<String> {
    Local
        .timestamp_opt(secs, 0)
        .earliest()
        .map(|dt| dt.format(TS_FORMAT).to_string())
}

/// 时效系数：`0.5 ^ (age_days / 7)`，**age_days 是小数天**。
///
/// - 未来时间 → 1.0（不是 >1）
/// - 不足 24 小时 → 接近 1.0（随时间连续下降，不是满血）
/// - 解析不了或为 `None` → `UNKNOWN_RECENCY`
///
/// **为什么用小数天而不是 `num_days()`**：`num_days()` 是向零截断，
/// 于是「昨天 23:00 发布」和「今天 12:00 发布」得到同一个系数（都算 0 天 → 1.0），
/// 而且曲线在每天 0 点会突然掉 9.4%，按天跳成阶梯。
///
/// **夏令时切换当天有 ±1 小时误差**：`now` 与 `t` 都是**墙钟**时间，
/// 夏令时回拨的那一小时里同一个墙钟对应两个真实瞬间，naive 相减分不清。
/// 影响 <1%（半衰期 7 天，1 小时只占 0.6%），不值得为此引入时区库。
///
/// `now` 必须是**本地时间**（`Local::now().naive_local()`）——
/// 传 UTC 会整体偏一个时区，热度排序静默错乱。
pub fn recency(published_at: Option<&str>, now: NaiveDateTime) -> f64 {
    let Some(raw) = published_at else {
        return UNKNOWN_RECENCY;
    };
    let Some(t) = parse_published_at(raw) else {
        return UNKNOWN_RECENCY;
    };
    let age_days = (now - t).num_seconds() as f64 / SECS_PER_DAY;
    if age_days <= 0.0 {
        return 1.0;
    }
    0.5f64.powf(age_days / HALF_LIFE_DAYS)
}

/// 热度分 = 来源权重 × 时效系数。
///
/// 权重被夹到 `[0.1, 3.0]`——用户可能填 0 或 100，前者会让素材永远沉底，
/// 后者会让它永远置顶。
///
/// **NaN 单独挡掉**：`clamp` 挡不住 NaN（NaN 与任何数的比较都返回 false），
/// 而 NaN 一路传下去会被 SQLite 存成 NULL——「已打分」就变成了「未打分」。
/// `±inf` 仍由 `clamp` 正常处理（→ 0.1 / 3.0）。
///
/// **返回 0.0 是「有效分数」**，与「未打分」（`None`）语义不同：
/// 写入路径必须显式列出 `hot_score` 列，未打分就写 NULL。
///
/// `now` 必须是**本地时间**（`Local::now().naive_local()`）。
pub fn hot_score(weight: f64, published_at: Option<&str>, now: NaiveDateTime) -> f64 {
    if weight.is_nan() {
        return 0.0;
    }
    let w = weight.clamp(MIN_WEIGHT, MAX_WEIGHT);
    (w * recency(published_at, now) * SCORE_SCALE).round() / SCORE_SCALE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> NaiveDateTime {
        NaiveDateTime::parse_from_str("2026-12-10 12:00:00", TS_FORMAT).unwrap()
    }

    fn ts(offset_days: i64) -> String {
        (now() - chrono::Duration::days(offset_days))
            .format(TS_FORMAT)
            .to_string()
    }

    #[test]
    fn unknown_published_at_uses_neutral_recency() {
        // 0.5 是**字面量**：时间未知取中位数，既不占便宜也不吃亏。
        // 若改成断言 UNKNOWN_RECENCY 自身，改常量这条测试就抓不住了。
        assert_eq!(recency(None, now()), 0.5);
        assert_eq!(recency(Some("不是时间"), now()), 0.5);
    }

    #[test]
    fn today_is_full_recency() {
        assert!((recency(Some(&ts(0)), now()) - 1.0).abs() < 1e-9);
    }

    /// 半衰期就是 7 天——这条锁住衰减曲线。
    #[test]
    fn seven_days_halves_recency() {
        assert!((recency(Some(&ts(7)), now()) - 0.5).abs() < 1e-6);
        assert!((recency(Some(&ts(14)), now()) - 0.25).abs() < 1e-6);
    }

    /// 未来时间不能给 >1 的系数——那会让「还没发布」的内容霸榜。
    #[test]
    fn future_published_at_is_capped_at_one() {
        assert_eq!(recency(Some(&ts(-3)), now()), 1.0);
    }

    /// 时效按**小数天**连续衰减，不能按整天截断。
    ///
    /// 12 小时前发布的素材不该和「刚刚发布」一样满血——
    /// 截断成整天的话两者都是 0 天 → 1.0。
    #[test]
    fn recency_uses_fractional_days() {
        let half_day_ago = (now() - chrono::Duration::hours(12))
            .format(TS_FORMAT)
            .to_string();
        let r = recency(Some(&half_day_ago), now());
        let expected = 0.5f64.powf(0.5 / HALF_LIFE_DAYS);
        assert!((r - expected).abs() < 1e-9, "12 小时前应约等于 {expected}，实际: {r}");
        assert!(
            r < 1.0,
            "12 小时前不应与刚刚发布同分（整天截断的坑），实际: {r}"
        );
    }

    /// 跨过 24 小时的那一分钟，不该让分数突然掉一截。
    ///
    /// 截断成整天的话：23 小时 58 分前 → 0 天 → 1.0；
    /// 24 小时 2 分前 → 1 天 → 0.9057。**差 2 分钟掉 9.4%**。
    #[test]
    fn recency_does_not_step_at_day_boundary() {
        let just_under = (now() - chrono::Duration::hours(24) + chrono::Duration::minutes(2))
            .format(TS_FORMAT)
            .to_string();
        let just_over = (now() - chrono::Duration::hours(24) - chrono::Duration::minutes(2))
            .format(TS_FORMAT)
            .to_string();
        let a = recency(Some(&just_under), now());
        let b = recency(Some(&just_over), now());
        assert!(a > b, "更近的应更热，实际: {a} vs {b}");
        assert!(
            (a - b).abs() < 0.01,
            "跨 24 小时边界不应有跳变，实际差: {}",
            (a - b).abs()
        );
    }

    #[test]
    fn weight_is_clamped() {
        // 期望值写**字面量**：断言 MIN_WEIGHT / MAX_WEIGHT 自身的话，
        // 改常量这条测试就抓不住了。
        let s = hot_score(0.0, Some(&ts(0)), now());
        assert!((s - 0.1).abs() < 1e-9, "权重下界应夹到 0.1，实际: {s}");

        let s = hot_score(100.0, Some(&ts(0)), now());
        assert!((s - 3.0).abs() < 1e-9, "权重上界应夹到 3.0，实际: {s}");

        // 区间内**不夹**——这一支没被上面两条覆盖。
        let s = hot_score(1.5, Some(&ts(0)), now());
        assert!((s - 1.5).abs() < 1e-9, "区间内的权重不该被夹，实际: {s}");

        // ±inf 由 `clamp` 正常夹到边界（不像 NaN 那样穿过去）。
        let s = hot_score(f64::INFINITY, Some(&ts(0)), now());
        assert!((s - 3.0).abs() < 1e-9, "正无穷应夹到上界，实际: {s}");
        let s = hot_score(f64::NEG_INFINITY, Some(&ts(0)), now());
        assert!((s - 0.1).abs() < 1e-9, "负无穷应夹到下界，实际: {s}");
    }

    #[test]
    fn hot_score_combines_weight_and_recency() {
        let s = hot_score(2.0, Some(&ts(7)), now());
        assert!((s - 1.0).abs() < 1e-6, "2.0 × 0.5 = 1.0，实际: {s}");
    }

    /// 时间未知时，`hot_score` 也要走中性系数（0.5），而不是别的分支。
    #[test]
    fn hot_score_with_unknown_published_at_uses_half_recency() {
        // 2.0 × 0.5 = 1.0
        let s = hot_score(2.0, None, now());
        assert!((s - 1.0).abs() < 1e-9, "未知时间的热度应折半，实际: {s}");
        let s = hot_score(2.0, Some("不是时间"), now());
        assert!((s - 1.0).abs() < 1e-9, "解析失败的时刻同样折半，实际: {s}");
    }

    /// 分数的**具体值**必须钉死。
    ///
    /// 只断言「小数位 ≤ 4」区分不出四舍五入与截断，也不校验任何数值。
    /// 这条用黄金值把整条计算链（时效 × 权重 × 舍入）钉死：
    /// recency(3 天) = 0.5^(3/7) ≈ 0.742997，
    /// 0.742997 × 1.23456 ≈ 0.917274 → 四舍五入到 4 位 = 0.9173。
    #[test]
    fn hot_score_has_a_pinned_golden_value() {
        let s = hot_score(1.23456, Some(&ts(3)), now());
        assert!((s - 0.9173).abs() < 1e-9, "热度分应等于 0.9173，实际: {s}");
    }

    /// NaN 权重不能变成 NaN 分数。
    ///
    /// NaN 存进 SQLite 会变成 NULL，「已打分」就变成了「未打分」。
    #[test]
    fn nan_weight_does_not_produce_nan_score() {
        let s = hot_score(f64::NAN, Some(&ts(0)), now());
        assert!(!s.is_nan(), "NaN 权重不应产出 NaN 分数，实际: {s}");
        assert_eq!(s, 0.0, "NaN 权重的分数应是 0.0，实际: {s}");
    }

    /// 分数保留 4 位小数，避免浮点噪声写进库里。
    #[test]
    fn hot_score_is_rounded_to_four_decimals() {
        let s = hot_score(1.23456, Some(&ts(3)), now());
        let decimals = s.to_string().split('.').nth(1).map(|d| d.len()).unwrap_or(0);
        assert!(decimals <= 4, "小数位不应超过 4，实际: {s}");
    }

    #[test]
    fn parse_rejects_bad_format() {
        assert!(parse_published_at("2026/12/10").is_none());
        assert!(parse_published_at("").is_none());
        assert!(parse_published_at("2026-12-10 12:00:00").is_some());
        // RFC 3339 带时区，与库里的本地时间不是一个基准，不接受。
        assert!(
            parse_published_at("2026-12-10T12:00:00Z").is_none(),
            "RFC 3339 不该被接受"
        );
        // 前后空白要能被 trim 掉——从 DB 读出来的 TEXT 是可能带空白的。
        assert!(
            parse_published_at("  2026-12-10 12:00:00  ").is_some(),
            "前后空白应被 trim 掉"
        );
    }

    /// 带小数秒的时间戳也要能解析。
    ///
    /// `chrono` 的 `NaiveDateTime` 默认 `Display` 就带毫秒——
    /// 解析不了它，整批素材的时效系数会恒为 0.5（静默降级）。
    #[test]
    fn parse_accepts_fractional_seconds() {
        let t = parse_published_at("2026-12-10 12:00:00.123").expect("带小数秒的时间戳应能解析");
        assert_eq!(
            t.format(TS_FORMAT).to_string(),
            "2026-12-10 12:00:00",
            "小数秒部分应被丢弃——存储格式是秒级精度"
        );
        // 不带小数秒的老格式依然能解析。
        assert!(parse_published_at("2026-12-10 12:00:00").is_some());
    }

    /// Unix 秒 → 本地时间字符串。跨时区时也必须能跑通。
    #[test]
    fn format_local_round_trips() {
        let s = format_local(1_700_000_000).expect("格式化");
        assert_eq!(s.len(), 19, "格式应为 YYYY-MM-DD HH:MM:SS，实际: {s}");
        // 真 round trip：自己解析得回来。
        assert!(
            parse_published_at(&s).is_some(),
            "格式化结果应能被自己解析回来: {s}"
        );
    }
}
```

- [ ] **Step 3: 注册模块**

`src-tauri/src/domain/mod.rs` 改成：

```rust
pub mod classify;
pub mod fingerprint;
pub mod ip_profile;
pub mod prompt;
pub mod score;
```

- [ ] **Step 4: 跑测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml domain::classify
cargo test --manifest-path src-tauri/Cargo.toml domain::score
```

Expected: `classify` **27 条**、`score` **15 条**，全 PASS。

> **必须先注册再跑测试**：没在 `mod.rs` 里 `pub mod` 声明的 `.rs` 文件
> **根本不会被 rustc 编译**，测试命令会匹配到 **0 条测试**、打印 `ok`——
> **静默空跑**，看着像通过，其实什么都没测。
> 认这条：**输出里的 passed 条数必须等于预期数**，不是「命令退出码为 0」。
>
> `plain_text_ignores_script_content` 这条若失败，说明 `plain_text` 的实现与预期不同——
> **先查证再改测试**，不要直接删断言。
>
> **这条已经查证过了**（结论已写进上面的 `plain_text` 实现）：scraper 0.29 的
> `ElementRef::text()` **不过滤 script/style**——它的 `Text` 迭代器只判断 `Node::Text`，
> 而 html5ever 把 `<script>` 内容也存成文本节点。所以**只靠 `root_element().text()` 一定漏**，
> 必须显式把 script / style 子树摘掉（`Html.tree` 是公开字段，`Tree::nodes()` + `Tree::get_mut()` +
> `NodeMut::detach()` 都可用）。若你改了 `plain_text` 的实现又让这条红了，**改实现，不要删断言**。

- [ ] **Step 5: 跑全量测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml
```

Expected: 全绿（基线 92 + 本任务 42 = **134 条**）

- [ ] **Step 6: 提交**

```bash
git add src-tauri/src/domain/classify.rs src-tauri/src/domain/score.rs src-tauri/src/domain/mod.rs
git commit -m "feat(domain): 关键词分类 + 时效衰减热度分"
```

---

## Task 4: `domain/material.rs` —— 素材的 SQL（列表 / upsert / 手动录入）

**Files:**
- Create: `src-tauri/src/domain/material.rs`
- Modify: `src-tauri/src/domain/mod.rs`

- [ ] **Step 1: 写文件**

创建 `src-tauri/src/domain/material.rs`：

```rust
use crate::domain::{classify, fingerprint};
use crate::infra::db::{brief_db_error, conn, DbPool};
use crate::models::Material;
use rusqlite::params;

const COLUMNS: &str = "id, ip_id, source, source_id, url, title, summary, content, \
                       category, hot_score, used_count, fingerprint, published_at, created_at";

/// 列表默认条数。
pub const DEFAULT_LIMIT: i64 = 200;

/// 列表条数上限。
///
/// 上限存在的理由：`limit` 是前端传进来的，一个 `limit = 1000000`
/// 会把整库素材拉进内存——素材库是随采集不断增长的单表。
pub const MAX_LIMIT: i64 = 1000;

/// 列出某个人设的素材。
///
/// `category` 为 `None` 表示不限分类；`limit` 为 `None` 用默认条数。
/// 排序：热度分降序、id 降序。**未打分（NULL）的素材排在最后**——
/// SQLite 在 `DESC` 下把 NULL 排在末尾，符合「打分过的优先看」的预期。
pub fn list(
    pool: &DbPool,
    ip_id: i64,
    category: Option<&str>,
    limit: Option<i64>,
) -> Result<Vec<Material>, String> {
    let conn = conn(pool)?;
    let limit = effective_limit(limit);
    let sql = format!(
        "SELECT {COLUMNS} FROM material \
         WHERE ip_id = ?1 AND (?2 IS NULL OR category = ?2) \
         ORDER BY hot_score DESC, id DESC LIMIT ?3"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备素材列表查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![ip_id, category, limit], row_to_material)
        .map_err(|e| format!("查询素材列表失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取素材列表出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 把传入的 limit 夹到 `[1, MAX_LIMIT]`；`None` 用默认条数。
///
/// 抽成纯函数是为了能**直接测这张表**——在 SQL 层只看得到「返回了几行」，
/// 「夹到 1」和「夹到 2」不造够数据区分不出来。
fn effective_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// 写入或更新一条素材。
///
/// **必须用 `ON CONFLICT` upsert，不能「先 SELECT 查重再 INSERT」**——
/// 后者是 TOCTOU 竞态：两个采集任务同时处理同一条目时，
/// 两次 SELECT 都没查到，各自 INSERT，插出两行。
///
/// **DO UPDATE 是 last-non-null wins**：`summary` / `content` / `hot_score` /
/// `published_at` 都写成 `COALESCE(excluded.x, x)`——新值为 NULL 时**保留原值**。
/// 直接写 `excluded.x` 是 last-write-wins，NULL 会把已有值抹成空：
/// `add_manual` 的 `summary` 与 `hot_score` 恒为 `None`、`content` 在用户没填时
/// 为 `None`，用户第二次录入同一个素材、这次没填正文时，第一次存的正文会被静默清空。
///
/// **DO UPDATE 不碰 `used_count`**：那是 S3 选题消费时累加的，采集器碰它是越权。
/// 同理不碰 `title` / `url` / `source`：这三列是素材的身份标识，
/// 同一个指纹只应代表同一条素材。
///
/// **调用方必须先 trim 标题再算指纹**：`upsert` 存进库里的是 trim 过的标题，
/// 若指纹按未 trim 的标题算，同一条素材两轮采集的空白差异会算出两个指纹、插出两行。
///
/// **「是否新增」标志位是尽力而为**：它来自写库**前**的一次预读 SELECT，
/// 与随后的 INSERT 之间没有事务，极端并发下可能把「更新」报成「新增」。
/// 它只用来填采集报表的计数，**不影响数据正确性**（去重靠 `ON CONFLICT` 保证）。
///
/// **传入的连接必须来自连接池**（`infra::db::conn`），或自行开过
/// `PRAGMA foreign_keys = ON`：`foreign_keys` 与 `busy_timeout` 都是**连接级**设置，
/// 裸 `rusqlite::Connection` 默认**不开外键**，`material.ip_id → ip_profile(id)`
/// 的外键保护会被静默放松。
///
/// 返回 `(落库后的行, 是否新增)`。
pub fn upsert(conn: &rusqlite::Connection, m: &Material) -> Result<(Material, bool), String> {
    let fp = m
        .fingerprint
        .as_deref()
        .ok_or_else(|| "素材指纹缺失，无法入库".to_string())?;
    if m.title.trim().is_empty() {
        return Err("素材标题不能为空".to_string());
    }

    // 区分「新增」与「更新」：**先看这条指纹在不在库里**。
    //
    // 为什么不用 `last_insert_rowid()`：它是**连接级**的，不是**表级**的。
    // 往 `ip_profile` 插一行（测试里的 `seed_ip` 就是这么干的）会把
    // `last_insert_rowid()` 推到 1；紧接着往 `material` 插第一行，
    // 它的 rowid **也是 1**（每张表各有自己的 rowid 空间）——
    // 于是前后相等，**首次入库被误判成「更新」**。
    //
    // 为什么不用 `changes()`：`INSERT ... ON CONFLICT DO UPDATE`
    // 在新增与更新两条路径上都返回 1，也分不出来。
    //
    // 这次预读只用来算**报表用的标志位**；真正的写库仍是一次原子的
    // `ON CONFLICT` upsert，所以即便两个采集任务并发，也插不出重复行。
    let existed = match conn.query_row(
        "SELECT 1 FROM material WHERE ip_id = ?1 AND fingerprint = ?2",
        params![m.ip_id, fp],
        |_| Ok(()),
    ) {
        Ok(()) => true,
        Err(rusqlite::Error::QueryReturnedNoRows) => false,
        Err(e) => return Err(format!("查询素材是否已存在失败: {}", brief_db_error(&e))),
    };
    conn.execute(
        "INSERT INTO material (ip_id, source, source_id, url, title, summary, content,
                               category, hot_score, published_at, fingerprint)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(ip_id, fingerprint) DO UPDATE SET
           summary      = COALESCE(excluded.summary, summary),
           content      = COALESCE(excluded.content, content),
           category     = excluded.category,
           hot_score    = COALESCE(excluded.hot_score, hot_score),
           published_at = COALESCE(excluded.published_at, published_at)",
        params![
            m.ip_id,
            m.source,
            m.source_id,
            m.url,
            m.title.trim(),
            m.summary,
            m.content,
            m.category,
            m.hot_score,
            m.published_at,
            fp,
        ],
    )
    .map_err(|e| format!("写入素材失败: {}", brief_db_error(&e)))?;

    let stored = get_by_fingerprint(conn, m.ip_id, fp)?;
    Ok((stored, !existed))
}

/// 按 (ip_id, fingerprint) 读一条素材（复用传入的连接）。
fn get_by_fingerprint(
    conn: &rusqlite::Connection,
    ip_id: i64,
    fp: &str,
) -> Result<Material, String> {
    let sql = format!("SELECT {COLUMNS} FROM material WHERE ip_id = ?1 AND fingerprint = ?2");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备素材查询失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![ip_id, fp], row_to_material)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "素材不存在".to_string(),
            other => format!("读取素材失败: {}", brief_db_error(&other)),
        })?;
    Ok(row)
}

/// 统计某人设下的素材条数。
pub fn count(conn: &rusqlite::Connection, ip_id: i64) -> Result<i64, String> {
    conn.query_row(
        "SELECT COUNT(*) FROM material WHERE ip_id = ?1",
        params![ip_id],
        |r| r.get(0),
    )
    .map_err(|e| format!("统计素材失败: {}", brief_db_error(&e)))
}

/// 统计某个采集源下的素材条数（删源前的守卫用）。
pub fn count_by_source(conn: &rusqlite::Connection, source_id: i64) -> Result<i64, String> {
    conn.query_row(
        "SELECT COUNT(*) FROM material WHERE source_id = ?1",
        params![source_id],
        |r| r.get(0),
    )
    .map_err(|e| format!("统计源下素材失败: {}", brief_db_error(&e)))
}

/// 手动录入一条素材。
///
/// **指纹的偏离（要记在文档里）**：
/// 规格公式是 `sha256(source_id || '\x1f' || (url ?? '') || '\x1f' || title)`。
/// 手动素材 `source_id` 恒为 NULL，于是同标题的两条手动素材会算出**同一个指纹**，
/// 后录的那条会把先录的静默覆盖掉——用户以为自己存了两条，其实只剩一条。
///
/// 所以：**有 url 的**手动素材照规格公式算（url 不同则指纹不同）；
/// **没有 url 的**手动素材改用 `sha256("manual\x1f{title}\x1f{content}")`。
///
/// 偏离只发生在指纹的**计算口径**：存进 `fingerprint` 列的值与规格公式不同
/// （`url` 列仍是 NULL，数据本身没被污染），但任何按规格公式重算指纹来去重的
/// 后续功能都对不上手动素材。
///
/// 另外：带 url 的手动素材指纹是 `sha256("\x1f{url}\x1f{title}")`，
/// 与将来 `source_id` 为 NULL 的 `api` 源素材**共用同一命名空间**——
/// 两者撞上时，手动录入会把那条 api 素材的打分与正文覆盖掉。
/// S2 只产 RSS（`source_id` 恒为 `Some`），撞不上；引入 api 源时必须重新设计指纹口径。
///
/// 分类：用户指定就用用户指定的，没指定就按关键词自动分类。
pub fn add_manual(
    pool: &DbPool,
    ip_id: i64,
    title: &str,
    content: Option<&str>,
    url: Option<&str>,
    category: Option<&str>,
) -> Result<Material, String> {
    if title.trim().is_empty() {
        return Err("素材标题不能为空".to_string());
    }
    let title = title.trim().to_string();
    let content = content.map(str::trim).filter(|s| !s.is_empty());
    let url = url.map(str::trim).filter(|s| !s.is_empty());

    let fp = match url {
        Some(u) => fingerprint::compute(None, Some(u), &title),
        None => fingerprint::sha256_hex(&format!("manual\x1f{title}\x1f{}", content.unwrap_or(""))),
    };

    let category = category
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            classify::classify(
                classify::PlainText(&title),
                classify::PlainText(content.unwrap_or("")),
            )
            .to_string()
        });

    let m = Material {
        id: 0,
        ip_id,
        source: "manual".to_string(),
        source_id: None,
        url: url.map(str::to_string),
        title,
        summary: None,
        content: content.map(str::to_string),
        category: Some(category),
        // 手动录入**不打分**：hot_score 留 None（「未打分」），不是 0。
        hot_score: None,
        used_count: 0,
        fingerprint: Some(fp),
        published_at: None,
        created_at: None,
    };

    let conn = conn(pool)?;
    let (stored, _inserted) = upsert(&conn, &m)?;
    Ok(stored)
}

/// 行 → 实体。
///
/// **按列名取值**而不是按下标：列序一变就全错位，而错位读出来的
/// 是另一个同类型字段的值，不报错、测试也可能照样绿。
fn row_to_material(row: &rusqlite::Row<'_>) -> rusqlite::Result<Material> {
    Ok(Material {
        id: row.get("id")?,
        ip_id: row.get("ip_id")?,
        source: row.get("source")?,
        source_id: row.get("source_id")?,
        url: row.get("url")?,
        title: row.get("title")?,
        summary: row.get("summary")?,
        content: row.get("content")?,
        category: row.get("category")?,
        hot_score: row.get("hot_score")?,
        used_count: row.get("used_count")?,
        fingerprint: row.get("fingerprint")?,
        published_at: row.get("published_at")?,
        created_at: row.get("created_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 建一个空库 + 连接池。
    ///
    /// **必须先插一行 `source_config`**：`material.source_id` 有外键指向
    /// `source_config(id)`，而 `infra/db.rs` 给**每条连接**都开了
    /// `PRAGMA foreign_keys = ON`——引用一个不存在的 source_id 会直接报
    /// "FOREIGN KEY constraint failed"，所有写素材的测试都会挂。
    ///
    /// 这个库是刚建的，`source_config` 是空的，所以插入的这行 id 必然是 1，
    /// 与 `rss_material` 里用的 `source_id: Some(1)` 对得上。
    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        let c = conn(&pool).expect("取连接");
        c.execute(
            "INSERT INTO source_config (kind, name, url) VALUES ('rss', '测试源', 'https://a.com/feed')",
            [],
        )
        .expect("插入采集源");
        assert_eq!(c.last_insert_rowid(), 1, "source_config 的首行 id 应为 1");
        (dir, pool)
    }

    /// 建一个 ip_profile，返回它的 id。
    fn seed_ip(conn: &rusqlite::Connection) -> i64 {
        conn.execute(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设')",
            [],
        )
        .expect("插入人设");
        conn.last_insert_rowid()
    }

    fn rss_material(ip_id: i64, title: &str, score: f64) -> Material {
        Material {
            id: 0,
            ip_id,
            source: "rss".into(),
            source_id: Some(1),
            url: Some("https://a.com/p".into()),
            title: title.into(),
            summary: Some("摘要".into()),
            content: None,
            category: Some("干货素材".into()),
            hot_score: Some(score),
            used_count: 0,
            fingerprint: Some(fingerprint::compute(Some(1), Some("https://a.com/p"), title)),
            published_at: Some("2026-12-01 10:00:00".into()),
            created_at: None,
        }
    }

    /// 同一 (ip_id, fingerprint) 重复写入 → 只更新，不新增行。
    ///
    /// 这是 S2 的核心验收点之一。
    #[test]
    fn upsert_same_fingerprint_updates_instead_of_inserting() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);

        let m = rss_material(ip_id, "标题", 1.5);
        let (first, inserted) = upsert(&conn, &m).expect("首次写入");
        assert!(inserted, "首次应新增");

        let mut m2 = m.clone();
        m2.summary = Some("更新后的摘要".into());
        m2.hot_score = Some(2.5);
        let (second, inserted2) = upsert(&conn, &m2).expect("二次写入");
        assert!(!inserted2, "同指纹二次写入应是更新");
        assert_eq!(first.id, second.id, "应是同一行");
        assert_eq!(second.summary.as_deref(), Some("更新后的摘要"));
        assert_eq!(second.hot_score, Some(2.5));
        assert_eq!(count(&conn, ip_id).unwrap(), 1, "行数不应增加");
    }

    /// 「新增 / 更新」的标志位不能被**别的表**的 rowid 干扰。
    ///
    /// `last_insert_rowid()` 是**连接级**的：`seed_ip` 刚往 `ip_profile`
    /// 插了一行（rowid = 1），紧接着往 `material` 插第一行，
    /// 它的 rowid **也是 1**（每张表各有自己的 rowid 空间）。
    /// 拿 `last_insert_rowid()` 前后比较，这次**新增**会被误判成「更新」。
    ///
    /// 这条测试把那个坑钉死：先给别的表插一行，再写素材，
    /// 标志位必须仍然是「新增」。
    #[test]
    fn insert_flag_survives_an_insert_into_another_table() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        // 这一句已经把 last_insert_rowid 推到 1（ip_profile 的 rowid）。
        let ip_id = seed_ip(&conn);
        let (_stored, inserted) = upsert(&conn, &rss_material(ip_id, "标题", 1.0)).expect("首次写入");
        assert!(
            inserted,
            "首次写入应判定为新增（不能被 ip_profile 的 rowid 干扰）"
        );
    }

    /// 采集器更新素材时**不能**动 `used_count`——那是 S3 的消费计数。
    #[test]
    fn upsert_does_not_touch_used_count() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let m = rss_material(ip_id, "标题", 1.0);
        upsert(&conn, &m).expect("写入");
        conn.execute(
            "UPDATE material SET used_count = 7 WHERE ip_id = ?1",
            params![ip_id],
        )
        .expect("改计数");
        upsert(&conn, &m).expect("再次写入");
        let n: i64 = conn
            .query_row(
                "SELECT used_count FROM material WHERE ip_id = ?1",
                params![ip_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 7, "采集器不得重置 used_count");
    }

    /// 不同人设的同 fingerprint 可以共存——不同人设可以复用同一个 RSS 源。
    #[test]
    fn same_fingerprint_across_ips_is_allowed() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip1 = seed_ip(&conn);
        conn.execute(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试2', '技术', '人设2')",
            [],
        )
        .expect("插入人设2");
        let ip2 = conn.last_insert_rowid();

        upsert(&conn, &rss_material(ip1, "标题", 1.0)).expect("写入人设1");
        upsert(&conn, &rss_material(ip2, "标题", 1.0)).expect("写入人设2");
        assert_eq!(count(&conn, ip1).unwrap(), 1);
        assert_eq!(count(&conn, ip2).unwrap(), 1);
    }

    /// 列表按热度降序，未打分的排最后。
    #[test]
    fn list_orders_by_hot_score_desc_with_nulls_last() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);

        let mut low = rss_material(ip_id, "低分", 0.5);
        low.fingerprint = Some("fp-low".into());
        let mut high = rss_material(ip_id, "高分", 9.0);
        high.fingerprint = Some("fp-high".into());
        let mut none = rss_material(ip_id, "未打分", 0.0);
        none.fingerprint = Some("fp-none".into());
        none.hot_score = None;

        upsert(&conn, &low).expect("写入低分");
        upsert(&conn, &high).expect("写入高分");
        upsert(&conn, &none).expect("写入未打分");

        let rows = list(&pool, ip_id, None, None).expect("列出");
        let titles: Vec<&str> = rows.iter().map(|m| m.title.as_str()).collect();
        assert_eq!(titles, vec!["高分", "低分", "未打分"]);

        // 光看顺序不够：「未打分」若被写成 0.0，顺序仍然是「高分、低分、未打分」，
        // 断言照样绿。所以还要查库确认这一行的值**真的是 NULL**。
        let stored: Option<f64> = conn
            .query_row(
                "SELECT hot_score FROM material WHERE title = '未打分'",
                [],
                |r| r.get(0),
            )
            .expect("读未打分的分数");
        assert!(
            stored.is_none(),
            "未打分的素材在库里必须存成 NULL，实际: {stored:?}"
        );
    }

    /// 未打分的素材在**库里**必须存成 NULL，不是 0.0。
    ///
    /// `material.hot_score` 的默认值是 `0`——省略这一列的 INSERT 会存成 0.0，
    /// 读回来变成「打了 0 分」。「未打分」与「0 分」在业务上完全不同，
    /// 所以 `upsert` 必须**显式列出**该列。
    #[test]
    fn upsert_keeps_unscored_hot_score_as_null() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let mut m = rss_material(ip_id, "标题", 1.0);
        m.fingerprint = Some("fp-null".into());
        m.hot_score = None;

        let (stored, _) = upsert(&conn, &m).expect("写入");
        assert_eq!(stored.hot_score, None, "读回来应是「未打分」");

        let raw: Option<f64> = conn
            .query_row(
                "SELECT hot_score FROM material WHERE fingerprint = 'fp-null'",
                [],
                |r| r.get(0),
            )
            .expect("读库里的值");
        assert!(raw.is_none(), "库里必须存成 NULL，实际: {raw:?}");
    }

    #[test]
    fn list_filters_by_category() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let mut a = rss_material(ip_id, "甲", 1.0);
        a.fingerprint = Some("fp-a".into());
        a.category = Some("热点选题".into());
        let mut b = rss_material(ip_id, "乙", 1.0);
        b.fingerprint = Some("fp-b".into());
        b.category = Some("避雷内容".into());
        upsert(&conn, &a).expect("写入甲");
        upsert(&conn, &b).expect("写入乙");

        let rows = list(&pool, ip_id, Some("避雷内容"), None).expect("列出");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "乙");
    }

    /// limit 超出上限要被夹住——前端传多大都不能把整库拉出来。
    #[test]
    fn list_clamps_limit() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let mut m = rss_material(ip_id, "标题", 1.0);
        m.fingerprint = Some("fp-1".into());
        upsert(&conn, &m).expect("写入");
        assert_eq!(list(&pool, ip_id, None, Some(0)).unwrap().len(), 1, "limit=0 应夹到 1");
        assert_eq!(
            list(&pool, ip_id, None, Some(999_999)).unwrap().len(),
            1,
            "超大 limit 不应报错"
        );
    }

    /// `effective_limit` 这张表必须钉死——
    /// 夹取逻辑一旦被改写，SQL 层只看得见「返回了几行」，很难发现。
    #[test]
    fn effective_limit_clamps_into_range() {
        assert_eq!(effective_limit(None), DEFAULT_LIMIT);
        assert_eq!(effective_limit(Some(0)), 1, "limit=0 必须夹到 1");
        assert_eq!(effective_limit(Some(-5)), 1, "负数必须夹到 1");
        assert_eq!(effective_limit(Some(1000)), 1000);
        assert_eq!(effective_limit(Some(1001)), MAX_LIMIT, "超上限必须夹到 1000");
        assert_eq!(effective_limit(Some(999_999)), MAX_LIMIT);
    }

    /// DB 层确实应用了夹取：`limit=0` 必须只回 **1 行**，不是 0 行、也不是全部行。
    ///
    /// 造 2 行数据是必要的：库里只有 1 行时，「夹到 1」和「夹到 2」返回的行数一样，
    /// 区分不出来。
    #[test]
    fn list_limit_zero_returns_exactly_one_of_two_rows() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let mut a = rss_material(ip_id, "甲", 1.0);
        a.fingerprint = Some("fp-lim-a".into());
        let mut b = rss_material(ip_id, "乙", 2.0);
        b.fingerprint = Some("fp-lim-b".into());
        upsert(&conn, &a).expect("写入甲");
        upsert(&conn, &b).expect("写入乙");
        assert_eq!(count(&conn, ip_id).unwrap(), 2, "库里应有 2 行");

        let rows = list(&pool, ip_id, None, Some(0)).expect("列出");
        assert_eq!(rows.len(), 1, "limit=0 必须被夹到 1，只回一行");
    }

    /// 素材没有指纹就必须拒绝入库，且**失败不落库**。
    ///
    /// 指纹是去重键：`material` 上有 `UNIQUE(ip_id, fingerprint)` 索引，
    /// 没有指纹的行一旦插进去，任何按指纹去重的后续逻辑都会漏掉它。
    #[test]
    fn upsert_rejects_a_material_without_fingerprint() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let mut m = rss_material(ip_id, "标题", 1.0);
        m.fingerprint = None;

        let err = upsert(&conn, &m).expect_err("没有指纹的素材应被拒绝");
        assert!(err.contains("指纹"), "错误信息应指出指纹缺失，实际: {err}");
        assert_eq!(count(&conn, ip_id).unwrap(), 0, "被拒绝的素材不应留在库里");
    }

    /// 列表必须按人设隔离：不同人设的素材不能混在一起返回。
    ///
    /// 两个 `ip_profile` 行都要**真实插入**——`material.ip_id` 有外键指向
    /// `ip_profile(id)`，不插父行素材根本写不进去。
    #[test]
    fn list_only_returns_materials_of_the_given_ip() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip1 = seed_ip(&conn);
        conn.execute(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试2', '技术', '人设2')",
            [],
        )
        .expect("插入人设2");
        let ip2 = conn.last_insert_rowid();

        let mut a = rss_material(ip1, "人设一的素材", 1.0);
        a.fingerprint = Some("fp-of-ip1".into());
        let mut b = rss_material(ip2, "人设二的素材", 2.0);
        b.fingerprint = Some("fp-of-ip2".into());
        upsert(&conn, &a).expect("写入人设一");
        upsert(&conn, &b).expect("写入人设二");

        let rows = list(&pool, ip1, None, None).expect("列出");
        assert_eq!(rows.len(), 1, "只应返回指定人设的素材");
        assert_eq!(rows[0].title, "人设一的素材");
        assert_eq!(rows[0].ip_id, ip1);
    }

    /// 同指纹二次写入**不能**改掉 `title` / `url` / `source`。
    ///
    /// 这三列不在 `DO UPDATE` 的 SET 子句里，是有意为之：它们是素材的**身份标识**，
    /// 同一个指纹只应代表同一条素材。采集器每轮带来的标题/url 与首轮一致，
    /// 改它们只会把「同一素材的两次观测」变成「两个不同的东西共用一个指纹」。
    #[test]
    fn upsert_does_not_overwrite_title_url_or_source() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let m = rss_material(ip_id, "第一次的标题", 1.0);
        let (first, _) = upsert(&conn, &m).expect("首次写入");

        let mut m2 = m.clone();
        m2.title = "第二次的标题".into();
        m2.url = Some("https://b.com/other".into());
        m2.source = "manual".into();
        let (second, _) = upsert(&conn, &m2).expect("二次写入");

        assert_eq!(first.id, second.id, "同指纹应是同一行");
        assert_eq!(second.title, "第一次的标题", "title 不该被覆盖");
        assert_eq!(second.url.as_deref(), Some("https://a.com/p"), "url 不该被覆盖");
        assert_eq!(second.source, "rss", "source 不该被覆盖");
    }

    /// 重复录入同一个手动素材、这次没填正文时，**第一次的正文必须还在**。
    ///
    /// 指纹是 `sha256("\x1f{url}\x1f{title}")`——同 url 同标题必然同指纹，
    /// 于是第二次走 `DO UPDATE` 分支。若 SET 子句直接写 `excluded.content`，
    /// 用户没填的正文（NULL）会把已存的正文**静默清空**：用户存了两条内容不同的素材，
    /// 库里只剩一条空壳。`COALESCE(excluded.content, content)` 修掉了这个。
    #[test]
    fn re_adding_the_same_manual_material_keeps_existing_content() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);

        let first = add_manual(
            &pool,
            ip_id,
            "同一个标题",
            Some("重要正文"),
            Some("https://a.com/p"),
            None,
        )
        .expect("首次录入");
        let second = add_manual(&pool, ip_id, "同一个标题", None, Some("https://a.com/p"), None)
            .expect("二次录入");

        assert_eq!(first.id, second.id, "同 url 同标题应是同一行");
        assert_eq!(
            second.content.as_deref(),
            Some("重要正文"),
            "第二次没填正文不应把已存的正文清空"
        );
        assert_eq!(count(&conn, ip_id).unwrap(), 1, "行数不应增加");
    }

    /// **空标题必须被拒绝**——且错误文案是中文。
    ///
    /// 这是**防御性代码**：生产路径上 `parse_feed` 会把没标题的条目兜底成
    /// `"(无标题)"`，`add_manual` 另有自己的守卫，所以这条平时**走不到**。
    /// 但它是**最后一道闸**——哪天兜底逻辑被改坏，库里就会多出一堆
    /// 标题为空白的素材，而列表、导出、选题全都拿它们没办法。
    ///
    /// **守的是 `upsert` 里的 `if m.title.trim().is_empty()`**：
    /// 把它删掉，本用例立刻变红（素材会被写进库里）。
    #[test]
    fn upsert_rejects_an_empty_title() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let mut m = rss_material(ip_id, "标题", 1.0);
        m.title = "   ".into();
        m.fingerprint = Some("fp-empty-title".into());

        let err = upsert(&conn, &m).expect_err("空标题应被拒绝");
        assert!(err.contains("标题"), "应说明标题有问题，实际: {err}");
        assert!(
            !err.contains("constraint") && !err.contains("NOT NULL"),
            "不该漏出 SQLite 的英文原文，实际: {err}"
        );
        assert_eq!(count(&conn, ip_id).unwrap(), 0, "被拒绝的素材不应留在库里");
    }

    /// 手动录入：标题空要报错，且失败不落库。
    #[test]
    fn add_manual_rejects_empty_title() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let err = add_manual(&pool, ip_id, "   ", Some("内容"), None, None).unwrap_err();
        assert!(err.contains("标题"), "实际: {err}");
        assert_eq!(count(&conn, ip_id).unwrap(), 0);
    }

    /// 手动素材**不打分**——hot_score 读回来是 None（未打分），不是 0。
    #[test]
    fn add_manual_leaves_hot_score_unscored() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let m = add_manual(&pool, ip_id, "标题", Some("内容"), None, None).expect("录入");
        assert_eq!(m.hot_score, None, "手动录入不应打分");
        assert_eq!(m.source, "manual");
        assert_eq!(m.source_id, None);
    }

    /// 同标题、不同内容的两条手动素材必须**都留下**。
    ///
    /// 这条守的是「无 url 的手动素材改用 content 参与指纹」那个偏离。
    /// 若照搬规格公式（source_id=NULL、url=NULL），两条会撞成同一个指纹，
    /// 后一条把前一条覆盖掉——用户存了两条只剩一条。
    #[test]
    fn manual_materials_without_url_do_not_overwrite_each_other() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        add_manual(&pool, ip_id, "同一个标题", Some("内容一"), None, None).expect("录入一");
        add_manual(&pool, ip_id, "同一个标题", Some("内容二"), None, None).expect("录入二");
        assert_eq!(
            count(&conn, ip_id).unwrap(),
            2,
            "同标题不同内容的手动素材不应互相覆盖"
        );
    }

    /// 手动素材自动分类。
    #[test]
    fn add_manual_classifies_when_no_category_given() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let m = add_manual(&pool, ip_id, "千万别买这款", None, None, None).expect("录入");
        assert_eq!(m.category.as_deref(), Some("避雷内容"));
    }

    /// 用户指定的分类优先于自动分类。
    #[test]
    fn add_manual_respects_explicit_category() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let m = add_manual(&pool, ip_id, "千万别买这款", None, None, Some("干货素材")).expect("录入");
        assert_eq!(m.category.as_deref(), Some("干货素材"));
    }

    /// 插入不列 created_at——时间戳由数据库默认值填。
    #[test]
    fn created_at_is_filled_by_database() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let (m, _) = upsert(&conn, &rss_material(ip_id, "标题", 1.0)).expect("写入");
        let s = m.created_at.expect("created_at 应有值");
        assert_eq!(s.len(), 19, "格式应为 YYYY-MM-DD HH:MM:SS，实际: {s}");
    }

    /// 并发写不能把连接池耗尽。
    ///
    /// **主线程必须先把连接还回池**再起线程：连接池的 `max_size` 是 8，
    /// 主线程占着 1 条、8 个子线程各要 1 条 → 9 条 > 8，
    /// 第 8 个子线程会干等 `connection_timeout`（5 秒）然后**超时失败**——
    /// 测试挂在 `expect("取连接")` 上，报错信息是「timed out waiting for connection」，
    /// 跟「并发写」本身没关系，极难定位。
    #[test]
    fn concurrent_upserts_do_not_exhaust_the_pool() {
        let (_dir, pool) = temp_pool();
        let pool = std::sync::Arc::new(pool);
        // 局部变量**不能叫 `conn`**：它会遮蔽 `infra::db::conn` 这个函数，
        // 后面线程里的 `conn(&pool)` 就会变成「拿连接变量当函数调用」，
        // 编译不过。改叫 `c`。
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        // 把连接还回池，腾出全部 8 条槽位给子线程。
        drop(c);
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let pool = pool.clone();
                std::thread::spawn(move || {
                    let c = conn(&pool).expect("取连接");
                    let mut m = rss_material(ip_id, &format!("标题{i}"), 1.0);
                    m.fingerprint = Some(format!("fp-{i}"));
                    upsert(&c, &m).expect("并发写入不应失败")
                })
            })
            .collect();
        for h in handles {
            h.join().expect("线程不应 panic");
        }
        // 重新取一条连接来统计。
        let c = conn(&pool).expect("取连接");
        assert_eq!(count(&c, ip_id).unwrap(), 8);
    }

    /// 并发写**同一条**素材：两方都必须成功，库里**只能有 1 行**。
    ///
    /// 这条守的是「写库必须用 `INSERT ... ON CONFLICT`」这条硬约束：
    /// 「先 SELECT 查重再 INSERT」在并发下会有一方撞 UNIQUE 约束而报错
    /// （TOCTOU 竞态），两方的 SELECT 都没查到、各自 INSERT。
    /// 改写成「先查后插」的实现，这两条断言会立刻红。
    ///
    /// **为什么必须稳定**：两个线程各取**各自**的连接（不是共用一条），
    /// 用 `Barrier` 对齐后再同时写。SQLite 的写事务是串行的，
    /// 后到的一方会等前一方提交（`busy_timeout` 5 秒），
    /// 然后走 `DO UPDATE` 分支——所以两边都是 `Ok`。
    /// 本机连跑 20 次稳定通过。
    #[test]
    fn concurrent_upserts_of_the_same_material_keep_exactly_one_row() {
        let (_dir, pool) = temp_pool();
        let pool = std::sync::Arc::new(pool);
        // 先把主线程占着的连接还回池，腾出槽位给子线程。
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        drop(c);

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let pool = pool.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let c = conn(&pool).expect("取连接");
                    // 两边都拿到连接后再一起动手，最大化撞车的概率。
                    barrier.wait();
                    upsert(&c, &rss_material(ip_id, "同一条素材", 1.0)).expect("并发写入不应失败")
                })
            })
            .collect();
        for h in handles {
            h.join().expect("线程不应 panic");
        }

        let c = conn(&pool).expect("取连接");
        assert_eq!(
            count(&c, ip_id).unwrap(),
            1,
            "并发写同一条素材，库里只能有 1 行"
        );
    }
}
```

- [ ] **Step 2: 注册模块**

`src-tauri/src/domain/mod.rs` 改成：

```rust
pub mod classify;
pub mod fingerprint;
pub mod ip_profile;
pub mod material;
pub mod prompt;
pub mod score;
```

- [ ] **Step 3: 跑测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml domain::material
```

Expected: PASS（21 条）

> **必须先注册再跑测试**：没在 `mod.rs` 里 `pub mod` 声明的 `.rs` 文件
> **根本不会被 rustc 编译**，测试命令会匹配到 **0 条测试**、打印 `ok`——
> **静默空跑**，看着像通过，其实什么都没测。
> 认这条：**输出里的 passed 条数必须等于预期数**，不是「命令退出码为 0」。

- [ ] **Step 4: 跑全量测试**

```bash
cargo test --manifest-path src-tauri/Cargo.toml
```

Expected: 全绿（基线 134 + 本任务 21 = **155 条**）

- [ ] **Step 5: 提交**

```bash
git add src-tauri/src/domain/material.rs src-tauri/src/domain/mod.rs
git commit -m "feat(domain): 素材列表/upsert/手动录入，upsert 走 ON CONFLICT"
```

---

## Task 5: `domain/source_config.rs` + `domain/task_run.rs`

**Files:**
- Create: `src-tauri/src/domain/source_config.rs`
- Create: `src-tauri/src/domain/task_run.rs`
- Modify: `src-tauri/src/domain/mod.rs`
- Modify: `src-tauri/src/models.rs`（`TaskRun` 的 `started_at` / `ended_at` 文档注释）

> **`models.rs` 的注释必须与 schema 对齐**：`001_init.sql` 里
> `task_run.started_at` 有 `DEFAULT (datetime('now','localtime'))`，
> `task_run.ended_at` **没有** DEFAULT（它由 `finish` 显式写入）。
> 注释里把 `ended_at` 说成「由数据库默认值填充」是错的，
> 而 `started_at` 又要显式写 NULL——两者不能混为一谈：
> **一般规则**是「有 DB 默认值的列，插入时不要显式写」，
> **`started_at` 是例外**（排队中的任务要显式写 NULL，
> 否则 DEFAULT 会在 INSERT 的瞬间填上时间）。

- [ ] **Step 1: 写 `domain/source_config.rs`**

创建 `src-tauri/src/domain/source_config.rs`：

```rust
use crate::domain::score::{MAX_WEIGHT, MIN_WEIGHT};
use crate::infra::db::{brief_db_error, conn, DbConn, DbPool};
use crate::models::{SourceConfig, SourceConfigInput};
use rusqlite::params;

const COLUMNS: &str = "id, kind, name, url, category, weight, enabled, created_at";

/// S2 只开放 RSS 源。
///
/// `comment_page`（评论页源）在 S6 才开放——那时的采集器是另一套逻辑
/// （抓评论而不是抓条目），放在 S2 只会让用户建了一个采不出东西的源。
pub const KIND_RSS: &str = "rss";

/// 源名称长度上限。
const MAX_NAME_LEN: usize = 50;

/// 校验一个采集源。错误文案直接可展示给用户。
pub fn validate(src: &SourceConfig) -> Result<(), String> {
    let name = src.name.trim();
    if name.is_empty() {
        return Err("采集源名称不能为空".to_string());
    }
    if name.chars().count() > MAX_NAME_LEN {
        return Err(format!(
            "采集源名称太长了（{} 字），上限 {MAX_NAME_LEN} 字",
            name.chars().count()
        ));
    }
    if src.kind.trim() != KIND_RSS {
        return Err(format!(
            "当前只支持 RSS 源（kind = {KIND_RSS}），评论页源将在后续版本开放"
        ));
    }
    let url = src.url.trim();
    // **空地址与「非空但格式错」是两种错，提示要分开说**：
    // - 空 → 「采集源地址不能为空」：用户知道要填，但没填。
    // - 非空但格式错 → 「必须以 http:// 或 https:// 开头」：用户填了，
    //   但填的格式不对，照着这句就知道该改成什么样。
    //
    // 两条都在，顺序也**不能对调**：空地址若落进下面那条，
    // 用户看到的是「必须以 http:// 或 https:// 开头」——
    // 对一个**根本没填**的字段说「格式不对」，是在说一件不成立的事。
    // 顺序由 `empty_url_is_rejected_with_the_cannot_be_empty_message` 钉住。
    if url.is_empty() {
        return Err("采集源地址不能为空".to_string());
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("采集源地址必须以 http:// 或 https:// 开头".to_string());
    }
    // NaN 权重必须在这里挡掉：`clamp` 挡不住 NaN（NaN 与任何数的比较都是 false），
    // 而 NaN 写进 SQLite 的 REAL 列会变成 **NULL**——`weight` 是可空列，
    // 于是下一次 `row.get::<f64>("weight")` 读回 NULL 会直接报错，
    // 一条坏数据能把整个采集源列表拖垮。`score::hot_score` 也单独挡了 NaN，两处一致。
    if src.weight.is_nan() {
        return Err("采集源权重必须是数字".to_string());
    }
    Ok(())
}

/// 列出全部采集源，按 id 升序。
pub fn list(pool: &DbPool) -> Result<Vec<SourceConfig>, String> {
    let conn = conn(pool)?;
    let sql = format!("SELECT {COLUMNS} FROM source_config ORDER BY id");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备采集源查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map([], row_to_source)
        .map_err(|e| format!("查询采集源失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取采集源出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 列出**启用状态**的 RSS 源。
///
/// **生产代码里没有调用方——这是留给 S3 的公开 API，别当成死代码删掉。**
///
/// S2 的采集器走的是**另一条路**：`list`（取**全部**源）+ **逐源复查
/// `enabled`**——用户在采集过程中把某个源停用，能**立刻生效**，
/// 不必等下一轮（见 `domain/collector.rs` 里逐源 `get` 的那一步）。
/// 这条函数是「一次性取出全部启用源」的简化版，S3 做调度时正好用得上。
pub fn list_enabled_rss(conn: &DbConn) -> Result<Vec<SourceConfig>, String> {
    let sql = format!(
        "SELECT {COLUMNS} FROM source_config WHERE enabled = 1 AND kind = ?1 ORDER BY id"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备采集源查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![KIND_RSS], row_to_source)
        .map_err(|e| format!("查询采集源失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取采集源出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 新建或更新采集源，返回**落库后**的那份。
///
/// `id == 0` 表示新建；`id > 0` 表示更新。
/// 权重被夹到 `[0.1, 3.0]`——用户可能填 0 或 100。
///
/// **注意**：`source_config` 表**没有** `updated_at` 列，
/// 所以 UPDATE 里不能写 `updated_at`（会报 "no such column"）。
///
/// **生产代码里没有调用方——这是留给 S3 的公开 API，别当成死代码删掉。**
/// S2 的 IPC 走的是 `save_input`（**部分更新**——没传的字段沿用旧值）；
/// 这条是**全量覆盖**版本，S3 做调度/批量导入时用得上。
pub fn save(pool: &DbPool, src: &SourceConfig) -> Result<SourceConfig, String> {
    validate(src)?;
    // 负 id 既不是「新建」（0）也不是「更新」（>0），落到 else 分支会静默新建一条。
    if src.id < 0 {
        return Err("采集源 id 非法".to_string());
    }
    write_source(pool, src)
}

/// 保存采集源：**缺哪个字段就不改哪个字段**。
///
/// 与 `save`（全量覆盖）的区别：
/// - `save` 收的是**完整实体**——每个字段都会被写进去。
/// - `save_input` 收的是**前端发来的形状**——它可能只带 `id` + `name`。
///   这时 `enabled` / `weight` / `category` / `kind` / `url`
///   **沿用库里原来的值**，而不是被默认值覆盖。
///
/// **新建**（`id == 0`）：缺的字段才用默认值——
/// `kind` 用 `rss`、`weight` 用 `1.0`、`enabled` 用 `true`。
///
/// **更新**（`id > 0`）：先读出库里那一行，逐字段用输入覆盖。
///
/// **`id` 没传 → 报错**：分不清是「新建」还是「更新」。
/// 以前这里会静默新建一条——用户以为在编辑，系统给他**复制**了一个源。
///
/// **落库走 `write_source`（新建）/ `write_source_on`（更新）**——
/// `save`（全量）与 `save_input`（部分更新）最终都落进 `write_source_on`，
/// 差别只在「怎么把字段凑齐」。
/// 若这里调 `save`、而 `save` 又转调 `save_input`，就成了**互相递归**。
///
/// **更新的读-改-写在同一个事务里**（`IMMEDIATE`）：
/// 分成两条连接时，中间有一个窗口——别人在这期间改了同一行，
/// 我们会把他的改动**用旧值覆盖回去**（丢更新）。
pub fn save_input(pool: &DbPool, input: &SourceConfigInput) -> Result<SourceConfig, String> {
    let id = input
        .id
        .ok_or_else(|| "缺少采集源 id，无法确定是新建还是更新".to_string())?;
    if id < 0 {
        return Err("采集源 id 非法".to_string());
    }
    if id == 0 {
        // 新建：缺的字段才用默认值。
        let src = SourceConfig {
            id: 0,
            kind: input.kind.clone().unwrap_or_else(|| KIND_RSS.to_string()),
            name: input.name.clone().unwrap_or_default(),
            url: input.url.clone().unwrap_or_default(),
            category: input.category.clone().flatten(),
            weight: input.weight.unwrap_or(1.0),
            enabled: input.enabled.unwrap_or(true),
            created_at: None,
        };
        // **校验照旧**：合并出来的实体也要过 `validate`——
        // 「名字为空」「权重是 NaN」不能因为走的是部分更新路径就被放过去。
        validate(&src)?;
        return write_source(pool, &src);
    }

    // **更新：读-改-写放在同一个事务里**——
    // 读与写分成两条连接时，中间有一个窗口：
    // 别人在这期间改了同一行，我们会把他的改动**用旧值覆盖回去**（丢更新）。
    //
    // **用 IMMEDIATE**：一上来就拿写锁，避免「先读快照、后升级写锁」
    // 撞上别的写者时冒出 `SQLITE_BUSY_SNAPSHOT`（那种错误 `busy_timeout` 等不来）。
    let mut c = conn(pool)?;
    let tx = c
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("更新采集源失败: {}", brief_db_error(&e)))?;
    // 先把库里那一行读出来，**缺的字段沿用旧值**。
    let current = match get_with(&tx, id) {
        Ok(cur) => cur,
        Err(msg) if msg.contains("不存在") => {
            return Err("采集源不存在，可能已被删除".to_string());
        }
        Err(msg) => return Err(msg),
    };
    let src = SourceConfig {
        id,
        kind: input.kind.clone().unwrap_or(current.kind),
        name: input.name.clone().unwrap_or(current.name),
        url: input.url.clone().unwrap_or(current.url),
        // `category` 是两层：外层 `None` = 没传（沿用旧值），
        // `Some(None)` = 显式清空，`Some(Some(v))` = 设成 v。
        category: match &input.category {
            Some(v) => v.clone(),
            None => current.category,
        },
        weight: input.weight.unwrap_or(current.weight),
        enabled: input.enabled.unwrap_or(current.enabled),
        created_at: current.created_at,
    };
    validate(&src)?;
    let saved = write_source_on(&tx, &src)?;
    tx.commit()
        .map_err(|e| format!("更新采集源失败: {}", brief_db_error(&e)))?;
    Ok(saved)
}

/// 落库那一步：把一份**已经凑齐**的实体写进去（**复用传入的连接**）。
///
/// **私有**：`save`（全量）与 `save_input`（部分更新）共用它——
/// 两者的差别只在「怎么把字段凑齐」，落库这一步是同一件事。
///
/// **为什么要收连接而不是自己取**：部分更新路径的「读-改-写」必须
/// 在**同一个事务**里，所以落库这一步得能用调用方给的那条连接。
fn write_source_on(conn: &rusqlite::Connection, src: &SourceConfig) -> Result<SourceConfig, String> {
    let weight = src.weight.clamp(MIN_WEIGHT, MAX_WEIGHT);
    // 与 ip_profile 的 `opt()` 同口径：去首尾空白，全空当「没填」。
    let category = src
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let id = if src.id > 0 {
        let n = conn
            .execute(
                "UPDATE source_config SET kind = ?1, name = ?2, url = ?3, category = ?4,
                 weight = ?5, enabled = ?6 WHERE id = ?7",
                params![
                    src.kind.trim(),
                    src.name.trim(),
                    src.url.trim(),
                    category,
                    weight,
                    src.enabled,
                    src.id,
                ],
            )
            .map_err(|e| format!("更新采集源失败: {}", brief_db_error(&e)))?;
        if n == 0 {
            return Err("采集源不存在，可能已被删除".to_string());
        }
        src.id
    } else {
        conn.execute(
            "INSERT INTO source_config (kind, name, url, category, weight, enabled)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                src.kind.trim(),
                src.name.trim(),
                src.url.trim(),
                category,
                weight,
                src.enabled,
            ],
        )
        .map_err(|e| format!("新建采集源失败: {}", brief_db_error(&e)))?;
        conn.last_insert_rowid()
    };
    get_with(conn, id)
}

/// 落库那一步（自己取连接）。
fn write_source(pool: &DbPool, src: &SourceConfig) -> Result<SourceConfig, String> {
    let conn = conn(pool)?;
    write_source_on(&conn, src)
}

/// 读取单个采集源。
///
/// 采集器在**处理每个源之前**会重新读一次它的状态——
/// 这样用户在采集过程中把某个源停用，就能立刻生效，不必等下一轮。
pub fn get(pool: &DbPool, id: i64) -> Result<SourceConfig, String> {
    let conn = conn(pool)?;
    get_with(&conn, id)
}

/// 读取单个采集源（复用传入的连接）。
///
/// **数据库错误要带「动作」前缀**：
/// `brief_db_error` 返回的只是「原因」（"数据库操作失败"、"记录不存在"…），
/// 光有原因没有主语（「数据库操作失败」），用户看不懂是谁失败了。
/// 所以这里统一拼成「读取采集源失败: {原因}」。
///
/// 调用方（采集器）还会再加一层上下文，拼成「{源名}：读取源状态失败——{原因}」，
/// 两层不冲突：一层说**动作**，一层说**是哪个源**。
fn get_with(conn: &rusqlite::Connection, id: i64) -> Result<SourceConfig, String> {
    let sql = format!("SELECT {COLUMNS} FROM source_config WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备采集源查询失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_source)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "采集源不存在".to_string(),
            other => format!("读取采集源失败: {}", brief_db_error(&other)),
        })?;
    Ok(row)
}

/// 删除采集源。
///
/// 源下还有素材时**拒绝删除**——`material.source_id` 外键指着它，
/// 硬删会撞外键约束，报出来的是一句看不懂的 SQL 错误。
/// 想停用一个源，应该把它 `enabled` 置 0。
pub fn delete(pool: &DbPool, id: i64) -> Result<(), String> {
    let conn = conn(pool)?;
    let n = crate::domain::material::count_by_source(&conn, id)?;
    if n > 0 {
        return Err(format!(
            "该采集源下还有 {n} 条素材，请把它停用（enabled = 0）而不是删除"
        ));
    }
    let affected = conn
        .execute("DELETE FROM source_config WHERE id = ?1", params![id])
        .map_err(|e| {
            // 竞态窗口：查完之后、删之前，采集器给这个源插了素材。
            // 外键是最终裁决——DELETE 必然撞约束。这时再回查条数给人话，
            // 而不是把 SQLite 原文抛给用户。
            if let rusqlite::Error::SqliteFailure(err, _) = &e
                && err.code == rusqlite::ErrorCode::ConstraintViolation
                && let Ok(m) = crate::domain::material::count_by_source(&conn, id)
                && m > 0
            {
                return format!(
                    "该采集源下还有 {m} 条素材，请把它停用（enabled = 0）而不是删除"
                );
            }
            format!("删除采集源失败: {}", brief_db_error(&e))
        })?;
    if affected == 0 {
        return Err("采集源不存在，可能已被删除".to_string());
    }
    Ok(())
}

/// 行 → 实体（按列名取值）。
fn row_to_source(row: &rusqlite::Row<'_>) -> rusqlite::Result<SourceConfig> {
    Ok(SourceConfig {
        id: row.get("id")?,
        kind: row.get("kind")?,
        name: row.get("name")?,
        url: row.get("url")?,
        category: row.get("category")?,
        // `weight` 列可空，而模型里是 f64：库里一行 NULL 就能让 row.get::<f64>
        // 整表报错。用 Option 读并回落列的默认值 1.0。
        weight: row.get::<_, Option<f64>>("weight")?.unwrap_or(1.0),
        enabled: row.get("enabled")?,
        created_at: row.get("created_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    fn source() -> SourceConfig {
        SourceConfig {
            id: 0,
            kind: "rss".into(),
            name: "阮一峰周刊".into(),
            url: "https://www.ruanyifeng.com/blog/atom.xml".into(),
            category: None,
            weight: 1.0,
            enabled: true,
            created_at: None,
        }
    }

    /// 值形如 `2026-12-10 18:22:33`（DB 的 `datetime('now','localtime')`）。
    ///
    /// 断言「非空」**不够**：代码在 INSERT 里写 `created_at = ''` 会读回
    /// `Some("")`，`is_some()` 照样成立——于是「INSERT 不列时间列」这条约定
    /// 根本没被守住。直接比对形状，才能区分「DB 填的真时间」与「代码自己写的」。
    fn is_db_datetime(s: Option<&str>) -> bool {
        let Some(v) = s else { return false };
        let b = v.as_bytes();
        b.len() == 19
            && b[4] == b'-'
            && b[7] == b'-'
            && b[10] == b' '
            && b[13] == b':'
            && b[16] == b':'
    }

    #[test]
    fn validate_rejects_bad_input() {
        let mut s = source();
        s.name = "  ".into();
        assert!(validate(&s).unwrap_err().contains("名称"));

        let mut s = source();
        s.url = "ftp://x.com/feed".into();
        assert!(validate(&s).unwrap_err().contains("http://"));

        let mut s = source();
        s.kind = "comment_page".into();
        assert!(validate(&s).unwrap_err().contains("RSS"));

        // NaN 权重必须被挡掉：`clamp` 挡不住，NaN 落库变 NULL，
        // 下次读 `weight` 就会整列表报错。
        let mut s = source();
        s.weight = f64::NAN;
        assert!(validate(&s).unwrap_err().contains("权重"));
    }

    /// **超长的名称必须被拒绝**——且错误文案是中文。
    ///
    /// 名称上限是 `MAX_NAME_LEN`（50 字）。前端不校验长度时，用户能存进去
    /// 一个几百字的源名，列表与采集汇总文案（源名进文案）都会被撑爆。
    ///
    /// **守的是 `validate` 里的「名称超长」那一支**：
    /// 把它删掉，本用例立刻变红（超长名字会被存进库里）。
    ///
    /// **边界必须一起断**：正好 50 字**要能存**——
    /// 否则「把上限写成 1 字」这种变异也会被这条用例放过。
    #[test]
    fn save_rejects_an_overlong_name() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.name = "长".repeat(MAX_NAME_LEN + 1);
        let err = save(&pool, &s).expect_err("超长名称应被拒绝");
        assert!(err.contains("太长"), "应说明名称太长，实际: {err}");
        assert!(
            !err.contains("too long") && !err.contains("constraint"),
            "不该漏出英文原文，实际: {err}"
        );
        assert!(list(&pool).expect("列出").is_empty(), "被拒的源不该落库");

        // 边界：正好到上限**必须能存**。
        let mut s = source();
        s.name = "长".repeat(MAX_NAME_LEN);
        let saved = save(&pool, &s).expect("正好到上限的名称应能存");
        assert_eq!(saved.name.chars().count(), MAX_NAME_LEN);
    }

    /// **空地址与「非空但格式错」是两种错，提示要分开说。**
    ///
    /// 空地址 → 「采集源地址**不能为空**」；
    /// 非空但格式错 → 「采集源地址**必须以 http:// 或 https:// 开头**」。
    ///
    /// 这条用例钉住**空地址那一条**：它排在 scheme 检查**前面**，
    /// 空地址必须落在这里——**不能**滑到 scheme 那条去
    /// （对一个根本没填的字段说「格式不对」，是说一件不成立的事）。
    ///
    /// 守的变异：①删掉「不能为空」这条分支 → 变红；
    /// ②把两条**顺序对调** → 也变红（错误消息会变成 scheme 那句）。
    #[test]
    fn empty_url_is_rejected_with_the_cannot_be_empty_message() {
        let (_dir, pool) = temp_pool();
        for bad in ["", "   "] {
            let mut s = source();
            s.url = bad.into();
            let err = save(&pool, &s).expect_err("空地址应被拒绝");
            assert!(
                err.contains("不能为空"),
                "空地址应提示「不能为空」，实际: {err}"
            );
            assert!(
                !err.contains("http://"),
                "空地址不该落进 scheme 那条（那说的是「格式不对」），实际: {err}"
            );
            assert!(
                !err.contains("must be") && !err.contains("constraint"),
                "不该漏出英文原文，实际: {err}"
            );
        }
        assert!(list(&pool).expect("列出").is_empty(), "被拒的源不该落库");
    }

    /// **非空但格式错的地址** → 「必须以 http:// 或 https:// 开头」。
    ///
    /// 守的变异：删掉 scheme 那条分支 → 变红。
    /// （注意这条与上面那条**必须分开写**：一条用例同时断言两种消息，
    /// 就分不清是哪一个分支在起作用。）
    #[test]
    fn a_nonempty_but_malformed_url_is_rejected_with_the_scheme_message() {
        let (_dir, pool) = temp_pool();
        for bad in ["example.com", "ftp://example.com", "www.example.com/rss"] {
            let mut s = source();
            s.url = bad.into();
            let err = save(&pool, &s).expect_err("格式错的地址应被拒绝");
            assert!(
                err.contains("必须以 http:// 或 https:// 开头"),
                "格式错的地址应提示要带 http:// 或 https://，实际: {err}"
            );
            assert!(
                !err.contains("不能为空"),
                "非空地址不该被当成空地址，实际: {err}"
            );
            assert!(
                !err.contains("must be") && !err.contains("constraint"),
                "不该漏出英文原文，实际: {err}"
            );
        }
        assert!(list(&pool).expect("列出").is_empty(), "被拒的源不该落库");
    }

    #[test]
    fn save_then_list_round_trips() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存");
        assert!(saved.id > 0);
        assert_eq!(saved.name, "阮一峰周刊");
        assert!(
            is_db_datetime(saved.created_at.as_deref()),
            "created_at 应由数据库默认值填充出真时间，实际: {:?}",
            saved.created_at
        );
        assert_eq!(list(&pool).expect("列出").len(), 1);
    }

    /// 权重要被夹到 [0.1, 3.0]。
    #[test]
    fn weight_is_clamped_on_save() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.weight = 0.0;
        let saved = save(&pool, &s).expect("保存");
        assert!((saved.weight - 0.1).abs() < 1e-9, "实际: {}", saved.weight);

        let mut s = source();
        s.weight = 100.0;
        let saved = save(&pool, &s).expect("保存");
        assert!((saved.weight - 3.0).abs() < 1e-9, "实际: {}", saved.weight);
    }

    /// 停用的源不出现在「启用列表」里。
    #[test]
    fn disabled_sources_are_excluded_from_enabled_list() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let mut s = source();
        s.enabled = false;
        save(&pool, &s).expect("保存停用源");
        assert!(list_enabled_rss(&conn).expect("列出启用源").is_empty());
    }

    /// 源下有素材时不能删——外键会挡，给个能看懂的错误。
    #[test]
    fn delete_refuses_when_materials_exist() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let saved = save(&pool, &source()).expect("保存源");
        conn.execute(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设')",
            [],
        )
        .expect("插入人设");
        conn.execute(
            "INSERT INTO material (ip_id, source, source_id, title, fingerprint)
             VALUES (1, 'rss', ?1, '标题', 'fp1')",
            params![saved.id],
        )
        .expect("插入素材");
        let err = delete(&pool, saved.id).unwrap_err();
        assert!(err.contains("素材"), "实际: {err}");
    }

    #[test]
    fn delete_removes_empty_source() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存源");
        delete(&pool, saved.id).expect("删除");
        assert!(list(&pool).expect("列出").is_empty());
    }

    #[test]
    fn delete_of_missing_source_fails() {
        let (_dir, pool) = temp_pool();
        let err = delete(&pool, 999).expect_err("删不存在的源应报错");
        assert!(err.contains("不存在"), "实际: {err}");
    }

    /// 更新不存在的 id 要报错，不能静默成功。
    #[test]
    fn update_of_missing_id_fails() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.id = 999;
        assert!(save(&pool, &s).unwrap_err().contains("不存在"));
    }

    /// 启用中的 RSS 源必须能被查出来。
    ///
    /// 光断言「停用的源不在列表里」是不够的：如果 `list_enabled_rss`
    /// 的 SQL 写错（比如把 `enabled = 1` 写成 `enabled = 0`），
    /// 它会**永远返回空**，而那条测试照样绿。
    #[test]
    fn enabled_rss_sources_are_returned() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let saved = save(&pool, &source()).expect("保存启用源");
        let rows = list_enabled_rss(&conn).expect("列出启用源");
        assert_eq!(rows.len(), 1, "启用的 RSS 源必须能被查到");
        assert_eq!(rows[0].id, saved.id);
    }

    /// 更新走 UPDATE 分支：字段改了、行数不变。
    #[test]
    fn update_changes_fields_without_adding_rows() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.name = "旧名字".into();
        let saved = save(&pool, &s).expect("保存");
        let mut upd = saved.clone();
        upd.name = "新名字".into();
        upd.weight = 2.5;
        upd.enabled = false;
        let got = save(&pool, &upd).expect("更新");
        assert_eq!(got.id, saved.id, "更新不应换 id");
        assert_eq!(got.name, "新名字");
        assert_eq!(got.weight, 2.5);
        assert!(!got.enabled);
        assert_eq!(list(&pool).expect("列出").len(), 1, "更新不应新增行");
    }

    /// 校验没过就不该写库。
    #[test]
    fn rejected_source_is_not_written() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.name = "  ".into();
        assert!(save(&pool, &s).is_err(), "空名称应被拒绝");
        assert!(list(&pool).expect("列出").is_empty(), "被拒的源不该落库");
    }

    /// 负 id 既不是「新建」（0）也不是「更新」（>0），必须报错，不能静默新建一条。
    #[test]
    fn save_rejects_negative_id() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.id = -1;
        let err = save(&pool, &s).expect_err("负 id 应被拒绝");
        assert!(err.contains("非法"), "实际: {err}");
        assert!(list(&pool).expect("列出").is_empty(), "被拒的源不该落库");
    }

    /// 分类名要去首尾空白；全空当「没填」，存成 NULL。
    #[test]
    fn category_is_normalized_on_save() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.category = Some("   ".into());
        let saved = save(&pool, &s).expect("保存");
        assert_eq!(saved.category, None, "全空应存成 NULL");

        let mut s = source();
        s.category = Some("  技术  ".into());
        let saved = save(&pool, &s).expect("保存");
        assert_eq!(saved.category.as_deref(), Some("技术"), "首尾空白应被去掉");
    }

    /// 库里有一行 `weight IS NULL` 时，**整个列表**都要能打开——
    /// 读可空列必须用 `Option` 读，否则一行坏数据能把整张表拖垮。
    #[test]
    fn null_weight_does_not_break_list() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let saved = save(&pool, &source()).expect("保存");
        conn.execute(
            "UPDATE source_config SET weight = NULL WHERE id = ?1",
            params![saved.id],
        )
        .expect("把权重置空");
        let rows = list(&pool).expect("列表不该被一行 NULL 拖垮");
        assert_eq!(rows.len(), 1);
        assert!(
            (rows[0].weight - 1.0).abs() < 1e-9,
            "应回落到列的默认值 1.0，实际: {}",
            rows[0].weight
        );
    }

    /// **只改名字，不许动别的字段**。
    ///
    /// 这是 I-1 的正面测试：前端编辑表单常常只发 `{ id, name, url }`。
    /// 以前 `enabled` 会被重置成 `true`（用户刚停用的源又活过来）、
    /// `weight` 会被重置成 `1.0`——**静默的**数据损坏。
    ///
    /// 样本刻意先把源**停用**并把权重改成 `2.5`：
    /// 用了默认值的话，`enabled` 会变 `true`、`weight` 会变 `1.0`，
    /// 两个都跟期望不一样，测试红。
    #[test]
    fn save_input_partial_update_keeps_enabled_weight_and_category() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.enabled = false;
        s.weight = 2.5;
        s.category = Some("干货".into());
        let saved = save(&pool, &s).expect("保存");

        // 只改名字，其他字段一个都不传。
        let input = SourceConfigInput {
            id: Some(saved.id),
            name: Some("新名字".into()),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("更新");

        assert_eq!(got.name, "新名字");
        assert!(
            !got.enabled,
            "没传 enabled 不该把它改回启用——这正是 I-1 的静默重置，实际: {}",
            got.enabled
        );
        assert!(
            (got.weight - 2.5).abs() < 1e-9,
            "没传 weight 不该被重置成 1.0，实际: {}",
            got.weight
        );
        assert_eq!(
            got.category.as_deref(),
            Some("干货"),
            "没传 category 不该把它清空，实际: {:?}",
            got.category
        );
    }

    /// **更新必须真的落库**——返回值不算数。
    ///
    /// **守的是哪一步**：`save_input` 的更新路径在事务里写完就 `tx.commit()`。
    /// 而返回值里的字段是**事务内**读出来的（还没提交就读到了自己写的），
    /// 所以「返回值对」**证明不了**「库里对」。
    ///
    /// **失败场景**：哪天有人把 `tx.commit()` 换成 `drop(tx)`（回滚），
    /// 用户点「保存」看到新名字、弹出成功提示，**库里还是旧值**——
    /// 刷新一下改动就没了，而**一条测试都不会红**。
    #[test]
    fn save_input_update_is_persisted_to_the_database() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存");
        let old_name = saved.name.clone();

        let input = SourceConfigInput {
            id: Some(saved.id),
            name: Some("新名字".into()),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("更新");
        assert_eq!(got.name, "新名字", "返回值应是新名字");

        // **二次查库**：用 `get` 从库里读，而不是看返回值。
        // `get` 自己从连接池取一条连接，读到的是**已提交**的数据。
        let row = get(&pool, saved.id).expect("更新后应仍能查到这一行");
        assert_eq!(row.name, "新名字", "库里必须真的是新名字");
        assert_ne!(row.name, old_name, "这条断言要能区分「新」与「旧」");
    }

    /// **显式传 `enabled: false` 必须真的停用**。
    ///
    /// 这是上一条的反面：`Some(false)` 与 `None` 意思相反，
    /// 改错任一个都会红。
    #[test]
    fn save_input_can_disable_a_source_explicitly() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存");
        assert!(saved.enabled);

        let input = SourceConfigInput {
            id: Some(saved.id),
            enabled: Some(false),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("更新");
        assert!(!got.enabled, "显式传 false 应停用该源");
    }

    /// **显式传 `category: null` 必须真的清空分类**。
    ///
    /// 与「没传 category」方向相反，两条都要测。
    #[test]
    fn save_input_can_clear_the_category_explicitly() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.category = Some("干货".into());
        let saved = save(&pool, &s).expect("保存");

        let input = SourceConfigInput {
            id: Some(saved.id),
            category: Some(None),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("更新");
        assert_eq!(got.category, None, "显式传 null 应清空分类");
    }

    /// **没传 `id` 必须报错，而且不许偷偷新建一条**。
    ///
    /// 「没传 id」分不清是新建还是更新。以前 `id == 0` 走新建分支，
    /// 用户以为在编辑、系统给他**复制**了一个源。
    /// 报错必须是**中文**（不许漏 serde 的英文原文）。
    #[test]
    fn save_input_without_id_is_refused_in_chinese() {
        let (_dir, pool) = temp_pool();
        let input = SourceConfigInput {
            name: Some("源".into()),
            url: Some("https://a.com/rss".into()),
            ..Default::default()
        };
        let err = save_input(&pool, &input).expect_err("没传 id 应报错");
        assert!(
            err.contains("缺少采集源 id"),
            "应说明缺的是 id，实际: {err}"
        );
        assert!(
            !err.contains("missing field") && !err.contains("serde"),
            "不该漏出 serde 的英文原文，实际: {err}"
        );
        assert!(
            list(&pool).expect("列出").is_empty(),
            "没传 id 时不许偷偷新建一条"
        );
    }

    /// **新建时缺的字段走默认值**——这才是默认值该用的地方。
    #[test]
    fn save_input_creates_with_defaults() {
        let (_dir, pool) = temp_pool();
        let input = SourceConfigInput {
            id: Some(0),
            name: Some("源".into()),
            url: Some("https://a.com/rss".into()),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("新建");
        assert!(got.id > 0);
        assert_eq!(got.kind, KIND_RSS, "没传 kind 应默认 rss");
        assert_eq!(got.name, "源", "name 必须落库");
        assert_eq!(got.url, "https://a.com/rss", "url 必须落库");
        assert_eq!(got.category, None, "没传 category 应为空");
        assert!((got.weight - 1.0).abs() < 1e-9, "没传 weight 应默认 1.0");
        assert!(got.enabled, "没传 enabled 应默认启用");
        assert_eq!(list(&pool).expect("列出").len(), 1);
    }

    /// **新建时填的分类必须落库**。
    ///
    /// 创建分支的 `category` 走的是 `input.category.clone().flatten()`
    /// ——这一句**曾经**没有任何断言守着：
    /// 把它改成 `None`（分类一律不落库），287 条测试照样全绿。
    /// 用户新建源时填的分类会**悄悄丢掉**，列表页显示空分类。
    #[test]
    fn save_input_creates_with_the_given_category() {
        let (_dir, pool) = temp_pool();
        let input = SourceConfigInput {
            id: Some(0),
            name: Some("源".into()),
            url: Some("https://a.com/rss".into()),
            category: Some(Some("干货".into())),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("新建");
        assert_eq!(
            got.category.as_deref(),
            Some("干货"),
            "新建时填的分类必须落库"
        );
        // **再查一次库**：返回值可能来自内存里的实体，得确认真的落库了。
        let rows = list(&pool).expect("列出");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].category.as_deref(), Some("干货"));
    }

    /// **负 id 必须报错**（不许静默新建一条）。
    ///
    /// 负 id 既不是「新建」（0）也不是「更新」（>0）——
    /// 落到新建分支会静默复制出一个新源。
    #[test]
    fn save_input_rejects_a_negative_id() {
        let (_dir, pool) = temp_pool();
        let input = SourceConfigInput {
            id: Some(-1),
            name: Some("源".into()),
            url: Some("https://a.com/rss".into()),
            ..Default::default()
        };
        let err = save_input(&pool, &input).expect_err("负 id 应报错");
        assert!(err.contains("非法"), "应说明 id 非法，实际: {err}");
        assert!(
            list(&pool).expect("列出").is_empty(),
            "负 id 时不许偷偷新建一条"
        );
    }

    /// **部分更新路径也要过校验**——
    /// 「名字是空白」不能因为走的是部分更新就被放过去。
    ///
    /// **这条守的是 `save_input` 里的 `validate(&src)?`**：
    /// 合并出来的实体必须**过一遍** `validate`，
    /// 否则「全量保存会拦、空名字」这条规则在部分更新路径上就漏了。
    #[test]
    fn save_input_partial_update_still_validates() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存");

        let input = SourceConfigInput {
            id: Some(saved.id),
            // 全空白——`validate` 会 trim，空名字必须被拒。
            name: Some("   ".into()),
            ..Default::default()
        };
        let err = save_input(&pool, &input).expect_err("空名字应被拒");
        assert!(err.contains("名称"), "应说明名称有问题，实际: {err}");
        // **库里那一行没被动过**——校验失败不能改坏已有数据。
        let rows = list(&pool).expect("列出");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, saved.name, "名字不该被改成空白的");
    }
}
```

- [ ] **Step 2: 写 `domain/task_run.rs`**

创建 `src-tauri/src/domain/task_run.rs`：

```rust
use crate::infra::db::{brief_error, DbConn};
use crate::models::TaskRun;
use rusqlite::params;

const COLUMNS: &str = "id, job, status, message, attempt, started_at, ended_at";

/// 任务状态：排队中。
pub const STATUS_QUEUED: &str = "queued";
/// 任务状态：执行中。
pub const STATUS_RUNNING: &str = "running";
/// 任务状态：成功。
pub const STATUS_SUCCESS: &str = "success";
/// 任务状态：失败。
pub const STATUS_FAILED: &str = "failed";

/// 列表默认条数。
pub const DEFAULT_LIMIT: i64 = 200;

/// 列表条数上限。
///
/// 上限存在的理由：`limit` 是前端传进来的，一个 `limit = 1000000`
/// 会把整库任务记录拉进内存——任务记录是随每次采集不断增长的单表。
pub const MAX_LIMIT: i64 = 1000;

/// 新建一条任务记录，返回**落库后**的那份。
///
/// **插入时不填 `started_at`**——它有 DEFAULT，会在 INSERT 的瞬间就写入，
/// 于是「排队中」的任务看起来已经开始了。显式写 NULL，
/// 等 `mark_running` 时再填真正的开始时间。
///
/// `task_run` 表**没有** `created_at` 列，不要试图写它。
pub fn start(conn: &DbConn, job: &str) -> Result<TaskRun, String> {
    conn.execute(
        "INSERT INTO task_run (job, status, started_at) VALUES (?1, ?2, NULL)",
        params![job, STATUS_QUEUED],
    )
    .map_err(|e| format!("创建任务记录失败: {}", brief_error(&e)))?;
    let id = conn.last_insert_rowid();
    get_with(conn, id)
}

/// 标记任务开始执行。
pub fn mark_running(conn: &DbConn, id: i64) -> Result<(), String> {
    let n = conn
        .execute(
            "UPDATE task_run SET status = ?2, started_at = datetime('now','localtime'),
             attempt = COALESCE(attempt, 0) + 1 WHERE id = ?1",
            params![id, STATUS_RUNNING],
        )
        .map_err(|e| format!("更新任务状态失败: {}", brief_error(&e)))?;
    if n == 0 {
        return Err("任务不存在，可能已被删除".to_string());
    }
    Ok(())
}

/// 全部合法状态。`finish` 的 status 必须是其中之一。
const ALL_STATUSES: [&str; 4] = [
    STATUS_QUEUED,
    STATUS_RUNNING,
    STATUS_SUCCESS,
    STATUS_FAILED,
];

/// 标记任务结束。
pub fn finish(conn: &DbConn, id: i64, status: &str, message: Option<&str>) -> Result<(), String> {
    if !ALL_STATUSES.contains(&status) {
        return Err(format!("未知的任务状态：{status}"));
    }
    let n = conn
        .execute(
            "UPDATE task_run SET status = ?2, message = COALESCE(?3, message),
             ended_at = datetime('now','localtime') WHERE id = ?1",
            params![id, status, message],
        )
        .map_err(|e| format!("更新任务状态失败: {}", brief_error(&e)))?;
    if n == 0 {
        return Err("任务不存在，可能已被删除".to_string());
    }
    Ok(())
}

/// 列出最近的任务记录，按 id 降序。
///
/// `limit` 为 `None` 用默认条数。
pub fn list(conn: &DbConn, limit: Option<i64>) -> Result<Vec<TaskRun>, String> {
    let limit = effective_limit(limit);
    let sql = format!("SELECT {COLUMNS} FROM task_run ORDER BY id DESC LIMIT ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备任务查询失败: {}", brief_error(&e)))?;
    let rows = stmt
        .query_map(params![limit], row_to_task)
        .map_err(|e| format!("查询任务失败: {}", brief_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取任务出错: {}", brief_error(&e)))?);
    }
    Ok(out)
}

/// 把传入的 limit 夹到 `[1, MAX_LIMIT]`；`None` 用默认条数。
///
/// 抽成纯函数是为了能**直接测这张表**——在 SQL 层只看得到「返回了几行」，
/// 「夹到 1」和「夹到 2」不造够数据区分不出来。
fn effective_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// 读取单条任务（复用传入的连接）。
fn get_with(conn: &DbConn, id: i64) -> Result<TaskRun, String> {
    let sql = format!("SELECT {COLUMNS} FROM task_run WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备任务查询失败: {}", brief_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_task)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "任务不存在".to_string(),
            other => format!("读取任务失败: {}", brief_error(&other)),
        })?;
    Ok(row)
}

/// 行 → 实体（按列名取值）。
fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRun> {
    Ok(TaskRun {
        id: row.get("id")?,
        job: row.get("job")?,
        status: row.get("status")?,
        message: row.get("message")?,
        // `attempt` 列可空，而模型里是 i64：NULL 会让读回整行报错。
        attempt: row.get::<_, Option<i64>>("attempt")?.unwrap_or(0),
        started_at: row.get("started_at")?,
        ended_at: row.get("ended_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    // `conn` / `DbPool` 只有测试用得上（正式 API 收的是 `&DbConn`），
    // 放在模块顶层会让非测试构建报 unused import。
    use crate::infra::db::{conn, DbPool};

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    #[test]
    fn start_creates_queued_task_without_started_at() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建任务");
        assert_eq!(t.status, STATUS_QUEUED);
        assert!(t.started_at.is_none(), "排队中的任务不应有开始时间");
        assert!(t.ended_at.is_none());
    }

    #[test]
    fn lifecycle_goes_queued_running_success() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建任务");
        mark_running(&conn, t.id).expect("标记运行");
        finish(&conn, t.id, STATUS_SUCCESS, Some("采到 3 条")).expect("标记完成");

        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, STATUS_SUCCESS);
        assert_eq!(rows[0].message.as_deref(), Some("采到 3 条"));
        assert!(rows[0].started_at.is_some(), "运行后应有开始时间");
        assert!(rows[0].ended_at.is_some(), "结束后应有结束时间");
        assert_eq!(rows[0].attempt, 1, "应记录尝试次数");
    }

    #[test]
    fn list_returns_newest_first() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        start(&conn, "a").expect("创建");
        start(&conn, "b").expect("创建");
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].job, "b");
        assert_eq!(rows[1].job, "a");
    }

    #[test]
    fn list_respects_limit() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        for i in 0..5 {
            start(&conn, &format!("job{i}")).expect("创建");
        }
        assert_eq!(list(&conn, Some(2)).expect("列出").len(), 2);
    }

    /// 标记不存在的任务必须报错，不能静默返回 Ok。
    #[test]
    fn mark_running_of_missing_task_fails() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let err = mark_running(&conn, 999).expect_err("不存在的任务应报错");
        assert!(err.contains("不存在"), "实际: {err}");
    }

    /// 同上，finish 也不能静默成功。
    #[test]
    fn finish_of_missing_task_fails() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let err = finish(&conn, 999, STATUS_SUCCESS, None).expect_err("不存在的任务应报错");
        assert!(err.contains("不存在"), "实际: {err}");
    }

    /// 非法状态必须在进 SQL 之前就被挡掉——
    /// 否则用户看到的是一段英文 SQL 约束报错。
    #[test]
    fn finish_rejects_unknown_status() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建");
        let err = finish(&conn, t.id, "bogus", None).expect_err("非法状态应被拒绝");
        assert!(err.contains("状态"), "实际: {err}");
        // 状态没被改坏
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].status, STATUS_QUEUED);
    }

    /// `finish` 传 None 不该抹掉上一次的 message。
    #[test]
    fn finish_without_message_keeps_previous_message() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建");
        finish(&conn, t.id, STATUS_SUCCESS, Some("采到 3 条")).expect("第一次");
        finish(&conn, t.id, STATUS_SUCCESS, None).expect("第二次");
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].message.as_deref(), Some("采到 3 条"));
    }

    /// `effective_limit` 这张表必须钉死——
    /// 夹取逻辑一旦被改写，SQL 层只看得见「返回了几行」，很难发现。
    #[test]
    fn effective_limit_clamps_into_range() {
        assert_eq!(effective_limit(None), DEFAULT_LIMIT);
        assert_eq!(effective_limit(Some(0)), 1, "limit=0 必须夹到 1");
        assert_eq!(effective_limit(Some(-5)), 1, "负数必须夹到 1");
        assert_eq!(effective_limit(Some(500)), 500);
        assert_eq!(effective_limit(Some(100_000)), MAX_LIMIT, "超上限必须夹到上限");
        assert_eq!(effective_limit(Some(999_999)), MAX_LIMIT);
    }

    /// DB 层确实应用了夹取：`limit = 0` 必须只回 **1 行**，不是 0 行、也不是全部行。
    ///
    /// 造 2 行数据是必要的：库里只有 1 行时，「夹到 1」和「夹到 2」返回的行数一样，
    /// 区分不出来。
    #[test]
    fn list_limit_zero_returns_exactly_one_of_two_rows() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        start(&conn, "a").expect("创建");
        start(&conn, "b").expect("创建");
        assert_eq!(list(&conn, Some(0)).expect("列出").len(), 1);
        assert_eq!(list(&conn, None).expect("列出").len(), 2, "None 用默认条数");
    }

    /// 库里有一行 `attempt IS NULL` 时读回来必须是 0，不能整行报错。
    #[test]
    fn null_attempt_reads_back_as_zero() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建");
        conn.execute(
            "UPDATE task_run SET attempt = NULL WHERE id = ?1",
            params![t.id],
        )
        .expect("把尝试次数置空");
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].attempt, 0, "NULL 应回落到 0");
    }

    /// `attempt` 为 NULL 时，`mark_running` 必须把它当成 **0 次**再自增，
    /// 而不是让 `NULL + 1` 永远等于 NULL。
    ///
    /// **这条测试守的是写端的 `COALESCE`**：库里 `attempt = 0` 的行上，
    /// `attempt + 1` 与 `COALESCE(attempt, 0) + 1` 结果都是 1，
    /// 改掉 `COALESCE` 测试照样绿——只有先把 `attempt` 置成 NULL，
    /// 两者的差别才显现出来。
    #[test]
    fn mark_running_counts_a_null_attempt_as_zero() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建");
        conn.execute(
            "UPDATE task_run SET attempt = NULL WHERE id = ?1",
            params![t.id],
        )
        .expect("把尝试次数置空");
        mark_running(&conn, t.id).expect("标记运行");
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].attempt, 1, "NULL 应按 0 次起算，自增后是 1");
    }
}
```

- [ ] **Step 3: 注册模块**

`src-tauri/src/domain/mod.rs` 改成：

```rust
pub mod classify;
pub mod fingerprint;
pub mod ip_profile;
pub mod material;
pub mod prompt;
pub mod score;
pub mod source_config;
pub mod task_run;
```

- [ ] **Step 4: 跑测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml domain::source_config domain::task_run
```

Expected: PASS（source_config 14 条 + task_run 12 条）

> `cargo test` 只接受一个过滤串。跑两个过滤器要分两次，或者用 `cargo test --manifest-path src-tauri/Cargo.toml domain::` 一次跑全部 domain 测试。
>
> **必须先注册再跑测试**：没在 `mod.rs` 里 `pub mod` 声明的 `.rs` 文件
> **根本不会被 rustc 编译**，测试命令会匹配到 **0 条测试**、打印 `ok`——
> **静默空跑**，看着像通过，其实什么都没测。
> 认这条：**输出里的 passed 条数必须等于预期数**，不是「命令退出码为 0」。

- [ ] **Step 5: 跑全量测试并提交**

```bash
cargo test --manifest-path src-tauri/Cargo.toml
git add src-tauri/src/domain/source_config.rs src-tauri/src/domain/task_run.rs src-tauri/src/domain/mod.rs src-tauri/src/models.rs
git commit -m "feat(domain): 采集源与任务记录的 SQL"
```

Expected: 全绿（基线 155 + 本任务 26 = **181 条**）

---

## Task 6: `infra/http.rs` —— HTTP 客户端 + 单域名限速

**这是采集自律的落点。** 两条硬规则在这里用代码保证，不靠自觉：

1. **单域名并发 1**：同域名的请求靠一把 `tokio::sync::Mutex` 串行化——许可（permit）在请求期间被持有，第二个同域请求拿不到许可就排队。
2. **间隔 ≥ 2 秒**：许可里记着上一次请求的**开始时刻**，下一次要等 `上次开始 + 2s` 才放行。

**UA 里必须带 `LumenPersonIP` token**：让对方站长一眼看出这是采集器而不是爬虫滥用，能联系、能解封。

**Files:**
- Create: `src-tauri/src/infra/http.rs`
- Modify: `src-tauri/src/infra/mod.rs`

- [ ] **Step 1: 写文件**

创建 `src-tauri/src/infra/http.rs`：

```rust
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use reqwest::Client;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// 采集器 User-Agent。
///
/// **必须带 `LumenPersonIP` token**：对方站长能一眼认出这是采集器，
/// 能联系、能解封。用 UA 冒充浏览器既不体面，也会让对方更难识别问题。
///
/// **必须全是 ASCII**：HTTP 请求头的值只允许 ASCII，
/// 带中文会让 `Client::builder().build()` 直接失败
/// （`failed to parse header value`），所有请求都发不出去。
pub const USER_AGENT: &str = "LumenPersonIP/0.1 (personal brand content collector)";

/// UA 里的产品 token。`robots.txt` 的分组也用它来匹配。
pub const UA_TOKEN: &str = "LumenPersonIP";

/// 同一域名的最小请求间隔。
pub const MIN_INTERVAL: Duration = Duration::from_secs(2);

/// 单个请求的超时。
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// 建立 TCP 连接的超时（比整体超时短，避免连接卡死拖住整个采集）。
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// 响应体的字节上限（5 MB）。
///
/// 超限的响应直接丢弃，不把内容读进内存——否则一个异常服务器
/// 就能在 20 秒超时内把桌面进程的内存打爆。
pub const MAX_BODY_BYTES: usize = 5 * 1024 * 1024;

/// 把底层库的错误翻译成可读中文。
///
/// **不把底层英文原文抛给用户**：这些 `Err` 会被 `domain/collector.rs`
/// 原样写进 `task_run.message` 推给前端，用户一定看得见。
///
/// **名字里带 `http`**：仓库里还有另一个 `brief_error`
/// （`infra/db.rs` 的，产出**英文** SQLite 原文）。
/// 同名反义最容易挑错——所以这个叫 `brief_http_error`。
pub fn brief_http_error(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "网络请求超时".to_string()
    } else if e.is_connect() {
        "连接失败，请检查网络连接".to_string()
    } else if e.is_body() {
        // 请求体发送失败：GET 用不上，将来发 POST 才会走到。
        "请求内容发送失败".to_string()
    } else if e.is_decode() {
        // 响应体读取出错：连接中断 / 响应不完整，不是「解码」问题。
        "响应内容不完整".to_string()
    } else if e.is_redirect() {
        "重定向次数过多".to_string()
    } else {
        "网络请求失败".to_string()
    }
}

/// HTTP 响应。
pub struct HttpResponse {
    pub status: u16,
    pub bytes: Vec<u8>,
}

impl HttpResponse {
    /// 按 UTF-8（容错）解码正文。
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

/// 拆解 URL：`(origin, host, path)`。
///
/// - `origin` = `scheme://host[:port]`，用于拼 `robots.txt` 的地址；
/// - `host` = 主机名（不含端口），用于限速分桶；
/// - `path` = 路径 + 查询串，用于 robots 规则匹配。
///
/// 只接受 `http` / `https`：RSS 源只可能是这两种，
/// 别的协议在进入限速与请求之前就该被挡掉。
pub fn split_url(url: &str) -> Result<(String, String, String), String> {
    let u = reqwest::Url::parse(url).map_err(|e| {
        // 英文原文只进日志，不进用户可见文案。
        tracing::debug!(error = %e, "解析地址失败");
        format!("地址格式不正确: {url}")
    })?;
    let scheme = u.scheme().to_string();
    if scheme != "http" && scheme != "https" {
        return Err("仅支持 http:// 或 https:// 地址".to_string());
    }
    let host = u
        .host_str()
        .ok_or_else(|| format!("地址缺少主机名: {url}"))?
        .to_string();
    let origin = match u.port() {
        Some(p) => format!("{scheme}://{host}:{p}"),
        None => format!("{scheme}://{host}"),
    };
    let mut path = u.path().to_string();
    if let Some(q) = u.query() {
        path.push('?');
        path.push_str(q);
    }
    Ok((origin, host, path))
}

/// 单域名限速器。
///
/// 每个域名一把锁：持有许可期间该域名的并发恒为 1。
pub struct RateLimiter {
    gates: Mutex<HashMap<String, Arc<AsyncMutex<Option<Instant>>>>>,
    min_interval: Duration,
}

impl RateLimiter {
    pub fn new(min_interval: Duration) -> Self {
        Self {
            gates: Mutex::new(HashMap::new()),
            min_interval,
        }
    }

    fn gate_for(&self, host: &str) -> Arc<AsyncMutex<Option<Instant>>> {
        // 锁中毒不 panic：中毒的 `Mutex` 里那份 `HashMap` 仍然是一致的，
        // 可以继续用。panic 会被 tokio 吞掉，前端 invoke 永远等不到响应。
        let mut gates = self.gates.lock().unwrap_or_else(|e| e.into_inner());
        gates
            .entry(host.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(None)))
            .clone()
    }

    /// 取得某域名的请求许可。
    ///
    /// **返回的许可必须活到请求结束**（`let _permit = ...` 绑到作用域末尾），
    /// 否则同域名的两个请求会重叠——这把锁正是「单域名并发 1」的唯一保证。
    pub async fn acquire(&self, host: &str) -> HostPermit {
        let gate = self.gate_for(host);
        let mut guard = Arc::clone(&gate).lock_owned().await;
        if let Some(last) = *guard {
            let elapsed = last.elapsed();
            if elapsed < self.min_interval {
                tokio::time::sleep(self.min_interval - elapsed).await;
            }
        }
        // 记下**本次请求的开始时刻**，下一次按它算间隔。
        *guard = Some(Instant::now());
        HostPermit { _guard: guard }
    }
}

/// 域名许可。持有期间该域名不允许第二个请求。
pub struct HostPermit {
    _guard: OwnedMutexGuard<Option<Instant>>,
}

/// 全局限速器。
///
/// 用 `RwLock<Option<Arc<..>>>` 而不是 `OnceLock`：**测试需要把间隔调短**——
/// 2 秒间隔会让每个端到端用例多等好几秒。
/// 集成测试是**独立的进程**（`tests/` 下每个文件一个二进制），
/// 所以在这里改全局限速器不会影响别的测试文件。
static LIMITER: RwLock<Option<Arc<RateLimiter>>> = RwLock::new(None);

/// 取全局限速器（首次调用时按 `MIN_INTERVAL` 创建）。
pub fn limiter() -> Arc<RateLimiter> {
    {
        let guard = LIMITER.read().unwrap_or_else(|e| e.into_inner());
        if let Some(l) = guard.as_ref() {
            return Arc::clone(l);
        }
    }
    let mut guard = LIMITER.write().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(Arc::new(RateLimiter::new(MIN_INTERVAL)));
    }
    match guard.as_ref() {
        Some(l) => Arc::clone(l),
        // 逻辑上不可达：上面刚写入过。保守给一个新实例，不 panic
        //（panic 会被 tokio 吞掉，前端 invoke 会一直转圈）。
        None => Arc::new(RateLimiter::new(MIN_INTERVAL)),
    }
}

/// 覆盖全局限速器的请求间隔。**仅测试用**。
pub fn set_min_interval(interval: Duration) {
    let mut guard = LIMITER.write().unwrap_or_else(|e| e.into_inner());
    *guard = Some(Arc::new(RateLimiter::new(interval)));
}

/// 全局 HTTP 客户端。
///
/// **出网一律走 [`get()`]**，不要直接拿这个 client 发请求——
/// 那样会绕过「单域名并发 1、间隔 2 秒」这两条硬约束。
///
/// 可见性收到 `crate::infra`：`infra/robots.rs` 还能用，
/// `domain/` 拿不到，绕不过限速。
///
/// 复用同一个 client：连接池会被复用，少建 TLS 连接。
pub(in crate::infra) fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .user_agent(USER_AGENT)
                .timeout(REQUEST_TIMEOUT)
                .connect_timeout(CONNECT_TIMEOUT)
                .build()
                .map_err(|e| {
                    tracing::debug!(error = %e, "创建 HTTP 客户端失败");
                    "创建 HTTP 客户端失败: 无法初始化网络组件".to_string()
                })
        })
        .as_ref()
        .map_err(|e| e.clone())
}

/// 发起一次 GET（**自动取得该域名的限速许可**）。
///
/// 许可在函数返回前一直持有，所以同域名的并发被限制为 1。
pub async fn get(url: &str) -> Result<HttpResponse, String> {
    let (_origin, host, _path) = split_url(url)?;
    // 许可必须活到函数结束：`_permit` 在作用域末尾才析构。
    let _permit = limiter().acquire(&host).await;
    let c = client()?;
    let mut resp = c.get(url).send().await.map_err(|e| {
        tracing::debug!(error = %e, url = url, "请求失败");
        format!("请求 {url} 失败: {}", brief_http_error(&e))
    })?;
    let status = resp.status().as_u16();

    // 先看声明的长度：超了就在读 body 之前挡下。
    if let Some(len) = resp.content_length()
        && len > MAX_BODY_BYTES as u64
    {
        return Err("响应内容过大，已跳过".to_string());
    }

    // 再流式收：服务器可以不给 `Content-Length`（chunked 编码），
    // 只看声明的长度会漏掉这一种。
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        let chunk = resp
            .chunk()
            .await
            .map_err(|e| {
                tracing::debug!(error = %e, url = url, "读取响应体失败");
                format!("读取响应体失败: {}", brief_http_error(&e))
            })?;
        let Some(chunk) = chunk else { break };
        if bytes.len() + chunk.len() > MAX_BODY_BYTES {
            return Err("响应内容过大，已跳过".to_string());
        }
        bytes.extend_from_slice(&chunk);
    }

    Ok(HttpResponse { status, bytes })
}

/// 本模块的测试。
///
/// **`pub(crate)` 是给 `infra/robots.rs` 用的**：它那边也有会改动全局限速器
/// 的用例（要访问网络），两边共用同一把 `GLOBAL_LOCK` 才不会互相干扰。
#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::mpsc as std_mpsc;

    /// 串行化会改动全局限速器的用例。
    ///
    /// `get()` 走的是全局限速器，两个用例并发跑会互相改间隔，
    /// 让「许可是否活到响应结束」的断言变得不确定。
    pub(crate) static GLOBAL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[test]
    fn split_url_extracts_origin_host_and_path() {
        let (origin, host, path) = split_url("https://a.com/feed.xml?x=1").expect("拆解");
        assert_eq!(origin, "https://a.com");
        assert_eq!(host, "a.com");
        assert_eq!(path, "/feed.xml?x=1");
    }

    #[test]
    fn split_url_keeps_port() {
        let (origin, host, path) = split_url("http://127.0.0.1:8080/feed.xml").expect("拆解");
        assert_eq!(origin, "http://127.0.0.1:8080");
        assert_eq!(host, "127.0.0.1");
        assert_eq!(path, "/feed.xml");
    }

    #[test]
    fn split_url_rejects_garbage() {
        let err = split_url("不是地址").expect_err("非法地址应失败");
        assert!(err.contains("地址格式不正确"), "错误文案应为中文：{err}");
        assert!(!err.contains("relative URL"), "不应出现英文原文：{err}");
        assert!(split_url("").is_err());
    }

    /// 同域名的两个请求**间隔不小于 min_interval**。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn same_host_requests_are_spaced() {
        let limiter = RateLimiter::new(Duration::from_millis(150));
        let start = Instant::now();
        let a = limiter.acquire("a.com").await;
        let first = start.elapsed();
        drop(a);
        let _b = limiter.acquire("a.com").await;
        let second = start.elapsed();
        let gap = second - first;
        assert!(
            gap >= Duration::from_millis(120),
            "同域名两次请求的间隔应不小于 min_interval，实际: {gap:?}"
        );
    }

    /// 同域名的两个请求**不重叠**：第一个还持有许可时，第二个拿不到。
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn same_host_permits_do_not_overlap() {
        let limiter = Arc::new(RateLimiter::new(Duration::from_millis(50)));
        let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
        let l1 = Arc::clone(&limiter);
        let holder = tokio::spawn(async move {
            let permit = l1.acquire("x.com").await;
            let _ = tx.send(()).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(permit);
        });
        rx.recv().await.expect("第一个请求应拿到许可");

        let l2 = Arc::clone(&limiter);
        let waiter = tokio::spawn(async move {
            let _permit = l2.acquire("x.com").await;
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !waiter.is_finished(),
            "同域名的第二个请求不应与第一个重叠"
        );
        holder.await.expect("持有者不应 panic");
        waiter.await.expect("等待者不应 panic");
    }

    /// 不同域名**不互相阻塞**。
    ///
    /// 间隔故意设成 **2 秒**、断言阈值 1 秒：如果两个域名真的被串行化了，
    /// 耗时会 ≥ 2 秒，断言稳稳地红；而正常情况下两个 `tokio::spawn`
    /// 几乎瞬间就完事，留出近 1 秒的余量——**机器负载高也不会 flaky**。
    ///
    /// （反过来，如果把间隔设成 500ms、阈值设成 400ms，
    /// CI 机器一忙就会假红——那种测试比没有测试更糟。）
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn different_hosts_do_not_serialize() {
        let limiter = Arc::new(RateLimiter::new(Duration::from_secs(2)));
        let start = Instant::now();
        let l1 = Arc::clone(&limiter);
        let l2 = Arc::clone(&limiter);
        let (a, b) = tokio::join!(
            tokio::spawn(async move {
                let _p = l1.acquire("a.com").await;
            }),
            tokio::spawn(async move {
                let _p = l2.acquire("b.com").await;
            })
        );
        a.expect("a 不应 panic");
        b.expect("b 不应 panic");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "不同域名不应互相等待"
        );
    }

    /// UA 里必须带产品 token。
    #[test]
    fn user_agent_carries_product_token() {
        // 先钉死「UA 必须是纯 ASCII」：带中文会让 `Client::builder().build()`
        // 直接失败，那样连请求都发不出去——网络相关的断言根本轮不到，
        // 报错会指不到根因上。
        assert!(
            USER_AGENT.is_ascii(),
            "UA 必须是纯 ASCII——HTTP 头值不允许非 ASCII 字节，否则所有请求都发不出去"
        );
        assert!(USER_AGENT.contains(UA_TOKEN));
    }

    /// `split_url` 的边界行为：方括号主机、默认端口、无路径、查询串。
    #[test]
    fn split_url_handles_edge_cases() {
        // 方括号主机（双栈地址）：host 与 origin 都带方括号。
        let (origin, host, path) = split_url("http://[::1]:8080/feed").expect("拆解");
        assert_eq!(origin, "http://[::1]:8080");
        assert_eq!(host, "[::1]");
        assert_eq!(path, "/feed");

        // 无路径 → 根路径。
        let (origin, host, path) = split_url("https://a.com").expect("拆解");
        assert_eq!(origin, "https://a.com");
        assert_eq!(host, "a.com");
        assert_eq!(path, "/");

        // 查询串原样保留。
        let (_, _, path) = split_url("https://a.com/p?x=1&y=2").expect("拆解");
        assert_eq!(path, "/p?x=1&y=2");

        // 默认端口不重复出现。
        let (origin, _, _) = split_url("http://a.com:80/x").expect("拆解");
        assert_eq!(origin, "http://a.com");
    }

    /// `split_url` 的错误文案必须是中文，且不含底层库的英文原文。
    #[test]
    fn split_url_error_messages_are_chinese() {
        let err = split_url("不是地址").expect_err("非法地址应失败");
        assert!(err.contains("地址格式不正确"), "错误文案应为中文：{err}");
        assert!(!err.contains("relative URL"), "不应出现英文原文：{err}");

        // 非 http/https 一律拒绝，不放行到请求阶段再炸。
        let err = split_url("ftp://a.com/f").expect_err("非 http/https 应失败");
        assert_eq!(err, "仅支持 http:// 或 https:// 地址");
    }

    /// `get()` 对坏地址必须给出中文错误，而不是底层库的英文原文。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn get_rejects_bad_address_with_chinese_message() {
        let err = err_text(get("ftp://a.com/feed").await);
        assert!(
            err.contains("仅支持 http:// 或 https://"),
            "错误文案应为中文：{err}"
        );

        let err = err_text(get("不是地址").await);
        assert!(err.contains("地址格式不正确"), "错误文案应为中文：{err}");
        assert!(!err.contains("relative URL"), "不应出现英文原文：{err}");
    }

    /// `get()` 必须真的把 UA 发出去，而且**许可要活到响应结束**。
    ///
    /// 这条同时钉住两件事：
    ///
    /// 1. **UA 真的发出去了**——只看常量自己包含 token 是假阳性，
    ///    把 builder 里的 `.user_agent(USER_AGENT)` 删掉它照样绿；
    ///    这里从**服务端**断言收到的请求头。
    /// 2. **许可活到了响应结束**——两个请求**并发**发起，
    ///    假服务端故意延迟 300ms 才回响应。许可持有到响应结束，
    ///    第二个请求要等第一个响应回来才发出（间隔 ≈300ms）；
    ///    许可提前释放的话第二个请求 50ms 就走了（间隔 ≈50ms）。
    ///    阈值取 200ms，两种实现的差距拉得开。
    ///
    /// 注意断言的是**到达服务端的时刻差**，不是「≥ min_interval」：
    /// 间隔本来就是按请求**开始**时刻算的，跟许可何时释放无关，
    /// 那样断言两种实现都会过，测试就废了。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn get_sends_user_agent_and_holds_permit_until_response_ends() {
        let _guard = GLOBAL_LOCK.lock().await;
        set_min_interval(Duration::from_millis(50));

        let body = b"<rss>ok</rss>".to_vec();
        let (addr, server) = start_fake_server(
            2,
            Duration::from_millis(300),
            vec![response_with_length(&body), response_with_length(&body)],
        );
        let url = format!("http://{addr}/feed");

        let results = tokio::join!(get(&url), get(&url));
        let recorded = server.join().expect("假服务不应 panic");
        // 先把全局状态恢复，再断言：断言失败时也不会污染别的用例。
        set_min_interval(MIN_INTERVAL);

        let (r1, r2) = (results.0, results.1);
        assert_eq!(r1.expect("第一个请求应成功").status, 200);
        assert_eq!(r2.expect("第二个请求应成功").text(), "<rss>ok</rss>");

        assert_eq!(recorded.len(), 2, "服务端应收到两个请求");

        // UA 真的发出去了（不是只断言常量本身）。
        // 「UA 必须是纯 ASCII」由 `user_agent_carries_product_token` 守着。
        for r in &recorded {
            assert_eq!(
                r.user_agent, USER_AGENT,
                "服务端收到的 User-Agent 应等于 USER_AGENT"
            );
            assert!(
                r.user_agent.contains(UA_TOKEN),
                "User-Agent 应带产品 token：{}",
                r.user_agent
            );
        }

        // 许可活到了响应结束：第二个请求必须等第一个响应回来才发出。
        let gap = recorded[1].at - recorded[0].at;
        assert!(
            gap >= Duration::from_millis(200),
            "第二个请求应等第一个响应结束（≈300ms）后才发出，实际间隔: {gap:?}"
        );
    }

    /// 响应体必须有上限：超了直接报错，不把几百 MB 读进内存。
    ///
    /// 两种情形都要挡住：
    /// - 声明了超大的 `Content-Length` → 读 body 之前就拦下；
    /// - 没声明 `Content-Length`（chunked）→ 只能靠流式累加拦下。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn get_rejects_oversized_body() {
        let _guard = GLOBAL_LOCK.lock().await;
        set_min_interval(Duration::from_millis(50));

        let too_big = vec![b'x'; MAX_BODY_BYTES + 1024];
        // 声明长度超限：客户端在读 body 之前就该拒绝，
        // 所以服务端只回一点点字节就够了。
        let declared = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            MAX_BODY_BYTES + 1024,
            "x".repeat(16)
        )
        .into_bytes();
        // chunked：没有声明长度，只能靠流式累加挡住。
        let chunked = response_chunked(&too_big);

        let (addr, server) = start_fake_server(2, Duration::ZERO, vec![declared, chunked]);
        let url = format!("http://{addr}/feed");

        let results = tokio::join!(get(&url), get(&url));
        let _ = server.join();
        set_min_interval(MIN_INTERVAL);

        for r in [results.0, results.1] {
            let err = err_text(r);
            assert!(
                err.contains("响应内容过大"),
                "应因响应体过大被拒，实际: {err}"
            );
        }
    }

    // ---- 假 HTTP 服务 ----

    /// 取 `Err` 里的文案。
    ///
    /// `HttpResponse` 没实现 `Debug`，所以用不了 `expect_err` / `unwrap_err`。
    fn err_text(r: Result<HttpResponse, String>) -> String {
        match r {
            Ok(_) => panic!("本应失败，却成功了"),
            Err(e) => e,
        }
    }

    /// 一次请求的记录。
    struct Recorded {
        /// 请求到达服务端的时刻。
        at: Instant,
        /// 服务端收到的 `User-Agent` 请求头。
        user_agent: String,
    }

    /// 启动一个假 HTTP 服务。
    ///
    /// 每个连接一个线程：记下到达时刻与 `User-Agent`，延迟 `delay` 后
    /// 原样回写 `responses` 里的 raw HTTP 报文。
    ///
    /// 返回本地地址与后台线程句柄（线程结束时带回全部请求记录）。
    ///
    /// **服务一定会结束**：accept 带截止时间，连接读写带超时。
    /// 否则客户端一旦没连上，测试就会永远挂住而不是报错。
    fn start_fake_server(
        requests: usize,
        delay: Duration,
        responses: Vec<Vec<u8>>,
    ) -> (SocketAddr, std::thread::JoinHandle<Vec<Recorded>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
        listener.set_nonblocking(true).expect("设为非阻塞");
        let addr = listener.local_addr().expect("读本地地址");
        let handle = std::thread::spawn(move || {
            let (tx, rx) = std_mpsc::channel::<Recorded>();
            let mut workers = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut accepted = 0usize;
            while accepted < requests && Instant::now() < deadline {
                match listener.accept() {
                    Ok((stream, _)) => {
                        accepted += 1;
                        let mut stream = stream;
                        // 客户端可能没连上：读写都得带超时，不能无限等。
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                        let tx = tx.clone();
                        let resp = responses.get(accepted - 1).cloned().unwrap_or_default();
                        workers.push(std::thread::spawn(move || {
                            let head = read_request_head(&mut stream);
                            let _ = tx.send(Recorded {
                                at: Instant::now(),
                                user_agent: user_agent_of(&head).unwrap_or_default(),
                            });
                            // 先写响应头，让客户端的 `send()` 立刻返回；
                            // 再延迟，最后写 body —— 只有这样，
                            // 「许可是否活到 body 读完」才在到达时刻上可区分。
                            let sep = [13u8, 10, 13, 10];
                            if let Some(i) = resp.windows(4).position(|w| w == sep).map(|i| i + 4)
                            {
                                let _ = stream.write_all(&resp[..i]);
                                let _ = stream.flush();
                                std::thread::sleep(delay);
                                let _ = stream.write_all(&resp[i..]);
                            } else {
                                std::thread::sleep(delay);
                                let _ = stream.write_all(&resp);
                            }
                            let _ = stream.flush();
                        }));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            drop(tx);
            let mut out: Vec<Recorded> = rx.iter().collect();
            out.sort_by_key(|r| r.at);
            for w in workers {
                let _ = w.join();
            }
            out
        });
        (addr, handle)
    }

    /// 读到 HTTP 请求头结束（`\r\n\r\n`）为止。
    fn read_request_head(stream: &mut TcpStream) -> String {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    /// 从请求头里取出 `User-Agent`。
    fn user_agent_of(head: &str) -> Option<String> {
        // 跳过请求行（它里面也可能带冒号）。
        head.lines().skip(1).find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("user-agent") {
                Some(value.trim().to_string())
            } else {
                None
            }
        })
    }

    /// 构造一个带 `Content-Length` 的响应。
    fn response_with_length(body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    /// 构造一个**不带** `Content-Length` 的 chunked 响应。
    fn response_chunked(body: &[u8]) -> Vec<u8> {
        let mut out =
            Vec::from(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\n\
                         Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                .as_slice());
        // 拆成 64KB 一块，模拟真实的分片传输。
        for part in body.chunks(64 * 1024) {
            out.extend_from_slice(format!("{:x}\r\n", part.len()).as_bytes());
            out.extend_from_slice(part);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"0\r\n\r\n");
        out
    }
}
```

- [ ] **Step 2: 注册模块**

`src-tauri/src/infra/mod.rs` 加上 `pub mod http;`（保留原有的模块声明）。

- [ ] **Step 3: 跑测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml infra::http
```

Expected: PASS（12 条）

> **必须先注册再跑测试**：没在 `infra/mod.rs` 里 `pub mod` 声明的 `.rs` 文件
> **根本不会被 rustc 编译**，测试命令会匹配到 **0 条测试**、打印 `ok`——
> **静默空跑**，看着像通过，其实什么都没测。
> 认这条：**输出里的 passed 条数必须等于预期数**，不是「命令退出码为 0」。

- [ ] **Step 4: 跑全量测试并提交**

```bash
cargo test --manifest-path src-tauri/Cargo.toml
git add src-tauri/src/infra/http.rs src-tauri/src/infra/mod.rs
git commit -m "feat(infra): HTTP 客户端 + 单域名限速（并发 1、间隔 2 秒）"
```

Expected: 全绿（基线 181 + 本任务 12 = **193 条**）

---

## Task 7: `infra/robots.rs` —— robots.txt 解析与判定

**解析器与网络访问分开**：`is_allowed(rules, path)` 是**纯函数**，可以用固定文本测；
`check(url)` 才去网上取 robots.txt。

**规则**（按 Google 的 robots.txt 规范简化）：

- 按 `User-agent:` 分组，连续多个 `User-agent:` 属于同一组；
- 优先用**精确匹配** `LumenPersonIP` 的组；没有就用 `*` 组；都没有 → 允许；
- **一条规则都没有的组不算「匹配到精确组」**——否则 `*` 组的 `Disallow` 会被整条漏掉，
  那是实打实的违反 robots.txt；宁可按 `*` 多禁一点，也不要漏抓被禁的路径；
  但**空值 `Disallow:` 不算「没有规则」**：那是站点明说「对这个 agent 没有限制」
  （放行全部路径的标准写法，RFC 9309 / Google 同款），匹配到精确组就只看它，`*` 组不适用；
- 组内**最长匹配优先**，长度相同时 **Allow 优先**；
- `Disallow:`（值为空）= 不限制任何路径 → 跳过该条；
- `Allow:` / `Disallow:` 支持 `*` 通配与 `$` 结尾锚；
- **规则模式要按 `url` crate 的 path/query 编码集（WHATWG 近似）做百分号编码归一化后再比较**——
  URL 侧的 path 一定是编码过的（`/私密` → `/%E7%A7%81%E5%AF%86`），
  规则侧不归一化就**永远匹配不上**，等于没禁。
  编码集**必须以 `url` crate 的实际行为为准**（已逐字符对照 0x01–0x7F：
  path 侧比 WHATWG 多编一个 `^`，query 侧零差异），照 WHATWG 抄会抄错；
  规则按第一个 `?` 分段——路径段用 path 集、查询段用 query 集，
  `*` / `$` / `%` 一律原样保留。

**状态码口径**（`check()` 拿 robots.txt 时的判定）：

| 响应 | 判定 | 理由 |
|---|---|---|
| `2xx` | 按规则判定 | 正常拿到 robots.txt |
| `404` / `410` / 其它 `4xx` | 允许 | 没有 robots.txt = 没有限制 |
| `401` / `403` | **拒绝** | 服务器明确拒绝 |
| `429` / `5xx` | **拒绝** | RFC 9309 §2.3.1.4：robots.txt 不可达时按完全禁止处理 |
| `3xx` | 允许 | reqwest 默认已跟随跳转 |
| 网络错误 | 允许 + `warn` | **有意偏离 RFC**：是自己这边断网，fail-closed 会让整轮采集颗粒无收 |

**缓存**：robots.txt **按 origin 缓存 1 小时**（同一 origin 的多个源只取一次）。
否则 50 个同域名的源会发出 50 次 robots 请求，光限速就吃掉 100 秒，
把 Task 8 的 180 秒总时长上限吃光。只缓存「确定的答案」（`2xx` 与 `404`/`410`），
错误状态不缓存——一次临时 403 不该把整个域名封禁一小时；
正文超过 500 KiB（RFC 9309 §2.5）也照常判定但不缓存，避免内存无上限增长。

**Files:**
- Create: `src-tauri/src/infra/robots.rs`
- Modify: `src-tauri/src/infra/mod.rs`

- [ ] **Step 1: 写文件**

创建 `src-tauri/src/infra/robots.rs`：

```rust
use crate::infra::http;

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

/// 一组 robots 规则。
struct Group {
    agents: Vec<String>,
    /// `(是否允许, 路径模式)`
    rules: Vec<(bool, String)>,
}

/// robots.txt 缓存的有效期（1 小时）。
const ROBOTS_CACHE_TTL: Duration = Duration::from_secs(3600);

/// 缓存的 robots.txt 正文上限（500 KiB）。
///
/// RFC 9309 §2.5 要求解析器至少能处理 500 KiB 的 robots.txt，
/// 这正好是个合理上限：**超过它的正文照常判定，只是不缓存**——
/// 否则 50 个 origin 最坏就是 250 MB 常驻内存。
const ROBOTS_CACHE_MAX_BYTES: usize = 500 * 1024;

/// robots.txt 缓存：同一 origin 只取一次。
///
/// key = origin（`scheme://host[:port]`），value = `(规则正文, 抓取时刻)`。
///
/// **为什么必须有**：限速器按 host 分桶（同 host 串行、相邻两次至少隔 2 秒），
/// 用户配 50 个**同域名**的源 → 50 次 robots 请求 → 光限速就 100 秒，
/// 把整轮采集的时长上限吃光。RFC 9309 §2.4 也建议缓存。
static CACHE: OnceLock<RwLock<HashMap<String, (String, Instant)>>> = OnceLock::new();

/// 拆解 robots.txt 文本为分组。
///
/// **空行不结束分组**（RFC 9309 §2.1：group 由下一个 user-agent 行或 EOF 终止）——
/// 很容易被后人「顺手改成空行分段」而悄悄破坏。
///
/// **出现在任何 user-agent 行之前的 `allow` / `disallow` 按 RFC 应被忽略**
/// （group 必须以 user-agent 行开头）：这类规则没有归属，直接丢掉。
fn parse_groups(text: &str) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let mut agents: Vec<String> = Vec::new();
    let mut rules: Vec<(bool, String)> = Vec::new();

    for raw in text.lines() {
        // `#` 之后是注释
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().to_lowercase();
        let value = value.trim().to_string();
        match key.as_str() {
            "user-agent" => {
                // 遇到新的 UA 行时，如果已经攒了规则，说明上一组结束了
                if !rules.is_empty() {
                    if agents.is_empty() {
                        // 规则出现在任何 user-agent 行之前 → 没有归属，
                        // 按 RFC 9309 §2.1 忽略掉（不留一个 agents 为空的空组）。
                        rules.clear();
                    } else {
                        groups.push(Group {
                            agents: std::mem::take(&mut agents),
                            rules: std::mem::take(&mut rules),
                        });
                    }
                }
                agents.push(value.to_lowercase());
            }
            "allow" => rules.push((true, value)),
            "disallow" => rules.push((false, value)),
            _ => {}
        }
    }
    if !agents.is_empty() {
        groups.push(Group { agents, rules });
    }
    groups
}

/// C0 控制符与全部非 ASCII —— WHATWG 的 C0 control percent-encode set。
fn needs_c0_encode(c: char) -> bool {
    let v = c as u32;
    // U+0000–U+001F 是 C0 控制符；U+007F 及以上（含全部非 ASCII）也要编码。
    // 可打印 ASCII（U+0020–U+007E）不编码。
    !(0x20..=0x7E).contains(&v)
}

/// WHATWG 的 **path** percent-encode set。
///
/// **已逐字符对照 `url` crate 实测过**（0x01–0x7F 全量扫一遍）：
/// 路径侧两边只差 `^` 一个字符——`url` 编它（`/a^b` → `/a%5Eb`），
/// 所以我们也要编，否则 `Disallow: /a^b` 永远匹配不上 URL 侧的 `/a%5Eb`。
/// 查询侧两边零差异（`^` 不在 query 集里）。
///
/// **别只照 WHATWG 抄**：编码集必须和 `url` crate 实际行为对齐，
/// 抄错了就是「规则侧编了、URL 侧没编」或反过来，两边对不上 →
/// 该禁的路径被判为允许。
fn in_path_encode_set(c: char) -> bool {
    needs_c0_encode(c) || matches!(c, ' ' | '"' | '#' | '<' | '>' | '?' | '^' | '`' | '{' | '}')
}

/// WHATWG 的 **query** percent-encode set（http/https 属特殊 URL，
/// 用的是 special-query 集，比普通 query 集多一个 `'`）。
///
/// 与 path 集的差别：query 集**没有** `?` `^` `` ` `` `{` `}`，多了 `'`。
fn in_query_encode_set(c: char) -> bool {
    needs_c0_encode(c) || matches!(c, ' ' | '"' | '#' | '<' | '>' | '\'')
}

/// 按给定的编码集做百分号编码。
///
/// **`*` / `$` / `%` 一律原样保留**：
/// - `*` 与 `$` 是 glob 元字符，编码了就永远匹配不上；
/// - `%` 不在编码集里，已有的百分号编码要原样保留。
fn percent_encode(s: &str, in_set: fn(char) -> bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '*' || ch == '$' || ch == '%' {
            out.push(ch);
        } else if in_set(ch) {
            let mut buf = [0u8; 4];
            for byte in ch.encode_utf8(&mut buf).as_bytes() {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0f) as usize] as char);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// 把 robots.txt 里的规则模式归一化成 URL 侧的形式。
///
/// **为什么必须做**：URL 侧的 path 一定是百分号编码过的
/// （`https://a.com/私密` → `/%E7%A7%81%E5%AF%86`，裸空格 → `%20`），
/// 而 robots.txt 里的规则是原始 UTF-8（`Disallow: /私密`）。
/// 两边不归一就**永远匹配不上** → 该禁的路径被判为允许，
/// 等于没遵守 robots.txt。
///
/// 规则里的第一个 `?` 是「路径 / 查询串」的分界：
/// 路径部分按 path 编码集处理，查询部分按 query 编码集处理
/// （两者只差 `?` `` ` `` `{` `}` 与 `'`）。
fn normalize_pattern(pattern: &str) -> String {
    let (head, tail) = match pattern.split_once('?') {
        Some((h, t)) => (h, Some(t)),
        None => (pattern, None),
    };
    // `url` crate 对 http/https 会把路径里的 `\` 归一成 `/`（WHATWG 规则），
    // 规则侧要跟着归一，否则两边永远对不上。
    let head: String = head
        .chars()
        .map(|c| if c == '\\' { '/' } else { c })
        .collect();
    let mut out = percent_encode(&head, in_path_encode_set);
    if let Some(t) = tail {
        out.push('?');
        out.push_str(&percent_encode(t, in_query_encode_set));
    }
    out
}

/// 路径模式匹配（支持 `*` 与结尾的 `$`）。
fn glob_match(pattern: &str, path: &str) -> bool {
    // 用 `strip_suffix` 剥 `$` 而不是 `&pattern[..pattern.len()-1]`：
    // 后者要靠「`$` 是 ASCII 单字节、末字节必为 `$`」才敢切，
    // 换成多字节锚点就会切在字符中间而 panic。`strip_suffix` 没这个坑。
    let (raw_core, anchored) = match pattern.strip_suffix('$') {
        Some(core) => (core, true),
        None => (pattern, false),
    };
    let core = normalize_pattern(raw_core);
    let segs: Vec<&str> = core.split('*').collect();
    if segs.len() == 1 {
        return if anchored {
            path == core
        } else {
            path.starts_with(&core)
        };
    }
    if !path.starts_with(segs[0]) {
        return false;
    }
    // `segs[0]` 已被上面的 `starts_with` 证明是 path 的前缀，
    // 所以 `segs[0].len()` 必落在 path 的字符边界上，切片安全。
    let mut rest = &path[segs[0].len()..];
    for seg in &segs[1..segs.len() - 1] {
        match rest.find(seg) {
            Some(i) => rest = &rest[i + seg.len()..],
            None => return false,
        }
    }
    let last = segs[segs.len() - 1];
    if anchored {
        rest.ends_with(last)
    } else {
        rest.contains(last)
    }
}

/// 判定某个路径是否被 robots.txt 允许。
///
/// **纯函数**：输入是 robots.txt 正文与路径，输出是允许/拒绝。
/// 没有匹配到任何组 → 允许（没有针对我们的规则）。
pub fn is_allowed(rules: &str, path: &str) -> bool {
    let groups = parse_groups(rules);

    // 收集命中的规则。
    //
    // **比较必须忽略大小写**：`parse_groups` 把 UA 行统一转成了小写，
    // 而 `UA_TOKEN` 是驼峰的 `"LumenPersonIP"`——直接 `==` 的话
    // 精确组**永远匹配不上**，会一路掉到 `*` 组去，
    // 于是「精确组优先」这条规则形同虚设。
    //
    // **同名组要合并**（RFC 9309 §2.2.2）：同一个产品 token 散落在多个组里时，
    // 规则是它们的并集。只取第一个组的话，后面的 `Disallow` 会被整条漏掉——
    // 而「多个 `User-agent: *` 组」在真实站点的 robots.txt 里并不罕见。
    let mut matched: Vec<&(bool, String)> = Vec::new();
    let mut has_exact = false;
    for g in &groups {
        // 一条规则都没有的组不算「匹配到精确组」——它没有针对我们说过任何话，
        // 不该把 `*` 组的 `Disallow` 整条吞掉（那是实打实的违反 robots.txt）。
        //
        // 但**空值 `Disallow:` 不算「没有规则」**：那是站点明说「对这个 agent 没有限制」，
        // 匹配到了就只看这个组，`*` 组不适用（RFC 9309 §2.2.2）。
        if g.rules.is_empty() {
            continue;
        }
        if g.agents
            .iter()
            .any(|a| a.as_str().eq_ignore_ascii_case(http::UA_TOKEN))
        {
            has_exact = true;
            matched.extend(g.rules.iter());
        }
    }
    // 有精确组就**完全忽略** `*` 组（RFC 9309 §2.2.2）。
    if !has_exact {
        for g in &groups {
            // `*` 是通配符、不是产品 token，所以这里是**精确比较**，
            // 不像上面的 UA 名那样做大小写折叠。
            if g.agents.iter().any(|a| a == "*") {
                matched.extend(g.rules.iter());
            }
        }
    }

    // 最长匹配优先；同长度时 Allow 优先。
    let mut best: Option<(usize, bool)> = None;
    for (allow, pattern) in matched {
        // `Disallow:` 空值 = 不限制任何路径，跳过
        if pattern.is_empty() {
            continue;
        }
        if !glob_match(pattern, path) {
            continue;
        }
        // 规则长度按**原始模式**的字符数算，不按编码后的：
        // 按 Google 口径，`*` 与 `$` 各算 1 个字符；
        // RFC 9309 的「most octets」口径只在规则含非 ASCII 时才与之有差异，
        // 这里保持 Google 口径。别改成 `len()`（字节数）——
        // 那会让含中文的规则长度虚高，最长匹配的排序结果就变了。
        let len = pattern.chars().count();
        match best {
            None => best = Some((len, *allow)),
            Some((best_len, best_allow)) => {
                if len > best_len || (len == best_len && *allow && !best_allow) {
                    best = Some((len, *allow));
                }
            }
        }
    }
    match best {
        Some((_, allow)) => allow,
        None => true,
    }
}

/// 按状态码与正文决定某个路径是否允许抓取。
///
/// 抽成**纯函数**是为了让整张状态码矩阵**不用开网络**就能测。
fn decide(status: u16, body: &str, path: &str) -> bool {
    match status {
        // 正常拿到 robots.txt → 按规则判定。
        200..=299 => is_allowed(body, path),
        // 服务器明确拒绝（`401` / `403`）与被限流（`429`）→ 不允许。
        401 | 403 | 429 => false,
        // 服务端错误 → RFC 9309 §2.3.1.4：robots.txt 因服务端错误不可达时
        // 按完全禁止处理。`5xx` / `429` 恰恰是「对方在限流或封禁」的时刻，
        // 继续抓是最不该发生的行为。
        500..=599 => false,
        // `404` / `410`（没有 robots.txt）与其它 `4xx`（资源不存在）→ 没有限制。
        400..=499 => true,
        // 重定向：reqwest 默认已跟随跳转，落到这里说明没有规则可依。
        300..=399 => true,
        // `1xx` 等没见过的状态码：不据此拒绝。
        _ => true,
    }
}

/// 取缓存。
fn cache() -> &'static RwLock<HashMap<String, (String, Instant)>> {
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// 取缓存里的 robots.txt 正文（未命中或已过期返回 `None`）。
fn cache_get(origin: &str) -> Option<String> {
    {
        let map = cache().read().unwrap_or_else(|e| e.into_inner());
        let (rules, at) = map.get(origin)?;
        if at.elapsed() < ROBOTS_CACHE_TTL {
            return Some(rules.clone());
        }
        // 过期了 → 落到下面把它清掉。
    }
    // **必须先释放读锁再拿写锁**：`std::sync::RwLock` 不可重入，
    // 同一线程持着读锁再去拿写锁会**死锁**。
    let mut map = cache().write().unwrap_or_else(|e| e.into_inner());
    // 只删「确实还是过期」的那一条——可能已经被别人换成新的了。
    if map
        .get(origin)
        .is_some_and(|(_, at)| at.elapsed() >= ROBOTS_CACHE_TTL)
    {
        map.remove(origin);
    }
    None
}

/// 写回缓存。
fn cache_put(origin: &str, rules: &str) {
    let mut map = cache().write().unwrap_or_else(|e| e.into_inner());
    map.insert(origin.to_string(), (rules.to_string(), Instant::now()));
}

/// 清空 robots.txt 缓存。**仅测试用**。
#[cfg(test)]
pub(crate) fn clear_cache() {
    cache().write().unwrap_or_else(|e| e.into_inner()).clear();
}

/// 取某个地址的 robots.txt 并判定路径是否被允许。
///
/// **状态码口径**：
///
/// | 响应 | 判定 | 理由 |
/// |---|---|---|
/// | `2xx` | 按规则判定 | 正常拿到 robots.txt |
/// | `404` / `410` | 允许 | 没有 robots.txt = 没有限制 |
/// | 其它 `4xx` | 允许 | 资源不存在 = 无限制 |
/// | `401` / `403` | **拒绝** | 服务器明确拒绝 |
/// | `429` | **拒绝** | 被限流 |
/// | `5xx` | **拒绝** | 服务端错误 → RFC 9309 §2.3.1.4「完全禁止」 |
/// | `3xx` | 允许 | reqwest 默认已跟随跳转，没有规则可依 |
/// | 网络错误 | 允许 + `warn` | 见下 |
///
/// **网络错误时放行是有意偏离 RFC 9309 §2.3.1.4**（那里要求不可达时完全禁止）：
/// 走到这里多半是**自己这边**断网 / 超时，fail-closed 会让整轮采集颗粒无收，
/// 与产品目标冲突。对方站点真的挂了，那是下一轮的事。
///
/// **跨主机重定向是简化处理**：RFC 9309 §2.3.1.2 要求重定向后
/// 「in the context of the initial authority」套用规则；`reqwest` 默认跟随跳转，
/// 所以 `a.com/robots.txt` 跳到 `b.com/robots.txt` 时，
/// 我们会把 b.com 的规则套到 a.com 上。这有意保留：跨主机跳 robots.txt 极罕见，
/// 且影响方向偏保守（多禁一点，不漏抓被禁路径）。
pub async fn check(url: &str) -> Result<bool, String> {
    let (origin, _host, path) = http::split_url(url)?;

    // 同一 origin 的多个源只取一次 robots.txt。
    if let Some(rules) = cache_get(&origin) {
        return Ok(is_allowed(&rules, &path));
    }

    let robots_url = format!("{origin}/robots.txt");
    match http::get(&robots_url).await {
        Ok(resp) => {
            let status = resp.status;
            let body = resp.text();
            if (300..400).contains(&status) {
                tracing::debug!("robots.txt 返回重定向状态码 {status}，按允许处理: {robots_url}");
            }
            // 只缓存「确定的答案」：`2xx`（拿到规则）与 `404` / `410`（确定没有）。
            // `401` / `403` / `429` / `5xx` **不缓存**——
            // Cloudflare 的一次临时 403 不该把整个域名封禁一小时。
            //
            // 正文超过 `ROBOTS_CACHE_MAX_BYTES` 也**不缓存**（照样判定）：
            // 缓存是无上限的内存占用，50 个 origin 最坏就是几十 MB。
            if (200..300).contains(&status) {
                if body.len() <= ROBOTS_CACHE_MAX_BYTES {
                    cache_put(&origin, &body);
                }
            } else if status == 404 || status == 410 {
                // 没有 robots.txt → 缓存空正文（等价于「没有任何规则」）。
                cache_put(&origin, "");
            }
            Ok(decide(status, &body, &path))
        }
        Err(e) => {
            tracing::warn!("获取 robots.txt 失败，按允许处理: {robots_url} ({e})");
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::http::tests::GLOBAL_LOCK;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};

    #[test]
    fn no_rules_means_allowed() {
        assert!(is_allowed("", "/feed.xml"));
        assert!(is_allowed("User-agent: *\n", "/feed.xml"));
    }

    #[test]
    fn wildcard_group_disallows_prefix() {
        let rules = "User-agent: *\nDisallow: /private\n";
        assert!(!is_allowed(rules, "/private/feed.xml"));
        assert!(is_allowed(rules, "/public/feed.xml"));
    }

    /// 精确匹配的 UA 组**优先于** `*` 组。
    ///
    /// 这条同时钉住了**大小写**：UA 行在解析时统一转成了小写，
    /// 而 `UA_TOKEN` 是驼峰的 `"LumenPersonIP"`——
    /// 比较时若不忽略大小写，精确组永远匹配不上，会一路掉到 `*` 组，
    /// 第一条断言立刻红。
    #[test]
    fn exact_agent_group_wins_over_wildcard() {
        let rules = "User-agent: *\nDisallow: /\n\nUser-agent: LumenPersonIP\nDisallow: /nope\n";
        assert!(is_allowed(rules, "/feed.xml"), "精确组放行时应允许");
        assert!(!is_allowed(rules, "/nope/x"), "精确组禁止时应拒绝");
    }

    /// 散落在多个组里的同名 UA，规则要**合并**（RFC 9309 §2.2.2）。
    ///
    /// 只取第一个组的话，后面的 `Disallow` 会被整条漏掉——
    /// 而「多个 `User-agent: *` 组」在真实站点的 robots.txt 里并不罕见。
    #[test]
    fn same_agent_groups_are_merged() {
        let rules = "User-agent: *\nDisallow: /a\n\nUser-agent: *\nDisallow: /b\n";
        assert!(!is_allowed(rules, "/a/x"), "第一个组的规则要生效");
        assert!(!is_allowed(rules, "/b/x"), "第二个组的规则也要生效");
    }

    /// 最长匹配优先。
    #[test]
    fn longest_match_wins() {
        let rules = "User-agent: *\nDisallow: /a\nAllow: /a/b\n";
        assert!(!is_allowed(rules, "/a/x"));
        assert!(is_allowed(rules, "/a/b/x"));
    }

    /// 长度相同时 Allow 优先。
    #[test]
    fn allow_wins_on_tie() {
        let rules = "User-agent: *\nDisallow: /x\nAllow: /x\n";
        assert!(is_allowed(rules, "/x/y"));
    }

    /// `Disallow:` 空值 = 不限制任何路径。
    #[test]
    fn empty_disallow_allows_everything() {
        let rules = "User-agent: *\nDisallow:\n";
        assert!(is_allowed(rules, "/anything"));
    }

    #[test]
    fn wildcard_pattern_matches() {
        let rules = "User-agent: *\nDisallow: /*.xml\n";
        assert!(!is_allowed(rules, "/feed.xml"));
        assert!(is_allowed(rules, "/feed.json"));
    }

    #[test]
    fn dollar_anchor_matches_exactly() {
        let rules = "User-agent: *\nDisallow: /exact$\n";
        assert!(!is_allowed(rules, "/exact"));
        assert!(is_allowed(rules, "/exact/more"));
    }

    /// 注释不生效。
    #[test]
    fn comments_are_ignored() {
        let rules = "# Disallow: /\nUser-agent: *\nAllow: /\n";
        assert!(is_allowed(rules, "/feed.xml"));

        // 行尾注释不能被当成路径的一部分。
        // 不剥注释时值会变成 "/x # 仅公开目录"，前缀匹配 "/x/y" 失败 → 变成放行 → 这条断言红。
        assert!(!is_allowed(
            "User-agent: *\nDisallow: /x # 仅公开目录\n",
            "/x/y"
        ));
    }

    /// 连续多个 User-agent 行属于同一组。
    #[test]
    fn consecutive_user_agent_lines_share_a_group() {
        let rules = "User-agent: LumenPersonIP\nUser-agent: OtherBot\nDisallow: /x\n";
        assert!(!is_allowed(rules, "/x/y"));
    }

    // ---- 规则归一化与分组边界 ----

    /// 精确组**一条有效规则都没有**时，不能把 `*` 组整条忽略。
    ///
    /// 这条守的是「实打实违反 robots.txt」：
    /// 精确组存在但没规则 → 应当退回 `*` 组，`*` 组的 `Disallow` 必须生效。
    /// 少了这个判断，`/private/feed.xml` 会被判为允许 → 采集器抓到了本应被禁的路径。
    #[test]
    fn exact_group_without_rules_falls_back_to_wildcard() {
        // 末尾的精确组一条规则都没有。
        let rules = "User-agent: *\nDisallow: /private\n\nUser-agent: LumenPersonIP\n";
        assert!(
            !is_allowed(rules, "/private/feed.xml"),
            "精确组没有规则时，`*` 组的禁用必须生效"
        );
        assert!(is_allowed(rules, "/public/feed.xml"));

        // 精确组只有一条空值 `Disallow:` → 它**就是**针对我们的放行声明，
        // 匹配到了就只看它，`*` 组不适用。
        let rules = "User-agent: *\nDisallow: /private\n\nUser-agent: LumenPersonIP\nDisallow:\n";
        assert!(
            is_allowed(rules, "/private/feed.xml"),
            "精确组显式放行时，`*` 组不适用"
        );
    }

    /// 精确组里的**空值 `Disallow:`** 是「放行这个 agent 的全部路径」的标准写法
    /// （RFC 9309 与 Google 同款语义）。
    ///
    /// 站点专门点名我们、明确说「你随便抓」，我们就必须真的能抓到：
    /// 匹配到精确组就只看它，`*` 组不适用（RFC 9309 §2.2.2）。
    ///
    /// 这条与 `exact_group_without_rules_falls_back_to_wildcard` 是一对：
    /// **一条规则都没有** = 站点对我们什么都没说 → 退回 `*` 组；
    /// **有一条空值 `Disallow:`** = 站点明说「对你没有限制」→ 只看它。
    #[test]
    fn exact_group_with_empty_disallow_grants_access() {
        // 站点点名白名单我们，同时用 `*` 组禁掉全站。
        let rules = "User-agent: *\nDisallow: /\n\nUser-agent: LumenPersonIP\nDisallow:\n";
        assert!(
            is_allowed(rules, "/feed.xml"),
            "站点点名白名单我们时，必须真的抓得到"
        );
        assert!(
            is_allowed(rules, "/private/feed.xml"),
            "精确组显式放行时，`*` 组的全站禁用不适用"
        );

        // 反过来：精确组**没有**规则时，站点什么都没说 → 退回 `*` 组。
        let rules = "User-agent: *\nDisallow: /\n\nUser-agent: LumenPersonIP\n";
        assert!(
            !is_allowed(rules, "/feed.xml"),
            "精确组没说话时，`*` 组的全站禁用必须生效"
        );
    }

    /// 出现在任何 user-agent 行之前的规则没有归属，按 RFC 应被忽略。
    #[test]
    fn rules_before_user_agent_are_ignored() {
        let rules = "Disallow: /\nUser-agent: *\n";
        assert!(is_allowed(rules, "/feed.xml"), "无归属的规则不应生效");

        // 后面这个组有自己的规则，无归属的规则也不能混进来。
        //
        // **两条规则必须长度不等**：长度相同会走「同长度 Allow 优先」的平局规则，
        // 就算泄漏了也照样放行 —— 那样这条断言就是恒绿假阳性。
        // 这里 `/private`（8 字符）比 `/`（1 字符）长：一旦泄漏，它会赢 → 断言红。
        let rules = "Disallow: /private\nUser-agent: *\nAllow: /\n";
        assert!(
            is_allowed(rules, "/private/x"),
            "无归属的规则不应混进后面的组"
        );
    }

    /// `$` 与 `*` 组合：锚点要求**整个路径**都以 `.xml` 结尾。
    #[test]
    fn dollar_and_star_combined() {
        let rules = "User-agent: *\nDisallow: /*.xml$\n";
        assert!(!is_allowed(rules, "/feed.xml"), "应以 .xml 结尾才算命中");
        assert!(
            is_allowed(rules, "/feed.xml?x=1"),
            "带查询串时路径不再以 .xml 结尾，不算命中"
        );
    }

    /// 规则侧的**非 ASCII** 必须归一化成百分号编码，否则永远匹配不上 URL 侧。
    ///
    /// URL 侧的 path 一定是编码过的（`https://a.com/私密` → `/%E7%A7%81%E5%AF%86`），
    /// 规则侧不跟着编码 → 该禁的路径被判为允许 → 静默违反 robots.txt。
    #[test]
    fn non_ascii_rule_matches_percent_encoded_path() {
        let rules = "User-agent: *\nDisallow: /私密\n";
        assert!(
            !is_allowed(rules, "/%E7%A7%81%E5%AF%86"),
            "非 ASCII 规则应匹配编码后的路径"
        );
        assert!(is_allowed(rules, "/public"), "别的路径不应受影响");

        // 裸空格同理：`Disallow: /a b` 要能挡住 `/a%20b`。
        let rules = "User-agent: *\nDisallow: /a b\n";
        assert!(!is_allowed(rules, "/a%20b"));
    }

    /// URL 侧确实把 `^` 编成 `%5E`——归一化规则的前提。
    ///
    /// 前提钉死了，规则侧才敢把 `^` 加进 path 编码集：
    /// 若 `url` 不编 `^`，规则侧跟着编反而会**制造**新的 fail-open。
    #[test]
    fn url_side_percent_encodes_caret() {
        let (_, _, path) = http::split_url("https://a.com/a^b").expect("拆解");
        assert_eq!(path, "/a%5Eb");
    }

    /// `^` 必须**两侧都编**：规则 `Disallow: /a^b` 要能挡住 URL 侧的 `/a%5Eb`。
    #[test]
    fn caret_rule_matches_percent_encoded_path() {
        assert!(
            !is_allowed("User-agent: *\nDisallow: /a^b\n", "/a%5Eb"),
            "`^` 规则必须匹配编码后的路径"
        );
        // 别的路径不受影响。
        assert!(is_allowed("User-agent: *\nDisallow: /a^b\n", "/ab"));
    }

    /// URL 侧确实是非 ASCII 百分号编码的——上面那条规则的前提。
    #[test]
    fn url_side_percent_encodes_non_ascii() {
        let (_, _, path) = http::split_url("https://a.com/私密").expect("拆解");
        assert_eq!(path, "/%E7%A7%81%E5%AF%86");
    }

    /// `glob_match` 的边界：纯通配、连续通配、锚点与通配组合。
    #[test]
    fn glob_match_edge_cases() {
        // 纯 `*`：匹配一切。
        assert!(glob_match("*", "/anything"));
        assert!(glob_match("*", "/"));

        // 连续两个 `*`：中间的段可以为空。
        assert!(glob_match("/a**b", "/aXXb"));
        assert!(!glob_match("/a**b", "/aXXc"));

        // 锚点 + 前缀通配：整个路径必须以 `.xml` 结尾。
        assert!(glob_match("*.xml$", "/feed.xml"));
        assert!(!glob_match("*.xml$", "/feed.xml?x=1"));

        // 锚点 + 中间通配。
        assert!(glob_match("/a*b$", "/aXb"));
        assert!(!glob_match("/a*b$", "/aXbC"));
    }

    // ---- 状态码矩阵（纯函数，不开网络） ----

    /// `2xx` → 按规则判定。
    #[test]
    fn decide_2xx_uses_rules() {
        let body = "User-agent: *\nDisallow: /private\n";
        assert!(!decide(200, body, "/private/x"), "2xx 要按规则判定");
        assert!(decide(200, body, "/public/x"), "2xx 要按规则判定");
        assert!(!decide(204, body, "/private/x"), "2xx 整段都按规则判定");
    }

    /// `404` / `410` → 没有 robots.txt → 允许。
    #[test]
    fn decide_missing_robots_allows() {
        assert!(decide(404, "", "/private/x"));
        assert!(decide(410, "", "/private/x"));
    }

    /// 其它 `4xx`（资源不存在）→ 允许。
    #[test]
    fn decide_other_4xx_allows() {
        assert!(decide(400, "", "/private/x"));
        assert!(decide(404, "", "/private/x"));
        assert!(decide(451, "", "/private/x"));
    }

    /// `401` / `403` → 服务器明确拒绝 → 不允许。
    #[test]
    fn decide_unauthorized_denies() {
        assert!(!decide(401, "", "/private/x"));
        assert!(!decide(403, "", "/private/x"));
    }

    /// `429` → 被限流 → 不允许。
    #[test]
    fn decide_rate_limited_denies() {
        assert!(!decide(429, "", "/private/x"));
    }

    /// `5xx` → 服务端错误 → 按 RFC 9309 §2.3.1.4 完全禁止。
    #[test]
    fn decide_server_error_denies() {
        assert!(!decide(500, "", "/private/x"));
        assert!(!decide(503, "", "/private/x"));
        assert!(!decide(599, "", "/private/x"));
    }

    /// `3xx` → 没有规则可依 → 允许。
    #[test]
    fn decide_redirect_allows() {
        assert!(decide(301, "", "/private/x"));
        assert!(decide(304, "", "/private/x"));
    }

    // ---- 走网络的判定 ----

    /// `2xx` + 有 `Disallow` 规则 → 被禁的路径确实被挡住。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_blocks_path_disallowed_by_rules() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        let body = b"User-agent: *\nDisallow: /private\n";
        let server = start_fake_server(vec![response(200, body)], 1, Duration::from_millis(100));
        let url = format!("http://{}/private/feed.xml", server.addr);

        let allowed = check(&url).await.expect("判定不应出错");
        let count = server.handle.join().expect("假服务不应 panic");
        // 先把全局状态恢复，再断言：断言失败时也不会污染别的用例。
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert_eq!(count, 1, "应只请求一次 robots.txt");
        assert!(!allowed, "被 Disallow 命中的路径不应允许");
    }

    /// `404` → 没有 robots.txt → 允许。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_allows_when_robots_missing() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        let server = start_fake_server(vec![response(404, b"")], 1, Duration::from_millis(100));
        let url = format!("http://{}/private/feed.xml", server.addr);

        let allowed = check(&url).await.expect("判定不应出错");
        let _ = server.handle.join();
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert!(allowed, "没有 robots.txt 时应允许");
    }

    /// `403` → 服务器明确拒绝 → 不允许。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_denies_when_server_refuses() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        let server = start_fake_server(vec![response(403, b"")], 1, Duration::from_millis(100));
        let url = format!("http://{}/feed.xml", server.addr);

        let allowed = check(&url).await.expect("判定不应出错");
        let _ = server.handle.join();
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert!(!allowed, "服务器明确拒绝时不应允许");
    }

    /// `500` → 服务端错误 → 不允许（新口径）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_denies_when_server_errors() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        let server = start_fake_server(vec![response(500, b"")], 1, Duration::from_millis(100));
        let url = format!("http://{}/feed.xml", server.addr);

        let allowed = check(&url).await.expect("判定不应出错");
        let _ = server.handle.join();
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert!(!allowed, "服务端错误时不应允许");
    }

    /// 网络错误 → 允许（有意偏离 RFC，怕整轮采集颗粒无收）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_allows_on_network_error() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        // 占一个端口再立刻放开：连过去一定是「连接被拒」。
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
        let port = listener.local_addr().expect("读本地地址").port();
        drop(listener);
        let url = format!("http://127.0.0.1:{port}/feed.xml");

        let allowed = check(&url).await.expect("网络错误不算判定失败");
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert!(allowed, "网络错误按允许处理");
    }

    /// 同一 origin 连续调两次 → 假服务只应收到 **1 个请求**。
    ///
    /// 这是缓存的价值所在：50 个同域名的源若各取一次 robots.txt，
    /// 光限速（按 host 分桶、间隔 2 秒）就吃掉 100 秒。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_caches_robots_by_origin() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        let body = b"User-agent: *\nDisallow: /private\n";
        // grace 给足：万一第二次请求真的发出去了，得被这个假服务数出来。
        let server = start_fake_server(vec![response(200, body)], 1, Duration::from_millis(600));
        let url = format!("http://{}/feed.xml", server.addr);

        let first = check(&url).await.expect("第一次判定不应出错");
        let second = check(&url).await.expect("第二次判定不应出错");
        let count = server.handle.join().expect("假服务不应 panic");
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert!(first, "允许的路径应放行");
        assert!(second, "缓存命中后的判定结果应一致");
        assert_eq!(
            count, 1,
            "同一 origin 只应取一次 robots.txt，实际收到 {count} 次"
        );
    }

    /// 超过缓存上限的正文：**照常判定，但不缓存**。
    ///
    /// 缓存是无上限的内存占用，50 个 origin 最坏就是几十 MB。
    /// 这条同时验证两件事：判定没被跳过（被禁路径仍被挡住）、
    /// 以及正文确实没进缓存（第二次仍然发请求）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_does_not_cache_oversized_robots() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        let body = format!(
            "User-agent: *\nDisallow: /private\n# {}\n",
            "x".repeat(600 * 1024)
        );
        assert!(
            body.len() > ROBOTS_CACHE_MAX_BYTES,
            "测试正文必须超过缓存上限"
        );
        let resp = response(200, body.as_bytes());
        let server =
            start_fake_server(vec![resp.clone(), resp.clone()], 2, Duration::from_millis(300));
        let url = format!("http://{}/private/feed.xml", server.addr);

        let first = check(&url).await.expect("第一次判定不应出错");
        let second = check(&url).await.expect("第二次判定不应出错");
        let count = server.handle.join().expect("假服务不应 panic");
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert!(!first, "超限正文也要照常判定：被禁路径应被挡住");
        assert!(!second, "超限正文也要照常判定：被禁路径应被挡住");
        assert_eq!(count, 2, "超限的正文不应进缓存，第二次仍要发请求");
    }

    /// 过期条目会从缓存里被清掉，不是一直赖着。
    #[test]
    fn cache_drops_expired_entries() {
        clear_cache();
        // 塞一条两小时前的条目（TTL 是一小时）。
        let origin = "http://expired.example";
        cache().write().unwrap_or_else(|e| e.into_inner()).insert(
            origin.to_string(),
            (
                "User-agent: *\n".to_string(),
                Instant::now() - Duration::from_secs(7200),
            ),
        );
        assert_eq!(cache().read().unwrap_or_else(|e| e.into_inner()).len(), 1);

        // 读一次（未命中）→ 过期条目应被清掉。
        assert!(cache_get(origin).is_none());
        assert_eq!(
            cache().read().unwrap_or_else(|e| e.into_inner()).len(),
            0,
            "过期条目应从缓存里清掉"
        );
        clear_cache();
    }

    // ---- 假 HTTP 服务 ----

    /// accept 一个连接，并把它**改回阻塞模式**。
    ///
    /// **Windows 上必须这么干**：非阻塞监听 socket accept 出来的连接
    /// 会**继承**非阻塞标志（Unix 上不继承）。
    /// 不改回来的话，`read()` 在数据还没到时立刻返回 `WouldBlock`——
    /// 服务端于是读不到请求头、提前把响应甩出去再把连接一关，
    /// 客户端拿到 `ConnectionReset`（10054），
    /// 整套 robots 用例随机变红（而且只在跑全套、机器忙的时候才复现）。
    fn accept_blocking(listener: &TcpListener) -> std::io::Result<TcpStream> {
        let (stream, _) = listener.accept()?;
        stream.set_nonblocking(false)?;
        Ok(stream)
    }

    /// 假服务：按顺序回放 `responses` 里的 raw 报文，并记录收到的请求数。
    struct FakeServer {
        addr: SocketAddr,
        handle: std::thread::JoinHandle<usize>,
    }

    /// 启动假 HTTP 服务。
    ///
    /// 回放 `responses` 里的 raw 报文（按收到的请求顺序取，取完了回 404）。
    ///
    /// `expect` = **期望收到的请求数**；`grace` = 收够之后**再多等多久**，
    /// 用来发现「本来不该发生的额外请求」——缓存那条用例就靠它。
    ///
    /// **为什么按「请求数」收摊，而不是按「时长」收摊**：
    /// 按时长收摊是 flaky 的根源。第二个请求要等第一个响应**整个读完**
    /// 才发得出来；而那个响应有 600 KiB，机器一忙读它就要几百毫秒——
    /// 固定时长一到，监听 socket 就被关掉了，客户端拿到「连接被拒」，
    /// 判定于是变成「放行」，测试时绿时红，**而生产代码没问题**。
    /// 按 `expect` 收摊，服务会**一直开到请求收够为止**，这条竞态就没了。
    fn start_fake_server(
        responses: Vec<Vec<u8>>,
        expect: usize,
        grace: Duration,
    ) -> FakeServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
        listener.set_nonblocking(true).expect("设为非阻塞");
        let addr = listener.local_addr().expect("读本地地址");
        let handle = std::thread::spawn(move || {
            let mut count = 0usize;
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut last_hit = Instant::now();
            while Instant::now() < deadline {
                match accept_blocking(&listener) {
                    Ok(mut stream) => {
                        count += 1;
                        last_hit = Instant::now();
                        let resp = responses
                            .get(count - 1)
                            .cloned()
                            .unwrap_or_else(|| response(404, b""));
                        std::thread::spawn(move || {
                            // 读超时给足：请求头可能晚一点才到。
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                            // 写超时给足：600 KiB 的正文在机器忙的时候
                            // 写不完就断，客户端会拿到「响应内容不完整」。
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                            // 先把请求头读完再回，否则客户端可能收到 RST。
                            if !read_request_head(&mut stream) {
                                // 没读到请求头（对端连上就断了）→ 不回任何东西。
                                // 回一个响应反而会让客户端拿到一个来路不明的应答。
                                return;
                            }
                            let _ = stream.write_all(&resp);
                            let _ = stream.flush();
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        // 收够期望的请求之后，再等一小段时间没有新连接就收摊：
                        // 这样「本来不该发生的额外请求」会被数出来，
                        // 而不必等到 deadline（15 秒）才结束。
                        //
                        // **判据是 `count >= expect`，不是「时间到了」**——
                        // 见上面的注释：按时长收摊会让慢请求的用例随机变红。
                        if count >= expect && last_hit.elapsed() > grace {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            count
        });
        FakeServer { addr, handle }
    }

    /// 构造一个带 `Content-Length` 的 raw 响应。
    fn response(status: u16, body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: text/plain; charset=utf-8\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    /// 读到 HTTP 请求头结束（`\r\n\r\n`）为止。
    ///
    /// 返回**是否真的读到了一份请求头**：
    /// 对端连上就断了、或读超时，都算「没读到」——
    /// 这时候服务端不能回任何东西（回了就是给客户端一个来路不明的应答，
    /// 还可能把它顶成 RST）。
    fn read_request_head(stream: &mut TcpStream) -> bool {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => return false,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        return true;
                    }
                }
                Err(_) => return false,
            }
        }
    }

    /// 假服务 accept 出来的连接必须是**阻塞**模式。
    ///
    /// **回归测试**：Windows 上非阻塞监听 socket accept 出来的连接
    /// 会继承非阻塞标志。曾经因为没改回来，`read()` 在请求还没到时
    /// 立刻返回 `WouldBlock` → 服务端读不到请求头就提前回响应并断开
    /// → 客户端拿到 `ConnectionReset`（10054）→ robots 用例随机变红，
    /// 而且只在跑全套、机器忙的时候才复现（最难查的那种）。
    ///
    /// **怎么验「阻塞」**：设一个 300ms 的读超时，在没有数据时读一次——
    /// 阻塞 socket 会一直等到超时（耗时 ≈300ms），
    /// 非阻塞 socket 会**立刻**返回 `WouldBlock`（耗时 ≈0）。
    #[test]
    fn accepted_connection_is_switched_back_to_blocking() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
        listener.set_nonblocking(true).expect("设为非阻塞");
        let addr = listener.local_addr().expect("读本地地址");
        // 连上但什么都不发——服务端那边就没有请求头可读。
        let _client = TcpStream::connect(addr).expect("连接");

        let mut stream = accept_blocking(&listener).expect("接受连接");
        let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
        let started = Instant::now();
        let r = stream.read(&mut [0u8; 1]);
        let elapsed = started.elapsed();

        assert!(r.is_err(), "没有数据时读应失败（超时），实际: {r:?}");
        assert!(
            elapsed >= Duration::from_millis(200),
            "读应阻塞到超时，而不是立刻返回——非阻塞 socket 会立刻返回 WouldBlock。实际耗时: {elapsed:?}"
        );
    }
}
```

- [ ] **Step 2: 注册模块**

`src-tauri/src/infra/mod.rs` 加上 `pub mod robots;`。

- [ ] **Step 3: 跑测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml infra::robots
```

Expected: PASS（35 条）

> **必须先注册再跑测试**：没在 `infra/mod.rs` 里 `pub mod` 声明的 `.rs` 文件
> **根本不会被 rustc 编译**，测试命令会匹配到 **0 条测试**、打印 `ok`——
> **静默空跑**，看着像通过，其实什么都没测。
> 认这条：**输出里的 passed 条数必须等于预期数**，不是「命令退出码为 0」。

- [ ] **Step 4: 跑全量测试并提交**

```bash
cargo test --manifest-path src-tauri/Cargo.toml
git add src-tauri/src/infra/robots.rs src-tauri/src/infra/mod.rs
git commit -m "feat(infra): robots.txt 解析与判定"
```

Expected: 全绿（基线 193 + 本任务 35 = **228 条**）

---

## Task 8: `domain/collector.rs` —— 采集编排

**分层提醒**：`domain/**` 不得 `use tauri::`。所以采集的**编排循环放在 domain**，但用 `tokio::task::spawn_blocking`（而不是 `tauri::async_runtime::spawn_blocking`）做数据库调用——两者底层都是 tokio 的 blocking 池，而 domain 不该依赖 tauri。

**时间上限**：整个采集最多跑 `COLLECT_TIME_LIMIT_SECS = 180` 秒。超过就停下并把「已达上限」记进报告的错误列表——**不静默截断**，用户得知道素材没采全。

**一键停用**：跑的过程中把源 `enabled` 置 0，那一个源就会被跳过。实现方式是**处理每个源之前重新读一次它的当前状态**，而不是只在开始时读一遍。

**Files:**
- Create: `src-tauri/src/domain/collector.rs`
- Modify: `src-tauri/src/domain/mod.rs`
- Modify: `src-tauri/src/domain/source_config.rs`（补一个公开的 `get`）
- Modify: `src-tauri/src/models.rs`（加 `CollectReport`）

- [ ] **Step 1: 给 `source_config` 补一个公开的 `get`**

在 `src-tauri/src/domain/source_config.rs` 里，把私有的 `get_with` 改成公开的 `get`（并把内部调用处一并改名），或者直接追加：

```rust
/// 读取单个采集源。
pub fn get(pool: &DbPool, id: i64) -> Result<SourceConfig, String> {
    let conn = conn(pool)?;
    get_with(&conn, id)
}
```

> 采集器要在**处理每个源之前重新读一次**它的状态，这样用户在采集过程中把源停用就能生效。

- [ ] **Step 2: 给 `models.rs` 加 `CollectReport`**

在 `src-tauri/src/models.rs` 的 `Material` 结构体之后追加：

```rust
/// 一次采集的结果汇总。
///
/// 前端用它显示「采了几个源、抓了多少条、新增多少、更新多少」。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CollectReport {
    /// 处理的采集源数量。
    pub sources: i64,
    /// 抓到的条目总数。
    pub fetched: i64,
    /// 新入库的条数。
    pub inserted: i64,
    /// 更新已有素材的条数。
    pub updated: i64,
    /// 因为被停用而跳过的源数量。
    pub skipped: i64,
    /// 被单源条数上限（`MAX_ENTRIES_PER_SOURCE`）砍掉的条目数。
    ///
    /// 没有这个数，用户看到「抓到 300 条，新增 50 条」会以为另外 250 条丢了。
    pub truncated: i64,
    /// **出错的源**数量（不含系统级错误）。
    ///
    /// `errors` 里混着源级错误（某个源抓不到）与系统级错误
    /// （读源列表失败、撞上总时长上限），所以「N 个源出错」不能拿
    /// `errors.len()` 来数——那会把系统级问题说成源的问题。
    /// 用户会同时看到采集器的收尾文案与命令层的汇总文案，
    /// 两个数字必须同源同口径。
    pub failed_sources: i64,
    /// 出错的说明（一条源一条）。
    pub errors: Vec<String>,
}
```

- [ ] **Step 3: 写 `domain/collector.rs`**

创建 `src-tauri/src/domain/collector.rs`：

```rust
use std::time::{Duration, Instant};

use chrono::NaiveDateTime;
use feed_rs::model::Link;
use feed_rs::parser;

use crate::domain::{classify, fingerprint, material, score, source_config};
use crate::infra::db::{brief_db_error, conn, DbPool};
use crate::infra::{http, robots};
use crate::models::{CollectReport, Material, SourceConfig};

/// 单个源最多采集多少条。
///
/// 上限存在的理由：一个订阅源可能有几千条历史条目，全抓一遍既慢又没必要
/// （用户要的是**新**素材）。而且条目越多，单次采集的时长越容易撞上总时长上限。
pub const MAX_ENTRIES_PER_SOURCE: usize = 50;

/// 一次采集的总时长上限（秒）。
pub const COLLECT_TIME_LIMIT_SECS: u64 = 180;

/// 从 RSS / Atom 里解析出来的一条条目。
#[derive(Debug, Clone, PartialEq)]
pub struct FeedEntry {
    pub title: String,
    pub url: Option<String>,
    pub summary: Option<String>,
    pub content: Option<String>,
    /// 原文发布时间（`%Y-%m-%d %H:%M:%S`），解析不出来是 `None`。
    pub published_at: Option<String>,
}

/// 解析 feed 字节流为条目列表（**纯函数**，不联网）。
///
/// 支持 RSS 2.0 与 Atom（`feed-rs` 两种都认）。
pub fn parse_feed(bytes: &[u8]) -> Result<Vec<FeedEntry>, String> {
    let feed = parser::parse(bytes).map_err(|e| {
        // 英文原文只进日志，不进用户可见文案——
        // `CollectReport.errors` 会原样推给前端。
        tracing::debug!(error = %e, "解析订阅源失败");
        "订阅源返回的内容不是合法的 RSS/Atom".to_string()
    })?;
    let mut out = Vec::new();
    for entry in feed.entries {
        let title_raw = entry.title.map(|t| t.content);
        let summary_raw = entry.summary.map(|t| t.content);
        let content_raw = entry.content.and_then(|c| c.body);
        let url = pick_link(&entry.links);
        let published_at = entry
            .published
            .or(entry.updated)
            .and_then(|z| score::format_local(z.timestamp().as_second()));

        let title = title_raw
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .or_else(|| url.clone())
            .unwrap_or_else(|| "(无标题)".to_string());

        out.push(FeedEntry {
            title,
            url,
            summary: summary_raw
                .map(|s| classify::plain_text(&s))
                .filter(|s| !s.is_empty()),
            content: content_raw
                .map(|s| classify::plain_text(&s))
                .filter(|s| !s.is_empty()),
            published_at,
        });
    }
    Ok(out)
}

/// 挑条目的主链接。
///
/// 三级优先级：
///
/// 1. `rel = "alternate"`（Atom 惯例）；
/// 2. **无 `rel` 的**——但这一档**只对 RSS 2.0 有效**：
///    `feed-rs` 解析 Atom 时会把**缺失 `rel`** 的 link **默认成 `"alternate"`**
///    （见 `feed-rs-3.1.0/src/parser/atom/mod.rs` 的
///    `// Default "rel" to "alternate" if not set`），
///    所以 Atom 条目里「无 rel」的链接在第 1 档就被挑走了，**永远进不到这一档**。
///    RSS 2.0 的 `<link>` 没有 `rel` 属性，`feed-rs` 也不给它补，
///    于是它的 `rel` 恒为 `None`——这一档就是给 RSS 用的。
/// 3. 兜底取第一条：条目只有 `rel = "self"` 之类的链接时才会走到这里
///    （第 1 档不匹配、第 2 档也不匹配，因为 `rel` 不是 `None`）。
fn pick_link(links: &[Link]) -> Option<String> {
    links
        .iter()
        .find(|l| l.rel.as_deref() == Some("alternate"))
        .or_else(|| links.iter().find(|l| l.rel.is_none()))
        .or_else(|| links.first())
        .map(|l| l.href.trim().to_string())
        .filter(|h| !h.is_empty())
}

/// 把条目组装成待入库的素材（**纯函数**）。
pub fn build_materials(
    ip_id: i64,
    source: &SourceConfig,
    entries: &[FeedEntry],
    now: NaiveDateTime,
) -> Vec<Material> {
    entries
        .iter()
        .take(MAX_ENTRIES_PER_SOURCE)
        .map(|e| {
            // 标题与摘要都已是**纯文本**（`parse_feed` 用 `plain_text` 剥过），
            // 所以走纯文本入口——类型上不能传 HTML 进来。
            let category = classify::classify(
                classify::PlainText(&e.title),
                classify::PlainText(e.summary.as_deref().unwrap_or("")),
            );
            let hot = score::hot_score(source.weight, e.published_at.as_deref(), now);
            Material {
                id: 0,
                ip_id,
                source: source_config::KIND_RSS.to_string(),
                source_id: Some(source.id),
                url: e.url.clone(),
                title: e.title.clone(),
                summary: e.summary.clone(),
                content: e.content.clone(),
                category: Some(category.to_string()),
                hot_score: Some(hot),
                used_count: 0,
                fingerprint: Some(fingerprint::compute(
                    Some(source.id),
                    e.url.as_deref(),
                    &e.title,
                )),
                published_at: e.published_at.clone(),
                created_at: None,
            }
        })
        .collect()
}

/// 把素材写入数据库（**同步**，调用方负责放进 blocking 线程）。
///
/// 返回 `(新增数, 更新数)`。
///
/// **整批放在一个事务里**，三个理由：
/// - 只 fsync 一次，而不是每条一次（几十条素材的差别很明显）；
/// - 批要么全进要么全不进，不会留下「采了一半」的库；
/// - 「是否新增」的判定与写入在**同一个事务**里，与别的写入者不会打架
///   （SQLite 的写事务是串行的，`IMMEDIATE` 一上来就拿写锁，
///   不会出现「判定时不存在、写入时已被别人插进去」的竞态）。
///
/// 用 `Transaction::new_unchecked`（而不是 `conn.transaction()`）：
/// 它收 `&Connection`，不必把连接借成 `&mut`，而 `material::upsert`
/// 收的正是 `&rusqlite::Connection`——`&Transaction` 靠 deref 转换过去。
pub fn persist(pool: &DbPool, materials: &[Material]) -> Result<(usize, usize), String> {
    let conn = conn(pool)?;
    let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("开启写入事务失败: {}", brief_db_error(&e)))?;
    let mut inserted = 0usize;
    let mut updated = 0usize;
    for m in materials {
        let (_stored, is_new) = material::upsert(&tx, m)?;
        if is_new {
            inserted += 1;
        } else {
            updated += 1;
        }
    }
    tx.commit()
        .map_err(|e| format!("提交写入事务失败: {}", brief_db_error(&e)))?;
    Ok((inserted, updated))
}

/// 抓一个源：robots 判定 → 取内容 → 解析。
async fn fetch_source(source: &SourceConfig) -> Result<Vec<FeedEntry>, String> {
    if !robots::check(&source.url).await? {
        return Err(format!(
            "robots.txt 不允许抓取该路径，已跳过: {}",
            source.url
        ));
    }
    let resp = http::get(&source.url).await?;
    if resp.status >= 400 {
        return Err(format!(
            "采集源返回状态码 {}: {}",
            resp.status, source.url
        ));
    }
    parse_feed(&resp.bytes)
}

/// 跑一轮采集。
///
/// **进度事件契约**（`on_progress` 收到 `(百分比, 说明)`）：
///
/// - **正常结束** → `(100, "采集完成")`；
/// - **一条 RSS 源都没有** → `(100, "没有可采集的源")`；
/// - **撞上总时长上限** → `(100, "采集已停止：达到总时长上限")`；
/// - **有源出错** → `(100, "采集结束：有 N 个源出错")`；
/// - **读源列表失败** → `(0, "采集未能开始：读取采集源失败")` /
///   `(0, "采集未能开始：读取采集源任务失败")`。
///
/// **百分比一律停在 100**——前端靠 `done` 标志判断结束（`Progress.done` 的语义是
/// 「最后一条」），不靠百分比；所以中途撞上限、被掐断，也照样是 100。
///
/// **这几条的 `done` 都是 `false`**——终态的 `done = true` 事件**由调用方
/// （命令层）发**，因为只有调用方知道任务结果（成功还是失败、采到几条）。
/// 本函数只负责把「进度走到哪儿了」讲清楚。
///
/// 百分比是「**已开始**的源数」占比，**不是「已完成」**——
/// 最后一个源一开始进度条就到 100%，随后可能还要等几十秒（下载与解析都在那之后）。
///
/// **必须在 tokio 运行时里调用**：内部用 `tokio::task::spawn_blocking` 做数据库调用。
/// 应用的异步运行时就是 tokio（命令层的任务就跑在上面）；单元测试里用 `#[tokio::test]`。
///
/// **总时长上限**是生产值（`COLLECT_TIME_LIMIT_SECS`）；
/// 想跑别的上限用 `collect_all_with_limit`。
pub async fn collect_all<F>(pool: DbPool, ip_id: i64, on_progress: F) -> CollectReport
where
    F: FnMut(u8, &str) + Send + 'static,
{
    collect_all_with_limit(
        pool,
        ip_id,
        Duration::from_secs(COLLECT_TIME_LIMIT_SECS),
        on_progress,
    )
    .await
}

/// 跑一轮采集，**总时长上限可注入**。
///
/// **为什么要能注入**：上限写死成 180 秒时，「撞上限」这条分支在测试里
/// **根本跑不到**——把「已达上限」那两句文案改成别的字，**没有一条测试会红**。
/// 上限做成参数之后，测试能传一个**明确小于**某个源耗时的值，
/// 把「被掐断」这条分支真的走一遍（并顺带验「已入库的素材保不保留」）。
///
/// **上限的秒数要用实际注入的那个值**：写死 180 的话，
/// 注入「0 秒」的测试会看到「已达总时长上限（180 秒）」——与实际不符。
///
/// 进度事件契约与 `collect_all` **完全一致**（见那个函数的注释）。
pub async fn collect_all_with_limit<F>(
    pool: DbPool,
    ip_id: i64,
    limit: Duration,
    mut on_progress: F,
) -> CollectReport
where
    F: FnMut(u8, &str) + Send + 'static,
{
    let start = Instant::now();
    let mut report = CollectReport::default();
    // 是否因总时长上限被中途掐断——收尾文案要按它区分「采集完成」与「被停止」。
    let mut hit_time_limit = false;
    // 出错的**源**数。
    //
    // 不能拿 `report.errors.len()` 当它：`errors` 里混着**非源级**错误
    // （读源列表失败、撞时长上限这两条也进 `errors`），
    // 拿总数报出来会把「系统级问题」说成「N 个源出错」。
    let mut failed_sources = 0usize;

    // 列出全部源（含停用的）——处理每个源之前再复查它的当前状态。
    let sources: Vec<SourceConfig> = {
        let p = pool.clone();
        match tokio::task::spawn_blocking(move || source_config::list(&p)).await {
            Ok(Ok(v)) => v,
            Ok(Err(msg)) => {
                report.errors.push(format!("读取采集源失败: {msg}"));
                // 提前返回也要发一条终态进度——否则调用方（前端）只看到 0%，
                // 不知道采集是「没能开始」还是「卡住了」。
                on_progress(0, "采集未能开始：读取采集源失败");
                // 源列表都没读到，一个源都没处理过 → 出错的源是 0 个。
                // 仍然显式写一遍：命令层的汇总文案要拿这个数与本函数收尾的
                // 「N 个源出错」对齐，两边必须同源同口径。
                report.failed_sources = failed_sources as i64;
                return report;
            }
            Err(e) => {
                // `JoinError` 的原文是英文的，不许进用户可见的 `errors`——
                // 它会被 `summarize` 串成一整句给用户看。原始信息只进日志。
                report.errors.push(crate::error::blocked_task_failed("读取采集源", &e));
                on_progress(0, "采集未能开始：读取采集源任务失败");
                report.failed_sources = failed_sources as i64;
                return report;
            }
        }
    };

    // 百分比分母只算 **RSS 源**：非 RSS 源直接 `continue`，从不占 `done`，
    // 算进分母会让进度永远走不到 100%（最后靠兜底那条 100% 收尾）。
    let total = sources
        .iter()
        .filter(|s| s.kind == source_config::KIND_RSS)
        .count()
        .max(1);
    let mut done = 0usize;

    for source in sources {
        if source.kind != source_config::KIND_RSS {
            continue;
        }
        if start.elapsed() >= limit {
            report.errors.push(format!(
                "采集已达总时长上限（{} 秒），已停止",
                limit_secs(limit)
            ));
            hit_time_limit = true;
            break;
        }
        // 「处理过的源」——被停用而跳过的也算处理过（`skipped` 另计）。
        report.sources += 1;

        // 复查状态：用户在采集过程中把源停用了，就跳过它。
        //
        // **「读不到」与「读到但已停用」必须分成两条路**：
        // 连接池被占满 / 数据库忙 / 源被删掉，都会让这里读失败。
        // 若把读失败也当成「源被停用」，这个源会被计入 `skipped` 且**一条错误都不记**——
        // 命令层按 `errors` 是否为空判成败，于是任务被标成「成功」，
        // 用户却一条素材都没采到，而且**没有任何解释**。
        let live: Result<SourceConfig, String> = {
            let p = pool.clone();
            let id = source.id;
            match tokio::task::spawn_blocking(move || source_config::get(&p, id)).await {
                Ok(Ok(v)) => Ok(v),
                Ok(Err(e)) => Err(e),
                // blocking 任务本身失败（线程池炸了、任务被取消）也是「读不到」。
                // `JoinError` 的原文是英文的，不许进用户可见文案；原始信息只进日志。
                Err(e) => {
                    Err(crate::error::blocked_task_failed("读取源状态", &e))
                }
            }
        };
        match live {
            Ok(v) if v.enabled => {}
            Ok(_) => {
                // 读到后、确认它确实被停用了——这才是「跳过」。
                report.skipped += 1;
                done += 1;
                let pct = ((done * 100) / total) as u8;
                on_progress(pct, &format!("已跳过停用的源：{}", source.name));
                continue;
            }
            Err(msg) => {
                // 读不到源的状态——**记错误**，不算「跳过」。
                //
                // 这个源**没有**被计入 `report.skipped`（只有「读到且确实被停用」
                // 才算跳过），所以进度文案也不能说「已跳过」——进度说跳过、
                // 报告说 skipped = 0，两边对不上。改说「已放弃该源」。
                report.errors.push(format!("{}: 读取源状态失败——{msg}", source.name));
                failed_sources += 1;
                done += 1;
                let pct = ((done * 100) / total) as u8;
                on_progress(pct, &format!("读取源状态失败，已放弃该源：{}", source.name));
                continue;
            }
        }

        done += 1;
        let pct = ((done * 100) / total) as u8;
        on_progress(pct, &format!("正在采集：{}", source.name));

        match fetch_source(&source).await {
            Ok(entries) => {
                report.fetched += entries.len() as i64;
                let now = chrono::Local::now().naive_local();
                let materials = build_materials(ip_id, &source, &entries, now);
                // 单源条数上限砍掉的部分必须**报出来**：
                // 否则报告会写「抓到 300 条，新增 50 条」，用户以为丢了 250 条。
                report.truncated += truncated_count(entries.len(), materials.len());
                let p = pool.clone();
                let m = materials;
                match tokio::task::spawn_blocking(move || persist(&p, &m)).await {
                    Ok(Ok((ins, upd))) => {
                        report.inserted += ins as i64;
                        report.updated += upd as i64;
                    }
                    // `msg` 本身已经是完整的人话（"写入素材失败: 引用的数据不存在或已被删除"），
                    // 再套一层 "写入失败 " 就成了「写入失败 写入素材失败: …」。
                    Ok(Err(msg)) => {
                        report.errors.push(format!("{}: {msg}", source.name));
                        failed_sources += 1;
                    }
                    Err(e) => {
                        // 同上：`JoinError` 的英文原文只进日志，不进用户可见文案。
                        report.errors.push(format!(
                            "{}: {}",
                            source.name,
                            crate::error::blocked_task_failed("写入素材", &e)
                        ));
                        failed_sources += 1;
                    }
                }
            }
            Err(msg) => {
                report.errors.push(format!("{}: {msg}", source.name));
                failed_sources += 1;
            }
        }
    }

    // 收尾文案按**状态**取，不能一律「采集完成」：
    // - 一条源都没有 → 用户根本没配源，说「采集完成」是误导；
    // - 撞上总时长上限 → 是被**掐断**的，不是采完了；
    // - 有源出错 → 也得让用户知道有几个源没采成。
    //
    // 「撞上限」优先于「没有源」：源列表读得极慢（>180 秒）而撞上限时，
    // `report.sources` 还是 0（源还没轮到处理），此时说「没有可采集的源」
    // 会把「被掐断」说成「没配源」，比原来更糟。
    let final_text = if hit_time_limit {
        "采集已停止：达到总时长上限".to_string()
    } else if report.sources == 0 {
        "没有可采集的源".to_string()
    } else if failed_sources > 0 {
        format!("采集结束：有 {failed_sources} 个源出错")
    } else {
        "采集完成".to_string()
    };
    on_progress(100, &final_text);
    // 出错的源数写进报告：命令层的汇总文案要拿它来措辞，
    // 否则用户会先看到这里的「有 N 个源出错」、紧接着看到命令层的另一个数字。
    report.failed_sources = failed_sources as i64;
    report
}

/// 被单源条数上限砍掉的条目数。
///
/// 报告里必须有这个数：否则用户看到「抓到 300 条，新增 50 条」，
/// 会以为另外 250 条丢了。
fn truncated_count(entries_len: usize, materials_len: usize) -> i64 {
    entries_len.saturating_sub(materials_len) as i64
}

/// 把总时长上限渲染成「秒数」这几个字里的那个数。
///
/// **整数秒就渲染成整数**（180 秒 → `180`，不是 `180.0`），
/// 免得生产文案变成「已达总时长上限（180.0 秒）」。
/// 不到一秒的时限（小数）照实渲染（0.3 秒）——**不取整**，
/// 取整会把「0.3 秒」说成「0 秒」，与实际不符。
fn limit_secs(limit: Duration) -> String {
    let secs = limit.as_secs_f64();
    if secs.fract() == 0.0 {
        format!("{}", secs as u64)
    } else {
        format!("{secs}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RSS_SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>测试源</title>
    <link>https://example.com</link>
    <description>测试</description>
    <item>
      <title>踩坑实录</title>
      <link>https://example.com/a</link>
      <description>&lt;p&gt;这是&lt;b&gt;摘要&lt;/b&gt;&lt;/p&gt;</description>
      <pubDate>Tue, 01 Dec 2026 10:00:00 +0800</pubDate>
    </item>
    <item>
      <title>普通一篇</title>
      <link>https://example.com/b</link>
      <description>没有时间</description>
    </item>
  </channel>
</rss>"#;

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    fn seed_ip(pool: &DbPool) -> i64 {
        let c = conn(pool).expect("取连接");
        c.execute(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设')",
            [],
        )
        .expect("插入人设");
        c.last_insert_rowid()
    }

    /// 插入一个采集源，返回它的 id。
    ///
    /// **必须真的插一行**：`material.source_id` 有外键指向 `source_config(id)`，
    /// 而每条连接都开了 `PRAGMA foreign_keys = ON`——
    /// 引用一个不存在的 source_id 会直接撞外键约束，素材一条都写不进去。
    fn seed_source(pool: &DbPool, name: &str) -> i64 {
        let c = conn(pool).expect("取连接");
        c.execute(
            "INSERT INTO source_config (kind, name, url)
             VALUES ('rss', ?1, 'https://example.com/feed.xml')",
            rusqlite::params![name],
        )
        .expect("插入采集源");
        c.last_insert_rowid()
    }

    /// 造一个采集源实体（**不落库**）。
    fn source_stub(id: i64) -> SourceConfig {
        SourceConfig {
            id,
            kind: source_config::KIND_RSS.to_string(),
            name: "测试源".into(),
            url: "https://example.com/feed.xml".into(),
            category: None,
            weight: 1.0,
            enabled: true,
            created_at: None,
        }
    }

    fn now() -> NaiveDateTime {
        NaiveDateTime::parse_from_str("2026-12-10 12:00:00", score::TS_FORMAT).unwrap()
    }

    #[test]
    fn parse_feed_reads_titles_links_and_summaries() {
        let entries = parse_feed(RSS_SAMPLE.as_bytes()).expect("解析");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "踩坑实录");
        assert_eq!(entries[0].url.as_deref(), Some("https://example.com/a"));
        assert!(entries[0].summary.as_deref().unwrap().contains("这是"));
    }

    /// 摘要里的 HTML 要转成纯文本再存。
    #[test]
    fn summaries_are_stripped_to_plain_text() {
        let entries = parse_feed(RSS_SAMPLE.as_bytes()).expect("解析");
        let s = entries[0].summary.as_deref().unwrap();
        assert!(!s.contains("<b>"), "摘要应转成纯文本，实际: {s}");
    }

    /// 解析出了发布时间。
    #[test]
    fn published_at_is_parsed() {
        let entries = parse_feed(RSS_SAMPLE.as_bytes()).expect("解析");
        let p = entries[0].published_at.as_deref().expect("应解析出发布时间");
        assert_eq!(p.len(), 19, "格式应为 YYYY-MM-DD HH:MM:SS，实际: {p}");
        assert!(entries[1].published_at.is_none(), "没有 pubDate 时应为 None");
    }

    #[test]
    fn parse_feed_rejects_garbage() {
        // 注意：不能用 `b"这不是 xml"`——字节串字面量只允许 ASCII，
        // 非 ASCII 会直接编译报错（`non-ASCII character in byte string literal`）。
        assert!(parse_feed("这不是 xml".as_bytes()).is_err());
    }

    /// 解析失败的文案必须是中文，且**不含底层库的英文原文**。
    ///
    /// 这条错误会原样进 `CollectReport.errors` 并推给前端，
    /// 用户一定看得见——英文原文（`unable to parse feed: ...`）不许外泄。
    #[test]
    fn parse_error_message_is_chinese() {
        let err = parse_feed("这不是 xml".as_bytes()).expect_err("垃圾内容应报错");
        assert!(err.contains("订阅源"), "错误文案应为中文：{err}");
        assert!(!err.contains("unable to parse"), "不应出现英文原文：{err}");
        assert!(!err.contains("no root element"), "不应出现英文原文：{err}");
        assert!(!err.contains("expected"), "不应出现英文原文：{err}");
    }

    /// 没有标题时退到链接，再没有就退到「(无标题)」。
    #[test]
    fn missing_title_falls_back() {
        let xml = r#"<?xml version="1.0"?><rss version="2.0"><channel>
          <title>t</title><link>https://e.com</link><description>d</description>
          <item><link>https://e.com/x</link></item>
        </channel></rss>"#;
        let entries = parse_feed(xml.as_bytes()).expect("解析");
        assert_eq!(entries[0].title, "https://e.com/x");

        let xml2 = r#"<?xml version="1.0"?><rss version="2.0"><channel>
          <title>t</title><link>https://e.com</link><description>d</description>
          <item><description>只有描述</description></item>
        </channel></rss>"#;
        let entries = parse_feed(xml2.as_bytes()).expect("解析");
        assert_eq!(entries[0].title, "(无标题)");
    }

    /// 组装素材：分类、热度、指纹都要对。
    #[test]
    fn build_materials_sets_category_score_and_fingerprint() {
        let source = source_stub(7);
        let entries = parse_feed(RSS_SAMPLE.as_bytes()).expect("解析");
        let mats = build_materials(1, &source, &entries, now());
        assert_eq!(mats.len(), 2);
        assert_eq!(mats[0].source_id, Some(7));
        assert_eq!(mats[0].category.as_deref(), Some("避雷内容"));
        assert!(mats[0].hot_score.is_some(), "采集来的素材应打分");
        assert_eq!(
            mats[0].fingerprint,
            Some(fingerprint::compute(
                Some(7),
                Some("https://example.com/a"),
                "踩坑实录"
            ))
        );
    }

    /// 热度分必须真的随发布时间衰减——不是恒定值。
    ///
    /// 只断言 `hot_score.is_some()` 的话，写死一个常数也能过；
    /// 这里断言「早发布的更冷」。
    #[test]
    fn hot_score_decays_with_publish_time() {
        let source = source_stub(1);
        let old = FeedEntry {
            title: "旧".into(),
            url: None,
            summary: None,
            content: None,
            published_at: Some("2026-11-01 12:00:00".into()),
        };
        let fresh = FeedEntry {
            title: "新".into(),
            url: None,
            summary: None,
            content: None,
            published_at: Some("2026-12-10 11:00:00".into()),
        };
        let mats = build_materials(1, &source, &[old, fresh], now());
        let old_score = mats[0].hot_score.expect("应打分");
        let fresh_score = mats[1].hot_score.expect("应打分");
        assert!(
            fresh_score > old_score,
            "刚发布的应更热，实际: {fresh_score} vs {old_score}"
        );
    }

    /// 单个源的条目数有上限。
    #[test]
    fn build_materials_truncates_to_max_entries() {
        let source = source_stub(1);
        let entries: Vec<FeedEntry> = (0..(MAX_ENTRIES_PER_SOURCE as i64 + 10))
            .map(|i| FeedEntry {
                title: format!("条目{i}"),
                url: Some(format!("https://example.com/{i}")),
                summary: None,
                content: None,
                published_at: None,
            })
            .collect();
        let mats = build_materials(1, &source, &entries, now());
        assert_eq!(mats.len(), MAX_ENTRIES_PER_SOURCE);
    }

    /// **被上限砍掉的条目数要算对**。
    ///
    /// 报告里必须有这个数：否则用户看到「抓到 60 条，新增 50 条」，
    /// 会以为另外 10 条丢了。
    ///
    /// 这条只守**算术本身**；`report.truncated` 在真实采集里的非零值，
    /// 由 `tests/collect_pipeline.rs`（端到端）用假 HTTP 服务喂 60 条条目来断言。
    #[test]
    fn truncated_count_is_the_difference_between_entries_and_materials() {
        assert_eq!(truncated_count(60, 50), 10, "砍掉 10 条");
        assert_eq!(truncated_count(50, 50), 0, "没砍就不该有数");
        // 防御：素材数不可能多于条目数（上限只会砍），
        // 但 `saturating_sub` 保证即使传反了也不会变成负数（负数会让报告自相矛盾）。
        assert_eq!(truncated_count(10, 50), 0, "不该算出负数");
    }

    /// 一段 Atom 样本：标题、`rel="alternate"` 链接、HTML 摘要与正文、
    /// 以及**故意不同**的 `<published>` / `<updated>`。
    ///
    /// **两条 link 的顺序是刻意的**：`rel="self"` 在前、`rel="alternate"` 在后——
    /// 只有这样，「优先挑 alternate」才是可测的：
    /// 若实现退化成「取第一条」，挑到的就会是 `self` 那条。
    const ATOM_SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Atom 测试源</title>
  <link href="https://example.com/"/>
  <updated>2026-12-01T08:00:00Z</updated>
  <entry>
    <title>Atom 条目</title>
    <id>tag:example.com,2026:1</id>
    <published>2026-11-15T10:30:00+08:00</published>
    <updated>2026-12-02T09:00:00+08:00</updated>
    <link rel="self" href="https://example.com/self"/>
    <link rel="alternate" href="https://example.com/alt"/>
    <summary type="html">&lt;p&gt;这是&lt;b&gt;摘要&lt;/b&gt;&lt;/p&gt;</summary>
    <content type="html">&lt;div&gt;正文&lt;/div&gt;</content>
  </entry>
</feed>"#;

    /// Atom 里**没有 `rel`** 的 link —— `feed-rs` 会把它默认成 `"alternate"`。
    const ATOM_NO_REL_SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Atom 无 rel</title>
  <link href="https://example.com/"/>
  <id>tag:example.com,2026:9</id>
  <updated>2026-12-03T09:00:00+08:00</updated>
  <entry>
    <title>无 rel 的条目</title>
    <id>tag:example.com,2026:2</id>
    <updated>2026-12-03T09:00:00+08:00</updated>
    <link href="https://example.com/norel"/>
    <link rel="alternate" href="https://example.com/alt"/>
  </entry>
</feed>"#;

    /// RSS 2.0 的条目里有**两条 `<link>`**——RSS 没有 `rel` 属性，
    /// `feed-rs` 也不给它补，于是两条的 `rel` 都是 `None`。
    const RSS_MULTI_LINK_SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>多链接源</title>
    <link>https://example.com</link>
    <description>测试</description>
    <item>
      <title>多链接条目</title>
      <link>https://example.com/first</link>
      <link>https://example.com/second</link>
      <description>描述</description>
    </item>
  </channel>
</rss>"#;

    /// 造一条素材（**不落库**）。
    fn material_stub(ip_id: i64, source_id: i64, title: &str, fp: &str) -> Material {
        Material {
            id: 0,
            ip_id,
            source: source_config::KIND_RSS.to_string(),
            source_id: Some(source_id),
            url: Some(format!("https://example.com/{fp}")),
            title: title.into(),
            summary: None,
            content: None,
            category: Some("干货素材".into()),
            hot_score: Some(1.0),
            used_count: 0,
            fingerprint: Some(fp.into()),
            published_at: Some("2026-12-01 10:00:00".into()),
            created_at: None,
        }
    }

    /// **整批必须回滚**：一条违规就得让这一批全部消失。
    ///
    /// 这条守的是 `persist` 的事务边界。以前把事务去掉（`let tx = &conn`、
    /// 不 commit）也能让所有测试通过——因为**没有一条测试检查过库里到底剩几行**。
    /// 现在造 3 条素材，第 2 条的 `source_id` 指向一个**不存在的源**
    /// （`material.source_id` 有外键指向 `source_config(id)`，
    /// 且每条连接都开了 `PRAGMA foreign_keys = ON`，违规必然触发），
    /// 断言**一条都不能留下**。
    #[test]
    fn persist_rolls_back_the_whole_batch_on_constraint_violation() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let source_id = seed_source(&pool, "测试源");

        let batch = vec![
            material_stub(ip_id, source_id, "第一条", "fp-1"),
            // 第二条指向一个**不存在的源** → 外键违规
            material_stub(ip_id, 999_999, "第二条", "fp-2"),
            material_stub(ip_id, source_id, "第三条", "fp-3"),
        ];

        let err = persist(&pool, &batch).expect_err("外键违规应让整批失败");
        assert!(
            err.contains("引用的数据不存在或已被删除"),
            "错误文案应为可读中文，实际: {err}"
        );
        assert!(
            !err.contains("FOREIGN KEY"),
            "英文原文不许外泄给用户，实际: {err}"
        );

        let c = conn(&pool).expect("取连接");
        assert_eq!(
            material::count(&c, ip_id).unwrap(),
            0,
            "整批必须回滚：第一条也不能留下"
        );
    }

    /// **源权重真的影响热度分**。
    ///
    /// 把 `hot_score(source.weight, …)` 改成 `hot_score(1.0, …)`（源权重失效）
    /// 以前**所有测试照样绿**——因为没有任何一条断言过权重的效果。
    ///
    /// 用「7 天前发布」：时效系数正好是 `0.5^(7/7) = 0.5`，
    /// 于是分数唯一的变化来源就是权重，断言可以用**精确值**而不是近似值。
    #[test]
    fn source_weight_scales_the_hot_score() {
        let published = (now() - chrono::Duration::days(7))
            .format(score::TS_FORMAT)
            .to_string();
        let entry = FeedEntry {
            title: "同一条".into(),
            url: None,
            summary: None,
            content: None,
            published_at: Some(published),
        };

        let light = build_materials(1, &source_stub(1), std::slice::from_ref(&entry), now());
        let light_score = light[0].hot_score.expect("应打分");
        let mut heavy_source = source_stub(1);
        heavy_source.weight = 2.5;
        let heavy = build_materials(1, &heavy_source, &[entry], now());
        let heavy_score = heavy[0].hot_score.expect("应打分");

        assert!(
            (heavy_score - light_score * 2.5).abs() < 1e-6,
            "权重 2.5 的热度应是权重 1.0 的 2.5 倍，实际: {heavy_score} vs {light_score}"
        );
        // 顺带钉住具体值：0.5（时效）× 1.0 / 2.5（权重）。
        assert!(
            (light_score - 0.5).abs() < 1e-9,
            "权重 1.0 时分数应是 0.5，实际: {light_score}"
        );
        assert!(
            (heavy_score - 1.25).abs() < 1e-9,
            "权重 2.5 时分数应是 1.25，实际: {heavy_score}"
        );
    }

    /// **Atom 也要能解析**——模块注释声称支持 Atom，之前却一条 Atom 测试都没有。
    ///
    /// 断言：
    /// - `title` 取 `<title>`；
    /// - `url` 取 `rel="alternate"` 的 `<link>`；
    /// - `summary` / `content` 是**纯文本**（不含 `<` `>` 标签）；
    /// - `published_at` **优先于** `<updated>`（两者故意给了不同的值）。
    #[test]
    fn atom_feed_is_parsed() {
        let entries = parse_feed(ATOM_SAMPLE.as_bytes()).expect("解析 Atom");
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.title, "Atom 条目");
        assert_eq!(e.url.as_deref(), Some("https://example.com/alt"));

        let summary = e.summary.as_deref().expect("应有摘要");
        assert!(summary.contains("这是"), "摘要应保留文字，实际: {summary}");
        assert!(
            !summary.contains('<') && !summary.contains('>'),
            "摘要应转成纯文本，实际: {summary}"
        );
        let content = e.content.as_deref().expect("应有正文");
        assert!(content.contains("正文"), "正文应保留文字，实际: {content}");
        assert!(
            !content.contains('<') && !content.contains('>'),
            "正文应转成纯文本，实际: {content}"
        );

        // `<published>` 与 `<updated>` 给了不同的时刻，取到的必须是 `<published>`。
        // 期望值用 RFC3339 现场算，不写死本地时间串——那样会依赖跑测试的时区。
        let published_ts = chrono::DateTime::parse_from_rfc3339("2026-11-15T10:30:00+08:00")
            .expect("解析 published")
            .timestamp();
        let updated_ts = chrono::DateTime::parse_from_rfc3339("2026-12-02T09:00:00+08:00")
            .expect("解析 updated")
            .timestamp();
        let expected = score::format_local(published_ts).expect("格式化 published");
        let from_updated = score::format_local(updated_ts).expect("格式化 updated");
        assert_eq!(
            e.published_at.as_deref(),
            Some(expected.as_str()),
            "应取 <published> 而不是 <updated>"
        );
        assert_ne!(
            e.published_at.as_deref(),
            Some(from_updated.as_str()),
            "若取的是 <updated>，这条断言就会红"
        );
    }

    /// `pick_link` 的**第 1 档**：`rel = "alternate"` 优先。
    #[test]
    fn pick_link_prefers_the_alternate_link() {
        let entries = parse_feed(ATOM_SAMPLE.as_bytes()).expect("解析");
        assert_eq!(
            entries[0].url.as_deref(),
            Some("https://example.com/alt"),
            "应挑 rel=\"alternate\" 的那条，而不是 rel=\"self\""
        );
    }

    /// `pick_link` 的**第 2 档**：「无 `rel`」——**只对 RSS 2.0 有效**。
    ///
    /// RSS 2.0 的 `<link>` 没有 `rel` 属性，`feed-rs` 也不补，
    /// 于是两条链接的 `rel` 都是 `None`，第 2 档挑中**第一条**。
    #[test]
    fn pick_link_falls_back_to_the_first_rss_link() {
        let entries = parse_feed(RSS_MULTI_LINK_SAMPLE.as_bytes()).expect("解析");
        assert_eq!(
            entries[0].url.as_deref(),
            Some("https://example.com/first"),
            "RSS 的多条 <link>（都没有 rel）应挑第一条"
        );
    }

    /// `pick_link` 的**第 2 档**（「无 `rel`」）在**纯函数层面**的独立测试。
    ///
    /// 用 `feed-rs` 解析出来的 feed **测不出**这一档：
    /// - Atom 里缺失 `rel` 的 link 会被默认成 `"alternate"`，第 1 档就挑走了；
    /// - RSS 2.0 里所有 link 的 `rel` 都是 `None`，第 2 档挑中的正是第一条，
    ///   与第 3 档（兜底取第一条）**结果相同**，区分不出来。
    ///
    /// 所以这里直接构造 `Link` 列表：一个 `rel = "self"` 的 link 在前，
    /// 一个**无 `rel`** 的 link 在后——只有第 2 档能挑中后者。
    #[test]
    fn pick_link_prefers_a_link_without_rel_over_an_earlier_self_link() {
        let links = vec![
            Link {
                href: "https://example.com/self".into(),
                target: None,
                rel: Some("self".into()),
                media_type: None,
                href_lang: None,
                title: None,
                length: None,
            },
            Link {
                href: "https://example.com/plain".into(),
                target: None,
                rel: None,
                media_type: None,
                href_lang: None,
                title: None,
                length: None,
            },
        ];
        assert_eq!(
            pick_link(&links).as_deref(),
            Some("https://example.com/plain"),
            "「无 rel」的那条应优先于前面的 rel=\"self\""
        );
    }

    /// `pick_link` 的**第 3 档**：兜底取第一条。
    ///
    /// 条目里只有 `rel = "self"` 的链接时，第 1 档不匹配、第 2 档也不匹配
    /// （`rel` 不是 `None`），于是落到兜底。
    #[test]
    fn pick_link_falls_back_to_the_first_link_when_no_rel_matches() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>只有 self</title>
  <link href="https://example.com/"/>
  <id>tag:example.com,2026:8</id>
  <updated>2026-12-03T09:00:00+08:00</updated>
  <entry>
    <title>只有 self 的条目</title>
    <id>tag:example.com,2026:3</id>
    <updated>2026-12-03T09:00:00+08:00</updated>
    <link rel="self" href="https://example.com/self-only"/>
  </entry>
</feed>"#;
        let entries = parse_feed(xml.as_bytes()).expect("解析");
        assert_eq!(
            entries[0].url.as_deref(),
            Some("https://example.com/self-only"),
            "没有 alternate / 无 rel 时应兜底取第一条"
        );
    }

    /// **如实记录 `feed-rs` 的行为**：Atom 里缺失 `rel` 的 link 会被
    /// **默认成 `"alternate"`**，于是 `pick_link` 的第 2 档（「无 rel」）
    /// 对 Atom **永远不可达**——它早在第 1 档就被挑走了。
    ///
    /// 这条测试把「无 rel 的那条排第一时会被选中」钉住：
    /// 说明它是被当成 `alternate` 处理的，而不是掉到第 2 档。
    #[test]
    fn atom_link_without_rel_is_treated_as_alternate() {
        let entries = parse_feed(ATOM_NO_REL_SAMPLE.as_bytes()).expect("解析");
        assert_eq!(
            entries[0].url.as_deref(),
            Some("https://example.com/norel"),
            "Atom 里无 rel 的 link 被 feed-rs 默认成 alternate，应在第 1 档被选中"
        );
    }

    /// `collect_all` 在**一个源都没有**时也要走完流程并发终态进度。
    ///
    /// 这条路径**不联网**（没有源可采）。
    ///
    /// 收尾文案必须是「没有可采集的源」而不是「采集完成」——
    /// 用户没配源就点了采集，进度条瞬间 100% 还写着「采集完成」，
    /// 会以为已经采到东西了。
    #[tokio::test]
    async fn collect_all_with_no_sources_finishes_with_a_final_progress() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);

        // 回调签名是 `FnMut(u8, &str) + Send + 'static`，
        // 直接捕获 `&mut Vec` 不满足 `'static`——用 `Arc<Mutex<_>>`。
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u8, String)>::new()));
        let sink = seen.clone();
        let report = collect_all(pool.clone(), ip_id, move |pct, msg| {
            sink.lock().expect("锁进度").push((pct, msg.to_string()));
        })
        .await;

        assert_eq!(report.sources, 0, "没有源就不该处理任何源");
        assert!(report.errors.is_empty(), "不应有错误: {:?}", report.errors);
        assert_eq!(report.fetched, 0);
        assert_eq!(report.inserted, 0);
        assert_eq!(report.updated, 0);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.truncated, 0);

        let seen = seen.lock().expect("锁进度");
        assert!(!seen.is_empty(), "进度回调至少要被调用过一次");
        let last = seen.last().expect("应有最后一条进度");
        assert_eq!(
            *last,
            (100, "没有可采集的源".to_string()),
            "最后一条进度必须是终态 (100, 没有可采集的源)"
        );
    }

    /// **撞上总时长上限**这条分支必须真的被走到。
    ///
    /// 以前上限写死成 180 秒，这条分支在测试里**根本跑不到**——
    /// 把「已达上限」那两句文案改成别的字，全部测试照样全绿。
    ///
    /// 上限做成可注入之后，传 **0 秒**：第一个源还没轮到处理就被掐断。
    /// 于是这里能验三件事：
    /// 1. 收尾进度是「采集已停止：达到总时长上限」（**不是**「采集完成」）；
    /// 2. 报告里记着一条时限错误（**不静默截断**）；
    /// 3. **秒数用的是实际注入的上限**（0），不是写死的 180。
    ///
    /// **这条路径不联网**：上限检查在取内容之前。
    #[tokio::test]
    async fn collect_all_stops_when_the_time_limit_is_reached() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        // 库里**有一个源**——上限检查在循环**里面**，一个源都没有的话
        // 那个分支根本不会走到。
        seed_source(&pool, "源A");

        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u8, String)>::new()));
        let sink = seen.clone();
        let report = collect_all_with_limit(
            pool.clone(),
            ip_id,
            Duration::from_secs(0),
            move |pct, msg| {
                sink.lock().expect("锁进度").push((pct, msg.to_string()));
            },
        )
        .await;

        assert_eq!(report.sources, 0, "撞上限时一个源都没处理");
        assert_eq!(report.fetched, 0, "撞上限时不该抓到任何条目");
        assert_eq!(report.inserted, 0, "撞上限时不该入库任何条目");
        assert_eq!(
            report.errors.len(),
            1,
            "撞上限必须记一条错误（不许静默截断），实际: {:?}",
            report.errors
        );
        assert!(
            report.errors[0].contains("总时长上限"),
            "错误文案要说清是撞了总时长上限，实际: {}",
            report.errors[0]
        );
        assert!(
            report.errors[0].contains("0 秒"),
            "秒数要用**实际注入**的上限（这里是 0），不能写死 180，实际: {}",
            report.errors[0]
        );

        let seen = seen.lock().expect("锁进度");
        assert_eq!(
            *seen.last().expect("应有最后一条进度"),
            (100, "采集已停止：达到总时长上限".to_string()),
            "撞上限的收尾文案必须是「采集已停止：达到总时长上限」"
        );
    }

    /// `limit_secs` 的渲染：**整数秒不拖小数点**，小数照实渲染。
    ///
    /// 生产上限是 180 秒——写成「180.0 秒」的话，生产文案就变了样。
    #[test]
    fn the_time_limit_is_rendered_in_whole_seconds() {
        assert_eq!(limit_secs(Duration::from_secs(180)), "180");
        assert_eq!(limit_secs(Duration::from_secs(0)), "0");
        assert_eq!(limit_secs(Duration::from_millis(300)), "0.3");
    }

    /// `collect_all` 遇到**被停用的源**时：计入 `skipped`、**不记错误**、不发网络请求。
    ///
    /// 这条路径**不联网**：停用源在 fetch 之前就 `continue` 了。
    /// 以前把「复查停用」整段删掉，所有测试照样绿——因为没有一条断言过它。
    #[tokio::test]
    async fn collect_all_skips_a_disabled_source_without_fetching_it() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        {
            // 裸 SQL 插一行停用的 RSS 源（`enabled = 0`）。
            let c = conn(&pool).expect("取连接");
            c.execute(
                "INSERT INTO source_config (kind, name, url, enabled)
                 VALUES ('rss', '停用的源', 'https://example.com/feed.xml', 0)",
                [],
            )
            .expect("插入停用源");
        }

        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u8, String)>::new()));
        let sink = seen.clone();
        let report = collect_all(pool.clone(), ip_id, move |pct, msg| {
            sink.lock().expect("锁进度").push((pct, msg.to_string()));
        })
        .await;

        assert_eq!(report.sources, 1, "停用的源也算「处理过」");
        assert_eq!(report.skipped, 1, "停用的源应计入 skipped");
        assert!(
            report.errors.is_empty(),
            "停用不是错误，不该记进 errors: {:?}",
            report.errors
        );
        assert_eq!(report.fetched, 0, "停用源不联网，不该抓到任何条目");

        let seen = seen.lock().expect("锁进度");
        assert!(
            seen.iter().any(|(_, m)| m.contains("已跳过停用的源")),
            "进度里应出现「已跳过停用的源」，实际: {seen:?}"
        );
    }

    /// **空白标题与空白摘要都要被丢掉**。
    ///
    /// `feed-rs` 会把 `<title>   </title>` / `<description>   </description>`
    /// 解析成 `Some("")`（空白已被 trim 掉），于是：
    /// - 标题为空 → 必须退回用链接当标题（否则素材标题是空串）；
    /// - 摘要为空 → 必须整个丢掉（`None`），不能把空串存进库里。
    ///
    /// 以前把这两个 `.filter(|s| !s.is_empty())` 去掉，所有测试照样绿。
    #[test]
    fn blank_title_and_summary_are_dropped() {
        let xml = r#"<?xml version="1.0"?><rss version="2.0"><channel>
          <title>t</title><link>https://e.com</link><description>d</description>
          <item><title>   </title><link>https://e.com/x</link><description>   </description></item>
        </channel></rss>"#;
        let entries = parse_feed(xml.as_bytes()).expect("解析");
        assert_eq!(
            entries[0].title, "https://e.com/x",
            "空白标题应退回用链接，不能是空串"
        );
        assert!(
            entries[0].summary.is_none(),
            "空白摘要应整个丢掉，实际: {:?}",
            entries[0].summary
        );
    }

    /// **空 `href` 的链接不能用**。
    ///
    /// 挑链接时若不滤掉空 `href`，素材的 `url` 会变成空串——
    /// 指纹是按 `url` 算的，空串会让不同条目算出同一个指纹。
    ///
    /// **实际行为如实记录**：空的 `alternate` 会在**挑选阶段**被选中，
    /// 然后在**收尾阶段**被过滤掉，于是这条目的 `url` 是 `None`
    /// （而不是退回用下一条 `self` 链接）。
    #[test]
    fn empty_href_link_is_not_used() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>t</title><link href="https://e.com/"/><id>x</id><updated>2026-12-03T09:00:00+08:00</updated>
  <entry><title>空 href</title><id>y</id><updated>2026-12-03T09:00:00+08:00</updated>
    <link rel="alternate" href=""/>
  </entry>
</feed>"#;
        let entries = parse_feed(xml.as_bytes()).expect("解析");
        assert!(
            entries[0].url.is_none(),
            "空 href 不该变成 url，实际: {:?}",
            entries[0].url
        );
    }

    /// `persist` 的事务必须是 `IMMEDIATE`——否则并发写时会**立刻**失败。
    ///
    /// SQLite 的 `DEFERRED` 事务在「先读后写」时升级写锁**不会**调用 busy
    /// handler（SQLite 为避免死锁直接返回 SQLITE_BUSY），
    /// 于是另一条连接正持着写锁时，写入**立刻**报 "database is locked"；
    /// 而 `IMMEDIATE` 是在 `BEGIN` 处就取写锁，busy handler 会被调用、会**等**对方释放。
    ///
    /// 这条测试用**行为差异**来区分两者：另一条连接先持住写锁 200ms 再放掉，
    /// `persist` 必须**等出来并成功**（`IMMEDIATE` 的行为）；
    /// 换成 `DEFERRED` 就会立刻失败（写锁升级不吃 busy handler）。
    #[test]
    fn persist_waits_for_the_write_lock_instead_of_failing_immediately() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let source_id = seed_source(&pool, "测试源");

        // 另一条连接（从池里取，但**不是** `persist` 用的那条）持住写锁。
        let blocker = conn(&pool).expect("取连接");
        blocker
            .execute_batch("BEGIN IMMEDIATE;")
            .expect("持住写锁");
        // 200ms 后放掉写锁。
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            blocker.execute_batch("COMMIT;").expect("释放写锁");
        });

        let mats = vec![material_stub(ip_id, source_id, "一条", "fp-1")];
        let res = persist(&pool, &mats);
        releaser.join().expect("释放线程不应 panic");

        assert!(
            res.is_ok(),
            "IMMEDIATE 事务应等出写锁并写入成功，实际: {res:?}"
        );
    }

    /// 建一个**连接数极少、超时很短**的池，用来制造「取不到连接」。
    fn tiny_pool(
        path: &std::path::Path,
        max_size: u32,
        timeout: std::time::Duration,
    ) -> DbPool {
        let manager = r2d2_sqlite::SqliteConnectionManager::file(path).with_init(|c| {
            c.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
        });
        let pool = r2d2::Pool::builder()
            .max_size(max_size)
            .connection_timeout(timeout)
            .build_unchecked(manager);
        // 预热：build_unchecked 不等连接建立，先用宽松超时拿一条再放回池里。
        // 不预热的话，机器负载高时第一次 get() 会在短超时内直接超时——
        // 于是「故意制造的超时」和「连接还没建好」混在一起，测试就 flaky 了。
        {
            let warm = pool.get_timeout(std::time::Duration::from_secs(5)).expect("预热取连接");
            drop(warm);
        }
        pool
    }

    /// **读源列表失败时也必须发一条终态进度**。
    ///
    /// 以前这条路径是「一条进度都不发」的静默 return——命令层会补发终态事件，
    /// 但这个不对称没有任何文档说明，照抄这段代码就会做出「进度条永远停在 0%」的版本。
    ///
    /// 制造「读不到」的方式：把池里唯一的一条连接占住，让 `source_config::list`
    /// 取连接时超时。
    #[tokio::test]
    async fn collect_all_reports_a_final_progress_when_the_source_list_cannot_be_read() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("ip.db");
        // 先用正式路径建库并迁移。
        let _pool = crate::infra::db::open(&path).expect("打开数据库");
        // 再建一个只有 1 条连接、超时 100ms 的池。
        let pool = tiny_pool(&path, 1, std::time::Duration::from_millis(100));
        // 占住那唯一的一条连接——`collect_all` 就取不到连接了。
        let _held = pool.get().expect("取连接");

        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u8, String)>::new()));
        let sink = seen.clone();
        let report = collect_all(pool.clone(), 1, move |pct, msg| {
            sink.lock().expect("锁进度").push((pct, msg.to_string()));
        })
        .await;

        assert_eq!(report.errors.len(), 1, "读不到源列表应记一条错误");
        assert!(
            report.errors[0].contains("读取采集源失败"),
            "错误文案应说明原因，实际: {:?}",
            report.errors[0]
        );
        assert!(
            !report.errors[0].contains("timed out"),
            "英文原文不许外泄，实际: {:?}",
            report.errors[0]
        );

        let seen = seen.lock().expect("锁进度");
        assert!(!seen.is_empty(), "至少要发一条进度");
        assert_eq!(
            *seen.last().expect("最后一条进度"),
            (0, "采集未能开始：读取采集源失败".to_string()),
            "读不到源列表也要发一条终态进度"
        );
    }

    /// **读不到源的状态 ≠ 源被停用**。
    ///
    /// 以前这两种情况都走同一条分支（`skipped += 1`，**不记任何错误**），
    /// 于是「用户在采集途中把源删了」会被悄悄算成「跳过了一个停用的源」——
    /// 命令层按 `errors` 是否为空判成败，任务被标成**成功**，
    /// 用户却一条素材都没采到，而且**没有任何解释**。
    ///
    /// 这里用「采集途中把源删掉」复现：源 A 被停用（先被跳过），
    /// 进度回调里把源 B 删掉，于是 B 的状态复查读不到 → 必须**记错误**。
    /// 两条路径都不联网（A 被停用、B 读不到，都在 fetch 之前就 `continue` 了）。
    #[tokio::test]
    async fn collect_all_records_an_error_when_the_source_state_cannot_be_read() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let a_id = seed_source(&pool, "源A");
        let b_id = seed_source(&pool, "源B");
        {
            // A 停用、B 启用。
            let c = conn(&pool).expect("取连接");
            c.execute(
                "UPDATE source_config SET enabled = 0 WHERE id = ?1",
                rusqlite::params![a_id],
            )
            .expect("停用 A");
        }

        // 回调在「A 已被跳过」的那一刻触发——正好是复查 B 之前。
        let pool_for_cb = std::sync::Arc::new(pool.clone());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u8, String)>::new()));
        let sink = seen.clone();
        let report = collect_all(pool.clone(), ip_id, move |pct, msg| {
            sink.lock().expect("锁进度").push((pct, msg.to_string()));
            // 把源 B 删掉——模拟「用户在采集途中删掉了源」。
            let c = conn(&pool_for_cb).expect("取连接");
            c.execute(
                "DELETE FROM source_config WHERE id = ?1",
                rusqlite::params![b_id],
            )
            .expect("删除源 B");
        })
        .await;

        assert_eq!(report.sources, 2, "两个源都算「处理过」");
        assert_eq!(report.skipped, 1, "只有真正被停用的 A 算 skipped");
        assert_eq!(
            report.errors.len(),
            1,
            "读不到 B 的状态必须记一条错误，实际: {:?}",
            report.errors
        );
        assert!(
            report.errors[0].contains("源B") && report.errors[0].contains("读取源状态失败"),
            "错误文案应指出是哪个源、读状态失败，实际: {:?}",
            report.errors[0]
        );
        assert_eq!(report.fetched, 0, "这两条路径都不联网");

        let seen = seen.lock().expect("锁进度");
        assert!(
            seen.iter().any(|(_, m)| m.contains("已跳过停用的源：源A")),
            "A 应被记成「跳过停用的源」，实际: {seen:?}"
        );
        assert!(
            seen.iter().any(|(_, m)| m.contains("读取源状态失败，已放弃该源：源B")),
            "B 应被记成「读取源状态失败，已放弃该源」，实际: {seen:?}"
        );
        // B 读不到状态 → **没**被计入 skipped（`skipped` 只算「确实被停用」），
        // 所以进度文案也不许说「已跳过」——两处口径必须一致。
        assert!(
            !seen.iter().any(|(_, m)| m.contains("读取源状态失败，已跳过")),
            "读不到状态的源没进 skipped，文案不该说「已跳过」，实际: {seen:?}"
        );
        // 收尾文案：有一个源出错 → 不能说「采集完成」。
        assert_eq!(
            *seen.last().expect("应有最后一条进度"),
            (100, "采集结束：有 1 个源出错".to_string()),
            "有源出错时收尾文案应报出出错源数"
        );
    }

    /// 写两次同一批素材，第二次全部是更新、行数不变。
    ///
    /// 这是 S2 的核心验收点之一（这里测的是写入层，
    /// 端到端的版本在 `tests/collect_pipeline.rs`）。
    #[test]
    fn persist_is_idempotent_for_same_batch() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let source_id = seed_source(&pool, "测试源");
        let source = source_stub(source_id);
        let entries = parse_feed(RSS_SAMPLE.as_bytes()).expect("解析");
        let mats = build_materials(ip_id, &source, &entries, now());

        let (ins, upd) = persist(&pool, &mats).expect("首次写入");
        assert_eq!((ins, upd), (2, 0));
        let (ins2, upd2) = persist(&pool, &mats).expect("二次写入");
        assert_eq!((ins2, upd2), (0, 2), "同一批素材二次写入应全是更新");

        let c = conn(&pool).expect("取连接");
        let n = material::count(&c, ip_id).expect("计数");
        assert_eq!(n, 2, "行数不应增加");
    }
}
```

- [ ] **Step 4: 注册模块**

`src-tauri/src/domain/mod.rs` 改成：

```rust
pub mod classify;
pub mod collector;
pub mod fingerprint;
pub mod ip_profile;
pub mod material;
pub mod prompt;
pub mod score;
pub mod source_config;
pub mod task_run;
```

- [ ] **Step 5: 跑测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml domain::collector
```

Expected: PASS（26 条）

> `parse_feed` 的用例依赖 `feed-rs` 能解析 `pubDate`。若 `published_at_is_parsed` 失败，**先打印实际的解析结果**再判断是测试数据的问题还是实现的问题——不要直接删断言。

- [ ] **Step 6: 跑全量测试并提交**

```bash
cargo test --manifest-path src-tauri/Cargo.toml
git add src-tauri/src/domain/collector.rs src-tauri/src/domain/mod.rs src-tauri/src/domain/source_config.rs src-tauri/src/models.rs
git commit -m "feat(domain): 采集编排（robots 判定、限速、限长、幂等落库）"
```

Expected: 全绿（基线 228 + 本任务 32 = **260 条**：lib 250 + 集成 10）

> 这是**本任务完成时**的总数。Task 9 会再加 13 条（命令层 12 + `models.rs` 1），
> 到 Task 9 结束时总数是 **273 条**。

---

## Task 9: `commands/material.rs` + `commands/task.rs` + 命令注册

**命令层只做参数校验与编排**，不写 SQL、不写业务规则。

**参数名是 camelCase**：`ip_id` → 前端传 `ipId`。每个命令都有一条 IPC 契约测试（Task 12）守着这条。

**`collect_materials` 用 `tauri::AppHandle` 拿事件发送器——它进不了 mock runtime 的 IPC 测试。**

原因：`tauri::AppHandle` 就是 `AppHandle<Wry>`，而 tauri 只为 `AppHandle<R>`（R = 当前运行时）实现了
`CommandArg`。在 mock 测试里运行时是 `MockRuntime`，`AppHandle<Wry>: CommandArg<'_, MockRuntime>`
不成立——`generate_handler!` 会**编译报错**，不是运行时报错。

所以：`collect_materials` **不注册进 mock 的 `generate_handler!`**。它的契约由两处补上：
- 前端侧：`src/api/__tests__/material.test.ts` 钉住前端发出的 `{ ipId }`；
- 后端侧：`tests/collect_pipeline.rs` 直接驱动 `collector::collect_all`（命令层只是薄薄一层胶水）。

其余 6 个命令全部进 mock IPC 测试。

**采集是异步的**：`collect_materials` 立刻返回一条 `task_run` 记录（状态 `queued`），
真正的抓取在后台跑，通过 `task://progress` 事件推进度。
**不要让命令同步等采集结束**——一个源限速 2 秒，抓 3 个源就要 6 秒以上，
同步等会把 IPC 挂住，前端转圈。

**Files:**
- Create: `src-tauri/src/commands/material.rs`
- Create: `src-tauri/src/commands/task.rs`
- Modify: `src-tauri/src/commands/mod.rs`（声明两个新模块）
- Modify: `src-tauri/src/models.rs`（加 `Progress`；给 `SourceConfig` 加 `#[serde(default)]`）
- Modify: `src-tauri/src/lib.rs`（注册 7 个命令）

- [ ] **Step 1: 给 `models.rs` 加 `Progress`，并让 `SourceConfig` 缺字段能反序列化**

在 `src-tauri/src/models.rs` 的 `CollectReport` 之后追加：

```rust
/// 任务进度事件（`task://progress`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// 任务名（如 `collect_materials`）。
    pub job: String,
    /// **任务记录 id**（`task_run.id`）。
    ///
    /// 没有它就无法区分并发跑的两条采集流——同一个 `job` 可能对应多个任务，
    /// 前端只能靠它把进度事件路由到对应的任务。
    pub task_id: i64,
    /// 百分比 0–100。
    pub pct: u8,
    /// 人类可读的当前状态。
    pub msg: String,
    /// 是否是**最后一条**。
    ///
    /// 前端靠它关掉进度条：`done = true` 时不再等后续事件。
    /// 进度事件是「至少发一条」而不是「恰好一条」，
    /// 所以前端不能假设「收到 100% 就是结束」——100% 可能出现在中间。
    pub done: bool,
}
```

**`SourceConfig` 加容器级 `#[serde(default)]`**：

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SourceConfig { ... }
```

`SourceConfig` 已经有手写的 `Default`（`kind: "rss"`、`weight: 1.0`、`enabled: true`、`id: 0`），
正好拿来兜底。

**为什么必须加**：前端写表单时最常见的第一版形状是 `{ id, name, url }`——
漏了 `kind` / `weight` / `enabled`。没有 `default` 的话 serde 直接失败，
Tauri 把**英文原文**（`missing field \`kind\``）从 IPC 层抛出去，
前端 `withToast` 原样弹给用户——违反「给用户的错误必须是中文」这条硬约束。
补上默认值后，非法值交给 `domain::source_config::validate` 出**中文**错误。

配套在 `models.rs` 的测试里加一条：

```rust
/// 缺字段的采集源必须**反序列化成功**（缺的部分用默认值补上），
/// 不能让 serde 的英文错误从 IPC 层漏给用户。
#[test]
fn source_config_deserializes_with_missing_fields() {
    let s: SourceConfig = serde_json::from_str(r#"{"name":"源","url":"https://a.com/f"}"#)
        .expect("缺字段不该反序列化失败");
    assert_eq!(s.kind, "rss");
    assert!((s.weight - 1.0).abs() < 1e-9);
    assert!(s.enabled);
    assert_eq!(s.id, 0);
}
```

> **只改 `SourceConfig`**。`IpProfile` 有同类问题，但那是 S1 既有代码，不在本切片范围。

- [ ] **Step 2: 写 `commands/material.rs`**

这个文件有**三条必须守住的形状**（每一条都对应一个真实缺陷）：

1. **后台任务的编排不依赖 Tauri**。`run_collect_job` / `finish_collect_job` /
   `mark_task_running` / `write_task_result` 四个函数都**不出现** `tauri::AppHandle`，
   进度出口是注入的 sink（`type ProgressSink = Arc<dyn Fn(Progress) + Send + Sync>`）。
   命令层只负责把 `AppHandle::emit` 适配成 sink。
   ——这样任务状态机（queued → running → success/failed）能被单测直接驱动。
2. **写库的失败不许被吞**。`mark_running` / `finish` 各**重试一次**，
   失败时 `tracing::warn!` 留痕；终态写不进去时，文案必须说实话
   （「…（任务结果未能写入数据库：…）」），不能还报喜。
3. **`collect_materials` 先校验人设存在**，再落 queued 任务。
   否则人设被删了也会白跑一轮采集（最长 180 秒），最后每个源都撞外键，
   用户看到的是「抓到 45 条却一条没入库」，而不是「你选的人设不存在」。

`Progress` 的每一次 emit 都要带 `task_id`（中途进度与终态进度两处）。

创建 `src-tauri/src/commands/material.rs`：

```rust
use tauri::Emitter;

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use crate::domain::{collector, ip_profile, material, source_config, task_run};
use crate::infra::db::{conn, DbConn, DbPool};
use crate::models::{CollectReport, Material, Progress, SourceConfig, SourceConfigInput, TaskRun};
use crate::state::AppState;

// **本文件同时承担三件事**：Tauri 命令的适配层（6 个 `#[tauri::command]`），
// 采集任务的状态机编排（`run_collect_job` / `finish_collect_job` /
// `mark_task_running` / 写任务结果的入口 `TaskResultWriter`）与报告文案
// （`summarize` 与 `summarize_progress`），
// 以及**进程级的采集位注册表**（`RUNNING_COLLECTS` / `CollectSlot`）。
//
// 编排部分**刻意不依赖 Tauri**——进度出口是注入的 sink，所以它能被单测直接驱动；
// 命令层只负责把 `AppHandle::emit` 适配成 sink。
// 把编排抽到独立模块是 S3 的事（任务中心要复用同一套状态机），本切片先留在这里。

/// 进度事件名。**前端必须用同一个字符串**（前端那侧叫 `PROGRESS_EVENT`，
/// 见 `src/api/material.ts`——Task 10 建）。
pub const PROGRESS_EVENT: &str = "task://progress";

/// **正在进行中的采集**（按人设 id 记）。
///
/// 用来挡住「用户连点两次采集」——两个任务同时抓同一批 RSS，
/// 白白翻倍的网络请求；而且限速器 `http::set_min_interval` 是**全局**的，
/// 两个任务会互相抢配额。
///
/// **只存在内存里**：进程重启后集合自然清空——这正是我们要的。
/// 若把「正在跑」记进数据库，进程被杀留下的那条 `running` 记录
/// 会**永久挡住**这个人的所有后续采集，而用户根本没有清理它的入口
/// （那属于 S3 的任务中心）。
static RUNNING_COLLECTS: OnceLock<Mutex<HashSet<i64>>> = OnceLock::new();

/// 取全局的「正在采集」集合。
fn running_collects() -> &'static Mutex<HashSet<i64>> {
    RUNNING_COLLECTS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 采集占用标记。**Drop 时自动释放**——
/// 任务体 panic 时也会被释放（栈展开会跑 `Drop`）。
#[derive(Debug)]
struct CollectSlot(i64);

impl Drop for CollectSlot {
    fn drop(&mut self) {
        // **毒化也要把锁拿回来**：否则这个人设的采集位**永久泄漏**。
        // 这里可以安全地 recovering——临界区里只有 `HashSet::insert/remove`，
        // 它们不会 panic，也不会把集合弄坏。
        let mut set = match running_collects().lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                // 锁中毒：把锁拿回来继续用（临界区里只做集合增删，不会写坏），
                // 但**要留痕**——否则将来真出事时，这里是零痕迹的。
                tracing::warn!("采集状态锁中毒，已取回锁继续使用");
                poisoned.into_inner()
            }
        };
        set.remove(&self.0);
    }
}

/// 占用「这个人设的采集位」。**成功返回守卫对象，Drop 时自动释放。**
///
/// **为什么要单独抽出来**：占用逻辑写在 `collect_materials` 里就没法测
/// （那个命令要 `AppHandle`）。抽出来之后，
/// 「同一个人设不能同时采两次」这条就能直接测。
///
/// **锁中毒当作可恢复**：理由同 `CollectSlot::drop`——临界区里只有
/// `HashSet::insert`，不会 panic、也不会把集合弄坏。原来的写法是
/// 「一条报错、一条静默不释放」，后者会让那个人的采集位**永久泄漏**。
fn acquire_collect_slot(ip_id: i64) -> Result<CollectSlot, String> {
    let mut set = match running_collects().lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            // 锁中毒：把锁拿回来继续用（临界区里只做集合增删，不会写坏），
            // 但**要留痕**——否则将来真出事时，这里是零痕迹的。
            tracing::warn!("采集状态锁中毒，已取回锁继续使用");
            poisoned.into_inner()
        }
    };
    if !set.insert(ip_id) {
        return Err("已有一个采集任务在运行，请等它结束后再试".to_string());
    }
    Ok(CollectSlot(ip_id))
}

/// 采集任务名。
const JOB_COLLECT: &str = "collect_materials";

/// 进度出口：把一条进度交给调用方。
///
/// **做成注入的 sink**（而不是在采集流程里直接 `app.emit`）是为了让后台任务
/// 主体不依赖 Tauri——这样它能被单测直接驱动，任务状态机才有覆盖。
type ProgressSink = Arc<dyn Fn(Progress) + Send + Sync>;

/// 写库操作：拿一条连接，做一次写库。
///
/// **用 `Arc<dyn Fn(..)>` 而不是泛型 `FnOnce`**：重试要把闭包**再搬一次**，
/// `FnOnce` 只能搬一次；`Arc` 克隆的是指针，闭包本体不动。
type WriteOp = Arc<dyn Fn(&DbConn) -> Result<(), String> + Send + Sync>;

/// **写任务结果**这一步的写入口（可注入）。
///
/// **为什么要能注入**：「写任务结果失败 → 再尽力标一次 failed」这条恢复路径
/// 用**同一个连接池造不出来**：
/// - `task_run::finish` 是 `UPDATE … WHERE id = ?1`——它只在**行不存在**
///   （或 SQL 报错）时失败；
/// - `task_run::finish_if_not_finished` 多一个 `AND status IN ('queued','running')`，
///   行不存在时它返回 `Ok(false)`——**不报错**。
///
/// 于是「第一次写报 `Err`、第二次写真的改到了行」在同一张库上**自然不可能发生**。
/// 之前那条用例用「一张没迁移过的库」当目标库，**两次写都失败**，
/// 任务行的 `status` 从头到尾**没人读过**——整条恢复路径零覆盖。
///
/// 把这一步做成**可替换的写入口**（生产传真实实现，测试传一个会失败的实现），
/// 这条路径才**测得到**。**生产行为不变**：生产传的就是原来那个实现。
type TaskResultWriter = Arc<dyn Fn(&DbConn, i64, &str, &str) -> Result<(), String> + Send + Sync>;

/// 列出某人设的素材。
#[tauri::command]
pub async fn list_materials(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    category: Option<String>,
    limit: Option<i64>,
) -> Result<Vec<Material>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        material::list(&pool, ip_id, category.as_deref(), limit)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取素材列表", &e))?
}

/// 手动录入一条素材。
#[tauri::command]
pub async fn add_material(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    title: String,
    content: Option<String>,
    url: Option<String>,
    category: Option<String>,
) -> Result<Material, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        material::add_manual(
            &pool,
            ip_id,
            &title,
            content.as_deref(),
            url.as_deref(),
            category.as_deref(),
        )
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("录入素材", &e))?
}

/// 触发一次采集。**立刻返回**任务记录，实际抓取在后台跑。
#[tauri::command]
pub async fn collect_materials(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    ip_id: i64,
) -> Result<TaskRun, String> {
    let pool = state.db().clone();

    // **先确认人设还在**：否则采集会白跑 180 秒、联网抓完所有源，
    // 最后每个源都撞外键（`material.ip_id → ip_profile(id)`），
    // 用户看到的是「抓到 45 条却一条没入库」，而不是「你选的人设不存在」。
    ensure_persona_exists(pool.clone(), ip_id).await?;

    // **占住这个人的采集位**：连点两次时，第二次要立刻被拒，
    // 而不是开两个任务去抓同一批源。
    // 守卫对象一路搬进后台任务，任务结束（**含 panic**）时自动释放。
    let slot = acquire_collect_slot(ip_id)?;

    // 先落一条 queued 任务记录——前端马上就能看到「任务已创建」。
    let task = tauri::async_runtime::spawn_blocking({
        let p = pool.clone();
        move || {
            let c = conn(&p)?;
            task_run::start(&c, JOB_COLLECT)
        }
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("创建采集任务", &e))??;

    let work_pool = pool.clone();
    let task_id = task.id;
    let emit_app = app.clone();

    tauri::async_runtime::spawn(async move {
        // 后台任务的**主体**放在 `run_collect_job` 里——它不依赖 Tauri，
        // 所以能被单测直接驱动（这里只把 `AppHandle::emit` 适配成 sink）。
        //
        // **外面再套一层 `tokio::spawn`**（在 `run_guarded` 里）：
        // tokio 会把任务体的 panic 接成 `JoinError`，
        // 外层据此把任务标成失败——否则任务体一 panic，任务行就永远停在 `running`，
        // 前端也永远收不到 `done = true`。
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            let _ = emit_app.emit(PROGRESS_EVENT, p);
        });
        // 同一个出口克隆一份给守卫用：`ProgressSink` 是 `Arc`，
        // 克隆的是指针，两边发的是同一条通道。
        let panic_sink = sink.clone();
        let guard_pool = work_pool.clone();
        // **`slot` 传进去，由 `run_collect_guarded` 持有到任务结束**
        // （含 panic 时的栈展开）。
        run_collect_guarded(
            slot,
            guard_pool,
            task_id,
            run_collect_job(work_pool, ip_id, task_id, sink),
            panic_sink,
        )
        .await;
    });

    Ok(task)
}

/// 确认人设还在，否则拒绝开始采集。
///
/// **单独抽出来是为了能直接测**：这句错误文案是用户唯一能看到的线索，
/// 必须钉住「它是中文的『人设不存在，可能已被删除』」，
/// 而且**不能**把「数据库正忙」也报成「人设不存在」——
/// `ip_profile::exists` 把这两种情况分开，命令层原样区分。
async fn ensure_persona_exists(pool: DbPool, ip_id: i64) -> Result<(), String> {
    let p = pool.clone();
    let exists = tauri::async_runtime::spawn_blocking(move || ip_profile::exists(&p, ip_id))
        .await
        .map_err(|e| crate::error::blocked_task_failed("校验人设", &e))??;
    if !exists {
        return Err("人设不存在，可能已被删除".to_string());
    }
    Ok(())
}

/// 跑一个后台任务，**并保证任务行一定落到终态**。
///
/// **为什么要单独抽出来**：panic → 标 failed 这条路径没法在
/// `collect_materials` 里测（那个命令要 `AppHandle`）。
/// 把「接 panic + 标终态 + 发终态进度」抽成一个**能注入 job 体**的函数，
/// 测试就能塞一个 `panic!()` 的 job 进去——否则这条路径**零覆盖**，
/// 谁把 `tokio::spawn` 改回去都没人拦得住。
///
/// **job 体自己不发终态进度**（那是 `run_collect_job` 的事）；
/// 这里发的是「异常中断」那一条。
async fn run_guarded(
    pool: DbPool,
    task_id: i64,
    job: impl std::future::Future<Output = ()> + Send + 'static,
    sink: ProgressSink,
) {
    let handle = tokio::spawn(job);
    if let Err(e) = handle.await {
        tracing::error!(error = %e, "采集任务异常中断");
        // **必须补发终态进度**：前端只等 `done = true`，
        // 不发的话采集页的进度条会永远转圈——
        // 用户看到的是「界面卡住」，而不是「任务失败」。
        //
        // **文案说的是「任务体崩了」，不是「任务失败了」**：
        // panic 可能发生在 success 已经写进库之后（最后那次进度发送里炸了），
        // 此时任务行仍是「成功」——见 domain::task_run::finish_if_not_finished 的守卫。
        sink(Progress {
            job: JOB_COLLECT.to_string(),
            task_id,
            pct: 100,
            msg: "任务异常中断".to_string(),
            done: true,
        });
        // 标终态。**用带守卫的那版**：panic 可能发生在任务已经写完
        // success 之后（最后那次进度发送里炸了），
        // 无守卫的 finish 会把那条成功的任务改回 failed，还把采集汇总文案抹掉。
        let _ = write_with_retry(
            pool,
            "标记任务失败",
            Arc::new(move |c: &DbConn| {
                task_run::finish_if_not_finished(
                    c,
                    task_id,
                    task_run::STATUS_FAILED,
                    Some("任务异常中断"),
                )
                .map(|_| ())
            }),
        )
        .await;
    }
}

/// 跑一次采集任务，**并把采集位守卫持有到任务结束**。
///
/// **为什么要单独抽一层**：`collect_materials` 命令要 `AppHandle`，
/// 单测驱动不了——于是「守卫活到后台任务结束」这条**零覆盖**：
/// 守卫只要没被交进后台任务，`drop` 会在**函数一进门**就把它释放掉，
/// 而**全部单测照样全绿**，守卫已经**静默失效**了。
///
/// **`_slot` 是参数、不是局部变量**：所有权在**签名里交接**，
/// 读代码时一眼看得见「这个守卫被交出去了」；
/// 写成局部变量（`let _slot = slot;`）时，一行「顺手清理」
/// 就能把它提前释放——而 `let _slot = slot;` 在读者眼里极像一句废话。
///
/// **注意**：参数**也一样能被显式 `drop`**——
/// 签名交接所有权是**降低误写概率**，**不是**语法保证。
/// 真正兜住这条的是那条用例（把 `drop(_slot)` 提前释放，用例会红）。
async fn run_collect_guarded(
    _slot: CollectSlot,
    pool: DbPool,
    task_id: i64,
    job: impl std::future::Future<Output = ()> + Send + 'static,
    sink: ProgressSink,
) {
    run_guarded(pool, task_id, job, sink).await;
}

/// 跑一轮采集：标记任务开始 → 采集 → 写任务结果 → 发终态进度。
///
/// **不依赖 Tauri**：进度出口是注入的 sink，所以这段编排能被单测直接驱动。
/// 命令层只负责把 `AppHandle::emit` 适配成 sink。
async fn run_collect_job(pool: DbPool, ip_id: i64, task_id: i64, sink: ProgressSink) {
    // 标记开始执行。**写失败不能吞**：吞了这条任务会一直停在「排队中」。
    // 但它不致命——下面的 `finish_collect_job` 仍会把状态写成 success/failed。
    if let Err(e) = mark_task_running(pool.clone(), task_id).await {
        tracing::error!(error = %e, "标记采集任务开始执行失败");
    }

    let emit_sink = sink.clone();
    let report: CollectReport = collector::collect_all(pool.clone(), ip_id, move |pct, msg| {
        emit_sink(Progress {
            job: JOB_COLLECT.to_string(),
            task_id,
            pct,
            msg: msg.to_string(),
            done: false,
        });
    })
    .await;

    finish_collect_job(pool, task_id, &report, sink).await;
}

/// 把采集结果写进任务表，并发出终态进度（`done = true`）。
///
/// **单独抽出来是为了能直接测**：这段逻辑一旦退化成 `let _ = ...`，
/// 任务就会永远停在 running，而用户看到的进度却说「做完了」。
async fn finish_collect_job(
    pool: DbPool,
    task_id: i64,
    report: &CollectReport,
    sink: ProgressSink,
) {
    finish_collect_job_with(pool, task_id, report, sink, real_task_result_writer()).await
}

/// 收尾编排，**「写任务结果」这一步的写入口可注入**。
///
/// **生产入口是 `finish_collect_job`**（传真实的写入口）；
/// 这里多出来的那个参数只为**测那条恢复路径**（见 `TaskResultWriter` 的注释）。
/// **生产行为不变**。
async fn finish_collect_job_with(
    pool: DbPool,
    task_id: i64,
    report: &CollectReport,
    sink: ProgressSink,
    write_result: TaskResultWriter,
) {
    // **任务行文案**：错误语境 → 错误文案的标点口径（分句冒号**半角**）。
    let message = summarize(report);
    // **进度文案**：进度语境 → 进度文案的标点口径（分句冒号**全角**）。
    //
    // **两种口径故意不同**：任务行记的是「哪里失败了、为什么」（错误文案），
    // 进度行说的是「这一轮干完了没有」（进度文案）——语境不同，标点口径就不同。
    // 采集器自己发的每一条进度（「正在采集：源A」）都是全角，
    // 终态进度**必须**跟它们同口径，否则用户看到的是「前面全角、最后一条半角」。
    let progress_message = summarize_progress(report);
    let status = if report.errors.is_empty() {
        task_run::STATUS_SUCCESS
    } else {
        task_run::STATUS_FAILED
    };
    let writer = write_result.clone();
    let status = status.to_string();
    let write_outcome = write_with_retry(
        pool.clone(),
        "写入任务结果",
        Arc::new(move |c: &DbConn| writer(c, task_id, &status, &message)),
    )
    .await;
    let final_msg = match write_outcome {
        Ok(()) => progress_message,
        Err(msg) => {
            tracing::error!(error = %msg, "写入采集任务结果失败");
            // **原因写进任务行**：任务行是**错误文案**（半角冒号），
            // 原因本身也是错误文案（半角冒号）——同一条里口径一致。
            // 进度文案那边**不嵌**原因：进度文案该用全角冒号，
            // 两者混在一条消息里会看到一半一半的冒号。
            let failure = format!("任务结果未能写入数据库: {msg}");
            // 状态写不进去 → 这条任务会永远停在 running。
            // **再尽力把它标成失败**：这一次写**也可能**失败（库真的坏了）——
            // 库彻底坏掉时，那条行**就是**会停在 running，所以这里只能说「尽力」，
            // 不能承诺「一定不会留下永远执行中的行」。
            let _ = write_with_retry(
                pool.clone(),
                "标记任务失败",
                Arc::new(move |c: &DbConn| {
                    task_run::finish_if_not_finished(
                        c,
                        task_id,
                        task_run::STATUS_FAILED,
                        Some(&failure),
                    )
                    .map(|_| ())
                }),
            )
            .await;
            // 至少要让用户从文案里知道「结果没记上」，不能还报喜。
            // **不把 `{msg}` 拼进来**：它是**错误文案**（半角冒号），
            // 拼进**进度文案**（全角冒号）会让同一条消息里两种冒号混用。
            format!("{progress_message}（任务结果未能写入数据库）")
        }
    };
    sink(Progress {
        job: JOB_COLLECT.to_string(),
        task_id,
        pct: 100,
        msg: final_msg,
        done: true,
    });
}

/// 在阻塞任务里写库，**失败重试一次**。
///
/// 本地 SQLite 偶发「数据库正忙」（采集器正用写锁写素材）是常态，
/// 写失败不重试 = 这条任务永远停在 queued，用户在任务中心看不到它在跑。
///
/// **用 `tokio::task::spawn_blocking` 而不是 `tauri::async_runtime::spawn_blocking`**：
/// 这段编排本就不该依赖 Tauri（进度出口是注入的 sink），留着 `tauri::` 符号
/// 就等于把「不依赖 Tauri」的承诺又漏了一半。
///
/// `op` 拿到的连接来自连接池（`PRAGMA foreign_keys = ON`）。
///
/// `op` 用 `Arc<dyn Fn(..)>` 而不是泛型 `FnOnce`：重试要把闭包**再搬一次**，
/// `FnOnce` 只能搬一次。`Arc` 克隆的是指针，闭包本体不动。
async fn write_with_retry(
    pool: DbPool,
    ctx: &'static str,
    op: WriteOp,
) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 1..=2 {
        let p = pool.clone();
        let op = op.clone();
        let r = tokio::task::spawn_blocking(move || {
            let c = conn(&p)?;
            op(&c)
        })
        .await;
        match r {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(e)) => {
                tracing::warn!(error = %e, attempt, "{}", ctx);
                last = e;
            }
            Err(e) => {
                // `JoinError` 的原文是英文的，**不许进用户可见文案**——
                // 原始信息已经进上面的日志了。
                tracing::warn!(error = %e, attempt, "{}", ctx);
                last = crate::error::blocked_task_failed(ctx, &e);
            }
        }
    }
    Err(last)
}

/// 标记任务开始执行。**失败重试一次**。
async fn mark_task_running(pool: DbPool, task_id: i64) -> Result<(), String> {
    write_with_retry(
        pool,
        "标记任务状态",
        Arc::new(move |c: &DbConn| task_run::mark_running(c, task_id)),
    )
    .await
}

/// 生产用的「写任务结果」写入口：真的去写 `task_run` 表。
///
/// **这是生产路径上唯一实际生效的实现**——`finish_collect_job` 传的就是它。
/// 之所以把它单独拿出来，是为了让「写任务结果失败」这一步**可以被替换**
/// （见 `TaskResultWriter`）。
fn real_task_result_writer() -> TaskResultWriter {
    Arc::new(|c: &DbConn, task_id: i64, status: &str, message: &str| {
        task_run::finish(c, task_id, status, Some(message))
    })
}

/// 把采集报告压成一句话（**任务行**文案）。
///
/// **口径**：**错误文案**——分句冒号是**半角**「: 」。
/// 任务行记的是「哪里失败了、为什么」，与后端所有错误文案同一口径。
///
/// **「出错」的口径**：命令层与采集器的收尾文案**必须同源同口径**——
/// 采集器数的是「出错的**源**」（`report.failed_sources`），
/// 这里也用同一个数；剩下的才算系统级问题（读源列表失败、撞总时长上限）。
/// 两边口径不一致的话，用户会在同一次会话里先看到「有 2 个源出错」、
/// 紧接着看到「3 处出错」两个对不上的数字。
///
/// **被上限砍掉的条数也要报**：否则用户看到「抓到 300 条，新增 50 条」，
/// 会以为另外 250 条丢了。条数取 `report.truncated`（真的被砍掉的），
/// **不能**用 `fetched - inserted`——那会把「已存在而被更新」的条目也算成被砍掉的。
fn summarize(report: &CollectReport) -> String {
    summarize_with(report, |msg| msg.to_string())
}

/// 把采集报告压成一句话（**进度文案**）。
///
/// **与 `summarize` 的唯一区别**：错误详情里的**分句冒号**从半角「: 」
/// 换成全角「：」——进度文案是这个口径（采集器发的每一条进度都是全角：
/// 「正在采集：源A」「已跳过停用的源：源A」）。
///
/// **信息一个字都不许丢**：任务列表要到 S3 才渲染，
/// **终态进度文案是 S2 里用户唯一的诊断入口**——
/// 把错误详情删掉 = 把「哪个源失败了、为什么」从用户眼前拿走。
/// 所以这里只换标点，不换内容。
///
/// **两种口径并存是故意的**：任务行是**错误文案**、进度行是**进度文案**，
/// 语境不同，标点口径就不同。
fn summarize_progress(report: &CollectReport) -> String {
    summarize_with(report, to_progress_punctuation)
}

/// 把错误文案里的**分句冒号**（半角「: 」）换成进度文案的全角「：」。
///
/// **只换「冒号 + 空格」**：URL 里的冒号（`https://…`）后面跟的是 `/`
/// 不是空格，属于**技术记号**（和 `ip_id` 同性质），**一个字都不许动**——
/// 把 `https:` 换成 `https：`，用户点不开链接。
fn to_progress_punctuation(msg: &str) -> String {
    msg.replace(": ", "：")
}

/// 汇总文案的**公共骨架**：计数部分与错误详情怎么渲染是分开的两件事。
///
/// - 计数部分（几个源、几条、跳过几个、超限几条）**两种口径完全一致**；
/// - 错误详情由 `render_error` 决定用哪种标点口径
///   （任务行半角 / 进度行全角）。
fn summarize_with<F>(report: &CollectReport, render_error: F) -> String
where
    F: Fn(&str) -> String,
{
    let mut s = format!(
        "处理 {} 个源，抓到 {} 条，新增 {} 条，更新 {} 条",
        report.sources, report.fetched, report.inserted, report.updated
    );
    if report.skipped > 0 {
        s.push_str(&format!("，跳过 {} 个停用的源", report.skipped));
    }
    if report.truncated > 0 {
        s.push_str(&format!("，{} 条超出单源上限未入库", report.truncated));
    }
    if !report.errors.is_empty() {
        // **口径必须与采集器的收尾文案一致**：那边数的是「出错的源」，
        // 这边也数「出错的源」——两边都拿 `failed_sources`，
        // 否则用户会看到「有 2 个源出错」紧跟着「3 处出错」两个对不上的数字。
        if report.failed_sources > 0 {
            s.push_str(&format!("，{} 个源出错", report.failed_sources));
        }
        let system_errors = report.errors.len() as i64 - report.failed_sources;
        if system_errors > 0 {
            s.push_str(&format!("，另有 {system_errors} 处系统级问题"));
        }
        for msg in report.errors.iter().take(3) {
            s.push_str(&format!("；{}", render_error(msg)));
        }
        if report.errors.len() > 3 {
            s.push_str(&format!("；其余 {} 条错误未列出", report.errors.len() - 3));
        }
    }
    s
}

/// 列出全部采集源。
#[tauri::command]
pub async fn list_sources(state: tauri::State<'_, AppState>) -> Result<Vec<SourceConfig>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || source_config::list(&pool))
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取采集源列表", &e))?
}

/// 新建或更新采集源，返回**落库后**的那份。
///
/// **收的是 `SourceConfigInput` 而不是 `SourceConfig`**：
/// 前端编辑表单常常只发 `{ id, name, url }`——
/// 若按「实体」反序列化，缺的字段会被**默默重置成默认值**
/// （`enabled` 变回 `true`、`weight` 变回 `1.0`）。
/// 输入类型的 `Option` 表达「没传 = 不改它」。
#[tauri::command]
pub async fn save_source(
    state: tauri::State<'_, AppState>,
    source: SourceConfigInput,
) -> Result<SourceConfig, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || source_config::save_input(&pool, &source))
        .await
        .map_err(|e| crate::error::blocked_task_failed("保存采集源", &e))?
}

/// 删除采集源。源下还有素材时拒绝。
#[tauri::command]
pub async fn delete_source(
    state: tauri::State<'_, AppState>,
    id: i64,
) -> Result<(), String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || source_config::delete(&pool, id))
        .await
        .map_err(|e| crate::error::blocked_task_failed("删除采集源", &e))?
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    use crate::models::IpProfile;

    /// 造一份报告（只填关心的字段，其余留默认）。
    fn report() -> CollectReport {
        CollectReport::default()
    }

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造一个**没迁移过**的连接池：里面一张表都没有。
    ///
    /// 用来制造「写库真的失败一次」的 SQLite 错误——
    /// `task_run::finish` 会撞 "no such table: task_run"。
    ///
    /// **不写任何 SQL**：命令层不写 SQL（SQL 只在 `domain/<entity>.rs`），
    /// 测试也不例外——空库是靠「不迁移」得到的，不是靠 `DROP TABLE`。
    fn unmigrated_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let manager = r2d2_sqlite::SqliteConnectionManager::file(dir.path().join("empty.db"));
        let pool = r2d2::Pool::builder()
            .max_size(4)
            .build(manager)
            .expect("建连接池");
        (dir, pool)
    }

    /// 建一条人设，返回它的 id。
    ///
    /// 走 `domain::ip_profile::save` 而不是裸 SQL——命令层不写 SQL
    /// （SQL 只在 `domain/<entity>.rs`），测试也不例外。
    fn seed_ip(pool: &DbPool) -> i64 {
        let p = IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "人设".into(),
            ..Default::default()
        };
        ip_profile::save(pool, &p).expect("建人设").id
    }

    /// 造一个**收集进度**的 sink，并把收到的进度存进 `Arc<Mutex<Vec<Progress>>>`。
    fn progress_sink() -> (Arc<Mutex<Vec<Progress>>>, ProgressSink) {
        let seen = Arc::new(Mutex::new(Vec::<Progress>::new()));
        let s = seen.clone();
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            s.lock().expect("锁进度").push(p);
        });
        (seen, sink)
    }

    /// 读回一条任务记录（按 id）。
    fn task_row(pool: &DbPool, id: i64) -> TaskRun {
        let c = conn(pool).expect("取连接");
        task_run::list(&c, Some(1000))
            .expect("列出任务")
            .into_iter()
            .find(|t| t.id == id)
            .expect("任务记录应存在")
    }

    /// 正常报告：四个计数都要出现在文案里。
    ///
    /// 这条守的是「用户看得懂发生了什么」——只报一个总数的话，
    /// 用户分不清「抓到但没入库」和「压根没抓到」。
    #[test]
    fn summarize_reports_the_four_counters() {
        let mut r = report();
        r.sources = 3;
        r.fetched = 120;
        r.inserted = 100;
        r.updated = 20;
        let s = summarize(&r);
        assert!(s.contains("3 个源"), "应说明处理了几个源，实际: {s}");
        assert!(s.contains("120 条"), "应说明抓到多少条，实际: {s}");
        assert!(s.contains("新增 100 条"), "应说明新增多少条，实际: {s}");
        assert!(s.contains("更新 20 条"), "应说明更新多少条，实际: {s}");
    }

    /// `skipped > 0` 才提「跳过」；`skipped == 0` 时**一个字都不许提**。
    ///
    /// 反过来（跳过 0 个源却说「跳过 0 个停用的源」）会让人以为
    /// 「有源没采到」，是误导。
    #[test]
    fn summarize_mentions_skipped_only_when_there_are_skipped_sources() {
        let mut r = report();
        r.sources = 5;
        r.skipped = 2;
        let s = summarize(&r);
        assert!(s.contains("跳过 2 个停用的源"), "实际: {s}");

        let mut r0 = report();
        r0.sources = 5;
        r0.skipped = 0;
        let s0 = summarize(&r0);
        assert!(!s0.contains("跳过"), "没有源被跳过时不该提「跳过」，实际: {s0}");
    }

    /// `truncated > 0` 才提「超出单源上限未入库」；为 0 时不许提。
    ///
    /// 这条很重要：用户看到「抓到 300 条，新增 50 条」会以为丢了 250 条，
    /// 必须明确告诉他那 250 条是被上限砍掉的。
    ///
    /// **样本刻意做成 `fetched - inserted != truncated`**：
    /// 源 A 抓到 60 条、其中 50 条已存在（所以 `updated = 50`、`inserted = 0`），
    /// 上限砍掉 10 条 → 真的被砍掉的是 **10 条**。
    /// 若实现改成拿 `fetched - inserted`（= 60）来算，就会说「60 条超出上限」，
    /// 让用户以为丢了 60 条——而这 50 条其实是被**更新**了，不是被砍掉。
    #[test]
    fn summarize_mentions_truncated_only_when_entries_were_cut() {
        let mut r = report();
        r.fetched = 60;
        r.inserted = 0;
        r.updated = 50;
        r.truncated = 10;
        let s = summarize(&r);
        assert!(s.contains("10 条超出单源上限未入库"), "实际: {s}");
        assert!(
            !s.contains("60 条超出单源上限未入库"),
            "被砍的是 10 条不是 60 条，实际: {s}"
        );

        let mut r0 = report();
        r0.fetched = 50;
        r0.inserted = 50;
        r0.truncated = 0;
        let s0 = summarize(&r0);
        assert!(
            !s0.contains("超出单源上限"),
            "没砍条数时不该提上限，实际: {s0}"
        );
    }

    /// **出错的源**与**系统级问题**必须分开报，且与采集器的收尾文案同口径。
    ///
    /// `errors` 里混着源级错误（某个源抓不到）与系统级错误
    /// （读源列表失败、撞总时长上限），所以「N 个源出错」只能数
    /// `failed_sources`，不能数 `errors.len()`——
    /// 否则用户会看到「2 个源出错」紧跟着「3 处出错」两个对不上的数字。
    #[test]
    fn summarize_counts_failed_sources_and_system_errors_separately() {
        let mut r = report();
        r.sources = 2;
        r.failed_sources = 2;
        r.errors = vec![
            "源A: 连接超时".to_string(),
            "源B: 返回状态码 404".to_string(),
            "读取采集源失败: 数据库正忙".to_string(),
        ];
        let s = summarize(&r);
        assert!(s.contains("2 个源出错"), "应说清出错了几个源，实际: {s}");
        assert!(
            s.contains("1 处系统级问题"),
            "系统级问题要单独报，实际: {s}"
        );
        assert!(s.contains("源A: 连接超时"), "应带上错误原因，实际: {s}");
    }

    /// 超过 3 条错误时只列前 3 条，其余用「其余 N 条错误未列出」概括。
    ///
    /// 全列出来会让文案长到没法看；但一个数都不列的话用户得去翻日志。
    #[test]
    fn summarize_lists_first_three_errors_and_counts_the_rest() {
        let mut r = report();
        r.failed_sources = 5;
        r.errors = (1..=5)
            .map(|i| format!("错误{i}"))
            .collect::<Vec<String>>();
        let s = summarize(&r);
        assert!(s.contains("5 个源出错"), "实际: {s}");
        assert!(s.contains("错误1"), "应列出第 1 条，实际: {s}");
        assert!(s.contains("错误2"), "应列出第 2 条，实际: {s}");
        assert!(s.contains("错误3"), "应列出第 3 条，实际: {s}");
        assert!(!s.contains("错误4"), "第 4 条不该逐条列出，实际: {s}");
        assert!(
            s.contains("其余 2 条错误未列出"),
            "剩余的应概括成个数，实际: {s}"
        );
    }

    /// 恰好 3 条错误时**不该**出现「其余 N 条错误未列出」。
    ///
    /// `len > 3` 的判断一旦写成 `>= 3`，就会凭空多出「其余 0 条错误未列出」。
    ///
    /// 注意断言的是「其余」而不是「另有」——「另有 N 处系统级问题」是另一件事，
    /// 用的是另一个词。
    #[test]
    fn summarize_does_not_add_a_tail_note_for_exactly_three_errors() {
        let mut r = report();
        r.failed_sources = 3;
        r.errors = vec!["甲".to_string(), "乙".to_string(), "丙".to_string()];
        let s = summarize(&r);
        assert!(s.contains("3 个源出错"), "实际: {s}");
        assert!(
            !s.contains("其余"),
            "恰好 3 条时不该有「其余」，实际: {s}"
        );
        assert!(
            !s.contains("处系统级问题"),
            "3 条都是源级错误，不该报系统级问题，实际: {s}"
        );
    }

    /// 一条错误都没有时，文案里不该出现「出错」。
    #[test]
    fn summarize_stays_quiet_when_there_are_no_errors() {
        let r = report();
        let s = summarize(&r);
        assert!(!s.contains("出错"), "没有错误时不该提「出错」，实际: {s}");
    }

    /// `mark_task_running` 必须真的把任务标成「执行中」。
    ///
    /// 以前这一步的失败被 `let _ =` 吞掉：任务永远停在 queued，
    /// 而用户看到的终态进度却说「做完了」——两个真相互相矛盾。
    #[tokio::test]
    async fn mark_task_running_marks_the_task_as_running() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");

        mark_task_running(pool.clone(), t.id).await.expect("标记执行中");

        let row = task_row(&pool, t.id);
        assert_eq!(row.status, task_run::STATUS_RUNNING, "任务应处于执行中");
        assert!(row.attempt >= 1, "应记录尝试次数，实际: {}", row.attempt);
        assert!(row.started_at.is_some(), "执行中的任务应有开始时间");
        assert!(row.ended_at.is_none(), "还没结束，不该有结束时间");
    }

    /// 没有错误时，任务必须被写成「成功」，且终态进度 `done = true`。
    #[tokio::test]
    async fn finish_collect_job_writes_success_when_there_are_no_errors() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        finish_collect_job(pool.clone(), t.id, &CollectReport::default(), sink).await;

        let row = task_row(&pool, t.id);
        assert_eq!(row.status, task_run::STATUS_SUCCESS, "没有错误应记成功");
        assert!(row.ended_at.is_some(), "结束的任务应有结束时间");

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert!(last.done, "最后一条进度必须是终态（done = true）");
        assert_eq!(last.pct, 100, "终态进度应是 100%");
    }

    /// 有错误时，任务必须被写成「失败」，且文案里说得出「出错」。
    ///
    /// `failed_sources` 与 `errors` **必须配套**：`errors` 里的源级错误
    /// 一条就意味着有一个源没采成，所以 `failed_sources` 是 1。
    /// 两者的口径不一致正是这次要修的问题。
    #[tokio::test]
    async fn finish_collect_job_writes_failed_when_there_are_errors() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        let r = CollectReport {
            failed_sources: 1,
            errors: vec!["源A: 连接超时".to_string()],
            ..Default::default()
        };
        finish_collect_job(pool.clone(), t.id, &r, sink).await;

        let row = task_row(&pool, t.id);
        assert_eq!(row.status, task_run::STATUS_FAILED, "有错误应记失败");
        let msg = row.message.as_deref().expect("失败任务应有说明");
        assert!(msg.contains("出错"), "说明里要说清出错了，实际: {msg}");

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert!(last.done, "最后一条进度必须是终态（done = true）");
    }

    /// `run_collect_job` 在**一个源都没有**时要走完整个流程。
    ///
    /// 这条路径**不联网**（没有源可采）：标记执行中 → 采集 → 写任务结果 →
    /// 发终态进度。任务最终必须是「成功」，且终态进度必须 `done = true`。
    #[tokio::test]
    async fn run_collect_job_finishes_the_whole_flow_with_no_sources() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        run_collect_job(pool.clone(), ip_id, t.id, sink).await;

        let row = task_row(&pool, t.id);
        assert_eq!(row.status, task_run::STATUS_SUCCESS, "没出错应记成功");
        assert!(row.ended_at.is_some(), "结束的任务应有结束时间");

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert!(last.done, "最后一条进度必须是终态（done = true）");
        assert_eq!(last.pct, 100, "终态进度应是 100%");
    }

    /// 每一条进度都必须带**正确的任务 id**。
    ///
    /// 没有它就无法区分并发跑的两条采集流——同一个 `job` 可能对应多个任务，
    /// 前端只能靠它把进度事件路由到对应的任务。
    #[tokio::test]
    async fn every_progress_carries_the_task_id() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        run_collect_job(pool.clone(), ip_id, t.id, sink).await;

        let seen = seen.lock().expect("锁进度");
        assert!(!seen.is_empty(), "应至少发一条进度");
        for p in seen.iter() {
            assert_eq!(
                p.task_id, t.id,
                "进度事件必须带任务 id（task_id = {}），实际: {p:?}",
                t.id
            );
        }
    }

    /// 任务结果写不进库时，用户看到的话必须说清楚「结果没记上」，
    /// 而且**不能漏出 SQLite 的英文原文**。
    ///
    /// 做法：让写库真的失败一次——**用一张没迁移过的库**（里面根本没有
    /// `task_run` 表），于是 `task_run::finish` 会撞上真正的 SQLite 错误。
    ///
    /// **不在这里写 `DROP TABLE`**：命令层不写 SQL（SQL 只在
    /// `domain/<entity>.rs`），测试也不例外——空库是靠「不迁移」得到的。
    #[tokio::test]
    async fn finish_collect_job_reports_a_failed_write_in_chinese() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_COLLECT).expect("创建任务");

        // 一个**没迁移过**的库：写任务结果必然失败。
        let (_empty_dir, broken_pool) = unmigrated_pool();
        let (seen, sink) = progress_sink();

        finish_collect_job(broken_pool, task.id, &CollectReport::default(), sink).await;

        let msgs = seen.lock().expect("锁进度").clone();
        let last = msgs.last().expect("应该有一条终态进度");
        assert!(last.done, "最后一条应该是终态进度");
        assert!(
            last.msg.contains("任务结果未能写入数据库"),
            "用户应该被告知结果没记上，实际: {}",
            last.msg
        );
        assert!(
            !last.msg.contains("no such table") && !last.msg.contains("SQL"),
            "不该漏出 SQLite 英文原文，实际: {}",
            last.msg
        );
        // **进度文案的后缀里不许嵌错误详情**——
        // 错误文案用半角冒号、进度文案用全角，
        // 两者混在同一条消息里会看到一半一半的冒号。
        //
        // **现在可以钉整条消息了**：终态进度文案走的是**进度口径**的渲染
        // （`summarize_progress`），错误详情里的分句冒号**已经**被换成全角，
        // 所以整条消息里**不该再有半角「: 」**。
        // 以前钉不了整条，是因为错误详情原样进进度（半角）——
        // 那时只能退而求其次钉后缀；口径统一之后就不必了。
        //
        // 这条报告**没有错误**，所以整条消息里连一个分句冒号都没有——
        // 真正带错误详情的那条由
        // `the_terminal_progress_message_uses_progress_punctuation` 钉。
        assert!(
            !last.msg.contains(": "),
            "终态进度文案里不该有半角冒号（进度文案用全角），实际: {}",
            last.msg
        );
        let suffix = last.msg.rsplit_once('（').map(|(_, s)| s).unwrap_or("");
        assert_eq!(
            suffix, "任务结果未能写入数据库）",
            "进度文案的后缀不该嵌错误详情（错误文案用半角冒号、进度文案用全角，混在一起一条消息里两种冒号并存），实际: {}",
            last.msg
        );
    }

    /// **任务行半角、进度行全角**——两种口径**各自钉住**。
    ///
    /// **为什么要两种都钉**：它们是**故意**不同的（语境不同）：
    /// - **任务行**是**错误文案**（「哪里失败了、为什么」）→ 分句冒号**半角**；
    /// - **进度行**是**进度文案** → 分句冒号**全角**。
    ///
    /// 只钉一种的话，把另一种改掉没有测试会红——
    /// 而用户看到的是「前面全角、最后一条半角」的混排。
    ///
    /// **URL 里的冒号不许动**：`https://` 的冒号后面跟的是 `/` 不是空格，
    /// 属于**技术记号**（和 `ip_id` 同性质）——换成全角会让用户点不开链接。
    #[test]
    fn the_task_row_keeps_half_width_colons_and_the_progress_text_does_not() {
        let mut r = report();
        r.failed_sources = 1;
        r.errors = vec!["源A: 采集源返回状态码 404: https://example.com/feed.xml".to_string()];

        // 任务行：半角。
        let task_text = summarize(&r);
        assert!(
            task_text.contains(": "),
            "任务行是错误文案，分句冒号应是半角，实际: {task_text}"
        );
        assert!(
            task_text.contains("源A: 采集源返回状态码 404"),
            "任务行应保留错误详情原文，实际: {task_text}"
        );

        // 进度行：全角。
        let progress_text = summarize_progress(&r);
        assert!(
            !progress_text.contains(": "),
            "进度文案不该有半角冒号，实际: {progress_text}"
        );
        assert!(
            progress_text.contains("源A：采集源返回状态码 404"),
            "进度文案应把分句冒号换成全角，实际: {progress_text}"
        );
        assert!(
            progress_text.contains("https://example.com/feed.xml"),
            "URL 里的冒号是技术记号，不许被换成全角，实际: {progress_text}"
        );
        // **信息一个字都不许丢**。
        assert!(
            progress_text.contains("源A") && progress_text.contains("404"),
            "错误详情不许丢（终态进度是 S2 里唯一的诊断入口），实际: {progress_text}"
        );
        assert!(
            progress_text.contains("1 个源出错"),
            "应报出出错的源数，实际: {progress_text}"
        );
    }

    /// **终态进度文案**（用户屏幕上最后那一行）必须按**进度口径**渲染。
    ///
    /// 以前终态进度直接用 `summarize()` 的结果——那是**任务行**的口径
    /// （错误详情半角冒号）。于是用户看到的是：
    /// 「正在采集：源A」（全角）…… 最后一条「…；源A: 采集源返回状态码 404: https://…」（半角），
    /// **一条消息里两种冒号并存**。
    ///
    /// 这里钉的是**整条**终态进度文案：不含半角「: 」，
    /// 但**「源A」「404」「1 个源出错」一个都不许丢**——
    /// 任务列表要到 S3 才渲染，终态进度是 S2 里用户**唯一的诊断入口**。
    #[tokio::test]
    async fn the_terminal_progress_message_uses_progress_punctuation() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        let r = CollectReport {
            sources: 1,
            failed_sources: 1,
            errors: vec!["源A: 采集源返回状态码 404: https://example.com/feed.xml".to_string()],
            ..Default::default()
        };
        finish_collect_job(pool.clone(), t.id, &r, sink).await;

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert!(last.done, "最后一条进度必须是终态（done = true）");
        let msg = &last.msg;
        assert!(
            !msg.contains(": "),
            "终态进度文案里不该有半角冒号（进度文案用全角），实际: {msg}"
        );
        assert!(msg.contains("源A"), "信息不许丢：应指出是哪个源，实际: {msg}");
        assert!(msg.contains("404"), "信息不许丢：应说清状态码，实际: {msg}");
        assert!(msg.contains("1 个源出错"), "应报出出错源数，实际: {msg}");
        assert!(
            msg.contains("https://example.com/feed.xml"),
            "URL 里的冒号是技术记号，不许被换成全角，实际: {msg}"
        );

        // **任务行仍然是错误文案口径**：分句冒号保持半角，详情原文保留。
        let row = task_row(&pool, t.id);
        assert_eq!(row.status, task_run::STATUS_FAILED, "有错误应记失败");
        let row_msg = row.message.as_deref().expect("失败任务应有说明");
        assert!(
            row_msg.contains(": "),
            "任务行是错误文案，分句冒号应是半角，实际: {row_msg}"
        );
        assert!(
            row_msg.contains("源A: 采集源返回状态码 404: https://example.com/feed.xml"),
            "任务行应保留错误详情原文，实际: {row_msg}"
        );
    }

    /// **没有错误时，终态进度文案里不该有多余的分号。**
    ///
    /// 错误详情是用「；」串进汇总的——一条错误都没有时，
    /// 那个「；」不该出现（否则末尾挂着一个孤零零的分号）。
    #[tokio::test]
    async fn the_terminal_progress_message_has_no_stray_separator_without_errors() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        let r = CollectReport {
            sources: 2,
            fetched: 5,
            inserted: 5,
            ..Default::default()
        };
        finish_collect_job(pool.clone(), t.id, &r, sink).await;

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert!(last.done, "最后一条进度必须是终态（done = true）");
        assert!(
            !last.msg.contains("；"),
            "没有错误时不该有多余的分号，实际: {}",
            last.msg
        );
        assert!(
            last.msg.contains("处理 2 个源"),
            "计数部分仍应说清处理了几个源，实际: {}",
            last.msg
        );
    }

    /// **「写任务结果失败 → 再尽力标一次 failed」这条恢复路径必须真的走到。**
    ///
    /// 以前这条路径**零覆盖**：整块删掉，318 条 Rust 测试 + 63 条前端测试
    /// 照样全绿。原因是它**造不出来**——
    /// `task_run::finish` 与 `task_run::finish_if_not_finished` 的失败条件不同，
    /// 同一个池上「第一次写报 Err、第二次写真的改到了行」自然不可能发生。
    ///
    /// 现在「写任务结果」这一步是**可注入的**（见 `TaskResultWriter`）：
    /// 这里注入一个**必定失败**的写入口，而随后的「标 failed」走**真实**的库。
    ///
    /// **断言四件事**：
    /// 1. 任务行最终是 `failed`（不是永远停在 `running`）；
    /// 2. `ended_at` 非空；
    /// 3. `message` 以「任务结果未能写入数据库」开头；
    /// 4. **终态进度照样发出来了**（`done = true`）——写库失败不能让界面卡住。
    #[tokio::test]
    async fn a_failed_task_result_write_still_marks_the_task_failed() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        // 注入一个**必定失败**的写入口：写任务结果这一步失败，
        // 而随后的「标 failed」用的是**真实**的写入口（走同一个池）。
        let failing: TaskResultWriter = Arc::new(
            |_c: &DbConn, _task_id: i64, _status: &str, _message: &str| {
                Err("注入的失败：模拟写任务结果失败".to_string())
            },
        );

        finish_collect_job_with(
            pool.clone(),
            t.id,
            &CollectReport::default(),
            sink,
            failing,
        )
        .await;

        let row = task_row(&pool, t.id);
        assert_eq!(
            row.status,
            task_run::STATUS_FAILED,
            "写任务结果失败后，应尽力把任务标成失败（而不是永远停在 running）"
        );
        assert!(row.ended_at.is_some(), "失败的任务应有结束时间");
        let msg = row.message.as_deref().expect("失败任务应有说明");
        assert!(
            msg.starts_with("任务结果未能写入数据库"),
            "任务行应写明结果没记上，实际: {msg}"
        );

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert!(
            last.done,
            "即使写库失败也必须发终态进度，否则前端进度条永远转圈"
        );
        assert!(
            last.msg.contains("任务结果未能写入数据库"),
            "终态进度也要告诉用户结果没记上，实际: {}",
            last.msg
        );
    }

    /// `JoinError` 的原文是英文的，**不许进用户可见文案**。
    #[tokio::test]
    async fn blocked_task_error_text_is_chinese() {
        // 造一个真实的 `JoinError`：让一个阻塞任务 panic。
        let e = tokio::spawn(async { panic!("boom") })
            .await
            .expect_err("panic 的任务应该返回 Err");
        let msg = crate::error::blocked_task_failed("读取素材列表", &e);
        assert!(msg.contains("读取素材列表"), "实际: {msg}");
        assert!(
            !msg.contains("panicked") && !msg.contains("boom"),
            "不该漏出英文原文，实际: {msg}"
        );
    }

    /// panic 的任务体 → 任务行必须落到 `failed`，且必须发出终态进度。
    ///
    /// **这条守的是「panic → 标失败」这条路径**：
    /// 它在 `collect_materials` 里没法驱动（那个命令要 `AppHandle`），
    /// 所以被抽成了 `run_guarded`——这里塞一个 `panic!()` 的 job 进去。
    /// 没有这条的话，把 `tokio::spawn` 改回直接 `.await` 也照样全绿，
    /// 而「任务行永远停在 running」就静悄悄复活了。
    ///
    /// **断言两件事**：
    /// 1. 任务行落到了 `failed`（且有结束时间）；
    /// 2. **发过一条 `done = true` 的进度**——不发的话前端进度条永远转圈。
    #[tokio::test]
    async fn panicking_job_marks_task_failed_and_emits_terminal_progress() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        task_run::mark_running(&c, task.id).expect("标记运行");

        let (seen, sink) = progress_sink();

        run_guarded(pool.clone(), task.id, async { panic!("采集任务炸了") }, sink).await;

        // **用一条新连接读**（`task_row` 走的是池子）：
        // 失败标记是在池子的另一条连接上写的，读要能看到它已提交。
        let row = task_row(&pool, task.id);
        assert_eq!(row.status, task_run::STATUS_FAILED, "panic 的任务应标成失败");
        assert!(row.ended_at.is_some(), "失败的任务应有结束时间");

        let seen = seen.lock().expect("锁进度");
        assert!(
            seen.iter().any(|p| p.done),
            "panic 后必须发出 done = true 的终态进度，否则前端进度条永远转圈"
        );
    }

    /// panic 发生在**任务已经写完 success 之后**时，那条任务必须**保持成功**——
    /// 不能被改回 failed，原来那条采集汇总文案也不能被抹掉。
    ///
    /// **这个时序是真的**：panic 发生在**最后一次进度发送**里
    /// （`finish_collect_job` 写完 success 之后、发终态进度时炸了）。
    ///
    /// **这条守的是 `run_guarded` 选用哪个写库函数**：
    /// - `domain` 层那条同名测试直接调 domain 函数，**绕过**了 `run_guarded`；
    /// - 「panic 标失败」那条测试的任务还在 `running` 态——
    ///   带守卫与不带守卫的结果**完全一样**（都标成 failed）。
    ///
    /// 两条现有用例都杀不掉「把 `finish_if_not_finished` 换成 `finish`」这个变异，
    /// 只能靠这条。
    ///
    /// **注意**：任务行**预先处于终态**是本用例的**前提**，不是异常——
    /// `run_guarded` 在 `tokio::spawn` 之前不碰任务行，所以这是合法入参状态。
    #[tokio::test]
    async fn panic_after_a_successful_write_keeps_the_task_successful() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        task_run::mark_running(&c, task.id).expect("标记运行");
        // 采集已经跑完，结果也已经写进库了。
        task_run::finish(&c, task.id, task_run::STATUS_SUCCESS, Some("采到 3 条")).expect("写成功");

        let (seen, sink) = progress_sink();
        // 最后那次进度发送里炸了。
        run_guarded(
            pool.clone(),
            task.id,
            async { panic!("最后一条进度炸了") },
            sink,
        )
        .await;

        let row = task_row(&pool, task.id);
        assert_eq!(
            row.status,
            task_run::STATUS_SUCCESS,
            "已经成功的任务不该被改回失败"
        );
        assert_eq!(
            row.message.as_deref(),
            Some("采到 3 条"),
            "原来的采集汇总文案不该被抹掉"
        );
        // 前端仍然要收到一条终态进度，否则进度条永远转圈。
        let seen = seen.lock().expect("锁进度");
        assert!(
            seen.iter().any(|p| p.done),
            "panic 后仍必须发一条 done = true 的终态进度"
        );
    }

    /// 人设不存在时，**必须**用中文告诉用户「人设不存在」，而且**不能**启动采集。
    ///
    /// 这条守的是「预检真的有效果」：以前预检用的是 `ip_profile::get`，
    /// 它把「查无此行」与「数据库出错」都变成 `Err`，命令层一律报成
    /// 「人设不存在」——于是「数据库正忙」也被说成「人设没了」。
    /// 现在预检走 `ip_profile::exists`，**「不存在」与「数据库故障」分开**：
    /// 不存在 → 中文提示；数据库故障 → 数据库自己的中文错误，原样透出。
    #[tokio::test]
    async fn collect_refuses_to_start_when_the_persona_does_not_exist() {
        let (_dir, pool) = temp_pool();
        // 库里一个人设都没有——id = 1 一定不存在。
        let err = ensure_persona_exists(pool.clone(), 1)
            .await
            .expect_err("人设不存在时必须报错");
        assert!(
            err.contains("人设不存在"),
            "用户应该被告知人设不存在，实际: {err}"
        );
        assert!(
            !err.contains("no such table") && !err.contains("SQL"),
            "不该漏出 SQLite 英文原文，实际: {err}"
        );
    }

    /// 人设存在时，预检必须放行。
    ///
    /// 「存在性检查」一旦写反（永远返回 false / 永远返回 true），
    /// 采集要么永远起不来，要么永远拦不住不存在的人设——
    /// 这条把两个方向都钉住。
    #[tokio::test]
    async fn collect_starts_when_the_persona_exists() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        ensure_persona_exists(pool.clone(), ip_id)
            .await
            .expect("人设存在时应放行");
    }

    /// 「数据库出故障」与「人设不存在」**必须**是两种不同的结果。
    ///
    /// 用一个**没迁移过**的库 → 存在性查询直接失败（不是「查无此行」）。
    /// 这时**不能**报「人设不存在」——那会把用户带偏（用户会去检查人设列表，
    /// 而真正的原因是数据库坏了）。
    ///
    /// **不在这里写 `DROP TABLE`**：命令层不写 SQL（SQL 只在
    /// `domain/<entity>.rs`），测试也不例外——空库是靠「不迁移」得到的。
    #[tokio::test]
    async fn a_database_failure_is_not_reported_as_a_missing_persona() {
        let (_dir, broken_pool) = unmigrated_pool();

        let err = ensure_persona_exists(broken_pool, 1)
            .await
            .expect_err("表没了，预检应该失败");
        assert!(
            !err.contains("人设不存在"),
            "数据库故障不该报成「人设不存在」，实际: {err}"
        );
        assert!(
            !err.contains("no such table") && !err.contains("SQL"),
            "不该漏出 SQLite 英文原文，实际: {err}"
        );
    }

    /// **同一个人设不能同时采两次**。
    ///
    /// 这条守的是「连点两次采集」：以前两个任务会一起跑，
    /// 白白翻倍的网络请求，还互相抢全局限速器的配额。
    ///
    /// **用专门的 id**（9001/9002/…）：这些用例在同一个进程里
    /// **并行**跑，共用一个全局集合——共用 id 会互相干扰。
    #[test]
    fn a_second_collect_for_the_same_persona_is_refused() {
        let _slot = acquire_collect_slot(9001).expect("第一次占用应成功");
        let err = acquire_collect_slot(9001).expect_err("同一个人设不该能同时采两次");
        assert!(
            err.contains("采集任务在运行"),
            "应说明已有一个任务在跑，实际: {err}"
        );
    }

    /// **不同的人设可以同时采**。
    ///
    /// 守卫挡的是「同一人设重复采」，不是「全局只能采一个」——
    /// 方向反了就会把用户完全堵死。
    #[test]
    fn different_personas_can_collect_at_the_same_time() {
        let _a = acquire_collect_slot(9002).expect("人设甲应成功");
        let _b = acquire_collect_slot(9003).expect("人设乙应成功");
    }

    /// **释放之后要能再占**。
    ///
    /// 释放靠 `Drop`——而 `Drop` 在**任务体 panic** 时也会跑（栈展开）。
    /// 这条不测 panic，只测「守卫析构后能重新占用」；
    /// 守的是「占用位不会泄漏」——
    /// 泄漏一次，这个人的采集就**永久**被挡住了。
    #[test]
    fn the_collect_slot_is_released_when_the_guard_is_dropped() {
        {
            let _slot = acquire_collect_slot(9004).expect("占用");
            assert!(
                acquire_collect_slot(9004).is_err(),
                "占用期间不该能再占"
            );
        }
        assert!(
            acquire_collect_slot(9004).is_ok(),
            "守卫析构后应能重新占用"
        );
    }

    /// **采集位必须活到后台任务结束**——
    /// 任务还在跑的时候，同一个人设不能开始第二次采集。
    ///
    /// 这条守的是「守卫有没有被搬进后台任务」这段**接线**：
    /// 命令 `collect_materials` 要 `AppHandle`，单测驱动不了，
    /// 所以这段接线由 `run_collect_guarded` 承担、由本条用例直接驱动。
    ///
    /// **为什么不能只用一个永不结束的 job**：还得保证后台任务**真的被 poll 过**
    /// ——否则「守卫提前释放」这个变异可能还没来得及发生，断言就绿了（假绿）。
    /// 所以这里用一个 `Notify` 等到任务体真的启动，再断言。
    #[tokio::test]
    async fn the_collect_slot_is_held_until_the_background_job_finishes() {
        let slot = acquire_collect_slot(9005).expect("占用");
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let sink: ProgressSink = Arc::new(|_| {});

        // 任务体启动的信号 + 让任务体一直等下去的信号。
        let started = Arc::new(tokio::sync::Notify::new());
        let started2 = started.clone();
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel::<()>();

        let handle = tokio::spawn(run_collect_guarded(
            slot,
            pool.clone(),
            task.id,
            async move {
                started2.notify_one();
                let _ = finish_rx.await;
            },
            sink,
        ));

        // **必须等到任务体真的跑起来**：否则「提前释放」还没发生，断言会假绿。
        tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
            .await
            .expect("后台任务应在 5 秒内启动");

        assert!(
            acquire_collect_slot(9005).is_err(),
            "后台任务还在跑时，同一个人设不该能开始第二次采集"
        );

        // 让任务结束 → 守卫随函数结束被释放 → 能再占。
        let _ = finish_tx.send(());
        handle.await.expect("后台任务应正常结束");
        assert!(
            acquire_collect_slot(9005).is_ok(),
            "后台任务结束后，采集位必须被释放"
        );
    }
}
```

- [ ] **Step 3: 写 `commands/task.rs`**

创建 `src-tauri/src/commands/task.rs`：

```rust
use crate::domain::task_run;
use crate::infra::db::conn;
use crate::models::TaskRun;
use crate::state::AppState;

/// 列出最近的任务记录。
#[tauri::command]
pub async fn list_task_runs(
    state: tauri::State<'_, AppState>,
    limit: Option<i64>,
) -> Result<Vec<TaskRun>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        // `conn()` 返回的已经是中文 `String`，不用再 `map_err` 包一层。
        let c = conn(&pool)?;
        task_run::list(&c, limit)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取任务列表", &e))?
}
```

**同时注册两个新模块**：`src-tauri/src/commands/mod.rs` 改成：

```rust
pub mod ip;
pub mod material;
pub mod settings;
pub mod task;
```

> **漏了这一步就编译不过**：`lib.rs` 里写的是 `commands::material::list_materials`，
> 而 `commands/mod.rs` 没写 `pub mod material;` → rustc 报
> `unresolved module commands::material`。
> **没在 `mod.rs` 里 `pub mod` 声明的 `.rs` 文件不会被 rustc 编译**——
> 这不只是「找不到」，而是那个文件里的所有代码都等于没写。

- [ ] **Step 4: 注册命令**

`src-tauri/src/lib.rs` 的 `invoke_handler` 改成：

```rust
        .invoke_handler(tauri::generate_handler![
            commands::settings::get_settings,
            commands::settings::save_settings,
            commands::settings::ping,
            commands::ip::list_ips,
            commands::ip::get_ip_profile,
            commands::ip::save_ip_profile,
            commands::ip::preview_prompt,
            commands::material::list_materials,
            commands::material::add_material,
            commands::material::collect_materials,
            commands::material::list_sources,
            commands::material::save_source,
            commands::material::delete_source,
            commands::task::list_task_runs,
        ])
```

- [ ] **Step 5: 跑测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

Expected: 测试全绿；clippy 无告警

> **别只看退出码**：没在 `mod.rs` 里 `pub mod` 声明的 `.rs` 文件**不会被编译**，
> `cargo test <过滤词>` 会匹配到 0 个测试并打印 `ok`（假绿）。
> 必须核对**每个测试二进制**的 passed 数量：
> lib **263** + `ip_commands` 4 + `ip_profile_persistence` 2 + `model_defaults` 4 = **273 条**。
>
> 本任务的 12 条命令层测试里有 **5 条是任务状态机的**（queued → running → success/failed），
> 它们**不联网**（一个源都没有），所以跑得快、也不该有网络抖动。

- [ ] **Step 6: 提交**

```bash
git add src-tauri/src/commands/material.rs src-tauri/src/commands/task.rs src-tauri/src/commands/mod.rs src-tauri/src/models.rs src-tauri/src/lib.rs
git commit -m "feat(app): 素材与采集源命令，采集走后台任务 + task://progress"
```

> **写库失败不许被 `let _ =` 吞掉**：`mark_running` / `finish` 失败时任务行会永远停在 `running`，
> 而用户收到的终态进度却说「做完了」——两个真相互相矛盾，而且连一行日志都没有。
> 正确做法：**重试一次** + `tracing::warn!` 留痕 + 终态文案说实话（「任务结果未能写入数据库：…」）。

---

## Task 9b: 用户可见错误文案不许泄漏英文原文

Task 9 的评审顺带查出**一处既有泄漏**：`domain/ip_profile.rs` 有 7 处把 `rusqlite::Error`
原文直接插进给用户看的字符串（"no such table: ip_profile"、"unable to open database file"…）。

**为什么既有守卫没抓住**：`infra/db.rs` 里的
`domain_layer_does_not_use_raw_sqlite_error_text` 只查 `brief_error(` 这个**标识符**，
而裸插值（`format!("...{e}")`）里根本没有这个标识符——扫描器看不见它。

**所以这条必须用运行时测试钉住**，不能只靠静态扫描。

**Files:**
- Modify: `src-tauri/src/domain/ip_profile.rs`（7 处改 `brief_db_error` + 1 条运行时测试）
- Modify: `src-tauri/src/domain/collector.rs`（3 处 `JoinError` 英文原文 → 中文 + 日志）
- Modify: `src-tauri/src/commands/material.rs`（后台编排去掉 `tauri::async_runtime`）
- Modify: `src-tauri/src/models.rs` + `src-tauri/src/infra/db.rs`（注释里的「IPC 层」改中文措辞）

- [ ] **Step 1: `ip_profile.rs` 的 7 处裸插值改 `brief_db_error`**

| 位置 | 现状 | 改成 |
|---|---|---|
| 列表查询 prepare | `format!("准备人设列表查询失败: {e}")` | `format!("准备人设列表查询失败: {}", brief_db_error(&e))` |
| 列表查询 query_map | `format!("查询人设列表失败: {e}")` | `format!("查询人设列表失败: {}", brief_db_error(&e))` |
| 列表逐行读取 | `format!("读取人设列表出错: {e}")` | `format!("读取人设列表出错: {}", brief_db_error(&e))` |
| 单条查询 prepare | `format!("准备人设查询失败: {e}")` | `format!("准备人设查询失败: {}", brief_db_error(&e))` |
| 单条查询 row | `format!("读取人设失败: {other}")` | `format!("读取人设失败: {}", brief_db_error(&other))` |
| UPDATE | `format!("更新人设失败: {e}")` | `format!("更新人设失败: {}", brief_db_error(&e))` |
| INSERT | `format!("新建人设失败: {e}")` | `format!("新建人设失败: {}", brief_db_error(&e))` |

「查无此行 → "人设不存在"」那一条**保持不变**（已经是中文）。

- [ ] **Step 2: 加运行时测试**

```rust
/// **数据库出错时不能把 SQLite 英文原文漏给用户**。
///
/// 静态守卫（`infra/db.rs` 的 `domain_layer_does_not_use_raw_sqlite_error_text`）
/// 只查 `brief_error(` 这个标识符，抓不到 `{e}` 这种裸插值——
/// 所以这条必须用运行时测试钉住：把表删掉，让查询真的失败一次，
/// 看返回给用户的到底是不是中文。
#[test]
fn db_errors_are_not_leaked_in_english() {
    let (_dir, pool) = temp_pool();
    let conn = conn(&pool).expect("取连接");
    conn.execute("DROP TABLE ip_profile", [])
        .expect("删掉人设表");

    let err = list(&pool).expect_err("表没了，列出人设应该失败");
    assert!(
        err.contains("失败"),
        "错误文案要有中文说明，实际: {err}"
    );
    assert!(
        !err.contains("no such table") && !err.contains("unable to open"),
        "不该漏出 SQLite 英文原文，实际: {err}"
    );
}
```

- [ ] **Step 3: `collector.rs` 的 3 处 `JoinError` 英文原文**

`report.errors` 里的每一条都会被 `commands/material.rs` 的 `summarize` 用「；」串成
一句给用户看的总结句，所以这里的英文 panic 载荷很扎眼。
**只改 `JoinError` 这 3 处**（同一文件里其它 `{e}` 的 `e` 已经是中文，别动）：

```rust
// `JoinError` 的原文是英文的（"task 3 panicked with message ..."），
// 不许进用户可见的 `errors`——它会被 `summarize` 串成一整句给用户看。
// 原始信息只进日志。
tracing::debug!(error = %e, "读取采集源列表的阻塞任务失败");
report.errors.push("读取采集源任务失败".to_string());
```

- [ ] **Step 4: `commands/material.rs` 的后台编排去掉 `tauri::`**

`run_collect_job` 已经不带 `AppHandle`/`State`、进度出口是注入的 sink（这条做对了），
但 `mark_task_running` / `write_task_result` 仍调 `tauri::async_runtime::spawn_blocking`——
这段「不依赖 Tauri 的编排」里还留着 `tauri::` 符号。改成 `tokio::task::spawn_blocking`
（`tokio` 是正式依赖，`features = ["full"]`）。

`collect_materials`（命令层）里的 `tauri::async_runtime::spawn_blocking` **保持不动**。

> `tokio::task::spawn_blocking` 需要调用方在 tokio 运行时里：
> 生产路径是 `tauri::async_runtime::spawn`（Tauri 的全局 tokio 运行时），
> 测试路径是 `#[tokio::test]`（自带运行时）——两条路都在运行时里，**不会** panic。
> 那 5 条任务状态机的单测会真的调这两个函数，改完它们必须仍然全绿。

- [ ] **Step 5: 注释里的「IPC 层」改中文措辞**

「IP」二字是禁用词（指知识 IP / 个人 IP 这个产品术语）。源文件注释里的「IPC 层」
虽然指的是进程间通信这个协议、不是那个术语，但为了不给人留下判断空间，改掉：

- `models.rs`：`从 IPC 层抛出去` → `直接抛给前端`
- `models.rs`：`从 IPC 层漏给用户` → `漏到用户面前`
- `infra/db.rs`：`跨 IPC 送到前端` → `跨进程送到前端`

> 计划文档里的「IPC 契约测试」等**不要改**——那是技术术语的章节名，不是产品术语。

- [ ] **Step 6: 跑测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

Expected: 全绿，**≥ 274 条**（lib ≥ 264 + 集成 10）；clippy 零告警

> 变异验证：把 `ip_profile.rs` 里**故意改回**一处裸插值（`brief_db_error(&e)` 写成 `{e}`），
> 确认 `db_errors_are_not_leaked_in_english` **会红**。做完**必须还原**。

- [ ] **Step 7: 提交**

```bash
git add src-tauri/src/domain/ip_profile.rs src-tauri/src/domain/collector.rs src-tauri/src/commands/material.rs src-tauri/src/models.rs src-tauri/src/infra/db.rs
git commit -m "fix(app): 人设与采集的错误文案不再泄漏英文原文，任务编排去掉 tauri 依赖"
```

---

## Task 9c: 代码质量评审的修复轮（JoinError 文案 / 人设校验 / 兜底标失败）

Task 9 与 Task 9b 的**代码质量评审**提了 1 个 Critical、3 个 Important、若干 Minor。
这一轮把它们修掉。评审意见逐条列在下面，实现时逐条对照。

### 评审结论摘要

| 编号 | 位置 | 问题 | 严重度 |
|---|---|---|---|
| C1 | `commands/material.rs` 人设预检 | `JoinError` 的英文原文被插进**用户可见**的错误文案 | Critical |
| I1 | `commands/material.rs` 人设预检 | `map_err(\|_\| "人设不存在")` 把「数据库正忙」也报成「人设不存在」 | Important |
| I2 | `commands/material.rs` 「任务结果未能写入数据库」分支 | 这条**唯一**会把数据库错误写进用户文案的分支**零覆盖** | Important |
| I3 | `commands/material.rs` 整个文件 | 一个文件同时干两件事（Tauri 命令适配 + 任务编排） | Important |
| M1 | `commands/material.rs` 顶部注释 | 指向尚不存在的 `src/api/material.ts` | Minor |
| M2 | `commands/**` 共 7 处 | 其余 `JoinError` 裸插值（与 C1 同一类） | Minor |
| M3 | `commands/material.rs` | `mark_task_running` 与 `write_task_result` 结构完全一样 | Minor |
| M4 | `domain/collector.rs` 3 处 | 同一段 `JoinError` 处理抄了三遍 | Minor |
| M5 | `commands/material.rs` 后台任务 | `JoinHandle` 被丢弃，任务体 panic 时任务行永远停在 `running` | Minor |
| M7 | `commands/task.rs` | `let conn = conn(&pool)?;` 把函数名遮蔽掉了 | Minor |
| M10 | 四个文件 | 用户可见文案里半角「: 」与全角「：」混用 | Minor |

**明确不在这一轮做**（记到「本切片明确不做的事」表里）：M6（`SourceConfig` 的 `#[serde(default)]` 把缺省的 `id` 补成 0，可能把一次「更新」变成「新建」）、M8（`cargo fmt`——仓库整体不是 fmt-clean 的，本仓库不把 fmt 当门禁）、M9（`domain/collector.rs` 里提到 `tests/collect_pipeline.rs` 的注释——**Task 14 会真的建这个文件**，到那时就成立了）。

### Step 1: 新建 `src-tauri/src/error.rs`

**Files:**
- Modify: `src-tauri/src/lib.rs`（加 `mod error;`）
- Create: `src-tauri/src/error.rs`

```rust
//! 用户可见错误的**统一措辞**。
//!
//! 只放「把底层错误翻译成一句能直接给用户看的中文」这类函数，
//! 不放业务逻辑，也**不碰 Tauri**——`domain/**` 与 `commands/**` 都要用它。

/// 把阻塞任务的错误换成一句中文。
///
/// **底层错误的类型有两种**，但原文都是英文：
/// - `tauri::async_runtime::spawn_blocking(...).await` → `Err(tauri::Error)`，
///   它的 `JoinError` 变体是 `#[error(transparent)]`，`Display` 就是 tokio 那个；
/// - `tokio::task::spawn_blocking(...).await` → `Err(tokio::task::JoinError)`。
///
/// 两者原文都是 `"task 3 panicked with message \"...\""` / `"task join failed"`，
/// 直接插进用户可见文案就是把英文糊到用户脸上。
/// 原始信息只进日志（`tracing::debug!`），用户看到的是「{ctx}的任务失败」。
///
/// `ctx` 写**动作**（「读取素材列表」），不写主语——
/// 主语由调用方那层补（「读取素材列表的任务失败」）。
///
/// 泛型参数只要求 `Display`——两种错误类型都能传进来。
pub fn blocked_task_failed<E: std::fmt::Display>(ctx: &str, e: &E) -> String {
    tracing::debug!(error = %e, "{}", ctx);
    format!("{ctx}的任务失败")
}
```

在 `src-tauri/src/lib.rs` 的模块声明区加一行 `mod error;`（**放在 `mod models;` 附近**，保持字母序附近即可）。

### Step 2: `commands/material.rs` 的 7 处 `JoinError` 裸插值全部换掉

**Files:**
- Modify: `src-tauri/src/commands/material.rs`

涉及的 7 处（现状）：

| 行 | 现状 | 改成 |
|---|---|---|
| 35 | `format!("读取素材列表任务失败: {e}")` | `crate::error::blocked_task_failed("读取素材列表", &e)` |
| 60 | `format!("录入素材任务失败: {e}")` | `crate::error::blocked_task_failed("录入素材", &e)` |
| 79 | `format!("校验人设的任务失败: {e}")` | `crate::error::blocked_task_failed("校验人设", &e)` |
| 92 | `format!("创建采集任务失败: {e}")` | `crate::error::blocked_task_failed("创建采集任务", &e)` |
| 288 | `format!("读取采集源列表任务失败: {e}")` | `crate::error::blocked_task_failed("读取采集源列表", &e)` |
| 300 | `format!("保存采集源任务失败: {e}")` | `crate::error::blocked_task_failed("保存采集源", &e)` |
| 312 | `format!("删除采集源任务失败: {e}")` | `crate::error::blocked_task_failed("删除采集源", &e)` |

写法统一成：

```rust
    tauri::async_runtime::spawn_blocking(move || {
        material::list(&pool, ip_id, category.as_deref(), limit)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取素材列表", &e))?
```

> `map_err` 的闭包拿到的错误类型：`tauri::async_runtime::spawn_blocking(...).await`
> 给出的是 `tauri::Error`（它的 `JoinError` 变体是 `#[error(transparent)]`，
> `Display` 就是 tokio 那个英文原文）；`tokio::task::spawn_blocking(...).await`
> 给出的是 `tokio::task::JoinError`。`blocked_task_failed` 只要求 `Display`，
> 两种都传得进去。

### Step 3: `commands/task.rs` 的 1 处 + 顺手改掉遮蔽

**Files:**
- Modify: `src-tauri/src/commands/task.rs`

```rust
use crate::domain::task_run;
use crate::infra::db::conn;
use crate::models::TaskRun;
use crate::state::AppState;

/// 列出最近的任务记录。
#[tauri::command]
pub async fn list_task_runs(
    state: tauri::State<'_, AppState>,
    limit: Option<i64>,
) -> Result<Vec<TaskRun>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        // `conn()` 返回的已经是中文 `String`，不用再 `map_err` 包一层。
        let c = conn(&pool)?;
        task_run::list(&c, limit)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取任务列表", &e))?
}
```

两处变化：`let conn = conn(&pool)?;` 改成 `let c = conn(&pool)?;`（别把函数名遮蔽掉），
`format!("读取任务列表任务失败: {e}")` 换成 `crate::error::blocked_task_failed("读取任务列表", &e)`。

### Step 4: `domain/collector.rs` 的 3 处抄写改成调用共用函数

**Files:**
- Modify: `src-tauri/src/domain/collector.rs`

三处的现状都是「`tracing::debug!` + 一句中文」，形状一样、只有措辞不同：

- 第 249 行附近：`tracing::debug!(error = %e, "读取采集源列表的阻塞任务失败"); report.errors.push("读取采集源任务失败".to_string());`
- 第 297 行附近：`tracing::debug!(error = %e, "读取源状态的阻塞任务失败"); Err("读取源状态任务失败".to_string())`
- 第 354 行附近：`tracing::debug!(error = %e, source = %source.name, "写入素材的阻塞任务失败"); report.errors.push(format!("{}：写入任务失败", source.name));`

改成调用共用函数（**保留各自的措辞**，只是不再抄 `tracing::debug!` 那几行）：

```rust
                Err(e) => {
                    // `JoinError` 的原文是英文的，不许进用户可见的 `errors`——
                    // 它会被 `summarize` 串成一整句给用户看。原始信息只进日志。
                    report.errors.push(crate::error::blocked_task_failed("读取采集源", &e));
                    on_progress(0, "采集未能开始：读取采集源任务失败");
                    report.failed_sources = failed_sources as i64;
                    return report;
                }
```

```rust
                Err(e) => {
                    Err(crate::error::blocked_task_failed("读取源状态", &e))
                }
```

```rust
                    Err(e) => {
                        report.errors.push(format!(
                            "{}: {}",
                            source.name,
                            crate::error::blocked_task_failed("写入素材", &e)
                        ));
                        failed_sources += 1;
                    }
```

### Step 5: 人设预检要区分「不存在」与「数据库出错」

**Files:**
- Modify: `src-tauri/src/domain/ip_profile.rs`（加 `exists`）
- Modify: `src-tauri/src/commands/material.rs`（改用 `exists`）

**问题**：`ip_profile::get` 对「查无此行」和「数据库正忙」返回的是**两种**错误，
但命令层用 `map_err(|_| "人设不存在，可能已被删除")` 把它们**一起**吞成了「人设不存在」。
用户看到「数据库正忙，请稍后重试」被报成「你选的人设没了」，方向完全错了。

在 `src-tauri/src/domain/ip_profile.rs` 加一个只回答「在不在」的函数
（SQL 放在 `domain/<实体>.rs` 里，符合分层规则）：

```rust
/// 人设是否存在。
///
/// **与 `get` 分开**：`get` 把「查无此行」和「数据库出错」都变成 `Err`，
/// 调用方分不清「人设没了」与「数据库正忙」——后者报成「人设不存在」会把用户带偏。
/// 这里只回答「在不在」，出错仍然是中文的错误（`brief_db_error`）。
pub fn exists(pool: &DbPool, id: i64) -> Result<bool, String> {
    let conn = conn(pool)?;
    let sql = "SELECT 1 FROM ip_profile WHERE id = ?1 LIMIT 1";
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("准备人设存在性查询失败: {}", brief_db_error(&e)))?;
    let mut rows = stmt
        .query(params![id])
        .map_err(|e| format!("查询人设存在性失败: {}", brief_db_error(&e)))?;
    Ok(rows.next().is_some())
}
```

（`ip_profile.rs` 已经 `use rusqlite::params;` 了吗？没确认的话要补上。）

`src-tauri/src/commands/material.rs` 里改成：

```rust
    // **先确认人设还在**：否则采集会白跑 180 秒、联网抓完所有源，
    // 最后每个源都撞外键（`material.ip_id → ip_profile(id)`），
    // 用户看到的是「抓到 45 条却一条没入库」，而不是「你选的人设不存在」。
    {
        let p = pool.clone();
        let exists = tauri::async_runtime::spawn_blocking(move || ip_profile::exists(&p, ip_id))
            .await
            .map_err(|e| crate::error::blocked_task_failed("校验人设", &e))??;
        if !exists {
            return Err("人设不存在，可能已被删除".to_string());
        }
    }
```

`??` 的两个 `?` 分别是：外层 `JoinError` → 中文（`blocked_task_failed`），
内层 `Result<bool, String>` → 已经是中文（`ip_profile::exists` 内部走 `brief_db_error`），直接透传。

### Step 6: 抽出「写库 + 重试一次」的共用函数

**Files:**
- Modify: `src-tauri/src/commands/material.rs`

`mark_task_running` 与 `write_task_result` 的形状完全一样（取连接 → 调 domain → 成功就返回 →
失败重试一次 → 返回最后一次的错误），只有闭包体与兜底文案不同。合成一个：

```rust
/// 在阻塞任务里写库，**失败重试一次**。
///
/// 本地 SQLite 偶发「数据库正忙」（采集器正用写锁写素材）是常态，
/// 写失败不重试 = 这条任务永远停在 queued，用户在任务中心看不到它在跑。
///
/// **用 `tokio::task::spawn_blocking` 而不是 `tauri::async_runtime::spawn_blocking`**：
/// 这段编排本就不该依赖 Tauri（进度出口是注入的 sink），留着 `tauri::` 符号
/// 就等于把「不依赖 Tauri」的承诺又漏了一半。
///
/// `op` 拿到的连接来自连接池（`PRAGMA foreign_keys = ON`）。
///
/// `op` 用 `Arc<dyn Fn(..)>` 而不是泛型 `FnOnce`：重试要把闭包**再搬一次**，
/// `FnOnce` 只能搬一次。`Arc` 克隆的是指针，闭包本体不动。
async fn write_with_retry(
    pool: DbPool,
    ctx: &'static str,
    op: Arc<dyn Fn(&DbConn) -> Result<(), String> + Send + Sync>,
) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 1..=2 {
        let p = pool.clone();
        let op = op.clone();
        let r = tokio::task::spawn_blocking(move || {
            let c = conn(&p)?;
            op(&c)
        })
        .await;
        match r {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(e)) => {
                tracing::warn!(error = %e, attempt, "{}", ctx);
                last = e;
            }
            Err(e) => {
                // `JoinError` 的原文是英文的，**不许进用户可见文案**——
                // 原始信息已经进上面的日志了。
                tracing::warn!(error = %e, attempt, "{}", ctx);
                last = crate::error::blocked_task_failed(ctx, &e);
            }
        }
    }
    Err(last)
}
```

两个调用点变成：

```rust
/// 标记任务开始执行。**失败重试一次**。
async fn mark_task_running(pool: DbPool, task_id: i64) -> Result<(), String> {
    write_with_retry(
        pool,
        "标记任务状态",
        Arc::new(move |c: &DbConn| task_run::mark_running(c, task_id)),
    )
    .await
}

/// 写任务的最终状态。**失败重试一次**。
async fn write_task_result(
    pool: DbPool,
    task_id: i64,
    status: &str,
    message: &str,
) -> Result<(), String> {
    let s = status.to_string();
    let m = message.to_string();
    write_with_retry(
        pool,
        "写入任务结果",
        Arc::new(move |c: &DbConn| task_run::finish(c, task_id, &s, Some(&m))),
    )
    .await
}
```

> `ctx` 必须是 `'static`（它要进 `tracing` 的日志，并且闭包要 `'static`），
> 所以传字符串字面量。
> `commands/material.rs` 顶部的 import 要加 `DbConn`：
> `use crate::infra::db::{conn, DbConn, DbPool};`

### Step 7: 后台任务 panic 时把任务标成失败（别永远停在 `running`）

**Files:**
- Modify: `src-tauri/src/commands/material.rs`

**问题**：`tauri::async_runtime::spawn(...)` 的返回值（`JoinHandle`）被丢掉了。
任务体一旦 panic，**没有任何人知道**——任务行永远停在 `running`，
前端也永远收不到 `done = true`，转圈停不下来。
这正是 Task 9 要消灭的那类缺陷（「任务行不会永远停在 `running`」）。

办法：把任务体放进 `tokio::spawn`，panic 会被 tokio 接成 `JoinError`，
外层再据此把任务标成失败。

```rust
    tauri::async_runtime::spawn(async move {
        // 后台任务的**主体**放在 `run_collect_job` 里——它不依赖 Tauri，
        // 所以能被单测直接驱动（这里只把 `AppHandle::emit` 适配成 sink）。
        //
        // **再套一层 `tokio::spawn`**：tokio 会把任务体的 panic 接成 `JoinError`，
        // 外层据此把任务标成失败——否则任务体一 panic，任务行就永远停在 `running`，
        // 前端也永远收不到 `done = true`。
        let handle = tokio::spawn(run_collect_job(work_pool, ip_id, task_id, Arc::new(move |p: Progress| {
            let _ = emit_app.emit(PROGRESS_EVENT, p);
        })));
        if let Err(e) = handle.await {
            tracing::error!(error = %e, "采集任务异常中断");
            let _ = write_with_retry(
                pool_for_failure.clone(),
                "标记任务失败",
                Arc::new(move |c: &DbConn| {
                    task_run::finish(c, task_id, task_run::STATUS_FAILED, Some("任务异常中断"))
                }),
            )
            .await;
        }
    });
```

`pool` 在闭包里已经被 `move` 走了，所以要**在进闭包之前**多克隆一份：

```rust
    let work_pool = pool.clone();
    let pool_for_failure = pool.clone();
    let task_id = task.id;
    let emit_app = app.clone();
```

> `tokio::spawn` 需要调用方在 tokio 运行时里——`tauri::async_runtime::spawn`
> 内部就是 `let _guard = r.enter(); tokio::spawn(task)`，运行时上下文是有的。

### Step 8: 给「任务结果未能写入数据库」这条分支加测试

**Files:**
- Modify: `src-tauri/src/commands/material.rs`（`#[cfg(test)] mod tests`）

**为什么必须加**：这是**唯一**一处把数据库错误拼进用户可见文案的地方，
现在**零覆盖**——没人保证用户看到的是「结果没记上」，也没人保证拼进去的那段是中文。

在 `mod tests` 里加：

```rust
    /// 任务结果写不进库时，用户看到的话必须说清楚「结果没记上」，
    /// 而且**不能漏出 SQLite 的英文原文**。
    ///
    /// 做法：把 `task_run` 表删掉，让写库真的失败一次。
    #[tokio::test]
    async fn finish_collect_job_reports_a_failed_write_in_chinese() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        c.execute("DROP TABLE task_run", []).expect("删掉任务表");

        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Progress>::new()));
        let sink_seen = seen.clone();
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            sink_seen.lock().expect("锁进度").push(p);
        });

        finish_collect_job(pool.clone(), task.id, &CollectReport::default(), sink).await;

        let msgs = seen.lock().expect("锁进度").clone();
        let last = msgs.last().expect("应该有一条终态进度");
        assert!(last.done, "最后一条应该是终态进度");
        assert!(
            last.msg.contains("任务结果未能写入数据库"),
            "用户应该被告知结果没记上，实际: {}",
            last.msg
        );
        assert!(
            !last.msg.contains("no such table") && !last.msg.contains("SQL"),
            "不该漏出 SQLite 英文原文，实际: {}",
            last.msg
        );
    }
```

> 现有的 `mod tests` 里已经有一个收集进度用的 sink 辅助函数的话，
> **复用它**，别再写一份新的。

### Step 9: 文件头注释说清职责（M1 + I3）

**Files:**
- Modify: `src-tauri/src/commands/material.rs`

文件顶部（`use tauri::Emitter;` 之后）加一段注释：

```rust
// **本文件同时承担两件事**：Tauri 命令的适配层（6 个 `#[tauri::command]`），
// 以及采集任务的状态机编排（`run_collect_job` / `finish_collect_job` /
// `mark_task_running` / `write_task_result`）与报告文案（`summarize`）。
//
// 编排部分**刻意不依赖 Tauri**——进度出口是注入的 sink，所以它能被单测直接驱动；
// 命令层只负责把 `AppHandle::emit` 适配成 sink。
// 把编排抽到独立模块是 S3 的事（任务中心要复用同一套状态机），本切片先留在这里。
```

顺手改掉 M1：顶部那句

```rust
/// 进度事件名。与前端 `src/api/material.ts` 的 `PROGRESS_EVENT` 保持一致。
```

改成

```rust
/// 进度事件名。**前端必须用同一个字符串**（前端那侧叫 `PROGRESS_EVENT`，
/// 见 `src/api/material.ts`——Task 10 建）。
pub const PROGRESS_EVENT: &str = "task://progress";
```

### Step 10: 错误文案的冒号统一成半角「: 」（M10）

**Files:**
- Modify: `src-tauri/src/commands/material.rs`
- Modify: `src-tauri/src/domain/collector.rs`

**判据**（见规则第 9 条）：冒号后面是「**出了什么问题**」→ 半角「: 」；
是「**具体是什么**」→ 保持全角「：」。

所以**只改错误文案**，**不动进度文案**：

`src-tauri/src/domain/collector.rs` 里要改的（这些都进 `report.errors`，会被 `summarize` 串给用户看）：

- `"robots.txt 不允许抓取该路径，已跳过：{}"` → `"robots.txt 不允许抓取该路径，已跳过: {}"`
- `"采集源返回状态码 {}：{}"` → `"采集源返回状态码 {}: {}"`
- `format!("{}：读取源状态失败——{e}", source.name)` → `format!("{}: 读取源状态失败——{e}", source.name)`
- `format!("{}：{e}", source.name)`（两处：写入素材失败、抓取失败）→ `format!("{}: {e}", source.name)`
- `format!("{}：写入任务失败", source.name)` → `format!("{}: 写入任务失败", source.name)`

`src-tauri/src/commands/material.rs` 里要改的：

- `format!("{message}（任务结果未能写入数据库：{e}）")` → `format!("{message}（任务结果未能写入数据库: {e}）")`
- 测试里的样例错误 `"源A：连接超时"` / `"源B：返回状态码 404"` 改成半角
  （`"源A: 连接超时"` / `"源B: 返回状态码 404"`），**断言里跟着一起改**。

**不要动**的：

- 进度文案里的全角「：」——`"正在采集：{源名}"`、`"已跳过停用的源：{源名}"`、
  `"采集未能开始：读取采集源失败"`、`"采集结束：有 N 个源出错"` 等，全部保持原样。
- 代码注释里的中文标点。
- `domain/prompt.rs` 的提示词模板、`domain/classify.rs` 的测试输入——
  那些**不是**用户可见的运行时文案，改了会动到提示词的内容。

### Step 11: 跑测试与 clippy

```bash
cargo test --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

Expected: 全绿，**≥ 277 条**（Task 9b 之后的 274 条 + 本轮新增的 3 条左右）；
clippy 零告警。

> **变异验证**（必须做，做完还原）：
> 1. 把 `commands/material.rs` 里某一处 `blocked_task_failed("读取素材列表", &e)`
>    改回 `format!("读取素材列表任务失败: {e}")`，确认没有任何测试变红——
>    **这说明 C1 这一类目前没有运行时测试钉住**，要在提交说明里写清楚，
>    并在本轮的测试里补上一条「用户可见文案里没有英文原文」的断言。
> 2. 把 `ip_profile::exists` 的 `Ok(rows.next().is_some())` 改成 `Ok(true)`，
>    确认「人设不存在」的分支测试会红。

### Step 12: 提交

```bash
git add src-tauri/src/error.rs src-tauri/src/lib.rs src-tauri/src/commands/material.rs src-tauri/src/commands/task.rs src-tauri/src/domain/collector.rs src-tauri/src/domain/ip_profile.rs
git commit -m "fix(app): 阻塞任务错误统一中文，人设校验区分不存在与数据库故障"
```

---

## Task 9d: 补漏 —— `commands/ip.rs` / `commands/settings.rs` 的英文外泄 + 一条静态守卫

Task 9c 做完之后，我自己把 `domain/**` 与 `commands/**` 全扫了一遍找裸插值，
发现**还有两处漏网**——它们是 S1 的既有代码，Task 9c 的评审意见只点了
`commands/material.rs`，所以没被卷进去：

- `src-tauri/src/commands/ip.rs` 的 3 处：`format!("读取人设列表任务失败: {e}")` 等
- `src-tauri/src/commands/settings.rs` 的 2 处：`format!("保存设置任务失败: {e}")` 等

这 5 处的 `e` 是 `tauri::Error`（`JoinError` 变体是 `#[error(transparent)]`），
`Display` 就是 tokio 的英文原文——**用户点一下「保存设置」就可能看到
`保存设置任务失败: task join failed`**。跟 Task 9c 修掉的是同一类缺陷。

这也暴露了一个更根本的问题：**这条缺陷是靠人眼发现的**。
所以这一轮顺手把「本切片明确不做的事」表里那条
「静态守卫抓不住裸插值」变成可做的——办法不是去猜 `e` 是什么类型，
而是**改一条约定**：**`domain/**` 与 `commands/**` 里不许出现 `{e}`**。

### Step 1: 修 `commands/ip.rs` 的 3 处

**Files:**
- Modify: `src-tauri/src/commands/ip.rs`

```rust
        .map_err(|e| crate::error::blocked_task_failed("读取人设列表", &e))?
        .map_err(|e| crate::error::blocked_task_failed("读取人设", &e))?
        .map_err(|e| crate::error::blocked_task_failed("保存人设", &e))?
```

（分别对应 `list_ips` / `get_ip_profile` / `save_ip_profile`。）

### Step 2: 修 `commands/settings.rs` 的 2 处

**Files:**
- Modify: `src-tauri/src/commands/settings.rs`

```rust
        .map_err(|e| crate::error::blocked_task_failed("保存设置", &e))?
        .map_err(|e| crate::error::blocked_task_failed("健康检查", &e))?
```

### Step 3: 把合法的 `{e}` 改名成 `{msg}`

**Files:**
- Modify: `src-tauri/src/domain/collector.rs`
- Modify: `src-tauri/src/commands/material.rs`

这 6 处的 `e` **已经是中文**（来自 `domain/**` 里那些返回中文 `String` 的函数），
但它们用的是裸 `{e}`——跟「忘了翻译的错误」长得一模一样，肉眼看不出区别。
改名成 `{msg}` 之后，**光看插值就知道它是一句文案**：

| 文件 | 现状 | 改成 |
|---|---|---|
| `collector.rs` | `format!("读取采集源失败: {e}")` | `format!("读取采集源失败: {msg}")`（`Ok(Err(e))` 的绑定改名成 `msg`） |
| `collector.rs` | `format!("{}: 读取源状态失败——{e}", source.name)` | `format!("{}: 读取源状态失败——{msg}", source.name)` |
| `collector.rs` | `format!("{}: {e}", source.name)`（两处） | `format!("{}: {msg}", source.name)` |
| `commands/material.rs` | `format!("{message}（任务结果未能写入数据库: {e}）")` | `format!("{message}（任务结果未能写入数据库: {msg}）")`（`Err(e)` 绑定改名成 `msg`） |
| `commands/material.rs` | `s.push_str(&format!("；{e}"))` | `s.push_str(&format!("；{msg}"))`（`for e in report.errors` 改名成 `for msg in ...`） |

> 改绑定名时注意作用域：collector.rs 里那几处的 `e` 来自 `match` 的 `Ok(Err(e))` 分支，
> 把整个分支的绑定一起改掉，别只改 `format!` 那一处（改一半就编译不过）。

### Step 4: 加一条静态守卫

**Files:**
- Modify: `src-tauri/src/infra/db.rs`（在 `domain_layer_does_not_use_raw_sqlite_error_text` 旁边）

`infra/db.rs` 的测试模块里已经有 `collect_rs_files` 与 `strip_comments` 两个辅助函数，
直接复用。

```rust
    /// **`domain/**` 与 `commands/**` 里不许出现 `{e}`。**
    ///
    /// `{e}` 是「我忘了把这个错误翻译成中文」的signature：
    /// - `e` 若是 `rusqlite::Error` → SQLite 英文原文漏给用户；
    /// - `e` 若是 `JoinError` → tokio 的英文原文漏给用户；
    /// - `e` 已经是中文 `String` → 本身没问题，但**改名**（`msg` / `reason`）
    ///   就能一眼看出它是文案而不是原始错误。
    ///
    /// 所以规则很简单：**插值时用有语义的名字，不许用裸 `{e}`**。
    /// 上一条守卫只查 `brief_error(` 这个标识符，看不见裸插值——
    /// 这条把那个洞补上。
    #[test]
    fn domain_and_command_layers_do_not_interpolate_bare_error_variables() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders: Vec<String> = Vec::new();
        let mut scanned = 0usize;
        for sub in ["domain", "commands"] {
            let dir = root.join(sub);
            if !dir.is_dir() {
                continue;
            }
            let mut files = Vec::new();
            collect_rs_files(&dir, &mut files);
            for path in files {
                scanned += 1;
                let src = std::fs::read_to_string(&path).expect("读源文件");
                let lines: Vec<&str> = src.lines().collect();
                for (i, code) in strip_comments(&src).iter().enumerate() {
                    if code.contains("{e}") {
                        offenders.push(format!(
                            "{}:{}: {}",
                            path.display(),
                            i + 1,
                            lines.get(i).copied().unwrap_or("").trim()
                        ));
                    }
                }
            }
        }
        assert!(scanned > 0, "守卫本身失效：一个源文件都没扫到");
        assert!(
            offenders.is_empty(),
            "domain 层与命令层不许裸插值 {{e}}：\
             里面的错误多半还没翻译成中文（SQLite / tokio 的英文原文会漏给用户）。\
             已经翻好的错误请改名成 msg / reason 再插值。违规处:\n{}",
            offenders.join("\n")
        );
    }
```

**这条守卫自己的正确性也要钉住**（照抄上一条守卫的写法）：
在 `src-tauri/src/domain/ip_profile.rs` 里留一句**注释里**的 `{e}`，
证明注释不会被误报；再留一句**代码里**的 `{e}`（比如断言消息用 `{e}`），
证明代码里的会被抓住。

> `strip_comments` 会把注释整段剥掉，但**保留行数**（现有守卫靠这个对齐行号），
> 所以注释里的 `{e}` 不会进 `offenders`。
>
> 断言消息里要用 `{err}` 而不是 `{e}`——现有测试已经这么写了，保持一致。

### Step 5: 跑测试与 clippy

```bash
cargo test --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

Expected: 全绿，**≥ 280 条**（Task 9c 之后的 279 条 + 本轮 1 条守卫测试）。

> **变异验证**（必须做，做完还原）：
> 把 `commands/ip.rs` 的某一处改回 `format!("读取人设列表任务失败: {e}")`，
> 确认 `domain_and_command_layers_do_not_interpolate_bare_error_variables` **会红**。
> 这条守卫就是为了钉住这一类回归——Task 9c 的变异验证发现
> 「把调用点改回裸插值，没有任何测试变红」，本轮补上这个洞。

### Step 6: 提交

```bash
git add src-tauri/src/commands/ip.rs src-tauri/src/commands/settings.rs src-tauri/src/commands/material.rs src-tauri/src/domain/collector.rs src-tauri/src/infra/db.rs
git commit -m "fix(app): 人设与设置命令不再外泄英文，加一条裸插值静态守卫"
```

---

## Task 9e: 补漏 —— `infra` 层（设置文件 / 钥匙串）的英文外泄

**背景**：Task 9d 的静态守卫只扫 `src/domain` 与 `src/commands`。
同一轮排查发现 `src-tauri/src/infra/**` 里还有**同类的英文外泄**，
其中一处是**用户点一下就能撞上**的：

| 文件 | 站点 | 原始错误类型 | 用户会看到 |
|---|---|---|---|
| `infra/config.rs` | `save()` 的 4 处 | `std::io::Error` / `serde_json::Error` | `写入临时设置文件失败 (C:\…): Access is denied.` |
| `infra/keyring.rs` | 6 处 | `keyring::Error` | `读取钥匙串失败: No matching credential found` |

`infra/config.rs::save()` 的返回值**原样**经 `state.save_settings()` →
`commands/settings.rs::save_settings` → IPC 回到界面，
所以它是**真的会漏给用户**的（本切片之外，但同一条命令链）。

`infra/keyring.rs` 目前**还没有调用方**（`set_secret` / `get_secret` / `delete_secret`
在本仓库里一次都没被调过），但它是后续「填 API 密钥」功能的地基——
那个功能一落地，同样的英文就会漏出来。趁现在改掉最省事。

**本轮有意不改**（不是漏了，是有意定的）：

- `infra/db.rs` 的**启动期**错误（迁移失败、创建数据目录失败）——
  按既有约定，启动期的错误是**给开发者看**的，保留英文原文
  （`brief_error` 的定位就是"诊断用"）。
- `infra/config.rs::load()` 里的 `tracing::warn!("… {e}")`——
  那条是**日志**，不是用户可见文案。
- `infra/http.rs` / `infra/robots.rs` 里的错误——
  不直接进用户可见文案。

**为什么不动 `src-tauri/src/error.rs`**：`error.rs` 是**命令层**的措辞
（`blocked_task_failed` 管的是「阻塞任务」）。
infra 层的错误各有各的形状——钥匙串要**按变体**分档给不同的话，
放在 `infra/keyring.rs` 自己家里更贴切；
`error.rs` 在本计划里是 **Create** 标记的文件，改它会让
`tools/sync_plan_code.py` 把 Task 9c 的代码块同步成「未来状态」，
把计划的时间线搞乱。

**Files:**
- Modify: `src-tauri/src/infra/config.rs`
- Modify: `src-tauri/src/infra/keyring.rs`

### Step 1: `infra/config.rs` —— 加一个「只留中文」的包装函数

在 `impl SettingsStore` **之前**（模块级）加：

```rust
/// 把 IO 错误翻成中文。
///
/// `std::io::Error` 的 `Display` 全是英文——"Access is denied"、
/// "No space left on device"、"The system cannot find the path specified"。
/// `save()` 的返回值会经 `state.save_settings()` **原样**进界面，
/// 英文会直接糊在用户脸上。
///
/// **按 `ErrorKind` 分档**给中文：光说「保存失败」用户没法处理，
/// 得让他知道是权限问题还是磁盘满了。
/// 原始错误（含路径、错误码）只进 `tracing::debug!`。
fn io_error(action: &str, e: &std::io::Error) -> String {
    tracing::debug!(error = %e, "{}", action);
    let reason = match e.kind() {
        std::io::ErrorKind::PermissionDenied => "没有权限",
        std::io::ErrorKind::NotFound => "路径不存在",
        std::io::ErrorKind::AlreadyExists => "路径已存在",
        std::io::ErrorKind::StorageFull => "磁盘空间不足",
        std::io::ErrorKind::InvalidData => "数据格式不对",
        _ => "系统错误",
    };
    format!("{action}: {reason}")
}
```

### Step 2: `infra/config.rs` —— `save()` 的 4 处换掉

```rust
        std::fs::create_dir_all(parent)
            .map_err(|e| io_error(&format!("创建设置目录失败 ({})", parent.display()), &e))?;
```

```rust
        let text = serde_json::to_string_pretty(&normalized).map_err(|e| {
            tracing::debug!(error = %e, "序列化设置失败");
            "序列化设置失败: 设置内容格式不对".to_string()
        })?;
```

```rust
        std::fs::write(&tmp, text)
            .map_err(|e| io_error(&format!("写入临时设置文件失败 ({})", tmp.display()), &e))?;
```

```rust
        std::fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            io_error(&format!("替换设置文件失败 ({})", self.path.display()), &e)
        })?;
```

> 路径要留在文案里——那是**上下文**，不是英文错误原文。
> 用户看到「创建设置目录失败 (C:\Users\…\AppData)」才知道该去哪儿找原因。

### Step 3: `infra/keyring.rs` —— 按变体分档的中文文案

在文件顶部（`use keyring::Entry;` 之后）加：

```rust
/// 把钥匙串错误翻成中文。
///
/// `keyring::Error` 的 `Display` 全是英文——"No matching credential found"、
/// "Couldn't access platform storage: …"、"Platform failure: …"。
/// 直接插值就会把英文弹给用户。
///
/// **按变体分档**：不同变体对应完全不同的用户动作
/// （没这条记录 vs 系统钥匙串打不开 vs 内容坏了），
/// 混成一句话用户没法处理。
/// 原始错误只进 `tracing::debug!`。
fn keyring_error(action: &str, e: &keyring::Error) -> String {
    tracing::debug!(error = %e, "{}", action);
    match e {
        keyring::Error::NoEntry => format!("{action}: 钥匙串里没有这条记录"),
        keyring::Error::NoStorageAccess(_) => format!("{action}: 系统钥匙串不可访问（可能已锁定）"),
        keyring::Error::PlatformFailure(_) => format!("{action}: 系统钥匙串出错了"),
        keyring::Error::BadEncoding(_) => format!("{action}: 钥匙串里的内容不是合法文本"),
        keyring::Error::BadDataFormat(_, _) => format!("{action}: 钥匙串里的内容格式不对"),
        keyring::Error::BadStoreFormat(_) => format!("{action}: 系统钥匙串的存储格式不对"),
        keyring::Error::TooLong(_, _) => format!("{action}: 内容太长，钥匙串存不下"),
        keyring::Error::Invalid(_, _) => format!("{action}: 钥匙串条目参数不合法"),
        keyring::Error::Ambiguous(_) => format!("{action}: 钥匙串里有不止一条同名记录"),
        keyring::Error::NoDefaultStore => format!("{action}: 系统没有可用的钥匙串"),
        keyring::Error::NotSupportedByStore(_) => format!("{action}: 系统钥匙串不支持这个操作"),
        // `keyring::Error` 是 `#[non_exhaustive]`——将来加新变体时这一臂
        // 保证编译不炸。落到这里说明是个没预料到的错误，给出动作本身即可
        // （原始信息在 debug 日志里）。
        _ => action.to_string(),
    }
}
```

然后 6 处全换：

```rust
pub fn set_secret(service: &str, user: &str, secret: &str) -> Result<(), String> {
    Entry::new(service, user)
        .map_err(|e| keyring_error("打开钥匙串条目失败", &e))?
        .set_password(secret)
        .map_err(|e| keyring_error("写入钥匙串失败", &e))
}

pub fn get_secret(service: &str, user: &str) -> Result<String, String> {
    Entry::new(service, user)
        .map_err(|e| keyring_error("打开钥匙串条目失败", &e))?
        .get_password()
        .map_err(|e| keyring_error("读取钥匙串失败", &e))
}

pub fn delete_secret(service: &str, user: &str) -> Result<(), String> {
    Entry::new(service, user)
        .map_err(|e| keyring_error("打开钥匙串条目失败", &e))?
        .delete_credential()
        .map_err(|e| keyring_error("删除钥匙串条目失败", &e))
}
```

### Step 4: 加测试

**`infra/config.rs`** —— 造一个真的写不进去的路径，断言文案是中文且**不含英文原文**：

```rust
    /// 写不进设置目录时，报错必须是**中文**，且不能带英文原文。
    ///
    /// 造法：拿一个**文件**当父目录——`create_dir_all` 必然失败，
    /// 于是 `save()` 走的是真实失败分支（不是 mock）。
    ///
    /// 断言两件事：
    /// 1. 文案里说清了「是哪个动作」；
    /// 2. 文案里**没有** `os error` 这类英文原文
    ///    （`std::io::Error` 的 `Display` 会带 "os error 183"）。
    #[test]
    fn save_to_an_unwritable_path_reports_in_chinese() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"x").expect("写占位文件");
        // 目标路径的父目录是一个**文件** → create_dir_all 必然失败。
        let store = SettingsStore::new(blocker.join("settings.json"));
        let err = store.save(&Settings::default()).expect_err("写不进去应报错");
        assert!(err.contains("目录"), "文案应说清是哪个动作，实际: {err}");
        assert!(!err.contains("os error"), "英文原文不该漏给用户，实际: {err}");
    }
```

**`infra/keyring.rs`** —— 现有那条 `error_messages_are_human_readable` 顺手加严：

```rust
    /// 钥匙串依赖操作系统凭据库，在 CI / 无头环境可能不可用，
    /// 故只做不依赖系统能力的健全性检查，实际读写在应用内手工验证。
    #[test]
    fn error_messages_are_human_readable() {
        let err = get_secret("com.lumen.personip.test", "nonexistent-entry-xyz")
            .unwrap_err();
        assert!(err.contains("钥匙串"), "错误文案须含「钥匙串」，实际: {err}");
        // **英文原文不许外泄**：`keyring::Error` 的 `Display` 是
        // "No matching credential found"。只断言「含钥匙串」不够——
        // 改之前那句文案正是「读取钥匙串失败: No matching credential found」，
        // 它照样含「钥匙串」，照样通过。
        for leaked in [
            "No matching credential",
            "Couldn't access platform storage",
            "Platform failure",
        ] {
            assert!(!err.contains(leaked), "英文原文不该漏给用户，实际: {err}");
        }
    }
```

再加一条**纯单元**测试，把每个变体都点一遍（不依赖真实钥匙串）：

```rust
    /// `keyring_error` 的每个变体都要给出**不同的中文说法**。
    ///
    /// 这条不碰真实钥匙串——直接造 `keyring::Error` 的值，
    /// 于是 CI / 无头环境也能跑。
    #[test]
    fn keyring_error_maps_every_variant_to_chinese() {
        let cases: Vec<(&str, keyring::Error)> = vec![
            ("没有这条记录", keyring::Error::NoEntry),
            ("没有可用的钥匙串", keyring::Error::NoDefaultStore),
            (
                "参数不合法",
                keyring::Error::Invalid("service".into(), "空串".into()),
            ),
            ("存储格式不对", keyring::Error::BadStoreFormat("x".into())),
            ("内容太长", keyring::Error::TooLong("service".into(), 32)),
            ("不支持这个操作", keyring::Error::NotSupportedByStore("x".into())),
            ("不是合法文本", keyring::Error::BadEncoding(vec![0xff])),
        ];
        for (expect, e) in cases {
            let msg = keyring_error("读取钥匙串失败", &e);
            assert!(msg.contains(expect), "变体 {e:?} 应给出「{expect}」，实际: {msg}");
            assert!(msg.starts_with("读取钥匙串失败"), "应保留动作前缀，实际: {msg}");
        }
    }
```

> `keyring::Error::BadDataFormat(Vec<u8>, PlatformError)` 与
> `Ambiguous(Vec<Entry>)` 造不出实例（前者要一个 `Box<dyn Error + Send + Sync>`，
> 后者要真的 `Entry`），这两条靠**通配臂**兜住，不进测试表。

### Step 5: 跑测试与 clippy

```bash
cargo test --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

Expected: 全绿，**282 条**（Task 9d 之后的 280 条 + 本轮**新增** 2 条：
`save_to_an_unwritable_path_reports_in_chinese`、
`keyring_error_maps_every_variant_to_chinese`；
`error_messages_are_human_readable` 是**加严**已有用例，不新增条数）。

> **注意**：`error_messages_are_human_readable` 与 `set_get_delete_round_trip`
> 会真的访问 **Windows 凭据管理器**。本机能用（现有测试本来就是绿的）。
> 若在无凭据库的环境跑，`get_secret` 会返回 `NoStorageAccess` 而不是 `NoEntry`——
> 文案仍然含「钥匙串」，断言仍然成立。

**变异验证**（必须做，做完还原）：
把 `infra/keyring.rs` 的某一处改回 `format!("读取钥匙串失败: {e}")`，
确认 `error_messages_are_human_readable` **会红**；
把 `infra/config.rs` 的 `create_dir_all` 那处改回 `format!("…: {e}")`，
确认 `save_to_an_unwritable_path_reports_in_chinese` **会红**。

### Step 6: 提交

```bash
git add src-tauri/src/infra/config.rs src-tauri/src/infra/keyring.rs
git commit -m "fix(app): 设置文件与钥匙串的错误改成中文，不再外泄英文原文"
```

---

## Task 9f: 补漏 —— 修掉 `infra/robots.rs` 假 HTTP 服务的随机失败（flaky）

**背景**：Task 9e 独立复验时，`cargo test --all-targets` **偶发**红一条：

```
test infra::robots::tests::check_denies_when_server_errors ... FAILED
thread 'infra::robots::tests::check_denies_when_server_errors' panicked at src\infra\robots.rs:787:9
```

**这不是本轮改动引入的**——`infra/robots.rs` 是 Task 7 建的，
这个 flaky 从 Task 7 起就存在，只是之前没跑到「机器忙」的触发条件。

### 根因（已用插桩实测确认，不是推测）

`infra/robots.rs` 的测试模块里有个**手写的假 HTTP 服务**（`start_fake_server`）。
它有两个毛病，**每一个都足以让用例随机变红**：

**毛病一（主因）：Windows 上 accept 出来的连接继承了监听 socket 的非阻塞标志。**

假服务用 `listener.set_nonblocking(true)` + 轮询 `accept()`（std 的
`TcpListener` 没有 accept 超时，只能这么干）。但 **Windows 上
accept 出来的 socket 会继承监听 socket 的 `WSA_FLAG_NONBLOCKED`**
（Unix 上不继承）——`infra/http.rs` 里那个同类假服务**显式调了**
`stream.set_nonblocking(false)`，所以它从来不 flaky；`infra/robots.rs`
这个**漏了这一句**。

后果链条（插桩实测输出）：

```
DIAG-HEAD err WouldBlock after 0 bytes          ← 服务端读请求头：立刻返回 WouldBlock，一个字节没读到
DIAG-SRV conn#1 head_read=false resp_len=97     ← 「没读到请求头」却照样把响应甩出去
DIAG-CLI-SEND-ERR url=http://127.0.0.1:56856/robots.txt
  raw=... hyper::Error(Io, Os { code: 10054, kind: ConnectionReset })   ← 客户端拿到「连接被重置」
```

服务端在请求头还没到的时候就回了响应并断开（socket 上还有没读走的数据 →
Windows 直接发 RST），客户端写请求时撞上 RST → `ConnectionReset`。

`check()` 对网络错误的既定口径是 **fail-open（放行）**，
所以这个 RST 在断言里表现为「**本该拒绝的路径被放行了**」——
于是 `check_denies_when_server_errors` / `check_blocks_path_disallowed_by_rules`
/ `check_does_not_cache_oversized_robots` 随机变红。

同一个根因还有第二种表现：**写响应时只写出 8090 字节就断了**
（`write_all` 在非阻塞 socket 上返回 `WouldBlock` → 连接被丢 → RST），
表现为 `check_does_not_cache_oversized_robots` 里
`reqwest::Error { kind: Decode, ... ConnectionReset }`。

**毛病二：假服务按「固定时长」收摊，而不是按「请求收够了」收摊。**

原实现是「收到过请求之后，再等 `grace` 毫秒没有新连接就收摊」。
可 `check_does_not_cache_oversized_robots` 要发**两个**请求，
第二个请求得等第一个 **600 KiB** 的响应**整个读完**才发得出来——
机器一忙读它就要几百毫秒，`grace`（300ms）一到，监听 socket 就被关了，
第二个请求拿到「连接被拒」→ fail-open → 放行 → 断言红。

### 本轮有意**不改**的

**生产代码一行都不动。** `check()` 的 fail-open（网络错误 → 放行）
是**有意偏离 RFC 9309** 的设计决定（自己这边断网，fail-closed 会让
整轮采集颗粒无收），**不是 bug**。本轮只修**测试脚手架**。

`infra/http.rs` 那个假服务**不用改**——它已经显式
`set_nonblocking(false)` 了。Task 14 要新写的那个假服务，
**照着 `infra/http.rs` 的写法抄**（见 Task 14 的注意事项）。

**Files:**
- Modify: `src-tauri/src/infra/robots.rs`（**只改 `#[cfg(test)] mod tests` 里的部分**，
  生产代码 `check()` / `is_allowed()` / 解析器一个字都不动）

### Step 1: 抽一个 `accept_blocking` 帮手

放在 `mod tests` 里，`struct FakeServer` **之前**：

```rust
    /// accept 一个连接，并把它**改回阻塞模式**。
    ///
    /// **Windows 上必须这么干**：非阻塞监听 socket accept 出来的连接
    /// 会**继承**非阻塞标志（Unix 上不继承）。
    /// 不改回来的话，`read()` 在数据还没到时立刻返回 `WouldBlock`——
    /// 服务端于是读不到请求头、提前把响应甩出去再把连接一关，
    /// 客户端拿到 `ConnectionReset`（10054），
    /// 整套 robots 用例随机变红（而且只在跑全套、机器忙的时候才复现）。
    fn accept_blocking(listener: &TcpListener) -> std::io::Result<TcpStream> {
        let (stream, _) = listener.accept()?;
        stream.set_nonblocking(false)?;
        Ok(stream)
    }
```

### Step 2: 假服务改成「按请求数收摊」

把 `start_fake_server` 的签名从 `(responses, grace)` 改成
`(responses, expect, grace)`，并把 `listener.accept()` 换成
`accept_blocking(&listener)`：

```rust
    /// 启动假 HTTP 服务。
    ///
    /// 回放 `responses` 里的 raw 报文（按收到的请求顺序取，取完了回 404）。
    ///
    /// `expect` = **期望收到的请求数**；`grace` = 收够之后**再多等多久**，
    /// 用来发现「本来不该发生的额外请求」——缓存那条用例就靠它。
    ///
    /// **为什么按「请求数」收摊，而不是按「时长」收摊**：
    /// 按时长收摊是 flaky 的根源。第二个请求要等第一个响应**整个读完**
    /// 才发得出来；而那个响应有 600 KiB，机器一忙读它就要几百毫秒——
    /// 固定时长一到，监听 socket 就被关掉了，客户端拿到「连接被拒」，
    /// 判定于是变成「放行」，测试时绿时红，**而生产代码没问题**。
    /// 按 `expect` 收摊，服务会**一直开到请求收够为止**，这条竞态就没了。
    fn start_fake_server(
        responses: Vec<Vec<u8>>,
        expect: usize,
        grace: Duration,
    ) -> FakeServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
        listener.set_nonblocking(true).expect("设为非阻塞");
        let addr = listener.local_addr().expect("读本地地址");
        let handle = std::thread::spawn(move || {
            let mut count = 0usize;
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut last_hit = Instant::now();
            while Instant::now() < deadline {
                match accept_blocking(&listener) {
                    Ok(mut stream) => {
                        count += 1;
                        last_hit = Instant::now();
                        let resp = responses
                            .get(count - 1)
                            .cloned()
                            .unwrap_or_else(|| response(404, b""));
                        std::thread::spawn(move || {
                            // 读超时给足：请求头可能晚一点才到。
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                            // 写超时给足：600 KiB 的正文在机器忙的时候
                            // 写不完就断，客户端会拿到「响应内容不完整」。
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                            // 先把请求头读完再回，否则客户端可能收到 RST。
                            if !read_request_head(&mut stream) {
                                // 没读到请求头（对端连上就断了）→ 不回任何东西。
                                // 回一个响应反而会让客户端拿到一个来路不明的应答。
                                return;
                            }
                            let _ = stream.write_all(&resp);
                            let _ = stream.flush();
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        // 收够期望的请求之后，再等一小段时间没有新连接就收摊：
                        // 这样「本来不该发生的额外请求」会被数出来，
                        // 而不必等到 deadline（15 秒）才结束。
                        //
                        // **判据是 `count >= expect`，不是「时间到了」**——
                        // 见上面的注释：按时长收摊会让慢请求的用例随机变红。
                        if count >= expect && last_hit.elapsed() > grace {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            count
        });
        FakeServer { addr, handle }
    }
```

### Step 3: `read_request_head` 改成返回 `bool`

**读到了完整的请求头**才算数；对端连上就断了、或读超时，都算「没读到」：

```rust
    /// 读到 HTTP 请求头结束（`\r\n\r\n`）为止。
    ///
    /// 返回**是否真的读到了一份请求头**：
    /// 对端连上就断了、或读超时，都算「没读到」——
    /// 这时候服务端不能回任何东西（回了就是给客户端一个来路不明的应答，
    /// 还可能把它顶成 RST）。
    fn read_request_head(stream: &mut TcpStream) -> bool {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => return false,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        return true;
                    }
                }
                Err(_) => return false,
            }
        }
    }
```

### Step 4: 改 6 处调用点

每处补上 `expect`（**期望收到的请求数**）：

| 用例 | `expect` | `grace` | 说明 |
|---|---|---|---|
| `check_blocks_path_disallowed_by_rules` | 1 | 100ms | 只应请求一次 |
| `check_allows_when_robots_missing` | 1 | 100ms | |
| `check_denies_when_server_refuses` | 1 | 100ms | |
| `check_denies_when_server_errors` | 1 | 100ms | |
| `check_caches_robots_by_origin` | 1 | 600ms | grace 给足，好把「多出来的第二次请求」数出来 |
| `check_does_not_cache_oversized_robots` | **2** | 300ms | **两次**请求，第二个要等 600 KiB 响应读完才发得出来 |

例如：

```rust
        let server = start_fake_server(vec![response(200, body)], 1, Duration::from_millis(100));
```

```rust
        let server =
            start_fake_server(vec![resp.clone(), resp.clone()], 2, Duration::from_millis(300));
```

### Step 5: 加一条**确定性**的回归测试

随机红的问题必须有**确定性**的守卫，否则下一个人还会踩。
这条不依赖时序，纯靠「阻塞 socket 会阻塞」这个行为差异来判：

```rust
    /// 假服务 accept 出来的连接必须是**阻塞**模式。
    ///
    /// **回归测试**：Windows 上非阻塞监听 socket accept 出来的连接
    /// 会继承非阻塞标志。曾经因为没改回来，`read()` 在请求还没到时
    /// 立刻返回 `WouldBlock` → 服务端读不到请求头就提前回响应并断开
    /// → 客户端拿到 `ConnectionReset`（10054）→ robots 用例随机变红，
    /// 而且只在跑全套、机器忙的时候才复现（最难查的那种）。
    ///
    /// **怎么验「阻塞」**：设一个 300ms 的读超时，在没有数据时读一次——
    /// 阻塞 socket 会一直等到超时（耗时 ≈300ms），
    /// 非阻塞 socket 会**立刻**返回 `WouldBlock`（耗时 ≈0）。
    #[test]
    fn accepted_connection_is_switched_back_to_blocking() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
        listener.set_nonblocking(true).expect("设为非阻塞");
        let addr = listener.local_addr().expect("读本地地址");
        // 连上但什么都不发——服务端那边就没有请求头可读。
        let _client = TcpStream::connect(addr).expect("连接");

        let mut stream = accept_blocking(&listener).expect("接受连接");
        let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
        let started = Instant::now();
        let r = stream.read(&mut [0u8; 1]);
        let elapsed = started.elapsed();

        assert!(r.is_err(), "没有数据时读应失败（超时），实际: {r:?}");
        assert!(
            elapsed >= Duration::from_millis(200),
            "读应阻塞到超时，而不是立刻返回——非阻塞 socket 会立刻返回 WouldBlock。实际耗时: {elapsed:?}"
        );
    }
```

> **Linux 上这条测不出问题**（Unix 的 accept 不继承非阻塞标志，
> 去掉 `set_nonblocking(false)` 这条测试照样绿）。这是**平台差异**，
> 不是测试写得不对——本仓库的开发机是 Windows，
> 而这条要挡的正是「在 Windows 上才复现」的那个 bug。

### Step 6: 跑测试与 clippy

```bash
cargo test --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

Expected: 全绿，**283 条**（Task 9e 之后的 282 条 + 本轮**新增** 1 条：
`accepted_connection_is_switched_back_to_blocking`）。

**连跑 10 遍确认不再随机红**（这是本轮的重点，光跑一遍不算）：

```bash
for i in $(seq 1 10); do
  cargo test --manifest-path src-tauri/Cargo.toml --all-targets || break
done
```

> **看的是「passed 的条数」，不是退出码**：没被登记进 target 的 `.rs` 文件
> **根本不会编译**，`cargo test <过滤词>` 会匹配到 0 条测试还打印 `ok`——
> 那是**静悄悄的空跑**，比红还可怕。

**变异验证**（必须做，做完还原）：
把 `accept_blocking` 里的 `stream.set_nonblocking(false)?;` 删掉，
确认 `accepted_connection_is_switched_back_to_blocking` **会红**
（耗时 ≈0ms，不满足 `elapsed >= 200ms`）。

### Step 7: 提交

```bash
git add src-tauri/src/infra/robots.rs
git commit -m "fix(test): robots 假服务 accept 出来的连接改回阻塞模式，不再随机失败"
```

---

## Task 9g: 代码质量复审的修复轮之二 —— 任务状态机的三个洞

**背景**：代码质量复审（范围 `a36a760..HEAD`）报出 4 条 Important。
其中三条是同一类：**任务状态机在异常路径上留洞**——
正常路径都走通了，一到异常就留下「永远停在 running 的任务」或者「永远转圈的进度条」。

| 编号 | 问题 | 后果 |
|---|---|---|
| **I-2** | panic 时只写了任务行，**没发终态进度事件** | 前端只等 `done = true`，不发的话采集页的进度条**永远转圈**——用户看到的是「界面卡住」而不是「任务失败」 |
| **I-3** | 「panic → 标 failed」这条路径**零测试覆盖** | 把它改回去照样全绿，「任务行永远停在 running」静悄悄复活 |
| **I-4** | `write_task_result` 写库失败时**没再把任务标成失败** | 任务行永远停在 `running`，用户没有任何手段清掉它 |
| **m-1** | `task_run::finish` **没有终态守卫** | panic 处理器能把一条**已经写完 success** 的任务改回 failed，还用 `COALESCE` 抹掉原来的采集汇总文案 |

**本轮有意不改**：`mark_task_running` 失败后仍然继续跑（m-5）——
它的失败要连续两次都失败（`write_with_retry` 已经重试过一次），
影响只是那条任务「成功但没有开始时间、尝试次数 0」，属外观不一致，
不值得在这轮里动 `finish` 的 SQL。记到「本切片明确不做的事」表里。

**Files:**
- Modify: `src-tauri/src/commands/material.rs`
- Modify: `src-tauri/src/domain/task_run.rs`

### Step 1: `domain/task_run.rs` —— 加一个带守卫的终态写入

在 `finish` **之后**加：

```rust
/// 只有**还没结束**的任务才允许被标成终态。
///
/// **为什么要守卫**：panic 处理器会把任务标成 failed——
/// 可它跑在 `tokio::spawn` 里，panic 可能发生在任务**已经写完 success 之后**
/// （比如最后那次进度发送里炸了）。没有守卫的话，那条已经成功的任务
/// 会被改回 failed，而且 `COALESCE(?3, message)` 会把原来那条
/// 采集汇总文案（抓到多少条）**整个抹掉**。
///
/// 返回**是否真的改了**——`false` 表示这条任务已经是终态了，什么都没动。
pub fn finish_if_not_finished(
    conn: &DbConn,
    id: i64,
    status: &str,
    message: Option<&str>,
) -> Result<bool, String> {
    if !TERMINAL_STATUSES.contains(&status) {
        // **错误文案用半角「: 」**（进度文案才用全角「：」）。
        return Err(format!("未知的任务终态: {status}"));
    }
    let n = conn
        .execute(
            "UPDATE task_run SET status = ?2, message = COALESCE(?3, message),
             ended_at = datetime('now','localtime')
             WHERE id = ?1 AND status IN ('queued', 'running')",
            params![id, status, message],
        )
        .map_err(|e| format!("更新任务状态失败: {}", brief_db_error(&e)))?;
    Ok(n > 0)
}
```

同时在 `ALL_STATUSES` 旁边加：

```rust
/// 任务的**终态**（跑完了）。`finish_if_not_finished` 只接受这两种。
const TERMINAL_STATUSES: [&str; 2] = [STATUS_SUCCESS, STATUS_FAILED];
```

> `finish` **保持原样**（不带守卫）：它是正常路径用的，
> 现有的 `finish_without_message_keeps_previous_message` 等用例依赖它的语义。

### Step 2: `domain/task_run.rs` —— 加守卫的测试

在 `mod tests` 里加：

```rust
    /// 已经结束的任务**不能再被改回失败**。
    ///
    /// 守的是 `finish_if_not_finished` 的 `AND status IN ('queued','running')`：
    /// 没有这个守卫时，panic 处理器会把一条已经写完 success 的任务
    /// 改回 failed，还把原来那条采集汇总文案覆盖掉。
    #[test]
    fn finish_if_not_finished_does_not_overwrite_a_finished_task() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建任务");
        mark_running(&conn, t.id).expect("标记运行");
        finish(&conn, t.id, STATUS_SUCCESS, Some("采到 3 条")).expect("标记完成");

        let changed = finish_if_not_finished(&conn, t.id, STATUS_FAILED, Some("任务异常中断"))
            .expect("尝试改写");
        assert!(!changed, "已经结束的任务不该被改回失败");
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].status, STATUS_SUCCESS, "状态不该被改");
        assert_eq!(
            rows[0].message.as_deref(),
            Some("采到 3 条"),
            "原来的采集汇总文案不该被覆盖"
        );
    }
```

再加一条「还在跑的任务**应该**被标成失败」：

```rust
    /// 还在跑的任务**应该**能被标成失败（守卫不能挡掉正常用法）。
    #[test]
    fn finish_if_not_finished_marks_a_running_task_failed() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建任务");
        mark_running(&conn, t.id).expect("标记运行");

        let changed = finish_if_not_finished(&conn, t.id, STATUS_FAILED, Some("任务异常中断"))
            .expect("标失败");
        assert!(changed, "还在跑的任务应该被标成失败");
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].status, STATUS_FAILED);
        assert_eq!(rows[0].message.as_deref(), Some("任务异常中断"));
        assert!(rows[0].ended_at.is_some(), "失败的任务应有结束时间");
    }
```

### Step 3: `commands/material.rs` —— 抽出一个**能测**的守卫函数

在 `run_collect_job` **之前**加：

```rust
/// 跑一个后台任务，**并保证任务行一定落到终态**。
///
/// **为什么要单独抽出来**：panic → 标 failed 这条路径没法在
/// `collect_materials` 里驱动（那个命令要 `AppHandle`）。
/// 把「接 panic + 标终态 + 发终态进度」抽成一个**能注入 job 体**的函数，
/// 测试就能塞一个 `panic!()` 的 job 进去——否则这条路径**零覆盖**，
/// 谁把 `tokio::spawn` 改回去都没人拦得住。
///
/// **job 体自己不发终态进度**（那是 `run_collect_job` 的事）；
/// 这里发的是「异常中断」那一条。
async fn run_guarded(
    pool: DbPool,
    task_id: i64,
    job: impl std::future::Future<Output = ()> + Send + 'static,
    sink: ProgressSink,
) {
    let handle = tokio::spawn(job);
    if let Err(e) = handle.await {
        tracing::error!(error = %e, "采集任务异常中断");
        // **必须补发终态进度**：前端只等 `done = true`，
        // 不发的话采集页的进度条会永远转圈——
        // 用户看到的是「界面卡住」，而不是「任务失败」。
        sink(Progress {
            job: JOB_COLLECT.to_string(),
            task_id,
            pct: 100,
            msg: "任务异常中断".to_string(),
            done: true,
        });
        // 标终态。**用带守卫的那版**：panic 可能发生在任务已经写完
        // success 之后（最后那次进度发送里炸了），
        // 无守卫的 finish 会把那条成功的任务改回 failed，还把采集汇总文案抹掉。
        let _ = write_with_retry(
            pool.clone(),
            "标记任务失败",
            Arc::new(move |c: &DbConn| {
                task_run::finish_if_not_finished(
                    c,
                    task_id,
                    task_run::STATUS_FAILED,
                    Some("任务异常中断"),
                )
                .map(|_| ())
            }),
        )
        .await;
    }
}
```

### Step 4: `commands/material.rs` —— `collect_materials` 改用它

把原来那段 `tauri::async_runtime::spawn(async move { … })` 换成：

```rust
    tauri::async_runtime::spawn(async move {
        // 后台任务的**主体**放在 `run_collect_job` 里——它不依赖 Tauri，
        // 所以能被单测直接驱动（这里只把 `AppHandle::emit` 适配成 sink）。
        //
        // **外面再套一层 `tokio::spawn`**（在 `run_guarded` 里）：
        // tokio 会把任务体的 panic 接成 `JoinError`，
        // 外层据此把任务标成失败——否则任务体一 panic，任务行就永远停在 `running`，
        // 前端也永远收不到 `done = true`。
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            let _ = emit_app.emit(PROGRESS_EVENT, p);
        });
        // 同一个出口克隆一份给守卫用：`ProgressSink` 是 `Arc`，
        // 克隆的是指针，两边发的是同一条通道。
        let panic_sink = sink.clone();
        let guard_pool = work_pool.clone();
        run_guarded(
            guard_pool,
            task_id,
            run_collect_job(work_pool, ip_id, task_id, sink),
            panic_sink,
        )
        .await;
    });
```

> 原来的 `pool_for_failure` 变量**删掉**——失败标记的库连接现在由
> `run_guarded` 自己从 `pool` 拿，不再从外层传。

### Step 5: `commands/material.rs` —— 写库失败时**再标一次失败`

`finish_collect_job` 里那个 `Err(msg)` 分支改成：

```rust
        Err(msg) => {
            tracing::error!(error = %msg, "写入采集任务结果失败");
            // 状态写不进去 → 这条任务会永远停在 running。
            // **再尽力把它标成失败**：这一次写也可能失败（库真的坏了），
            // 但至少不会留下一条永远「执行中」的行。
            let _ = write_with_retry(
                pool.clone(),
                "标记任务失败",
                Arc::new(move |c: &DbConn| {
                    task_run::finish_if_not_finished(
                        c,
                        task_id,
                        task_run::STATUS_FAILED,
                        Some("任务结果未能写入数据库"),
                    )
                    .map(|_| ())
                }),
            )
            .await;
            // 至少要让用户从文案里知道「结果没记上」，不能还报喜。
            format!("{message}（任务结果未能写入数据库: {msg}）")
        }
```

> 两条失败路径标的都是**终态**，所以用带守卫的那版——
> 万一 `write_task_result` 其实写进去了（只是回执丢了），
> 也不该把一条成功任务改回失败。

### Step 6: `commands/material.rs` —— 加那条**零覆盖**的测试

在 `mod tests` 里加：

```rust
    /// panic 的任务体 → 任务行必须落到 `failed`，且必须发出终态进度。
    ///
    /// **这条守的是「panic → 标失败」这条路径**：
    /// 它在 `collect_materials` 里没法驱动（那个命令要 `AppHandle`），
    /// 所以被抽成了 `run_guarded`——这里塞一个 `panic!()` 的 job 进去。
    /// 没有这条的话，把 `tokio::spawn` 改回直接 `.await` 也照样全绿，
    /// 而「任务行永远停在 running」就静悄悄复活了。
    ///
    /// **断言两件事**：
    /// 1. 任务行落到了 `failed`（且有结束时间）；
    /// 2. **发过一条 `done = true` 的进度**——不发的话前端进度条永远转圈。
    #[tokio::test]
    async fn panicking_job_marks_task_failed_and_emits_terminal_progress() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        task_run::mark_running(&c, task.id).expect("标记运行");

        let seen: Arc<Mutex<Vec<Progress>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_sink = seen.clone();
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            seen_sink.lock().expect("取锁").push(p);
        });

        run_guarded(pool.clone(), task.id, async { panic!("采集任务炸了") }, sink).await;

        // **用一条新连接读**（`task_row` 走的是池子）：
        // 失败标记是在池子的另一条连接上写的，读要能看到它已提交。
        let row = task_row(&pool, task.id);
        assert_eq!(row.status, task_run::STATUS_FAILED, "panic 的任务应标成失败");
        assert!(row.ended_at.is_some(), "失败的任务应有结束时间");

        let seen = seen.lock().expect("取锁");
        assert!(
            seen.iter().any(|p| p.done),
            "panic 后必须发出 done = true 的终态进度，否则前端进度条永远转圈"
        );
    }
```

> **`#[tokio::test]` 用的是当前线程运行时**：被 `tokio::spawn` 出去的任务体
> 在测试自己的线程上跑，panic 被 tokio 接成 `JoinError`——
> **stderr 上会多一行 panic 打印，那是预期的噪音，不是测试失败**。

### Step 7: 跑测试与 clippy

```bash
cargo test --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

Expected: 全绿，**287 条**（Task 9f 之后的 283 条 + 本轮**新增** 4 条：
`finish_if_not_finished_does_not_overwrite_a_finished_task`、
`finish_if_not_finished_marks_a_running_task_failed`、
`panicking_job_marks_task_failed_and_emits_terminal_progress`、
`panic_after_a_successful_write_keeps_the_task_successful`）。

**变异验证**（必须做，做完还原）：

| 变异 | 期望变红的用例 |
|---|---|
| 把 `run_guarded` 里的 `sink(Progress { … done: true … })` 删掉 | `panicking_job_marks_task_failed_and_emits_terminal_progress` |
| 把 `finish_if_not_finished` 的 SQL 里的 `AND status IN ('queued', 'running')` 删掉 | `finish_if_not_finished_does_not_overwrite_a_finished_task` |
| 把 `run_guarded` 里的 `task_run::finish_if_not_finished` 改回 `task_run::finish` | `panic_after_a_successful_write_keeps_the_task_successful` |

> **第三条变异是代码质量复审补上的**（第一轮实现时它**杀不掉**——
> 两条已有用例的作用域不相交，见下面那条用例的文档注释）。
> 这条变异守的正是 m-1 的全部内容，**必须有变红的用例**。

#### Step 7b: 补「panic 发生在成功落库之后」的守卫回归用例

代码质量复审指出：m-1 的守卫在 `run_guarded` 这个**调用点**上零回归保护。
在 `mod tests` 里加（紧跟 `panicking_job_marks_task_failed_and_emits_terminal_progress` 之后）：

```rust
    /// panic 发生在**任务已经写完 success 之后**时，那条任务必须**保持成功**——
    /// 不能被改回 failed，原来那条采集汇总文案也不能被抹掉。
    ///
    /// **这个时序是真的**：panic 发生在**最后一次进度发送**里
    /// （`finish_collect_job` 写完 success 之后、发终态进度时炸了）。
    ///
    /// **这条守的是 `run_guarded` 选用哪个写库函数**：
    /// - `domain` 层那条同名测试直接调 domain 函数，**绕过**了 `run_guarded`；
    /// - 「panic 标失败」那条测试的任务还在 `running` 态——
    ///   带守卫与不带守卫的结果**完全一样**（都标成 failed）。
    ///
    /// 两条现有用例都杀不掉「把 `finish_if_not_finished` 换成 `finish`」这个变异，
    /// 只能靠这条。
    ///
    /// **注意**：任务行**预先处于终态**是本用例的**前提**，不是异常——
    /// `run_guarded` 在 `tokio::spawn` 之前不碰任务行，所以这是合法入参状态。
    #[tokio::test]
    async fn panic_after_a_successful_write_keeps_the_task_successful() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        task_run::mark_running(&c, task.id).expect("标记运行");
        // 采集已经跑完，结果也已经写进库了。
        task_run::finish(&c, task.id, task_run::STATUS_SUCCESS, Some("采到 3 条")).expect("写成功");

        let (seen, sink) = progress_sink();
        // 最后那次进度发送里炸了。
        run_guarded(
            pool.clone(),
            task.id,
            async { panic!("最后一条进度炸了") },
            sink,
        )
        .await;

        let row = task_row(&pool, task.id);
        assert_eq!(
            row.status,
            task_run::STATUS_SUCCESS,
            "已经成功的任务不该被改回失败"
        );
        assert_eq!(
            row.message.as_deref(),
            Some("采到 3 条"),
            "原来的采集汇总文案不该被抹掉"
        );
        // 前端仍然要收到一条终态进度，否则进度条永远转圈。
        let seen = seen.lock().expect("锁进度");
        assert!(
            seen.iter().any(|p| p.done),
            "panic 后仍必须发一条 done = true 的终态进度"
        );
    }
```

> 顺带把 `panicking_job_marks_task_failed_and_emits_terminal_progress` 里
> 手写的 sink 换成文件里已有的 `progress_sink()` 助手（同文件另有 6 条用例在用它）。

### Step 8: 提交

```bash
git add src-tauri/src/commands/material.rs src-tauri/src/domain/task_run.rs
git commit -m "fix(app): panic 与写库失败都要落到任务终态，并补上终态进度事件"
```

---

## Task 9h: 代码质量复审的修复轮之三 —— 错误文案口径与静态守卫

**背景**：同一轮复审的 Minor 里，有三条是**同一个根因的两面**：
「用户看得见的文案」和「守着这条规矩的静态守卫」都不够严。

| 编号 | 问题 |
|---|---|
| **m-2** | `infra/http.rs` 的错误文案仍是**全角「：」**，而这些文案会**原样**进用户的采集汇总 → 一条文案里半角与全角冒号混用（M10 只改了一半） |
| **m-3** | `infra/db.rs` 与 `infra/http.rs` **各有一个叫 `brief_error` 的函数**，一个产出**英文**、一个产出**中文**——同名反义，后来者挑错就会把英文漏给用户 |
| **m-4** | 静态守卫只查 `{e}` 三个字符（`{err}` / `{error}` 漏网），而且**不扫** `src/state.rs`（那里也会返回用户可见错误） |

**Files:**
- Modify: `src-tauri/src/infra/http.rs`
- Modify: `src-tauri/src/infra/db.rs`
- Modify: `src-tauri/src/domain/task_run.rs`
- Modify: `src-tauri/src/commands/material.rs`（E-2：进度文案里的半角冒号）

### Step 1: 错误文案的冒号统一成半角

**规则**（Task 9c 定的）：**错误文案**用半角「: 」，**进度文案**用全角「：」。

`infra/http.rs` 里有 **5 处**错误文案要改（**先改文案，Step 2 再改名**——
两处调用点此时还叫 `brief_error`）：

| 现在 | 改成 |
|---|---|
| `format!("地址格式不正确：{url}")` | `format!("地址格式不正确: {url}")` |
| `format!("地址缺少主机名：{url}")` | `format!("地址缺少主机名: {url}")` |
| `"创建 HTTP 客户端失败：无法初始化网络组件".to_string()` | `"创建 HTTP 客户端失败: 无法初始化网络组件".to_string()` |
| `format!("请求 {url} 失败：{}", brief_error(&e))` | `format!("请求 {url} 失败: {}", brief_error(&e))` |
| `format!("读取响应体失败：{}", brief_error(&e))` | `format!("读取响应体失败: {}", brief_error(&e))` |

`domain/task_run.rs` 里还有 1 处（`finish` 的未知状态报错）：

| 现在 | 改成 |
|---|---|
| `return Err(format!("未知的任务状态：{status}"));` | `return Err(format!("未知的任务状态: {status}"));` |

`commands/material.rs` 里还有 1 处（**方向相反**——它是**进度文案**，
却用了半角冒号；代码质量复审发现的既有问题 E-2）：

| 现在 | 改成 |
|---|---|
| `format!("{message}（任务结果未能写入数据库: {msg}）")` | `format!("{message}（任务结果未能写入数据库：{msg}）")`（**这一步之后又被 Step 6 的 F4 改了**——最终形态见那里） |

> 这句是 `finish_collect_job` 的返回值——它会**原样**进 `task_run.message`
> 并作为 `done = true` 的进度文案发给前端，所以按规则算**进度文案**，
> 该用**全角「：」**。
>
> 里面的 `{msg}` 是**已经翻好中文的错误详情**（`brief_db_error` 的产物）。
>
> **⚠️ 这条备注后来被证明是错的**（见 **Step 6 的 F4**）：
> `{msg}` 来自 `task_run::finish` 的 `format!("更新任务状态失败: {}", brief_db_error(&e))`，
> **它自己就带一个半角冒号**——于是这一行里混了两种冒号。
> Step 6 把 `{msg}` 挪进了**任务行**，进度行不再嵌错误文案。

> 「仅支持 http:// 或 https:// 地址」这句没有冒号，**不用动**。
>
> `domain/collector.rs` 里那几处全角冒号**是进度文案**（「正在采集：{}」），
> 按规则**保持全角**，不要动。

### Step 2: `infra/http.rs` —— 把 `brief_error` 改名成 `brief_http_error`

**为什么必须改**：现在 `infra/db.rs::brief_error`（产出**英文** SQLite 原文）
和 `infra/http.rs::brief_error`（产出**中文**）**同名反义**。
`infra/db.rs` 里那条静态守卫按**标识符** `brief_error` 扫描 `domain/` 与 `commands/`——
于是 `use crate::infra::http::brief_error;` 会被**误判成违规**，
后来者为了绕开误报，很可能改成自己写 `format!("{e}")`——**那才是真的漏英文**。

改法：**只改 `http.rs` 这个**（它产出中文，是安全的那个），
`db.rs` 里那个英文的**保持叫 `brief_error`**——
改名之后 `brief_error` 这个名字就**只**指向英文那个，
静态守卫扫它依然准确，不需要动守卫本身。

```rust
/// 把底层库的错误翻译成可读中文。
///
/// **不把底层英文原文抛给用户**：这些 `Err` 会被 `domain/collector.rs`
/// 原样写进 `task_run.message` 推给前端，用户一定看得见。
///
/// **名字里带 `http`**：仓库里还有另一个 `brief_error`
/// （`infra/db.rs` 的，产出**英文** SQLite 原文）。
/// 同名反义最容易挑错——所以这个叫 `brief_http_error`。
pub fn brief_http_error(e: &reqwest::Error) -> String {
```

两处调用点（`get()` 里的两处 `map_err`）跟着改名。

### Step 3: `infra/db.rs` —— 静态守卫盯住更多变量名 + 扫 `src/state.rs`

现在那条守卫只认 `{e}`。要扩成认一组**常见的错误变量名**：

| 变量名 | 为什么也要盯 |
|---|---|
| `e` | 现在的规则 |
| `err` | 最常见的另一个写法——`map_err(|err| …)` |
| `error` | 同样常见 |
| `cause` | `std::error::Error::source()` 那一族 |

**但有个坑**：仓库里**大量** `{err}` 出现在**测试的断言消息**里
（`assert!(err.contains("名称"), "实际: {err}")`）——
那些**不是**用户可见文案（是断言失败时的说明），
把它们一起判成违规就成了误报，守卫会被稀释。

所以守卫要**只扫生产代码**：扫之前**掐掉每个文件的测试模块**。
本仓库的约定是测试模块一律长这样：

```rust
#[cfg(test)]
mod tests {
```

所以规则是：**遇到第一个 `mod tests {` 就截断这个文件**（它后面全是测试代码）。
`strip_comments` 已经在做类似的事（剥注释但**保持行号不变**），
截断也要**保持行号不变**——只把截断点之后的行**内容清空**，
行号照旧，这样报出来的行号仍然对得上。

守卫要扫的目录从 `src/domain` + `src/commands` 扩到
**再加 `src/state.rs`**（它也会返回用户可见的错误文案）。

**Step 3a：加两个辅助函数**（放在 `infra/db.rs` 的 `#[cfg(test)] mod tests` 里，
紧挨着现有的 `strip_comments` / `find_brief_error_calls`）：

```rust
    /// 会被守卫盯住的**裸插值变量名**。
    ///
    /// 都是「错误变量」的常见叫法：`e` / `err` / `error` / `cause`。
    /// 已翻好的错误请改名叫 `msg` / `reason`——那些名字不在名单里。
    const BARE_ERROR_VARS: [&str; 4] = ["e", "err", "error", "cause"];

    /// 在一行「已剥离注释的代码」里找裸插值。
    ///
    /// 匹配 `{e}` / `{err}` / `{error}` / `{cause}`。
    ///
    /// **为什么按名字盯**：用户可见文案里的错误一律应当**先翻成中文**再插值；
    /// 插值时用 `msg` / `reason` 这样的名字，一眼就能看出它已经是文案。
    fn find_bare_error_interpolations(code: &str) -> bool {
        BARE_ERROR_VARS
            .iter()
            .any(|name| code.contains(&format!("{{{name}}}")))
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
    /// 判据用的是**已剥离注释**的代码——文档注释里提到 `mod tests` 不算数。
    fn strip_test_module(lines: &[String]) -> Vec<String> {
        let cut = lines
            .iter()
            .position(|l| l.contains("mod tests {"))
            .unwrap_or(lines.len());
        let mut out = lines.to_vec();
        for l in out.iter_mut().skip(cut) {
            l.clear();
        }
        out
    }
```

**Step 3b：改守卫的扫描逻辑**。

把 `domain_and_command_layers_do_not_interpolate_bare_error_variables` 里
「扫目录 + 找 `{e}`」那段改成：

```rust
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders: Vec<String> = Vec::new();
        let mut scanned = 0usize;
        // **目录**：domain / commands（递归）。
        let mut files: Vec<std::path::PathBuf> = Vec::new();
        for sub in ["domain", "commands"] {
            let dir = root.join(sub);
            if !dir.is_dir() {
                continue;
            }
            collect_rs_files(&dir, &mut files);
        }
        // **单文件**：`state.rs` 也会返回用户可见的错误文案。
        let state_file = root.join("state.rs");
        if state_file.is_file() {
            files.push(state_file);
        }
        for path in files {
            scanned += 1;
            let src = std::fs::read_to_string(&path).expect("读源文件");
            let lines: Vec<&str> = src.lines().collect();
            // **只扫生产代码**：测试模块里的断言消息不算违规。
            let code_lines = strip_test_module(&strip_comments(&src));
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
```

> `scanned > 0` 那条断言**保留**（守卫本身失效时要能发现）。
>
> **注意**：`strip_test_module` 返回的是 `Vec<String>`（`strip_comments` 的返回类型），
> 所以 `code_lines.iter().enumerate()` 里的 `code` 是 `&String`——
> `find_bare_error_interpolations(code)` 传 `&String` 会自动解引用成 `&str`，能编译。

**Step 3c：扩自检样本**。

在**同一条用例**（`domain_and_command_layers_do_not_interpolate_bare_error_variables`）
末尾追加：

```rust
        // 变量名集合扩到 err / error / cause 之后，这三个也必须被抓住。
        for name in ["err", "error", "cause"] {
            let sample = format!("fn f({name}: &str) -> String {{ format!(\"失败: {{{name}}}\") }}");
            let codes = strip_comments(&sample);
            assert!(
                codes.iter().any(|c| find_bare_error_interpolations(c)),
                "代码里的裸插值 {{{name}}} 必须被抓住"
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
        let codes = strip_test_module(&strip_comments(in_tests));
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
        let codes = strip_test_module(&strip_comments(in_production));
        assert!(
            codes.iter().any(|c| find_bare_error_interpolations(c)),
            "生产代码里的裸插值必须被抓住"
        );
```

> **现有那条自检（`ip_profile.rs` 的 `{e}` 在注释里不算违规）保留不动**——
> 它用的是**纯 `strip_comments`**（不截断），守的仍是「注释不算违规」这一层。
> 新的截断是**另一层**（测试模块不算），两者都要在。

### Step 4: 跑测试与 clippy

```bash
cargo test --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

Expected: 全绿，条数**不变**（Task 9g 之后的 287 条——本轮只改文案与守卫，
不加新用例；守卫的自检样本是**同一条用例**里的断言，不是新用例）。

> **注意**：改 `infra/http.rs` 的文案后，**要检查有没有别的测试断言了旧文案**
> （比如「请求 … 失败：」这种带全角冒号的）。
> 有的话**一并改成半角**——断言的是文案，改文案就得改断言。
>
> 已知：`infra/http.rs` 自己的测试断言的是 `contains("地址格式不正确")`
> （**不含冒号**），所以那几处不用改。

**变异验证**（必须做，做完还原）：

| 变异 | 期望变红的用例 |
|---|---|
| 在 `src/domain/` 某个文件里加一行 `format!("读取失败: {err}")` | 守卫测试 |
| 把守卫里的 `mod tests {` 截断规则去掉（`strip_test_module` 直接返回原数组） | 守卫测试（因为仓库里已有的断言消息会变成误报 → 守卫报违规 → 用例红） |
| 把 `BARE_ERROR_VARS` 里的 `"err"` 删掉 | 守卫测试（自检样本 `{err}` 抓不到了） |

### Step 5: 提交

```bash
git add src-tauri/src/infra/http.rs src-tauri/src/infra/db.rs src-tauri/src/domain/task_run.rs src-tauri/src/commands/material.rs
git commit -m "fix(app): 网络错误文案统一半角冒号，brief_error 改名避免同名反义"
```

### Step 6: 代码质量复审的修复轮（本轮追加）

**背景**：9h 的**规格符合性**审过了（✅），但**代码质量复审**提了 6 条——
其中 2 条是**重要**级别，而且都出在**守卫自己身上**：
守卫的全部价值就在于「不会静默失效」，所以这两个洞必须堵。

| 编号 | 严重度 | 问题 | 后果 |
|---|---|---|---|
| **F1** | 重要 | `find_bare_error_interpolations` 只匹配 `{err}`，**漏掉 `{err:?}` / `{e:?}`** | Debug 形态的错误原文更长，更容易把英文糊到用户脸上；而本轮扩的是**名单**不是**形态**，覆盖面没有实质扩大 |
| **F2** | 重要 | `strip_test_module` 的判据是 `contains("mod tests {")` | 生产代码里出现字面量 `"mod tests {"` 时，**该行之后的生产代码就再也不会被扫到**——守卫**静默地**少扫半个文件 |
| **F3** | 中 | 两条守卫的扫描范围不一致；`error.rs` 两边都没进 | 同一个问题（英文外泄）两套范围，等于给 `state.rs` / `error.rs` 开了口子 |
| **F4** | 中 | 终态进度行里嵌了错误文案 → 全角与半角冒号混用 | 一条消息里两种冒号并存 |
| **F5** | 低 | 守卫的失败提示与 doc 注释还在说「不许裸插值 `{e}`」 | 提示描述的规则 ≠ 实际规则——按提示把 `{e}` 改成 `{err}` 以为就没事了，而 `{err}` 同样违规 |
| **F6** | 低（既有） | `collect_rs_files` 静默吞掉读目录错误 | 守卫可能静默少扫，而 `scanned > 0` 只保证「至少扫到一个」，扫到 1 个也算通过 |

> **F4 顺带更正 Step 1 的一个前提**：Step 1 里写着「里面的 `{msg}` 是**已经翻好中文的错误详情**
> （`brief_db_error` 的产物），**本身不含冒号**，不用动」——**这句话是错的**。
> `{msg}` 来自 `task_run::finish` 的 `format!("更新任务状态失败: {}", brief_db_error(&e))`，
> **它自己就带一个半角冒号**。所以进度行里其实混了两种冒号。

**F1：补上 Debug 形态**

```rust
    fn find_bare_error_interpolations(code: &str) -> bool {
        BARE_ERROR_VARS.iter().any(|name| {
            // `{err}` 与 `{err:?}` / `{err:>10}` 都要抓住——
            // 只判 `{err}` 会漏掉最常见的 Debug 写法 `{err:?}`，
            // 而那恰恰是把错误原文（Debug 形态）漏给用户的高发写法。
            code.contains(&format!("{{{name}}}")) || code.contains(&format!("{{{name}:"))
        })
    }
```

> **F1 必须配自检样本，否则等于没修**：改完实现才发现，
> `domain/`、`commands/`、`state.rs`、`error.rs` 的**生产代码里一个 `{e:?}` 都没有**
> （只有 `infra/keyring.rs` 有，而它不在扫描范围里）——
> 于是把 `contains("{{{name}:")` 那一半删掉，**整条守卫仍然全绿**，
> F1 完全没有回归保护。自检样本加在**同一条已有用例**里（**不新开用例**）：
>
> ```rust
>         // **带格式说明符的形态同样算裸插值**：`{err:?}` 是最常见的违规写法
>         // （Debug 形态的错误原文比 Display 更长，更容易把英文糊到用户脸上）。
>         // 只判 `{err}` 会漏掉它——所以这一段是必须的。
>         for sample in [
>             r#"fn f(err: &str) -> String { format!("失败: {err:?}") }"#,
>             r#"fn f(e: &str) -> String { format!("失败: {e:?}") }"#,
>             r#"fn f(err: &str) -> String { format!("失败: {err:>10}") }"#,
>         ] {
>             let codes = strip_comments(sample);
>             assert!(
>                 codes.iter().any(|c| find_bare_error_interpolations(c)),
>                 "带格式说明符的裸插值必须被抓住: {sample}"
>             );
>         }
> ```

**F2：把截断判据从「包含」收紧成「这一行就是一个 `mod tests` 声明」**

```rust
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
```

`strip_test_module` 的判据改成 `is_test_module_start(l)`，其余不变。

**F3：两条守卫共用一份文件清单**

```rust
    /// 守卫要扫的源文件清单：`domain/**` + `commands/**`（递归）+ `state.rs` + `error.rs`。
    ///
    /// **两条守卫共用同一份清单**：它们守的是**同一类问题**
    /// （英文原文外泄给用户），扫描范围不一样就是自相矛盾——
    /// 一条扫了 `state.rs`、另一条没扫，等于给 `state.rs` 开了个口子。
    fn guarded_source_files(root: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut files = Vec::new();
        for sub in ["domain", "commands"] {
            let dir = root.join(sub);
            // 目录不存在就跳过（不 panic）——某个切片还没建目录时，
            // 这条守卫仍应照常跑完，而不是让整条测试失败。
            if dir.is_dir() {
                collect_rs_files(&dir, &mut files);
            }
        }
        for single in ["state.rs", "error.rs"] {
            let f = root.join(single);
            if f.is_file() {
                files.push(f);
            }
        }
        files.sort();
        files
    }
```

两条守卫都改成遍历 `guarded_source_files(&root)`，且**都**先做
`strip_test_module(&strip_comments(&src))`。

> **`error.rs` 为什么也要进**：它的第 1 行注释就是「用户可见错误的**统一措辞**」，
> `blocked_task_failed` 直接产出用户可见文案——把它排除在外比排除 `state.rs` 更没道理。

**F4：进度文案里不嵌错误文案，原因挪进任务行**

```rust
        Err(msg) => {
            tracing::error!(error = %msg, "写入采集任务结果失败");
            // **原因写进任务行**：任务行是**错误文案**（半角冒号），
            // 原因本身也是错误文案（半角冒号）——同一条里口径一致。
            // 进度文案那边**不嵌**原因：进度文案该用全角冒号，
            // 两者混在一条消息里会看到一半一半的冒号。
            let failure = format!("任务结果未能写入数据库: {msg}");
            // 状态写不进去 → 这条任务会永远停在 running。
            // **再尽力把它标成失败**：这一次写也可能失败（库真的坏了），
            // 但至少不会留下一条永远「执行中」的行。
            let _ = write_with_retry(
                pool.clone(),
                "标记任务失败",
                Arc::new(move |c: &DbConn| {
                    task_run::finish_if_not_finished(
                        c,
                        task_id,
                        task_run::STATUS_FAILED,
                        Some(&failure),
                    )
                    .map(|_| ())
                }),
            )
            .await;
            // 至少要让用户从文案里知道「结果没记上」，不能还报喜。
            // **不把 `{msg}` 拼进来**：它是**错误文案**（半角冒号），
            // 拼进**进度文案**（全角冒号）会让同一条消息里两种冒号混用。
            format!("{message}（任务结果未能写入数据库）")
        }
```

**F5：失败提示与 doc 注释改成实际规则**

- 裸插值守卫的断言消息 → 「domain 层、命令层、state.rs 与 error.rs 不许裸插值 `{e}` / `{err}` / `{error}` / `{cause}`: …」（**半角冒号**）。
- 裸插值守卫的 doc 注释 → 补上「`{e:?}` / `{err:?}` 这种**带格式说明符**的写法同样算裸插值」。
- `brief_error` 守卫的断言消息与 doc 注释 → 范围补上 `state.rs` 与 `error.rs`。
- 在 `guard_scanner_distinguishes_code_from_comments` 里补一条：
  `brief_http_error(` **不该**被当成 `brief_error(` 误伤。

> **两处「照抄会编译不过 / 会被 clippy 拦下」的坑**（照抄本节代码时要注意）：
> 1. F2 那条断言消息里的 `{` **必须转义成 `{{`**——
>    写成 `"字符串里的 \"mod tests {\" ..."` 会报 `invalid format string: expected '}'`。
>    输出仍然是 `{`。
> 2. F5 里 `brief_error` 守卫的「扫描范围」若写成两行、第二行以 `+ ` 开头，
>    Markdown 会把它当成**列表项**，紧随其后的行会触发 clippy 的
>    `doc_lazy_continuation`（`-D warnings` 直接失败）——
>    在列表项后补一行空 doc 行（`///`）断开列表即可，文字内容一字不用改。

**F6：`collect_rs_files` 读目录失败就 panic**

```rust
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
```

> 调用方 `guarded_source_files` 会先判 `dir.is_dir()`，所以「目录不存在」不会走到 panic；
> panic 只在**真的读不动**的时候发生（权限、路径被占）。

**Step 6 的变异验证**（必须做，做完还原）：

| 变异 | 期望变红的用例 |
|---|---|
| 在 `src/domain/score.rs` 的**生产段**插入 `format!("失败: {err:?}")` | 裸插值守卫 |
| 在 `src/domain/score.rs` 的**生产段**插入字面量 `"mod tests {"` 后再插 `{err}` | 裸插值守卫（字面量陷阱不得让守卫静默漏扫） |
| 把 `find_bare_error_interpolations` 里的 `contains("{name:")` 那一半删掉 | 裸插值守卫 |
| 把 `strip_test_module` 的判据改回 `contains("mod tests {")` | 裸插值守卫 |
| 在 `src/error.rs` 的生产段插入 `format!("失败: {err}")` | 裸插值守卫（证明 `error.rs` 确实在扫描范围里） |
| 把进度行改回 `format!("{message}（任务结果未能写入数据库：{msg}）")` | `finish_collect_job_reports_a_failed_write_in_chinese` |

#### Step 6b：复审又提的两条（同样必须修）

代码质量复审确认 F1–F6 都修好了，但**新提**了 2 条中等问题。

**F7：F4 那条新断言守的是「这条用例的数据」，不是一条通则**

`!last.msg.contains(':')` 有两个毛病：
- **会假绿**：它能抓住「把 `{msg}` 拼回进度文案」，靠的是**当前这条错误文案恰好带半角冒号**
  （`task_run::finish` 的「更新任务状态失败: …」）。`task_run::finish` 还有另一条分支
  「任务不存在，可能已被删除」——**不含冒号**；若那才是 `{msg}`，断言**照样绿**。
- **会假红**：整条消息的前半截来自 `summarize()`，而它**确实**会把带半角冒号的错误文案
  塞进进度文案（`源A: 连接超时` 那种）——给这条用例加个错误就会误伤。

**改法**：**钉后缀**（我们自己拼的那半截），不钉整条消息：

```rust
        // **进度文案的后缀里不许嵌错误详情**——
        // 错误文案用半角冒号、进度文案用全角，
        // 两者混在同一条消息里会看到一半一半的冒号。
        //
        // **钉后缀，不钉整条消息**：整条消息的前半截来自 `summarize()`，
        // 它**可能**包含别的源报错的半角冒号（那是错误文案，本就该是半角）——
        // 钉整条会误伤。后缀是我们自己拼的，钉它最准。
        //
        // **为什么不用「不含半角冒号」来判**：只有当错误详情那一支恰好带冒号
        // （「更新任务状态失败: …」）时才抓得住；换成不带冒号的那一支
        // （「任务不存在，可能已被删除」）就会**漏**——
        // 断言看着在，其实在放行。
        let suffix = last.msg.rsplit_once('（').map(|(_, s)| s).unwrap_or("");
        assert_eq!(
            suffix, "任务结果未能写入数据库）",
            "进度文案的后缀不该嵌错误详情（错误文案用半角冒号、进度文案用全角，混在一起一条消息里两种冒号并存），实际: {}",
            last.msg
        );
```

**F8：守卫的扫描范围可以静默缩小**

`guarded_source_files` 对四个路径都是「存在才扫、不存在就跳过」，而 `assert!(scanned > 0)`
只保证至少扫到 1 个文件。**实测**：把 `src/error.rs` 改名成 `src/errors.rs`
（同步改 `mod` 声明与 `crate::error::` 引用）并注入 `format!("失败: {err}")` →
`277 passed; 0 failed`，守卫**静默地不再扫这个模块**。

**改法**：范围里的路径**必须存在**，不存在就**断言失败**：

```rust
    /// …（原有说明）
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
```

`brief_error` 守卫的 doc 注释里那句「目录不存在就跳过（不 panic）」**也要一起改掉**——
现在改成了「范围里的路径必须存在」。

**Step 6b 的变异验证**：

| 变异 | 期望 |
|---|---|
| 把 `guarded_source_files` 的 `assert!(f.is_file(), …)` 改回 `if f.is_file() { … }`，**并且**把 `src-tauri/src/error.rs` 改名成 `src-tauri/src/errors.rs`（同步改 `lib.rs` 的 `mod` 声明与所有 `crate::error::` 引用） | 守卫测试必须**红**（assert 触发，消息含「守卫要扫的文件必须存在」）。**先只改名不加 assert 跑一次**——那时应当是**绿**的（那正是「静默失效」的样子），再把 assert 加回去确认**红** |
| 把 F7 的断言改回 `assert!(!last.msg.contains(':'), …)` | 用「把 `task_run::finish` 的错误文案临时换成不带冒号的那一支」验证：旧断言**绿**、新断言**红** |
| 把进度行改回嵌 `{msg}` 的旧写法 | `finish_collect_job_reports_a_failed_write_in_chinese` 必须**红** |

**Step 6b 的提交**：

```bash
git add src-tauri/src/infra/db.rs src-tauri/src/commands/material.rs
git commit -m "fix(app): 进度文案断言钉后缀，守卫扫描范围不许静默缩小"
```

---

## Task 9i: 代码质量复审的修复轮之四 —— 采集源的静默字段重置 + 并发采集守卫

**背景**：复审的 Important I-1 与 Minor m-6。

| 编号 | 问题 | 后果 |
|---|---|---|
| **I-1** | `SourceConfig` 上有**容器级** `#[serde(default)]`，反序列化时**缺的字段一律走 `Default`** | 前端发 `{ id, name, url }`（编辑表单的形状）更新一个**已停用**的源 → `enabled` 被**默默重置成 `true`**（用户刚停用的源又活过来了）、`weight` 被重置成 `1.0`。这是**静默的数据损坏**，没有任何报错 |
| **m-6** | 没有并发采集守卫 | 用户连点两次「采集」→ 两个任务同时抓同一批 RSS，请求量翻倍；而限速器 `http::set_min_interval` 是**全局**的，两个任务互相抢配额 |

**为什么不能只在 `save` 里补默认值**：问题不在「默认值是什么」，
而在**「缺字段」与「显式传了这个值」被 serde 混成了一件事**。
`enabled: false`（显式停用）与「压根没传 `enabled`」（不改它）
在 `SourceConfig` 的形状里**长得一模一样**——
因为 `Default::default()` 给出的是 `enabled: true`，
而 serde 分不清「用户传的 true」和「补出来的 true」。

所以本轮的做法是**拆出一个输入类型**：
「没传」用 `Option` 表示，**缺哪个字段就是不改它**。

**Files:**
- Modify: `src-tauri/src/models.rs`
- Modify: `src-tauri/src/domain/source_config.rs`
- Modify: `src-tauri/src/commands/material.rs`

### Step 1: `models.rs` —— 加输入类型 `SourceConfigInput`

在 `SourceConfig` **之后**加：

```rust
/// 采集源的**输入形状**（前端发来的那份）。
///
/// **与 `SourceConfig` 分开，是因为两者的语义不同**：
/// - `SourceConfig` 是**落库后的实体**：每个字段**都有值**。
/// - `SourceConfigInput` 是**输入**：字段是 `Option`，`None` = **没传 = 不改它**。
///
/// **为什么不能拿 `SourceConfig` 直接反序列化**：
/// 它上面有容器级 `#[serde(default)]`（为了让 `{ id, name, url }`
/// 这种残缺表单不报 serde 的英文原文）。可同一个 `default` 会让
/// **缺的字段被默默重置成默认值**——前端发 `{ id, name, url }`
/// 去编辑一个已停用的源，`enabled` 会被重置回 `true`（用户刚停用的源
/// 又活过来了）、`weight` 会被重置回 `1.0`。
/// 那是**静默的数据损坏**：不报错、不留痕，用户事后才发现。
///
/// `Option` 把「没传」和「传了」区分开：
/// - `enabled: Some(false)` → 停用；
/// - `enabled: None` → 保持原样。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SourceConfigInput {
    /// `None` = 没传 id。**新建也必须传 `0`**——
    /// 「没传 id」分不清是「新建」还是「更新」，由 domain 层给中文错误。
    pub id: Option<i64>,
    pub kind: Option<String>,
    pub name: Option<String>,
    pub url: Option<String>,
    /// **两层 `Option`**：外层 `None` = 没传（不改）；内层 `None` = 显式置空。
    ///
    /// 单层 `Option<String>` 分不清这两种情况：
    /// 「没传 `category`」和「传了 `category: null`（清空分类）」
    /// 都是 `None`，而它们的**意图相反**。
    #[serde(deserialize_with = "double_option")]
    pub category: Option<Option<String>>,
    pub weight: Option<f64>,
    pub enabled: Option<bool>,
}

/// 把「字段在不在」和「字段的值是不是 null」分成两层。
///
/// `Option<Option<T>>` 直接用 serde 派生时，**显式的 `null` 也会得到外层 `None`**
/// （serde 看到 `null` 就把整个 `Option` 变成 `None`），
/// 于是「显式置空」和「没传」分不开。
/// 这个函数把结果**再包一层**：
/// - 字段缺失 → 走 `#[serde(default)]` → `None`（没传）
/// - 字段是 `null` → `Some(None)`（显式置空）
/// - 字段有值 → `Some(Some(v))`
fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}
```

### Step 2: `models.rs` —— `SourceConfig` 不再能反序列化

**把 `Deserialize` 从 `SourceConfig` 的 derive 里去掉**：

```rust
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SourceConfig {
```

> **为什么要摘掉 `Deserialize`**：留着它，就等于留着「容器级 `default`」
> 这颗地雷——哪天有人图省事把命令参数改回 `SourceConfig`，
> 静默重置的 bug 原地复活。摘掉之后，**这个 bug 在类型上就不可能发生**。
> `SourceConfig` 现在只做两件事：从库里读出来（`Deserialize` 用不上了）
> 与往库里写（`Serialize` 留给前端看）。
>
> 容器级的 `default` 属性**一并删掉**——
> 只有 `Serialize` 时它是多余的，留着容易误导下一个人。

**同时把 `SourceConfig` 上方的文档注释改掉**——它现在还在为
「容器级 `default`」的合理性辩护（理由已经不存在了，留着会误导下一个人）：

```rust
/// 一个采集源（**落库后的实体**）。
///
/// **这里刻意没有 `Deserialize`**：这个类型只用来「从库里读出来」
/// 与「往库里写回去」，**不用来接收前端的输入**。
///
/// 前端发来的那份是 [`SourceConfigInput`]——它的字段是 `Option`，
/// 「没传」与「传了」分得开。为什么要拆开，见那里的说明。
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SourceConfig {
```

**同时删掉一条旧用例**（`models.rs` 的 `mod tests` 里）：

```rust
    /// 缺字段的采集源必须**反序列化成功**（缺的部分用默认值补上），
    /// 不能让 serde 的英文错误漏到用户面前。
    #[test]
    fn source_config_deserializes_with_missing_fields() {
        let s: SourceConfig = serde_json::from_str(r#"{"name":"源","url":"https://a.com/f"}"#)
            .expect("缺字段不该反序列化失败");
        assert_eq!(s.kind, "rss");
        assert!((s.weight - 1.0).abs() < 1e-9);
        assert!(s.enabled);
        assert_eq!(s.id, 0);
    }
```

> **为什么必须删**：这条用例的前提是 `SourceConfig` **能**被反序列化。
> 摘掉 `Deserialize` 之后它连编译都过不去
> （`serde_json::from_str::<SourceConfig>` 不再成立）。
>
> **它守的那条性质没有丢**，只是**换了地方守**：
> 「缺字段的表单不许让 serde 的英文原文漏到用户面前」现在由
> `SourceConfigInput` 担着——它带容器级 `#[serde(default)]`，
> 缺的字段落成 `None`（**不是**补默认值），见 Step 3 的两条用例。
>
> **注意**：`impl Default for SourceConfig` **保留**
> （`src-tauri/tests/model_defaults.rs` 与 domain 层的测试都在用
> `SourceConfig { ..Default::default() }`）。
> 摘掉的只是 **serde 的 `Deserialize`**，**不是 Rust 的 `Default`**——
> 这两个是不同 trait，别一起摘。

### Step 3: `models.rs` —— 输入类型的测试

在 `models.rs` 的 `mod tests` 里加：

```rust
    /// 缺的字段 = `None`（= 不改它），**不是**被补成默认值。
    ///
    /// 这条守的正是 I-1：`{ id, name, url }` 这种形状
    /// **不许**把 `enabled` 补成 `true`、`weight` 补成 `1.0`。
    #[test]
    fn source_config_input_keeps_missing_fields_as_none() {
        let input: SourceConfigInput =
            serde_json::from_str(r#"{"id": 3, "name": "源", "url": "https://a.com/rss"}"#)
                .expect("残缺表单不该反序列化失败");
        assert_eq!(input.id, Some(3));
        assert_eq!(input.name.as_deref(), Some("源"));
        assert_eq!(input.enabled, None, "没传 enabled 不该被补成 true");
        assert_eq!(input.weight, None, "没传 weight 不该被补成 1.0");
        assert_eq!(input.kind, None, "没传 kind 不该被补成 rss");
    }

    /// 「没传 `category`」与「显式传 `category: null`」**必须分得开**。
    ///
    /// 两者的意图相反：前者是「别动它」，后者是「把它清空」。
    /// 单层 `Option` 分不开，所以输入类型用了 `Option<Option<String>>`。
    #[test]
    fn source_config_input_distinguishes_absent_category_from_null() {
        let absent: SourceConfigInput = serde_json::from_str(r#"{"id": 3}"#).expect("应成功");
        assert_eq!(absent.category, None, "没传 category 应是「不改它」");

        let nulled: SourceConfigInput =
            serde_json::from_str(r#"{"id": 3, "category": null}"#).expect("应成功");
        assert_eq!(
            nulled.category,
            Some(None),
            "显式 null 应是「清空它」"
        );

        let filled: SourceConfigInput =
            serde_json::from_str(r#"{"id": 3, "category": "干货"}"#).expect("应成功");
        assert_eq!(filled.category, Some(Some("干货".to_string())));
    }
```

### Step 4: `domain/source_config.rs` —— 加 `save_input`

在 `save` **之前**加：

```rust
/// 保存采集源：**缺哪个字段就不改哪个字段**。
///
/// 与 `save`（全量覆盖）的区别：
/// - `save` 收的是**完整实体**——每个字段都会被写进去。
/// - `save_input` 收的是**前端发来的形状**——它可能只带 `id` + `name`。
///   这时 `enabled` / `weight` / `category` / `kind` / `url`
///   **沿用库里原来的值**，而不是被默认值覆盖。
///
/// **新建**（`id == 0`）：缺的字段才用默认值——
/// `kind` 用 `rss`、`weight` 用 `1.0`、`enabled` 用 `true`。
///
/// **更新**（`id > 0`）：先读出库里那一行，逐字段用输入覆盖。
///
/// **`id` 没传 → 报错**：分不清是「新建」还是「更新」。
/// 以前这里会静默新建一条——用户以为在编辑，系统给他**复制**了一个源。
///
/// **落库走 `write_source`**（不是 `save`）——`save` 与 `save_input`
/// 的差别只在「怎么把字段凑齐」，凑齐之后都写同一份实体。
/// 若这里调 `save`、而 `save` 又转调 `save_input`，就成了**互相递归**。
pub fn save_input(pool: &DbPool, input: &SourceConfigInput) -> Result<SourceConfig, String> {
    let id = input
        .id
        .ok_or_else(|| "缺少采集源 id，无法确定是新建还是更新".to_string())?;
    if id < 0 {
        return Err("采集源 id 非法".to_string());
    }
    let src = if id == 0 {
        // 新建：缺的字段才用默认值。
        SourceConfig {
            id: 0,
            kind: input.kind.clone().unwrap_or_else(|| KIND_RSS.to_string()),
            name: input.name.clone().unwrap_or_default(),
            url: input.url.clone().unwrap_or_default(),
            category: input.category.clone().flatten(),
            weight: input.weight.unwrap_or(1.0),
            enabled: input.enabled.unwrap_or(true),
            created_at: None,
        }
    } else {
        // 更新：先把库里那一行读出来，**缺的字段沿用旧值**。
        let current = match get(pool, id) {
            Ok(c) => c,
            Err(msg) if msg.contains("不存在") => {
                return Err("采集源不存在，可能已被删除".to_string());
            }
            Err(msg) => return Err(msg),
        };
        SourceConfig {
            id,
            kind: input.kind.clone().unwrap_or(current.kind),
            name: input.name.clone().unwrap_or(current.name),
            url: input.url.clone().unwrap_or(current.url),
            // `category` 是两层：外层 `None` = 没传（沿用旧值），
            // `Some(None)` = 显式清空，`Some(Some(v))` = 设成 v。
            category: match &input.category {
                Some(v) => v.clone(),
                None => current.category,
            },
            weight: input.weight.unwrap_or(current.weight),
            enabled: input.enabled.unwrap_or(current.enabled),
            created_at: current.created_at,
        }
    };
    // **校验照旧**：合并出来的实体也要过 `validate`——
    // 「名字为空」「权重是 NaN」不能因为走的是部分更新路径就被放过去。
    validate(&src)?;
    write_source(pool, &src)
}
```

### Step 5: `domain/source_config.rs` —— 把落库那一步抽成 `write_source`

**`save` 与 `save_input` 共用同一份落库逻辑**——
它们的差别只在「怎么把字段凑齐」，凑齐之后都是「把这一份实体写进去」。
落库逻辑**只留一份**，免得改了一处忘了另一处。

把现在 `save` 的**函数体**（从 `let conn = conn(pool)?;` 那一行
到末尾的 `get_with(&conn, id)`）原样搬进一个**私有**函数：

```rust
/// 落库那一步：把一份**已经凑齐**的实体写进去。
///
/// **私有**：`save`（全量）与 `save_input`（部分更新）共用它——
/// 两者的差别只在「怎么把字段凑齐」，落库这一步是同一件事。
fn write_source(pool: &DbPool, src: &SourceConfig) -> Result<SourceConfig, String> {
    let conn = conn(pool)?;
    let weight = src.weight.clamp(MIN_WEIGHT, MAX_WEIGHT);
    // 与 ip_profile 的 `opt()` 同口径：去首尾空白，全空当「没填」。
    let category = src
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let id = if src.id > 0 {
        let n = conn
            .execute(
                "UPDATE source_config SET kind = ?1, name = ?2, url = ?3, category = ?4,
                 weight = ?5, enabled = ?6 WHERE id = ?7",
                params![
                    src.kind.trim(),
                    src.name.trim(),
                    src.url.trim(),
                    category,
                    weight,
                    src.enabled,
                    src.id,
                ],
            )
            .map_err(|e| format!("更新采集源失败: {}", brief_db_error(&e)))?;
        if n == 0 {
            return Err("采集源不存在，可能已被删除".to_string());
        }
        src.id
    } else {
        conn.execute(
            "INSERT INTO source_config (kind, name, url, category, weight, enabled)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                src.kind.trim(),
                src.name.trim(),
                src.url.trim(),
                category,
                weight,
                src.enabled,
            ],
        )
        .map_err(|e| format!("新建采集源失败: {}", brief_db_error(&e)))?;
        conn.last_insert_rowid()
    };
    get_with(&conn, id)
}
```

`save` 本身改成：

```rust
pub fn save(pool: &DbPool, src: &SourceConfig) -> Result<SourceConfig, String> {
    validate(src)?;
    // 负 id 既不是「新建」（0）也不是「更新」（>0），落到 else 分支会静默新建一条。
    if src.id < 0 {
        return Err("采集源 id 非法".to_string());
    }
    write_source(pool, src)
}
```

> **`save` 的对外语义不变**：全量覆盖、校验照旧、负 id 照旧报错、
> 权重照样被夹到 `[0.1, 3.0]`、分类照样去空白、返回值照样是**落库后**的那份。
> `save` 上面原有的文档注释（「`id == 0` 表示新建」等）保留即可。

把 `use` 改成：

```rust
use crate::models::{SourceConfig, SourceConfigInput};
```

### Step 6: `domain/source_config.rs` —— 测试

在 `mod tests` 里加：

```rust
    /// **只改名字，不许动别的字段**。
    ///
    /// 这是 I-1 的正面测试：前端编辑表单常常只发 `{ id, name, url }`。
    /// 以前 `enabled` 会被重置成 `true`（用户刚停用的源又活过来）、
    /// `weight` 会被重置成 `1.0`——**静默的**数据损坏。
    ///
    /// 样本刻意先把源**停用**并把权重改成 `2.5`：
    /// 用了默认值的话，`enabled` 会变 `true`、`weight` 会变 `1.0`，
    /// 两个都跟期望不一样，测试红。
    #[test]
    fn save_input_partial_update_keeps_enabled_and_weight() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.enabled = false;
        s.weight = 2.5;
        s.category = Some("干货".into());
        let saved = save(&pool, &s).expect("保存");

        // 只改名字，其他字段一个都不传。
        let input = SourceConfigInput {
            id: Some(saved.id),
            name: Some("新名字".into()),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("更新");

        assert_eq!(got.name, "新名字");
        assert!(
            !got.enabled,
            "没传 enabled 不该把它改回启用——这正是 I-1 的静默重置，实际: {}",
            got.enabled
        );
        assert!(
            (got.weight - 2.5).abs() < 1e-9,
            "没传 weight 不该被重置成 1.0，实际: {}",
            got.weight
        );
        assert_eq!(
            got.category.as_deref(),
            Some("干货"),
            "没传 category 不该把它清空，实际: {:?}",
            got.category
        );
    }

    /// **显式传 `enabled: false` 必须真的停用**。
    ///
    /// 这是上一条的反面：`Some(false)` 与 `None` 意思相反，
    /// 改错任一个都会红。
    #[test]
    fn save_input_can_disable_a_source_explicitly() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存");
        assert!(saved.enabled);

        let input = SourceConfigInput {
            id: Some(saved.id),
            enabled: Some(false),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("更新");
        assert!(!got.enabled, "显式传 false 应停用该源");
    }

    /// **显式传 `category: null` 必须真的清空分类**。
    ///
    /// 与「没传 category」方向相反，两条都要测。
    #[test]
    fn save_input_can_clear_the_category_explicitly() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.category = Some("干货".into());
        let saved = save(&pool, &s).expect("保存");

        let input = SourceConfigInput {
            id: Some(saved.id),
            category: Some(None),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("更新");
        assert_eq!(got.category, None, "显式传 null 应清空分类");
    }

    /// **没传 `id` 必须报错，而且不许偷偷新建一条**。
    ///
    /// 「没传 id」分不清是新建还是更新。以前 `id == 0` 走新建分支，
    /// 用户以为在编辑、系统给他**复制**了一个源。
    /// 报错必须是**中文**（不许漏 serde 的英文原文）。
    #[test]
    fn save_input_without_id_is_refused_in_chinese() {
        let (_dir, pool) = temp_pool();
        let input = SourceConfigInput {
            name: Some("源".into()),
            url: Some("https://a.com/rss".into()),
            ..Default::default()
        };
        let err = save_input(&pool, &input).expect_err("没传 id 应报错");
        assert!(err.contains("id"), "应说明缺的是 id，实际: {err}");
        assert!(
            !err.contains("missing field") && !err.contains("serde"),
            "不该漏出 serde 的英文原文，实际: {err}"
        );
        assert!(
            list(&pool).expect("列出").is_empty(),
            "没传 id 时不许偷偷新建一条"
        );
    }

    /// **新建时缺的字段走默认值**——这才是默认值该用的地方。
    #[test]
    fn save_input_creates_with_defaults() {
        let (_dir, pool) = temp_pool();
        let input = SourceConfigInput {
            id: Some(0),
            name: Some("源".into()),
            url: Some("https://a.com/rss".into()),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("新建");
        assert!(got.id > 0);
        assert_eq!(got.kind, KIND_RSS, "没传 kind 应默认 rss");
        assert!((got.weight - 1.0).abs() < 1e-9, "没传 weight 应默认 1.0");
        assert!(got.enabled, "没传 enabled 应默认启用");
        assert_eq!(list(&pool).expect("列出").len(), 1);
    }

    /// **部分更新路径也要过校验**——
    /// 「名字是空白」不能因为走的是部分更新就被放过去。
    ///
    /// **这条守的是 `save_input` 里的 `validate(&src)?`**：
    /// 合并出来的实体必须**过一遍** `validate`，
    /// 否则「全量保存会拦、空名字」这条规则在部分更新路径上就漏了。
    #[test]
    fn save_input_partial_update_still_validates() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存");

        let input = SourceConfigInput {
            id: Some(saved.id),
            // 全空白——`validate` 会 trim，空名字必须被拒。
            name: Some("   ".into()),
            ..Default::default()
        };
        let err = save_input(&pool, &input).expect_err("空名字应被拒");
        assert!(err.contains("名称"), "应说明名称有问题，实际: {err}");
        // **库里那一行没被动过**——校验失败不能改坏已有数据。
        let rows = list(&pool).expect("列出");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, saved.name, "名字不该被改成空白的");
    }
```

### Step 7: `commands/material.rs` —— `save_source` 改收输入类型

```rust
/// 新建或更新采集源，返回**落库后**的那份。
///
/// **收的是 `SourceConfigInput` 而不是 `SourceConfig`**：
/// 前端编辑表单常常只发 `{ id, name, url }`——
/// 若按「实体」反序列化，缺的字段会被**默默重置成默认值**
/// （`enabled` 变回 `true`、`weight` 变回 `1.0`）。
/// 输入类型的 `Option` 表达「没传 = 不改它」。
#[tauri::command]
pub async fn save_source(
    state: tauri::State<'_, AppState>,
    source: SourceConfigInput,
) -> Result<SourceConfig, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || source_config::save_input(&pool, &source))
        .await
        .map_err(|e| crate::error::blocked_task_failed("保存采集源", &e))?
}
```

把 `use` 改成：

```rust
use crate::models::{CollectReport, Material, Progress, SourceConfig, SourceConfigInput, TaskRun};
```

### Step 8: `commands/material.rs` —— 并发采集守卫

在文件**顶部**（`PROGRESS_EVENT` 之后）加：

```rust
/// **正在进行中的采集**（按人设 id 记）。
///
/// 用来挡住「用户连点两次采集」——两个任务同时抓同一批 RSS，
/// 白白翻倍的网络请求；而且限速器 `http::set_min_interval` 是**全局**的，
/// 两个任务会互相抢配额。
///
/// **只存在内存里**：进程重启后集合自然清空——这正是我们要的。
/// 若把「正在跑」记进数据库，进程被杀留下的那条 `running` 记录
/// 会**永久挡住**这个人的所有后续采集，而用户根本没有清理它的入口
/// （那属于 S3 的任务中心）。
static RUNNING_COLLECTS: OnceLock<Mutex<HashSet<i64>>> = OnceLock::new();

/// 取全局的「正在采集」集合。
fn running_collects() -> &'static Mutex<HashSet<i64>> {
    RUNNING_COLLECTS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 采集占用标记。**Drop 时自动释放**——
/// 任务体 panic 时也会被释放（栈展开会跑 `Drop`）。
///
/// **`Debug` 是必需的**：`Result::expect_err` 的签名是
/// `fn expect_err(self) -> E where T: Debug`——
/// Step 10 的用例用 `acquire_collect_slot(9001).expect_err(…)`，
/// 少了 `Debug` 就**编译不过**。
#[derive(Debug)]
struct CollectSlot(i64);

impl Drop for CollectSlot {
    fn drop(&mut self) {
        if let Ok(mut set) = running_collects().lock() {
            set.remove(&self.0);
        }
    }
}

/// 占用「这个人设的采集位」。**成功返回守卫对象，Drop 时自动释放。**
///
/// **为什么要单独抽出来**：占用逻辑写在 `collect_materials` 里就没法测
/// （那个命令要 `AppHandle`）。抽出来之后，
/// 「同一个人设不能同时采两次」这条就能直接测。
fn acquire_collect_slot(ip_id: i64) -> Result<CollectSlot, String> {
    let mut set = running_collects()
        .lock()
        .map_err(|_| "采集状态锁已损坏，无法继续采集".to_string())?;
    if !set.insert(ip_id) {
        return Err("已有一个采集任务在运行，请等它结束后再试".to_string());
    }
    Ok(CollectSlot(ip_id))
}
```

把 `use` 改成：

```rust
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};
```

### Step 9: `commands/material.rs` —— 在命令里接上守卫

`collect_materials` 里，**在 `ensure_persona_exists` 之后、创建任务之前**插入：

```rust
    // **占住这个人的采集位**：连点两次时，第二次要立刻被拒，
    // 而不是开两个任务去抓同一批源。
    // 守卫对象一路搬进后台任务，任务结束（**含 panic**）时自动释放。
    let slot = acquire_collect_slot(ip_id)?;
```

然后把 `tauri::async_runtime::spawn(async move { ... })` 改成：

```rust
    tauri::async_runtime::spawn(async move {
        // **这个守卫活到后台任务结束**：任务体 panic 时栈展开会跑 `Drop`，
        // 于是采集位照样被释放——不会因为一次崩溃就把这个人的采集永久锁死。
        let _slot = slot;
        // 后台任务的**主体**放在 `run_collect_job` 里——它不依赖 Tauri，
        // 所以能被单测直接驱动（这里只把 `AppHandle::emit` 适配成 sink）。
        //
        // **外面再套一层 `tokio::spawn`**（在 `run_guarded` 里）：
        // tokio 会把任务体的 panic 接成 `JoinError`，
        // 外层据此把任务标成失败——否则任务体一 panic，任务行就永远停在 `running`，
        // 前端也永远收不到 `done = true`。
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            let _ = emit_app.emit(PROGRESS_EVENT, p);
        });
        // 同一个出口克隆一份给守卫用：`ProgressSink` 是 `Arc`，
        // 克隆的是指针，两边发的是同一条通道。
        let panic_sink = sink.clone();
        let guard_pool = work_pool.clone();
        run_guarded(
            guard_pool,
            task_id,
            run_collect_job(work_pool, ip_id, task_id, sink),
            panic_sink,
        )
        .await;
    });
```

> **Task 9g 已经把 panic 处理换成 `run_guarded` 了**（并补发终态进度）——
> 上面那段就是 9g 之后的**当前状态**，照抄即可，**不要**改回内联的
> `tokio::spawn` + `handle.await` 写法（那样会把 9g 的修复整个撤销掉，
> 包括「panic 后补发 `done = true` 终态进度」）。
>
> 本轮**只加守卫**，不动 panic 处理——两个改动放在同一个 diff 里
> 会让「这一轮到底改了什么」变得难读。

### Step 10: `commands/material.rs` —— 守卫的测试

在 `mod tests` 里加：

```rust
    /// **同一个人设不能同时采两次**。
    ///
    /// 这条守的是「连点两次采集」：以前两个任务会一起跑，
    /// 白白翻倍的网络请求，还互相抢全局限速器的配额。
    ///
    /// **用专门的 id**（9001/9002/…）：这些用例在同一个进程里
    /// **并行**跑，共用一个全局集合——共用 id 会互相干扰。
    #[test]
    fn a_second_collect_for_the_same_persona_is_refused() {
        let _slot = acquire_collect_slot(9001).expect("第一次占用应成功");
        let err = acquire_collect_slot(9001).expect_err("同一个人设不该能同时采两次");
        assert!(
            err.contains("采集任务在运行"),
            "应说明已有一个任务在跑，实际: {err}"
        );
    }

    /// **不同的人设可以同时采**。
    ///
    /// 守卫挡的是「同一个人设重复采」，不是「全局只能采一个」——
    /// 方向反了就会把用户完全堵死。
    #[test]
    fn different_personas_can_collect_at_the_same_time() {
        let _a = acquire_collect_slot(9002).expect("人设甲应成功");
        let _b = acquire_collect_slot(9003).expect("人设乙应成功");
    }

    /// **释放之后要能再占**。
    ///
    /// 释放靠 `Drop`——而 `Drop` 在**任务体 panic** 时也会跑（栈展开）。
    /// 这条不测 panic，只测「守卫析构后能重新占用」；
    /// 守的是「占用位不会泄漏」——
    /// 泄漏一次，这个人的采集就**永久**被挡住了。
    #[test]
    fn the_collect_slot_is_released_when_the_guard_is_dropped() {
        {
            let _slot = acquire_collect_slot(9004).expect("占用");
            assert!(
                acquire_collect_slot(9004).is_err(),
                "占用期间不该能再占"
            );
        }
        assert!(
            acquire_collect_slot(9004).is_ok(),
            "守卫析构后应能重新占用"
        );
    }
```

### Step 11: 跑测试与 clippy

```bash
cargo test --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

Expected: 全绿，**297 条**（Task 9g 之后的 287 条 − 本轮**删掉** 1 条
`source_config_deserializes_with_missing_fields`（`SourceConfig` 摘掉
`Deserialize` 之后它不再成立，见 Step 2）+ 本轮**新增** 11 条：
`source_config_input_keeps_missing_fields_as_none`、
`source_config_input_distinguishes_absent_category_from_null`、
`save_input_partial_update_keeps_enabled_and_weight`、
`save_input_can_disable_a_source_explicitly`、
`save_input_can_clear_the_category_explicitly`、
`save_input_without_id_is_refused_in_chinese`、
`save_input_creates_with_defaults`、
`save_input_partial_update_still_validates`、
`a_second_collect_for_the_same_persona_is_refused`、
`different_personas_can_collect_at_the_same_time`、
`the_collect_slot_is_released_when_the_guard_is_dropped`）。

> **以实际跑出来的数量为准，但必须数条数**，不能只看退出码
> （本仓库的坑：未注册的 `.rs` 文件不参与编译，
> `cargo test <过滤词>` 会匹配到 0 条用例还打印 `ok`）。

**变异验证**（必须做，做完还原）：

| 变异 | 期望变红的用例 |
|---|---|
| 把 `save_input` 更新分支的 `input.enabled.unwrap_or(current.enabled)` 改成 `input.enabled.unwrap_or(true)` | `save_input_partial_update_keeps_enabled_and_weight` |
| 把 `save_input` 更新分支的 `input.weight.unwrap_or(current.weight)` 改成 `unwrap_or(1.0)` | `save_input_partial_update_keeps_enabled_and_weight` |
| 把 `save_input` 更新分支的 `category` 合并改成 `None => None`（缺省就清空） | `save_input_partial_update_keeps_enabled_and_weight` |
| 把 `acquire_collect_slot` 的 `if !set.insert(ip_id)` 改成 `set.insert(ip_id);` （即总是成功） | `a_second_collect_for_the_same_persona_is_refused` |
| 删掉 `impl Drop for CollectSlot` | `the_collect_slot_is_released_when_the_guard_is_dropped` |
| 把 `save_input` 的 `input.id.ok_or_else(...)` 改成 `input.id.unwrap_or(0)` | `save_input_without_id_is_refused_in_chinese` |
| 把 `save_input` 里的 `validate(&src)?` 删掉 | `save_input_partial_update_still_validates` |
| 把 `save_input` 更新分支末尾的 `write_source(pool, &src)` 改回 `save(pool, &src)`（`save` 又转调 `save_input` → **互相递归**） | 栈溢出（`cargo test` 直接崩）——这是**必须避免**的结构，不是靠用例守的 |

> **「期望变红」不等于「只能红这一条」**：把 `acquire_collect_slot` 改成总是成功时，
> `the_collect_slot_is_released_when_the_guard_is_dropped` 也会一起红
> ——它内部那句「占用期间不该能再占」用的是同一个守卫。
> 那是**同源**的连带红，不是误伤。
>
> **变异验证必须还原**：全部改回之后 `git diff` 要为空。

### Step 12: 提交

```bash
git add src-tauri/src/models.rs src-tauri/src/domain/source_config.rs src-tauri/src/commands/material.rs
git commit -m "fix(app): 采集源改成部分更新语义，加并发采集守卫"
```

### Step 13: 代码质量复审的修复轮

复审结论：**⚠️ 有问题（需修）**。实现本身是对的，规格里规定的 7 条变异全部被杀；
但复审自己加的 3 条探测变异里，**两条杀不掉**——正是本仓库的头号问题
「守卫静默失效」。本步修下面 F1–F10。

| 编号 | 严重度 | 问题 | 后果 |
|---|---|---|---|
| **F1** | Important | 守卫「活到后台任务结束」这一环**零覆盖**——复审的探测变异（把守卫改成提前释放）时 287 条测试**全绿** | 用户连点两次采集 → 两个任务同时抓同一批源，m-6 原样回来，CI 一声不响 |
| **F2** | Important | 新建分支的 `category`（以及 `name`/`url`）**没有任何断言**——`category: input.category.clone().flatten()` 改成 `None` 时 287 条**全绿** | 用户新建源时填的分类**悄悄丢掉**（列表页显示空分类），没有测试会红 |
| **F3** | Minor | 更新分支的读-改-写分成两条连接、**没有事务** → 丢更新 | 用户刚停用的源被并发的另一次部分更新「复活」——I-1 从另一扇门回来 |
| **F4** | Minor | `save_input_without_id_is_refused_in_chinese` 的断言太松（`err.contains("id")`） | 文案改成 `invalid id` 也照样绿——用例名说「是中文」，实际没守住 |
| **F5** | Minor | `models.rs` 里 `SourceConfigInput` 的注释用**现在时**描述「`SourceConfig` 上面有容器级 `default`」——那个 `default` 本步已经被摘掉了 | 读者对着代码找不到对应物，以为文档写错了 |
| **F6** | Minor | Mutex 毒化的两条路径处理不一致：`acquire` 报中文错（此后**所有**采集永久失败），`Drop` 里 `if let Ok` **静默不释放**（那条 id 永远泄漏） | 将来临界区里加了会 panic 的代码 → 某个人的采集位永久泄漏 + 全局采集死掉，只能重启应用 |
| **F7** | Nit | `save_input` 的**负 id** 分支没有用例 | 删掉分支也只是文案变了，但「三条 id 路径」少一条没被守住 |
| **F8** | Nit | `SourceConfigInput` 派生了 `Serialize` 却从不被序列化；而且 `category: Option<Option<String>>` 没有 `skip_serializing_if`，`None` 会序列化成 `null`，**一次 JSON 往返就把「没传分类」变成「显式清空分类」** | 谁把它放进某个 API 出参就会踩到 |
| **F9** | Nit | 用例名 `save_input_partial_update_keeps_enabled_and_weight` 只提两个字段，实际还断言了 `category` | 谁删掉 `category` 那条断言，名字不会提醒他少了什么 |
| **F10** | Nit | `commands/material.rs` 的文件头注释说「本文件同时承担两件事」，现在多了第三件（进程级采集位注册表） | 后来者会以为 `RUNNING_COLLECTS` 是别处的全局状态 |

#### F1 —— 守卫的接线：抽成能单测驱动的函数

**为什么要抽**：`collect_materials` 命令要 `AppHandle`，单测驱动不了——
于是「守卫活到后台任务结束」这段**接线**零覆盖。

**关键设计：把守卫做成 `_slot` 参数，而不是局部变量。**

```rust
/// 跑一次采集任务，**并把采集位守卫持有到任务结束**。
///
/// **为什么要单独抽一层**：`collect_materials` 命令要 `AppHandle`，
/// 单测驱动不了——于是「守卫活到后台任务结束」这条**零覆盖**：
/// 守卫要是被提前释放，287 条测试照样全绿，而守卫已经**静默失效**了。
///
/// **`_slot` 是参数、不是局部变量**：参数在函数返回前一定活着
/// （带 `Drop` 的参数在函数结束时析构，不会被提前释放），
/// 于是「持有」这件事由**签名**保证，而不是靠某一行代码记得别 drop。
/// 写成局部变量的话，一行 `drop(slot);` 就能把它提前释放。
///
/// **注意 `let _ = slot;` 并不会提前释放**：`_` 不绑定任何东西，
/// 而 Rust 对**占位表达式**（place expression）的 `let _ = x;`
/// **不移动也不析构** `x`——它仍然活到作用域结束。
/// 真正能提前释放的是显式的 `drop(slot);`。
async fn run_collect_guarded(
    _slot: CollectSlot,
    pool: DbPool,
    task_id: i64,
    job: impl std::future::Future<Output = ()> + Send + 'static,
    sink: ProgressSink,
) {
    run_guarded(pool, task_id, job, sink).await;
}
```

`collect_materials` 里那段 `tauri::async_runtime::spawn(async move { … })` 改成：

```rust
    tauri::async_runtime::spawn(async move {
        // 后台任务的**主体**放在 `run_collect_job` 里——它不依赖 Tauri，
        // 所以能被单测直接驱动（这里只把 `AppHandle::emit` 适配成 sink）。
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            let _ = emit_app.emit(PROGRESS_EVENT, p);
        });
        // 同一个出口克隆一份给守卫用：`ProgressSink` 是 `Arc`，
        // 克隆的是指针，两边发的是同一条通道。
        let panic_sink = sink.clone();
        let guard_pool = work_pool.clone();
        // **`slot` 传进去，由 `run_collect_guarded` 持有到任务结束**
        // （含 panic 时的栈展开）。
        run_collect_guarded(
            slot,
            guard_pool,
            task_id,
            run_collect_job(work_pool, ip_id, task_id, sink),
            panic_sink,
        )
        .await;
    });
```

对应的用例（**F1 的核心**）：

```rust
    /// **采集位必须活到后台任务结束**——
    /// 任务还在跑的时候，同一个人设不能开始第二次采集。
    ///
    /// 这条守的是「守卫有没有被搬进后台任务」这段**接线**：
    /// 命令 `collect_materials` 要 `AppHandle`，单测驱动不了，
    /// 所以这段接线由 `run_collect_guarded` 承担、由本条用例直接驱动。
    ///
    /// **为什么不能只用一个永不结束的 job**：还得保证后台任务**真的被 poll 过**
    /// ——否则「守卫提前释放」这个变异可能还没来得及发生，断言就绿了（假绿）。
    /// 所以这里用一个 `Notify` 等到任务体真的启动，再断言。
    #[tokio::test]
    async fn the_collect_slot_is_held_until_the_background_job_finishes() {
        let slot = acquire_collect_slot(9005).expect("占用");
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let sink: ProgressSink = Arc::new(|_| {});

        // 任务体启动的信号 + 让任务体一直等下去的信号。
        let started = Arc::new(tokio::sync::Notify::new());
        let started2 = started.clone();
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel::<()>();

        let handle = tokio::spawn(run_collect_guarded(
            slot,
            pool.clone(),
            task.id,
            async move {
                started2.notify_one();
                let _ = finish_rx.await;
            },
            sink,
        ));

        // **必须等到任务体真的跑起来**：否则「提前释放」还没发生，断言会假绿。
        tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
            .await
            .expect("后台任务应在 5 秒内启动");

        assert!(
            acquire_collect_slot(9005).is_err(),
            "后台任务还在跑时，同一个人设不该能开始第二次采集"
        );

        // 让任务结束 → 守卫随函数结束被释放 → 能再占。
        let _ = finish_tx.send(());
        handle.await.expect("后台任务应正常结束");
        assert!(
            acquire_collect_slot(9005).is_ok(),
            "后台任务结束后，采集位必须被释放"
        );
    }
```

#### F2 —— 新建分支的字段必须有断言

在 `save_input_creates_with_defaults` 里补上 `name` / `url` / `category` 的断言，
**再加一条独立用例**（专门守 `category`）：

```rust
    /// **新建时填的分类必须落库**。
    ///
    /// 创建分支的 `category` 走的是 `input.category.clone().flatten()`
    /// ——这一句**曾经**没有任何断言守着：
    /// 把它改成 `None`（分类一律不落库），287 条测试照样全绿。
    /// 用户新建源时填的分类会**悄悄丢掉**，列表页显示空分类。
    #[test]
    fn save_input_creates_with_the_given_category() {
        let (_dir, pool) = temp_pool();
        let input = SourceConfigInput {
            id: Some(0),
            name: Some("源".into()),
            url: Some("https://a.com/rss".into()),
            category: Some(Some("干货".into())),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("新建");
        assert_eq!(
            got.category.as_deref(),
            Some("干货"),
            "新建时填的分类必须落库"
        );
        // **再查一次库**：返回值可能来自内存里的实体，得确认真的落库了。
        let rows = list(&pool).expect("列出");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].category.as_deref(), Some("干货"));
    }
```

#### F3 —— 更新分支的读-改-写放进同一个事务

**为什么要修**：读与写如果分成两条连接，中间有一个窗口——
别人在这期间改了同一行，我们会把他的改动**用旧值覆盖回去**（丢更新）。
最典型的后果：用户刚停用的源，被另一个并发的部分更新「复活」——
那正是 I-1 要根治的东西，不能从另一扇门回来。

**做法**：`save_input` 的更新分支开一个 **`IMMEDIATE`** 事务
（一上来就拿写锁，避免「先读快照、后升级写锁」撞上别的写者时冒出
`SQLITE_BUSY_SNAPSHOT`——那种错误 `busy_timeout` 等不来）。

为此，`write_source` 要拆成「收连接」与「自己取连接」两半：

```rust
/// 落库那一步：把一份**已经凑齐**的实体写进去（**复用传入的连接**）。
///
/// **私有**：`save`（全量）与 `save_input`（部分更新）共用它——
/// 两者的差别只在「怎么把字段凑齐」，落库这一步是同一件事。
///
/// **为什么要收连接而不是自己取**：部分更新路径的「读-改-写」必须
/// 在**同一个事务**里，所以落库这一步得能用调用方给的那条连接。
fn write_source_on(conn: &rusqlite::Connection, src: &SourceConfig) -> Result<SourceConfig, String> {
    // （原来 `write_source` 的函数体，**去掉** `let conn = conn(pool)?;` 那一行）
}

/// 落库那一步（自己取连接）。
fn write_source(pool: &DbPool, src: &SourceConfig) -> Result<SourceConfig, String> {
    let conn = conn(pool)?;
    write_source_on(&conn, src)
}
```

`get_with` 的签名从 `&DbConn` 改成 `&rusqlite::Connection`
（`PooledConnection` 与 `Transaction` 都能**解引用**成它，
`&PooledConnection` → `&Connection` 的解引用自动转换照常生效，
现有调用点不用改）：

```rust
fn get_with(conn: &rusqlite::Connection, id: i64) -> Result<SourceConfig, String> {
```

`save_input` 改成（**新建分支先返回，更新分支走事务**）：

```rust
pub fn save_input(pool: &DbPool, input: &SourceConfigInput) -> Result<SourceConfig, String> {
    let id = input
        .id
        .ok_or_else(|| "缺少采集源 id，无法确定是新建还是更新".to_string())?;
    if id < 0 {
        return Err("采集源 id 非法".to_string());
    }
    if id == 0 {
        // 新建：缺的字段才用默认值。
        let src = SourceConfig {
            id: 0,
            kind: input.kind.clone().unwrap_or_else(|| KIND_RSS.to_string()),
            name: input.name.clone().unwrap_or_default(),
            url: input.url.clone().unwrap_or_default(),
            category: input.category.clone().flatten(),
            weight: input.weight.unwrap_or(1.0),
            enabled: input.enabled.unwrap_or(true),
            created_at: None,
        };
        // **校验照旧**：合并出来的实体也要过 `validate`——
        // 「名字为空」「权重是 NaN」不能因为走的是部分更新路径就被放过去。
        validate(&src)?;
        return write_source(pool, &src);
    }

    // **更新：读-改-写放在同一个事务里**——
    // 读与写分成两条连接时，中间有一个窗口：
    // 别人在这期间改了同一行，我们会把他的改动**用旧值覆盖回去**（丢更新）。
    //
    // **用 IMMEDIATE**：一上来就拿写锁，避免「先读快照、后升级写锁」
    // 撞上别的写者时冒出 `SQLITE_BUSY_SNAPSHOT`（那种错误 `busy_timeout` 等不来）。
    let mut c = conn(pool)?;
    let tx = c
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("更新采集源失败: {}", brief_db_error(&e)))?;
    // 先把库里那一行读出来，**缺的字段沿用旧值**。
    let current = match get_with(&tx, id) {
        Ok(cur) => cur,
        Err(msg) if msg.contains("不存在") => {
            return Err("采集源不存在，可能已被删除".to_string());
        }
        Err(msg) => return Err(msg),
    };
    let src = SourceConfig {
        id,
        kind: input.kind.clone().unwrap_or(current.kind),
        name: input.name.clone().unwrap_or(current.name),
        url: input.url.clone().unwrap_or(current.url),
        // `category` 是两层：外层 `None` = 没传（沿用旧值），
        // `Some(None)` = 显式清空，`Some(Some(v))` = 设成 v。
        category: match &input.category {
            Some(v) => v.clone(),
            None => current.category,
        },
        weight: input.weight.unwrap_or(current.weight),
        enabled: input.enabled.unwrap_or(current.enabled),
        created_at: current.created_at,
    };
    validate(&src)?;
    let saved = write_source_on(&tx, &src)?;
    tx.commit()
        .map_err(|e| format!("更新采集源失败: {}", brief_db_error(&e)))?;
    Ok(saved)
}
```

#### F4 / F5 / F6 / F7 / F8 / F9 / F10

- **F4**：`save_input_without_id_is_refused_in_chinese` 里把
  `assert!(err.contains("id"), …)` 改成 `assert!(err.contains("缺少采集源 id"), …)`
  （仓库惯例是断言**中文子串**）。
- **F5**：`models.rs` 里 `SourceConfigInput` 的文档注释，把
  「它上面有容器级 `#[serde(default)]`」改成**过去时**（「它**以前**上面有……」），
  并补一句「`SourceConfig` 现在已经摘掉了 `Deserialize` 与那个容器级 `default`」——
  这段说明留着，是为了记住「为什么不能回退到那条路上」。
- **F6**：`acquire_collect_slot` 与 `CollectSlot::drop` **两条路径统一**：
  都用 `running_collects().lock().unwrap_or_else(|e| e.into_inner())`——
  **毒化当作可恢复**。理由：临界区里只有 `HashSet::insert/remove`，
  它们不会 panic、也不会把集合弄坏。原来的写法是「一条报错、一条静默不释放」，
  后者会让那个人的采集位**永久泄漏**。
  （于是「采集状态锁已损坏，无法继续采集」这句文案不再出现。）
- **F7**：加一条 `save_input_rejects_a_negative_id`（负 id 报错 + 库里不许多出一条）。
- **F8**：`SourceConfigInput` 的 derive **去掉 `Serialize`**
  （`#[derive(Debug, Clone, Default, Deserialize, PartialEq)]`），
  并在文档注释里说明为什么没有它（`category` 是两层 `Option`，
  序列化成 JSON 时「没传」与「显式 null」分不清，
  一次 JSON 往返就把「没传分类」变成「清空分类」）。
- **F9**：把 `save_input_partial_update_keeps_enabled_and_weight`
  改名成 `save_input_partial_update_keeps_enabled_weight_and_category`。
- **F10**：`commands/material.rs` 的文件头注释改成「本文件同时承担**三件事**」，
  补上「进程级的采集位注册表（`RUNNING_COLLECTS` / `CollectSlot`）」。

#### Step 13 的验证

```bash
cargo test --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

Expected: 全绿，**300 条**（297 + F1 一条 + F2 一条 + F7 一条）。

**变异验证**（必须做，做完还原）：

| 变异 | 期望变红的用例 |
|---|---|
| 把 `run_collect_guarded` 的参数 `_slot: CollectSlot` 改成 `_slot: Option<CollectSlot>` 且函数体里 `drop(slot);`（提前释放） | `the_collect_slot_is_held_until_the_background_job_finishes` |
| 把 `run_collect_guarded` 的 `_slot` 参数整个删掉（守卫一进门就没了） | 同上 |
| 把新建分支的 `category: input.category.clone().flatten()` 改成 `None` | `save_input_creates_with_the_given_category` |
| 把 `save_input` 更新分支的 `get_with(&tx, id)` 改成读**事务外**的连接（丢更新） | 难写用例——**至少确认代码里读与写在同一个 `tx` 上**（人工核对即可） |
| 把 `CollectSlot::drop` 里的 `set.remove(&self.0)` 删掉 | `the_collect_slot_is_released_when_the_guard_is_dropped` |
| 把 `save_input` 的 `if id < 0 { … }` 删掉 | `save_input_rejects_a_negative_id` |

> **一条容易踩的坑**：`let _ = slot;` **不会**提前释放 `slot`。
> `_` 不绑定任何东西，而 Rust 对**占位表达式**的 `let _ = x;`
> **既不移动也不析构** `x`——它仍然活到作用域结束。
> （实测：edition 2015 / 2021 / 2024，普通 `fn`、`async fn`、
> `async move` 闭包四种形态下，`Drop` 都发生在作用域结束处。）
> 真正能提前释放的是显式的 `drop(slot);`。
> 写变异表时**别把 `let _ = x;` 当成「提前释放」**——那是个等价变异，
> 用它验证会得到「变异杀不掉」的**假结论**。

#### Step 13 的提交

```bash
git add src-tauri/src/models.rs src-tauri/src/domain/source_config.rs src-tauri/src/commands/material.rs
git commit -m "fix(app): 守卫接线可测，采集源读改写放进事务"
```

### Step 14: 代码质量复审的第二轮修复 —— 更新路径的持久化断言 + 三处注释纠错

**复审结论**：F1–F10 **全部修好**且被变异验证过（F1 的接线覆盖是真的了——
`drop(_slot)` 与「删掉 `_slot` 参数」两个变异都能杀掉那条用例；
删掉 `started.notified()` 等待会**假绿**，证明那条等待是承重的）。

但复审又挖出**一条 Important + 一条 Minor + 两条 Nit**，本步修掉。

#### 本轮要修的四条

| 编号 | 严重度 | 问题 | 后果 |
|---|---|---|---|
| **F11** | Important | 更新路径**没有任何「真的落库了」的断言**：F3 把「提交后读」换成了「提交前读」，返回值不再能证明持久化 | 把 `tx.commit()` 换成 `drop(tx)`（回滚）→ **290 条测试全绿**，而用户点「保存」看到新名字、库里还是旧值，刷新一下改动就没了 |
| **F12** | Minor | `run_collect_guarded` 的文档注释里写着一**错误的 Rust 事实**（「`let _ = slot;` 一进门就释放」） | 把一条错的析构规则写进仓库记忆；后来者据此会把刚补上的接线覆盖合回去，或据此写出**真正危险**的 `drop(...)` |
| **F13** | Nit | 锁中毒被**静默**吞掉，没有任何日志 | 将来临界区若真出现 panic，守卫会在**零痕迹**的情况下带着一个可能不一致的集合继续跑 |
| **F14** | Nit | `save_input` 的文档注释仍说「落库走 `write_source`」，更新路径其实走的是 `write_source_on(&tx, ..)` | 措辞与代码不符，读代码的人会找错地方 |

> **F11 的根因要记清楚**：F3 之前，`write_source` 的收尾 `get_with` 跑在
> autocommit 下，读到的是**已提交**的行；F3 之后 `write_source_on(&tx, …)`
> 的收尾读在**事务内**，读到的是**未提交**的行——
> 于是「返回值对」**不再等于**「库里对」。
> F3 是对的（它修的是丢更新），但它顺手**拆掉了一个隐式的持久化断言**。

#### F11: 补一条「二次查库」的断言

在 `src-tauri/src/domain/source_config.rs` 的 `mod tests` 里加：

```rust
    /// **更新必须真的落库**——返回值不算数。
    ///
    /// **守的是哪一步**：`save_input` 的更新路径在事务里写完就 `tx.commit()`。
    /// 而返回值里的字段是**事务内**读出来的（还没提交就读到了自己写的），
    /// 所以「返回值对」**证明不了**「库里对」。
    ///
    /// **失败场景**：哪天有人把 `tx.commit()` 换成 `drop(tx)`（回滚），
    /// 用户点「保存」看到新名字、弹出成功提示，**库里还是旧值**——
    /// 刷新一下改动就没了，而**一条测试都不会红**。
    #[test]
    fn save_input_update_is_persisted_to_the_database() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存");
        let old_name = saved.name.clone();

        let input = SourceConfigInput {
            id: Some(saved.id),
            name: Some("新名字".into()),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("更新");
        assert_eq!(got.name, "新名字", "返回值应是新名字");

        // **二次查库**：用 `get` 从库里读，而不是看返回值。
        // `get` 自己从连接池取一条连接，读到的是**已提交**的数据。
        let row = get(&pool, saved.id).expect("更新后应仍能查到这一行");
        assert_eq!(row.name, "新名字", "库里必须真的是新名字");
        assert_ne!(row.name, old_name, "这条断言要能区分「新」与「旧」");
    }
```

> **为什么用 `get(&pool, id)` 而不是 `list(&pool)`**：`get` 走的是**另一条连接**
> （自己从连接池取），读到的必然是**已提交**的数据；
> 用同一条事务内的连接读就又回到「读到自己没提交的写」了。
>
> `get` 在库里没有这一行时返回 `Err`（「采集源不存在」），所以
> `.expect("更新后应仍能查到这一行")` 本身也是一条断言。

#### F12: 改掉 `run_collect_guarded` 的错误注释

把 `src-tauri/src/commands/material.rs` 里 `run_collect_guarded` 的**整段**
文档注释换成：

```rust
/// 跑一次采集任务，**并把采集位守卫持有到任务结束**。
///
/// **为什么要单独抽一层**：`collect_materials` 命令要 `AppHandle`，
/// 单测驱动不了——于是「守卫活到后台任务结束」这条**零覆盖**：
/// 守卫只要没被交进后台任务，`drop` 会在**函数一进门**就把它释放掉，
/// 而**全部单测照样全绿**，守卫已经**静默失效**了。
///
/// **`_slot` 是参数、不是局部变量**：所有权在**签名里交接**，
/// 读代码时一眼看得见「这个守卫被交出去了」；
/// 写成局部变量（`let _slot = slot;`）时，一行「顺手清理」
/// 就能把它提前释放——而 `let _slot = slot;` 在读者眼里极像一句废话。
///
/// **注意**：参数**也一样能被显式 `drop`**——
/// 签名交接所有权是**降低误写概率**，**不是**语法保证。
/// 真正兜住这条的是那条用例（把 `drop(_slot)` 提前释放，用例会红）。
```

> **不要再写「287 条测试」这种具体数字**——数字会过期（本切片已经改了
> 三轮条数）。写「全部单测照样全绿」即可。
>
> **也不要再写「`let _ = slot;` 一进门就释放」**——那是**假的**：
> Rust 对**占位表达式**的 `let _ = x;` **既不移动也不析构** `x`，
> 它仍然活到作用域结束。真正能提前释放的是**显式的** `drop(x);`。

#### F13: 锁中毒记一条日志

`src-tauri/src/commands/material.rs` 里 `CollectSlot::drop` 与
`acquire_collect_slot` **两处**的
`running_collects().lock().unwrap_or_else(|e| e.into_inner())`
**都**换成：

```rust
    let mut set = match running_collects().lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            // 锁中毒：把锁拿回来继续用（临界区里只做集合增删，不会写坏），
            // 但**要留痕**——否则将来真出事时，这里是零痕迹的。
            tracing::warn!("采集状态锁中毒，已取回锁继续使用");
            poisoned.into_inner()
        }
    };
```

> `tracing` 在 `commands/material.rs` 里**已经在用**了（`tracing::error!`）。
> `tracing::warn!` 是同一个 crate 的宏，**不需要**改 `Cargo.toml`。

#### F14: 改准 `save_input` 的文档注释

把 `src-tauri/src/domain/source_config.rs` 里 `save_input` 文档注释中的这一段：

```
/// **落库走 `write_source`**（不是 `save`）——`save` 与 `save_input`
/// 的差别只在「怎么把字段凑齐」，凑齐之后都写同一份实体。
/// 若这里调 `save`、而 `save` 又转调 `save_input`，就成了**互相递归**。
```

换成：

```
/// **落库走 `write_source`（新建）/ `write_source_on`（更新）**——
/// `save`（全量）与 `save_input`（部分更新）最终都落进 `write_source_on`，
/// 差别只在「怎么把字段凑齐」。
/// 若这里调 `save`、而 `save` 又转调 `save_input`，就成了**互相递归**。
///
/// **更新的读-改-写在同一个事务里**（`IMMEDIATE`）：
/// 分成两条连接时，中间有一个窗口——别人在这期间改了同一行，
/// 我们会把他的改动**用旧值覆盖回去**（丢更新）。
```

#### Step 14 的验证

```bash
cargo test --manifest-path src-tauri/Cargo.toml --all-targets
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

Expected: 全绿，**301 条**（300 + F11 一条）。

**变异验证**（必须做，做完还原）：

| 变异 | 期望变红的用例 |
|---|---|
| 把更新路径的 `tx.commit()` 换成 `drop(tx)`（**回滚**） | `save_input_update_is_persisted_to_the_database` |
| 把 `run_collect_guarded` 里的 `_slot` 改成入口处 `drop(_slot)`（提前释放） | `the_collect_slot_is_held_until_the_background_job_finishes` |

> **第一个变异是本轮的核心**：它是上一轮**漏网**的那条——
> 上轮所有变异都杀不死它，说明「更新路径的持久化」当时**零覆盖**。

**一条已知杀不掉的变异**（**记录在案，不必修**）：

| 变异 | 结论 |
|---|---|
| 把更新分支的 `get_with(&tx, id)` 改成读**事务外**的连接 | **杀不掉**：丢更新需要「读与写之间夹进一个并发写者」，而 `IMMEDIATE` 事务一上来就拿了写锁，单线程测试里**无法确定性复现**。代码里读与写**确实在同一个 `tx` 上**（人工核对即可） |

#### Step 14 的提交

```bash
git add src-tauri/src/domain/source_config.rs src-tauri/src/commands/material.rs
git commit -m "fix(app): 更新路径补持久化断言，纠正采集守卫注释"
```

---

## Task 10: 前端类型 + API 封装

**Files:**
- Modify: `src/types/models.ts`
- Create: `src/api/material.ts`
- Create: `src/api/events.ts`
- Modify: `src/api/client.ts`（`withToast` 的错误文案）
- Modify: `src/api/__tests__/client.test.ts`（加一条用例）

- [ ] **Step 1: 改 `src/types/models.ts`**

把 `Material` 接口改成：

```ts
/** 素材分类。取值来自后端 `domain::classify` 的五个桶。 */
export const MATERIAL_CATEGORIES = [
  '热点选题',
  '干货素材',
  '用户痛点',
  '争议话题',
  '避雷内容',
] as const

export type MaterialCategory = (typeof MATERIAL_CATEGORIES)[number]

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
  /** `null` = **未打分**（手动录入），不是 0 分。 */
  hotScore: number | null
  usedCount: number
  fingerprint: string | null
  /** 原文发布时间。热度分按它衰减，不是入库时间。 */
  publishedAt: string | null
  createdAt: string | null
}
```

在文件末尾追加：

```ts
/**
 * 一次采集的结果汇总（后端 `models::CollectReport`）。
 *
 * **目前没有任何命令返回它**：后端把采集结果压成一句**中文**写进
 * `task_run.message`（`commands::material::summarize`），
 * `collect_materials` 只回 `TaskRun`（此刻 `message` 还是 `null`）。
 * 所以前端**拿不到**这八个字段——
 * 别去 `listTaskRuns()` 的中文里正则抠数字，文案一改就显示错数。
 *
 * 它留在 `types/models.ts` 只是为了**与 Rust 侧一一对应**（后端加字段时这里要跟）。
 */
export interface CollectReport {
  sources: number
  fetched: number
  inserted: number
  updated: number
  skipped: number
  /** 被单源条数上限砍掉的条目数。 */
  truncated: number
  /**
   * **出错的源**数量（不含系统级错误）。
   *
   * 与后端采集器的收尾文案同源同口径——用户会同时看到两条文案，
   * 数字必须对得上。
   */
  failedSources: number
  errors: string[]
}

/** 任务进度事件（后端 `models::Progress`）。 */
export interface Progress {
  job: string
  /**
   * 任务记录 id（`task_run.id`）。
   *
   * 用来区分并发跑的两条采集流——同一个 `job` 可能对应多个任务。
   */
  taskId: number
  pct: number
  msg: string
  /** 最后一条进度。`done = false` 的事件后面可能还有。 */
  done: boolean
}

/**
 * 采集源的**输入形状**（发给后端的）。
 *
 * **与 `SourceConfig` 的区别**：`SourceConfig` 是「现在是什么样」——
 * 每个字段都有值，还带着服务端自己填的 `createdAt`。
 * 这个是「要改什么」——**字段可以不传**，不传 = **不改它**。
 *
 * **为什么不能直接发 `SourceConfig`**：那样缺字段会被后端补成默认值，
 * 用户刚停用的源（`enabled = false`）会**默默变回启用**——
 * 那是静默的数据损坏（Task 9i 修的就是它）。
 *
 * `id` **必填**：`0` 表示新建。后端分不清「没传 id」是新建还是更新，
 * 所以没传会直接报中文错。
 */
export interface SourceConfigInput {
  /** `0` = 新建，`> 0` = 更新那一条。**新建也必须传 0**。 */
  id: number
  /**
   * 这五个字段**不许传 `null`**。
   *
   * 后端这五个是**单层** `Option<T>`：serde 看到 `null` 直接给 `None`，
   * 与「不传这个键」**完全同义**（都是「不改它」）。
   * 于是「把名称清空」写成 `name: null` 会**静默不生效**——
   * 后端返回成功、界面提示成功，列表里的名字却纹丝不动。
   *
   * 要清空名称请传 `''`：后端会校验并给出**中文**错误
   * （「采集源名称不能为空」），失败得**看得见**。
   */
  kind?: string
  name?: string
  url?: string
  /**
   * `null` = **显式清空分类**；**不传这个键** = 不动它。
   *
   * **只有这一个字段是双层 `Option<Option<String>>`**，
   * 后端才分得开「没传」与「传了 null」——两者意图相反。
   * 别用 `category: undefined` 糊弄——
   * `undefined` 的键在 `JSON.stringify` 里会被丢掉，等于「不传」。
   */
  category?: string | null
  weight?: number
  enabled?: boolean
}
```

- [ ] **Step 2: 建 `src/api/events.ts`**

```ts
import { listen } from '@tauri-apps/api/event'
import type { UnlistenFn } from '@tauri-apps/api/event'

/**
 * 订阅后端事件。
 *
 * **为什么要包一层**：测试里要能替换事件源。
 * 直接在 store 里 `import { listen } from '@tauri-apps/api/event'`，
 * 测试就得去 mock 整个 Tauri 包；包一层之后 mock 自己的一行就行。
 *
 * **订阅失败不许把英文原文抛出去**：框架产的异常是英文，
 * 直接冒到界面上就是英文。这里换成一句**纯中文**抛出去，
 * 原始异常只进控制台；调用方用 `withToast` 包一层就能弹中文提示。
 */
export async function onEvent<T>(name: string, handler: (payload: T) => void): Promise<UnlistenFn> {
  try {
    return await listen<T>(name, (e) => handler(e.payload))
  } catch (e) {
    console.error(`[事件订阅] ${name} 订阅失败`, e)
    throw new Error('无法订阅事件')
  }
}
```

- [ ] **Step 3: 建 `src/api/material.ts`**

```ts
import { invokeApi } from './client'
import type {
  Material,
  Progress,
  SourceConfig,
  SourceConfigInput,
  TaskRun,
} from '../types/models'

/** 进度事件名。与后端 `commands::material::PROGRESS_EVENT` 一致。 */
export const PROGRESS_EVENT = 'task://progress'

/**
 * 列出素材。
 *
 * **参数名是 camelCase**：后端 Rust 侧写的是 `ip_id`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`，
 * 所以这里必须传 `ipId`——传 `ip_id` 会得到 "missing required key"。
 *
 * 可选参数传 `null` 而不是省略：`Option<T>` 缺失时后端给 `None`，
 * 两种写法等价，传 `null` 更直白。
 */
export const listMaterials = (
  ipId: number,
  category?: string | null,
  limit?: number | null,
) => invokeApi<Material[]>('list_materials', { ipId, category: category ?? null, limit: limit ?? null })

/** 手动录入一条素材。 */
export const addMaterial = (payload: {
  ipId: number
  title: string
  content?: string | null
  url?: string | null
  category?: string | null
}) =>
  invokeApi<Material>('add_material', {
    ipId: payload.ipId,
    title: payload.title,
    content: payload.content ?? null,
    url: payload.url ?? null,
    category: payload.category ?? null,
  })

/** 触发采集。**立刻返回**任务记录，实际抓取在后台跑。 */
export const collectMaterials = (ipId: number) => invokeApi<TaskRun>('collect_materials', { ipId })

export const listSources = () => invokeApi<SourceConfig[]>('list_sources')

/**
 * 新建或更新采集源。
 *
 * **收的是 `SourceConfigInput`（不是 `SourceConfig`）**：
 * 后端的输入类型字段全是可选的，**没传 = 不改它**。
 * 若直接发 `SourceConfig`，缺字段会被后端补成默认值——
 * 用户刚停用的源会**默默变回启用**（静默的数据损坏）。
 */
export const saveSource = (source: SourceConfigInput) =>
  invokeApi<SourceConfig>('save_source', { source })

/**
 * 删除采集源。
 *
 * **Rust 侧返回 `()`，序列化成 JSON 就是 `null`**——直接透传的话，
 * 调用方拿到的是 `null`，跟 `withToast` 的「失败也返回 `null`」撞在一起，
 * 分不清「删成功了」和「删失败了」。这里包一层：成功返回 `true`，
 * 失败由 `invoke` 抛异常，交给 `withToast` 处理。
 */
export const deleteSource = async (id: number): Promise<boolean> => {
  await invokeApi<null>('delete_source', { id })
  return true
}

export const listTaskRuns = (limit?: number | null) =>
  invokeApi<TaskRun[]>('list_task_runs', { limit: limit ?? null })

/**
 * **只重导出 `Progress`**：`CollectReport` **不重导出**——
 * 目前没有任何命令返回它（采集结果只落在 `task_run.message` 这一句中文里），
 * 在这一层导出它会让人以为「API 能拿到结构化的采集统计」。
 * 它留在 `types/models.ts` 当后端镜像即可。
 */
export type { Progress }
```

- [ ] **Step 4: 收紧 `withToast` 的错误文案**

`src/api/client.ts` 现在是 `messageApi().error(\`${label}失败：${String(e)}\`)`——
**原文一字不改**弹给用户。后端的业务错误已经是中文，但 Tauri 框架自己产生的错误
（`invalid args \`source\` for command \`save_source\`: invalid type: string "x", expected i64`）
是英文，会直接糊在用户脸上。

改 `src/api/client.ts`：

```ts
/**
 * 错误文案里有没有中文。
 *
 * 后端 `domain/**` 与 `commands/**` 给用户的都是中文，
 * Tauri 框架自己产生的错误（参数键不对、命令找不到）是英文。
 */
function hasChinese(s: string): boolean {
  return /[一-龥]/.test(s)
}

/**
 * 统一的 invoke 包装：成功返回结果，失败弹一次中文提示并返回 null。
 * 错误处理只写这一处，页面层不再重复 try/catch。
 *
 * **英文原文只进控制台**：界面上要么显示后端给的中文原因，
 * 要么给一句兜底的中文，绝不把英文原文弹给用户。
 *
 * **冒号用半角「: 」**：这是**错误文案**（「动作: 原因」），
 * 与后端文案口径一致——同屏上不会半角全角混用（M10）。
 */
export async function withToast<T>(p: Promise<T>, label: string): Promise<T | null> {
  try {
    return await p
  } catch (e) {
    // `Error` 只取 `message`：`String(e)` 会带上 `Error: ` 前缀，
    // 那是英文，会混进中文提示里。
    const raw = e instanceof Error ? e.message : String(e)
    console.error(`[${label}] 调用失败`, e)
    messageApi().error(`${label}失败: ${hasChinese(raw) ? raw : '未知原因'}`)
    return null
  }
}
```

在 `src/api/__tests__/client.test.ts` 里追加两条：

```ts
  it('英文错误不原样弹给用户', async () => {
    vi.mocked(invoke).mockRejectedValue('invalid args `source` for command `save_source`: invalid type: string "x", expected i64')
    const r = await withToast(invoke('x'), '保存采集源')
    expect(r).toBeNull()
    expect(errorMock).toHaveBeenCalledWith('保存采集源失败: 未知原因')
  })

  it('Error 对象只取 message，不把 "Error: " 前缀混进提示', async () => {
    vi.mocked(invoke).mockRejectedValue(new Error('无法订阅事件'))
    const r = await withToast(invoke('x'), '订阅采集进度')
    expect(r).toBeNull()
    expect(errorMock).toHaveBeenCalledWith('订阅采集进度失败: 无法订阅事件')
  })
```

> 已有那条「失败时弹出中文提示并返回 null」的用例**要改一处**——
> 它 mock 的错误是「连接失败」（含中文，原样显示），
> 但冒号从**全角**改成**半角**了，断言要跟着改：
> `'加载失败：连接失败'` → `'加载失败: 连接失败'`。

- [ ] **Step 5: 跑类型检查**

```bash
pnpm typecheck
```

Expected: 零错误

> 这一步会**报错**——`src/types/models.ts` 的 `Material.hotScore` 从 `number` 改成 `number | null` 之后，
> 现有引用它的地方会类型不匹配。本切片还没有页面在用素材（只有占位页），
> 若确实报错，说明有别处引用了它——按报错逐个修。
> `Materials.vue` 目前是占位页，**不引用** `Material`，所以理论上不会报错。

- [ ] **Step 6: 跑前端测试**

```bash
pnpm test
```

Expected: PASS（原有 4 个文件 15 条用例 + `client.test.ts` 新增 2 条 = 17 条）

- [ ] **Step 7: 提交**

```bash
git add src/types/models.ts src/api/material.ts src/api/events.ts src/api/client.ts src/api/__tests__/client.test.ts
git commit -m "feat(ui): 素材相关类型与 API 封装，英文错误不再直出用户"
```

### Step 8: 代码质量复审的修复轮

复审（规格符合性 ✅ 之后）提了 4 条，本步骤把它们改掉。**规格符合性的结论不变**——
这 4 条都是「规格没写清/实现与意图不符」，不是「多做少做」。

| # | 严重度 | 问题 | 失败场景 | 改法 |
|---|---|---|---|---|
| **Q1** | 中 | `SourceConfigInput` 的 `kind`/`name`/`url`/`weight`/`enabled` 允许传 `null` | 用户清空「名称」→ 页面按既有惯例发 `name: null` → 后端是**单层** `Option<String>`，serde 见 `null` 即 `None` = **没传** → **静默不改**；`save_source` 返回成功、store 返回 `true`、列表里名字纹丝不动，**没有任何报错**。而同一张表单清空「分类」→ `category: null` → 真的被清空了——两个字段的「清空」行为相反 | 这五个字段改成**不带 `\| null`**（`name?: string` 等）。清空名称请传 `''`，后端 `validate` 会给**中文**错误「采集源名称不能为空」，失败看得见。**只有 `category` 保留 `\| null`**（后端是双层 `Option<Option<String>>`，`null` 才是「显式清空」） |
| **Q2** | 中 | 订阅进度事件失败时，异常一路冒到 Vue 的 errorHandler，用户点「采集」**毫无反应**（没有提示、没有转圈、按钮像坏了），而且异常是英文 | `listen('task://progress')` 失败（事件名写错 / IPC 失败）→ store 的 `ensureListening()` reject → 页面 `@click` 没 await → Vue 默认只 console 一下 | **分两层修**：(a) `api/events.ts` 把订阅失败换成一句**纯中文**的 `Error` 再抛（原始英文只进控制台）；(b) **store 侧**（Task 11）用 `withToast` 包住订阅、失败就**不发起采集**——没有进度事件就不知道任务何时结束，转圈会永远转下去 |
| **Q3** | 中·建议 | `api/material.ts` 重导出了 `CollectReport`，但**没有任何命令返回它** | 后端把采集结果压成一句中文写进 `task_run.message`，`collect_materials` 只回 `TaskRun`。下一轮想显示「新增 12 条」的人会去 `listTaskRuns()` 的中文里**正则抠数字**——文案一改就显示错数 | `api/material.ts` 只重导出 `Progress`；`CollectReport` 留在 `types/models.ts` 当后端镜像，并**在注释里写明**「目前拿不到，别抠数字」 |
| **Q4** | 低 | 错误 toast 用**全角**「：」，而后端错误文案是**半角**「: 」——同屏两种冒号并存（M10） | 弹窗是「保存采集源失败：未知原因」，后端给的是「读取采集源失败: 数据库正忙」 | toast 前缀改**半角** `${label}失败: `；同步改 `client.test.ts` 的两条断言 |

> **Q2 的落点**：本任务（Task 10）改 `api/events.ts` 与 `api/client.ts`；
> store 侧那一半落在 **Task 11**——`ensureListening()` 改成返回 `Promise<boolean>`，
> `collect()` 用 `withToast` 包住它、订阅失败就**不发起采集**。
> Task 11 的规格已按此改好。

- [ ] **Step 9: 跑测试确认通过**

```bash
pnpm typecheck
pnpm test
```

Expected: typecheck 零错误；test **17 条**全绿（4 个文件）。

- [ ] **Step 10: 提交**

```bash
git add src/types/models.ts src/api/material.ts src/api/events.ts src/api/client.ts src/api/__tests__/client.test.ts
git commit -m "fix(ui): 采集源输入的 null 语义收紧，错误文案统一半角冒号"
```

---

## Task 11: `src/stores/material.ts`

**Files:**
- Create: `src/stores/material.ts`
- Create: `src/stores/__tests__/material.test.ts`

- [ ] **Step 1: 写 store**

创建 `src/stores/material.ts`：

```ts
import { defineStore } from 'pinia'
import { computed, onScopeDispose, ref } from 'vue'
import {
  addMaterial,
  collectMaterials,
  deleteSource,
  listMaterials,
  listSources,
  listTaskRuns,
  PROGRESS_EVENT,
  // **必须改名**：`saveSource` 若与下面 store 里的同名函数重名，
  // 函数声明会被提升到 setup 作用域、遮蔽掉模块作用域的 import，
  // 于是 `saveSource(source)` 调的是**自己** → 无限递归 → 栈溢出。
  // 而且这种递归是**静默**的：没有请求发出，界面只是「保存失败」。
  saveSource as saveSourceApi,
} from '../api/material'
import { onEvent } from '../api/events'
import { toastError, withToast } from '../api/client'
import type { Material, Progress, SourceConfig, SourceConfigInput, TaskRun } from '../types/models'

/**
 * `progressByTask` 保留的条目数上限。
 *
 * 跑完的条目会一直留着（见 `stopListening()`），长时间开着应用、
 * 采集了很多次的话，这张表不能无限涨。
 */
const PROGRESS_BY_TASK_MAX = 64

export const useMaterialStore = defineStore('material', () => {
  /** 素材列表 */
  const materials = ref<Material[]>([])
  /** 采集源列表 */
  const sources = ref<SourceConfig[]>([])
  /** 最近的任务记录 */
  const tasks = ref<TaskRun[]>([])
  /** 当前分类筛选（null = 不限） */
  const category = ref<string | null>(null)
  /**
   * **界面上正在看的人设 id。**
   *
   * 三个写者：`loadMaterials()`、`setCategory()`、以及 `clearMaterials()`
   * （没人被选中时清空「正在看的人设」）。**`collect()` 不写**。
   *
   * **为什么不能和「这次采集属于谁」混成一个量**：
   * 早先只有一个 `currentIpId`，`collect()` 也会写它。于是
   * 「在乙的页面上对甲发起采集」会把 `currentIpId` 改成 1；
   * 甲的任务结束时守卫 `ip === currentIpId` 成立 → 把**甲的素材**
   * 写进**乙的视图**——筛选条件是乙、内容是甲。
   * 「界面在看谁」与「这次采集属于谁」是两个量，必须分开。
   */
  const viewedIpId = ref<number | null>(null)
  /** 最近一条进度（不分任务）。界面上只显示一条。 */
  const progress = ref<Progress | null>(null)
  /**
   * 当前这条进度**属于哪个人设**。
   *
   * `progress` 只有一个槽位、不分人设：切到别的人设后，
   * 上一轮采集的进度条还留在屏幕上，与下面的列表对不上。
   * 记下归属，页面就能标出「这是别人的人设在采」。
   */
  const progressIpId = ref<number | null>(null)
  /** 每个任务的最近一条进度。 */
  const progressByTask = ref<Record<number, Progress>>({})
  /** 正在采集的任务 id。用户可以连点两次采集，所以是列表不是布尔。 */
  const runningTaskIds = ref<number[]>([])
  /** 已发起但还没拿到任务记录的采集次数。 */
  const pendingCollects = ref(0)
  /** 是否正在加载素材列表 */
  const loading = ref(false)

  /**
   * 是否正在采集。
   *
   * **不是**一个布尔量：用户可能同时跑两个采集任务，
   * 只要还有一个在跑就该是 true。
   */
  const collecting = computed(() => pendingCollects.value > 0 || runningTaskIds.value.length > 0)

  /** 进度事件的退订函数。 */
  let unlisten: (() => void) | null = null
  /** 正在进行的订阅动作。用来防止并发时重复订阅。 */
  let listening: Promise<boolean> | null = null
  /**
   * 订阅的「代」。
   *
   * `listen()` 是异步的：`ensureListening()` 发出订阅后、它 resolve 之前，
   * 调 `stopListening()` 是**退不掉的**——那一刻 `unlisten` 还是 `null`，
   * 退订被静默丢弃，随后订阅照样装上。
   *
   * 退订时把代 +1；在途的订阅 resolve 后发现自己过期，就**立刻退掉**
   * 并报告「没订上」。
   */
  let listenGeneration = 0
  /** 已经收到终态的任务 id。用来处理「终态先于 invoke 返回」的竞态。 */
  const finishedTaskIds = new Set<number>()
  /** `finishedTaskIds` 的上限：超过就把最早的那个丢掉，防止无限增长。 */
  const FINISHED_TASK_IDS_MAX = 64
  /** 任务 id → 那次采集属于哪个人设。终态到来时靠它决定刷哪份列表。 */
  const taskIpById = new Map<number, number>()
  /** 素材列表的请求序号：只有最后一次请求的响应才允许写入列表。 */
  let materialsSeq = 0

  /**
   * 退订进度监听。
   *
   * **退订 = 这些任务的终态我永远收不到**，所以必须**复位状态**：
   * 不清 `runningTaskIds` 的话，`collecting` 会永久为 true——
   * 用户看到的转圈永远不消失，而且没有任何报错。
   */
  function stopListening(): void {
    listenGeneration += 1
    runningTaskIds.value = []
    // **只复位「还没跑完」的进度**：跑完的那条是**汇总**
    // （处理几个源、抓到几条），留着它，用户切回页面还能看到结果。
    // 没跑完的那条是中间态（正在采集：XXX）——退订之后它的终态永远收不到，
    // 留着它，页面上的进度条会**永远转下去**，而且那轮的汇总永远看不到。
    if (progress.value && !progress.value.done) {
      progress.value = null
      progressIpId.value = null
    }
    // **`progressByTask` 与 `progress` 同一个口径**：也只清「还没跑完」的。
    // 跑完的那条是**结果**（处理几个源、抓到几条），留着它——
    // 不然同一件「跑完了」，两个口径给出两个说法。
    // 没跑完的那条是中间态（正在采集：XXX）——退订之后它的终态永远收不到，
    // 留着它，界面上会永远显示「正在采集：XXX」。
    const keptProgress: Record<number, Progress> = {}
    for (const [id, p] of Object.entries(progressByTask.value)) {
      if (p.done) keptProgress[Number(id)] = p
    }
    progressByTask.value = keptProgress
    // 退订 = 这些任务的终态我永远收不到 → 「任务→人设」的映射也全是孤儿。
    // 不清掉的话，每退订一次就多一批永远删不掉的条目。
    taskIpById.clear()
    if (unlisten) {
      unlisten()
      unlisten = null
    }
    listening = null
  }

  /**
   * store 被 `$dispose()` 时退订。
   *
   * **注意**：本应用的 pinia 从不被 dispose（`main.ts` 只 `app.use(createPinia())`，
   * 没有人调 `pinia.dispose()` 或 `$dispose()`），所以**组件卸载走不到这里**。
   * 页面卸载要靠页面侧 `onUnmounted(() => store.stopListening())`（下一轮做）。
   * 这里留着是给「store 真的被销毁」兜底。
   */
  onScopeDispose(stopListening)

  /** 处理一条进度事件。 */
  function onProgress(p: Progress): void {
    progress.value = p
    // **记下这条进度属于哪个人设**（任务→人设的映射在终态之前一直留着，
    // 终态那条事件才把它删掉）。拿不到就是「不知道」——
    // 终态先于 invoke 返回时就会这样。
    progressIpId.value = taskIpById.get(p.taskId) ?? null
    progressByTask.value = { ...progressByTask.value, [p.taskId]: p }
    // **只留最近的若干条**：跑完的条目会一直留着（见 `stopListening()`），
    // 长时间开着应用、采集了很多次的话，这张表不能无限涨。
    // **这里依赖「task id 单调递增」**：task id 来自 SQLite 自增，
    // 所以「id 最大的 64 条」≈「最近收到的 64 条」。
    // **代价**：一个**老任务迟到的**终态事件会被立刻裁掉——
    // 它的 id 太小，进来就掉出去了（那条汇总本来也是旧的，丢掉可接受）。
    const ids = Object.keys(progressByTask.value)
    if (ids.length > PROGRESS_BY_TASK_MAX) {
      const keep = new Set(ids.slice(-PROGRESS_BY_TASK_MAX))
      const kept: Record<number, Progress> = {}
      for (const [id, pr] of Object.entries(progressByTask.value)) {
        if (keep.has(id)) kept[Number(id)] = pr
      }
      progressByTask.value = kept
    }
    if (!p.done) return
    finishedTaskIds.add(p.taskId)
    // 这个集合只用来应对「终态先于 invoke 返回」那一种竞态，用完即可丢。
    // 应用长时间开着时它会一直涨，所以留个上限：超过就把最早的丢掉。
    while (finishedTaskIds.size > FINISHED_TASK_IDS_MAX) {
      const oldest = finishedTaskIds.values().next().value
      if (oldest === undefined) break
      finishedTaskIds.delete(oldest)
    }
    runningTaskIds.value = runningTaskIds.value.filter((id) => id !== p.taskId)
    void loadTasks()
    // **按这个任务自己的 ip 刷**，不是按「界面上正在看的人设」：
    // 后端按 ipId 加锁（`acquire_collect_slot`），所以「并发两条流」
    // 必然是**两个人设**。人设 A 的任务结束时，用户可能正在看人设 B——
    // 这时把 A 的素材写进列表，界面上就会出现「筛选条件是 B、内容是 A」。
    // 只有「结束的任务就是界面正在看的人设」时才刷新列表。
    const ip = taskIpById.get(p.taskId)
    taskIpById.delete(p.taskId)
    if (ip !== undefined && ip === viewedIpId.value) void loadMaterials(ip)
  }

  /**
   * **只订阅一次**，所有任务共用这一个监听器。
   *
   * 早先的写法是每次 collect 都先退订再订阅：用户连点两次采集时，
   * 第二次会把第一次的监听退掉——第一条流的 `done = true` 永远收不到，
   * 于是「正在采集」的转圈永远不消失。
   * 改成「一个监听器 + 按 `taskId` 路由」之后，两条流互不干扰。
   *
   * **返回是否订阅成功**；订阅失败时**抛异常**（原始英文异常只进控制台），
   * 由调用方用 `withToast` 弹一句**中文**提示。
   */
  async function ensureListening(): Promise<boolean> {
    if (unlisten) return true
    if (!listening) {
      const gen = listenGeneration
      listening = onEvent<Progress>(PROGRESS_EVENT, onProgress)
        .then((u) => {
          // 退订发生在订阅 resolve 之前 → 这次订阅作废，立刻退掉。
          // 返回 false：没有订阅就没有终态，采集必须放弃（否则转圈永远不消失）。
          if (gen !== listenGeneration) {
            u()
            return false
          }
          unlisten = u
          return true
        })
        .catch((e) => {
          // 订阅失败要能重试，不能把一个 rejected 的 promise 永久缓存住。
          listening = null
          throw e
        })
    }
    return await listening
  }

  /** 拉素材列表。 */
  async function loadMaterials(ipId: number): Promise<void> {
    // **换人设就换分类空间**：每个人设的分类是各自定义的，
    // 把甲的分类带到乙上，乙的列表会带着一个自己那边不存在的筛选条件
    // 去过滤（后端按 category 过滤 → 列表空掉，界面还显示着甲的分类）。
    if (viewedIpId.value !== ipId) {
      viewedIpId.value = ipId
      category.value = null
      // **换人设立刻清空列表**：列表里若还留着上一个人设的素材，
      // 而下拉已经切到新人设，界面上就是「筛选条件是乙、内容是甲」。
      // 清空要**趁在请求之前**：请求失败时列表不会更新，
      // 旧行会一直赖着——那正是本条要防的错位。
      materials.value = []
    }
    // **in-flight 保护**：快速切分类时两个请求都在飞，先发的可能后到。
    // 不看序号的话，列表会被**旧筛选条件**的结果覆盖——界面上
    // 筛选条件与列表内容对不上，而且没有任何报错。
    // （仓库里 `stores/ip.ts` 的 `selectSeq` 是同一类问题的先例。）
    const seq = ++materialsSeq
    loading.value = true
    try {
      const list = await withToast(
        listMaterials(ipId, category.value),
        '读取素材列表',
      )
      if (seq !== materialsSeq) return
      if (list) materials.value = list
    } finally {
      // 同理：只有最后一次请求结束时才把 loading 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === materialsSeq) loading.value = false
    }
  }

  /**
   * 清空素材列表，并把「正在看的人设」也置空。
   *
   * **什么时候用**：界面上**没有人设被选中**的时候（比如正在「新建」一个人设）。
   * 此时列表里若还留着上一个人设的行，界面上就是「没有任何筛选条件、
   * 内容却是别人的素材」——用户会以为那是自己的。
   *
   * **为什么连 `viewedIpId` 一起清**：它是「正在看的人设」。
   * 没人被选中时就没有人在看——留着它，上一个人设的采集任务结束时
   * 会把它的素材**重新灌回**这个空列表（`onProgress` 里靠它决定要不要刷新）。
   */
  function clearMaterials(): void {
    materials.value = []
    viewedIpId.value = null
    // **分类是每个人设各自的空间**：没人被选中时却留着上一个的分类，
    // 界面上筛选栏挂着「避雷内容」、列表却是空的——和 `loadMaterials()`
    // 「换人设就清分类」是同一个口径。
    category.value = null
    // **让在途的列表请求作废**：它回来时会通过 `seq` 检查，
    // 把行**写回这个刚清空的列表**——正是本轮要消灭的那个错位。
    materialsSeq += 1
    // 序号作废后，在途请求的 `finally` 不会再把 `loading` 收掉
    // → 转圈永远不停。所以这里要自己收掉。
    loading.value = false
  }

  /** 切换分类筛选并重新加载。 */
  async function setCategory(ipId: number, value: string | null): Promise<void> {
    const changed = category.value !== value
    // 先把「正在看的人设」对齐：否则 `loadMaterials` 会以为换了人设，
    // 把刚设好的分类又清掉。
    viewedIpId.value = ipId
    category.value = value
    // **换分类也清空列表**：筛选条件已经变了，列表里留着上一个
    // 筛选条件的行，界面上就是「筛选条件与内容对不上」。
    if (changed) materials.value = []
    await loadMaterials(ipId)
  }

  /** 手动录入一条素材。返回是否成功。 */
  async function add(
    ipId: number,
    payload: { title: string; content?: string | null; url?: string | null; category?: string | null },
  ): Promise<boolean> {
    const saved = await withToast(
      addMaterial({ ipId, ...payload }),
      '录入素材',
    )
    if (!saved) return false
    await loadMaterials(ipId)
    return true
  }

  /**
   * 触发采集。
   *
   * **监听不能在这里就退订**：命令立刻返回，真正的抓取还在后台跑，
   * 进度事件会在这之后陆续到达。此处退订 = 前端一个进度都收不到。
   * 正确的时机是收到 `done = true` 那一条——而那条事件属于**哪个任务**
   * 要靠 `taskId` 判断，所以监听是全局的、不是每次采集一份。
   *
   * **订阅失败就不采集**：没有进度事件就不知道任务什么时候结束，
   * 转圈会永远转下去——比「这次没采成」更糟。
   * `withToast` 会把英文的原始异常换成一句**中文**提示。
   */
  async function collect(ipId: number): Promise<void> {
    // **新一轮采集开始：把上一轮留下的进度清掉**。
    // 不清的话，第二次点「采集」之后、第一条新事件到达之前，
    // 进度条一直显示上一轮的 100% 成功态——看着像已经采完了。
    // **先把旧的那条存下来**：后端拒收这次采集时（同一个人设已经有采集在跑），
    // 上面这次采集压根没开始，用户看到的就该是**上一轮的汇总**，不是一片空白。
    //
    // **这里只清 `progress`、不清 `progressByTask`**：两者**粒度不同**——
    // `progress` 是界面上那**一个**槽位（不分任务），`progressByTask` 是
    // **每个任务各自**的表。每个任务的进度是**事实**（跑完了就该留着），
    // 而那一个槽位是「界面此刻显示哪一条」。
    const prevProgress = progress.value
    progress.value = null
    // **不改 `viewedIpId`**：「这次采集属于谁」和「界面在看谁」是两件事。
    // 记下「发起时的订阅代」：退订发生在下面 await 的期间时，
    // 我们就再也收不到这个任务的终态了，那时不能再把它算成「正在采集」。
    const gen = listenGeneration
    const subscribed = await withToast(ensureListening(), '订阅采集进度')
    if (!subscribed) {
      // **订阅作废 ≠ 订阅失败**：
      // - 订阅失败是真正的故障，`withToast` 已经弹过一句中文；
      // - 订阅作废是「页面在订阅 resolve 之前就离开了」。
      // 两者都用 false/null 表示，调用方分不清，所以这里补一句中文。
      if (gen !== listenGeneration) {
        // **页面已经走了**：状态由 `stopListening()` 复位，这里不用管。
        toastError('本次采集已取消: 页面已离开')
      } else if (progress.value === null && prevProgress) {
        // **订阅失败 = 这次采集压根没开始**：用户看到的应该是**上一轮的汇总**，
        // 不是一片空白。跟下面「请求被拒」是同一个缺陷的另一个出口。
        progress.value = prevProgress
      }
      return
    }
    pendingCollects.value += 1
    try {
      const task = await withToast(collectMaterials(ipId), '触发采集')
      if (!task) {
        // **请求失败 → 把上一轮的进度放回去**。
        // 只在「我们清空的那一格到现在还空着」时才放回去：
        // 这期间若来了新事件（上一轮任务的终态），那才是更新的信息，不能盖掉。
        if (progress.value === null && prevProgress) progress.value = prevProgress
        return
      }
      // 记下这次采集属于哪个人设——终态到来时按它决定刷哪份列表。
      taskIpById.set(task.id, ipId)
      if (finishedTaskIds.has(task.id)) {
        // **终态可能比 invoke 返回先到**（后端先起后台任务、再返回任务记录，
        // 一个源都没有时任务瞬间就完成了）。这时不能再把它算成「正在采集」，
        // 否则转圈永远不消失；反过来要把列表刷一次（任务可能已经收进素材了）。
        finishedTaskIds.delete(task.id)
        taskIpById.delete(task.id)
        if (ipId === viewedIpId.value) void loadMaterials(ipId)
      } else if (gen === listenGeneration) {
        runningTaskIds.value = [...runningTaskIds.value, task.id]
      } else {
        // 退订发生在 await 期间 → 终态永远收不到 → 这条映射是孤儿，
        // 留着就再也删不掉。
        taskIpById.delete(task.id)
      }
      await loadTasks()
    } finally {
      pendingCollects.value -= 1
    }
  }

  /** 拉采集源列表。 */
  async function loadSources(): Promise<void> {
    const list = await withToast(listSources(), '读取采集源')
    if (list) sources.value = list
  }

  /**
   * 新建或更新采集源。返回是否成功。
   *
   * **收 `SourceConfigInput` 而不是 `SourceConfig`**：
   * 输入类型里**没传的字段 = 不改它**。
   * 若拿列表里的完整实体去改名字，缺字段会被后端补成默认值——
   * 用户刚停用的源会**默默变回启用**。
   */
  async function saveSource(source: SourceConfigInput): Promise<boolean> {
    const saved = await withToast(saveSourceApi(source), '保存采集源')
    if (!saved) return false
    await loadSources()
    return true
  }

  /** 删除采集源。返回是否成功。 */
  async function removeSource(id: number): Promise<boolean> {
    // `deleteSource` 成功时返回 `true`（见 `api/material.ts` 的说明），
    // 不能用 `if (!ok)` 判断——Rust 侧的 `()` 序列化成 `null`，会被误判成失败。
    const ok = await withToast(deleteSource(id), '删除采集源')
    if (!ok) return false
    await loadSources()
    return true
  }

  /** 拉最近的任务记录。 */
  async function loadTasks(): Promise<void> {
    const list = await withToast(listTaskRuns(), '读取任务记录')
    if (list) tasks.value = list
  }

  return {
    materials, sources, tasks, category, progress, progressIpId, progressByTask,
    runningTaskIds, collecting, loading, viewedIpId,
    loadMaterials, clearMaterials, setCategory, add, collect,
    loadSources, saveSource, removeSource, loadTasks,
    stopListening,
  }
})
```

- [ ] **Step 2: 写测试**

创建 `src/stores/__tests__/material.test.ts`：

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

/**
 * **必须用 `vi.hoisted`**：`vi.mock` 的工厂函数会被 vitest 提升到文件顶部，
 * 而 `import` 语句又比模块体先执行。若把 `vi.fn()` 写在普通 `const` 里，
 * 工厂在模块体执行**之前**就跑到了 → 变量还在 TDZ →
 * `ReferenceError: Cannot access 'api' before initialization`，
 * 整个测试文件直接崩。
 *
 * 参考 `src/stores/__tests__/ip.test.ts` 的写法。
 */
const { api, unlisten, toast } = vi.hoisted(() => ({
  api: {
    listMaterials: vi.fn(),
    addMaterial: vi.fn(),
    collectMaterials: vi.fn(),
    listSources: vi.fn(),
    saveSource: vi.fn(),
    deleteSource: vi.fn(),
    listTaskRuns: vi.fn(),
  },
  unlisten: vi.fn(),
  toast: vi.fn(),
}))

vi.mock('../../api/material', () => ({
  PROGRESS_EVENT: 'task://progress',
  listMaterials: api.listMaterials,
  addMaterial: api.addMaterial,
  collectMaterials: api.collectMaterials,
  listSources: api.listSources,
  saveSource: api.saveSource,
  deleteSource: api.deleteSource,
  listTaskRuns: api.listTaskRuns,
}))

/** 捕获事件订阅的处理器，测试里手动触发。 */
let handler: ((p: { job: string; taskId: number; pct: number; msg: string; done: boolean }) => void) | null = null

vi.mock('../../api/events', () => ({
  onEvent: vi.fn(async (_name: string, h: typeof handler) => {
    handler = h
    return unlisten
  }),
}))

/**
 * 必须 mock 掉 `api/client`：`client.ts` 在模块顶层 import 了 naive-ui 的
 * `createDiscreteApi`，而本机 vitest 是 `environment: 'node'`（没有 DOM），
 * 不 mock 的话整个 naive-ui 会被拖进来。
 *
 * **语义要跟真的 `withToast` 一致**：失败时返回 `null`（不是把异常抛出去）。
 * 真的那个会把英文的原始异常换成一句中文提示再返回 `null`。
 * mock 只写 `async (p) => p` 的话，失败路径会**把异常抛出去**——
 * 与生产行为对不上（生产是「返回 null，由调用方自己判」）。
 *
 * `toastError` 是 store 直接弹提示的出口，也得 mock 掉，
 * 否则测试环境里会真的去碰 naive-ui。
 *
 * 参考 `src/stores/__tests__/ip.test.ts` 的写法。
 */
vi.mock('../../api/client', () => ({
  withToast: async (p: Promise<unknown>) => {
    try {
      return await p
    } catch {
      return null
    }
  },
  toastError: toast,
}))

import { useMaterialStore } from '../material'
import { onEvent } from '../../api/events'

/**
 * 让挂起的 promise 有机会推进。
 *
 * 用 `await Promise.resolve()` 只能推进微任务；`collect()` 里
 * 「订阅 → 发请求」隔着两层 await，**必须**给一个宏任务。
 */
function tick(): Promise<void> {
  return new Promise((r) => setTimeout(r, 0))
}

/** 一条最小可用的素材。 */
function row(id: number, ipId: number, title: string, category: string | null = null) {
  return {
    id, ipId, source: 'rss', sourceId: 1, url: null, title, summary: null,
    content: null, category, hotScore: 1, usedCount: 0,
    fingerprint: `fp${id}`, publishedAt: null, createdAt: null,
  }
}

/** 一条最小可用的任务记录。 */
function taskRow(id: number) {
  return {
    id, job: 'collect_materials', status: 'queued', message: null,
    attempt: 0, startedAt: null, endedAt: null,
  }
}

describe('素材 store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.clearAllMocks()
    handler = null
    api.listMaterials.mockResolvedValue([row(1, 1, '甲')])
    api.listSources.mockResolvedValue([])
    api.listTaskRuns.mockResolvedValue([])
    api.collectMaterials.mockResolvedValue(taskRow(9))
    api.saveSource.mockResolvedValue({ id: 3, kind: 'rss', name: '本地源', url: 'https://example.com/feed.xml', category: null, weight: 1, enabled: true, createdAt: null })
    api.deleteSource.mockResolvedValue(true)
  })

  it('加载素材后列表有数据', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    expect(api.listMaterials).toHaveBeenCalledWith(1, null)
    expect(store.materials).toHaveLength(1)
  })

  it('切换分类会把分类传给后端', async () => {
    const store = useMaterialStore()
    await store.setCategory(1, '避雷内容')
    expect(api.listMaterials).toHaveBeenCalledWith(1, '避雷内容')
    expect(store.category).toBe('避雷内容')
  })

  it('触发采集会进入 collecting 状态', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    expect(api.collectMaterials).toHaveBeenCalledWith(1)
    expect(store.collecting).toBe(true)
  })

  /**
   * **「已发起但还没拿到任务记录」这段窗口也要有转圈**。
   *
   * `pendingCollects` 负责这段：用户点了采集、任务记录还没回来时，
   * `runningTaskIds` 还是空的——没有它，转圈要等任务记录回来才出现。
   */
  it('任务记录还没回来时就已经在转圈', async () => {
    const store = useMaterialStore()
    let resolveCollect: (t: unknown) => void = () => {}
    api.collectMaterials.mockReset()
    api.collectMaterials.mockImplementationOnce(
      () => new Promise((r) => { resolveCollect = r }),
    )
    const p = store.collect(1)
    await tick()
    // 任务记录还没回来，但用户已经点了采集 → 该在转圈
    expect(store.collecting, '请求在途期间就该在转圈').toBe(true)
    resolveCollect(taskRow(9))
    await p
    expect(store.runningTaskIds).toEqual([9])
    expect(store.collecting).toBe(true)
  })

  it('收到 done 事件后退出 collecting 并刷新列表', async () => {
    const store = useMaterialStore()
    // 真实流程：页面先加载列表，用户才可能点采集。
    // 没有这一步，`viewedIpId` 还是 null，终态到达时守卫不成立、
    // 列表不会刷新——而生产里根本走不到「没加载过列表就点采集」。
    await store.loadMaterials(1)
    // **必须 clear**：不清的话下面那句 `toHaveBeenCalled()` 会因为
    // 前面那次 `loadMaterials(1)` 而**空过**，这条用例等于没守任何东西。
    api.listMaterials.mockClear()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(store.collecting).toBe(false)
    expect(store.progress?.done).toBe(true)
    expect(api.listMaterials).toHaveBeenCalled()
  })

  /**
   * **并发采集要按 `taskId` 分流**：用户连点两次「采集」，
   * 两条进度流的 `job` 一样，只能靠 `taskId` 区分。
   * 第一条流结束**不能**把第二条流也判成结束。
   *
   * **两次采集必须是两个人设**：后端按 ipId 加锁
   * （`acquire_collect_slot`），同一个人设的第二次采集会被直接拒绝。
   * 所以「并发」在生产上必然是**跨人设**的——这条用例按真实场景写。
   */
  it('并发采集时按 taskId 分流，两条流互不干扰', async () => {
    const store = useMaterialStore()
    api.collectMaterials.mockReset()
    api.collectMaterials.mockResolvedValueOnce(taskRow(9)).mockResolvedValueOnce(taskRow(10))

    await store.collect(1)
    await store.collect(2)
    expect(store.runningTaskIds).toEqual([9, 10])

    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    // 说明文字挂在 `expect()` 上：`toBe(expected)` 不收第二个参数。
    expect(store.collecting, '第二条流还在跑，不该退出 collecting').toBe(true)
    expect(store.progressByTask[9].msg).toBe('甲完成')

    handler?.({ job: 'collect_materials', taskId: 10, pct: 100, msg: '乙完成', done: true })
    expect(store.collecting, '两条流都结束了才退出 collecting').toBe(false)
  })

  /**
   * 进度监听**只订阅一次**，所有任务共用。
   *
   * 早先的写法是每次 collect 都退订重订——第二次采集会把第一次的监听退掉，
   * 第一条流的 `done` 永远收不到，转圈永远不消失。
   */
  it('多次采集只订阅一次进度事件', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    await store.collect(1)
    expect(onEvent).toHaveBeenCalledTimes(1)
  })

  /**
   * **退订必须复位状态**：退订之后这些任务的终态永远收不到，
   * 不清 `runningTaskIds` 的话 `collecting` 永久为 true——
   * 转圈永远不消失，而且没有任何报错。
   */
  it('退订后状态要复位，否则转圈永远不消失', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    expect(store.collecting).toBe(true)
    store.stopListening()
    expect(unlisten).toHaveBeenCalled()
    expect(store.runningTaskIds).toEqual([])
    expect(store.collecting).toBe(false)
  })

  /**
   * `onScopeDispose(stopListening)` 那一行必须有人守着。
   *
   * Pinia 的 `$dispose()` 会 `scope.stop()`，从而触发 `onScopeDispose`
   * 里的回调——这是这条注册**唯一**会真正执行的路径
   * （本应用的 pinia 从不被 dispose，组件卸载走不到这里，见 S-3）。
   * 把那行 `onScopeDispose` 删掉，本用例立刻变红。
   */
  it('store 被 dispose 时会退订进度监听', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    store.$dispose()
    expect(unlisten).toHaveBeenCalled()
  })

  /**
   * **订阅在途时退订**：退订发生在 `listen()` resolve 之前时，
   * 那一刻 `unlisten` 还是 null，退订会被**静默丢弃**，
   * 随后订阅照样装上——事件继续往一个没人看的 ref 里写。
   * 用「代」计数器把这次订阅作废。
   *
   * **作废不能是静默的**（F5）：用户点了「采集」却什么都没发生，
   * 按钮像坏了。要给一句中文。
   */
  it('订阅在途时退订，不会留下监听', async () => {
    let resolveListen: (u: () => void) => void = () => {}
    vi.mocked(onEvent).mockImplementationOnce(
      () => new Promise((r) => { resolveListen = r }),
    )
    const store = useMaterialStore()
    const p = store.collect(1)
    // 订阅还没 resolve 就退订
    store.stopListening()
    resolveListen(unlisten)
    await p
    // 这次订阅已经作废，必须被立刻退掉
    expect(unlisten).toHaveBeenCalled()
    // 收不到终态 → 不能把任务算成「正在采集」，否则转圈永远不消失
    expect(store.collecting).toBe(false)
    // 作废不是静默的：要给用户一句中文
    expect(toast).toHaveBeenCalledWith('本次采集已取消: 页面已离开')
    // 订阅没装上 → 不该发起采集
    expect(api.collectMaterials).not.toHaveBeenCalled()
  })

  /**
   * 保存采集源必须真的调到底层 API。
   *
   * 这条守的是一个**静默**的坑：store 里的函数名 `saveSource` 与 import
   * 的 `saveSource` 同名时，函数声明提升会遮蔽 import，
   * `saveSource(source)` 调的是自己 → 无限递归 → 栈溢出。
   * 而栈溢出被 `withToast` 的 catch 吞掉，界面上只显示「保存失败」，
   * **一个请求都没发出去**。
   */
  it('保存采集源会调到底层 API 并刷新列表', async () => {
    const store = useMaterialStore()
    // **输入形状**（`SourceConfigInput`）：没有 `createdAt`——
    // 那是服务端自己填的，不该由前端发过去。
    const src = { id: 0, kind: 'rss', name: '本地源', url: 'https://example.com/feed.xml', category: null, weight: 1, enabled: true }
    const ok = await store.saveSource(src)
    expect(api.saveSource).toHaveBeenCalledWith(src)
    expect(ok).toBe(true)
  })

  /**
   * 删除采集源：Rust 侧返回 `()`（JSON `null`），若 API 层不包一层，
   * `withToast` 返回的就是 `null`，`if (!ok)` 会把**成功**判成失败。
   * 这条钉住「删除成功后 store 必须返回 true」。
   */
  it('删除采集源成功时返回 true 并刷新列表', async () => {
    const store = useMaterialStore()
    const ok = await store.removeSource(3)
    expect(api.deleteSource).toHaveBeenCalledWith(3)
    expect(ok).toBe(true)
    expect(api.listSources).toHaveBeenCalled()
  })

  /**
   * **订阅进度失败不许静默**：点「采集」而进度订阅不上，
   * 用户既看不到提示、也看不到转圈停止——按钮像坏了。
   *
   * 订阅失败时**不发起采集**：没有进度事件就不知道任务何时结束，
   * 转圈会永远转下去——比「这次没采成」更糟。
   */
  it('订阅进度失败时不发起采集，也不进 collecting', async () => {
    vi.mocked(onEvent).mockRejectedValueOnce(new Error('无法订阅事件'))
    const store = useMaterialStore()
    await store.collect(1)
    expect(api.collectMaterials).not.toHaveBeenCalled()
    expect(store.collecting).toBe(false)
  })

  /**
   * **分类快速切换**：两个请求都在飞，先发的可能后到。
   * 旧筛选条件的响应后到时会把列表覆盖掉——界面上
   * 筛选条件与列表内容对不上，而且没有任何报错。
   */
  it('分类快速切换时只认最后一次响应', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    const first = new Promise((r) => { resolveFirst = r })
    api.listMaterials.mockReset()
    api.listMaterials
      .mockImplementationOnce(() => first)
      .mockResolvedValueOnce([row(2, 1, '乙', '避雷内容')])
    const store = useMaterialStore()
    const p1 = store.setCategory(1, '干货素材')
    const p2 = store.setCategory(1, '避雷内容')
    // 第二次先返回
    await p2
    expect(store.materials[0].title).toBe('乙')
    // 第一次这时才返回（过期）
    resolveFirst([row(1, 1, '甲', '干货素材')])
    await p1
    expect(store.materials[0].title).toBe('乙')
    expect(store.category).toBe('避雷内容')
  })

  /**
   * **结束的任务不属于当前人设时不刷新列表**：
   * 后端按 ipId 加锁，「并发两条流」必然是两个人设。
   * 人设甲的任务结束时用户可能正在看人设乙——这时把甲的素材
   * 写进列表，界面上就是「筛选条件是乙、内容是甲」。
   *
   * **前提是「界面正在看谁」**：所以先 `loadMaterials(2)`，
   * 再说「甲的任务结束了」。
   */
  it('结束的任务不属于当前人设时，不刷新列表', async () => {
    const store = useMaterialStore()
    api.collectMaterials.mockReset()
    api.collectMaterials.mockResolvedValueOnce(taskRow(9)).mockResolvedValueOnce(taskRow(10))

    // 界面正在看的是乙
    await store.loadMaterials(2)
    api.listMaterials.mockClear()
    await store.collect(1)
    await store.collect(2)
    // 甲的任务结束，但当前看的是乙
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    expect(api.listMaterials).not.toHaveBeenCalled()
    // 乙的任务结束 → 刷新
    handler?.({ job: 'collect_materials', taskId: 10, pct: 100, msg: '乙完成', done: true })
    expect(api.listMaterials).toHaveBeenCalled()
  })

  /**
   * **F1：采集不能改变「界面上在看谁」。**
   *
   * 早先 `collect()` 会把 `currentIpId` 改成采集目标，于是
   * 「在乙的页面上对甲发起采集」→ 甲的任务结束时守卫 `ip === currentIpId`
   * 成立 → **把甲的素材写进乙的视图**。
   *
   * 「这次采集属于谁」与「界面在看谁」必须是两个量。
   */
  it('在乙的页面上采集甲，结束时不会把甲的素材写进乙的视图', async () => {
    const store = useMaterialStore()
    // 界面正在看的是乙
    await store.loadMaterials(2)
    api.listMaterials.mockClear()
    // 但发起的是甲的采集
    await store.collect(1)
    // 甲的任务结束
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    expect(api.listMaterials, '不能按甲去刷列表').not.toHaveBeenCalled()
  })

  /**
   * **严格守卫必须有人钉住**。
   *
   * 「界面还没加载过任何列表」时，终态到达**不**该刷新列表。
   * 守卫一旦被放宽成 `ip === viewedIpId.value || viewedIpId.value === null`，
   * 「界面在看谁」就变成由**先结束的那个采集任务**决定——
   * 正是 F1 的病根换方向再犯一次。
   *
   * 这条用例验的是**守卫的形状**，不是用户流程
   * （生产里页面一定先 `loadMaterials`，走不到这个状态）。
   */
  it('从未加载过列表时，终态到达不会触发列表加载', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    api.listMaterials.mockClear()
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(api.listMaterials).not.toHaveBeenCalled()
  })

  /**
   * **F2：`loading` 的复位守卫必须有人守着。**
   *
   * 两个请求都在飞时，旧的那个先返回——转圈**不能**提前消失，
   * 否则界面上「没有列表在加载了」而实际还有一个请求在飞。
   */
  it('旧列表请求先返回时，转圈不会提前消失', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    let resolveSecond: (v: unknown) => void = () => {}
    // **两个请求都得是挂起的**：只有这样「旧请求先返回」才成立。
    // 第二个若直接 `mockResolvedValueOnce`（已 resolve），它会**先**完成——
    // 于是「转圈还在」这个断言验的就不是「旧请求先返回」了。
    const first = new Promise((r) => { resolveFirst = r })
    const second = new Promise((r) => { resolveSecond = r })
    api.listMaterials.mockReset()
    api.listMaterials
      .mockImplementationOnce(() => first)
      .mockImplementationOnce(() => second)
    const store = useMaterialStore()
    const p1 = store.loadMaterials(1)
    const p2 = store.loadMaterials(2)
    expect(store.loading).toBe(true)
    // 旧请求先返回
    resolveFirst([row(1, 1, '甲')])
    await p1
    expect(store.loading, '还有一个请求在飞，转圈不该提前消失').toBe(true)
    // 最新的请求也返回了
    resolveSecond([row(2, 2, '乙')])
    await p2
    expect(store.loading).toBe(false)
  })

  /**
   * **F3-a：终态可能比 invoke 的返回还早。**
   *
   * 后端先起后台任务、再返回任务记录；一个源都没有时任务瞬间就完成，
   * 于是 `done` 事件比 `collect_materials` 的 resolve 更早到。
   * 这时若还把它算成「正在采集」，转圈就永远不消失。
   */
  it('终态先于任务记录返回时，不卡在正在采集', async () => {
    let resolveCollect: (t: unknown) => void = () => {}
    api.collectMaterials.mockReset()
    api.collectMaterials.mockImplementationOnce(
      () => new Promise((r) => { resolveCollect = r }),
    )
    const store = useMaterialStore()
    // 界面正在看的就是甲
    await store.loadMaterials(1)
    api.listMaterials.mockClear()

    const p = store.collect(1)
    // 等订阅装上、请求发出
    await tick()
    // 终态先到
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    resolveCollect(taskRow(9))
    await p

    expect(store.runningTaskIds, '终态已经来过，不能再算成正在采集').toEqual([])
    expect(store.collecting).toBe(false)
    // 任务可能已经把素材收进来了，列表要刷一次
    expect(api.listMaterials).toHaveBeenCalled()
  })

  /**
   * **F3-b：退订发生在采集请求还在飞的时候。**
   *
   * 收不到终态 → 不能算成「正在采集」；
   * 同时那条「任务→人设」的映射也成了**孤儿**，永远删不掉。
   */
  it('退订发生在采集请求期间时，不把任务算成正在采集', async () => {
    let resolveCollect: (t: unknown) => void = () => {}
    api.collectMaterials.mockReset()
    api.collectMaterials.mockImplementationOnce(
      () => new Promise((r) => { resolveCollect = r }),
    )
    const store = useMaterialStore()
    await store.loadMaterials(1)
    api.listMaterials.mockClear()

    const p = store.collect(1)
    await tick()
    // 退订发生在请求还在飞的时候 → 终态永远收不到
    store.stopListening()
    resolveCollect(taskRow(9))
    await p

    expect(store.runningTaskIds, '收不到终态就不能算成正在采集').toEqual([])
    expect(store.collecting).toBe(false)
    // 孤儿映射不该留着：即便后来收到一条滞留的终态，也不该刷列表
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(api.listMaterials, '孤儿映射不该再刷列表').not.toHaveBeenCalled()
  })

  /**
   * **F4：退订之后，任务→人设的映射要一起清掉。**
   *
   * 退订 = 终态永远收不到 → 那些映射全是孤儿。
   * 不清的话，退订一次就多一批永远删不掉的条目。
   */
  it('退订后不会再因为旧任务刷新列表', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    await store.collect(1)
    api.listMaterials.mockClear()
    store.stopListening()
    // 退订之后不该再收到事件；即便收到（后端重复发终态），
    // 也不该因为那条孤儿映射去刷列表。
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(api.listMaterials).not.toHaveBeenCalled()
  })

  /**
   * **F6：换人设就换分类空间。**
   *
   * 每个人设的分类是各自定义的。把甲的分类带到乙上，
   * 乙的列表会带着一个自己那边不存在的筛选条件去过滤
   * （后端按 category 过滤 → 列表空掉，界面还显示着甲的分类）。
   */
  it('换人设时清掉上一个的分类筛选', async () => {
    const store = useMaterialStore()
    await store.setCategory(1, '干货素材')
    expect(store.category).toBe('干货素材')
    // 切到另一个人设
    await store.loadMaterials(2)
    expect(store.category, '换人设不该带着上一个的分类').toBe(null)
    expect(api.listMaterials).toHaveBeenLastCalledWith(2, null)
  })

  /**
   * **F2：换人设时旧素材立刻清空。**
   *
   * 请求还没回来的时候，列表里若还留着上一个人设的素材，
   * 而下拉已经切到新人设——界面上就是「筛选条件是乙、内容是甲」。
   * 清空必须**趁在请求之前**：请求失败时列表不会更新，
   * 旧行会一直赖着。
   */
  it('换人设时旧素材立刻清空', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    expect(store.materials).toHaveLength(1)
    let resolveSecond: (v: unknown) => void = () => {}
    const second = new Promise((r) => { resolveSecond = r })
    api.listMaterials.mockReset()
    api.listMaterials.mockImplementationOnce(() => second)
    const p = store.loadMaterials(2)
    // 响应还没回来，列表里已经没有甲的行了
    expect(store.materials, '换人设后旧素材必须立刻清掉').toHaveLength(0)
    resolveSecond([row(2, 2, '乙')])
    await p
    expect(store.materials[0].title).toBe('乙')
  })

  /**
   * **F2：换人设且加载失败时，旧素材不能残留。**
   *
   * 采集正写库时 `SQLITE_BUSY` 是常态，请求失败很平常。
   * 失败时列表不会被新数据覆盖——若不清空，界面上就一直是
   * 上一个人设的素材，而下拉已经切到新人设。
   */
  it('换人设且加载失败时，列表里不残留上一个人设的素材', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    expect(store.materials).toHaveLength(1)
    api.listMaterials.mockReset()
    api.listMaterials.mockRejectedValue(new Error('database is locked'))
    await store.loadMaterials(2)
    expect(store.materials, '切人设失败时不能留着上一个人设的素材').toHaveLength(0)
  })

  /**
   * **F2：同一个人设加载失败时，旧列表保留；换了分类则立刻清空。**
   *
   * 没换人设就没换筛选条件，列表里的内容**仍然对得上**当前的筛选条件，
   * 这时把它清掉只会让用户「明明有素材却看到空列表」。
   *
   * 反过来，**分类真的变了**就必须清空：筛选条件已经变了，
   * 列表里留着上一个筛选条件的行，界面上就是「筛选条件与内容对不上」。
   * 两条合在一起，钉住 `setCategory` 里「只有筛选条件真的变了才清空」
   * 那条守卫的两个方向。
   */
  it('同一个人设加载失败时保留旧列表；换了分类则立刻清空', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    expect(store.materials).toHaveLength(1)

    // （1）同一个人设加载失败 → 旧列表保留
    api.listMaterials.mockReset()
    api.listMaterials.mockRejectedValue(new Error('database is locked'))
    await store.loadMaterials(1)
    expect(store.materials, '同一个人设加载失败不该清空列表').toHaveLength(1)
    expect(store.materials[0].title).toBe('甲')
    // 分类没变（仍是 null）也算「没换筛选条件」→ 仍保留
    await store.setCategory(1, null)
    expect(store.materials, '筛选条件没变时不该清空列表').toHaveLength(1)
    expect(store.materials[0].title).toBe('甲')

    // （2）换了分类 → 旧行必须**趁在请求之前**清掉
    let resolveCat: (v: unknown) => void = () => {}
    const pending = new Promise((r) => { resolveCat = r })
    api.listMaterials.mockReset()
    api.listMaterials.mockImplementationOnce(() => pending)
    const p = store.setCategory(1, '干货素材')
    expect(store.materials, '换分类必须立刻清空旧行').toHaveLength(0)
    resolveCat([row(2, 1, '乙')])
    await p
    expect(store.materials[0].title).toBe('乙')
  })

  /**
   * **F3：退订后进度必须复位。**
   *
   * 退订 = 这些任务的终态**永远收不到**。留着 `progress` 就是留着一条
   * 「正在采集：XXX」的中间态——页面上的进度条会**永远转下去**
   * （`:processing="!progress.done"`），那轮的汇总数字也永远看不到，
   * 而且**没有任何报错**。
   */
  it('退订后进度被复位', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 50, msg: '抓取中', done: false })
    expect(store.progress, '先要有一条进行中的进度').not.toBeNull()
    store.stopListening()
    expect(store.progress, '退订后进度必须复位').toBeNull()
  })

  /**
   * **F5：新一轮采集开始时，上一轮的进度要清掉。**
   *
   * 不清的话，第二次点「采集」之后、第一条新事件到达之前，
   * 进度条一直显示上一轮的 100% 成功态——看着像已经采完了。
   */
  it('新一轮采集开始时上一轮的进度被清掉', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(store.progress?.done).toBe(true)
    await store.collect(1)
    expect(store.progress, '新一轮采集开始时上一轮的进度必须清掉').toBeNull()
  })

  /**
   * **F5：进度是全局的一个槽位，必须记住它属于哪个人设。**
   *
   * 切到别的人设后，上一轮采集的进度条还留在屏幕上，
   * 与下面的列表对不上。记下归属，页面就能标出「这是别人的人设在采」。
   */
  it('进度事件记下它属于哪个人设', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 50, msg: '抓取中', done: false })
    expect(store.progressIpId).toBe(1)
  })

  /**
   * **终态事件的归属也要钉住。**
   *
   * 早先那条只发了**非终态**事件，钉不住顺序：若把归属的赋值挪到
   * `taskIpById.delete(p.taskId)` **之后**，终态那条就查不到归属了——
   * 汇总会**静默丢掉人设前缀**，没有任何测试会发现。
   */
  it('终态事件的归属也被钉住', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    expect(store.progressIpId, '终态也要带着归属，不能静默丢掉人设前缀').toBe(1)
  })

  /**
   * **跑完的那一轮是「汇总」，退订不能把它一起丢掉。**
   *
   * 采集完成后进度条显示 100% 成功态与「处理 N 个源，抓到 M 条」——
   * 那是用户离开页面之前唯一能拿到的结果。退订时把它清掉，
   * 用户切回页面就什么都看不到（等于 F3 的「汇总永远看不到」换了个形式）。
   * 只有**没跑完**的那条是中间态，才需要复位。
   */
  it('跑完的进度不被退订清掉', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '处理 3 个源，抓到 5 条', done: true })
    expect(store.progress?.done).toBe(true)
    store.stopListening()
    expect(store.progress, '跑完的汇总要留着，用户切回页面还能看到结果').not.toBeNull()
    expect(store.progress?.msg).toBe('处理 3 个源，抓到 5 条')
  })

  /**
   * **没人被选中时，列表要连同「正在看的人设」一起清空。**
   *
   * 界面上**没有任何筛选条件**、内容却还是上一个人设的素材时，
   * 用户会以为那是自己的——这比空列表危险得多。
   *
   * **为什么连 `viewedIpId` 一起清**：它是「正在看的人设」。
   * 没人被选中时就没有人在看；留着它，上一个人设的采集任务结束时
   * 会把它的素材**重新灌回**这个空列表（`onProgress` 靠它决定要不要刷新）。
   */
  it('没人被选中时清空列表，也清掉「正在看的人设」', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    expect(store.materials).toHaveLength(1)
    expect(store.viewedIpId).toBe(1)

    store.clearMaterials()

    expect(store.materials, '没人被选中时列表必须清空').toHaveLength(0)
    expect(store.viewedIpId, '没人被选中时就没有人在看').toBeNull()
  })

  /**
   * **清空之后，上一个人设的采集结束时，素材不能被灌回这个空列表。**
   *
   * 上面那条是**白盒**断言（直接查 `viewedIpId` 是 null），
   * 抓不到一个具体的复活：守卫一旦被放宽成
   * `ip === viewedIpId.value || viewedIpId.value === null`
   * （Task 11c 里被明确否决过的那个形式），
   * `viewedIpId` **照样是 null**、上面那条**照样是绿的**，
   * 但「没人被选中时，上一个人设的采集任务结束会把素材重新灌回空列表」
   * 这个 bug 就回来了。
   *
   * 所以要有一条**行为**用例：断言**结果**（列表仍然是空的），
   * 不是断言实现（`listMaterials` 有没有被调用）。
   *
   * `api.listMaterials` 默认就返回 `[row(1, 1, '甲')]`——
   * 守卫一旦放宽，列表会被**重新填上甲的行**，这条用例立刻变红。
   */
  it('清空之后，上一个人设的采集结束时不会把素材灌回这个空列表', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    expect(store.materials).toHaveLength(1)
    // 任务 9 属于 ip 1
    await store.collect(1)

    // 没人被选中：列表清空、「正在看的人设」也清空
    store.clearMaterials()
    expect(store.materials).toHaveLength(0)
    // **这里不断言 `viewedIpId`**：那是白盒，由上一条（⑮）守着。
    // 这条只钉**行为**：列表不能被灌回来。

    // 上一个人设的采集任务结束
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    // **必须等一等**：守卫一旦被放宽，这里会**异步**去刷列表，
    // 同步断言会「空过」，这条用例就等于没守任何东西。
    await tick()

    expect(store.materials, '空列表不该被别的任务的素材灌回来').toEqual([])
  })

  /**
   * **请求被拒时，上一轮的汇总要留着。**
   *
   * `collect()` 开头会把上一轮的进度清掉（否则进度条一直显示上一轮的
   * 100% 成功态，看着像已经采完了）。但后端**拒收**这次采集时
   * （同一个人设已经有采集在跑），这次压根没开始——
   * 用户看到的应该是**上一轮的汇总**，而不是一片空白。
   */
  it('collect() 请求被拒时，上一轮的汇总还在', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '处理 3 个源，抓到 5 条', done: true })
    expect(store.progress?.done).toBe(true)

    // 后端拒收这次采集
    api.collectMaterials.mockReset()
    api.collectMaterials.mockRejectedValue(new Error('collect slot busy'))
    await store.collect(1)

    expect(store.progress, '请求失败时该看到上一轮的汇总，而不是一片空白').not.toBeNull()
    expect(store.progress?.msg).toBe('处理 3 个源，抓到 5 条')
  })

  /**
   * **「不把更新的进度盖掉」这个守卫必须有人守。**
   *
   * `collect()` 失败回填的守卫是 `progress.value === null`：
   * 只有「我们清空的那一格到现在还空着」才把上一轮的汇总放回去。
   * 把守卫放宽成 `if (prevProgress)` 也「说得通」——
   * 于是这个守卫**一条用例都没守**，改掉它全部用例照样全绿。
   *
   * 守卫失效时的后果：用户对甲发起采集（还在跑）→ 切到乙点「采集」→
   * 在途期间甲的进度事件到达 → 乙的请求被拒 → 旧代码把甲的**中间态**
   * 盖成上一轮的**旧汇总** → 进度条从「正在采集：源2」
   * 跳回「完成 3 个源，抓到 5 条」。
   *
   * 所以这条要**在请求在途期间**送一条**新**的进度事件，
   * 再让请求失败，断言 `progress` 仍是那条**新**事件。
   */
  it('请求失败时不会用旧的汇总盖掉更新的进度', async () => {
    const store = useMaterialStore()
    // 先跑完一轮，拿到一条**旧**的汇总
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '处理 3 个源，抓到 5 条', done: true })
    expect(store.progress?.msg).toBe('处理 3 个源，抓到 5 条')

    // 第二次采集的请求**在途**（不立刻返回）
    let rejectCollect: (e: unknown) => void = () => {}
    const pending = new Promise((_r, rej) => { rejectCollect = rej })
    api.collectMaterials.mockReset()
    api.collectMaterials.mockImplementationOnce(() => pending)

    const p = store.collect(1)
    // 等它走到「请求在途」那一步
    await tick()

    // **在请求返回之前**，来了一条**新**的中间态进度
    handler?.({ job: 'collect_materials', taskId: 9, pct: 50, msg: '正在采集：源2', done: false })
    expect(store.progress?.msg, '新事件应该已经写进 progress').toBe('正在采集：源2')

    // 然后请求失败
    rejectCollect(new Error('collect slot busy'))
    await p

    expect(store.progress?.msg, '更新的进度不能被旧的汇总盖掉').toBe('正在采集：源2')
  })

  /**
   * **订阅失败那条出口也要回填上一轮的汇总。**
   *
   * 「这次压根没开始」有**两条**出口：订阅失败、请求被拒。
   * 只补后一条的话，订阅失败（已弹中文提示）→ `collect()` 直接 return →
   * 进度区一片空白，上一轮的汇总白丢——与「请求被拒」是**同一个**缺陷。
   *
   * 「页面已离开」（`gen !== listenGeneration`）那种**不回填**：
   * 页面都没了，`stopListening()` 已经把状态复位过。
   */
  it('订阅失败时上一轮的汇总还在', async () => {
    const store = useMaterialStore()
    // 先跑完一轮，拿到一条旧的汇总
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '处理 3 个源，抓到 5 条', done: true })
    expect(store.progress?.msg).toBe('处理 3 个源，抓到 5 条')
    // 退订：下一次 collect 要重新订阅
    store.stopListening()
    // **必须 clear**：第一轮 collect 也调过它，不清的话下面那条
    // 「订阅失败就不该发起采集」会因为上一轮而**空过**。
    api.collectMaterials.mockClear()

    // 订阅不上
    vi.mocked(onEvent).mockRejectedValueOnce(new Error('无法订阅事件'))
    await store.collect(1)

    expect(api.collectMaterials, '订阅失败就不该发起采集').not.toHaveBeenCalled()
    expect(store.progress, '订阅失败时该看到上一轮的汇总，而不是一片空白').not.toBeNull()
    expect(store.progress?.msg).toBe('处理 3 个源，抓到 5 条')
  })

  /**
   * **清空之后，在途的列表请求不能把行写回刚清空的列表。**
   *
   * `clearMaterials()` 只清 `materials` 的话，在途的响应回来时
   * **照样通过 `seq` 检查**，把行写回这个刚清空的列表——
   * 正是本轮要消灭的那个错位（「没有任何筛选条件、内容却是别人的素材」）。
   *
   * **转圈也必须收掉**：序号作废后，在途请求的 `finally` 不会再把
   * `loading` 收掉（`seq !== materialsSeq`）→ 转圈永远不停。
   * 所以 `clearMaterials()` 要自己收。
   *
   * **分类也必须复位**：分类是**每个人设各自**的空间，
   * 没人被选中时却留着上一个的分类 → 筛选栏挂着「避雷内容」、列表却是空的。
   */
  it('清空之后，在途的列表请求不会把行写回', async () => {
    const store = useMaterialStore()
    let resolveList: (v: unknown) => void = () => {}
    const pending = new Promise((r) => { resolveList = r })
    api.listMaterials.mockReset()
    api.listMaterials.mockImplementationOnce(() => pending)

    const p = store.loadMaterials(1)
    expect(store.loading).toBe(true)
    // 分类是每个人设各自的空间：没人被选中时它也要被复位
    store.category = '避雷内容'

    store.clearMaterials()
    expect(store.materials, '清空之后列表是空的').toHaveLength(0)
    expect(store.category, '没人被选中时分类要复位').toBeNull()

    // 在途的响应放回来
    resolveList([row(1, 1, '甲')])
    await p

    expect(store.materials, '在途的响应不该把行写回刚清空的列表').toHaveLength(0)
    expect(store.loading, '序号作废后转圈必须收掉').toBe(false)
  })

  /**
   * **「已收到终态」的那个集合有上限，超出后丢最早的那几个。**
   *
   * 这个集合（`finishedTaskIds`）只用来应对「终态先于 invoke 返回」那一种竞态，
   * 用完即可丢；但应用长时间开着时它会一直涨，所以留了个上限。
   *
   * **断言落在可观察的行为上**，不直接断言那个常量：
   * 集合里还留着某个任务 id ⇔ `collect()` 拿到那条任务记录时
   * **不会**把它算成「正在采集」（转圈会立刻消失）；
   * 集合里已经把它丢了 ⇔ `collect()` 会把它算成「正在采集」。
   *
   * 所以这里发 100 条终态事件（把集合撑爆），然后拿三条任务记录去试：
   * - **最新那条**：必须还被记得 → 不该算成正在采集；
   * - **次新那条**：也必须还被记得（上限留的是「最近若干条」，
   *   不是「只有一条」）→ 不该算成正在采集；
   * - **最早那条**：已经被裁掉 → 会被算成正在采集。
   *
   * **把上限改成 1，第二条立刻变红**——那时集合里只剩最新那一条。
   */
  it('终态集合有上限：超出后丢最早的，留着最新的', async () => {
    const store = useMaterialStore()
    // **先订阅**：进度事件是**订阅之后**才送得到的，
    // 连一次采集都不做的话，后面的事件根本没人接。
    api.collectMaterials.mockResolvedValue(taskRow(9))
    await store.collect(1)

    // 100 条终态事件，task id 递增。
    for (let id = 1; id <= 100; id++) {
      handler?.({ job: 'collect_materials', taskId: id, pct: 100, msg: `完成 ${id}`, done: true })
    }
    // 任务 9 的终态也在这批里 → 它已被从「正在采集」里摘掉。
    expect(store.runningTaskIds).toEqual([])

    // 最新那条：还在集合里 → 不会被算成「正在采集」。
    api.collectMaterials.mockResolvedValue(taskRow(100))
    await store.collect(1)
    expect(store.runningTaskIds, '最新那条的终态应还被记得').toEqual([])

    // 次新那条：也在「最近若干条」里 → 同样不会被算成「正在采集」。
    api.collectMaterials.mockResolvedValue(taskRow(99))
    await store.collect(1)
    expect(store.runningTaskIds, '次新那条的终态应还被记得').toEqual([])

    // 最早那条：已经被裁掉 → 会被算成「正在采集」（转圈会一直转）。
    api.collectMaterials.mockResolvedValue(taskRow(1))
    await store.collect(1)
    expect(store.runningTaskIds, '最早的终态应已被裁掉').toEqual([1])
  })

  /**
   * **`progressByTask` 与 `progress` 必须是同一个口径。**
   *
   * `progress`（最近一条）在退订时只清「还没跑完」的——跑完的那条是**汇总**，
   * 留着它用户切回页面还能看到结果。而 `progressByTask` 早先被**无条件清空**，
   * 两个口径不一致：同一件事，两份数据两个说法。
   *
   * 没跑完的那条是中间态（正在采集：XXX）——退订之后它的终态永远收不到，
   * 留着它，界面上会永远显示「正在采集：XXX」。
   */
  it('stopListening() 与 progress 同一个口径：只清「还没跑完」的进度条目', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 1, pct: 50, msg: '抓取中', done: false })
    handler?.({ job: 'collect_materials', taskId: 2, pct: 100, msg: '甲完成', done: true })
    handler?.({ job: 'collect_materials', taskId: 3, pct: 100, msg: '乙完成', done: true })
    expect(Object.keys(store.progressByTask).sort()).toEqual(['1', '2', '3'])

    store.stopListening()

    expect(store.progressByTask[1], '没跑完的那条要清掉（终态永远收不到）').toBeUndefined()
    expect(store.progressByTask[2]?.msg, '跑完的汇总要留着').toBe('甲完成')
    expect(store.progressByTask[3]?.msg, '跑完的汇总要留着').toBe('乙完成')
  })
})
```

- [ ] **Step 3: 跑测试确认通过**

```bash
pnpm test
```

Expected: PASS（原有 5 个文件 + 新增 1 个文件，新文件共 10 条用例）

> 本机 vitest 是 `environment: 'node'`，**不要写组件测试**（jsdom 31 在本机是坏的）。
> store 测试不需要 DOM——它只测状态与调用。
> 但**必须 mock 掉 `api/client`**：`client.ts` 在模块顶层 import 了 naive-ui，
> 不 mock 会把整个 naive-ui 拖进 node 环境。

- [ ] **Step 4: 提交**

```bash
git add src/stores/material.ts src/stores/__tests__/material.test.ts
git commit -m "feat(ui): 素材 store，含进度事件订阅与退订"
```

---

## Task 11b: 代码质量复审的修复轮 —— 退订、并发、乱序

**背景**：Task 11 实现完成后，代码质量复审给出「⚠️ 有问题（必改）」。
三个严重问题 + 三个中等问题，**全部是竞态**，而且**全都是静默的**：
界面上看不出任何异样，只是状态或数据悄悄对不上。

| 编号 | 位置 | 问题 | 后果 |
|---|---|---|---|
| **S-1** | `material.ts` `stopListening()` | 退订只退监听，**不复位 `runningTaskIds`** | 退订之后 `collecting` 永久为 true——用户看到的转圈**永远不消失**，而且没有任何报错 |
| **S-2** | `material.test.ts`「组件卸载后不再监听进度」 | 用例名说「组件卸载」，实际调的是 `store.stopListening()`；把 `onScopeDispose(stopListening)` 那一行删掉，**全部用例照样绿** | 卸载路径**零覆盖**。谁把 `onScopeDispose` 删了，没人会发现 |
| **S-3** | `material.ts` `onScopeDispose(stopListening)` | `onScopeDispose` **在本应用从不触发**：`main.ts` 只 `app.use(createPinia())`，全项目没有 `pinia.dispose()`，也没有人调 `$dispose()` | 注释承诺的「组件卸载后事件还在往一个没人看的 ref 里写」这个守卫**根本不存在**。真正的卸载清理得由**页面侧**做（Task 12） |
| **S-4** | `material.ts` `stopListening()` | 退订发生在 `listen()` **resolve 之前**时，那一刻 `unlisten` 还是 `null`，退订被**静默丢弃**，随后订阅照样装上 | 事件继续往一个没人看的 ref 里写；「退订后不监听」的承诺不成立 |
| **M-1** | `material.ts` `onProgress()` | 收到终态后按**全局 `currentIpId`** 刷素材，而不是按**刚结束的那个任务属于哪个人设** | 后端按 ipId 加锁（`acquire_collect_slot`），所以「并发两条流」必然是**两个人设**。人设甲的任务结束时用户可能正在看人设乙 → 甲的素材被写进当前列表 → 界面上「筛选条件是乙、内容是甲」 |
| **M-2** | `material.ts` `loadMaterials()` | 快速切分类时两个请求都在飞，先发的可能后到，**没有请求序号** | 旧筛选条件的响应后到 → 列表被覆盖 → 筛选条件与列表内容对不上，**没有任何报错**（仓库里 `stores/ip.ts` 的 `selectSeq` 是同一类问题的先例） |
| **M-3** | `material.ts` `loadMaterials()` | `finally` 里无条件 `loading = false` | 第二个请求还在飞，转圈却已经消失 |

**非必修（记下来，S3 页面接线时一并处理）**：`progressByTask` 会随任务数增长。
`finishedTaskIds` 在本轮**加了上限**（Step 3），不再无限增长。

**根因归并**：S-1、S-2、S-3、S-4 都在「退订」这一件事上，
一起改最省事——`stopListening()` 一个函数同时解决四个问题。
M-1 要多存一张「任务 id → 人设 id」的表；M-2 与 M-3 是同一处
（`loadMaterials`）的两次请求保护，一个序号一起解决。

**Files:**
- Modify: `src/stores/material.ts`
- Modify: `src/stores/__tests__/material.test.ts`

### Step 1: 先写会失败的用例

> **顺序不能反**：这轮的每一条都对应一个具体的失效场景，
> 先写用例、再改实现，才能确认每条用例真的在守东西。
> 改完之后要回头确认「把修复删掉，用例会红」——不红的用例等于没写。

**改** `src/stores/__tests__/material.test.ts`：

1. **并发采集那条用例改成两个人设**（`collect(1)` → `collect(2)`）。
   理由写在用例注释里：后端按 ipId 加锁，同一个人设的第二次采集会被直接拒绝，
   所以「并发」在生产上必然是**跨人设**的。原来那条（同一个人设采两次）
   测的是一个**生产上不可能发生**的场景。

2. **把「组件卸载后不再监听进度」换成两条**：

   - 「退订后状态要复位，否则转圈永远不消失」——直接调 `store.stopListening()`，
     断言 `unlisten` 被调用、**`runningTaskIds` 清空**、`collecting` 变 false。
   - 「store 被 dispose 时会退订进度监听」——用 `store.$dispose()`。
     Pinia 的 `$dispose()` 会 `scope.stop()`（`pinia/dist/pinia.js`），
     从而触发 `onScopeDispose` 里的回调——这是那条注册**唯一**会真正执行的路径
     （S-3：本应用的 pinia 从不被 dispose）。**把 `onScopeDispose(stopListening)`
     那一行删掉，本用例立刻变红。**

3. **新增三条**：

   - 「订阅在途时退订，不会留下监听」（S-4）
   - 「分类快速切换时只认最后一次响应」（M-2）
   - 「结束的任务不属于当前人设时，不刷新列表」（M-1）

具体代码见 Step 2。

### Step 2: 改测试文件

`src/stores/__tests__/material.test.ts` 改成：

```ts
  /**
   * **并发采集要按 `taskId` 分流**：用户连点两次「采集」，
   * 两条进度流的 `job` 一样，只能靠 `taskId` 区分。
   * 第一条流结束**不能**把第二条流也判成结束。
   *
   * **两次采集必须是两个人设**：后端按 ipId 加锁
   * （`acquire_collect_slot`），同一个人设的第二次采集会被直接拒绝。
   * 所以「并发」在生产上必然是**跨人设**的——这条用例按真实场景写。
   */
  it('并发采集时按 taskId 分流，两条流互不干扰', async () => {
    const store = useMaterialStore()
    // `mockReset` 把之前用例排队的 `once` 值一并清掉，别串味。
    api.collectMaterials.mockReset()
    api.collectMaterials
      .mockResolvedValueOnce({ id: 9, job: 'collect_materials', status: 'queued', message: null, attempt: 0, startedAt: null, endedAt: null })
      .mockResolvedValueOnce({ id: 10, job: 'collect_materials', status: 'queued', message: null, attempt: 0, startedAt: null, endedAt: null })

    await store.collect(1)
    await store.collect(2)
    expect(store.runningTaskIds).toEqual([9, 10])

    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    // 说明文字挂在 `expect()` 上：`toBe(expected)` 不收第二个参数。
    expect(store.collecting, '第二条流还在跑，不该退出 collecting').toBe(true)
    expect(store.progressByTask[9].msg).toBe('甲完成')

    handler?.({ job: 'collect_materials', taskId: 10, pct: 100, msg: '乙完成', done: true })
    expect(store.collecting, '两条流都结束了才退出 collecting').toBe(false)
  })

  /**
   * **退订必须复位状态**：退订之后这些任务的终态永远收不到，
   * 不清 `runningTaskIds` 的话 `collecting` 永久为 true——
   * 转圈永远不消失，而且没有任何报错。
   */
  it('退订后状态要复位，否则转圈永远不消失', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    expect(store.collecting).toBe(true)
    store.stopListening()
    expect(unlisten).toHaveBeenCalled()
    expect(store.runningTaskIds).toEqual([])
    expect(store.collecting).toBe(false)
  })

  /**
   * `onScopeDispose(stopListening)` 那一行必须有人守着。
   *
   * Pinia 的 `$dispose()` 会 `scope.stop()`，从而触发 `onScopeDispose`
   * 里的回调——这是这条注册**唯一**会真正执行的路径
   * （本应用的 pinia 从不被 dispose，组件卸载走不到这里，见 S-3）。
   * 把那行 `onScopeDispose` 删掉，本用例立刻变红。
   */
  it('store 被 dispose 时会退订进度监听', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    store.$dispose()
    expect(unlisten).toHaveBeenCalled()
  })

  /**
   * **订阅在途时退订**：退订发生在 `listen()` resolve 之前时，
   * 那一刻 `unlisten` 还是 null，退订会被**静默丢弃**，
   * 随后订阅照样装上——事件继续往一个没人看的 ref 里写。
   * 用「代」计数器把这次订阅作废。
   */
  it('订阅在途时退订，不会留下监听', async () => {
    let resolveListen: (u: () => void) => void = () => {}
    vi.mocked(onEvent).mockImplementationOnce(
      () => new Promise((r) => { resolveListen = r }),
    )
    const store = useMaterialStore()
    const p = store.collect(1)
    // 订阅还没 resolve 就退订
    store.stopListening()
    resolveListen(unlisten)
    await p
    // 这次订阅已经作废，必须被立刻退掉
    expect(unlisten).toHaveBeenCalled()
    // 收不到终态 → 不能把任务算成「正在采集」，否则转圈永远不消失
    expect(store.collecting).toBe(false)
  })

  /**
   * **分类快速切换**：两个请求都在飞，先发的可能后到。
   * 旧筛选条件的响应后到时会把列表覆盖掉——界面上
   * 筛选条件与列表内容对不上，而且没有任何报错。
   */
  it('分类快速切换时只认最后一次响应', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    const first = new Promise((r) => { resolveFirst = r })
    api.listMaterials.mockReset()
    api.listMaterials
      .mockImplementationOnce(() => first)
      .mockResolvedValueOnce([
        { id: 2, ipId: 1, source: 'rss', sourceId: 1, url: null, title: '乙', summary: null, content: null, category: '避雷内容', hotScore: 1, usedCount: 0, fingerprint: 'fp2', publishedAt: null, createdAt: null },
      ])
    const store = useMaterialStore()
    const p1 = store.setCategory(1, '干货素材')
    const p2 = store.setCategory(1, '避雷内容')
    // 第二次先返回
    await p2
    expect(store.materials[0].title).toBe('乙')
    // 第一次这时才返回（过期）
    resolveFirst([
      { id: 1, ipId: 1, source: 'rss', sourceId: 1, url: null, title: '甲', summary: null, content: null, category: '干货素材', hotScore: 1, usedCount: 0, fingerprint: 'fp1', publishedAt: null, createdAt: null },
    ])
    await p1
    expect(store.materials[0].title).toBe('乙')
    expect(store.category).toBe('避雷内容')
  })

  /**
   * **结束的任务不属于当前人设时不刷新列表**：
   * 后端按 ipId 加锁，「并发两条流」必然是两个人设。
   * 人设甲的任务结束时用户可能正在看人设乙——这时把甲的素材
   * 写进列表，界面上就是「筛选条件是乙、内容是甲」。
   */
  it('结束的任务不属于当前人设时，不刷新列表', async () => {
    const store = useMaterialStore()
    api.collectMaterials.mockReset()
    api.collectMaterials
      .mockResolvedValueOnce({ id: 9, job: 'collect_materials', status: 'queued', message: null, attempt: 0, startedAt: null, endedAt: null })
      .mockResolvedValueOnce({ id: 10, job: 'collect_materials', status: 'queued', message: null, attempt: 0, startedAt: null, endedAt: null })

    await store.collect(1)
    await store.collect(2)
    api.listMaterials.mockClear()
    // 甲的任务结束，但当前看的是乙
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    expect(api.listMaterials).not.toHaveBeenCalled()
    // 乙的任务结束 → 刷新
    handler?.({ job: 'collect_materials', taskId: 10, pct: 100, msg: '乙完成', done: true })
    expect(api.listMaterials).toHaveBeenCalled()
  })
```

> **原来那条「组件卸载后不再监听进度」整条删掉**（S-2）：
> 它的名字承诺了一件它没验的事，留着就是误导。
> 它的意图由上面两条新用例接手。

### Step 3: 改 store

`src/stores/material.ts` 改五处。

**（1）模块级状态：加「代」计数器、任务与人设的映射表、列表请求序号**

```ts
  /** 进度事件的退订函数。 */
  let unlisten: (() => void) | null = null
  /** 正在进行的订阅动作。用来防止并发时重复订阅。 */
  let listening: Promise<boolean> | null = null
  /**
   * 订阅的「代」。
   *
   * `listen()` 是异步的：`ensureListening()` 发出订阅后、它 resolve 之前，
   * 调 `stopListening()` 是**退不掉的**——那一刻 `unlisten` 还是 `null`，
   * 退订被静默丢弃，随后订阅照样装上。
   *
   * 退订时把代 +1；在途的订阅 resolve 后发现自己过期，就**立刻退掉**
   * 并报告「没订上」。
   */
  let listenGeneration = 0
  /** 已经收到终态的任务 id。用来处理「终态先于 invoke 返回」的竞态。 */
  const finishedTaskIds = new Set<number>()
  /** `finishedTaskIds` 的上限：超过就把最早的那个丢掉，防止无限增长。 */
  const FINISHED_TASK_IDS_MAX = 64
  /** 任务 id → 那次采集属于哪个人设。终态到来时靠它决定刷哪份列表。 */
  const taskIpById = new Map<number, number>()
  /** 素材列表的请求序号：只有最后一次请求的响应才允许写入列表。 */
  let materialsSeq = 0
```

**（2）`stopListening()`：复位状态 + 作废在途的订阅**

```ts
  /**
   * 退订进度监听。
   *
   * **退订 = 这些任务的终态我永远收不到**，所以必须**复位状态**：
   * 不清 `runningTaskIds` 的话，`collecting` 会永久为 true——
   * 用户看到的转圈永远不消失，而且没有任何报错。
   */
  function stopListening(): void {
    listenGeneration += 1
    runningTaskIds.value = []
    if (unlisten) {
      unlisten()
      unlisten = null
    }
    listening = null
  }
```

**（3）`onScopeDispose` 的注释改成真话**

```ts
  /**
   * store 被 `$dispose()` 时退订。
   *
   * **注意**：本应用的 pinia 从不被 dispose（`main.ts` 只 `app.use(createPinia())`，
   * 没有人调 `pinia.dispose()` 或 `$dispose()`），所以**组件卸载走不到这里**。
   * 页面卸载要靠页面侧 `onUnmounted(() => store.stopListening())`（Task 12）。
   * 这里留着是给「store 真的被销毁」兜底。
   */
  onScopeDispose(stopListening)
```

**（4）`onProgress()`：按任务自己的人设刷列表**

```ts
  /** 处理一条进度事件。 */
  function onProgress(p: Progress): void {
    progress.value = p
    progressByTask.value = { ...progressByTask.value, [p.taskId]: p }
    if (!p.done) return
    finishedTaskIds.add(p.taskId)
    // 这个集合只用来应对「终态先于 invoke 返回」那一种竞态，用完即可丢。
    // 应用长时间开着时它会一直涨，所以留个上限：超过就把最早的丢掉。
    while (finishedTaskIds.size > FINISHED_TASK_IDS_MAX) {
      const oldest = finishedTaskIds.values().next().value
      if (oldest === undefined) break
      finishedTaskIds.delete(oldest)
    }
    runningTaskIds.value = runningTaskIds.value.filter((id) => id !== p.taskId)
    void loadTasks()
    // **按这个任务自己的 ip 刷**，不是按全局的 `currentIpId`：
    // 后端按 ipId 加锁（`acquire_collect_slot`），所以「并发两条流」
    // 必然是**两个人设**。人设 A 的任务结束时，用户可能正在看人设 B——
    // 这时把 A 的素材写进列表，界面上就会出现「筛选条件是 B、内容是 A」。
    // 只有「结束的任务就是当前人设」时才刷新列表。
    const ip = taskIpById.get(p.taskId)
    taskIpById.delete(p.taskId)
    if (ip !== undefined && ip === currentIpId.value) void loadMaterials(ip)
  }
```

**（5）`ensureListening()`：作废在途的订阅**

```ts
  async function ensureListening(): Promise<boolean> {
    if (unlisten) return true
    if (!listening) {
      const gen = listenGeneration
      listening = onEvent<Progress>(PROGRESS_EVENT, onProgress)
        .then((u) => {
          // 退订发生在订阅 resolve 之前 → 这次订阅作废，立刻退掉。
          // 返回 false：没有订阅就没有终态，采集必须放弃（否则转圈永远不消失）。
          if (gen !== listenGeneration) {
            u()
            return false
          }
          unlisten = u
          return true
        })
        .catch((e) => {
          // 订阅失败要能重试，不能把一个 rejected 的 promise 永久缓存住。
          listening = null
          throw e
        })
    }
    return await listening
  }
```

**（6）`loadMaterials()`：请求序号**

```ts
  /** 拉素材列表。 */
  async function loadMaterials(ipId: number): Promise<void> {
    // **in-flight 保护**：快速切分类时两个请求都在飞，先发的可能后到。
    // 不看序号的话，列表会被**旧筛选条件**的结果覆盖——界面上
    // 筛选条件与列表内容对不上，而且没有任何报错。
    // （仓库里 `stores/ip.ts` 的 `selectSeq` 是同一类问题的先例。）
    const seq = ++materialsSeq
    currentIpId.value = ipId
    loading.value = true
    try {
      const list = await withToast(
        listMaterials(ipId, category.value),
        '读取素材列表',
      )
      if (seq !== materialsSeq) return
      if (list) materials.value = list
    } finally {
      // 同理：只有最后一次请求结束时才把 loading 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === materialsSeq) loading.value = false
    }
  }
```

**（7）`collect()`：记下任务属于哪个人设 + 退订期间不再计入「正在采集」**

```ts
  async function collect(ipId: number): Promise<void> {
    currentIpId.value = ipId
    // 记下「发起时的订阅代」：退订发生在下面 await 的期间时，
    // 我们就再也收不到这个任务的终态了，那时不能再把它算成「正在采集」。
    const gen = listenGeneration
    const subscribed = await withToast(ensureListening(), '订阅采集进度')
    if (!subscribed) return
    pendingCollects.value += 1
    try {
      const task = await withToast(collectMaterials(ipId), '触发采集')
      if (!task) return
      // 记下这次采集属于哪个人设——终态到来时按它决定刷哪份列表。
      taskIpById.set(task.id, ipId)
      if (finishedTaskIds.has(task.id)) {
        // **终态可能比 invoke 返回先到**（后端先起后台任务、再返回任务记录，
        // 一个源都没有时任务瞬间就完成了）。这时不能再把它算成「正在采集」，
        // 否则转圈永远不消失；反过来要把列表刷一次（任务可能已经收进素材了）。
        finishedTaskIds.delete(task.id)
        taskIpById.delete(task.id)
        if (ipId === currentIpId.value) void loadMaterials(ipId)
      } else if (gen === listenGeneration) {
        runningTaskIds.value = [...runningTaskIds.value, task.id]
      }
      await loadTasks()
    } finally {
      pendingCollects.value -= 1
    }
  }
```

### Step 4: 跑测试

```bash
pnpm test
```

Expected: PASS，**素材 store 那一个文件共 14 条用例**（原来 10 条：删 1 加 5）。

### Step 5: 回头确认每条用例真的在守东西（变异测试）

**这一步不能省**。「用例绿了」不等于「用例在守东西」——
S-2 就是这么漏过去的：删掉 `onScopeDispose` 那行，27 条用例照样全绿。

逐条把修复改回去，确认对应的用例变红（改完立刻改回来）：

| 变异 | 预期变红的用例 |
|---|---|
| 删掉 `stopListening()` 里的 `runningTaskIds.value = []` | 「退订后状态要复位，否则转圈永远不消失」 |
| 删掉 `onScopeDispose(stopListening)` 那一行 | 「store 被 dispose 时会退订进度监听」 |
| 删掉 `ensureListening()` 里的 `if (gen !== listenGeneration) { u(); return false }` | 「订阅在途时退订，不会留下监听」 |
| 把 `onProgress()` 里的 `ip === currentIpId.value` 换回 `currentIpId.value !== null` | 「结束的任务不属于当前人设时，不刷新列表」 |
| 删掉 `loadMaterials()` 里的 `if (seq !== materialsSeq) return` | 「分类快速切换时只认最后一次响应」 |

**变异后工作区必须恢复干净**：`git diff` 为空、`git status` 干净。

### Step 6: 同步计划里的代码块

```bash
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md --check
```

Expected: `--check` 退出码 0（Task 11 的 Create 块被换成仓库里的新内容）。

> **只同步 Create 块**：本节的代码块标的是 `Modify`，**不会被同步**——
> 它们是局部的、逐步演进的，整文件替换会把别的内容抹掉。

### Step 7: 提交

```bash
git add src/stores/material.ts src/stores/__tests__/material.test.ts
git commit -m "fix(ui): 素材 store 的退订复位、在途订阅作废与列表乱序保护"
```

---

## Task 11c: Task 11b 复审的修复轮 —— 人设视图、守卫回归网、孤儿映射

**背景**：Task 11b 的修复轮（`0c6db4f`）通过了**规格符合性**评审，但**代码质量**复审
发现 6 个问题。其中 3 个是「上一轮提的 7 条里有 3 条**根本没有回归网**」——
与 S-2 同一类缺陷（改掉守卫，用例照样全绿）。

### 复审发现

| 编号 | 严重度 | 位置 | 问题 | 后果 |
|---|---|---|---|---|
| **F1** | 中 | `material.ts` `collect()` / `onProgress()` | `collect()` 会覆写 `currentIpId`，把「这次采集属于谁」和「界面上在看谁」**混成一个量** | 在乙的页面上对甲发起采集 → `currentIpId` 变成 1 → 甲的任务结束时守卫 `1 === 1` 成立 → **把甲的素材写进乙的视图** |
| **F2** | 低 | `material.ts` `loadMaterials()` | `if (seq === materialsSeq) loading.value = false` 这条守卫**零测试覆盖**（整个文件没有一处断言 `loading`） | 改回无条件 → 31 条用例照样全绿 → 「旧请求先返回就把转圈收掉」没人发现 |
| **F3** | 低 | `material.ts` `collect()` | `finishedTaskIds.has(task.id)`（终态先于 invoke 返回）与 `gen === listenGeneration`（退订发生在 await 期间）**两条竞态分支零覆盖** | 这两条分支**存在的理由**恰恰是它们自己，却没有任何用例走过 |
| **F4** | 低 | `material.ts` `taskIpById` | 任务→人设的映射**没有上限、也没有清理**，孤儿条目永远留着 | 每退订一次就多一批删不掉的条目 |
| **F5** | 低 | `material.ts` `collect()` | 订阅**作废**这条路是**静默**的（既不采集、也不提示） | 用户点了「采集」，按钮像坏了 |
| **F6** | 低 | `material.ts` `category` | `category` 是全局量，素材列表却是按人设的 | 切到乙之后，乙的列表带着**甲的分类**去过滤（后端按 category 过滤 → 列表空掉，界面还显示着甲的分类） |

### 复审后又补的两条回归网（非阻塞，但同属「加了守卫没人守」这一族）

| 编号 | 严重度 | 问题 | 后果 |
|---|---|---|---|
| **N1** | 低 | 严格守卫 `ip === viewedIpId.value` **没有用例钉住**——把它放宽回 `\|\| viewedIpId.value === null`，37 条用例照样全绿 | 被否决过的那个形式可以悄悄复活：「界面在看谁」重新变成由**先结束的那个采集任务**决定 |
| **N2** | 低 | `pendingCollects`（已发起但还没拿到任务记录的那段窗口）**零覆盖** | 这行被误删 → 请求在途期间转圈不出现，**没有任何测试会报警** |

### 根因归类

- **F1/F6 是同一个病根**：`currentIpId` 与 `category` 是「全局量」，
  而素材列表是「按人设」的。修法是**把全局量拆开**：
  - 新增 `viewedIpId`：**只有 `loadMaterials()` 与 `setCategory()` 会写它**，
    `collect()` **不写**。守卫改成比 `viewedIpId`。
  - `category` 跟着 `viewedIpId` 走：**换人设就清掉分类**（分类是各自定义的）。
- **F2/F3 是同一个病根**：**守卫没有回归网**。Task 11b 交付的 7 条守卫里，
  有 3 条是「加上去但没人守」——**加了守卫不等于守卫有效**。
- **F4/F5 是收尾**：孤儿映射要清理；静默路径要有一句中文。

### 解法

1. `currentIpId` → **`viewedIpId`**，只有 `loadMaterials()` / `setCategory()` 写。
2. `loadMaterials()` 里：换人设 → `viewedIpId = ipId` **且** `category = null`。
3. `setCategory()` 里：**先**对齐 `viewedIpId`，再设 `category`
   （否则 `loadMaterials` 会以为换了人设，把刚设好的分类又清掉）。
4. `stopListening()` 里 `taskIpById.clear()`；`collect()` 的 else 分支里
   `taskIpById.delete(task.id)`。
5. `client.ts` 新增 `toastError(message)`：不经 invoke 直接弹一句中文提示。
   `collect()` 里区分「订阅失败」（`withToast` 已弹）与「订阅作废」
   （补一句 `本次采集已取消: 页面已离开`）。

**Files:**

- Modify: `src/stores/material.ts`（`viewedIpId` 拆分 + F2~F6 的守卫）
- Modify: `src/api/client.ts`（新增 `toastError`）
- Modify: `src/stores/__tests__/material.test.ts`（F1~F6 的回归网）

> **本节的代码块标的是 `Modify`，不会被同步脚本碰**——它们是局部的、
> 逐步演进的，整文件替换会把别的内容抹掉。

### Step 1: 先写会失败的用例

把 `src/stores/__tests__/material.test.ts` 整体替换成下面这版
（新增了 `toast` 的 mock、`tick()` 与两个行构造助手）：

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

/**
 * **必须用 `vi.hoisted`**：`vi.mock` 的工厂函数会被 vitest 提升到文件顶部，
 * 而 `import` 语句又比模块体先执行。若把 `vi.fn()` 写在普通 `const` 里，
 * 工厂在模块体执行**之前**就跑到了 → 变量还在 TDZ →
 * `ReferenceError: Cannot access 'api' before initialization`，
 * 整个测试文件直接崩。
 *
 * 参考 `src/stores/__tests__/ip.test.ts` 的写法。
 */
const { api, unlisten, toast } = vi.hoisted(() => ({
  api: {
    listMaterials: vi.fn(),
    addMaterial: vi.fn(),
    collectMaterials: vi.fn(),
    listSources: vi.fn(),
    saveSource: vi.fn(),
    deleteSource: vi.fn(),
    listTaskRuns: vi.fn(),
  },
  unlisten: vi.fn(),
  toast: vi.fn(),
}))

vi.mock('../../api/material', () => ({
  PROGRESS_EVENT: 'task://progress',
  listMaterials: api.listMaterials,
  addMaterial: api.addMaterial,
  collectMaterials: api.collectMaterials,
  listSources: api.listSources,
  saveSource: api.saveSource,
  deleteSource: api.deleteSource,
  listTaskRuns: api.listTaskRuns,
}))

/** 捕获事件订阅的处理器，测试里手动触发。 */
let handler: ((p: { job: string; taskId: number; pct: number; msg: string; done: boolean }) => void) | null = null

vi.mock('../../api/events', () => ({
  onEvent: vi.fn(async (_name: string, h: typeof handler) => {
    handler = h
    return unlisten
  }),
}))

/**
 * 必须 mock 掉 `api/client`：`client.ts` 在模块顶层 import 了 naive-ui 的
 * `createDiscreteApi`，而本机 vitest 是 `environment: 'node'`（没有 DOM），
 * 不 mock 的话整个 naive-ui 会被拖进来。
 *
 * **语义要跟真的 `withToast` 一致**：失败时返回 `null`（不是把异常抛出去）。
 * 真的那个会把英文的原始异常换成一句中文提示再返回 `null`。
 * mock 只写 `async (p) => p` 的话，失败路径会**把异常抛出去**——
 * 与生产行为对不上（生产是「返回 null，由调用方自己判」）。
 *
 * `toastError` 是 store 直接弹提示的出口，也得 mock 掉，
 * 否则测试环境里会真的去碰 naive-ui。
 *
 * 参考 `src/stores/__tests__/ip.test.ts` 的写法。
 */
vi.mock('../../api/client', () => ({
  withToast: async (p: Promise<unknown>) => {
    try {
      return await p
    } catch {
      return null
    }
  },
  toastError: toast,
}))

import { useMaterialStore } from '../material'
import { onEvent } from '../../api/events'

/**
 * 让挂起的 promise 有机会推进。
 *
 * 用 `await Promise.resolve()` 只能推进微任务；`collect()` 里
 * 「订阅 → 发请求」隔着两层 await，**必须**给一个宏任务。
 */
function tick(): Promise<void> {
  return new Promise((r) => setTimeout(r, 0))
}

/** 一条最小可用的素材。 */
function row(id: number, ipId: number, title: string, category: string | null = null) {
  return {
    id, ipId, source: 'rss', sourceId: 1, url: null, title, summary: null,
    content: null, category, hotScore: 1, usedCount: 0,
    fingerprint: `fp${id}`, publishedAt: null, createdAt: null,
  }
}

/** 一条最小可用的任务记录。 */
function taskRow(id: number) {
  return {
    id, job: 'collect_materials', status: 'queued', message: null,
    attempt: 0, startedAt: null, endedAt: null,
  }
}

describe('素材 store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.clearAllMocks()
    handler = null
    api.listMaterials.mockResolvedValue([row(1, 1, '甲')])
    api.listSources.mockResolvedValue([])
    api.listTaskRuns.mockResolvedValue([])
    api.collectMaterials.mockResolvedValue(taskRow(9))
    api.saveSource.mockResolvedValue({ id: 3, kind: 'rss', name: '本地源', url: 'https://example.com/feed.xml', category: null, weight: 1, enabled: true, createdAt: null })
    api.deleteSource.mockResolvedValue(true)
  })

  it('加载素材后列表有数据', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    expect(api.listMaterials).toHaveBeenCalledWith(1, null)
    expect(store.materials).toHaveLength(1)
  })

  it('切换分类会把分类传给后端', async () => {
    const store = useMaterialStore()
    await store.setCategory(1, '避雷内容')
    expect(api.listMaterials).toHaveBeenCalledWith(1, '避雷内容')
    expect(store.category).toBe('避雷内容')
  })

  it('触发采集会进入 collecting 状态', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    expect(api.collectMaterials).toHaveBeenCalledWith(1)
    expect(store.collecting).toBe(true)
  })

  it('收到 done 事件后退出 collecting 并刷新列表', async () => {
    const store = useMaterialStore()
    // 真实流程：页面先加载列表，用户才可能点采集。
    // **不这么写的话** `viewedIpId` 是 null，守卫就够不着——
    // 那时应该改的是**测试**，不是把守卫放宽。
    await store.loadMaterials(1)
    // **`mockClear()` 不能省**：不 clear 的话 `toHaveBeenCalled()` 会因为
    // 前面那次 `loadMaterials(1)` 而**空过**，这条用例等于没守任何东西。
    api.listMaterials.mockClear()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(store.collecting).toBe(false)
    expect(store.progress?.done).toBe(true)
    expect(api.listMaterials).toHaveBeenCalled()
  })

  /**
   * **并发采集要按 `taskId` 分流**：用户连点两次「采集」，
   * 两条进度流的 `job` 一样，只能靠 `taskId` 区分。
   * 第一条流结束**不能**把第二条流也判成结束。
   *
   * **两次采集必须是两个人设**：后端按 ipId 加锁
   * （`acquire_collect_slot`），同一个人设的第二次采集会被直接拒绝。
   * 所以「并发」在生产上必然是**跨人设**的——这条用例按真实场景写。
   */
  it('并发采集时按 taskId 分流，两条流互不干扰', async () => {
    const store = useMaterialStore()
    api.collectMaterials.mockReset()
    api.collectMaterials.mockResolvedValueOnce(taskRow(9)).mockResolvedValueOnce(taskRow(10))

    await store.collect(1)
    await store.collect(2)
    expect(store.runningTaskIds).toEqual([9, 10])

    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    // 说明文字挂在 `expect()` 上：`toBe(expected)` 不收第二个参数。
    expect(store.collecting, '第二条流还在跑，不该退出 collecting').toBe(true)
    expect(store.progressByTask[9].msg).toBe('甲完成')

    handler?.({ job: 'collect_materials', taskId: 10, pct: 100, msg: '乙完成', done: true })
    expect(store.collecting, '两条流都结束了才退出 collecting').toBe(false)
  })

  /**
   * 进度监听**只订阅一次**，所有任务共用。
   *
   * 早先的写法是每次 collect 都退订重订——第二次采集会把第一次的监听退掉，
   * 第一条流�� `done` 永远收不到，转圈永远不消失。
   */
  it('多次采集只订阅一次进度事件', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    await store.collect(1)
    expect(onEvent).toHaveBeenCalledTimes(1)
  })

  /**
   * **退订必须复位状态**：退订之后这些任务的终态永远收不到，
   * 不清 `runningTaskIds` 的话 `collecting` 永久为 true——
   * 转圈永远不消失，而且没有任何报错。
   */
  it('退订后状态要复位，否则转圈永远不消失', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    expect(store.collecting).toBe(true)
    store.stopListening()
    expect(unlisten).toHaveBeenCalled()
    expect(store.runningTaskIds).toEqual([])
    expect(store.collecting).toBe(false)
  })

  /**
   * `onScopeDispose(stopListening)` 那一行必须有人守着。
   *
   * Pinia 的 `$dispose()` 会 `scope.stop()`，从而触发 `onScopeDispose`
   * 里的回调——这是这条注册**唯一**会真正执行的路径
   * （本应用的 pinia 从不被 dispose，组件卸载走不到这里，见 S-3）。
   * 把那行 `onScopeDispose` 删掉，本用例立刻变红。
   */
  it('store 被 dispose 时会退订进度监听', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    store.$dispose()
    expect(unlisten).toHaveBeenCalled()
  })

  /**
   * **订阅在途时退订**：退订发生在 `listen()` resolve 之前时，
   * 那一刻 `unlisten` 还是 null，退订会被**静默丢弃**，
   * 随后订阅照样装上——事件继续往一个没人看的 ref 里写。
   * 用「代」计数器把这次订阅作废。
   *
   * **作废不能是静默的**（F5）：用户点了「采集」却什么都没发生，
   * 按钮像坏了。要给一句中文。
   */
  it('订阅在途时退订，不会留下监听', async () => {
    let resolveListen: (u: () => void) => void = () => {}
    vi.mocked(onEvent).mockImplementationOnce(
      () => new Promise((r) => { resolveListen = r }),
    )
    const store = useMaterialStore()
    const p = store.collect(1)
    // 订阅还没 resolve 就退订
    store.stopListening()
    resolveListen(unlisten)
    await p
    // 这次订阅已经作废，必须被立刻退掉
    expect(unlisten).toHaveBeenCalled()
    // 收不到终态 → 不能把任务算成「正在采集」，否则转圈永远不消失
    expect(store.collecting).toBe(false)
    // 作废不是静默的：要给用户一句中文
    expect(toast).toHaveBeenCalledWith('本次采集已取消: 页面已离开')
    // 订阅没装上 → 不该发起采集
    expect(api.collectMaterials).not.toHaveBeenCalled()
  })

  /**
   * 保存采集源必须真的调到底层 API。
   *
   * 这条守的是一个**静默**的坑：store 里的函数名 `saveSource` 与 import
   * 的 `saveSource` 同名时，函数声明提升会遮蔽 import，
   * `saveSource(source)` 调的是自己 → 无限递归 → 栈溢出。
   * 而栈溢出被 `withToast` 的 catch 吞掉，界面上只显示「保存失败」，
   * **一个请求都没发出去**。
   */
  it('保存采集源会调到底层 API 并刷新列表', async () => {
    const store = useMaterialStore()
    // **输入形状**（`SourceConfigInput`）：没有 `createdAt`——
    // 那是服务端自己填的，不该由前端发过去。
    const src = { id: 0, kind: 'rss', name: '本地源', url: 'https://example.com/feed.xml', category: null, weight: 1, enabled: true }
    const ok = await store.saveSource(src)
    expect(api.saveSource).toHaveBeenCalledWith(src)
    expect(ok).toBe(true)
  })

  /**
   * 删除采集源：Rust 侧返回 `()`（JSON `null`），若 API 层不包一层，
   * `withToast` 返回的就是 `null`，`if (!ok)` 会把**成功**判成失败。
   * 这条钉住「删除成功后 store 必须返回 true」。
   */
  it('删除采集源成功时返回 true 并刷新列表', async () => {
    const store = useMaterialStore()
    const ok = await store.removeSource(3)
    expect(api.deleteSource).toHaveBeenCalledWith(3)
    expect(ok).toBe(true)
    expect(api.listSources).toHaveBeenCalled()
  })

  /**
   * **订阅进度失败不许静默**：点「采集」而进度订阅不上，
   * 用户既看不到提示、也看不到转圈停止——按钮像坏了。
   *
   * 订阅失败时**不发起采集**：没有进度事件就不知道任务何时结束，
   * 转圈会永远转下去——比「这次没采成」更糟。
   */
  it('订阅进度失败时不发起采集，也不进 collecting', async () => {
    vi.mocked(onEvent).mockRejectedValueOnce(new Error('无法订阅事件'))
    const store = useMaterialStore()
    await store.collect(1)
    expect(api.collectMaterials).not.toHaveBeenCalled()
    expect(store.collecting).toBe(false)
  })

  /**
   * **分类快速切换**：两个请求都在飞，先发的可能后到。
   * 旧筛选条件的响应后到时会把列表覆盖掉——界面上
   * 筛选条件与列表内容对不上，而且没有任何报错。
   */
  it('分类快速切换时只认最后一次响应', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    const first = new Promise((r) => { resolveFirst = r })
    api.listMaterials.mockReset()
    api.listMaterials
      .mockImplementationOnce(() => first)
      .mockResolvedValueOnce([row(2, 1, '乙', '避雷内容')])
    const store = useMaterialStore()
    const p1 = store.setCategory(1, '干货素材')
    const p2 = store.setCategory(1, '避雷内容')
    // 第二次先返回
    await p2
    expect(store.materials[0].title).toBe('乙')
    // 第一次这时才返回（过期）
    resolveFirst([row(1, 1, '甲', '干货素材')])
    await p1
    expect(store.materials[0].title).toBe('乙')
    expect(store.category).toBe('避雷内容')
  })

  /**
   * **结束的任务不属于当前人设时不刷新列表**：
   * 后端按 ipId 加锁，「并发两条流」必然是两个人设。
   * 人设甲的任务结束时用户可能正在看人设乙——这时把甲的素材
   * 写进列表，界面上就是「筛选条件是乙、内容是甲」。
   *
   * **前提是「界面正在看谁」**：所以先 `loadMaterials(2)`，
   * 再说「甲的任务结束了」。
   */
  it('结束的任务不属于当前人设时，不刷新列表', async () => {
    const store = useMaterialStore()
    api.collectMaterials.mockReset()
    api.collectMaterials.mockResolvedValueOnce(taskRow(9)).mockResolvedValueOnce(taskRow(10))

    // 界面正在看的是乙
    await store.loadMaterials(2)
    api.listMaterials.mockClear()
    await store.collect(1)
    await store.collect(2)
    // 甲的任务结束，但当前看的是乙
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    expect(api.listMaterials).not.toHaveBeenCalled()
    // 乙的任务结束 → 刷新
    handler?.({ job: 'collect_materials', taskId: 10, pct: 100, msg: '乙完成', done: true })
    expect(api.listMaterials).toHaveBeenCalled()
  })

  /**
   * **F1：采集不能改变「界面上在看谁」。**
   *
   * 早先 `collect()` 会把 `currentIpId` 改成采集目标，于是
   * 「在乙的页面上对甲发起采集」→ 甲的任务结束时守卫 `ip === currentIpId`
   * 成立 → **把甲的素材写进乙的视图**。
   *
   * 「这次采集属于谁」与「界面在看谁」必须是两个量。
   */
  it('在乙的页面上采集甲，结束时不会把甲的素材写进乙的视图', async () => {
    const store = useMaterialStore()
    // 界面正在看的是乙
    await store.loadMaterials(2)
    api.listMaterials.mockClear()
    // 但发起的是甲的采集
    await store.collect(1)
    // 甲的任务结束
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    expect(api.listMaterials, '不能按甲去刷列表').not.toHaveBeenCalled()
  })

  /**
   * **F2：`loading` 的复位守卫必须有人守着。**
   *
   * 两个请求都在飞时，旧的那个先返回——转圈**不能**提前消失，
   * 否则界面上「没有列表在加载了」而实际还有一个请求在飞。
   */
  it('旧列表请求先返回时，转圈不会提前消失', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    let resolveSecond: (v: unknown) => void = () => {}
    // **两个请求都得是挂起的**：只有这样「旧请求先返回」才成立。
    // 第二个若直接 `mockResolvedValueOnce`（已 resolve），它会**先**完成——
    // 于是「转圈还在」这个断言验的就不是「旧请求先返回」了。
    const first = new Promise((r) => { resolveFirst = r })
    const second = new Promise((r) => { resolveSecond = r })
    api.listMaterials.mockReset()
    api.listMaterials
      .mockImplementationOnce(() => first)
      .mockImplementationOnce(() => second)
    const store = useMaterialStore()
    const p1 = store.loadMaterials(1)
    const p2 = store.loadMaterials(2)
    expect(store.loading).toBe(true)
    // 旧请求先返回
    resolveFirst([row(1, 1, '甲')])
    await p1
    expect(store.loading, '还有一个请求在飞，转圈不该提前消失').toBe(true)
    // 最新的请求也返回了
    resolveSecond([row(2, 2, '乙')])
    await p2
    expect(store.loading).toBe(false)
  })

  /**
   * **F3-a：终态可能比 invoke 的返回还早。**
   *
   * 后端先起后台任务、再返回任务记录；一个源都没有时任务瞬间就完成，
   * 于是 `done` 事件比 `collect_materials` 的 resolve 更早到。
   * 这时若还把它算成「正在采集」，转圈就永远不消失。
   */
  it('终态先于任务记录返回时，不卡在正在采集', async () => {
    let resolveCollect: (t: unknown) => void = () => {}
    api.collectMaterials.mockReset()
    api.collectMaterials.mockImplementationOnce(
      () => new Promise((r) => { resolveCollect = r }),
    )
    const store = useMaterialStore()
    // 界面正在看的就是甲
    await store.loadMaterials(1)
    api.listMaterials.mockClear()

    const p = store.collect(1)
    // 等订阅装上、请求发出
    await tick()
    // 终态先到
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    resolveCollect(taskRow(9))
    await p

    expect(store.runningTaskIds, '终态已经来过，不能再算成正在采集').toEqual([])
    expect(store.collecting).toBe(false)
    // 任务可能已经把素材收进来了，列表要刷一次
    expect(api.listMaterials).toHaveBeenCalled()
  })

  /**
   * **F3-b：退订发生在采集请求还在飞的时候。**
   *
   * 收不到终态 → 不能算成「正在采集」；
   * 同时那条「任务→人设」的映射也成了**孤儿**，永远删不掉。
   */
  it('退订发生在采集请求期间时，不把任务算成正在采集', async () => {
    let resolveCollect: (t: unknown) => void = () => {}
    api.collectMaterials.mockReset()
    api.collectMaterials.mockImplementationOnce(
      () => new Promise((r) => { resolveCollect = r }),
    )
    const store = useMaterialStore()
    await store.loadMaterials(1)
    api.listMaterials.mockClear()

    const p = store.collect(1)
    await tick()
    // 退订发生在请求还在飞的时候 → 终态永远收不到
    store.stopListening()
    resolveCollect(taskRow(9))
    await p

    expect(store.runningTaskIds, '收不到终态就不能算成正在采集').toEqual([])
    expect(store.collecting).toBe(false)
    // 孤儿映射不该留着：即便后来收到一条滞留的终态，也不该刷列表
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(api.listMaterials, '孤儿映射不该再刷列表').not.toHaveBeenCalled()
  })

  /**
   * **F4：退订之后，任务→人设的映射要一起清掉。**
   *
   * 退订 = 终态永远收不到 → 那些映射全是孤儿。
   * 不清的话，退订一次就多一批永远删不掉的条目。
   */
  it('退订后不会再因为旧任务刷新列表', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    await store.collect(1)
    api.listMaterials.mockClear()
    store.stopListening()
    // 退订之后不该再收到事件；即便收到（后端重复发终态），
    // 也不该因为那条孤儿映射去刷列表。
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(api.listMaterials).not.toHaveBeenCalled()
  })

  /**
   * **F6：换人设就换分类空间。**
   *
   * 每个���设的分类是各自定义的。把甲的分类带到乙上，
   * 乙的列表会带着一个自己那边不存在的筛选条件去过滤
   * （后端按 category 过滤 → 列表空掉，界面还显示着甲的分类）。
   */
  it('换人设时清掉上一个的分类筛选', async () => {
    const store = useMaterialStore()
    await store.setCategory(1, '干货素材')
    expect(store.category).toBe('干货素材')
    // 切到另一个人设
    await store.loadMaterials(2)
    expect(store.category, '换人设不该带着上一个的分类').toBe(null)
    expect(api.listMaterials).toHaveBeenLastCalledWith(2, null)
  })

  /**
   * **严格守卫必须有人钉住**。
   *
   * 「界面还没加载过任何列表」时，终态到达**不**该刷新列表。
   * 守卫一旦被放宽成 `ip === viewedIpId.value || viewedIpId.value === null`，
   * 「界面在看谁」就变成由**先结束的那个采集任务**决定——
   * 正是 F1 的病根换方向再犯一次。
   *
   * 这条用例验的是**守卫的形状**，不是用户流程
   * （生产里页面一定先 `loadMaterials`，走不到这个状态）。
   */
  it('从未加载过列表时，终态到达不会触发列表加载', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    api.listMaterials.mockClear()
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(api.listMaterials).not.toHaveBeenCalled()
  })

  /**
   * **「已发起但还没拿到任务记录」这段窗口也要有转圈**。
   *
   * `pendingCollects` 负责这段：用户点了采集、任务记录还没回来时，
   * `runningTaskIds` 还是空的——没有它，转圈要等任务记录回来才出现。
   */
  it('任务记录还没回来时就已经在转圈', async () => {
    const store = useMaterialStore()
    let resolveCollect: (t: unknown) => void = () => {}
    api.collectMaterials.mockReset()
    api.collectMaterials.mockImplementationOnce(
      () => new Promise((r) => { resolveCollect = r }),
    )
    const p = store.collect(1)
    await tick()
    // 任务记录还没回来，但用户已经点了采集 → 该在转圈
    expect(store.collecting, '请求在途期间就该在转圈').toBe(true)
    resolveCollect(taskRow(9))
    await p
    expect(store.runningTaskIds).toEqual([9])
    expect(store.collecting).toBe(true)
  })
})
```

### Step 2: 跑测试，确认新用例是红的

```bash
pnpm test -- src/stores/__tests__/material.test.ts
```

Expected: **新加的 6 条用例红**，其余绿。红的条目：

- 「在乙的页面上采集甲，结束时不会把甲的素材写进乙的视图」
- 「旧列表请求先返回时，转圈不会提前消失」
- 「终态先于任务记录返回时，不卡在正在采集」
- 「退订发生在采集请求期间时，不把任务算成正在采集」
- 「退订后不会再因为旧任务刷新列表」
- 「换人设时清掉上一个的分类筛选」
- 「订阅在途时退订，不会留下监听」（新增的 `toast` 断言 → 变红）

### Step 3: 改实现

#### 3a. `src/api/client.ts`：新增 `toastError`

在 `withToast` 函数**下面**追加：

```ts
/**
 * 直接弹一条中文提示（不经 invoke）。
 *
 * `withToast` 只包 invoke 的 promise；「订阅在途时被退订」这种
 * **不是错误、但也不能静默**的情况，需要自己说一句话。
 */
export function toastError(message: string): void {
  messageApi().error(message)
}
```

#### 3b. `src/stores/material.ts`：`currentIpId` → `viewedIpId`

**改 1** —— 声明处（把 `currentIpId` 整段换掉）：

```ts
  /** 当前分类筛选（null = 不限） */
  const category = ref<string | null>(null)
  /**
   * **界面上正在看的人设 id。**
   *
   * 只有 `loadMaterials()` 与 `setCategory()` 会写它，**`collect()` 不写**。
   *
   * **为什么不能和「这次采集属于谁」混成一个量**：
   * 早先只有一个 `currentIpId`，`collect()` 也会写它。于是
   * 「在乙的页面上对甲发起采集」会把 `currentIpId` 改成 1；
   * 甲的任务结束时守卫 `ip === currentIpId` 成立 → 把**甲的素材**
   * 写进**乙的视图**——筛选条件是乙、内容是甲。
   * 「界面在看谁」与「这次采集属于谁」是两个量，必须分开。
   */
  const viewedIpId = ref<number | null>(null)
```

**改 2** —— `stopListening()`：加一行清孤儿映射

```ts
  function stopListening(): void {
    listenGeneration += 1
    runningTaskIds.value = []
    // 退订 = 这些任务的终态我永远收不到 → 「任务→人设」的映射也全是孤儿。
    // 不清掉的话，每退订一次就多一批永远删不掉的条目。
    taskIpById.clear()
    if (unlisten) {
      unlisten()
      unlisten = null
    }
    listening = null
  }
```

**改 3** —— `onProgress()`：守卫比 `viewedIpId`

```ts
    const ip = taskIpById.get(p.taskId)
    taskIpById.delete(p.taskId)
    if (ip !== undefined && ip === viewedIpId.value) void loadMaterials(ip)
```

**改 4** —— `loadMaterials()`：换人设就换分类空间

```ts
  async function loadMaterials(ipId: number): Promise<void> {
    // **换人设就换分类空间**：每个人设的分类是各自定义的，
    // 把甲的分类带到乙上，乙的列表会带着一个自己那边不存在的筛选条件
    // 去过滤（后端按 category 过滤 → 列表空掉，界面还显示着甲的分类）。
    if (viewedIpId.value !== ipId) {
      viewedIpId.value = ipId
      category.value = null
    }
    // **in-flight 保护**：快速切分类时两个请求都在飞，先发的可能后到。
    // 不看序号的话，列表会被**旧筛选条件**的结果覆盖——界面上
    // 筛选条件与列表内容对不上，而且没有任何报错。
    // （仓库里 `stores/ip.ts` 的 `selectSeq` 是同一类问题的先例。）
    const seq = ++materialsSeq
    loading.value = true
    try {
      const list = await withToast(
        listMaterials(ipId, category.value),
        '读取素材列表',
      )
      if (seq !== materialsSeq) return
      if (list) materials.value = list
    } finally {
      // 同理：只有最后一次请求结束时才把 loading 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === materialsSeq) loading.value = false
    }
  }
```

**改 5** —— `setCategory()`：先对齐人设，再设分类

```ts
  async function setCategory(ipId: number, value: string | null): Promise<void> {
    // 先把「正在看的人设」对齐：否则 `loadMaterials` 会以为换了人设，
    // 把刚设好的分类又清掉。
    viewedIpId.value = ipId
    category.value = value
    await loadMaterials(ipId)
  }
```

**改 6** —— `collect()`：不改人设、区分订阅作废、清理孤儿映射

```ts
  async function collect(ipId: number): Promise<void> {
    // **不改 `viewedIpId`**：「这次采集属于谁」和「界面在看谁」是两件事。
    // 记下「发起时的订阅代」：退订发生在下面 await 的期间时，
    // 我们就再也收不到这个任务的终态了，那时不能再把它算成「正在采集」。
    const gen = listenGeneration
    const subscribed = await withToast(ensureListening(), '订阅采集进度')
    if (!subscribed) {
      // **订阅作废 ≠ 订阅失败**：
      // - 订阅失败是真正的故障，`withToast` 已经弹过一句中文；
      // - 订阅作废是「页面在订阅 resolve 之前就离开了」。
      // 两者都用 false/null 表示，调用方分不清，所以这里补一句中文。
      if (gen !== listenGeneration) toastError('本次采集已取消: 页面已离开')
      return
    }
    pendingCollects.value += 1
    try {
      const task = await withToast(collectMaterials(ipId), '触发采集')
      if (!task) return
      // 记下这次采集属于哪个人设——终态到来时按它决定刷哪份列表。
      taskIpById.set(task.id, ipId)
      if (finishedTaskIds.has(task.id)) {
        // **终态可能比 invoke 返回先到**（后端先起后台任务、再返回任务记录，
        // 一个源都没有时任务瞬间就完成了）。这时不能再把它算成「正在采集」，
        // 否则转圈永远不消失；反过来要把列表刷一次（任务可能已经收进素材了）。
        finishedTaskIds.delete(task.id)
        taskIpById.delete(task.id)
        if (ipId === viewedIpId.value) void loadMaterials(ipId)
      } else if (gen === listenGeneration) {
        runningTaskIds.value = [...runningTaskIds.value, task.id]
      } else {
        // 退订发生在 await 期间 → 终态永远收不到 → 这条映射是孤儿，
        // 留着就再也删不掉。
        taskIpById.delete(task.id)
      }
      await loadTasks()
    } finally {
      pendingCollects.value -= 1
    }
  }
```

**改 7** —— import 行：

```ts
import { toastError, withToast } from '../api/client'
```

### Step 4: 跑测试，确认全绿

```bash
pnpm typecheck
pnpm test
```

Expected: `pnpm typecheck` 零错误；`pnpm test` **Test Files 5 passed / Tests 39 passed**
（原来 31 条 + 本轮新增 6 条 + 复审后补的 2 条回归网）。

### Step 5: 变异测试（这一步不能省）

**Task 11b 的教训**：「加了守卫」不等于「守卫有人守」。逐条把修复改回去，
确认对应的用例变红（**改完立刻改回来**）：

| 变异 | 预期变红的用例 |
|---|---|
| `loadMaterials()` 里 `if (seq === materialsSeq) loading.value = false` → 无条件赋值 | 「旧列表请求先返回时，转圈不会提前消失」 |
| `collect()` 里 `if (finishedTaskIds.has(task.id))` → 恒假 | 「终态先于任务记录返回时，不卡在正在采集」 |
| `collect()` 里 `else if (gen === listenGeneration)` → 恒真 | 「退订发生在采集请求期间时，不把任务算成正在采集」 |
| `collect()` 里 else 分支的 `taskIpById.delete(task.id)` 删掉 | 「退订发生在采集请求期间时……」（同一条里的孤儿映射断言） |
| `stopListening()` 里 `taskIpById.clear()` 删掉 | 「退订后不会再因为旧任务刷新列表」 |
| `collect()` 里补一句 `viewedIpId.value = ipId` | 「在乙的页面上采集甲，结束时不会把甲的素材写进乙的视图」 |
| `loadMaterials()` 里 `category.value = null` 删掉 | 「换人设时清掉上一个的分类筛选」 |
| `collect()` 里 `toastError(...)` 删掉 | 「订阅在途时退订，不会留下监听」 |
| `onProgress()` 里守卫放宽回 `\|\| viewedIpId.value === null`（**被否决的形式**） | 「从未加载过列表时，终态到达不会触发列表加载」 |
| `collect()` 里 `pendingCollects.value += 1` 改成恒假 | 「任务记录还没回来时就已经在转圈」 |

> **恒假/恒真改写优于整块删除**：删掉整块会让变量变成「未使用」，
> TS 报错会把「变异」和「编译失败」混在一起，看不出是哪一条用例红的。
> 用 `&& listenGeneration < 0` 这类恒假条件，**每条变异都该只红 1 条**。

**变异后工作区必须恢复干净**：`git diff` 为空、`git status` 干净。

### Step 6: 同步计划里的代码块

```bash
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md --check
```

Expected: `--check` 退出码 0（Task 11 的 Create 块被换成仓库里的新内容）。

> **只同步 Create 块**：本节的代码块标的是 `Modify`，**不会被同步**。

### Step 7: 提交

```bash
git add src/stores/material.ts src/stores/__tests__/material.test.ts src/api/client.ts
git commit -m "fix(ui): 拆开界面人设与采集人设，补齐守卫回归网并清理孤儿映射"
```

---

## Task 12: `src/pages/Materials.vue` + 落 CSP

**CSP 必须先落**（见「开工前必须知道的十条」第 1 条）。S2 开始渲染**来自互联网的标题与摘要**，
CSP 是这一层唯一的防线。

**不渲染可点击的外部链接**：外部 URL 只以纯文本显示。理由有二——
一是 webview 里点外链可能被导航走（把应用页面替换成别人的站点）；
二是 CSP 下外链的行为在不同平台上不一致。复制链接用不着点。

**Files:**
- Modify: `src/pages/Materials.vue`（整页替换）
- Modify: `src-tauri/tauri.conf.json`（加 CSP）

- [ ] **Step 1: 先落 CSP**

`src-tauri/tauri.conf.json` 的 `app.security` 改成：

```json
    "security": {
      "csp": "default-src 'self'; connect-src ipc: http://ipc.localhost; img-src 'self' data: asset: http://asset.localhost; style-src 'self' 'unsafe-inline'; script-src 'self'",
      "devCsp": "default-src 'self'; connect-src ipc: http://ipc.localhost ws://localhost:1420 ws://127.0.0.1:1420 ws://localhost:1421 ws://127.0.0.1:1421; img-src 'self' data: asset: http://asset.localhost; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline' 'unsafe-eval'"
    }
```

> **`devCsp` 里为什么有 1420**：`vite.config.ts` 的 `server.port = 1420`，
> HMR 的 WebSocket 默认就走在**同一个端口**（`ws://localhost:1420`）。
> 1421 只在设了 `TAURI_DEV_HOST` 时才启用。少放行 1420 → 本机 `pnpm tauri dev`
> 的热更新连不上，控制台只报一条 CSP 错，很容易查不到根因。
>
> **生产 `csp` 不用放行 ws**：生产不走 Vite dev server，没有 HMR。
>
> **`script-src 'self'` 够用**：Tauri 的 IPC 引导脚本是 webview 的
> document-start 注入脚本（`initialization_script`），**不受页面 CSP 约束**；
> 前端产物是 `<script type="module" src=...>`，`'self'` 覆盖得住。

- [ ] **Step 2: 写页面**

整页替换 `src/pages/Materials.vue`：

```vue
<script setup lang="ts">
import { computed, h, onMounted, onUnmounted, ref, watch } from 'vue'
import {
  NButton, NCard, NDataTable, NEmpty, NForm, NFormItem, NInput,
  // **NInputNumber 不能漏**：模板里用了 `<n-input-number>`（权重输入）。
  // `<script setup>` 里没 import 的组件，Vue 会当成**未知原生标签**处理——
  // 不报错、也不渲染，页面上那一栏是空的，而 `vue-tsc` **不会**报这个错。
  NInputNumber,
  NPopconfirm, NProgress, NSelect, NSpace, NSpin, NSwitch, NTag, NText,
} from 'naive-ui'
import type { DataTableColumns } from 'naive-ui'
import { useIpStore } from '../stores/ip'
import { useMaterialStore } from '../stores/material'
import { MATERIAL_CATEGORIES } from '../types/models'
import type { Material, SourceConfig } from '../types/models'

const ip = useIpStore()
const mat = useMaterialStore()

/** 人设下拉项。素材是挂在人设下面的，所以先要有人设。 */
const ipOptions = computed(() =>
  ip.ips.map((p) => ({ label: p.name || `未命名 #${p.id}`, value: p.id })),
)

/** 分类筛选项：「全部」+ 五个桶。 */
const categoryOptions = computed(() => [
  { label: '全部分类', value: '' },
  ...MATERIAL_CATEGORIES.map((c) => ({ label: c, value: c })),
])

/** 手动录入的表单草稿。 */
const draft = ref({ title: '', content: '', url: '', category: null as string | null })

/**
 * 新采集源的表单草稿。
 *
 * **权重是 `number | null` 而不是 `number`**：naive-ui 的 `NInputNumber`
 * 的 `onUpdateValue` 签名是 `(value: number | null) => void`（用户清空输入框
 * 时给 `null`）。`v-model` 会把这个值原样写回草稿，类型写成 `number`
 * 的话 `vue-tsc` 会报「`number | null` 不能赋给 `number`」。
 * 落库前用 `?? 1.0` 兜回默认值。
 */
const sourceDraft = ref<{ name: string; url: string; weight: number | null }>({
  name: '',
  url: '',
  weight: 1.0,
})

/** 分类 → NTag 的颜色。 */
function categoryType(c: string | null): 'default' | 'info' | 'success' | 'warning' | 'error' {
  switch (c) {
    case '避雷内容':
      return 'error'
    case '用户痛点':
      return 'warning'
    case '争议话题':
      return 'info'
    case '热点选题':
      return 'success'
    default:
      return 'default'
  }
}

const columns: DataTableColumns<Material> = [
  { title: '标题', key: 'title', minWidth: 260 },
  {
    title: '分类',
    key: 'category',
    width: 110,
    render: (row) =>
      h(
        NTag,
        { size: 'small', type: categoryType(row.category), bordered: false },
        { default: () => row.category ?? '未分类' },
      ),
  },
  {
    title: '热度',
    key: 'hotScore',
    width: 90,
    // 未打分 ≠ 0 分，要区分显示
    render: (row) => (row.hotScore == null ? '未打分' : row.hotScore.toFixed(2)),
  },
  {
    title: '来源',
    key: 'source',
    width: 80,
    render: (row) =>
      row.source === 'rss' ? 'RSS' : row.source === 'manual' ? '手动' : row.source,
  },
  {
    title: '发布时间',
    key: 'publishedAt',
    width: 160,
    render: (row) => row.publishedAt ?? '—',
  },
  {
    title: '地址',
    key: 'url',
    minWidth: 200,
    // 纯文本显示，不做成可点链接——见本任务的说明
    render: (row) => (row.url ? row.url.slice(0, 80) : '—'),
  },
]

/** 当前人设 id。有人设才谈得上素材。 */
const currentIpId = computed(() => ip.currentId)

/** 重新拉素材。 */
async function reload() {
  if (currentIpId.value == null) return
  await mat.loadMaterials(currentIpId.value)
}

/** 切换分类筛选。 */
async function onCategory(value: string | number | null) {
  if (currentIpId.value == null) return
  await mat.setCategory(currentIpId.value, value === '' || value == null ? null : String(value))
}

/** 切换人设。 */
function onIpChange(value: string | number | null) {
  if (value == null) return
  void ip.select(Number(value))
}

/** 手动录入。 */
async function onAdd() {
  if (currentIpId.value == null) return
  const ok = await mat.add(currentIpId.value, {
    title: draft.value.title,
    content: draft.value.content || null,
    url: draft.value.url || null,
    category: draft.value.category,
  })
  if (ok) {
    draft.value = { title: '', content: '', url: '', category: null }
  }
}

/** 触发采集。 */
async function onCollect() {
  if (currentIpId.value == null) return
  await mat.collect(currentIpId.value)
}

/** 新建采集源。 */
async function onAddSource() {
  // **权重兜底**：`NaN` 经 `JSON.stringify` 会变成 `null`，
  // 后端 `Option<f64>` 收到 `null` = 「没传」→ 落库用默认值，
  // 用户填的权重被**静默**丢掉。非有限的数一律按 1.0 处理。
  const w = sourceDraft.value.weight
  const weight = w != null && Number.isFinite(w) ? w : 1.0
  const ok = await mat.saveSource({
    id: 0,
    kind: 'rss',
    name: sourceDraft.value.name,
    url: sourceDraft.value.url,
    category: null,
    weight,
    enabled: true,
  })
  if (ok) {
    sourceDraft.value = { name: '', url: '', weight: 1.0 }
  }
}

/**
 * 切换采集源的启用状态（= 一键停用）。
 *
 * **只发 `id` 与 `enabled`**——后端的输入类型是「没传的字段 = 不改它」。
 * 若把列表里的整行实体发过去（`{ ...row, enabled }`），
 * 后端会把**缺省字段补成默认值**——用户刚停用的源会默默变回启用。
 */
async function onToggleSource(row: SourceConfig, enabled: boolean) {
  await mat.saveSource({ id: row.id, enabled })
}

/** 删除采集源。 */
async function onDeleteSource(row: SourceConfig) {
  await mat.removeSource(row.id)
}

onMounted(async () => {
  await ip.loadIps()
  if (ip.ips.length > 0) {
    await ip.select(ip.ips[0].id)
  }
  await mat.loadSources()
  await reload()
})

// 切换人设后重新拉素材
watch(currentIpId, () => void reload())

/**
 * 页面卸载时退订进度监听。
 *
 * **为什么必须在这里做**：store 里的 `onScopeDispose` 只在 `store.$dispose()`
 * 时才触发，而本应用的 pinia 从不被 dispose（`main.ts` 只
 * `app.use(createPinia())`，没有人调 `pinia.dispose()` 或 `$dispose()`）——
 * 所以**组件卸载走不到那条注册**。真正的卸载清理只有页面能做。
 *
 * `stopListening()` 会一并复位 `runningTaskIds`：退订之后那些任务的终态
 * 永远收不到，不复位的话转圈会永远转下去。
 *
 * 重新进页面时不用管订阅：下一次点「采集」会由 store 里的
 * `ensureListening()` 重新订阅（`unlisten` 已经是 null）。
 */
onUnmounted(() => mat.stopListening())
</script>

<template>
  <n-space vertical size="large">
    <n-card title="素材库" :bordered="false">
      <template #header-extra>
        <n-space align="center">
          <n-select
            v-if="ipOptions.length"
            :value="ip.currentId"
            :options="ipOptions"
            placeholder="选择人设"
            style="width: 200px"
            @update:value="onIpChange"
          />
          <n-select
            :value="mat.category ?? ''"
            :options="categoryOptions"
            style="width: 140px"
            @update:value="onCategory"
          />
          <n-button size="small" type="primary" :loading="mat.collecting" @click="onCollect">
            采集
          </n-button>
        </n-space>
      </template>

      <n-space vertical size="medium">
        <n-progress
          v-if="mat.progress"
          type="line"
          :percentage="mat.progress.pct"
          :status="mat.progress.done ? 'success' : 'default'"
          :processing="!mat.progress.done"
        />
        <n-text v-if="mat.progress" depth="3">{{ mat.progress.msg }}</n-text>

        <n-spin :show="mat.loading">
          <n-data-table
            v-if="mat.materials.length"
            :columns="columns"
            :data="mat.materials"
            :row-key="(row: Material) => row.id"
            size="small"
            :max-height="420"
          />
          <n-empty v-else description="还没有素材。点「采集」从订阅源抓，或在下方手动录入。" />
        </n-spin>
      </n-space>
    </n-card>

    <n-card title="手动录入素材" :bordered="false">
      <n-form label-placement="top">
        <div style="display: grid; grid-template-columns: 1fr 1fr; gap: 0 24px">
          <n-form-item label="标题">
            <n-input
              v-model:value="draft.title"
              placeholder="例：一次线上故障的复盘"
            />
          </n-form-item>
          <n-form-item label="分类（留空则自动判定）">
            <n-select
              v-model:value="draft.category"
              :options="categoryOptions.slice(1)"
              clearable
              placeholder="自动判定"
            />
          </n-form-item>
          <n-form-item label="原文地址（可留空）">
            <n-input v-model:value="draft.url" placeholder="https://" />
          </n-form-item>
          <n-form-item label="正文 / 摘要">
            <n-input
              v-model:value="draft.content"
              type="textarea"
              :autosize="{ minRows: 2, maxRows: 6 }"
              placeholder="素材内容"
            />
          </n-form-item>
        </div>
        <n-button type="primary" :disabled="!draft.title.trim()" @click="onAdd">
          录入
        </n-button>
      </n-form>
    </n-card>

    <n-card title="采集源" :bordered="false">
      <n-form inline label-placement="left">
        <n-form-item label="名称">
          <n-input v-model:value="sourceDraft.name" placeholder="例：阮一峰周刊" style="width: 180px" />
        </n-form-item>
        <n-form-item label="地址">
          <n-input v-model:value="sourceDraft.url" placeholder="https://example.com/feed.xml" style="width: 300px" />
        </n-form-item>
        <n-form-item label="权重">
          <n-input-number v-model:value="sourceDraft.weight" :min="0.1" :max="3" :step="0.1" />
        </n-form-item>
        <n-form-item>
          <n-button
            type="primary"
            :disabled="!sourceDraft.name.trim() || !sourceDraft.url.trim()"
            @click="onAddSource"
          >
            添加
          </n-button>
        </n-form-item>
      </n-form>

      <n-space vertical size="small">
        <n-space v-if="mat.sources.length === 0" align="center">
          <n-text depth="3">还没有采集源</n-text>
        </n-space>
        <n-space v-for="s in mat.sources" :key="s.id" align="center" size="small">
          <n-text>{{ s.name }}</n-text>
          <n-text depth="3" style="font-size: 12px">{{ s.url }}</n-text>
          <n-tag size="small" :bordered="false">权重 {{ s.weight.toFixed(1) }}</n-tag>
          <n-switch
            :value="s.enabled"
            size="small"
            @update:value="(v: boolean) => onToggleSource(s, v)"
          />
          <n-popconfirm @positive-click="onDeleteSource(s)">
            <template #trigger>
              <n-button size="small" quaternary type="error">删除</n-button>
            </template>
            删除采集源「{{ s.name }}」？
          </n-popconfirm>
        </n-space>
      </n-space>
    </n-card>
  </n-space>
</template>
```

- [ ] **Step 3: 跑类型检查与构建**

```bash
pnpm typecheck
pnpm build
pnpm test
```

Expected: 零错误；构建成功；**Test Files 5 passed / Tests 39 passed**
（改页面不该动到已有用例）。

> **本仓库没有组件测试**：vitest 的 `environment: 'node'`，jsdom 坏掉了，
> 所以 `src/pages/**` 一律**没有**测试。本任务的验收是 `typecheck` + `build`，
> **不要**为了「没测试」而认为任务没做完。

> **页面必须满足 store 的两条契约**（Task 11c 复审明确点名）：
> 1. **`collect()` 之前必须已经 `loadMaterials()` 过同一个人设**——store 里
>    「任务结束时要不要刷新列表」的守卫是严格的 `ip === viewedIpId.value`，
>    而 `viewedIpId` 只由 `loadMaterials()` / `setCategory()` 写。
>    页面 `onMounted` 里的 `await reload()` 已保证这一点，**别改这个顺序**。
> 2. **页面卸载必须 `mat.stopListening()`**——本应用的 pinia 从不被 dispose，
>    组件卸载走不到 store 的 `onScopeDispose` 注册，页面是唯一能做卸载清理的地方。

- [ ] **Step 4: 提交**

```bash
git add src/pages/Materials.vue src-tauri/tauri.conf.json
git commit -m "feat(ui): 素材库页面；落 CSP 防线"
```

---

## Task 12b: Task 12 代码质量评审的修复轮 —— 人设不串、列表不残留、进度条不空转

Task 12 的**规格评审通过**（页面与计划逐字一致），但**代码质量评审**提了 3 条必改 + 2 条该改。
这一轮把它们修掉，并给能在 store 层测的部分补上回归网。

### 评审结论

| # | 位置 | 问题 | 触发条件 | 后果 |
|---|---|---|---|---|
| F1 | `Materials.vue` `onMounted` | 无条件 `select(ips[0].id)`，把全局 `ip.currentId` 改回**最早建**的那个人设 | 用户刚在「人设配置」页建好第 2 个人设并保存（`ip.save()` 把 `currentId` 设成新 id），再点「素材库」 | **采集落进别人的人设名下**；`select()` 还会写 `draft` → 「人设配置」页**没保存的草稿被冲掉** |
| F2 | `stores/material.ts` `loadMaterials` | 切人设后请求失败时，**上一个人设的素材**继续挂在列表里 | 切人设 → `loadMaterials(B)` 失败（采集正写库时 `SQLITE_BUSY` 是常态） | 表格里是 A 的素材，下拉却是 B ——「筛选条件是乙、内容是甲」 |
| F3 | `stores/material.ts` `stopListening` | 退订只复位 `runningTaskIds`，**没复位 `progress`** | 点「采集」→ 任务在跑 → 切到别的页面 | 回到素材库页，进度条**永远转下去**（`:processing="!progress.done"`），那轮的汇总数字**永远看不到**，且**没有任何报错** |
| F4 | `Materials.vue` | 没人设时，「采集」「录入」「分类」全是**静默无反应**，空状态却还在教用户「点采集」 | 全新安装直接进 `/materials` | 用户照做，界面毫无反应，像是应用坏了 |
| F5 | `stores/material.ts` `progress` | 进度是**全局一个槽位**，不按人设分 | 切人设后，上一轮采集的进度条还留在屏幕上 | 进度文案与下面的列表对不上；连点两次采集时，第二次一开始还显示上一轮的 100% 成功态 |

**F1 有一个同类点**：`src/pages/IpProfile.vue` 的 `onMounted` 里是**一模一样**的写法
（`store.select(store.ips[0].id)`）——那边后果更重（表单会切到第 1 个人设，
用户对第 2 个人设的**未保存修改**被丢掉）。两处一起修。

> **F1 的根因在「强制选一个默认项」这件事本身，不在页面。**
> 所以把判断挪进 store：`ensureSelected()`——**已有合法选中就什么都不做**，
> 只有「一个都没选」或「选中的那个人设已经不在了」才挑默认项。
> 这样两个页面共用一条规则，也才有地方写测试。

### 修完之后「界面在看谁 / 这次采集属于谁」仍然分得开

`ensureSelected()` **不动** `viewedIpId`（那是 material store 的东西），
只管 `ip.currentId` 与 `ip.draft`。Task 11c 那条「`collect()` 不写 `viewedIpId`」的约定**不受影响**。

### Files:

- Modify: `src/stores/ip.ts`（加 `ensureSelected()`）
- Modify: `src/stores/material.ts`（列表清空、进度复位、进度归属）
- Modify: `src/pages/Materials.vue`（用 `ensureSelected()`、空状态、进度前缀）
- Modify: `src/pages/IpProfile.vue`（用 `ensureSelected()`）
- Modify: `src-tauri/tauri.conf.json`（CSP 加固）
- Modify: `src/stores/__tests__/ip.test.ts`（+3 条）
- Modify: `src/stores/__tests__/material.test.ts`（+6 条）

- [ ] **Step 1: 先写会失败的用例**

`src/stores/__tests__/ip.test.ts` 加 3 条（钉 `ensureSelected` 的三条分支）：

```
① 已有合法选中 → ensureSelected 不再发请求（getIpProfile 不被调用），currentId 不变
② currentId 为 null → 选中 ips[0]（currentId 变成 ips[0].id）
③ currentId 指向已不存在的人设（ips 里没有它）→ 选中 ips[0]
```

`src/stores/__tests__/material.test.ts` 加 6 条：

```
④ 切人设时旧素材立刻清空：loadMaterials(2) 发出后（响应还没回来）列表里已没有甲的行
⑤ 切人设且加载失败时列表不残留：loadMaterials(2) 被 reject → 列表里没有甲的行
⑥ 同一人设加载失败时保留旧列表：loadMaterials(1) 被 reject → 甲的行还在
⑦ 退订后进度被复位：收到一条进度事件 → stopListening() → progress 为 null
⑧ 新一轮采集开始时上一轮的进度被清掉：先收到一条 done=true → 再 collect() → progress 为 null
⑨ 进度事件记下它属于哪个人设：甲的采集事件 → progressIpId === 甲的 id
```

- [ ] **Step 2: 跑测试确认红**

```bash
pnpm test
```

Expected: **新增的 9 条红**（`ensureSelected` 还不存在、列表还不清、进度还没复位、归属还没有）。

- [ ] **Step 3: 改实现**

**`src/stores/ip.ts`** —— 在 `select()` 之后加：

```ts
  /**
   * 确保当前有一个人设被选中。
   *
   * **已有合法选中就什么都不做。**
   *
   * 早先两个页面都在 `onMounted` 里无条件 `select(ips[0].id)`——
   * `ips` 是按 id 升序排的，`ips[0]` 是**最早建的那个**。于是：
   * - 用户刚在「人设配置」页建好第 2 个人设并保存（`save()` 把
   *   `currentId` 设成新 id），再打开「素材库」，人设却切回了第 1 个；
   * - 更糟的是**采集也跟着落到第 1 个人设名下**——素材串到别人的人设下；
   * - 而 `select()` 还会写 `draft` 并触发一次预览请求，
   *   所以「人设配置」页里**没保存的草稿**会被冲掉。
   *
   * 所以：**只有「一个都没选」或「选中的那个人设已经不在了」才挑默认项。**
   */
  async function ensureSelected(): Promise<void> {
    const alive = currentId.value != null && ips.value.some((p) => p.id === currentId.value)
    if (alive) return
    if (ips.value.length > 0) await select(ips.value[0].id)
  }
```

并把它加进 `return { ... }`（公开 API 多一个方法）。

**`src/stores/material.ts`** —— 三处：

① `loadMaterials()` 里换人设时**立刻清空列表**：

```ts
    if (viewedIpId.value !== ipId) {
      viewedIpId.value = ipId
      category.value = null
      // **换人设立刻清空列表**：列表里若还留着上一个人设的素材，
      // 而下拉已经切到新人设，界面上就是「筛选条件是乙、内容是甲」。
      // 清空要**趁在请求之前**：请求失败时列表不会更新，
      // 旧行会一直赖着——那正是本条要防的错位。
      materials.value = []
    }
```

② `setCategory()` 里换分类时清空：

```ts
  async function setCategory(ipId: number, value: string | null): Promise<void> {
    const changed = category.value !== value
    // 先把「正在看的人设」对齐：否则 `loadMaterials` 会以为换了人设，
    // 把刚设好的分类又清掉。
    viewedIpId.value = ipId
    category.value = value
    // **换分类也清空列表**：筛选条件已经变了，列表里留着上一个
    // 筛选条件的行，界面上就是「筛选条件与内容对不上」。
    if (changed) materials.value = []
    await loadMaterials(ipId)
  }
```

③ 进度：加归属、复位、清空。

```ts
  /**
   * 当前这条进度**属于哪个人设**。
   *
   * `progress` 只有一个槽位、不分人设：切到别的人设后，
   * 上一轮采集的进度条还留在屏幕上，与下面的列表对不上。
   * 记下归属，页面就能标出「这是别人的人设在采」。
   */
  const progressIpId = ref<number | null>(null)
```

`onProgress()` 开头：

```ts
  function onProgress(p: Progress): void {
    progress.value = p
    // **记下这条进度属于哪个人设**（任务→人设的映射在终态之前一直留着，
    // 终态那条事件才把它删掉）。拿不到就是「不知道」——
    // 终态先于 invoke 返回时就会这样。
    progressIpId.value = taskIpById.get(p.taskId) ?? null
    progressByTask.value = { ...progressByTask.value, [p.taskId]: p }
```

`stopListening()` 里加两行：

```ts
    // **进度也要复位**：退订之后那些任务的终态**永远收不到**，
    // 留着 `progress` 就是留着一条「正在采集：XXX」的中间态，
    // 页面上的进度条会**永远转下去**（`:processing="!progress.done"`），
    // 而且那轮的汇总（处理几个源、抓到几条）永远看不到——
    // 两条都发生在用户离开页面之后，且**没有任何报错**。
    progress.value = null
    progressIpId.value = null
    progressByTask.value = {}
```

`collect()` 开头加一行：

```ts
    // **新一轮采集开始：把上一轮留下的进度清掉**。
    // 不清的话，第二次点「采集」之后、第一条新事件到达之前，
    // 进度条一直显示上一轮的 100% 成功态——看着像已经采完了。
    progress.value = null
```

并把 `progressIpId` 加进 `return { ... }`。

**`src/pages/Materials.vue`** —— 三处：

① `onMounted`：

```ts
onMounted(async () => {
  await ip.loadIps()
  // **不要无条件选默认人设**：`ips[0]` 是最早建的那个。
  // 用户刚建好第 2 个人设、回到本页却被打回第 1 个 →
  // 采集落进别人的人设名下，那边没保存的草稿也被冲掉。
  // `ensureSelected()` 只在「一个都没选」或「选中的已不存在」时才挑默认项。
  await ip.ensureSelected()
  await mat.loadSources()
  await reload()
})
```

② 进度文案带上归属：

```ts
/**
 * 进度文案。
 *
 * **进度是全局的一个槽位、不分人设**：切到别的人设后，
 * 上一轮采集的进度还留在屏幕上。这里标出它是**谁的人设**在采，
 * 免得与下面的列表对不上。
 */
const progressText = computed(() => {
  const p = mat.progress
  if (!p) return ''
  const owner = mat.progressIpId
  if (owner == null || owner === currentIpId.value) return p.msg
  const name = ipOptions.value.find((o) => o.value === owner)?.label
  return name ? `${name}：${p.msg}` : p.msg
})
```

模板里把 `<n-text v-if="mat.progress" depth="3">{{ mat.progress.msg }}</n-text>`
改成 `<n-text v-if="mat.progress" depth="3">{{ progressText }}</n-text>`。

③ 没人设时不静默：

```ts
/**
 * 空状态的文案。
 *
 * **没人设的时候不能还在教用户「点采集」**——采集与录入都要有人设，
 * 没有的话点了**什么都不会发生**（函数直接 return）。
 */
const emptyDescription = computed(() =>
  ipOptions.value.length === 0
    ? '还没有人设。先到「人设配置」建一个，才能采集与录入素材。'
    : '还没有素材。点「采集」从订阅源抓，或在下方手动录入。',
)
```

模板：「采集」按钮加 `:disabled="currentIpId == null"`；分类下拉加
`:disabled="currentIpId == null"`；`<n-empty v-else :description="emptyDescription" />`。

**`src/pages/IpProfile.vue`** —— `onMounted` 里：

```ts
onMounted(async () => {
  await store.loadIps()
  // **不要无条件选默认人设**（理由同 `stores/ip.ts` 的 `ensureSelected` 注释）：
  // 那样会把用户切回最早建的那个人设，并冲掉**没保存的草稿**。
  await store.ensureSelected()
})
```

**`src-tauri/tauri.conf.json`** —— CSP 加固（两条都加）：

`base-uri` 与 `form-action` **不从 `default-src` 回落**，所以现在其实是放开的。
`index.html` 里没有 `<base>` 标签、也没有任何表单提交 → 收紧不会坏。

```json
    "security": {
      "csp": "default-src 'self'; base-uri 'none'; form-action 'none'; object-src 'none'; connect-src ipc: http://ipc.localhost; img-src 'self' data: asset: http://asset.localhost; style-src 'self' 'unsafe-inline'; script-src 'self'",
      "devCsp": "default-src 'self'; base-uri 'none'; form-action 'none'; object-src 'none'; connect-src ipc: http://ipc.localhost ws://localhost:1420 ws://127.0.0.1:1420 ws://localhost:1421 ws://127.0.0.1:1421; img-src 'self' data: asset: http://asset.localhost; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline' 'unsafe-eval'"
    }
```

**`src/pages/Materials.vue`** 的标题列加截断（互联网来的标题可能很长）：

```ts
  { title: '标题', key: 'title', minWidth: 260, ellipsis: { tooltip: true } },
```

- [ ] **Step 4: 跑测试确认全绿**

```bash
pnpm test
pnpm typecheck
pnpm build
```

Expected: **Test Files 5 passed / Tests 48 passed**（39 + 9）；typecheck 零错误；构建成功。

- [ ] **Step 5: 变异测试**

每条守卫都要**亲眼看到它变红**。改实现 → 跑测试 → 看红 → 改回来：

| # | 变异 | 必须变红的用例 |
|---|---|---|
| 1 | `ensureSelected` 里删掉 `if (alive) return`（= **总是重选**） | ip ① |
| 2 | `ensureSelected` 里把 `alive` 改成恒真（= **永远不重选**） | ip ②、③ |
| 3 | `ensureSelected` 里把 `alive` 改成恒假（= **总是重选**，与 1 同义） | ip ① |
| 4 | `loadMaterials` 里删掉 `materials.value = []` | material ④、⑤ |
| 5 | `setCategory` 里删掉 `if (changed) materials.value = []` | material ⑥ |
| 6 | `stopListening` 里删掉 `progress.value = null` | material ⑦ |
| 7 | `collect()` 里删掉 `progress.value = null` | material ⑧ |
| 8 | `onProgress` 里把 `progressIpId.value = ...` 改成恒 null | material ⑨ |

> **变异 1 与 3 是同一个变异**（都等于「总是重选」），红集**必然**相同——
> 同一份实现 + 同一批用例，不可能一个只红 ①、另一个只红 ③。
> 变异 2 与它们相反（永远不重选），所以 ② 与 ③ **一起**红。
>
> **变异 4 红两条是对的**：④（换人设后立刻清空）与 ⑤（切人设失败时不残留）
> 钉的是**同一行守卫**的两个场景——两个场景都靠那一行。
> 这不是「用例写重了」，是那一行本来就守着两件事。

> **不许靠删用例来让变异通过**。变红数与预期不符时，**先分清是「预期表写错了」
> 还是「用例没钉住要害」**：前者改预期表，后者改用例——**不是改实现**。
> 也不要为了让数字对上而删断言。

- [ ] **Step 6: 同步计划**

```bash
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md --check
```

> 本节的代码块都挂在 `Modify:` 标记下 → 同步脚本**跳过**它们
> （`Modify` 的代码块是局部的、逐步演进的，整文件替换会把别的内容抹掉）。

- [ ] **Step 7: 提交**

```bash
git add src/stores/ip.ts src/stores/material.ts src/pages/Materials.vue src/pages/IpProfile.vue src-tauri/tauri.conf.json src/stores/__tests__/ip.test.ts src/stores/__tests__/material.test.ts
git commit -m "fix(ui): 人设不串、列表不残留、进度条不空转"
```

> **不许用 `git add -A`**——显式列路径。

---

## Task 12c: Task 12b 复审的最后一轮 —— 新建中的草稿、终态归属、跑完的汇总

Task 12b 的**复审**结论：上一轮 5 条里 **F2/F4/F5 修干净了**，F1 修好了主体但**残留一个缺口**，
F3 修掉了「进度条永远转」但把「那轮汇总永远看不到」换了个形式。另有 3 条建议一并处理。

| # | 问题 | 后果 | 修法 |
|---|---|---|---|
| G1 | 「**新建中**」的未保存草稿仍被 `ensureSelected()` 冲掉 | 用户点「新建」→ 输入名字 → **不保存** → 切到别的页面 → 回来草稿没了，表单变回最早建的那个人设 | store 加一个 `draftingNew` 标记；`ensureSelected()` 见到它就**什么都不做** |
| G2 | 「**跑完**」的那轮汇总被 `stopListening()` 一起丢弃 | 采集完成（进度条显示「处理 N 个源，抓到 M 条」）→ 切走再回来 → **汇总没了**（改前它是留在 store 里能跨导航看到的）——F3 只是从「永远转」换成了「什么都没有」 | `stopListening()` **只复位「还没跑完」的**进度；跑完的那条是**结果**，留着 |
| G3 | 终态事件的「**归属**」没有任何用例钉住 | 把 `progressIpId` 的赋值挪到 `taskIpById.delete` 之前/之后，终态摘要会**静默丢掉人设前缀**，48 条全绿、没人发现 | 加一条用例，钉终态那条事件的归属 |
| G4 | 有人设但**当前没选中**时，空状态在教用户「点采集」，而采集按钮是**禁用**的 | 用户照做，界面毫无反应 | 空状态加第三种情况 |

> **G1 不是本轮引入的倒退**（改前那句无条件 `select(ips[0].id)` 一样会冲），
> 但 F1 的诉求原文是「「人设配置」页**没保存的草稿**被冲掉」——
> 「编辑已有的人设」那一种修好了，「新建态」这一种还中招，所以补上。

### Files:

- Modify: `src/stores/ip.ts`（`draftingNew` 标记）
- Modify: `src/stores/material.ts`（`stopListening` 只复位未跑完的进度）
- Modify: `src/pages/Materials.vue`（空状态第三种情况）
- Modify: `src/stores/__tests__/ip.test.ts`（+1 条）
- Modify: `src/stores/__tests__/material.test.ts`（+2 条）

- [ ] **Step 1: 先写会失败的用例**

`src/stores/__tests__/ip.test.ts` 加 1 条：

```
⑩ 新建中的草稿不会被 ensureSelected 冲掉：
   createNew() → 往 draft.name 里写「新名字」→ ensureSelected()
   → draft.name 仍是「新名字」，且 currentId 仍是 null（没去选别人）
```

`src/stores/__tests__/material.test.ts` 加 2 条：

```
⑪ 跑完的进度不被退订清掉：收到一条 done=true 的事件 → stopListening() → progress 还在
⑫ 终态事件的归属也被钉住：甲的采集发出终态事件 → progressIpId === 甲的 id
```

- [ ] **Step 2: 跑测试确认红**

```bash
pnpm test
```

Expected: 新增的 3 条红。

- [ ] **Step 3: 改实现**

**`src/stores/ip.ts`** —— 加标记：

```ts
  /**
   * 用户正在**新建**一个人设（草稿还没保存）。
   *
   * **为什么不能靠 `currentId == null` 判断**：「从未选中过」也是 null，
   * 但那时**没有草稿可丢**；而「新建中」的草稿是用户刚敲的字。
   * 两者得分开，否则「切到别的页面再回来」就把新草稿冲掉了。
   */
  const draftingNew = ref(false)
```

- `createNew()` 里置 `draftingNew.value = true`；
- `select()` 里置 `draftingNew.value = false`（选了别人 = 放弃新建草稿）；
- `save()` 里置 `draftingNew.value = false`；
- `ensureSelected()` 开头加：

```ts
    // **新建中的草稿不能被冲掉**：用户点「新建」后正在填名字，
    // 这时切到别的页面再回来，草稿必须还在。
    if (draftingNew.value) return
```

**`src/stores/material.ts`** —— `stopListening()` 里改成只复位未跑完的：

```ts
    // **只复位「还没跑完」的进度**：跑完的那条是**汇总**
    // （处理几个源、抓到几条），留着它，用户切回页面还能看到结果。
    // 没跑完的那条是中间态（正在采集：XXX）——退订之后它的终态永远收不到，
    // 留着它，页面上的进度条会**永远转下去**，而且那轮的汇总永远看不到。
    if (progress.value && !progress.value.done) {
      progress.value = null
      progressIpId.value = null
    }
    progressByTask.value = {}
```

**`src/pages/Materials.vue`** —— 空状态加第三种情况：

```ts
const emptyDescription = computed(() => {
  if (ipOptions.value.length === 0) {
    return '还没有人设。先到「人设配置」建一个，才能采集与录入素材。'
  }
  // **有人设但当前没选中**（比如正在「新建」一个人设）：
  // 采集与录入都要有人设，采集按钮是禁用的——别再教用户「点采集」。
  if (currentIpId.value == null) {
    return '先在上方选择人设，才能查看与采集素材。'
  }
  return '还没有素材。点「采集」从订阅源抓，或在下方手动录入。'
})
```

- [ ] **Step 4: 跑测试确认全绿**

```bash
pnpm test        # 期望 Test Files 5 passed / Tests 51 passed（48 + 3）
pnpm typecheck   # 期望 0 errors
pnpm build        # 期望成功
```

- [ ] **Step 5: 变异测试**

| # | 变异 | 必须变红的用例 |
|---|---|---|
| 1 | `ensureSelected()` 里删掉 `if (draftingNew.value) return` | ip ⑩ |
| 2 | `stopListening()` 里把 `!progress.value.done` 去掉（**所有**进度都复位） | material ⑪ |
| 3 | `stopListening()` 里把 `if (progress.value && ...)` 改成恒假（**一个都不**复位） | material ⑦ |
| 4 | `onProgress` 里把 `progressIpId.value = ...` 挪到 `taskIpById.delete` **之后** | material ⑫ |

- [ ] **Step 6: 同步计划**

```bash
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md --check
```

- [ ] **Step 7: 提交**

```bash
git add src/stores/ip.ts src/stores/material.ts src/pages/Materials.vue src/stores/__tests__/ip.test.ts src/stores/__tests__/material.test.ts
git commit -m "fix(ui): 新建中的草稿不再被冲掉；跑完的汇总留着"
```

---

## Task 12d: Task 12c 复审的修复轮 —— 「在看谁」与「在编辑谁」分成两个量

Task 12c 的**复审**结论：G1~G4 四项本身**都修好了**，但 G4 的中间分支文案
在「新建中」状态下**把用户引向一个会丢草稿的操作**——应用自己的文案在教用户丢数据。
这条必改。另有 3 条次要一并处理。

| # | 问题 | 后果 | 修法 |
|---|---|---|---|
| **H1（必改）** | 空状态中间分支说「先在上方**选择人设**」；而「新建中」时人设配置页正有一份**没保存的草稿**，在素材库页的下拉里选一个 → `select()` → **草稿被冲掉** | 用户照着**界面自己的文案**操作，把刚敲了一半的新人设弄丢了，**没有任何报错** | 素材库页换人设改用 `view()`：**只改「在看谁」，不碰草稿**。「在看谁」（`currentId`）与「在编辑谁」（`draft`）分成两个量 |
| H2（次要） | 「新建中」（没人被选中）时素材列表还留着上一个人设的行 | 界面上**没有任何筛选条件**，内容却是别人的素材——用户会以为那是自己的 | 没人被选中时把列表**和「正在看的人设」一起**清空 |
| H3（次要） | `stopListening()` 里 `progress` 留（跑完的汇总）、`progressByTask` 却无条件清空 | 两个口径不一致；今天没人用 `progressByTask`，但它是定时炸弹 | `progressByTask` **与 `progress` 同一个口径**：只清「还没跑完」的；再给它一个上限 |
| H4（次要） | `collect()` 开头就把上一轮的进度清掉，而后端**拒收**这次采集时什么也没开始 | 用户看到的是一片空白，而不是**上一轮的汇总**——白丢信息 | 请求失败时把上一轮的进度放回去（只在那一格还空着时） |

> **H1 的修法不是改文案，是把那条会丢数据的路拆掉。**
> 只改文案的话，用户照着「去人设配置页选一个」照样能绕过去——
> 那一页的「选」本来就是「我要**编辑**它」，草稿被换掉是**明确的意图**，不算 bug。
> 真正的问题是**素材库页的「换个人设看看」被当成了「我要编辑它」**。
> 所以要在 store 里分出两个量，而不是在文案里绕。

### Files:

- Modify: `src/stores/ip.ts`（新增 `view()`、导出只读的 `isDraftingNew`）
- Modify: `src/stores/material.ts`（`clearMaterials()`、`stopListening()` 的口径、`collect()` 失败回填）
- Modify: `src/pages/Materials.vue`（换人设走 `view()`、空状态分四种、`reload()` 清空列表）
- Modify: `src/pages/IpProfile.vue`（下拉绑定到「在编辑谁」）
- Modify: `src/stores/__tests__/ip.test.ts`（+2 条）
- Modify: `src/stores/__tests__/material.test.ts`（+4 条）

- [ ] **Step 1: 先写会失败的用例**

`src/stores/__tests__/ip.test.ts` 加 2 条：

```
⑬ view() 只改「在看谁」，不动「在编辑谁」：
   getMock 返回甲 → select(1)（草稿变成甲的）→ view(2)
   → currentId === 2，但 draft.id 仍是 1、draft.name 仍是甲的名字；
   且 **getMock 没有被再调用**（view 是纯本地操作，不发请求、不排预览）

⑭ createNew() 之后 view() 不清掉「新建中」的标记、也不动那份草稿：
   createNew() → draft.name = '新名字' → view(1)
   → draft.name 仍是 '新名字'，isDraftingNew 仍是 true
```

`src/stores/__tests__/material.test.ts` 加 4 条：

```
⑮ 没人被选中时清空列表：
   loadMaterials(1) → materials 有 1 条 → clearMaterials()
   → materials 为空，且 **viewedIpId 是 null**
   （没人被选中时就没有人在看；留着它，上一个人设的采集任务结束时
     会把它的素材重新灌回这个空列表）

⑯ collect() 请求被拒时，上一轮的汇总还在：
   先收到一条 done=true 的进度（progress 有值）→ 让 collectMaterials 失败
   → collect(1) 之后 progress 仍是那条汇总（不是 null）

⑰ stopListening() 与 progress 同一个口径：只清「还没跑完」的进度条目：
   收 3 条事件——任务 1 是中间态（done=false）、任务 2、3 是终态（done=true）
   → stopListening() → progressByTask 里只剩 2、3，任务 1 没了

⑱ 清空之后，上一个人设的采集结束时不会把素材灌回这个空列表：
   loadMaterials(1) → collect(1)（任务 9 属于 ip 1）→ clearMaterials()
   → 收到任务 9 的终态事件（done=true）→ 列表**仍然是空的**
```

> **⑱ 为什么不能省**：⑮ 是**白盒**断言（直接查 `viewedIpId` 是 null），
> 它**抓不到**一个具体的复活——守卫一旦被放宽成
> `ip === viewedIpId.value || viewedIpId.value === null`
> （Task 11c 里被明确否决过的那个形式），`viewedIpId` **照样是 null**、
> ⑮ **照样是绿的**，但「没人被选中时，上一个人设的采集任务结束会把素材
> 重新灌回这个空列表」这个 bug 就回来了（Task 11c 的 N1 已记过这件事）。
>
> 所以要有一条**行为**用例，断言**结果**（列表仍然是空的），
> 不是断言实现（`listMaterials` 有没有被调用）。
> `api.listMaterials` 默认就返回 `[row(1, 1, '甲')]`——
> 守卫一旦放宽，列表会被**重新填上甲的行**，用例立刻变红。

- [ ] **Step 2: 跑测试确认红**

```bash
pnpm test
```

Expected: 新增的 6 条红（⑬⑭ 红在 `view` 不存在；⑮ 红在 `clearMaterials` 不存在；
⑯ 红在失败后 progress 变 null；⑰ 红在 `progressByTask` 被整个清空；
⑱ 红在「空列表被重新填上了甲的行」）。

- [ ] **Step 3: 改实现**

**`src/stores/ip.ts`** —— 顶上把 `computed` 加进 vue 的 import：

```ts
import { computed, ref } from 'vue'
```

`select()` 之后新增 `view()`：

```ts
  /**
   * **只看**某个人设：只改「现在在看谁」，**不动草稿**。
   *
   * **为什么要有它**：`select()` 的语义是「我要**编辑**这个人设」——
   * 它会写 `draft`、清掉「新建中」的标记，还排一次预览请求。
   * 而素材库页换人设的语义只是「我要**看**这个人设的素材」，
   * 跟人设配置页正在编辑的那份草稿**没有关系**。
   *
   * 早先两边共用 `select()`，于是**在素材库页换个人设**，
   * 人设配置页里**没保存的草稿**就被冲掉了——包括刚敲了一半的「新建」草稿。
   * 而素材库页的空状态文案还在教用户「去上面选个人设」，
   * 等于**界面在教用户丢数据**。
   *
   * 「在看谁」与「在编辑谁」是两个量：前者是 `currentId`，后者是 `draft`。
   */
  function view(id: number): void {
    currentId.value = id
  }
```

再加一个只读导出（页面要靠它把「正在新建」和「只是没选人设」分开说）：

```ts
  /**
   * 用户正在**新建**一个人设（草稿还没保存）。
   *
   * 只读——改它只能走 `createNew()` / `select()` / `save()`。
   * 页面用它把「新建中」和「还没选人设」两种情况分开说清楚。
   */
  const isDraftingNew = computed(() => draftingNew.value)
```

`return` 里补上这两个：

```ts
  return {
    ips, draft, currentId, preview, isDraftingNew,
    loadIps, select, view, ensureSelected, createNew, save,
    schedulePreview, refreshPreview, cancelPreview,
    fieldValue, setField,
  }
```

**`src/pages/Materials.vue`** —— 换人设改走 `view()`：

```ts
/** 切换人设。 */
function onIpChange(value: string | number | null) {
  if (value == null) return
  // **只改「在看谁」，不动人设配置页的草稿**：
  // 这里换人设是「我要看这个人设的素材」，不是「我要编辑它」。
  ip.view(Number(value))
}
```

空状态分成四种：

```ts
const emptyDescription = computed(() => {
  if (ipOptions.value.length === 0) {
    return '还没有人设。先到「人设配置」建一个，才能采集与录入素材。'
  }
  // **有人设但当前没选中**。分两种情况说清楚：
  // - 「正在新建」：草稿还没存下来。这时候在上面选一个人设**不会**冲掉那份草稿
  //   （素材库页换人设只改「在看谁」），但新建的这个自己还没有素材。
  // - 只是没选：老老实实让人先选一个。
  if (currentIpId.value == null) {
    if (ip.isDraftingNew) {
      return '正在新建人设：可以先在上方选一个人设看它的素材，或回「人设配置」把新建的这个存下来。'
    }
    return '先在上方选择人设，才能查看与采集素材。'
  }
  return '还没有素材。点「采集」从订阅源抓，或在下方手动录入。'
})
```

`reload()` 在没人选中时把列表清空：

```ts
/** 重新拉素材。 */
async function reload() {
  if (currentIpId.value == null) {
    // **没人选中就把列表清空**：否则界面上没有任何筛选条件，
    // 内容却还是上一个人设的素材——用户会以为那是自己的。
    mat.clearMaterials()
    return
  }
  await mat.loadMaterials(currentIpId.value)
}
```

**`src/pages/IpProfile.vue`** —— 下拉框绑定到「**在编辑谁**」（`draft`）而不是「在看谁」（`currentId`）：

```vue
          <n-select
            v-if="options.length"
            :value="store.draft.id || null"
            :options="options"
            placeholder="选择人设"
            style="width: 220px"
            @update:value="onSelect"
          />
```

> **为什么这一页要改**：素材库页用 `view()` 换人设之后，`currentId` 与 `draft`
> 就会**分家**（看的和编辑的不是同一个）。这一页的表单显示的是 `draft`，
> 下拉框却还绑着 `currentId` 的话，界面会说「你在编辑甲」而表单里是乙的资料
> （或反过来，是正在新建的空白草稿）。下拉框要跟表单看的是同一个量。

**`src/stores/material.ts`** —— 新增 `clearMaterials()`：

```ts
  /**
   * 清空素材列表，并把「正在看的人设」也置空。
   *
   * **什么时候用**：界面上**没有人设被选中**的时候（比如正在「新建」一个人设）。
   * 此时列表里若还留着上一个人设的行，界面上就是「没有任何筛选条件、
   * 内容却是别人的素材」——用户会以为那是自己的。
   *
   * **为什么连 `viewedIpId` 一起清**：它是「正在看的人设」。
   * 没人被选中时就没有人在看——留着它，上一个人设的采集任务结束时
   * 会把它的素材**重新灌回**这个空列表（`onProgress` 里靠它决定要不要刷新）。
   */
  function clearMaterials(): void {
    materials.value = []
    viewedIpId.value = null
  }
```

**store 的 `return` 也要补两个**（`clearMaterials` 是新函数，`viewedIpId` 之前是内部 ref）：

```ts
  return {
    materials, sources, tasks, category, progress, progressIpId, progressByTask,
    runningTaskIds, collecting, loading, viewedIpId,
    loadMaterials, clearMaterials, setCategory, add, collect,
    loadSources, saveSource, removeSource, loadTasks,
    stopListening,
  }
```

> **`viewedIpId` 必须留在公开返回里**：它是「正在看的人设」这个**状态**本身，
> 页面与用例都要读它（与同一个 store 的 `progressIpId` 一致）。
> 没有它，⑮ 那种「没人被选中时就没有人在看」的状态就钉不住。

`stopListening()` 里把 `progressByTask` 改成跟 `progress` 同一个口径：

```ts
    // **`progressByTask` 与 `progress` 同一个口径**：只清「还没跑完」的。
    // 跑完的那条是**结果**（处理几个源、抓到几条），留着它。
    // 没跑完的那条是中间态（正在采集：XXX）——退订之后它的终态永远收不到，
    // 留着它，界面上会永远显示「正在采集：XXX」。
    const keptProgress: Record<number, Progress> = {}
    for (const [id, p] of Object.entries(progressByTask.value)) {
      if (p.done) keptProgress[Number(id)] = p
    }
    progressByTask.value = keptProgress
```

`onProgress()` 里写完条目后裁一下（跑完的条目会一直留着，不裁会一直涨）：

```ts
    progressByTask.value = { ...progressByTask.value, [p.taskId]: p }
    // **只留最近的若干条**：跑完的条目会一直留着（见 `stopListening()`），
    // 长时间开着应用、采集了很多次的话，这张表不能无限涨。
    const ids = Object.keys(progressByTask.value)
    if (ids.length > PROGRESS_BY_TASK_MAX) {
      const keep = new Set(ids.slice(-PROGRESS_BY_TASK_MAX))
      const kept: Record<number, Progress> = {}
      for (const [id, pr] of Object.entries(progressByTask.value)) {
        if (keep.has(id)) kept[Number(id)] = pr
      }
      progressByTask.value = kept
    }
```

（`PROGRESS_BY_TASK_MAX` 是新常量，值 64，放在文件顶部的常量区。）

`collect()` 里失败时把上一轮的进度放回去：

```ts
  async function collect(ipId: number): Promise<void> {
    // **新一轮采集开始：把上一轮留下的进度清掉**。
    // 不清的话，第二次点「采集」之后、第一条新事件到达之前，
    // 进度条一直显示上一轮的 100% 成功态——看着像已经采完了。
    // **先把旧的那条存下来**：后端拒收这次采集时（同一个人设已经有采集在跑），
    // 上面这次采集压根没开始，用户看到的就该是**上一轮的汇总**，不是一片空白。
    const prevProgress = progress.value
    progress.value = null
    // ...（下面不变）
```

请求失败那一支：

```ts
      const task = await withToast(collectMaterials(ipId), '触发采集')
      if (!task) {
        // **请求失败 → 把上一轮的进度放回去**。
        // 只在「我们清空的那一格到现在还空着」时才放回去：
        // 这期间若来了新事件（上一轮任务的终态），那才是更新的信息，不能盖掉。
        if (progress.value === null && prevProgress) progress.value = prevProgress
        return
      }
```

- [ ] **Step 4: 跑测试确认全绿**

```bash
pnpm test        # 期望 Test Files 5 passed / Tests 57 passed（51 + 6）
pnpm typecheck   # 期望 0 errors
pnpm build        # 期望成功
```

- [ ] **Step 5: 变异测试**

| # | 变异 | 必须变红的用例 |
|---|---|---|
| 1 | `view()` 里改成调 `select(id)`（会写草稿） | ip ⑬ |
| 2 | `view()` 里加上 `draftingNew.value = false` | ip ⑭ |
| 3 | `clearMaterials()` 里删掉 `materials.value = []` | material ⑮、⑱ |
| 4 | `clearMaterials()` 里删掉 `viewedIpId.value = null` | material ⑮、⑱ |
| 5 | `collect()` 里删掉「请求失败放回旧进度」那一支 | material ⑯ |
| 6 | `stopListening()` 里把 `progressByTask` 改成无条件清空 | material ⑰ |
| 7 | `onProgress()` 里把守卫放宽成 `ip === viewedIpId.value \|\| viewedIpId.value === null`（Task 11c 明令否决的那个形式） | material ⑱ |

- [ ] **Step 6: 同步计划**

```bash
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md --check
```

- [ ] **Step 7: 提交**

```bash
git add src/stores/ip.ts src/stores/material.ts src/pages/Materials.vue src/pages/IpProfile.vue src/stores/__tests__/ip.test.ts src/stores/__tests__/material.test.ts
git commit -m "fix(ui): 「在看谁」与「在编辑谁」分成两个量，素材库页换人设不再冲掉草稿"
```

**复审追加的 ⑱**（行为级守卫）单独一个提交，顺带把计划文档一起落库：

```bash
git add src/stores/__tests__/material.test.ts docs/superpowers/plans/2026-12-10-s2-material-collect.md
git commit -m "test(ui): 钉住「清空之后别的任务终态不会把素材灌回空列表」"
```

---

## Task 12e: Task 12d 代码质量评审的修复轮 —— 守卫没人守、注释与代码不符、另外两条出口

Task 12d 的**代码质量评审**结论：核心方向是对的（把「在看谁」与「在编辑谁」拆开），
实现干净、注释到位，评审员自己重跑的变异都站得住，⑱ 那条「白盒 + 行为」双层用例
是本轮质量最高的一处。合之前有 **3 条必改**、6 条建议。

| # | 问题 | 后果 | 修法 |
|---|---|---|---|
| **I1（必改）** | `collect()` 失败回填的守卫 `progress.value === null` **一条用例都没守**——把它改成 `if (prevProgress)`，34 条用例**照样全绿** | 「加了守卫没人守」这一族，本项目已经因为这个漏掉过真实缺陷。守卫失效时的后果：用户对甲发起采集（还在跑）→ 切到乙点「采集」→ 在途期间甲的进度事件到达 → 乙的请求被拒 → 旧代码把甲的**中间态**盖成上一轮的**旧汇总** → 进度条从「正在采集：源2」跳回「完成 3 个源，抓到 5 条」 | 补一条用例：请求在途时来一条**新**进度事件、随后请求失败 → 断言 `progress` 仍是那条**新**事件 |
| **I2（必改）** | `view()` 的注释说「『在看谁』与『在编辑谁』是两个量：前者是 `currentId`」——**与代码不符** | `currentId` 有 4 个写者，其中 3 个（`select()` / `save()` / `createNew()`）是**编辑**动作，只有 `view()` 是纯观看。照这条注释理解的人会得出「改 `currentId` 就是观看语义」，于是在人设配置页也用 `view()` → 选中人设**不载入草稿**，表单一直显示上一个人设或空草稿，**没有任何报错** | 改注释：`currentId` 是「当前选中的人设」；`view()` 是**新增的一种写法**（只改它、不动草稿），`select()` 会连草稿一起改 |
| **I3（必改）** | 「这次压根没开始」有**两条**出口（订阅失败、请求被拒），只补了后一条 | 进度订阅失败（已弹中文提示）→ `collect()` 直接 return → 进度区一片空白，上一轮的汇总白丢——与 H4 是**同一个**缺陷 | `ensureListening()` 失败那一支也回填；但「页面已离开」（`gen !== listenGeneration`）那种**不回填**（页面都没了） |
| M1 | `clearMaterials()` 不参与 `materialsSeq` 竞态保护 | 在途的列表响应仍会通过 `seq` 检查，把行**写回刚清空的列表**——正是本轮要消灭的那个错位 | `clearMaterials()` 里 `materialsSeq += 1`，**并且** `loading.value = false`（只加 seq 会让在途请求的 `finally` 跳过 `loading=false`，转圈永远不停） |
| M2 | `viewedIpId` 的注释说「只有 `loadMaterials()` 与 `setCategory()` 会写它」 | 已经不成立（`clearMaterials()` 也写它） | 注释里补上第三个写者 |
| M3 | `clearMaterials()` 不重置 `category` | 分类是**每个人设各自**的空间；没人被选中时却留着上一个的分类 → 筛选栏挂着「避雷内容」、列表是空的 | 一并 `category.value = null` |
| M4 | `progressByTask` 的裁剪依赖「task id 单调递增」这个假设，注释里没写 | 一个老任务**迟到的**终态事件会被立刻裁掉 | 注释里把这个假设写明（**实现不改**） |
| M5 | 人设配置页**自己**的下拉仍会无声丢弃「新建中」的草稿 | 与 H1 同一族：点「新建」→ 敲名字 → 在**配置页**的下拉里挑一个已有人设 → 刚敲的内容消失，无提示。计划原本接受了这个（那页的「选」= 明确的编辑意图），但**界面没把这个意图说出来** | 配置页在「新建中」时给一句提示：「未保存的新草稿：选别的人设会丢弃它」 |
| M6 | `collect()` 开头清了 `progress`（单槽位）却不清 `progressByTask`（每任务表） | 两者**粒度不同**（单槽位 vs 每任务），本不是同一种东西；但 `stopListening()` 那轮刚强调过「两个口径要一致」，这里读起来像破了 | **只改注释**：说清「`progress` 是界面上那一个槽位，`progressByTask` 是每个任务各自的表」，**行为不改** |

> **M5 为什么值得做**：H1 那条必改的本质是「**界面在教用户丢数据**」。
> 配置页这一处是同一个毛病的另一面——用户以为「挑一个看看」，
> 实际做的是「丢掉刚敲的草稿」。行为本身可以接受（明确的编辑意图），
> 但**界面得把这句话说出来**。

### Files:

- Modify: `src/stores/material.ts`（`collect()` 的两条出口、`clearMaterials()`、注释）
- Modify: `src/stores/ip.ts`（`view()` 的注释）
- Modify: `src/pages/IpProfile.vue`（新建中的提示）
- Modify: `src/stores/__tests__/material.test.ts`（+3 条）

- [ ] **Step 1: 先写会失败的用例**

`src/stores/__tests__/material.test.ts` 加 3 条：

```
⑲ 「不把更新的进度盖掉」这个守卫有人守：
   progress 里先有一条**旧**的汇总 → collect(1)（请求在途，不让它立刻返回）
   → 在请求返回前手动送一条**新**的中间态进度事件 → 再让请求失败
   → progress 仍是那条**新**事件（不是旧的汇总）

⑳ 订阅失败时上一轮的汇总还在：
   progress 里先有一条旧的汇总 → 让 onEvent 失败（订阅不上）→ collect(1)
   → progress 仍是那条汇总（不是一片空白）

㉑ 清空之后，在途的列表请求不会把行写回：
   让 listMaterials 挂起 → 发起 loadMaterials(1) → clearMaterials()
   → 把 listMaterials 的响应放回来
   → materials 仍然是空的，且 loading 是 false
```

- [ ] **Step 2: 跑测试确认红**

```bash
pnpm test
```

Expected: ⑳ 红（订阅失败那条出口没回填）；㉑ 红（在途的响应把行写回了刚清空的列表）。

> **⑲ 是「给已有的正确实现补回归网」，写完就是绿的**——
> 评审员说的「加了守卫没人守」指的是**实现已经对、但没有用例钉着它**，
> 所以这条用例写完必须**绿**；它红是在 Step 5 的**变异 1**之下
> （守卫被放宽成 `if (prevProgress)` 时，`progress` 被盖成旧汇总）。
> 照字面期待「⑲ 在改实现之前就红」会逼人去**改坏已经正确的实现**。

- [ ] **Step 3: 改实现**

**`src/stores/material.ts`** —— `collect()` 里两条「没开始」的出口都要回填：

```ts
    const subscribed = await withToast(ensureListening(), '订阅采集进度')
    if (!subscribed) {
      // **订阅作废 ≠ 订阅失败**：
      // - 订阅失败是真正的故障，`withToast` 已经弹过一句中文；
      // - 订阅作废是「页面在订阅 resolve 之前就离开了」。
      // 两者都用 false/null 表示，调用方分不清，所以这里补一句中文。
      if (gen !== listenGeneration) {
        // **页面已经走了**：状态由 `stopListening()` 复位，这里不用管。
        toastError('本次采集已取消: 页面已离开')
      } else if (progress.value === null && prevProgress) {
        // **订阅失败 = 这次采集压根没开始**：用户看到的应该是**上一轮的汇总**，
        // 不是一片空白。跟下面「请求被拒」是同一个缺陷的另一个出口。
        progress.value = prevProgress
      }
      return
    }
```

`clearMaterials()` 补齐「作废在途请求」与「复位分类」：

```ts
  function clearMaterials(): void {
    materials.value = []
    viewedIpId.value = null
    // **分类是每个人设各自的空间**：没人被选中时却留着上一个的分类，
    // 界面上筛选栏挂着「避雷内容」、列表却是空的——和 `loadMaterials()`
    // 「换人设就清分类」是同一个口径。
    category.value = null
    // **让在途的列表请求作废**：它回来时会通过 `seq` 检查，
    // 把行**写回这个刚清空的列表**——正是本轮要消灭的那个错位。
    materialsSeq += 1
    // 序号作废后，在途请求的 `finally` 不会再把 `loading` 收掉
    // → 转圈永远不停。所以这里要自己收掉。
    loading.value = false
  }
```

`viewedIpId` 的注释补上第三个写者；`onProgress()` 的裁剪处补一句
「task id 来自 SQLite 自增、单调递增，所以『id 最大的 64 条』就是『最近收到的 64 条』；
但一个**老任务迟到的**终态事件会被立刻裁掉」。

`collect()` 里 `progress.value = null` 那处补一句：
「`progress` 是界面上那**一个**槽位，`progressByTask` 是**每个任务各自**的表——
两者粒度不同，所以新一轮开始时只清前者；每个任务的进度是**事实**，跑完了就该留着」。

**`src/stores/ip.ts`** —— 改 `view()` 的注释（**只改注释，不改行为**）：

把结尾那句

> 「在看谁」与「在编辑谁」是两个量：前者是 `currentId`，后者是 `draft`。

换成

> **`currentId` 是「当前选中的人设」，它有 4 个写者**：`select()`（编辑意图，
> 连草稿一起改）、`save()`、`createNew()`（置 null）、以及 `view()`。
> **`view()` 是新增的一种写法**，只改 `currentId`、不动草稿；
> `select()` 才是「我要编辑它」。两者都是「选中一个人设」，区别只在**要不要载入草稿**。
>
> **别把 `view()` 用到人设配置页**：那一页的选中是要**编辑**，
> 用 `view()` 会导致选中人设却不载入草稿，表单一直显示上一个人设或空草稿。

**`src/pages/IpProfile.vue`** —— 「新建中」时给一句提示：

```vue
        <n-space>
          <n-text v-if="store.isDraftingNew" depth="3" style="font-size: 12px">
            未保存的新草稿：选别的人设会丢弃它
          </n-text>
          <n-select
            v-if="options.length"
            :value="store.draft.id || null"
            ...
```

（`NText` 要加进脚本顶部的 naive-ui import 列表。）

- [ ] **Step 4: 跑测试确认全绿**

```bash
pnpm test        # 期望 Test Files 5 passed / Tests 60 passed（57 + 3）
pnpm typecheck   # 期望 0 errors
pnpm build        # 期望成功
```

- [ ] **Step 5: 变异测试**

| # | 变异 | 必须变红的用例 |
|---|---|---|
| 1 | `collect()` 里把 `progress.value === null && prevProgress` 改成 `prevProgress` | material ⑲ |
| 2 | 删掉「订阅失败那条出口」的回填 | material ⑳ |
| 3 | `clearMaterials()` 里删掉 `materialsSeq += 1` | material ㉑ |
| 4 | `clearMaterials()` 里删掉 `loading.value = false` | material ㉑ |
| 5 | `clearMaterials()` 里删掉 `category.value = null` | material ㉑（补一条断言：分类被复位） |

- [ ] **Step 6: 同步计划**

```bash
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md --check
```

- [ ] **Step 7: 提交**

```bash
git add src/stores/material.ts src/stores/ip.ts src/pages/IpProfile.vue src/stores/__tests__/material.test.ts docs/superpowers/plans/2026-12-10-s2-material-collect.md
git commit -m "fix(ui): 给「不把更新的进度盖掉」的守卫补上用例；改掉与代码不符的注释"
```

---

## Task 13: IPC 契约测试（后端 mock runtime + 前端 invoke 形状）

**两头都要钉**：
- 后端侧（`src-tauri/tests/material_commands.rs`）：用 Tauri 的 mock runtime 真跑一遍 invoke，
  证明**参数键、命令名、返回体的 camelCase**都对得上；
- 前端侧（`src/api/__tests__/material.test.ts`）：钉住前端发出的 invoke 形状。

**只钉一头等于没钉**：前端单测 mock 掉了 invoke，后端单测直接调函数，
两边各自都能绿，而真机上会报 "command not found" / "missing required key"。

**本轮必须钉住的两条新契约**（Task 9i 引入）：
1. `save_source` 收的是 **`SourceConfigInput`**（不是 `SourceConfig`）——
   它的字段全是 `Option`，**没传 = 不改它**。
2. **部分更新不许静默重置字段**——发 `{ id, name }` 过去，
   `enabled` / `weight` / `category` 必须**原样保留**。
   这条要有**契约测试**：Task 9i 只在 domain 层测过，
   IPC 这一层（`{ "source": { ... } }` 的嵌套形状）还没钉过。

**Files:**
- Create: `src-tauri/tests/material_commands.rs`
- Create: `src/api/__tests__/material.test.ts`

- [ ] **Step 1: 写后端 IPC 契约测试**

创建 `src-tauri/tests/material_commands.rs`：

```rust
//! 素材相关命令的 IPC 契约测试（走 Tauri 的 mock runtime）。
//!
//! 参照 `tests/ip_commands.rs`：这里证明「从 webview 发出的 invoke 能真的跑通」——
//! 命令名、参数键（`{ ipId }` / `{ source }`）、serde 的 camelCase 命名、返回结构。
//!
//! **注意**：`collect_materials` 不在这里。
//! 它带 `tauri::AppHandle` 参数，而 `AppHandle<Wry>` 没有实现
//! `CommandArg<'_, MockRuntime>`——注册进 mock 的 `generate_handler!` 会**编译报错**。
//! 它的契约由前端测试（`src/api/__tests__/material.test.ts`）与
//! Task 14 的 `tests/collect_pipeline.rs`（端到端驱动
//! `collector::collect_all`）补上。

use ip_desk_lib::commands::material;
use ip_desk_lib::commands::task;
use ip_desk_lib::infra::config::SettingsStore;
use ip_desk_lib::infra::db;
use ip_desk_lib::state::AppState;
use serde_json::{Value, json};
use std::path::Path;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindowBuilder};

/// 造一个带真实 SQLite 的 mock 应用。
fn mock_app(dir: &Path) -> tauri::App<MockRuntime> {
    let pool = db::open(&dir.join("ip.db")).expect("打开数据库");
    let store = SettingsStore::new(dir.join("settings.json"));
    let app = mock_builder()
        .manage(AppState::new(pool, store))
        .invoke_handler(tauri::generate_handler![
            material::list_materials,
            material::add_material,
            material::list_sources,
            material::save_source,
            material::delete_source,
            task::list_task_runs,
        ])
        .build(mock_context(noop_assets()))
        .expect("构建 mock 应用");
    WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("创建主窗口");
    app
}

/// 发一条 invoke，返回 JSON 结果（成功是 Ok，失败是 Err）。
fn invoke(app: &tauri::App<MockRuntime>, cmd: &str, body: Value) -> Result<Value, Value> {
    let webview = app.get_webview_window("main").expect("取主窗口");
    get_ipc_response(
        &webview,
        InvokeRequest {
            cmd: cmd.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: "http://tauri.localhost".parse().unwrap(),
            body: InvokeBody::Json(body),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
    .map(|body| body.deserialize::<Value>().expect("响应应是合法 JSON"))
}

/// 建一个人设，返回它的 id（素材有外键指着人设）。
fn seed_ip(app: &tauri::App<MockRuntime>) -> i64 {
    let pool = app.state::<AppState>().db().clone();
    let conn = db::conn(&pool).expect("取连接");
    conn.execute(
        "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设')",
        [],
    )
    .expect("插入人设");
    conn.last_insert_rowid()
}

/// 前端 `saveSource` 发的形状——camelCase。
///
/// **形状必须与前端真的发出去的完全一致**：
/// 输入类型是 `SourceConfigInput`，**没有 `createdAt`**——那是服务端自己填的。
/// 契约测试钉的就是「前端发什么，后端收什么」，
/// 夹带一个前端早就不发的字段，钉的就不是真的契约了。
fn source_json(name: &str, url: &str) -> Value {
    json!({
        "id": 0,
        "kind": "rss",
        "name": name,
        "url": url,
        "category": null,
        "weight": 1.0,
        "enabled": true,
    })
}

/// **部分更新**的形状：只带 `id` 与 `name`，其余字段一个都不传。
///
/// 前端编辑表单常常就是这么发的——而 `SourceConfigInput` 的语义是
/// 「没传 = 不改它」。
fn partial_source_json(id: i64, name: &str) -> Value {
    json!({
        "id": id,
        "name": name,
    })
}

/// **部分更新不许静默重置 `enabled`**——源甲：**启用中**。
///
/// 断言值取 `true`。这里要说清**它能杀什么、杀不掉什么**：
/// - **能杀**「被重置成 `false`」的变异：
///   `enabled: input.enabled.unwrap_or(false)`（把启用中的源静默停用），
///   以及 `SourceConfigInput.enabled` 从 `Option<bool>` 退化成 `bool`
///   + `#[serde(default)]`（serde 的 `bool` 默认值恰好是 `false`）——
///     `models.rs` 整段设计正是为了防它。
/// - **杀不掉**「被重置成 `true`」的变异——`true` 恰恰**是**一个可能的默认值
///   （`SourceConfig::default().enabled` 就是 `true`）。
///   那一条由源乙（`partial_source_update_over_ipc_keeps_enabled_false`）守着。
///
/// **只断 `false` 侧是恒真的**：`false` 既是「保留旧值」的结果，
/// 也是「被默认值重置成 false」的结果——那样断言照样绿。
/// 所以**两条必须成对**：甲断「不许变 false」、乙断「不许变 true」。
///
/// **失败场景**：用户建了一个**启用中**的源（绝大多数源都是这个状态），
/// 在界面上改一下它的名字 → 前端发 `{ id, name }` → 后端把 `enabled` 写成 `false`
/// → 采集器**逐源复查 `enabled`** 时把它跳过（计入 `report.skipped`）
/// → **采集器再也不抓这个源了**：
/// 没有报错、没有提示，界面上的源还亮着。
///
/// （采集器走的是 `list`（全部源）+ 逐源 `get` 复查 `enabled`，
/// **不是** `list_enabled_rss`——那条只被测试用，理由见 `domain/source_config.rs`。）
///
/// 以前 `save_source` 收的是 `SourceConfig`，容器级 `#[serde(default)]`
/// 会把缺的字段补成默认值——于是字段**被静默改掉**，用户毫无察觉。
///
/// **Task 9i 只在 domain 层测过这一条**；IPC 这一层
/// （`{ "source": { ... } }` 的嵌套形状）还没钉过——这里补上。
#[test]
fn partial_source_update_over_ipc_keeps_enabled_true() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());

    // 先建一个**启用中**、权重 2.5 的源。
    let mut src = source_json("源甲", "https://a.com/rss");
    src["enabled"] = json!(true);
    src["weight"] = json!(2.5);
    let saved = invoke(&app, "save_source", json!({ "source": src })).expect("新建应成功");
    let id = saved["id"].as_i64().expect("应返回 id");
    assert_eq!(saved["enabled"], true, "新建时该是启用中");

    // 只发 `{ id, name }`——其余字段一个都不传。
    let updated = invoke(
        &app,
        "save_source",
        json!({ "source": partial_source_json(id, "新名字") }),
    )
    .expect("部分更新应成功");

    assert_eq!(updated["name"], "新名字");
    assert_eq!(
        updated["enabled"], true,
        "没传 enabled 不该把它停用（停用后采集器会跳过它，且没有任何提示），实际: {}",
        updated["enabled"]
    );
    assert!(
        (updated["weight"].as_f64().expect("权重应是数字") - 2.5).abs() < 1e-9,
        "没传 weight 不该被重置成 1.0，实际: {}",
        updated["weight"]
    );
}

/// **部分更新不许静默重置 `enabled`**——源乙：**已停用**。
///
/// 这是源甲的**反向**：源甲断言「启用中不许变停用」，这条断言
/// 「已停用不许变启用」——它杀死 `enabled: input.enabled.unwrap_or(true)`
/// （用户刚停用的源又活过来了）。
///
/// **两条必须成对**：只断一边，另一边的变异就是存活的。
#[test]
fn partial_source_update_over_ipc_keeps_enabled_false() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());

    // 先建一个**已停用**、权重 2.5 的源。
    let mut src = source_json("源乙", "https://b.com/rss");
    src["enabled"] = json!(false);
    src["weight"] = json!(2.5);
    let saved = invoke(&app, "save_source", json!({ "source": src })).expect("新建应成功");
    let id = saved["id"].as_i64().expect("应返回 id");
    assert_eq!(saved["enabled"], false, "新建时该是停用状态");

    // 只发 `{ id, name }`——其余字段一个都不传。
    let updated = invoke(
        &app,
        "save_source",
        json!({ "source": partial_source_json(id, "新名字") }),
    )
    .expect("部分更新应成功");

    assert_eq!(updated["name"], "新名字");
    assert_eq!(
        updated["enabled"], false,
        "没传 enabled 不该把它改回启用（用户刚停用的源不该又活过来），实际: {}",
        updated["enabled"]
    );
    assert!(
        (updated["weight"].as_f64().expect("权重应是数字") - 2.5).abs() < 1e-9,
        "没传 weight 不该被重置成 1.0，实际: {}",
        updated["weight"]
    );
}

/// **部分更新不许静默清空 `category`**（IPC 层的契约）。
///
/// `SourceConfigInput.category` 是**双层** `Option<Option<String>>`：
/// - **不传这个键** = 「不动它」；
/// - 传 `null` = 「显式清空」。
///
/// 所以只发 `{ id, name }` 时，分类必须**原样保留**——
/// 被清空的话，列表页上的分类会静悄悄消失（用户刚整理好的分类没了）。
///
/// **断言值取「非空分类」**：清空后的结果是 `null`，
/// 与「保留非空分类」**不同**——这条断言才有鉴别力。
#[test]
fn partial_source_update_over_ipc_keeps_category() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());

    // 建源时带一个**非空**分类。
    let mut src = source_json("源丙", "https://c.com/rss");
    src["category"] = json!("干货素材");
    let saved = invoke(&app, "save_source", json!({ "source": src })).expect("新建应成功");
    let id = saved["id"].as_i64().expect("应返回 id");
    assert_eq!(saved["category"], "干货素材", "新建时分类应落库");

    // 只发 `{ id, name }`——`category` 这个键**一个都没传**。
    let updated = invoke(
        &app,
        "save_source",
        json!({ "source": partial_source_json(id, "新名字") }),
    )
    .expect("部分更新应成功");

    assert_eq!(
        updated["category"], "干货素材",
        "没传 category 不该把它清空（没传 = 不动它），实际: {}",
        updated["category"]
    );
}

/// 录入 → 列表全链路跑通。
///
/// 覆盖前端发出的参数名 `{ ipId }`、命令名，以及返回体的 camelCase。
#[test]
fn add_then_list_materials_over_ipc() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let ip_id = seed_ip(&app);

    let saved = invoke(
        &app,
        "add_material",
        json!({
            "ipId": ip_id,
            "title": "一次线上故障的复盘",
            "content": "正文内容",
            "url": "https://example.com/post",
            "category": "干货素材",
        }),
    )
    .expect("add_material 应成功");

    assert!(saved["id"].as_i64().expect("应返回自增 id") > 0);
    assert_eq!(saved["title"], "一次线上故障的复盘");
    assert_eq!(saved["ipId"], ip_id);
    assert_eq!(saved["source"], "manual");
    // 未打分 → hotScore 是 null，不是 0
    assert!(
        saved["hotScore"].is_null(),
        "手动录入的热度应是 null（未打分），实际 {}",
        saved["hotScore"]
    );
    assert!(saved["publishedAt"].is_null(), "手动录入没有发布时间");
    assert!(
        saved["createdAt"].as_str().is_some_and(|s| !s.is_empty()),
        "createdAt 应由 DB 填出真时间，实际 {}",
        saved["createdAt"]
    );

    let list = invoke(&app, "list_materials", json!({ "ipId": ip_id })).expect("list_materials 应成功");
    let arr = list.as_array().expect("应返回数组");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["title"], "一次线上故障的复盘");
}

/// **参数名必须是 camelCase**：传 `ip_id` 必须失败。
///
/// 这条测试钉的是「tauri-macros 的 `argument_case = ArgumentCase::Camel`」
/// 这条约定。哪天有人改了 `argument_case`，或者前端把 `ipId` 写成 `ip_id`，
/// 这条会红——而没有它，两边会各自绿到真机才炸。
#[test]
fn list_materials_rejects_snake_case_ip_id() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let ip_id = seed_ip(&app);

    let ok = invoke(&app, "list_materials", json!({ "ipId": ip_id })).expect("camelCase 应成功");
    assert!(ok.is_array());

    let err = invoke(&app, "list_materials", json!({ "ip_id": ip_id }))
        .expect_err("snake_case 的 ip_id 必须被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("ipId"),
        "错误信息应点名期望的键名 ipId，实际: {msg}"
    );
}

/// 可选参数**不传**不能报 "missing required key"，也**不该套上筛选**。
///
/// **先录一条素材再断言**：表是空的时候，「返回空数组」是**恒真**的——
/// 就算实现错误地套用了筛选条件（或者把列表查空了），它也照样绿。
/// 录一条之后，「返回**那一条**」才有鉴别力。
#[test]
fn list_materials_works_without_optional_keys() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let ip_id = seed_ip(&app);

    // 先录一条素材——表**不为空**，断言才有鉴别力。
    let saved = invoke(
        &app,
        "add_material",
        json!({ "ipId": ip_id, "title": "一条素材" }),
    )
    .expect("录入应成功");
    let material_id = saved["id"].as_i64().expect("应返回 id");

    // 不传 `category` / `limit` —— 两个可选键缺失不该报错，更不该套上筛选。
    let list = invoke(&app, "list_materials", json!({ "ipId": ip_id })).expect("缺可选键不应报错");
    let arr = list.as_array().expect("应是数组");
    assert_eq!(
        arr.len(),
        1,
        "不传可选键不该套筛选——刚录的那一条必须在列表里"
    );
    assert_eq!(arr[0]["id"], material_id, "列表里就该是刚录的那一条");
}

/// 标题为空要返回**可读的中文错误**。
#[test]
fn add_material_with_empty_title_returns_chinese_error() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let ip_id = seed_ip(&app);

    let err = invoke(
        &app,
        "add_material",
        json!({ "ipId": ip_id, "title": "   " }),
    )
    .expect_err("空标题应报错");
    assert!(err.to_string().contains("标题"), "实际: {err}");
}

/// 采集源：保存 → 列表 → 删除全链路。
#[test]
fn save_list_delete_source_over_ipc() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());

    let saved = invoke(
        &app,
        "save_source",
        json!({ "source": source_json("阮一峰周刊", "https://example.com/feed.xml") }),
    )
    .expect("save_source 应成功");
    let id = saved["id"].as_i64().expect("应返回自增 id");
    assert!(id > 0);
    assert_eq!(saved["name"], "阮一峰周刊");
    assert_eq!(saved["kind"], "rss");
    assert_eq!(saved["enabled"], true);
    assert!(
        saved["createdAt"].as_str().is_some_and(|s| !s.is_empty()),
        "createdAt 应由 DB 填出真时间"
    );

    let list = invoke(&app, "list_sources", json!({})).expect("list_sources 应成功");
    let arr = list.as_array().expect("应返回数组");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["url"], "https://example.com/feed.xml");

    invoke(&app, "delete_source", json!({ "id": id })).expect("delete_source 应成功");
    let list = invoke(&app, "list_sources", json!({})).expect("list_sources 应成功");
    assert!(list.as_array().expect("应是数组").is_empty());
}

/// 非 http(s) 地址要报错。
#[test]
fn save_source_rejects_bad_url() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let err = invoke(
        &app,
        "save_source",
        json!({ "source": source_json("坏地址", "ftp://example.com/feed.xml") }),
    )
    .expect_err("非 http(s) 地址应报错");
    assert!(err.to_string().contains("http://"), "实际: {err}");
}

/// 任务列表命令能跑通（此刻没有任务，返回空数组）。
#[test]
fn list_task_runs_over_ipc() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let list = invoke(&app, "list_task_runs", json!({})).expect("list_task_runs 应成功");
    assert!(list.as_array().expect("应是数组").is_empty());
}

/// **缺字段的采集源不能报英文错误**。
///
/// 前端表单的第一版形状往往只有 `{ id, name, url }`——少了
/// `kind` / `weight` / `enabled`。
/// serde 缺字段的报错原文是 `missing field \`kind\``，会**原样**从 IPC 层漏给用户。
/// `SourceConfigInput` 的字段全是 `Option`（外加容器级 `#[serde(default)]`），
/// 缺的字段是「没传」，由 `source_config::save_input` 在**新建**分支上补默认值，
/// 再由 `source_config::validate` 出中文错误。
///
/// **`id` 必须传**（新建传 `0`）：`SourceConfigInput.id` 是 `Option<i64>`，
/// **没传 id 分不清是「新建」还是「更新」**——那由 domain 层给中文错误
/// （见 `save_input_without_id_is_refused_in_chinese`），不是这里守的东西。
///
/// **注意语义**：默认值只在**新建**（`id == 0`）时补；
/// 更新（`id > 0`）时缺字段是「不改它」，沿用库里的旧值。
/// 那条语义由三条用例守着：
/// `partial_source_update_over_ipc_keeps_enabled_true`、
/// `partial_source_update_over_ipc_keeps_enabled_false`、
/// `partial_source_update_over_ipc_keeps_category`。
#[test]
fn save_source_with_missing_fields_fills_defaults() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let saved = invoke(
        &app,
        "save_source",
        json!({ "source": { "id": 0, "name": "本地源", "url": "https://example.com/feed.xml" } }),
    )
    .expect("缺字段不该报英文错");
    assert_eq!(saved["kind"], "rss", "缺省类型应是 rss");
    assert_eq!(saved["enabled"], true, "缺省应启用");
    assert_eq!(saved["weight"], 1.0, "缺省权重应是 1.0");
}

/// 缺字段**又填了非法值**时，报的必须是**中文**的校验错误。
#[test]
fn save_source_with_missing_and_bad_field_returns_chinese_error() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let err = invoke(
        &app,
        "save_source",
        json!({ "source": { "id": 0, "name": "本地源", "url": "ftp://example.com/feed.xml" } }),
    )
    .expect_err("非 http(s) 地址应报错");
    let msg = err.to_string();
    assert!(msg.contains("http://"), "实际: {msg}");
    assert!(!msg.contains("missing field"), "不该漏出 serde 的英文原文，实际: {msg}");
}
```

- [ ] **Step 2: 写前端 invoke 形状测试**

创建 `src/api/__tests__/material.test.ts`：

```ts
import { describe, expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 这里替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { invoke } from '@tauri-apps/api/core'
import {
  addMaterial,
  collectMaterials,
  deleteSource,
  listMaterials,
  listSources,
  listTaskRuns,
  saveSource,
} from '../material'

/**
 * IPC 契约护栏：命令名与参数键不得漂移。
 *
 * 后端 Rust 侧写的是 `ip_id`，但 tauri-macros 默认
 * `argument_case = ArgumentCase::Camel`——前端必须发 `ipId`。
 * 这里把命令名与参数键钉死；后端侧的对应用例在
 * `src-tauri/tests/material_commands.rs`。
 */
describe('api/material 命令契约', () => {
  /**
   * 依次调用全部命令，返回 invoke 的调用记录。
   *
   * **每次都调用同一组**：命令名、参数键、载荷都是**成对**的契约，
   * 分开测就看不出「哪条命令配哪份参数」。
   *
   * **先重置 mock**：否则上一条用例的调用会混进这一条的断言里。
   */
  async function callAll() {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)
    await listMaterials(7)
    await addMaterial({ ipId: 7, title: '标题' })
    await collectMaterials(7)
    await listSources()
    await saveSource({ id: 0, name: '源', url: 'https://example.com/feed.xml' })
    await deleteSource(3)
    await listTaskRuns()
    return vi.mocked(invoke).mock.calls
  }

  it('命令名不得漂移', async () => {
    const calls = await callAll()

    expect(calls.map((c) => c[0])).toEqual([
      'list_materials',
      'add_material',
      'collect_materials',
      'list_sources',
      'save_source',
      'delete_source',
      'list_task_runs',
    ])
  })

  it('参数键必须是 camelCase', async () => {
    const calls = await callAll()

    expect(calls[0][1]).toEqual({
      ipId: 7,
      category: null,
      limit: null,
    })
    expect(calls[1][1]).toEqual({
      ipId: 7,
      title: '标题',
      content: null,
      url: null,
      category: null,
    })
    expect(calls[2][1]).toEqual({ ipId: 7 })
    // `list_sources` **不带任何参数**——后端那条命令也没有参数。
    expect(calls[3][1]).toBeUndefined()
    expect(calls[5][1]).toEqual({ id: 3 })
    // `list_task_runs` 的可选参数传 `null`（后端那条命令的 `limit` 也是可选的）。
    expect(calls[6][1]).toEqual({ limit: null })
  })

  /**
   * `save_source` 的载荷必须**原样透传**：
   * 装在 `{ source: ... }` 里的就是调用方给的那一份，
   * 没有被加工，也没有被丢掉任何字段。
   *
   * **为什么不能用空对象占位**：传 `{}` 的话，
   * 这条断言只能证明「外层包装键叫 source」——
   * 载荷被换成 `{}` 转发，后端会拿不到 name 与 url，
   * 用户一个采集源都建不起来，而**没有一条测试会红**。
   */
  it('saveSource 的载荷必须原样透传', async () => {
    const calls = await callAll()

    expect(calls[4][1]).toEqual({
      source: { id: 0, name: '源', url: 'https://example.com/feed.xml' },
    })
  })

  /**
   * `deleteSource` 成功时必须返回 **`true`**，不能把后端的 `null` 透传出去。
   *
   * **后端返回的是 `()`**：Tauri 把它序列化成 JSON `null`。
   * 直接透传的话，调用方拿到的是 `null`——
   * 而 `withToast` 在**失败**时也返回 `null`，
   * 于是「删成功了」与「删失败了」**分不清**，
   * 页面会把「删失败」当成「删成功」来更新列表。
   *
   * **为什么这条断言以前钉不住**：`stores/__tests__/material.test.ts` 里那条
   * 「删除采集源成功时返回 true 并刷新列表」把**整个 api 层 mock 掉了**
   * （`vi.mock('../../api/material')` → `mockResolvedValue(true)`），
   * 真正的包装层根本没被执行；而这个文件里的用例只断言**命令名与参数键**，
   * 从没断言过**返回值**——把 `return true` 去掉，63 条前端测试照样全绿。
   */
  it('deleteSource 成功时必须返回 true（后端的 () 序列化成 null）', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue(null as never)

    await expect(deleteSource(3)).resolves.toBe(true)
  })
})
```

- [ ] **Step 3: 跑测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml --test material_commands
pnpm test
```

Expected: 后端 12 条绿；前端多 1 个文件绿（该文件 3 条）

> `list_materials_rejects_snake_case_ip_id` 这条断言错误信息里含 `ipId`。
> 若实际文案不同（例如只说 "missing required key"），**按实际文案调整断言**，
> 但**不能删掉这条测试**——它守的就是「参数名必须 camelCase」这条约定。

- [ ] **Step 4: 提交**

```bash
git add src-tauri/tests/material_commands.rs src/api/__tests__/material.test.ts docs/superpowers/plans/2026-12-10-s2-material-collect.md
git commit -m "test: 素材命令的 IPC 契约（后端 mock runtime + 前端 invoke 形状）"
```

---

## Task 14: 端到端采集测试（本地假 HTTP 服务）

**这是本切片的核心验收**：「同一 RSS 重复采集不产生重复行」。

**不依赖互联网**：用 `std::net::TcpListener` 在本地起一个极简 HTTP 服务，
提供 `/robots.txt`、`/feed.xml`、`/private/feed.xml`。

**限速间隔调短**：`http::set_min_interval(10ms)`。默认 2 秒会让这个测试多等好几秒。
集成测试是独立进程，改全局限速器不影响别的测试文件。

> **别把这个假服务改成非阻塞轮询**：`listener.incoming()` 是阻塞迭代器，
> accept 出来的连接默认就是阻塞的，这样才对。
> Task 9f 踩过的坑：**Windows 上非阻塞监听 socket accept 出来的连接
> 会继承非阻塞标志**，于是 `read()` 在数据还没到时立刻返回 `WouldBlock`，
> 服务端读不到请求头就提前回响应再断开，客户端拿到 `ConnectionReset`——
> 用例随机变红，而生产代码一点问题都没有。
> 真要改成轮询式 accept，**必须紧跟一句 `stream.set_nonblocking(false)`**。

**Files:**
- Create: `src-tauri/tests/collect_pipeline.rs`
- Modify: `src-tauri/tests/material_commands.rs`（评审要求的顺手修：过时的「将来的 Task 14」注释 + 一条 clippy `doc_lazy_continuation` 报错）

- [ ] **Step 1: 写文件**

创建 `src-tauri/tests/collect_pipeline.rs`：

> **5 条用例**：重复采集不产生重复行 / robots 拦截 / **404 要说清是状态码问题**
> （`collector.rs` 的 `resp.status >= 400` 守卫，否则全仓库零覆盖）/
> **两条**素材的分类与打分 / 超限截断并报出来。
>
> **另外钉住两个报告字段的语义**（它们的端到端样本以前区分不了）：
> - **`truncated` 不是 `fetched - inserted`**——二次采集 `fetched = 2 / inserted = 0`，
>   正确值是 `truncated = 0`，而 `fetched - inserted = 2`；
>   60 条那个用例（`fetched = 60 / inserted = 50`）两种算法都算 10，**撞车**。
> - **`failed_sources` 是源级错误数**——命令层靠它区分「N 个源出错」与
>   「N 处系统级问题」（`system_errors = errors.len() - failed_sources`），
>   两个数必须同源同口径。

```rust
//! 端到端采集测试：本地起一个假 HTTP 服务，跑真实的采集链路。
//!
//! 守的是 S2 的核心验收点：**同一 RSS 重复采集不产生重复行**。
//!
//! 为什么不用 mock HTTP：`collect_all` 的价值恰恰在于把
//! 「robots 判定 → 取内容 → 解析 → 分类 → 打分 → 指纹 → upsert」
//! 串起来跑一遍。mock 掉 HTTP 就等于把最容易出错的那段（指纹与 upsert）
//! 留在测试之外。
//!
//! 为什么不连真实互联网：CI 不该依赖第三方站点，且真实站点会变。
//! 本地假服务的行为完全可控。
//!
//! **限速器是进程级全局的**：`http::set_min_interval` 改的是全局状态，
//! 所以**本文件所有用例必须设成同一个间隔**——不同值会在并行下互相覆盖，
//! 轻则请求被拖慢，重则出现「某个用例把间隔改回去」的时序依赖。
//! 现状：全部 10ms。
//!
//! 这里**刻意不引入锁**：集成测试是**另一个 crate**，
//! 拿不到 `infra/http.rs` 里那把 `#[cfg(test)] pub(crate)` 的 `GLOBAL_LOCK`
//! ——编译 lib 依赖时 `cfg(test)` 不开，那个模块根本不存在。
//! 靠上面那条「所有用例设同一个间隔」的约定就够了。
//!
//! **注意 `set_min_interval` 是「整体替换」限速器**（换成一个全新的
//! `RateLimiter`），不是「改一个间隔值」：在途请求握着旧限速器里的闸门，
//! 替换之后的新请求从新限速器拿到**另一条**闸门——同域名的两个请求
//! 在替换点前后可能重叠，「单域名并发恒为 1」在替换点是断的。
//! 所以本文件只固定间隔的**取值**（5 处都是 10ms），
//! **不靠它断任何时序**——请求间隔不是本文件要守的东西，
//! 这里只断业务结果（抓到几条、入库几条）。

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use ip_desk_lib::domain::{collector, material, source_config};
use ip_desk_lib::infra::{db, http};
use ip_desk_lib::models::SourceConfig;

/// 假源站返回的 RSS。
const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>本地测试源</title>
    <link>http://127.0.0.1/</link>
    <description>测试</description>
    <item>
      <title>踩坑实录：一次线上故障复盘</title>
      <link>http://127.0.0.1/post/1</link>
      <description>&lt;p&gt;这是&lt;b&gt;摘要&lt;/b&gt;&lt;/p&gt;</description>
      <pubDate>Tue, 01 Dec 2026 10:00:00 +0800</pubDate>
    </item>
    <item>
      <title>新版本发布：值得一看</title>
      <link>http://127.0.0.1/post/2</link>
      <description>另一条</description>
    </item>
  </channel>
</rss>"#;

/// 假源站**第 2 次起**都返回的 RSS：标题与链接**完全相同**，只有摘要换了。
///
/// 用来验「二次采集真的把行刷新了」，而不只是「报了个 `updated = 2`」——
/// `updated` 计数来自 upsert 的写前预读，把 `DO UPDATE` 改成 `DO NOTHING`
/// 它照样报 2。只有摘要真的变了，才能证明行被刷新过。
///
/// **指纹必须不变**：同 `source_id` + 同 url + 同 title → 同指纹 →
/// 仍是「更新」而不是「新增」，用例的语义不变。
const FEED_UPDATED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>本地测试源</title>
    <link>http://127.0.0.1/</link>
    <description>测试</description>
    <item>
      <title>踩坑实录：一次线上故障复盘</title>
      <link>http://127.0.0.1/post/1</link>
      <description>&lt;p&gt;这是&lt;b&gt;更新后的摘要&lt;/b&gt;&lt;/p&gt;</description>
      <pubDate>Tue, 01 Dec 2026 10:00:00 +0800</pubDate>
    </item>
    <item>
      <title>新版本发布：值得一看</title>
      <link>http://127.0.0.1/post/2</link>
      <description>另一条（已更新）</description>
    </item>
  </channel>
</rss>"#;

/// 假源站的 robots.txt：禁止抓 `/private`。
const ROBOTS: &str = "User-agent: *\nDisallow: /private\n";

/// **慢端点**返回的 RSS：只有 1 条条目。
///
/// 用来测「撞上总时长上限」那条分支：这个端点会**真的睡够**
/// （见 `start_server` 里的 `SLOW_DELAY`），于是测试可以传一个
/// **明确小于**它耗时的上限，把那条分支真的走一遍。
const SLOW_FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>慢源</title>
    <link>http://127.0.0.1/</link>
    <description>测试</description>
    <item>
      <title>慢源的一条：耗时足够长</title>
      <link>http://127.0.0.1/slow/1</link>
      <description>慢源的摘要</description>
    </item>
  </channel>
</rss>"#;

/// 慢端点**真的睡多久**。
///
/// **必须真的睡**（而不是「假装慢」）：撞上限这条分支是靠
/// `Instant::elapsed()` 判的，端点不真的慢，测试就永远撞不上上限。
///
/// 取 **1.5 秒**：比测试用的上限（0.8 秒）**明确大**——
/// 不取「刚好卡在边界上」的值，那种值在机器负载高时会 flaky。
const SLOW_DELAY: Duration = Duration::from_millis(1500);

/// 生成一个含 `n` 条条目的 RSS。
///
/// 条目的**标题与链接各不相同**——指纹是 `sha256(source_id \x1f url \x1f title)`
/// （分隔符是单元分隔符 `\x1f`，不是 `|`；见 `domain/fingerprint.rs`），
/// 60 条如果都一样，会被去重成 1 行，就测不出「上限砍掉 10 条」了。
fn feed_with_items(n: usize) -> String {
    let mut s = String::new();
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<rss version=\"2.0\">\n<channel>\n");
    s.push_str("<title>多条目源</title>\n<link>http://127.0.0.1/</link>\n<description>测试</description>\n");
    for i in 0..n {
        s.push_str(&format!(
            "<item><title>第 {i} 条：批量采集测试条目</title>\
             <link>http://127.0.0.1/post/{i}</link>\
             <description>第 {i} 条的摘要</description></item>\n"
        ));
    }
    s.push_str("</channel>\n</rss>");
    s
}

/// 起一个本地 HTTP 服务，返回端口号。
///
/// 服务是「一次请求一个线程」的极简实现——测试用不着更完整的 HTTP 语义。
///
/// **别把监听 socket 改成非阻塞**：Windows 上非阻塞监听 accept 出来的连接
/// **会继承非阻塞标志**，于是 `read()` 在数据还没到时立刻返回 `WouldBlock`，
/// 服务端读不到请求头就提前回响应再断开，客户端拿到 `ConnectionReset`——
/// 用例**随机变红**，而生产代码一点问题都没有。
/// 这个坑在 Task 9f 踩过一次（回归测试见 `infra/robots.rs` 里的
/// `accepted_connection_is_switched_back_to_blocking`）。
/// 这里的 `TcpListener::bind` 是**默认阻塞**的，结构上躲开了它——
/// 但别为了「性能」改成 `set_nonblocking(true)`。
/// 真要改成轮询式 accept，**必须紧跟一句 `stream.set_nonblocking(false)`**。
fn start_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
    let port = listener.local_addr().expect("读本地地址").port();
    // 60 条条目的源：用来验「单源上限 50」会砍掉 10 条。
    // 用 `Arc` 是因为每个连接一个线程，闭包只能捕获**可共享**的引用。
    let big_feed = Arc::new(feed_with_items(60));
    // `/feed.xml` 被请求了几次：第 1 次回原版，第 2 次起回「摘要换了」的版本。
    // 每次 `start_server()` 都是新实例，各用例互不干扰。
    let feed_hits = Arc::new(AtomicUsize::new(0));
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            // 读写超时：客户端连上却把请求头发一半就断时，
            // `read_line` 会**永久阻塞**，那个线程就泄漏到进程结束。
            // 设 10 秒（与 `infra/http.rs`、`infra/robots.rs` 的假服务同量级）。
            //
            // **必须在 `try_clone` 之前设**：克隆出来的句柄要继承这个超时。
            //
            // 设置失败**不 panic**：这只意味着「这个平台不支持读写超时」，
            // 服务照常工作，只是失去了「客户端半途断开时的线程保护」。
            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
            let big_feed = big_feed.clone();
            let feed_hits = feed_hits.clone();
            thread::spawn(move || {
                let Ok(clone) = stream.try_clone() else { return };
                let mut reader = BufReader::new(clone);
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() {
                    return;
                }
                let path = request_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                // 读掉剩余请求头，直到空行
                loop {
                    let mut header = String::new();
                    match reader.read_line(&mut header) {
                        Ok(0) => break,
                        Ok(_) => {
                            if header == "\r\n" || header == "\n" {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }

                let (status, content_type, body): (&str, &str, &str) = match path.as_str() {
                    "/robots.txt" => ("200 OK", "text/plain; charset=utf-8", ROBOTS),
                    "/feed.xml" => {
                        // 第 1 次回原版；第 2 次起回「同标题同链接、摘要换了」的版本。
                        let n = feed_hits.fetch_add(1, Ordering::SeqCst);
                        (
                            "200 OK",
                            "application/rss+xml; charset=utf-8",
                            if n == 0 { FEED } else { FEED_UPDATED },
                        )
                    }
                    "/private/feed.xml" => {
                        ("200 OK", "application/rss+xml; charset=utf-8", FEED)
                    }
                    // **慢端点**：先真的睡够，再回响应。
                    // 睡在**这条连接的线程**里——每个连接一个线程，
                    // 所以不会挡住别的请求（`/robots.txt` 照常秒回）。
                    "/slow/feed.xml" => {
                        thread::sleep(SLOW_DELAY);
                        (
                            "200 OK",
                            "application/rss+xml; charset=utf-8",
                            SLOW_FEED,
                        )
                    }
                    "/big/feed.xml" => (
                        "200 OK",
                        "application/rss+xml; charset=utf-8",
                        big_feed.as_str(),
                    ),
                    // 其余路径（含 404 用例的 `/missing/feed.xml`）一律回 404。
                    _ => ("404 Not Found", "text/plain; charset=utf-8", "not found"),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            });
        }
    });
    port
}

/// 建库 + 建人设 + 建源，返回 `(临时目录, 连接池, ip_id)`。
///
/// **临时目录一起返回**，顺序由**调用点**保证：
/// 调用点写 `let (_dir, pool, ip_id) = setup(..)`——局部变量是
/// **逆声明顺序**析构的，于是 `pool` 先于 `_dir` 析构，连接先关、目录后删。
/// （元组本身是**按字段声明顺序**析构的，`TempDir` 排在第一位——
/// 直接把元组丢掉反而是目录先删。调用点必须按 `_dir, pool, ip_id` 的顺序接。）
///
/// 早先这里用 `std::mem::forget` 泄漏目录，理由是「连接池还在用那个文件」，
/// 但那会让每次跑测都往 `%TEMP%` 漏一批 db 文件。
/// `tests/ip_commands.rs` 与 `tests/material_commands.rs` 已经是这个写法。
fn setup(port: u16, path: &str) -> (tempfile::TempDir, db::DbPool, i64) {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let pool = db::open(&dir.path().join("ip.db")).expect("打开数据库");
    {
        let conn = db::conn(&pool).expect("取连接");
        conn.execute(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设')",
            [],
        )
        .expect("插入人设");
        let ip_id = conn.last_insert_rowid();
        source_config::save(
            &pool,
            &SourceConfig {
                id: 0,
                kind: "rss".to_string(),
                name: "本地源".to_string(),
                url: format!("http://127.0.0.1:{port}{path}"),
                category: None,
                weight: 1.0,
                enabled: true,
                created_at: None,
            },
        )
        .expect("保存采集源");
        (dir, pool, ip_id)
    }
}

/// 再加一个采集源，返回它的 id。
///
/// 源按 **id 升序**被采集（`source_config::list` 是 `ORDER BY id`），
/// 所以「先加的源先被采」——这决定了「第一个源很慢、第二个源快」
/// 那种场景的顺序。
fn add_source(pool: &db::DbPool, name: &str, url: &str) -> i64 {
    let saved = source_config::save(
        pool,
        &SourceConfig {
            id: 0,
            kind: "rss".to_string(),
            name: name.to_string(),
            url: url.to_string(),
            category: None,
            weight: 1.0,
            enabled: true,
            created_at: None,
        },
    )
    .expect("保存采集源");
    saved.id
}

/// **同一 RSS 重复采集不产生重复行** —— S2 的核心验收点。
#[tokio::test(flavor = "multi_thread")]
async fn repeated_collection_does_not_duplicate_rows() {
    // 限速间隔调短，否则每个请求要等 2 秒
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (_dir, pool, ip_id) = setup(port, "/feed.xml");

    // 第一次采集：全部是新增
    let first = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;
    assert!(
        first.errors.is_empty(),
        "首次采集不该有错误，实际: {:?}",
        first.errors
    );
    assert_eq!(first.fetched, 2, "应抓到 2 条，实际报告: {first:?}");
    assert_eq!(first.inserted, 2, "首次应新增 2 条，实际报告: {first:?}");
    assert_eq!(first.updated, 0, "首次不该有更新，实际报告: {first:?}");
    // **没砍条目时 `truncated` 就是 0**——守的是「`truncated` 恒非零」那类变异
    // （例如把 `truncated` 直接写成 `entries.len()`：首次采集就是 2 ≠ 0）。
    // 它与下面那句「`truncated` 不是 `fetched - inserted`」**分工不同**，两句都留。
    assert_eq!(
        first.truncated, 0,
        "首次采集没有条目被上限砍掉，truncated 应为 0，实际报告: {first:?}"
    );

    {
        let conn = db::conn(&pool).expect("取连接");
        assert_eq!(
            material::count(&conn, ip_id).expect("计数"),
            2,
            "首次采集后库里应有 2 行"
        );
        // 首次采到的是**原版**摘要（假服务第 1 次请求回 `FEED`）。
        let list = material::list(&pool, ip_id, None, None).expect("列素材");
        let row = list
            .iter()
            .find(|m| m.title.contains("踩坑"))
            .expect("应有一条踩坑素材");
        let summary = row.summary.as_deref().unwrap_or("");
        assert!(
            summary.contains("这是摘要"),
            "首次采集应拿到原始摘要，实际: {summary}"
        );
    }

    // 第二次采集：**全部是更新，行数不变**
    let second = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;
    assert!(
        second.errors.is_empty(),
        "二次采集不该有错误，实际: {:?}",
        second.errors
    );
    assert_eq!(second.fetched, 2, "仍应抓到 2 条，实际报告: {second:?}");
    assert_eq!(second.inserted, 0, "二次采集不应新增任何行，实际报告: {second:?}");
    assert_eq!(second.updated, 2, "二次采集应全部是更新，实际报告: {second:?}");

    // **`truncated` 不是 `fetched - inserted`**。
    //
    // 二次采集抓到 2 条、新增 0 条（全是更新），于是
    // `fetched - inserted = 2`，而正确的 `truncated = 0`
    // （2 条都没被单源上限砍掉）。这个样本**天然区分**两种语义：
    // 若把 `truncated` 算成 `fetched - inserted`，这里会报 2。
    //
    // 60 条那个用例区分不了——它 `fetched = 60 / inserted = 50`，
    // 两种算法都算 10，撞车了。
    //
    // **两条断言分工不同**：
    // - 这一句（`second.truncated == 0`）守的是「`truncated` **不是**
    //   `fetched - inserted`」——**只有它**能杀掉那个变异；
    // - 首次采集那句（`first.truncated == 0`）守的是「**没砍条目时
    //   `truncated` 就是 0**」——它杀掉「`truncated` 恒非零」那类变异。
    assert_eq!(
        second.truncated, 0,
        "没有条目被上限砍掉，truncated 应为 0（fetched - inserted = 2，不是 truncated），实际报告: {second:?}"
    );

    {
        let conn = db::conn(&pool).expect("取连接");
        assert_eq!(
            material::count(&conn, ip_id).expect("计数"),
            2,
            "重复采集后行数不应增加"
        );
        // **二次采集应真的刷新那一行**（假服务第 2 次请求回 `FEED_UPDATED`，
        // 标题与链接不变 → 指纹不变 → 仍是更新；摘要变了 → 行被刷新过）。
        //
        // 只断 `updated = 2` 验不了这件事：`updated` 计数来自 upsert 的写前预读，
        // 把 `DO UPDATE` 改成 `DO NOTHING` 它照样报 2。
        let list = material::list(&pool, ip_id, None, None).expect("列素材");
        let row = list
            .iter()
            .find(|m| m.title.contains("踩坑"))
            .expect("应有一条踩坑素材");
        let summary = row.summary.as_deref().unwrap_or("");
        assert!(
            summary.contains("更新后的摘要"),
            "二次采集应真的刷新摘要（DO UPDATE 生效），实际: {summary}"
        );
    }
}

/// robots.txt 禁止的路径**不能被抓**。
#[tokio::test(flavor = "multi_thread")]
async fn robots_disallow_blocks_collection() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (_dir, pool, ip_id) = setup(port, "/private/feed.xml");

    let report = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;
    assert_eq!(report.inserted, 0, "被 robots 禁止的路径不应入库");
    assert_eq!(report.fetched, 0, "被 robots 禁止的路径不应抓到内容");
    assert_eq!(
        report.errors.len(),
        1,
        "应记录一条错误，实际: {:?}",
        report.errors
    );
    assert!(
        report.errors[0].contains("robots"),
        "错误信息应说清是 robots 拦的，实际: {}",
        report.errors[0]
    );
    // **源级错误要计入 `failed_sources`**——命令层靠它区分
    // 「N 个源出错」与「N 处系统级问题」（`system_errors = errors.len() - failed_sources`）。
    // 这两个数必须同源同口径，否则用户会看到两个对不上的数字。
    assert_eq!(
        report.failed_sources, 1,
        "源级错误要计入 failed_sources（命令层靠它区分「源出错」与「系统级问题」），实际报告: {report:?}"
    );

    let conn = db::conn(&pool).expect("取连接");
    assert_eq!(
        material::count(&conn, ip_id).expect("计数"),
        0,
        "被 robots 禁止时库里不该有行"
    );
}

/// **源返回 404 时要说清是状态码问题**。
///
/// 守卫在 `collector.rs` 的 `resp.status >= 400`。
/// 以前它在整个仓库里**零覆盖**——删掉它，全部测试照样绿。
/// 真实场景：源搬家 / 下线 → 返回 404。
/// 不守的话，用户看到的是「内容不是合法的 RSS」——把「源没了」误报成「内容坏了」；
/// 要是 404 的正文碰巧能当 RSS 解析，垃圾素材还会被入库。
#[tokio::test(flavor = "multi_thread")]
async fn http_error_status_is_reported_as_such() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    // 假服务对这条路径回 404（`start_server` 的兜底分支）。
    let (_dir, pool, ip_id) = setup(port, "/missing/feed.xml");

    let report = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;
    assert_eq!(report.inserted, 0, "404 的源不该入库");
    assert_eq!(report.fetched, 0, "404 的源不该算抓到内容");
    assert_eq!(
        report.errors.len(),
        1,
        "应记录一条错误，实际: {:?}",
        report.errors
    );
    assert!(
        report.errors[0].contains("404"),
        "错误信息应说清是 404，实际: {}",
        report.errors[0]
    );
    // **源级错误要计入 `failed_sources`**——命令层靠它区分
    // 「N 个源出错」与「N 处系统级问题」（`system_errors = errors.len() - failed_sources`）。
    // 这两个数必须同源同口径，否则用户会看到两个对不上的数字。
    assert_eq!(
        report.failed_sources, 1,
        "源级错误要计入 failed_sources（命令层靠它区分「源出错」与「系统级问题」），实际报告: {report:?}"
    );

    let conn = db::conn(&pool).expect("取连接");
    assert_eq!(
        material::count(&conn, ip_id).expect("计数"),
        0,
        "404 的源不该往库里写任何行"
    );
}

/// 采来的素材要有分类、有热度分、有发布时间。
///
/// **两条素材都要断言**：只断第一条的话，分类器恒返回同一个桶（变异）
/// 照样全绿——第二条的分类与「没有 `pubDate` 也要打分」必须一起守。
#[tokio::test(flavor = "multi_thread")]
async fn collected_materials_are_classified_and_scored() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (_dir, pool, ip_id) = setup(port, "/feed.xml");
    let report = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;
    // 先断采集本身没出错：否则采集失败时下面只会报「0 != 2」，看不出根因。
    assert!(
        report.errors.is_empty(),
        "采集不该有错误，实际: {:?}",
        report.errors
    );

    let list = material::list(&pool, ip_id, None, None).expect("列素材");
    assert_eq!(list.len(), 2, "应采到 2 条素材，实际: {list:?}");

    // 标题含「踩坑」→ 避雷内容
    let avoid = list.iter().find(|m| m.title.contains("踩坑")).expect("应有一条踩坑素材");
    assert_eq!(
        avoid.category.as_deref(),
        Some("避雷内容"),
        "标题含「踩坑」应归到避雷内容，实际: {:?}",
        avoid.category
    );
    assert!(avoid.hot_score.is_some(), "采集来的素材应打分");
    assert!(
        avoid.published_at.is_some(),
        "有 pubDate 的条目应存下发布时间"
    );
    assert_eq!(avoid.source, "rss", "采集来的素材来源应是 rss");
    assert!(avoid.fingerprint.is_some(), "采集来的素材必须有指纹");
    // 摘要里的 HTML 要被剥成纯文本。
    let summary = avoid.summary.as_deref().unwrap_or("");
    assert!(summary.contains("这是摘要"), "摘要应被剥成纯文本，实际: {summary}");
    assert!(!summary.contains('<'), "摘要里的 HTML 标签应被剥掉，实际: {summary}");

    // 第二条：标题含「新版本」「发布」→ 热点选题；**没有 `pubDate`**。
    let other = list
        .iter()
        .find(|m| m.title.contains("新版本"))
        .expect("应有一条新版本素材");
    assert_eq!(
        other.category.as_deref(),
        Some("热点选题"),
        "标题含「新版本」「发布」应归到热点选题，实际: {:?}",
        other.category
    );
    assert!(
        other.hot_score.is_some(),
        "没有 pubDate 的条目也要打分（时效未知不等于不打分）"
    );
}

/// **撞上总时长上限**：已经入库的素材**必须保留**，计数不许丢。
///
/// 这条守的是「上限把采集掐断」这条分支的**后果**：
/// 以前上限写死成 180 秒，这条分支在测试里**根本跑不到**——
/// 把「已达上限」的文案改掉，没有一条测试会红。
///
/// **场景**：第一个源很慢（假服务真的睡 1.5 秒），第二个源很快。
/// 上限取 **0.8 秒**——**明确小于**慢源耗时，不取「刚好卡在边界上」的值
/// （那种值在机器负载高时会 flaky）。
///
/// 于是：第一个源处理完（素材入库、`inserted = 1`），
/// 进第二个源之前撞上限 → 第二个源**没被处理**。
///
/// **断言**：
/// - 第一个源的素材**确实在库里**（掐断**不许**回滚已入库的数据）；
/// - `inserted == 1`（计数不许丢）；
/// - `sources == 1`（第二个源没被处理）；
/// - 时限错误已记进报告（**不静默截断**）。
#[tokio::test(flavor = "multi_thread")]
async fn the_time_limit_stops_the_run_but_keeps_what_was_already_collected() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (_dir, pool, ip_id) = setup(port, "/slow/feed.xml");
    // 第二个源排在后面（源按 id 升序被采）。
    add_source(
        &pool,
        "第二个源",
        &format!("http://127.0.0.1:{port}/feed.xml"),
    );

    let report = collector::collect_all_with_limit(
        pool.clone(),
        ip_id,
        Duration::from_millis(800),
        |_pct, _msg| {},
    )
    .await;

    assert_eq!(
        report.inserted, 1,
        "第一个源的素材必须已入库（掐断不许回滚），实际报告: {report:?}"
    );
    assert_eq!(
        report.fetched, 1,
        "第一个源抓到 1 条，实际报告: {report:?}"
    );
    assert_eq!(
        report.sources, 1,
        "撞上限后第二个源不该被处理，实际报告: {report:?}"
    );
    assert!(
        report.errors.iter().any(|e| e.contains("总时长上限")),
        "撞上限必须记进报告的错误里（不许静默截断），实际: {:?}",
        report.errors
    );

    let conn = db::conn(&pool).expect("取连接");
    assert_eq!(
        material::count(&conn, ip_id).expect("计数"),
        1,
        "已入库的素材必须保留在库里"
    );
    let list = material::list(&pool, ip_id, None, None).expect("列素材");
    assert!(
        list.iter().any(|m| m.title.contains("慢源的一条")),
        "留下的是第一个源的素材，实际: {list:?}"
    );
}

/// **单源条数上限真的会砍条目，而且报告里说得出来**。
///
/// 60 条 → 单源上限 50 → 库里 50 行，报告里 `truncated = 10`。
///
/// `truncated` 的**非零值**只能在端到端里观测到（单元测试里那条纯函数
/// 只能验算术本身）——所以这条是 `truncated` 唯一的真实判别力来源。
/// （它验的是**非零值**；`truncated` 的**语义**由
/// `repeated_collection_does_not_duplicate_rows` 里那句 `truncated == 0` 钉住。）
#[tokio::test(flavor = "multi_thread")]
async fn entries_beyond_the_per_source_limit_are_truncated_and_reported() {
    http::set_min_interval(Duration::from_millis(10));

    let port = start_server();
    let (_dir, pool, ip_id) = setup(port, "/big/feed.xml");

    let report = collector::collect_all(pool.clone(), ip_id, |_pct, _msg| {}).await;
    assert!(
        report.errors.is_empty(),
        "采集不该有错误，实际: {:?}",
        report.errors
    );
    assert_eq!(report.fetched, 60, "应抓到 60 条，实际报告: {report:?}");
    assert_eq!(
        report.inserted, 50,
        "单源上限是 50，应只入库 50 条，实际报告: {report:?}"
    );
    assert_eq!(
        report.truncated, 10,
        "被上限砍掉的 10 条必须报出来，实际报告: {report:?}"
    );

    let conn = db::conn(&pool).expect("取连接");
    assert_eq!(
        material::count(&conn, ip_id).expect("计数"),
        50,
        "库里只该有 50 行"
    );
}
```

- [ ] **Step 2: 跑测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml --test collect_pipeline
```

Expected: PASS（5 条）

> 若 `repeated_collection_does_not_duplicate_rows` 报 `inserted` 不等于 2，
> **先打印 `first` 报告**（含 `errors`）再判断——多半是假服务器的响应格式不对，
> 而不是去重逻辑有问题。

- [ ] **Step 3: 跑全量测试**

```bash
cargo test --manifest-path src-tauri/Cargo.toml
```

Expected: 全绿

- [ ] **Step 4: 提交**

```bash
git add src-tauri/tests/collect_pipeline.rs src-tauri/tests/material_commands.rs docs/superpowers/plans/2026-12-10-s2-material-collect.md
git commit -m "test: 端到端采集——重复采集不产生重复行、robots 拦截、分类打分、超限截断"
```

---

## Task 15: 验收 + 文档同步

- [ ] **Step 1: 跑全套验收**

```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
pnpm test
pnpm typecheck
pnpm build
```

Expected:
- `cargo test` 全绿，**零失败零忽略**
- `cargo clippy --all-targets -- -D warnings` 退出码 0（**clippy/rustc 零告警**）；
  输出里仍有 **1 条 cargo manifest 层**的 `unused_dependencies` 警告
  （`tokio-cron-scheduler`，给 S3 的调度预留，**刻意留着**，不影响退出码——
  rustc 的 `-D warnings` 管不到 cargo 自己的 lint）
- `pnpm test` 全绿
- `pnpm typecheck` 零错误
- `pnpm build` 成功

> `cargo test` 的输出里若有 `ignored`，要确认那不是本切片新增的。
> 本切片**不允许**有被忽略的测试——每条测试都是护栏，忽略掉等于拆护栏。

- [ ] **Step 2: 手工验收（真机）**

> **这一步必须由人在真机上做**——它要启 GUI、点按钮、看界面。
> 自动化代理**做不了**这一步，也不许把它算成「已通过」。
> 代理应该把它标成**待人工验收**，并在最终报告里如实写明「Step 2 未执行，
> 需人工在真机上确认」，而不是谎称通过。

```bash
pnpm tauri dev
```

按顺序走一遍：

1. 应用能启动，`ip.db` 里 `material` 表多出 `published_at` 列；
2. 打开「素材库」页 → 手动录入一条标题为「千万别买这款」的素材
   → 列表里它的分类是**避雷内容**，热度列显示**未打分**；
3. 加一个采集源（填一个真实的 RSS 地址）→ 点「采集」
   → 进度条动 → 几秒后列表里出现新素材，分类与热度有值；
4. **再点一次「采集」** → 列表**行数不变**（只更新，不新增）；
5. 把采集源的开关关掉 → 再点「采集」→ 提示该源被跳过。

第 4 条是核心验收点；自动化版本在 `tests/collect_pipeline.rs`。

- [ ] **Step 3: 更新设计文档的 IPC 表**

`docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md`，
把 §6 的 IPC 表里这 7 行替换成：

```
| `list_materials` | ip_id, category?, limit? | Vec<Material> | 素材列表 |
| `add_material` | ip_id, title, content?, url?, category? | Material | 手动录入素材 |
| `collect_materials` | ip_id | TaskRun | 触发采集，异步返回任务（进度走 `task://progress`） |
| `list_sources` | — | Vec<SourceConfig> | 采集源列表 |
| `save_source` | source | SourceConfig | 新增/更新采集源（返回**落库后**的那一份） |
| `delete_source` | id | () | 删除采集源（源下有素材时拒绝） |
| `list_task_runs` | limit? | Vec<TaskRun> | 任务中心 |
```

并把「进度推送」那一段改成：

```rust
app.emit("task://progress", Progress { job: "collect_materials".into(), task_id: 42, pct: 50, msg: "正在采集：阮一峰周刊", done: false })
```

```ts
// **全局只订阅一次**（`ensureListening`），所有任务共用这一个监听器。
const unlisten = await onEvent<Progress>(PROGRESS_EVENT, (p) => {
  progress.value = p
  // **按 `taskId` 路由**：同一个 `job` 可能对应多条并发任务。
  progressByTask.value = { ...progressByTask.value, [p.taskId]: p }
  if (!p.done) return
  // **终态**：把这条任务从「正在采集」里摘掉——转圈才会消失。
  runningTaskIds.value = runningTaskIds.value.filter((id) => id !== p.taskId)
})
```

并在其后补一句说明：

> **`Progress` 有 `done` 字段**：进度事件是「至少发一条」而不是「恰好一条」，
> `pct = 100` 可能出现在中间（例如先报某个源采完）。前端要靠 `done = true` 判定结束，
> 不能靠「收到 100% 就是结束」。
>
> `Progress` 还带 `task_id`（任务记录 id）：同一个 `job` 可能对应多条并发任务，
> 前端靠它把进度事件路由到对应的那一条。

- [ ] **Step 4: 更新整体计划的切片地图与推迟项登记**

`docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md`：

**切片地图**里 S2 那一行改成：

```
| S2 | `2026-12-10-s2-material-collect.md` | 素材录入 + RSS 采集 + 去重 + 打分 | 同一 RSS 重复采集不产生重复行 | ✅ 已验收（337 Rust + 65 前端测试） |
```

（测试数按 Step 1 的实际输出填。）

**推迟项登记**里：

- 「CSP 为空」这一行 → 删掉，并在表格上方加一句：
  > CSP 已于 S2 落地（`tauri.conf.json` 的 `csp` + `devCsp`）。S2 起渲染的远端 RSS 标题与摘要已在 CSP 约束内。
- 「`material.hot_score` / `article.sim_score` / `source_config.weight` 可空化」这一行 → 改成：

```
| `material.hot_score` / `article.sim_score` / `source_config.weight` 可空化 | 三个字段当前是不可空的数值，但「还没打分」与「打了 0 分」不可区分 | **S2 已做 `material.hot_score`；`article.sim_score` 留 S3** | S2 把 `material.hot_score` 在 Rust 侧改成 `Option<f64>`——SQL 列本来就是可空的，**不需要迁移**。但 `001_init.sql` 里该列的默认值是 `0`，省略该列的 INSERT 会存成 `0.0`（读回来是「打了 0 分」）；`001` 已定稿不可改，而 SQLite 改默认值只能重建表（`material` 被外键引用、还带三个索引），代价大于收益。所以约定「**写入路径必须显式列出该列**」，并由 `hot_score_default_zero_is_a_trap_for_omitted_columns` 这条测试守着。`source_config.weight` **不改**：默认 1.0 已经表达了「未特殊配置」。`article.sim_score` 留到 S3（与 `article` 的其它字段一起处理） |
```

**已完成的前置工作**里追加：

```
- [x] S2 计划写完（`2026-12-10-s2-material-collect.md`）
- [x] S2 切片验收通过：`cargo test` 337 全绿、`clippy` 退出码 0、`pnpm test` 65 全绿、`pnpm typecheck` 零错误、`pnpm build` 通过
  - 核心护栏：`tests/collect_pipeline.rs` 的**端到端采集测试**（本地假 HTTP 服务，不依赖互联网）证明「同一 RSS 重复采集不产生重复行」
  - 契约护栏：`tests/material_commands.rs`（Tauri mock runtime）+ `src/api/__tests__/material.test.ts`（前端 invoke 形状）两头钉住参数名
  - 采集自律已落到代码：单域名并发 1、间隔 ≥ 2 秒、robots.txt 判定、总时长上限、一键停用
  - 唯一未自动化的一步：**真机 GUI 上手点**（手动录一条 → 看分类与热度；采集一次 → 再采一次看行数不变）。这条依赖人工在屏幕前操作，已用端到端测试覆盖其语义，但没做端到端点击验证
```

- [ ] **Step 5: 提交**

```bash
git add docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md
git commit -m "docs: 同步 S2 的 IPC 表、切片地图与推迟项登记"
```

---

## 本切片明确不做的事（留给后续）

这几条是评审时提出来、但**本次刻意不改**的。记在这里，免得下次当成漏做的。

| 事项 | 为什么现在不做 | 什么时候做 |
|---|---|---|
| **僵死 `running` 任务的回收**（进程被杀 / 后台任务 panic，任务行永远停在 `running`） | 需要一个「应用启动时把上次遗留的 `running` 任务标记为失败」的启动钩子，属于任务中心的生命周期管理，不属于「采集」这条线。（**任务体 panic 这一半已在 Task 9c 修掉**：后台任务套一层 `tokio::spawn`，panic 被接成 `JoinError`，随即把任务标成 failed。剩下的只有「进程被杀」这一种） | S3 做任务中心时 |
| `IpProfile` 的**serde** 问题（缺字段时 serde 英文原文漏给用户） | `IpProfile` 是 S1 既有代码，本切片只碰 `SourceConfig`。顺手改它会让 S1 的既有断言受影响，收益不抵风险。（**它的错误文案泄漏已在 Task 9b 修掉**——那是另一回事） | 单独一条 S1 修补 |
| **IPC 层的「参数类型不对」错误仍是 serde 的英文原文**（比如前端传 `id: "abc"`） | 这不是「缺字段」——**缺字段**已经由容器级 `#[serde(default)]` + domain 层的中文错误兜住了（Task 9i）。但「类型不对」是 Tauri 在**进命令之前**就拒绝的，错误由 Tauri 的参数解析层生成，**本切片改不动**（要改得给每个命令写自定义 `CommandArg`，那是横切所有命令的大改） | 全切片收尾时统一处理（Task 15 之后单独一条） |
| 采集源名称里含「；」「，」导致汇总文案有歧义 | 文案是「；」分隔的纯文本，源名带分隔符会读起来断句。改成结构化展示会动到整个文案层 | 与「任务中心」一起重做文案层 |
| 命令层直接调 `infra::db::conn` | 分层洁癖：`commands/**` 理论上该调 `domain/**` 的函数。但 `conn()` 只是取连接、不是 SQL，Task 9 的命令都是「取连接 → 调 domain 函数」的形状，再包一层收益不大 | 分层规则统一调整时 |
| ~~静态守卫抓不住裸插值~~ | **Task 9d 已解决**：办法不是去猜 `e` 是什么类型，而是改一条约定——`domain/**` 与 `commands/**` 里**不许出现 `{e}`**（已翻好的错误改名成 `msg` / `reason` 再插值）。新守卫 `domain_and_command_layers_do_not_interpolate_bare_error_variables` 把这个洞补上了 | 已完成 |
| ~~`SourceConfig` 的 `#[serde(default)]` 把缺省的 `id` 补成 0~~ | **Task 9i 已解决**：输入类型 `SourceConfigInput.id` 是 `Option<i64>`，**没传 id 直接报中文错**（「缺少采集源 id，无法确定是新建还是更新」），不再静默新建一条；`id == 0` 才是明确的「新建」 | 已完成 |
| `cargo fmt` 没跑 | 仓库**整体**不是 fmt-clean 的（19 个文件有偏差，多是本切片没碰过的），说明本仓库不把 fmt 当门禁。只格式化本切片碰过的文件会让 diff 变噪、掩盖实质改动 | 单独一条「全仓库 fmt」清理 |
| 「`errors` 非空 ⇒ 任务失败」这条业务规则该放哪一层 | 现在放在命令层（`finish_collect_job` 里判 `report.errors.is_empty()`），规则本身没错，只是「判定成功/失败属于业务规则还是编排细节」可以再讨论 | 做任务中心时统一 |
| `Progress` 加 `Deserialize` | 进度事件只从后端**发**给前端，前端不会反序列化它。`Deserialize` 目前只是为了让 `Progress` 与其他模型形状一致 | 无 |
| ~~`SourceConfig` 的容器级 `#[serde(default)]` 会静默重置字段~~（代码质量复审 I-1） | **Task 9i 已解决**：做法不是去猜「默认值该是什么」，而是**拆出一个输入类型** `SourceConfigInput`——字段用 `Option`，`None` = **没传 = 不改它**。`SourceConfig` 本身**摘掉了 `Deserialize`**，于是「静默重置」这个 bug 在类型上不可能再发生 | 已完成 |
| ~~同一个源可以被并发采集~~（代码质量复审 m-6） | **Task 9i 已解决**：`acquire_collect_slot` 按人设 id 占位，**同一个人设**不能同时采两次，不同的人设可以。守卫**只存在内存里**——进程重启自然清空；记进数据库反而会让「进程被杀留下的 `running` 行」**永久挡住**这个人的所有采集（那属于 S3 的任务中心） | 已完成 |
| **`mark_task_running` 失败后仍然继续跑**（代码质量复审 m-5） | 失败要连续两次都失败才会走到这里（`write_with_retry` 已经重试过一次），实际影响只是那条任务「显示成功，但 `started_at` 为空、`attempt` 是 0」——纯外观不一致。为它改 `mark_running` 的 SQL 语义不值当 | S3 做任务中心时 |
| **`tokio-cron-scheduler` 是未使用的依赖**（代码质量复审 m-7） | 这是**本切片之前就存在**的（`Cargo.toml:29-34` 说明了「为后续切片预留，先不删」的策略；S3 的调度要用它）。**S2 已查清：它不影响 clippy 的退出码**——那是 cargo **manifest 层**的警告，rustc 的 `-D warnings` 管不到 cargo 自己的 lint，删它也换不来退出码变化 | S3 做调度时真正用上它；若届时仍未用上再删 |
| **`run_guarded` 把任务名写死成 `JOB_COLLECT`**（代码质量复审 Q-4） | 函数签名是通用的（「跑一个后台任务」），但发出去的进度里 `job` 字段是硬编码的。今天**只有采集一个调用者**，加 `job: &str` 参数属于投机性泛化；S3 要复用这套状态机做任务中心时，那一轮自然会把它参数化 | S3 做任务中心时 |
| **`finish_if_not_finished` 的 `bool` 返回值在生产路径上无人使用**（代码质量复审 Q-5） | 两处调用点都 `.map(|_| ())` 丢掉了它。留着的理由是**将来**要按「到底改没改」区分文案时不用改签名；现在透出来只会让 `WriteOp` 的返回类型跟着变，多一处改动没多一处收益 | S3 做任务中心时 |
| **静态守卫的实现住在 `infra/db.rs` 的 `#[cfg(test)] mod tests` 里**（代码质量复审，9h 复审提出） | 守卫扫的是 `domain/` + `commands/` + `state.rs` + `error.rs`，**与数据库毫无关系**，住在 infra 层属于语义错位；而且 `infra/db.rs` 已经 1683 行了。**复审的结论是「判断成立，但本轮不必搬」**：搬家是纯机械改动，**总数不变**（要搬的是 3 条用例 + 9 个 helper；lib 277→274、集成 13，总数仍 287），集成测试里 `env!("CARGO_MANIFEST_DIR")` 依然可用、不用动 crate 可见性——但**helper 与自检样本要整体搬**，别只搬断言 | 单独一条「把静态守卫搬成 `src-tauri/tests/style_guard.rs`」（顺带改计划里写死的条数） |
| **`brief_error` 守卫现在不扫测试模块了**（覆盖面收窄，9h 复审 N3） | F3 让两条守卫都走 `strip_test_module`。**今天没有实际损失**（被扫范围内没有任何测试模块调用 `brief_error(`，只有 `domain/ip_profile.rs` 的文档注释提到它），而且测试代码本就不进用户文案 | 与「守卫搬家」一起做（搬的时候顺手重新确认覆盖面） |
| **规则分不清「日志宏」与「用户可见文案」**（9h 复审 N4） | `tracing::debug!("…{e}")` 会被裸插值守卫判违规。`src/lib.rs:44` 现在正好是这样一行（**不在扫描范围**，所以没报）。要扩大扫描范围（比如扫 `src/` 根下全部 `.rs`）就得先给 `tracing::` 宏开豁免 | 与「守卫搬家」一起做 |
| **进度文案断言只钉**后缀**，错误详情塞进**前缀**仍会漏**（9h 复审第二轮，N1 的残余） | 复审建议再加一条 `assert_eq!(last.msg.matches('（').count(), 1, …)`。**没加**：`summarize()` 的错误文案里带着**用户自己起的源名**，源名里可以有全角括号（`我的源（测试）`）→ 全角括号个数会变成 2 → 这条断言**误伤**合法输入。而且真正的泄漏风险（英文原文）已经被 `material.rs:800` 那条断言盖住了；「中文原因跑进前缀」只是假设性的变异形态，不是真实缺陷 | 与「守卫搬家」一起做（那时把断言改成数**精确后缀**的出现次数，而不是数全角括号） |
| **更新路径的「丢更新」杀不掉**（9i 复审第二轮记录） | 把更新分支的 `get_with(&tx, id)` 改成读**事务外**的连接，这条变异**杀不掉**：丢更新需要「读与写之间夹进一个并发写者」，而 `IMMEDIATE` 事务一上来就拿了写锁，单线程测试里**无法确定性复现**。代码里读与写**确实在同一个 `tx` 上**（人工核对即可）。要它可测，得往 `save_input` 里插一个测试钩子——那是为了一条断言改生产代码的形状，不划算 | 若将来采集源支持**多窗口并发编辑**，再回来设计这条用例 |
| 同一条源里「既无标题又无链接」的条目会**塌缩成一行**（静默丢数据） | `parse_feed` 把这种条目兜底成 `"(无标题)"`，而指纹公式 `sha256(source_id \|\| '' \|\| (url ?? '') \|\| '' \|\| title)` 里 title 就是那个**常量** → 同源内的 N 条退化条目算出**完全相同**的指纹 → `ON CONFLICT` 把它们**静默合并成 1 行**（后写的覆盖先写的），而汇总里的 `inserted=1 / updated=N-1` **看不出来**。**不改**是因为指纹公式已被 `migrations/001_init.sql` **冻结**（要改必须新开迁移），改了会让**所有现存素材**的指纹全变 → 下次采集把每一行都当成新行**重插一遍**（数据重复） | **S3**：在**不动公式**的前提下，让 `parse_feed` 的兜底标题带上**内容相关的区分信息**（例如摘要的哈希），使同源内的退化条目指纹不同；或由采集器**显式统计**被折叠的条目数并在汇总里报出来（像 `truncated` 那样），至少**不静默** |

---

## 切片自检清单

实现完成后逐条核对：

- [ ] `material` 表有 `published_at` 列，`hot_score` 在 Rust 侧是 `Option<f64>`
- [ ] 「未打分」在**库里**存成 NULL（不是 0.0）——写入路径必须显式列出 `hot_score` 列
- [ ] 「未打分」与「0 分」在**序列化后**仍是两回事（`null` vs `0`）
- [ ] v1 → v2 的**增量升级路径**有测试，升级既不丢老素材的**行**，也不**改写**它的字段值（fingerprint / hot_score / used_count）
- [ ] 指纹公式与 `001_init.sql` 的规格表**逐字一致**（`None` 与 `Some(0)` 不撞）
- [ ] `classify` 是**纯文本**入口、`classify_html` 是 HTML 入口——纯文本里的尖括号内容不丢字
- [ ] 两个入口用 `PlainText` / `Markup` **newtype** 分开——传错类型**编译不过**
- [ ] 空白（`&nbsp;`、换行）**不会**把多字中文关键词切开（匹配前要去空白）
- [ ] 小数点与连字符词**不会**被标签边界切开（`3.14`、`well-known`）
- [ ] 「小数」与「句末」分得开：`3.` + `14` → `3.14`，但 `today.` + `50% off` → `today. 50% off`
- [ ] 闭合类标点（`)` `]` `}` `"` `'`）后**要**留空格（`(note) hello`，不是 `(note)hello`）
- [ ] 只含非 ASCII 空白的节点（`&nbsp;`、全角空格）**整块剔掉**，不进正文
- [ ] 分类优先级是**跨字段的全局优先级**（摘要里的避雷词压过标题里的争议词）
- [ ] 时效按**小数天**连续衰减（跨 24 小时边界不跳变），`format_local` 用 `earliest()` 不用 `single()`
- [ ] `hot_score` 遇到 NaN 权重返回 0.0 而不是 NaN（NaN 存进 SQLite 会变成 NULL）
- [ ] `hot_score` 遇到 ±inf 权重由 `clamp` 夹到 0.1 / 3.0（有测试钉住）
- [ ] upsert 的**写库**走单条原子的 `ON CONFLICT(ip_id, fingerprint) DO UPDATE`，**不靠「先 SELECT 查重再 INSERT」决定写不写**。（`domain/material.rs` 里确实有**一次 SELECT 预读**，但它**只用来算采集报表的「新增 / 更新」标志位**，不参与写入决策；即便两个采集并发，也插不出重复行——`concurrent_upserts_of_the_same_material_keep_exactly_one_row` 钉住了这一点）
- [ ] upsert 的 `DO UPDATE` **不碰** `used_count`
- [ ] `domain/**` 里**没有** `use tauri::`
- [ ] SQL 只出现在 `domain/<entity>.rs`
- [ ] 插入语句**没有**列 `created_at` / `updated_at`
- [ ] `material` 的 UPDATE **没有**写 `updated_at`（表里没这列）
- [ ] 采集：单域名并发 1、间隔 ≥ 2 秒、robots 判定、总时长上限、可一键停用
- [ ] 采集报告里有 `truncated`：被单源上限砍掉的条目数**报出来了**（否则用户以为条目丢了）
- [ ] `truncated` **不是** `fetched - inserted`（真实数据里源级「已存在→更新」会让两者不等；测试样本要能区分这两者）
- [ ] 采集器收尾文案与命令层汇总文案的**错误数同源同口径**（都用 `failed_sources`），不出现「2 个源出错」紧跟着「3 处出错」
- [ ] 任务状态写库失败**没有被 `let _ =` 吞掉**：失败要重试一次 + `tracing` 记录 + 终态文案说实话（「任务结果未能写入数据库」）
- [ ] 任务行不会永远停在 `running`（`mark_running` / `finish` 都有失败处理）
- [ ] `Progress` 带 `task_id`，前端能区分并发跑的两条采集流；前端**只订阅一次**进度事件，不在每次采集时退订重订
- [ ] `collect_materials` 先校验人设存在再落任务（否则白跑一轮采集、最后全撞外键）
- [ ] **前端发来的残缺表单不许漏出 serde 的英文原文**：`SourceConfigInput` 带容器级 `#[serde(default)]`，缺的字段落成 `None`（**不是**补默认值）；`SourceConfig` 本身**摘掉了 `Deserialize`**（Task 9i）
- [ ] 读某个源的状态失败 → **记进 `errors`**（不能当成「停用」而静默跳过）；`skipped` 只算「确实被停用」
- [ ] 采集的**终态进度文案按状态区分**（没有源 / 撞时长上限 / 有源出错 / 正常完成），不是一律「采集完成」
- [ ] 给用户的错误**一律中文**：SQLite 英文原文只进 `tracing::debug!`；`domain/**` 与 `commands/**` 不得调用 `brief_error`（守卫测试守着）
- [ ] **裸插值也没有英文外泄**：`format!("...{e}")` 里的 `e` 若来自 `rusqlite::Error`，一律经 `brief_db_error(&e)`；静态守卫看不见这类位置，靠运行时测试钉住
- [ ] `domain/ip_profile.rs` 的 10 处数据库错误全部走 `brief_db_error`
  - 不变量：`domain/ip_profile.rs` 里的**每一条**数据库错误路径都经 `brief_db_error`，SQLite 英文原文不进用户可见文案
- [ ] **所有 `JoinError` 都不进用户可见文案**：17 处（`commands/material.rs` 8 + `commands/task.rs` 1 + `commands/ip.rs` 3 + `commands/settings.rs` 2 + `domain/collector.rs` 3）统一走 `crate::error::blocked_task_failed`，英文原文只进 `tracing::debug!`
  - 不变量：`blocked_task_failed`（`src-tauri/src/error.rs`）把英文原文只进 `tracing::debug!`，返回给用户的是中文「{上下文}的任务失败」——**凡是 `JoinError` 都走它**
- [ ] **`domain/**` 与 `commands/**` 里没有裸 `{e}` 插值**（守卫测试 `domain_and_command_layers_do_not_interpolate_bare_error_variables` 守着）；已翻好的错误用 `msg` / `reason` 这样的名字插值
- [ ] **`infra/**` 里的用户可见错误也是中文**：设置文件写盘失败（`infra/config.rs::save()`，经 `save_settings` 原样弹给用户）与钥匙串错误（`infra/keyring.rs`，按变体分档）都不带英文原文；**启动期**的英文错误是有意保留的（给开发者看）
- [ ] **`infra/robots.rs` 的假 HTTP 服务**：accept 出来的连接**改回了阻塞模式**（Windows 上会继承监听 socket 的非阻塞标志，不改回来就会随机 `ConnectionReset`）；收摊判据是**请求收够了**（`expect`），不是「时间到了」；**生产代码 `check()` 的 fail-open 口径没被改动**
- [ ] `collect_materials` 的人设预检**区分**「人设不存在」与「数据库出错」——数据库正忙不会被报成「人设不存在」
- [ ] 「任务结果未能写入数据库」这条分支**有测试**覆盖，断言文案是中文、不含 SQLite 英文原文
- [ ] **错误文案用半角冒号「: 」，进度文案用全角「：」，且一条消息里不许两种冒号并存**
  - **S2 的实际口径（比「进度文案不嵌错误文案」宽一档，且是**故意的**）**：终态进度文案里**保留**错误详情，但**以全角口径重渲染**（`to_progress_punctuation` 把分句冒号「: 」换成「：」）——因此整条终态进度**不出现半角的分句冒号「: 」**（URL 里的 `https:` 等技术记号除外），错误详情**一个字都不丢**
  - **为什么不能直接「把原因挪进任务行」**：S2 **没有任务中心界面**（任务中心在 S3），终态进度文案是 S2 里用户**唯一**的诊断入口；挪走等于让用户看不到失败原因
  - **登记**：S3 任务中心落地后，回退到严格口径「进度文案不嵌错误文案，原因只进任务行」
- [ ] 裸插值守卫**抓得住 Debug 形态**（`{err:?}` / `{e:?}`）与普通形态（`{err}`），名单是 `e` / `err` / `error` / `cause`
- [ ] 守卫的**测试模块截断判据**是「这一行就是一个 `mod tests` 声明」——字符串字面量里的 `"mod tests {"` **不得**让守卫静默少扫半个文件
- [ ] **两条守卫的扫描范围一致**：`domain/` + `commands/`（递归）+ `state.rs` + `error.rs`
- [ ] `brief_http_error(`（中文映射）**不被** `brief_error(` 守卫误伤；`infra/db.rs` 那个产英文的仍叫 `brief_error`
- [ ] 后台任务体 panic 时，任务行会被标成 `failed`（不会永远停在 `running`）
- [ ] 后台任务体 panic 时，**还补发了 `done = true` 的终态进度**——前端只等 `done = true`，不发的话采集页的进度条**永远转圈**（用户看到的是「界面卡住」而不是「任务失败」）；这条路径有**确定性回归测试**（`run_guarded` 注入一个 panic 的 job）
- [ ] 任务行**不会**被 panic 处理器从 `success` **改回** `failed`——`finish_if_not_finished` 带 `AND status IN ('queued','running')` 守卫，已经写完的采集汇总文案也不被覆盖
- [ ] **上面那条守卫在调用点上有回归保护**：把 `run_guarded` 里的 `finish_if_not_finished` 换回 `finish`，`panic_after_a_successful_write_keeps_the_task_successful` **必须变红**——（只测 domain 层那条不够：它绕过 `run_guarded`；只测「panic 标失败」那条也不够：任务还在 `running` 态，两个函数结果完全一样）
- [ ] 写任务结果失败时，**再尽力把任务行标成 failed**——不会留下一条永远停在 `running` 的行
- [ ] `infra/http.rs` 的错误文案冒号是**半角**「: 」，与全仓库「错误文案用半角、进度文案用全角」的口径一致
- [ ] 「任务结果未能写入数据库」这条**进度**文案是 `（任务结果未能写入数据库）`——**它自己**不带冒号、不带原因；**原因在任务行**里，用**半角**冒号：`任务结果未能写入数据库: {原因}`。**整条终态进度文案**里不许出现半角的**分句冒号**「: 」（URL 里的 `https:` 等技术记号除外）——汇总里的错误详情一律**以全角口径重渲染**（代码质量复审 E-2 的口径）
- [ ] `infra/http.rs::brief_error` 已改名为 `brief_http_error`——`brief_error` 这个名字**只**指向 `infra/db.rs` 那个（产出英文的），静态守卫按名字扫时不会再误判中文那个
- [ ] 静态守卫认得的错误变量名不止 `{e}`（还有 `err` / `error` / `cause`），且**只扫生产代码**——`mod tests {` 之后的内容不算（那里大量 `{err}` 是断言消息，不是用户可见文案）
- [ ] `SourceConfig` **不能**被反序列化（摘掉了 `Deserialize`），输入走 `SourceConfigInput`——「**没传 = 不改它**」
- [ ] 采集源**部分更新**不静默重置 `enabled` / `weight` / `category`；`category: null`（显式清空）与「没传 category」**分得开**（`Option<Option<String>>`）
- [ ] 采集源**没传 id** 时报中文错（「缺少采集源 id，无法确定是新建还是更新」），**不**静默新建一条
- [ ] **同一个人设**不能同时采两次（并发采集守卫），**不同的人设**可以；守卫占位**只存在内存里**，进程重启后自然清空（记进数据库反而会让「进程被杀留下的 `running` 行」永久挡住这个人的所有采集）
- [ ] 用户可见文案的冒号分两类且不混：**错误文案**（「出了什么问题」）用半角「: 」，**进度文案**（「具体是什么」）保持全角「：」
- [ ] **没有**自动发布、**没有**登录态抓取、**没有**携带 Cookie
- [ ] API key 仍然只走 keyring，配置里只有 `keyring_service` / `keyring_user`
- [ ] CSP 已落（`csp` + `devCsp`）
- [ ] 提示词模板里**没有**「IP」二字（本切片不新增提示词，但要确认没破坏）
- [ ] `cargo clippy --all-targets -- -D warnings` 退出码 0
- [ ] `pnpm test` / `pnpm typecheck` / `pnpm build` 全过
- [ ] 没有新增被 `#[ignore]` 的测试
- [ ] 计划里的代码块与仓库文件**逐字一致**：`python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md --check` 退出码 0

