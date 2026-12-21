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
| S6 | `2026-12-10-s6-comments.md` | 评论导入 + 公开页抓取 + LLM 打标 | 评论带三组标签入库 | 未开始 |
| S7 | `2026-12-10-s7-digest-prompt.md` | 复盘摘要 + 提示词版本 + 切换 | 反馈指令实际改变下一批文章写法，可回滚 | 未开始 |
| S8 | `2026-12-10-s8-dashboard.md` | 数据看板 | 平台对比与趋势图正确 | 未开始 |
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
| 采集时控制台报 `[Vue warn]: Duplicate keys found during update: 1` | **根因在第三方**：`naive-ui` 的 `n-space` 给**每一个**子元素包装的 `div` 都写死了同一个 `key: 1`（`node_modules/naive-ui/es/space/src/Space.mjs`）。素材库页的进度条与进度文案是 `v-if` 渲染的，采集时子元素列表一变，Vue 的 keyed diff 就发现重复键并告警 | **S3** | **只在开发模式出现**（Vue 的重复键检查是 `__DEV__` 专属），release 版控制台干净；功能不受影响（表格照常渲染，11 行一行不少）。S3 把素材库接进创作台、继续改这个页面时一并处置：把 `n-space` 里条件渲染的子元素改成 `v-show`（子元素数量恒定 → 不触发 diff），或改用普通 `div` 布局 |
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
| 发布记录的数值**抓回来**的时间只有一个 | `publish_record.fetched_at` 记的是「这批数据是什么时候写进去的」，没有「平台上的数据截止到什么时候」——用户填的 `published_at` 与它**不是一个意思** | **S6**（评论导入与数据抓取） | S6 做真正去平台抓数据时，加一列「平台侧的数据截止时间」 |
| 回填表单的**发布时间是自由文本** | 现在填的是 `2026-12-20 10:00:00` 这样的字符串，后端原样存——填错格式（`2026/12/20`）不会被拦，列表里会显示成一串怪东西 | **S6** | S6 接真实数据源时，后端改成 `DateTime` 解析 + 格式校验，填错就拒 |
| `JOB_GENERATE` / `JOB_REWRITE` / `BUDGET_USAGE_LABEL` 三个常量的归属 | 它们管的是**任务**（job 名）与**计数桶标签**，却住在 `commands/article.rs`（前两个）与 `commands/rewrite.rs`（`JOB_REWRITE`）——按 Task 8 立的依赖方向，常量该跟 `commands/job.rs` 住在一起 | **下一个动命令层依赖方向的切片** | 本切片**只搬函数、不搬常量**：搬常量要改 `tests/generate_pipeline.rs:321`（扫 `src/commands/**` 找 `create_generate_task(` 调用点、要求参数里有 `BUDGET_USAGE_LABEL`）与 `tests/stream_contract.rs:13`（跨语言 fixture 钉着 `JOB_REWRITE`）——那两处是**契约**，动它们要连前端一起看。下个切片把三个常量搬进 `commands/job.rs` 时，一并改那两处的 import |
| 平台版本的**两条事件通道**（中途分片 / 完成回执）带的 id 还没有「结构上不可能对不上」的保证 | Task 8 把两个 id 改成了**两种类型**（`TaskId` / `ArticleId`），所以**在拼 `VariantIds` 的调用点上**写反已经是编译错误；复审修正轮之后命令里**只构造了一份** `ids`——两个出口与 `RewriteInput` **同源**，回执载荷也由 `variant_ready_with(ids, …)` 从这份 `ids` 取。前端**两条通道都按 `article_id` 分流**（`src/stores/variant.ts:221` 的 `onChunk` 丢弃对不上的分片、`:243` 的 `applyReady` 丢掉对不上的回执），两边一旦真的对不上，界面**不报任何错**，只是卡片上什么都没有。**还剩两个缺口**：**(一)** `RewriteInput` 里那份 `ids` 被换成另一个值，**没有任何测试会红**（**实测**：换成 `TaskId(999)`，全套测试仍然全绿）；**(二)** 命令边界上那次「裸 `i64` → 新类型」的转换（`let task_id = TaskId(task_id); let article_id = ArticleId(article_id);`）**只挡得住两个同时对调**（那样第二个会类型不匹配、编译不过），**只对调其中一个编译器照样放行**（包进去的仍然是裸 `i64`）——这一段目前也没有测试会红 | **下一个动平台改写任务体签名的切片** | 两个出口与回执载荷已经**同源**（命令里只有一份 `ids`），剩下的两个缺口这样补：**(一)** 把命令里「塞进 `RewriteInput` 的那份」与「出口拿到的那份」收成**同一个来源**——要么把两个 sink 改成由 `run_rewrite_job` 从 `input.ids` 里自己造（命令只交出「怎么发事件」的闭包，命令里就**再也没有第二份 id** 可写），代价是 `run_rewrite_job` 的两个形参从「造好的 sink」变成「发事件的闭包」，`commands/rewrite.rs` 的 `mod tests` 里两个 helper（`sinks` / `chunk_recorder`）与三处调用点跟着改；**(二)** 把命令边界上那次「裸 `i64` → 新类型」的转换也收成**一个**有名字的函数 `variant_ids(task_id, article_id, platform) -> VariantIds`，并补一条单测钉住它（断言它返回的 `task_id` / `article_id` 各自对得上），或者让 `TaskId` / `ArticleId` **在命令边界上就用起来**（命令边界上不再有裸 `i64` 中间态）——只对调其中一个时，编译器才拦得住。**这两条都没做**——它们要么改任务体签名，要么改命令边界的类型，不该塞进一个「纯搬家」的切片里混着改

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
