# 个人 IP 内容闭环系统 · 实施计划总览

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 用 Tauri 2 + Vue 3 + SQLite 交付「个人 IP 内容闭环系统」桌面端，一次交付 V0.1/V0.2/V0.3 全量能力。

**Architecture:** 四层单向依赖（渲染层 → 命令层 → 领域层 → 基础层）。业务规则全部在 Rust 领域层，前端只做展示与表单校验。全部状态落本地 SQLite，不部署服务端。

**Tech Stack:** Tauri 2.9 / Rust 2024 edition (MSVC toolchain) / Vue 3.5 + TS 6 + Vite 8 / Pinia 4 / vue-router 5 / Naive UI 2.45 / ECharts 6 / SQLite (rusqlite 0.43 bundled + r2d2 0.8)

**设计文档：** `docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md`

---

## 切片地图

每个切片独立可验收，**切片跑通才开下一个**。详细计划文件在各自开工前写。

| 切片 | 计划文件 | 内容 | 验收 | 状态 |
|---|---|---|---|---|
| S0 | `2026-12-10-s0-foundation.md` | 脚手架、DB、迁移、IPC 骨架、设置页 | 重启不丢数据；`cargo test` + `vitest` 全绿 | ✅ 已验收（53 Rust + 3 前端测试） |
| S1 | `2026-12-10-s1-ip-profile.md` | 人设配置 + 提示词实时预览 | 改人设即时看到四段提示词全文变化 | ✅ 已验收（75 Rust + 11 前端测试） |
| S2 | `2026-12-10-s2-material-collect.md` | 素材录入 + RSS 采集 + 去重 + 打分 | 同一 RSS 重复采集不产生重复行 | ✅ 已验收（337 Rust + 65 前端测试） |
| S3 | `2026-12-10-s3-generate-qc.md` | 生成 + 流式 + 质检五项 | 产出达标文并保存；禁用词拦截生效 | ✅ 已验收（487 Rust + 163 前端测试） |
| S4 | `2026-12-10-s4-platform-rewrite.md` | 平台改写 + 导出 MD + 剪贴板 | 一稿四版，导出可直接发布 | ✅ 已验收（576 Rust + 202 前端测试）· 真机：启动与界面已验，**模型链路**待人工 |
| S5 | `2026-12-10-s5-publish-record.md` | 发布回填 + 状态流转 | draft→approved→published 全链路：批准命令、回填 upsert、发布记录列表、取消语义改 `cancelled`、任务中心 5 秒轮询 | ✅ 已完成（630 Rust + 229 前端测试）· 真机：全链路已验 |
| S6 | `2026-12-10-s6-comments.md` | 评论导入 + 公开页抓取 + LLM 打标 | 评论带三组标签入库：粘贴导入、公开页抓取、轻量模型批量打标（情感倾向／用户意图／话题类型），两种来源两种去重口径，打标计入每日模型调用上限 | ✅ 已完成（743 Rust + 254 前端测试）· 真机：全链路已验，**模型服务用的是本地假 OpenAI 兼容服务**（真机上的 `192.168.18.14:11434` 连接超时） |
| S7 | `2026-12-10-s7-digest-prompt.md` | 复盘摘要 + 提示词版本 + 切换 | 反馈指令实际改变下一批文章写法，可回滚 | ✅ 已完成（855 Rust + 315 前端测试）· 真机：全链路已验，**模型服务用的是本地假 OpenAI 兼容服务**（真机上的 `192.168.18.14:11434` 连接超时） |
| S8 | `2026-12-10-s8-dashboard.md` | 数据看板 | 平台对比与趋势图正确 | ✅ 已完成（878 Rust + 350 前端测试）· 真机：看板页已验（四个数字格、两张平台柱状图 + 一张趋势折线、**y 轴从 0 起**、爆款/扑街两份清单都有行；换人设与换周期数字跟着换；**0 条 console error/warning、0 个 HTTP ≥ 400**） |
| S9 | `2026-12-10-s9-backup-schedule.md` | 备份恢复 + 调度 + 更新器 | 备份可恢复；定时任务按频率跑 | 未开始 |

---

## 全局约定（所有切片遵守）

### 目录与命名

| 约定 | 规则 |
|---|---|
| Rust 模块 | `src-tauri/src/{commands,domain,infra}/`，`infra` 只做技术设施，`domain` 只做业务规则，`commands` 只做参数校验与事务编排 |
| 领域层禁依赖 | `domain/**` 不得 `use tauri::`，保证可脱离 Tauri 单测 |
| 前端 store | 按域拆 `src/stores/{ip,material,article,publish,feedback,prompt,task,settings,dashboard}.ts` |
| 前端 API | `src/api/` 按域分文件，薄封装 `invoke`，错误统一走 `withToast` |
| 类型 | `src/types/models.ts` 与 `src-tauri/src/models.rs` 一一对应，字段名 snake_case ↔ camelCase 用 serde `rename_all` |
| 命令命名 | `动词_名词`，全部返回 `Result<T, String>` |

### TDD 约定

Rust 领域层与 infra 层**先写失败测试再写实现**：

1. 写测试（放 `src-tauri/src/<module>.rs` 的 `#[cfg(test)] mod tests` 或 `src-tauri/tests/*.rs`）
2. `cargo test --manifest-path src-tauri/Cargo.toml <filter>` 确认失败
3. 写最小实现
4. 同命令确认通过
5. 提交

前端 api 层与 store 用 vitest，同样红→绿。

### 提交约定

每个 Task 至少一次提交，消息用中文 + 语义化前缀：

```
feat(infra): SQLite 连接池与迁移执行器
test(domain): 提示词组装四段拼接
fix(qc): 禁用词匹配忽略大小写
```

### 验证约定

每个切片结束前必须同时满足：

```bash
cargo test --manifest-path src-tauri/Cargo.toml          # 全绿
cargo clippy --manifest-path src-tauri/Cargo.toml -- -D warnings
pnpm test                                                  # vitest 全绿
pnpm build                                                 # vue-tsc 无错误
```

并按切片的「验收」列手工走一遍路径。

### 唯一约束与 upsert 约定

`001_init.sql` 给下列表加了唯一约束，**重复写入会抛 UNIQUE 错误**。后续切片（尤其 S2 采集、S5 发布回填、S7 复盘）必须用 upsert，不得直接 INSERT 撞约束：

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
> 注意冲突目标必须与索引谓词**完全一致**：写成 `ON CONFLICT(record_id, content)`（漏掉 WHERE 子句）
> 会报 `ON CONFLICT clause does not match any PRIMARY KEY or UNIQUE constraint`。
>
> 之所以强调这一点：「先 `SELECT` 查重、再 `INSERT`」是 TOCTOU 竞态——并发导入两条相同的手动评论时，
> 两条都通过 SELECT 检查，后一条仍会撞唯一约束报错。带谓词的 `ON CONFLICT` 由数据库原子仲裁，天然免疫。

> `001_init.sql` 已定稿，后续切片只能通过新增 `002_*.sql` 迁移改结构，**不能再改 001**。

### 时间戳插入约定

**插入语句一律不列 `created_at` / `updated_at` 两列。**

显式写空串会覆盖掉 DB 的 `datetime('now','localtime')` 默认值，
列表页会出现空的创建时间，且没有任何测试会红。

> 实体模型（`src-tauri/src/models.rs`）的这两个字段是 `String` 且默认值为空串——
> 用 `..Default::default()` 组装实体时**不要**把它们写进 INSERT 语句。
> 护栏：`src-tauri/tests/model_defaults.rs::timestamps_are_filled_by_database_default`
> 证明「不列时间列时 DB 默认值生效」。

### 环境约定（已实测，勿改）

| 项 | 值 |
|---|---|
| 包管理器 | `pnpm`（**npm 在本机损坏，禁止使用**） |
| Rust 工具链 | `stable-x86_64-pc-windows-msvc`（已设为 default） |
| LLM 服务端 | `http://192.168.18.14:11434`，OpenAI 兼容 `/v1/chat/completions` |
| 长文模型 | `qwen3:14b`，请求带 `"think": false` |
| 轻量模型 | `qwen2.5:7b-instruct`，用于评论打标/摘要 |
| 禁用模型 | `qwen3-coder:30b`（实测输出 Python 代码，不做生产用途） |

### 提示词铁律

1. **模板中禁止出现「IP」二字**，一律用「个人品牌」「人设」「创作者」。实测 `qwen3:14b` 在 system prompt 显式解释「IP 指个人品牌」的情况下，仍把选题理解成「IP地址的用途」，把「IP」全部替换后才切题。
2. **正文生成必须带 `"think": false`**。qwen3 是推理模型，默认会把 token 耗在 `reasoning` 上，`content` 为空且 `finish_reason: length`。
3. **长文用纯文本 `标题\n\n正文`** 返回，不用 JSON 包裹；仅评论打标/摘要/选题用 JSON。
4. 客户端必须单独处理响应里的 `reasoning` 字段（丢弃或单独展示），不得混入正文。

---

## 推迟项登记（别忘）

终审提出但**不在当前切片**处理的问题，各自挂在明确的切片上。开工对应切片时先看这一节。

> CSP 已于 S2 落地（`tauri.conf.json` 的 `csp` + `devCsp`）。S2 起渲染的远端 RSS 标题与摘要已在 CSP 约束内。

| 项 | 问题 | 挂在 | 处置要点 |
|---|---|---|---|
| 设置解析失败对用户不可见 | `settings.json` 写坏时整份配置静默归零，唯一线索是 release 版看不到的 `tracing::warn!` | **S9** | `SettingsStore::load()` 回传警告 → `AppState` 存警告 → 新增 IPC 命令 → 设置页用 `n-alert` 显示。S9 做落盘日志时一并做，届时有日志兜底 |
| `keyring_service` 前端可写 | 配置里的 `keyring_service` 由前端可写，将来写 `set_api_key` 时若直接采用，webview 可把密钥写进任意 Windows 凭据条目 | **S3 硬约束** | `set_api_key` 的**服务名用 Rust 侧常量** `DEFAULT_KEYRING_SERVICE`，只让 `keyring_user` 可配 |
| updater `pubkey` 为空串 | `""` 看起来像「已配置」，更新检查会报费解的 minisign 错误 | **S9** | 做应用内更新时配真实公钥；现在改 `null` 可能让配置反序列化失败 |
| 前端 `@tauri-apps/plugin-fs` 未用 | Rust 侧插件已删，JS 包还在（从未 import） | **S9** | 删它要动 `pnpm-lock.yaml`，本机 pnpm 环境出过问题，为零收益不冒险 |
| `material.hot_score` / `article.sim_score` / `source_config.weight` 可空化 | 三个字段当前是不可空的数值，但「还没打分」与「打了 0 分」不可区分 | **S2 已做 `material.hot_score`；`article.sim_score` 留 S3** | S2 把 `material.hot_score` 在 Rust 侧改成 `Option<f64>`——SQL 列本来就是可空的，**不需要迁移**。但 `001_init.sql` 里该列的默认值是 `0`，省略该列的 INSERT 会存成 `0.0`（读回来是「打了 0 分」）；`001` 已定稿不可改，而 SQLite 改默认值只能重建表（`material` 被外键引用、还带三个索引），代价大于收益。所以约定「**写入路径必须显式列出该列**」，并由 `hot_score_default_zero_is_a_trap_for_omitted_columns` 这条测试守着。`source_config.weight` **不改**：默认 1.0 已经表达了「未特殊配置」。`article.sim_score` 留到 S3（与 `article` 的其它字段一起处理） |
| 文件系统插件何时加回 | S0 摘掉了 fs 插件与 `fs:allow-appdata-write` | **S3 / S5 / S9** | 真要用时加回，但 scope 必须收窄到具体子目录，**绝不能包含应用数据目录本身**（`$APPDATA/*` 恰好命中 `app_data_dir()` 一级，插件的 `remove` 对目录是递归删除） |
| 同一条源里「既无标题又无链接」的条目会**塌缩成一行**（静默丢数据） | `domain/collector.rs` 的 `parse_feed` 把这种条目兜底成 `"(无标题)"`；而指纹公式 `sha256(source_id \|\| '\x1f' \|\| (url ?? '') \|\| '\x1f' \|\| title)` 里 title 就成了那个**常量**——同一个源里的 N 条退化条目算出**完全相同**的指纹，于是 `ON CONFLICT` 把它们**静默合并成 1 行**（后写的覆盖先写的），而汇总里的 `inserted=1 / updated=N-1` **看不出来**。**失败是静默的数据丢失**（触发条件苛刻：RSS/Atom 条目通常带 title 或 link） | **S3** | 指纹公式已被 `migrations/001_init.sql` **冻结**（`domain/fingerprint.rs` 的注释明写「算法已由 `001_init.sql` 冻结，要改必须新开迁移」）——改公式会让**所有现存素材**的指纹全部改变，下次采集把每一行都当成新行**重插一遍**（数据重复），所以**本轮不改**。将来在**不动公式**的前提下可选：(1) 让 `parse_feed` 的兜底标题带上**内容相关的区分信息**（例如摘要的哈希），使同源内的退化条目指纹不同；或 (2) 由采集器**显式统计**被折叠的条目数并在汇总里报出来（像 `truncated` 那样），至少**不静默** |
| 终态进度文案里**保留**了错误详情 | S2 **没有任务中心界面**（任务中心在 S3），终态进度文案是 S2 里用户**唯一**的诊断入口；若按「进度文案不嵌错误文案」的严格口径把原因挪进任务行，用户就**看不到失败原因**了 | **S3** | S2 的实际口径：终态进度里**保留**错误详情，但用 `to_progress_punctuation` 把分句冒号「: 」换成全角「：」——**整条终态进度不出现半角的分句冒号「: 」**（URL 里的 `https:` 等技术记号除外），而错误详情**一个字都不丢**。S3 任务中心落地后回退到严格口径「进度文案不嵌错误文案，原因只进任务行」 |
| 采集时控制台报 `[Vue warn]: Duplicate keys found during update: 1` | **根因在第三方**：`naive-ui` 的 `n-space` 给**每一个**子元素包装的 `div` 都写死了同一个 `key: 1`（`node_modules/naive-ui/es/space/src/Space.mjs`）。素材库页的进度条与进度文案是 `v-if` 渲染的，采集时子元素列表一变，Vue 的 keyed diff 就发现重复键并告警 | **S3**（**仍未处置**）· S6 也踩到 | **只在开发模式出现**（Vue 的重复键检查是 `__DEV__` 专属），release 版控制台干净；功能不受影响（表格照常渲染，11 行一行不少）。S3 把素材库接进创作台、继续改这个页面时一并处置：把 `n-space` 里条件渲染的子元素改成 `v-show`（子元素数量恒定 → 不触发 diff），或改用普通 `div` 布局。**S6 补记**：S6 的发布管理页评论弹窗里，每张评论卡的标签行用 `n-space` 包着三组标签，**每张卡都触发同一条告警**——真机验收时控制台里刷了 13 条同样的告警，标签**照常显示**（每条评论三组标签都在），功能不受影响，但**刷屏**。处置办法同上（换成普通 `div` 或 `v-show`），**本切片未做** |
| `src-tauri/tests/**` 里仍有裸 SQL | 跨 `tests/model_defaults.rs`、`tests/collect_pipeline.rs`、`tests/material_commands.rs` 三个文件，造数据时直接写 `INSERT`。那是 S0/S2 遗留，不是 S3 引入的；搬它们要跨 5 个实体的 domain 层一起动，是一次独立的搬迁 | **S5 已做** | S5 加了 `src-tauri/src/domain/test_support.rs`（domain 层的造数入口：造人设／采集源／素材／文章／发布记录／坏数据……），`src-tauri/tests/**` 里剩下的裸 SQL 全部搬进 domain 层；另加 `src-tauri/tests/no_raw_sql.rs` 这条**静态护栏**：扫 `tests/**` 整个文件、`domain/**` 从 `mod tests {` 往后那段、`commands/**` 整个文件，一旦有人在测试里直接写 SQL 就让门禁变红。护栏的已知边界（只认十二种语句开头；漏原始字符串／小写 SQL／跨行 SQL）写在护栏文件头的「已知边界」一节 |
| `domain/<实体>.rs` 的测试里有裸 SQL（造坏数据用） | `domain/article.rs` 的 `mod tests` 里那条 `saving_a_version_over_a_broken_json_fails_and_keeps_the_column` 要先把 `variants` 那一列写成坏 JSON，才触发得了写路径的严格解码 | **S5 已做**（与 `src-tauri/tests/**` 的裸 SQL 一起搬） | 「造坏数据」的后门也收进了 domain 层：`domain/test_support.rs` 的 `set_article_variants_raw`（写一列不是合法 JSON 的东西）顶替了原来那条裸 SQL。`domain/article.rs` 的 `mod tests` 里不再有 SQL，护栏同 `no_raw_sql.rs` |
| 终审 P1-7：已受理的取消可能仍保住结果 | `commands/article.rs` 的取消只在拿到整篇之后检查一次，落库前的那段时间窗口里取消会被受理但结果照样留下，前端那句「这次的结果不会保留」因此可能是假的 | **S5 已做** | 取消的语义在 S5 定下来了：**落库前再问一次取消**——`store_new_article`（整篇生成）与 `rewrite_section`（局部改写）各有一道检查，问与写之间**只剩一次 INSERT**（问得太早——比如拿到整篇就问——中间还隔着质检与相似度比对，那段窗口里取消会被受理、结果却照样落库）；模型调用返回错误时若取消标记在场，任务行写 `cancelled` 而不是 `failed`，模型那一次的错只进 `tracing`。**还剩一个窄窗口**：从插库到任务行变成终态（`write_task_result(SUCCESS)`）之间，任务行还是「执行中」，那段时间里取消仍会被受理而文章已经落库——本切片没补，登记在下面的「新登记」一节 |
| 终审 P1-9：用户主动取消的任务在任务中心显示成红色「失败」 | 后端把取消写成 `failed` 状态 + 「生成已取消」文案，而 `task_run` 的状态 CHECK 只允许 queued/running/success/failed | **S5 已做** | 迁移 `004_task_cancelled.sql` 给 `task_run` 的状态 CHECK 加了 `cancelled`；取消时任务行写 `cancelled` + 「生成已取消」（模型那一次的错只进日志，不冒充失败原因）。前端 `src/pages/Tasks.vue` 的 `statusTagType` 把 `cancelled` 映射到 **warning（黄）**而不是 `error`（红）——用户是自己点的取消，不是出了故障。真机验证：取消后的那一行显示黄色「已取消」（`rgb(240,160,32)`），与「成功」的绿色 `rgb(24,160,88)` 区分得开 |
| 终审 P2-15：模型服务报错只给状态码 | `src-tauri/src/infra/llm.rs` 仍是 `format!("模型服务返回状态码 {}", status.as_u16())`——界面分不清「该查密钥」还是「该查模型名」 | **S5 已做** | `infra/llm.rs` 里加了一张**按状态码分流**的中文文案表：400「请检查模型名与参数配置」、401「密钥不对，请检查设置里的密钥」、402「余额不足」、403「请检查密钥的权限」、404「找不到这个模型或地址，请检查模型名与接口地址」、408「等得太久」、413「内容太长了」、422「参数不合法」、429「调用额度用完了」、5xx「服务方出了故障，请稍后再试」、兜底「返回了意外的结果」。**英文原文仍只进 `tracing` 日志**，用户可见的文案里不出现 |
| 终审 P2-16：错误响应体原样进日志 | `src-tauri/src/infra/llm.rs` 仍把整段响应体（可能含系统提示词、人设、素材原文）写进 `tracing::warn!` | **S5 已做** | 日志侧加了截断：错误响应体只留前 N 个字符，末尾留一个「…」记号（提醒看日志的人那不是全部），只记状态码与摘要，不把整段响应体写进日志；`infra/llm.rs` 里有单测钉住「截断要留记号」。**内存里仍是完整的响应体**——截断只发生在写日志那一步 |
| 终审 P2-17：`listening === mine` 守卫是死代码，用例名也不副实 | `src/stores/article.ts` 的**作废**分支里那行 `listening === mine` 恒为 false（代码自己的注释写着「这行恒为 false，是纵深检查」）；`src/stores/__tests__/article.test.ts` 里那条名叫「早先那次订阅**失败**时…」的用例，实际走的是**作废**分支（`stopListening()` 先跑，失败分支根本没进） | **S5 已做** | 作废分支里那行恒假的守卫**删掉了**（`src/stores/article.ts`）；用例改成它实际守的路径：「早先那次订阅作废时，不许把后来那次的订阅缓存冲掉」，doc 注释照实写成走的是作废分支。**失败分支本身是活的**（那里仍有一行真的 `listening === mine`），`article.test.ts` 里另有一条用例正守着它。顺带把「bump 必须与 `listening = null` 成对」这条约束写进了 `stopListening()` 的注释——只 bump 不清缓存、且那次订阅还在途的话，`ensureListening()` 会恒返回 false，用户再点「生成」／「改写」**什么也不发生、连报错都没有** |
| 终审 P2-19：人设字段与素材正文里的「IP」没人拦 | `src-tauri/src/domain/prompt.rs` 的护栏仍以「用户自己的字段里没有」为前提——实测 `qwen3:14b` 会把「IP」理解成网络协议 | **规则主人** | 要动的是「模板里禁止出现『IP』」这条**规则本身**的判定口径（连人设字段与素材正文一起算不算），不是某一段代码 |
| 终审 P2-20：`hasChinese` 抄了多份 | 现在是**三份**：`src/api/client.ts`、`src/stores/article.ts`、`src/stores/variant.ts` | **S5 已做** | 收进了 `src/api/client.ts`（`export function hasChinese(s: string): boolean`）——那是它最自然的家；`src/stores/article.ts` 与 `src/stores/variant.ts` 都改成从那里 import，三份抄本只剩一份 |
| 终审 P2-21：任务中心不自动刷新 | `src/pages/Tasks.vue` 只在 `onMounted` 拉一次 + 一个「刷新」按钮，全前端无轮询 | **S5 已做**（策略：5 秒一次，只在页面可见时拉，组件卸载时停） | `src/pages/Tasks.vue` 里加了轮询：**5 秒**一次（`POLL_MS = 5000`）；**等这次请求结束再排下一次**（慢的时候不叠请求）；`document.visibilityState === 'visible'` 才拉；组件卸载时 `clearTimeout` 并置 `stopped`（防止卸载后那次 `await` 回来又排下一次）。真机验证：任务中心里 `list_task_runs` 每 **5.02 秒**来一次；切到别的页面 11 秒内**零请求**；切回来又恢复。**间隔这个数字还没有测试覆盖**——全局约定不许写组件测试（vitest 是 node 环境），已登记为推迟项 |
| 终审 P2-22：`Platform` 反序列化没有未知值兜底 | `src-tauri/src/models.rs` 的 `Platform` 枚举**解不开未知值**：将来加了第 5 个平台（比如抖音）并写进 `article.variants` 后，**回退到旧二进制**时旧代码解不开那一列 → `decode_variants` 把整列当「没有版本」，用户看到四个平台的版本**集体消失**；再改写任一平台时 `decode_variants_strict` 直接报「已有的平台版本数据损坏」，**保存草稿清列**才能解开——**一次降级把该文章的所有版本清掉** | **S5** | **S5 没有扩平台**，本切片不涉及；将来扩平台时再做——给 `Platform` 加未知值兜底（或把 `platform` 存成字符串 + 单独校验）。**今天仍不可达**：现在只写四个平台，列里不会出现旧二进制解不开的值 |
| 终审 P2-23：正文末尾的 Markdown 硬换行会被 trim 掉 | `domain/rewrite.rs` 解析模型输出时对 `content` 的一次 trim，加上 `to_markdown` 里又一次 trim——正文最后一行若以**两个空格**结尾（Markdown 的硬换行），导出文件里那处硬换行**消失**。导出与复制**彼此一致**（两边拿到的都是已 trim 的存量值），但发布平台上最后一段的换行会丢 | **S5 已做（真凶在上游，所以改了两处）** | 上游 `domain/generate.rs` 的 `split_title_content`（`raw.trim_end()` 与 `body.join("\n").trim()` → **只去换行、不动行尾空格**）与下游 `domain/rewrite.rs` 的 `parse_variant` / `to_markdown`（`trim_blank_edges`：只去首尾换行）。**新增端到端用例**：从**模型原始输出**一路走到**导出**，那处硬换行不许消失；另有一条上游用例单独钉住「拆标题与正文」那一步。**同一个 bug 类的另两条路径没修**（选区改写那条），已登记在下面「新登记」一节 |
| 终审 P2-24：日志护栏把 crate 名硬编码成 `tracing` | `src-tauri/tests/logging_levels.rs` 只认 `tracing` 这一个 crate 名（导入规则只认 `tracing`、字面量规则只认 `tracing::` 前缀）。若 Cargo.toml 里把依赖改名（`tracing2 = { package = "tracing", … }`），`use tracing2::debug;` 再配上正文里裸写的低级别宏会**同时绕过两条规则** → **护栏静默失明**：门禁全绿，而实际上已经拦不住人了 | **S5** | **S5 没有改依赖名**，本切片不涉及；改依赖名时必须同时改这条护栏（两条规则里认 crate 的地方都要改），不能只改 Cargo.toml。这条边界已经写进护栏文件头 doc 的「已知边界」一节 |
| 质检面板右上角的标签不区分「未检查」 | 人设没设固定观点与口头禅时，质检报告里是「未检查」，但面板右上角的标签仍显示「通过」 | **下一个动质检面板的切片** | 改 `qcTag`：给「未检查」单独一档文案，或把它算成不通过 |
| 平台改写写回时没有「文章已修改」的守卫（改稿保存与在飞改写的竞态） | 用户在平台改写跑完前保存草稿，改写仍会把**基于旧正文**的版本写回这篇文章（`save_variant` 不检查正文是否变过）→ 留下一版**过期稿** | **S5 已做** | 写回事务里拿**发起时的快照**逐字比对**标题与正文**（`domain/article.rs` 的 `ArticleSnapshot`），对不上就拒绝写回并提示「文章已修改，请重新发起改写」。**不比 `updated_at`**——它只有秒级精度，同一秒里连按两次保存分不出来 |
| 命令层公共 helper 的归属（`commands/article.rs` 事实上成了公共工具模块） | `commands/rewrite.rs` 从 `commands/article.rs` 导入 5 个 helper（`finish_task` / `write_task_result` / `emit_terminal_progress` / `create_generate_task` / `api_key`） | **S5 已做** | 5 个 helper 搬了家：`finish_task` / `write_task_result` / `emit_terminal_progress` / `create_generate_task` 进 `src-tauri/src/commands/job.rs`（它本来就是「采集与生成共用的任务状态机」），`api_key` 进 `src-tauri/src/commands/settings.rs`；`commands/article.rs` 与 `commands/rewrite.rs` 都从新家取。**三个常量没有跟着搬**（`JOB_GENERATE` / `JOB_REWRITE` / `BUDGET_USAGE_LABEL`）——搬它们要动 `tests/generate_pipeline.rs` 与 `tests/stream_contract.rs` 两处契约，已登记为推迟项 |
| 命令层分片闭包里的 id 传递没有护栏 | `commands/rewrite.rs` 里那个发分片事件的闭包把 `task_id`/`article_id`/`platform` 传给 `variant_chunk`。载荷**形状**由 `tests/stream_contract.rs` 的 fixture 钉住了，但「命令传对了 id」这件事**没有任何断言** | **S5 已做** | 实际做法**不是**端到端跑 `rewrite_article`（那要一个假模型服务，本切片没做）：改成**两层护栏**——(1) 把分片与回执两个出口抽成**可单测的函数**（`variant_chunk_sink` / `variant_ready_sink`），单测钉住「**出口拿到的 id 原样发出**」；(2) 把两个 id **各用一种类型**（`TaskId` / `ArticleId`），命令里在边界上就转成新类型，于是**在拼 `VariantIds` 的调用点上**把两个 id 对调是编译不过（实测报错原文见 S5 计划书 Task 8 的 Step 4）。命令里两个出口与回执载荷**同源**（只有一份 `ids`）。**还差的两步**：**(一)** 「塞进 `RewriteInput` 的那份被换成另一个值」这种错**仍然没有测试会红**；**(二)** 命令边界上那次「裸 `i64` → 新类型」的转换**只挡得住两个同时对调**，**只对调其中一个编译器照样放行**——这一段也**没有测试会红**。这两条已登记在下面「新登记」一节
| 任务中心里平台改写与整篇生成的 job 名相同（靠任务行的 message 区分） | 改写的任务行用 `JOB_GENERATE`——这是计划书明确决定的**配额桶共用**（改写与整篇生成都是模型请求，共用同一个每日次数桶）。**规格如此，不是缺陷** | **不改（规格如此）** | 若将来要让任务中心按 job 名分开统计，再把改写的任务行 job 名拆成独立的名字——但那要先决定配额桶怎么分 |
| 「只去首尾换行」这条规则**写了两遍**，将来会悄悄漂 | `domain/rewrite.rs` 的 `trim_blank_edges`（`domain/rewrite.rs:329`，`s.trim_start().trim_end_matches(['\r', '\n'])`）与 `domain/generate.rs` 的 `split_title_content` 里那句 `body.join("\n").trim_start().trim_end_matches(['\r', '\n'])`（`domain/generate.rs:289`）**语义完全相同**，而 `domain/rewrite.rs` 本来就 `use` 了 `domain/generate.rs`——将来改一处、另一处悄悄漂，是真会发生的漂 | **下一个动改写/生成路径的切片** | **本切片不许顺手重构**：那会把 `parse_variant` 与 `to_markdown` 两处调用一起牵动，扩围已经扩过一次（P2-23 的真凶在上游）。下个切片把这条规则收成**一个**定义（放在 `domain/generate.rs` 里导出，`domain/rewrite.rs` 直接调它），并让那两条硬换行用例继续守着它 |
| 选区改写路径上还有**同类**的 trim 在吃行尾空格 | `domain/generate.rs` 的 `extract_rewrite_body`（`domain/generate.rs:52`）→ `delimited_body(raw.trim())`，而 `delimited_body` 内部那句 `text[open + 3..close].trim()`（`domain/generate.rs:106`）——模型按 `<<< >>>` 协议输出时，那段正文的**行尾硬换行照样被吃掉**；兜底那条 `strip_leading_headings` 的 `kept.join("\n").trim_end()`（`domain/generate.rs:189`）也一样。**平台版本导出走的是 `split_title_content` + `parse_variant`（本切片已修）**，但**局部改写**回填进正文时，硬换行同样会被切掉——同一个 bug 类的另一条路径 | **下一个动选区改写的切片** | **本切片不许顺手扩**：改它要动局部改写的正文契约，扩围已经扩过一次。下个切片把这两处也改成「只去换行」，并补一条「从 `<<< >>>` 协议输出到回填正文」的端到端用例 |
| 任务中心的轮询间隔没有测试覆盖 | `src/pages/Tasks.vue` 的 `POLL_MS` 是组件里的常量，而全局约定是**不许写组件测试**（vitest 是 `environment: 'node'`，jsdom 在本机装不上）——所以「5 秒」这个数字只能靠人盯 | **下一个动任务中心页面的切片** | 把间隔与「页面可见才拉」这两条**抽成一个纯模块**（比如 `src/api/poll.ts`），那时用 node 环境的单测钉住它。本切片已经把它写成模块级的常量，改的时候顺手抽出去 |
| 发布记录的数值**抓回来**的时间只有一个 | `publish_record.fetched_at` 记的是「这批数据是什么时候写进去的」，没有「平台上的数据截止到什么时候」——用户填的 `published_at` 与它**不是一个意思** | **S6 已做** | S6 加了迁移 `005_publish_record_data_cutoff.sql` 与列 `publish_record.data_cutoff_at`（**平台上的数据统计到什么时候**，与「这篇什么时候发的」是两件事）；回填表单多一个「数据截至」输入框，后端用 chrono 解析并归一化成 `YYYY-MM-DD HH:MM:SS`，**填错就拒**。发布记录那一行现在显示「发布 …　数据截至 …　抓回 …」三个时间。**真机已验**：`2026/12/20` 被拒（提示里带着 `2026-12-20 10:00:00` 的示例）、`2026-12-20 10:00:00` 通过，回填后那一行显示「发布 2026-12-20 10:00:00　数据截至 2026-12-20 10:00:00　抓回 2026-12-24 05:08:29」 |
| 回填表单的**发布时间是自由文本** | 现在填的是 `2026-12-20 10:00:00` 这样的字符串，后端原样存——填错格式（`2026/12/20`）不会被拦，列表里会显示成一串怪东西 | **S6 已做** | S6 把 `published_at` 与 `data_cutoff_at` 都改成**后端用 chrono 解析 + 格式校验**：接受 `YYYY-MM-DD HH:MM:SS` / `YYYY-MM-DD HH:MM` / `YYYY-MM-DD` 三种写法，其余一律拒，错误提示里带能照着改的示例；**坏值不再进库**。**但这次只挡新的写入——老库里已有的自由文本发布时间没清洗**（见下面新登记的那条）。 |
| `JOB_GENERATE` / `JOB_REWRITE` / `BUDGET_USAGE_LABEL` 三个常量的归属 | 它们管的是**任务**（job 名）与**计数桶标签**，却住在 `commands/article.rs`（前两个）与 `commands/rewrite.rs`（`JOB_REWRITE`）——按 Task 8 立的依赖方向，常量该跟 `commands/job.rs` 住在一起 | **下一个动命令层依赖方向的切片** | 本切片**只搬函数、不搬常量**：搬常量要改 `tests/generate_pipeline.rs:321`（扫 `src/commands/**` 找 `create_generate_task(` 调用点、要求参数里有 `BUDGET_USAGE_LABEL`）与 `tests/stream_contract.rs:13`（跨语言 fixture 钉着 `JOB_REWRITE`）——那两处是**契约**，动它们要连前端一起看。下个切片把三个常量搬进 `commands/job.rs` 时，一并改那两处的 import |
| 平台版本的**两条事件通道**（中途分片 / 完成回执）带的 id 还没有「结构上不可能对不上」的保证 | Task 8 把两个 id 改成了**两种类型**（`TaskId` / `ArticleId`），所以**在拼 `VariantIds` 的调用点上**写反已经是编译错误；复审修正轮之后命令里**只构造了一份** `ids`——两个出口与 `RewriteInput` **同源**，回执载荷也由 `variant_ready_with(ids, …)` 从这份 `ids` 取。前端**两条通道都按 `article_id` 分流**（`src/stores/variant.ts:221` 的 `onChunk` 丢弃对不上的分片、`:243` 的 `applyReady` 丢掉对不上的回执），两边一旦真的对不上，界面**不报任何错**，只是卡片上什么都没有。**还剩两个缺口**：**(一)** `RewriteInput` 里那份 `ids` 被换成另一个值，**没有任何测试会红**（**实测**：换成 `TaskId(999)`，全套测试仍然全绿）；**(二)** 命令边界上那次「裸 `i64` → 新类型」的转换（`let task_id = TaskId(task_id); let article_id = ArticleId(article_id);`）**只挡得住两个同时对调**（那样第二个会类型不匹配、编译不过），**只对调其中一个编译器照样放行**（包进去的仍然是裸 `i64`）——这一段目前也没有测试会红 | **下一个动平台改写任务体签名的切片** | 两个出口与回执载荷已经**同源**（命令里只有一份 `ids`），剩下的两个缺口这样补：**(一)** 把命令里「塞进 `RewriteInput` 的那份」与「出口拿到的那份」收成**同一个来源**——要么把两个 sink 改成由 `run_rewrite_job` 从 `input.ids` 里自己造（命令只交出「怎么发事件」的闭包，命令里就**再也没有第二份 id** 可写），代价是 `run_rewrite_job` 的两个形参从「造好的 sink」变成「发事件的闭包」，`commands/rewrite.rs` 的 `mod tests` 里两个 helper（`sinks` / `chunk_recorder`）与三处调用点跟着改；**(二)** 把命令边界上那次「裸 `i64` → 新类型」的转换也收成**一个**有名字的函数 `variant_ids(task_id, article_id, platform) -> VariantIds`，并补一条单测钉住它（断言它返回的 `task_id` / `article_id` 各自对得上），或者让 `TaskId` / `ArticleId` **在命令边界上就用起来**（命令边界上不再有裸 `i64` 中间态）——只对调其中一个时，编译器才拦得住。**这两条都没做**——它们要么改任务体签名，要么改命令边界的类型，不该塞进一个「纯搬家」的切片里混着改
| 抓取时**取不到平台侧 id** 的评论**只报了个数**，用户看不到是哪些 | `domain/comment_fetch.rs` 的 `collect` 对抽到但取不到 id 的元素只 `skipped += 1`，**内容被丢掉**；`CommentFetchResult` 只带 `skipped` 这个数字，界面上也只有「跳过 N 条」——用户既不知道漏了哪几条，也没法把它们补进来 | **下一个动评论抓取的切片** | 抓取结果里带一份「跳过的内容摘要」（前若干条），让用户看得见漏了什么；再给「按内容入库」留一个手动兜底入口。**本切片不做**：那要让结果结构多带一段文本、界面多一块清单，超出本切片的范围 |
| 打标**一次只处理 30 条** | `comment_tag::BATCH_SIZE` 定的 30 条——剩下的要用户**再点一次**「打标」；界面上除了按钮里的「还剩 N 条」之外**没有进度**，用户不知道还剩多少轮 | **下一个动评论打标的切片** | 界面上把「还剩 N 条」做成显式提示（**本切片已做**：按钮文案就是「打标（还剩 N 条）」，打标后 `remaining` 也在结果里）；将来要么在批与批之间自动续跑，要么把批大小做成设置项。**批大小本切片定死 30**：再多则提示词太长、一次生成的 token 成本高 |
| 抓取**没有条数上限** | `domain/comment_fetch.rs` 的 `collect` 把页面上匹配到的元素**一条不剩**全收走；`infra/http.rs` 的 `MAX_BODY_BYTES`（5 MB）只挡**响应体大小**，不挡**条目数**——一个很长的评论区页面会被一次性抽进内存并逐条入库 | **下一个动评论抓取的切片** | 给抓取加一个「最多抓 N 条」（默认值也要有），超出的计入「跳过」。**本切片不做**：那要给命令加一个参数、给前端加一个输入框 |
| 本地**假 HTTP 服务写了三份** | `infra/http.rs`、`infra/robots.rs` 与新增的 `domain/comment_fetch.rs` 各有一套 `FakeServer` / `start_fake_server`，**三份的签名都不一样**（回放 raw 报文 / 回放 `responses` 序列）——改抓取协议时三处要一起改，漏一处就有一处的测试测的是老协议 | **下一个动评论抓取的切片** | 把假 HTTP 服务收进**一处**（`domain/test_support.rs` 或 `infra/http.rs` 的 `#[cfg(test)] pub(crate)` 公共块），三处共用一份；`infra/http.rs` 与 `infra/robots.rs` 的两份可以顺手合并。**本切片不做**：那要动两个**已定稿**的 infra 测试模块，扩围会扩到本切片之外 |
| 老库里**已有的自由文本发布时间**没清洗 | S6 只挡住了**新的**写入：`normalize_datetime` 是回填时的校验，**对库里已有的行不生效**。此前手填的 `2026/12/20`、`26-12-20` 之类还躺在 `publish_record.published_at` 里，按时间段的统计（`idx_publish_platform_time`）照样会算错 | **下一个动发布记录统计的切片** | 写一次性迁移，把存量行按新规则解析一遍；解析不了的行标成待人工修。**本切片不做**：那是一次独立的存量清洗，牵涉「老行怎么标脏」的产品决策，不该塞进本切片。**S7 补记**：S7 的复盘统计同样按 `published_at` 逐字比日期，老格式的行**静默落选**（查不到就不算进周期）——清洗还是那一件事，一起做 |
| 抓来的页面**按 UTF-8 解码**，GBK / GB18030 的中文页面会**整篇乱码** | `infra/http.rs` 的 `HttpResponse::text()` 是 `String::from_utf8_lossy`——**不带 charset 协商**。中文站点里 GBK 仍有残留，于是抓来的评论**全是乱码**，直接进库、显示给用户、还喂给模型。这不是「少一点信息」，是**全错** | **下一个动评论抓取的切片** | 让 `infra/http.rs` 暴露 `Content-Type`，按 `charset` 解码（GBK/GB18030 要加 `encoding_rs` 之类的依赖）。**本切片不做**：那要改 `infra/http.rs` 的对外接口与依赖，超出本切片 |
| 页面**跨 host 重定向**时不重查 robots | `reqwest` 默认跟随跳转，而 `robots::check` 只查**原始 origin**——跳到 CDN 或另一个站之后，那一跳**既没查 robots，也没按新 host 分桶限速**。`infra/robots.rs` 对 robots.txt 自身的跨主机跳做了保守简化，**页面本身的跨主机跳没人管** | **下一个动评论抓取的切片** | 让 `infra/http.rs` 暴露**最终 URL**，按最终 origin 重查 robots 并重新分桶；或干脆限制跨 host 跳。**本切片不做**：那要改 `infra/http.rs` 的对外接口 |
| **登录页 / 非 HTML 页面**与「这个页面没有评论」**分不出来** | 用户只看到「这个页面里没找到评论列表」，而真实原因可能是**登录墙**、404 页、或返回了 JSON / PDF。要区分得看 `Content-Type` 与页面内容 | **下一个动评论抓取的切片** | 让 `infra/http.rs` 暴露 `Content-Type`，在抽取前先判「这是不是一个 HTML 页面」，不是就换一句能照着改的话。**本切片不做**：同上 |
| robots 判定**网络层失败时按允许处理**（fail-open） | `infra/robots.rs` 明写这是**有意偏离 RFC 9309** 的取舍（理由是 fail-closed 会让整轮采集颗粒无收）。落到本模块：robots.txt **超时/连接被拒**时我们**在没确认 robots 规则的情况下抓了页面**（`5xx` / `403` / `429` 是 fail-closed 的，只有这一条路是开的），而且**用户看不到任何提示** | **下一个动评论抓取的切片** | 把「robots **未能确认**」与「robots **允许**」区分开，透传给命令层，让界面能说「未能确认 robots 规则」。**本切片不做**：那要改 `infra/robots.rs` 的返回类型（`bool` → 带状态的枚举） |
| 评论 id 写在 **`id` 属性**上的一类站点**一条都抽不出来** | `domain/comment_fetch.rs` 的 `ID_ATTRS` 只认 `data-comment-id` / `data-id` / `data-cid`——**不认 `id`**。因为 HTML 的 `id` 是文档级锚点 id，拿它当平台侧 id 会**凭空造出用户根本没看到的评论**，同一个 id 出现在多个元素上时还会互相覆盖。代价是 WordPress（`<article id="comment-123" class="comment">`）、不少论坛这类页面**抽不出来**，而且**用户自己填选择器也救不了**（id 的来源不随用户的选择器变） | **下一个动评论抓取的切片** | 让 `id` 只在「**本次抽取里唯一**」时才采信（要两趟扫描：先收集候选，再按出现频次定夺）。**本切片不做**：那要改抽取链的形态 |
| 借 id 的兜底**可能借到「不是评论」的元素**上 | `domain/comment_fetch.rs` 的 `pick_external_id` 现在**只从「提供正文的那一个元素」借 id**（第 4 轮复审改的：正文与 id 必须同源）。但**兜底那条路还在**：元素**没有正文直接子元素**、正文取自**元素自身及其后代的文字**时，兜底仍会借直接子元素里唯一那个带 id 的——它可能是「点赞按钮」「举报链接」之类，它身上的 id 是**按钮/链接的 id**，不是评论 id。借来之后这条**根本不是评论**的东西会被当成评论入库，界面上会显示一条**正文是这一块自己的文字**（常常混着那些控件的文字）的评论（正文**不可能是空的**——空正文在 `collect` 里先被当空壳跳过了） | **下一个动评论抓取的切片** | 借 id 时**校验借来的 id 是不是像个平台侧 id**（例如它在这个页面里是否只出现一次、是否与正文在同一元素上），或者干脆改成「借不到就跳过、让用户补选择器」。**本切片不做**：那要引入 id 的**来源标记**（这个 id 是元素自己的还是借来的）并透传到库里 |
| 容器判定**会误伤**：真实评论被当成容器整条丢掉 | `domain/comment_fetch.rs` 判定「容器」靠的是两条：**正文那类**直接子元素（`.content` / `.text` / `.comment-content` / `.comment-text` / `.body`）里带 id 的**多于一个**，或者**压根没有正文那类直接子元素**、而**任意**直接子元素里带 id 的**多于一个**——真实评论里**每个正文元素各带一个 id**（例如 `<p class="content" data-cid="c1">正文</p>` 加 `<span class="text" data-cid="c2">2026-12-20</span>`）时会被误判成容器，于是这条评论**被整条跳过**，用户看到的是「跳过 N 条」却**看不到内容**。**注意**：头像、时间那些元素**不命中**正文选择器、**不参与**这个判定——「`.content` 那类的正文 id + 头像 id + 时间 id」**不是**容器，那条评论**照样抽得出来**（若那个「正文」只是个**没有内容类名**的 `<p>`，三个直接子元素各带 id 就**是**容器） | **下一个动评论抓取的切片** | 容器判定改用更硬的信号（例如子元素里**出现了多条**正文），或者用**内容选择器命中了几个子元素**来判；判不准时宁可当评论收下、让用户看到内容再删。**本切片不做**：那要调整容器的判定口径，牵动已有的三条容器用例 |
| 「借 id 与正文同源」让**正文包在更深一层**的页面**整页抽不出来** | 第 4 轮复审把借 id 收成「**只从提供正文的那一个元素借**」，而正文候选若**不是直接子元素**、或**候选一个都没有文字**，就**一律不借 id** → 这些评论**全被跳过**。**能真体现差异的例子**：`<li class="comment-item"><div class="content-wrap" data-cid="c1"><p class="content">正文</p></div></li>`——**旧代码**没有正文那类直接子元素（`div.content-wrap` 不命中 `.content`，`p.content` 是更深一层），于是走兜底、借 `content-wrap` 上的 `c1`，**抽得到**；**新代码**判正文元素不是直接子元素 → 不借 → **抽不到**。这是**故意的保守**（宁可跳过，也不把评论存到别人的 id 名下），但对那类页面结构来说是**召回为零**——用户看到的是「跳过 N 条」，页面上一条评论也没抽到 | **下一个动评论抓取的切片** | 把「同源」放宽到「**同一个直接子元素**」这一层：正文不在直接子元素里时，改为**沿直接子元素往下找一层**，找到带 id 的那个再借；或者对「正文在更深一层」的页面**改用别的 id 来源**（例如 `id` 属性，但要按「本次抽取里唯一」才采信）。**本切片不做**：那要把抽取链的形态从「一层」改成「可配的深度」 |
| 「**跳过 N 条**」的**口径里混着非评论的元素**，界面措辞没定 | `domain/comment_fetch.rs` 的 `skipped` 把「没 id 的元素」「重复 id 的元素」「容器元素」**全算在一起**——一个页面上那一堆空壳 div 也会被算成「跳过 N 条」，用户会以为**漏掉了 N 条真实评论**。目前界面上只有「跳过 N 条」这一个数字，**说不清跳过的到底是什么** | **下一个动评论抓取的切片** | 拆成「没找到 id」「重复」「容器」三个数分别透传给界面；或者按内容像不像评论分两档措辞。**本切片不做**：那要改 `CommentFetchResult` 的结构与命令层的返回体 |
| 模型正文里**出现方括号**时，`extract_json_array` 取的区间**会被带偏**，整批打标失败 | `domain/comment_tag.rs` 的 `extract_json_array` 取的是「**第一个 `[` 到最后一个 `]`**」之间那一段。模型正文里若在 JSON 之前先写了带方括号的说明（例如「说明：[见下]」），区间就从那个 `[` 起算，抠出来的东西**不是合法 JSON** → `parse_assignments` 报「模型返回的内容不是合法的 JSON」→ **这一批一条都打不上**。剥围栏那一步能躲开「围栏外面有方括号」，但**围栏里面**（或模型压根没围栏时）仍有这个口子 | **下一个动评论打标的切片** | 改成**括号配对**：从第一个 `[` 起扫，**数括号**找到**配对的那个 `]`**，而不是取最后一个 `]`；或者先在文本里**找第一个能解析成 JSON 数组**的片段再抠。**本切片按规格执行**（「第一个 `[` 到最后一个 `]`」是本切片写定的规则），本切片只把「围栏之前有方括号」这一种常见情形护住（先剥围栏再抠），**没改抠取规则本身** |
| 「还剩 0 条」这个数**只算了已加载的这一页** | 前端 `src/stores/comment.ts` 的 `untaggedExact` 只能判断「这一页是不是全部」——**装满一页（200 条）时它不知道后面还有没有**，而 `domain/comment.rs` 里那个能算全库待打标条数的 `count_untagged` **没有暴露成命令**。后果是：装满一页、且这一页**恰好都已打标**时，「打标」按钮**仍然可点**，用户点下去**白烧一次当日的模型额度**（后端取不到待打标的批次，什么都没干，但额度已经计上了） | **下一个动评论打标的切片** | 把 `count_untagged` 暴露成一条命令（按记录统计全库待打标的条数），前端拿它的值决定按钮是否可点；或者让列表接口直接带回全库的待打标条数。**本切片不做**：那要加一条命令 + 改前端按钮的禁用判据，超出本切片的范围 |
| 设置页**只能读**，改不了「每日模型调用上限」 | `src/pages/Settings.vue` 只用 `n-descriptions` **展示** `maxCallsPerDay`，**没有输入框**——后端那条 `save_settings` 命令是有的，前端**没接**。验收第 8 步「把每日模型调用上限调成 1」在**界面上做不到**：本次验收是**直接调 `save_settings` 命令**把上限改成 2、验完再改回 200 的 | **下一个动设置页的切片** | 在设置页加一个「每日模型调用上限」的输入框（`n-input-number`）接上 `save_settings`；顺带把「采集间隔」「单篇 token 上限」也做成可改的——它们现在同样**只能看不能改**。**本切片不做**：那要动设置页的表单与 `save_settings` 的前端封装 |
| 回填失败的提示**前缀重复了一遍** | 界面上看到的是「回填发布数据失败: 回填发布数据失败: 发布时间格式不对: 请按 2026-12-20 10:00:00 这样填」——**「回填发布数据失败」出现了两次**：前端 `src/api/client.ts` 的 `withToast` 拼了一层「`<动作>`失败: 」，而 `src-tauri/src/domain/publish_record.rs` 的错误文本**自己又带了一遍**「回填发布数据失败: 」（`:129` 起，多处）。**命令层不背这个锅**——`src-tauri/src/commands/publish.rs:44` 是**原样透传**领域层那句错误串 | **下一个动错误文案的切片** | 要么让 `domain/publish_record.rs` 的错误文本**不再自带**这一层前缀（由 `withToast` 统一加），要么让 `withToast` 在**原文已经带同一句前缀**时不重复拼。**本切片未做**：同一个毛病在 `save_settings` 那批命令上也有，属于**跨切片的通病**，本切片只登记不改 |
| `feedback_digest` **没有 `updated_at` 列** | 同一个周期重跑复盘会覆盖 `summary` / `directives`，但**看不出「什么时候覆盖的」**——`created_at` 是「这行第一次建的时间」，留在原地不动是对的，于是「上次复盘是什么时候」就查不出来了 | **下一个动复盘统计的切片** | 加一列要写迁移 006（`001_init.sql` 已定稿），并给 `ON CONFLICT DO UPDATE` 补上 `updated_at = excluded.updated_at`。`domain/feedback.rs` 的 `save()` 里已有一句注释记着这件事。**S7 未做** |
| 提示词版本**不能删除** | 版本一旦启用过就该留着——用户说「回滚」，可回滚的前提是旧版本还在。现在建了就删不掉，用户改错了只能再新建一版 | **下一个动提示词版本的切片** | 先定清楚「删正在用的版本会怎样」「删过的版本还能不能回滚」，再做删除命令与界面入口。**S7 按规格执行**（「版本不能删」） |
| 提示词版本的 `body` 与 `spec` **没有长度上限** | 两者都会原样进提示词（`body` 进 `[历史]` 段的「生效版本指令」，`spec` 里的字数区间与结构覆盖默认值），超长会撑爆上下文，还白烧 token | **下一个动提示词版本的切片** | `domain/ip_profile.rs` 的 `validate` 已经给所有进提示词的字段定了上限（如 persona 500 字），版本这一处**S7 没做**——加上限要同时改前端表单提示与验收口径，是独立一件事 |
| 质检备注里有**三套说法**（「未设定」/「没写清」/「未做字数检查」） | S7 第四轮整改把用户可见文案改成了「字数区间没写清，未做字数检查」，但 `domain/qc.rs` 的几处注释与 `models.rs` 的文档里仍用「未设定」——读起来像两套口径 | **下一个动质检面板的切片** | 语义上不冲突（「没定下来」包含「写反了 / 只给一个数字」），统一一下更好；等「字数区间写法校验」那条做掉时一起收拾 |
| 质检的**结构判据仍按默认结构**（≥3 小节 + 结尾互动段） | 版本自定义了结构模板时，**质检不跟着判**——自由文本的结构没法机器判定，好稿可能被判成「结构不完整」 | **下一个动质检面板的切片** | 要跟就得把结构模板改成可判定的格式（如「小节数：4」），那是改版本的规格与解析。**S7 未做** |
| `QualityReport.words_ok` **没有配套的 `words_checked`** | 字数区间未设定时 `words_ok` 按「合格」算——**「没查过」与「查过了且合格」在这个字段上分不开**。仓库里 `persona_ok` / `persona_checked` 有三档，字数这里只有两档 | **下一个动质检面板的切片** | 加字段是改契约（`models.rs` 与前端都要跟着改）。**S7 未做** |
| 用户自填的**字数区间写法没校验** | 只给一个数字（如「1500 字」「1500 字以上」）时 `parse_word_range` 猜不出上下限 → 当作「区间未设定」，质检**不做字数检查**（宁可不做，也不拿猜出来的 `(1500, 1500)` 把好稿子判成残缺、还写出「区间是 1500-1500 字」这种自相矛盾的断言） | **下一个动提示词版本的切片** | 要在**建版本时**校验写法并给格式示例，得先定死「哪些写法算合法」——那是产品决定。**S7 未做** |
| 版本命名 `v{count+1}` **不是原子的** | 两个人设同时建版本时可能算出同一个序号（先查数量再插入，中间有缝）；本切片既没做版本改名，也没有唯一约束 | **下一个动提示词版本的切片** | 要原子就得靠数据库（唯一索引 + 重试）或一把锁。**S7 未做** |
| `ip_id` 不存在时**报「没有发布记录」** | 复盘命令查不到这个人设时说的是「这段时间里没有发布记录」——**人设不存在**与**没有发布记录**是两种事，现在混成了一句 | **下一个动复盘统计的切片** | 先查人设存不存在，再查发布记录；两句话分开。**S7 未做**（规格没要求） |
| `tools/sync_plan_code.py` **在「块首行对不上」时会静默跳过** | 它只在「代码块首行 == 仓库文件首行」时才替换或比对，首行对不上就 `continue`——`--check` 照样打印「全部一致」、退出码 0，**块其实是旧的** | **下一个动计划书工具的切片** | Task 6 第二轮踩过这个坑（`94ebbf4` 那次提交声称同步过，其实没同步）。S7 **只绕过去了**（把块首行改成仓库的首行再同步，再用 `verify_create_block.py` 逐字比对），**没改脚本本身**——改它要动 `tools/`，不在本切片范围 |
| `generate_article` / `regenerate_section` **没有做成 `R: Runtime` 泛型命令** | 它们的第一个参数是 `tauri::AppHandle`（即 `AppHandle<Wry>`），而 `AppHandle<Wry>` **没有实现 `CommandArg<'_, MockRuntime>`**——注册进 mock 的 `generate_handler!` 会编译报错（E0277）。所以 Task 6 的 IPC 契约测试**只能查 `tauri::command_metadata!` 算出来的参数键表**，发不出真的 invoke | **下一个动 IPC 契约测试的切片** | 改成 `pub async fn generate_article<R: Runtime>(app: tauri::AppHandle<R>, …)` 就能发真的 invoke，但那是**生产代码改动**（还要看 `tauri::command` 对泛型参数的支持），**S7 不做** |
| `tokio-cron-scheduler` **是个没用的依赖** | S4（`2586815`）加进来的，**全仓库一处都没用**（`src-tauri/src` 与 `src-tauri/tests` 里搜不到 `cron`）。`cargo clippy --all-targets -j 1 -- -D warnings` 会报一条 manifest 警告「unused dependency `tokio-cron-scheduler`」——但那是 **cargo 的 manifest lint，不是 rustc 的 lint**，**不走 `-- -D warnings`**，所以**退出码仍是 0**，**不挡门禁** | **下一个动依赖的切片** | 删它要动 `Cargo.toml` 与 `Cargo.lock`、触发整仓重编，**不在本切片范围** |
| `stores/ip.ts` 的 `refreshPreview()` **缺请求序号保护** | 同仓的 `stores/prompt.ts`（`versionsSeq`）、`stores/feedback.ts`（`digestsSeq`）、`stores/material.ts`（`materialsSeq`）、`stores/ip.ts` 自己的 `select()`（`selectSeq`）都有，唯独预览这条没有。**后果**：保存或切人设时，`store.save()` 内部排的那次预览（带**旧**上下文）如果**后到**，会覆盖 `loadPromptContext()` 排的那次（带**新**上下文）——界面看上去正常，只是四段预览里的「约束」与「历史」是**旧的**，**没有任何报错** | **下一个动人设页预览的切片** | 给 `refreshPreview` 加一个 `previewSeq`（只有最后一次响应能写 `preview`）。**窗口**：`schedulePreview()` 是 300ms 防抖，两次读（`loadVersions` + `load`）加起来 < 300ms 时碰不到（常态）；> 300ms 才碰得到。**S7 Task 9 只许改三个 `.vue`，不在范围** |
| 提示词版本列表**按 id 升序**（最旧在前），新建的排在**最后** | `domain/prompt_version.rs` 的列表是 `ORDER BY id ASC`。版本多了以后，**刚建的那条在页面最下面**——而用户刚做的动作正是「新建」；「生效中」那个标签也可能落在视线之外。**复盘列表反过来**（`period DESC`，最新的在最前），两张列表的顺序口径**不一样** | **下一个动提示词版本列表的切片** | 要么后端改成 `id DESC`，要么前端列表倒着渲染（前端改更省事，且不影响别的调用方）。**S7 未做**：那要改 `domain/prompt_version.rs` 的排序口径并同步前端，属于独立一件事 |
| 复盘列表按周期**文本**排序，不是按**周期的结束日期** | `domain/feedback.rs` 的列表是 `ORDER BY period DESC, id DESC`——`period` 存的是「起~止」一段文本，**字典序排出来的其实是起始日期**。真机上两条并存的复盘就撞上了：`2026-12-05~2026-12-25`（**结束更早**）排在 `2026-12-01~2026-12-29`（**结束更晚**）**前面**，卡片展示的是**结束更早**的那条 | **下一个动复盘统计的切片** | 要按**结束日期**排，得把周期**结束日单独存一列**再排，或改成按 `created_at DESC`（最新跑的那条在最前）——前者改表结构、后者改排序口径。**S7 未做** |
| 趋势**没有每天的评论数** | `TrendPoint` 只有 `published` / `views` / `likes` 三个数，**没有每天的评论数**——要它得再加一条按天的评论统计 SQL（评论挂在 `publish_record` 上，「按发布那天归集」与「按评论那天归集」是两种口径）。合计区有评论总数，但趋势图上只有「每日阅读」一条线 | **下一个动看板的切片** | **S8 未做**：趋势图按计划只画「每日阅读」一条线（画三条线读不出来，且每条线都得配 y 轴）。要加评论曲线得先定「评论归到哪一天」，那是产品决定。S8 已把 `TrendPoint` 的字段口径写死在 `src-tauri/src/models.rs` 里——将来加字段是**加**不是**改**，旧记录不受影响 |
| **图表渲染没有测试覆盖** | vitest 是 node 环境、**不许写组件测试**（jsdom 装不上），所以「y 轴从 0 起」「只留横向网格线」「柱子上方标数值」这类**画出来才看得见**的行为只有真机这一条路 | **下一个动看板的切片** | 本切片把「option 里 `min: 0`」这一层用单测钉住（`src/charts/__tests__/theme.test.ts` 两条），**真正画出来是什么样**仍然只有真机（S8 已用 CDP 探针逐屏看过）。将来若允许写组件测试，第一件事就是给 `ChartCanvas.vue` 补一条渲染断言 |
| 看板页**「空数据」那一档够不着** | 后端在区间里**没有发布记录**时**照样返回**一份合计全 0 的看板，于是状态区的第五档（`hasData === false`）**永远轮不到**——顶层那行是空的，「这段时间里没有发布记录」只出现在**爆款/扑街两份清单**里（合计区显示四个 0） | **下一个动看板的切片** | **S8 按计划实现**（`ipScopedState` 的 `hasData` 传的是 `board != null`，而空区间后端也返回看板）。要让那一档够得着，得让**后端在空区间返回 `null`**（改契约：`models.rs`、store 与前端类型都要跟着改），**或**让前端改用「合计的发布数为 0」判空（那就不再是统一的五档）。**S8 未做**——两条都是改契约，独立一件事 |

---

## 已完成的前置工作

- [x] 环境探明：pnpm 可用 / npm 损坏 / MSVC BuildTools 18 / WebView2 已装 / Rust 已切 MSVC 工具链
- [x] 远端 Ollama 已部署 `qwen3:14b` 与 `qwen2.5:7b-instruct`，流式与 JSON 输出均实测通过
- [x] Tauri 2 + Vue 3 + TS 脚手架已生成并并入仓库根目录
- [x] 前后端依赖安装完成（含 reqwest 0.13 feature 名修正为 `rustls`）
- [x] 设计文档写完并提交（`6fed910`）
- [x] S0 地基切片验收通过（`842620a`）：`cargo test` 53 全绿、`clippy` 退出码 0、`pnpm typecheck` 零错误、`pnpm test` 3 全绿、`pnpm build` 通过
- [x] S0 整片终审（`agent-skills:code-reviewer`）→ REQUEST CHANGES，4 Must / 7 Should 逐条定夺并修完，见 `fix-s0-review-final.md`
- [x] S1 计划写完（`2026-12-10-s1-ip-profile.md`）
- [x] S1 地基切片验收通过：`cargo test` 75 全绿、`clippy` 退出码 0、`pnpm test` 11 全绿、`pnpm typecheck` 零错误、`pnpm build` 通过；桌面端 `ip-desk.exe` 启动无 panic，`ip.db` 建表正确
  - 额外补了两条护栏：`ip_profile_persistence.rs` 的 **IPC 契约测试**（前端 camelCase JSON → 后端字段映射）与 `ip_commands.rs` 的 **命令层 IPC 测试**（Tauri mock runtime 走通 invoke → 命令 → SQLite）
  - 唯一未自动化的一步：**真机 GUI 上手点**（改「语气」一个字 → 右侧 `[系统]` 段立刻变）。这条依赖人工在屏幕前操作，已用 store 层测试 + IPC 测试覆盖其语义，但没做端到端点击验证
- [x] S2 计划写完（`2026-12-10-s2-material-collect.md`）
- [x] S2 切片验收通过：`cargo test` 337 全绿、`clippy` 退出码 0、`pnpm test` 65 全绿、`pnpm typecheck` 零错误、`pnpm build` 通过
  - 核心护栏：`tests/collect_pipeline.rs` 的**端到端采集测试**（本地假 HTTP 服务，不依赖互联网）证明「同一 RSS 重复采集不产生重复行」
  - 契约护栏：`tests/material_commands.rs`（Tauri mock runtime）+ `src/api/__tests__/material.test.ts`（前端 invoke 形状）两头钉住参数名
  - 采集自律已落到代码：单域名并发 1、间隔 ≥ 2 秒、robots.txt 判定、总时长上限、一键停用
  - **真机 GUI 上手点已做**（2026-12-15，Windows 11 真机跑 `ip-desk.exe`，界面截图逐屏核对）：手动录「千万别买一款」→ 分类「避雷内容」、热度「未打分」、来源「手动」；加真实 RSS 源（少数派 `https://sspai.com/feed`）→ 采集「处理 1 个源，抓到 10 条，新增 10 条，更新 0 条」；**再采一次行数不变**（11 → 11，汇总「新增 0 条，更新 10 条」）；停用该源 → 采集「处理 1 个源，抓到 0 条，新增 0 条，更新 0 条，跳过 1 个停用的源」，行数仍为 11。启动与全程**无 panic**，日志只有那条已知的 `tokio-cron-scheduler` 未用依赖警告
- [x] Windows 打包与安装全链路验证（2026-12-15）：`pnpm tauri build` 产出 NSIS 的 `个人IP内容闭环系统_0.1.0_x64-setup.exe`（4.77 MiB）与 MSI 的 `个人IP内容闭环系统_0.1.0_x64_zh-CN.msi`（6.56 MiB），两个安装包都实测装得上、跑得起来、卸得干净
  - **NSIS 安装包**：静默安装 → 启动**已安装目录里**的 exe → 界面逐屏核对（人设配置页读出已保存的人设、素材库 12 行、实采一次「处理 1 个源，抓到 10 条，新增 1 条，更新 9 条」、控制台无输出）→ 静默卸载，安装目录与进程均清理干净
  - **MSI 安装包**：默认是**每机安装**（Tauri 的 WiX 模板把 `InstallScope` 写死为 `perMachine`，没有可配的每用户开关），非管理员直接 `msiexec /i` 会在 `InstallFinalize` 报**错误 1925**（权限不足）→ 1603。免提权安装要加 `ALLUSERS=2 MSIINSTALLPERUSER=1` 走每用户安装，实测退出码 0：文件落到 `INSTALLDIR`、开始菜单快捷方式与「应用和功能」条目齐全，卸载同样干净
  - **踩坑**：MSI 数据库默认代码页是 1252，产品名是中文时 WiX `light` 报 `LGHT0311 code page '1252'`；必须在 `bundle.windows.wix.language` 写 `zh-CN`（映射到代码页 936），否则中文产品名根本编不出 MSI
  - **踩坑**：打包工具链（WiX 3.14.1 / NSIS 3.13）默认从 GitHub 下载，本机到 GitHub 只有约 115 KB/s，41 MB 的 WiX 包要 6 分钟起。已按 `%LOCALAPPDATA%\tauri` 的缓存布局预置并逐个校验哈希，`pnpm tauri build` 可离线完成
