# S3 切片：长文生成 + 流式 + 质检五项 + 创作台 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 从素材库选一条素材，调本地模型**流式**生成一篇 1200-2000 字的长文，跑完**质检五项**（禁用词、字数区间、结构完整性、与历史文章相似度、人设一致性），落库为 `draft`；禁用词命中的稿子**标红拦在 draft**，`save_draft` 二次校验直接拒绝；创作台能边流边看、能编辑保存、能选段局部重写；任务中心能查到这次生成的成败与原因。

**Architecture:** 新增五层，仍是「渲染层 → 命令层 → 领域层 → 基础层」单向依赖。`infra/llm.rs` 是**出网**层（OpenAI 兼容的 SSE 流式客户端）；`domain/{similarity,qc,article,generate}.rs` 是**纯逻辑 + SQL**（相似度、质检五项、文章读写、生成编排，都不依赖 `tauri::`）；`commands/{job,article}.rs` 是**参数校验与编排**（`job.rs` 是从 S2 的 `commands/material.rs` 里抽出来的**任务状态机**，采集与生成共用）；前端新增 `api/article.ts`、`stores/{article,task}.ts`、`pages/{Studio,Tasks}.vue`。

**Tech Stack:** Rust 2024 / Tauri 2.13 / rusqlite 0.43 + r2d2 / reqwest 0.13（`stream` feature 已开）/ serde_json / Vue 3.5 + TS + Naive UI + Pinia + vitest

---

## 上下文

- 上一切片：**S2 素材录入 + RSS 采集 + 去重 + 打分**（已完成并终审通过）。
- 整体切片地图见 `docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md`。
- 设计文档见 `docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md`（§5.1 提示词、§5.2 质检、§6 IPC 表、§9.1 错误处理、§9.2 成本闸门）。
- S1 切片计划见 `docs/superpowers/plans/2026-12-10-s1-ip-profile.md`（提示词四段）。
- S2 切片计划见 `docs/superpowers/plans/2026-12-10-s2-material-collect.md`（采集链路、任务状态机）。
- **格式与代码风格照 S2 抄**：注释写「为什么」不写「是什么」，错误文案一律中文，
  错误文案用半角「: 」、进度文案用全角「：」，一条消息里不许两种冒号并存。

## 切片验收标准（来自整体计划）

> 生成 + 流式 + 质检 ｜ **能产出一篇达标文并保存，含禁用词拦截**

必须由**自动化测试**证明：

1. `src-tauri/tests/generate_pipeline.rs`（本地假模型服务，不依赖互联网、不依赖真实模型）证明
   「生成 → 质检 → 落库 → 保存」整条链路通；
2. 同一份测试证明**禁用词命中时 `save_draft` 被拒绝**（不是静默放过）；
3. 同一份测试证明**单日调用上限**会挡住第 N+1 次生成（且**不发请求**）。

---

## 开工前必须知道的十条

### 1. 关掉模型推理的开关是 `reasoning_effort: "none"`，不是 `think: false`

这是本切片**最贵的一条实测结论**，写错了整篇生成就是废的。

`qwen3` 是推理模型，默认会把 token 烧在推理上，正文为空或被截断。
设计文档的「提示词铁律 #2」要求正文生成必须带 `"think": false`，
但**实测（2026-12-15，对 `http://192.168.18.14:11434` 的 Ollama 0.40.21）**：
OpenAI 兼容端点 `/v1/chat/completions` **根本不理 `think`**。

实测对照（同一句「用一句话说明什么是幂等。」，同一个模型）：

| 请求里带的参数 | 耗时 | 第一个字出现 | 推理字数 | 正文 |
|---|---|---|---|---|
| 什么都不带 | 47.9 s | 43.6 s | 668 字 | 26 字 |
| `think: false` | **无效**（同上） | — | — | — |
| `reasoning_format: "none"` | 57.2 s | 53.9 s | 829 字 | 48 字 |
| **`reasoning_effort: "none"`** | **2.0 s** | **0.2 s** | **0 字** | 26 字 |

也就是说：

- `think: false` 被**静默忽略**；
- `reasoning_format: "none"` 也被**静默忽略**；
- 只有 `reasoning_effort: "none"` 真正生效——推理从 668 字降到 0 字，
  耗时从 47.9 s 降到 2.0 s（**23 倍**）。

再补一条实测：带 `reasoning_effort: "none"` 生成一篇 1723 字的正文，
总耗时 **125.1 s**，第一个字 1.44 s 出现，1079 个 SSE 分片，
`finish_reason = stop`，**正文没有一行是推理内容**。
所以 300 s 的总超时对一篇 1200-2000 字的长文**是够的**（余量约 2.4 倍）。

> **为什么这条必须写进计划**：设计文档的铁律是照着「`think: false` 能用」写的，
> 而那个前提**已被实测推翻**。照抄设计文档会得到一个「能生成但慢 23 倍、
> 且经常被推理吃光 token 预算」的切片。

### 2. 推理增量必须**丢弃**，且不能混进正文

即便发了 `reasoning_effort: "none"`，也不能假设服务端一定听话。
SSE 分片里的 `delta.reasoning`（OpenAI 兼容端点的字段名）
与 `delta.content` 是**两个并列字段**，前者是推理、后者才是正文。

- 客户端**只**把 `delta.content` 拼进正文；
- `delta.reasoning` **一律丢弃**，一个字都不许进正文，也不许显示给用户。

这条是设计文档「提示词铁律 #4」，本切片由 `infra/llm.rs` 的一条测试钉住：
喂一段「只有 reasoning、没有 content」的分片，正文必须是空串。

### 3. `article.quality_note` 存的是**质检报告的 JSON 原文**

`article` 表已经有 `quality_note TEXT` 这一列（`001_init.sql` 里定的），
S3 拿它装 `QualityReport` 的 JSON：

- **不新增列、不改 `001_init.sql`**（它已定稿）。
- 前端拿到的 `Article.qualityNote` 是**一个 JSON 字符串**，
  前端 `types/models.ts` 里有一个同名的 `QualityReport` 接口负责解析它。
- 解析失败（老数据、被人手改过）时前端要**兜住**，不能白屏。

### 4. `article.sim_score` 改成可空——但**必须显式写这一列**

`article.sim_score REAL DEFAULT 0`：**省略这一列就会存成 `0.0`**，
读回来是「打了 0 分」，与「还没比过」混为一谈，而且**没有任何测试会红**
（这就是 S2 在 `material.hot_score` 上踩过的坑，护栏叫
`hot_score_default_zero_is_a_trap_for_omitted_columns`）。

S3 的处置与 S2 一致，**不开迁移**（`article` 被 `publish_record` 外键引用，
重建表代价大于收益）：

- Rust 侧 `Article.sim_score` 改成 `Option<f64>`（`None` = 没比过）；
- **所有写入路径必须显式列出 `sim_score` 这一列**；
- `domain/article.rs` 里有一条测试守着（`insert_writes_sim_score_explicitly`）。

### 5. 禁用词拦截的口径：**生成落库 + 标红**，`save_draft` 二次校验**拒绝**

「拦在 draft」不是「不生成」也不是「删掉」：

1. 生成出来的正文**照常落库**（`status = 'draft'`），质检报告里 `blocked = true`，
   创作台顶部一条**红条**告诉用户「正文包含禁用词：xxx」；
2. 用户**改完再保存**时，`save_draft` 会**重新跑一遍禁用词检查**，
   命中就返回中文错误「正文包含禁用词: 最」，**拒绝保存**；
3. 改干净了就能存。状态永远是 `draft`——升 `approved` 是 S5 的事。

所以「禁用词拦截生效」= **改之前存不进去**，而不是「生成不出来」。

### 6. 成本闸门的两道闸，各用哪个配置项

设计文档 §9.2：「单篇 token 上限、单日调用次数上限写进配置，超限直接拒绝并提示。」

| 闸门 | 用哪个配置 | 怎么算 | 超了怎么办 |
|---|---|---|---|
| 单篇 token 上限 | `settings.maxTokensPerArticle`（默认 4096） | 直接作为请求的 `max_tokens` | 模型自己写不下就截断（`finish_reason = length`），质检会报「字数不足」 |
| 单日调用次数上限 | `settings.maxCallsPerDay`（默认 200） | 数**今天** `task_run` 里 `job = 'generate_article'` 的条数 | **直接拒绝**，中文错误「今日生成次数已达上限」，**一个请求都不发** |

单日计数用的是 `task_run.started_at`：`mark_running` 才写它，
所以「排队中还没开始」的任务**不计入**（它还没消耗任何一次调用）。

### 7. API Key 只进系统钥匙串，服务名用 **Rust 侧常量**

总览计划的推迟项里有一条**硬约束**：
`keyring_service` 是**前端可写**的配置项，若 `set_api_key` 直接采用它，
webview 就能把密钥写进**任意** Windows 凭据条目。

所以 `set_api_key` 的规矩是：

- **服务名**用 Rust 侧常量 `infra::config::DEFAULT_KEYRING_SERVICE`（`com.lumen.personip`），
  **前端碰不到**；
- **只有 `keyring_user`** 可配（取 `settings.llm.keyring_user`）；
- 密钥明文**永远不回前端**——`has_api_key` 只回 `true` / `false`。

### 8. 局部重写的区间是 **UTF-16 偏移**（前端原生下标），后端转字节偏移

设计文档 §7.2：「前端记录选中文本的字符区间 → 传 `range` → 领域层只重写该区间并回填。」

坑在坐标系：JS 的 `String.prototype.slice` / DOM 的选区下标都是
**UTF-16 code unit** 下标；Rust 的 `&str` 是**字节**下标。
中文一个字在 JS 里是 1 个 code unit、在 Rust 里是 **3 个字节**——
直接当字节下标用会切在字符中间，`&str` 切片直接 panic。

S3 的口径：

- 前端**原样传** JS 的 `selectionStart` / `selectionEnd`（UTF-16 下标），不做任何换算；
- 后端用 `domain/generate.rs` 里的 `utf16_to_byte_offset()` 换算成字节下标再切片；
- 换算越界（前端下标与后端正文对不上）时返回中文错误，**不 panic**。

### 9. 冒号口径：S3 起**进度文案不再嵌错误文案**

S2 放宽过这条（终态进度里保留错误详情，因为当时没有任务中心界面，
那条进度是用户唯一的诊断入口）。S3 有了任务中心（`/tasks` 页面），
**按总览计划推迟项的约定回退到严格口径**：

- **任务行**（`task_run.message`）：错误文案，半角「: 」；
- **进度文案**（`task://progress` 的 `msg`）：进度文案，全角「：」，
  **不嵌**错误详情——原因只进任务行，用户去任务中心看。

### 10. 环境与门禁（已实测，勿改）

| 项 | 值 |
|---|---|
| 包管理器 | **只用 pnpm**（本机 npm 是坏的） |
| 前端类型检查 | `pnpm exec vue-tsc --noEmit` |
| 前端测试 | `pnpm test`（vitest，`environment: 'node'`，**不要写组件测试**——本机 jsdom 31 是坏的） |
| Rust 测试 | `cargo test --manifest-path src-tauri/Cargo.toml` |
| Rust 门禁 | `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings`，**退出码必须 0** |
| `cargo fmt` | **不是门禁**，不必跑 |
| 并行度 | cargo 命令一律加 `-j 1`（并行构建会撞 `os error 1455` 页面文件不足） |

> **`-j 1` 必须写在 `--` 的前面**：`cargo test … --lib models:: -j 1` 是对的，
> `cargo test … --lib models:: -- -j 1` 会把 `-j` 交给**测试二进制**，
> 它会报 `Unrecognized option: 'j'` 直接失败。
> `--` 之后是**传给被测程序**的参数，`-j` 是 cargo 自己的开关。
| 链接器 | Git Bash 里跑任何 cargo 命令前先 `export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"` |

**Git Bash 里跑 cargo 前必须先导出 MSVC 链接器的 PATH**，否则报
「linker `link.exe` not found」——那是**缺链接器**不是**缺 C 编译器**。

---

## 本切片要处置的推迟项

总览计划的「推迟项登记」里有三条挂在 S3，本切片必须处置：

| 推迟项 | 本切片的处置 |
|---|---|
| 同一条源里「既无标题又无链接」的条目会**塌缩成一行**（静默丢数据） | **不动指纹公式**（改了会让所有现存素材的指纹全变、下次采集把每行重插一遍）。改为**显式计数**：`CollectReport` 加 `collapsed` 字段，采集器统计「同一个源里有几条既无标题又无链接」，汇总文案里报出来。至少**不静默**。 |
| 终态进度文案里**保留**了错误详情 | **回退到严格口径**：进度文案不再嵌错误详情，原因只进任务行。前提是 S3 落地**任务中心**页面（`/tasks`）。见 Task 15。 |
| 采集时控制台报 `[Vue warn]: Duplicate keys found during update: 1` | 根因在第三方（naive-ui 的 `n-space` 给每个子元素写死 `key: 1`），但**只有同一个 `n-space` 里有**两个以上**条件渲染（`v-if`）的子元素时才会报**——`v-if` 为假留下的是注释节点，它把 Vue 的头尾同步打断，让中间的壳子落进 keyed diff。S3 改 `Materials.vue` 的**进度区**那个 `n-space`：把它的两个 `v-if` 改成 `v-show`（子元素数量恒定 → 不触发 keyed diff）。见 Task 17。 |

**不在本切片处置**（原样留着，别顺手改）：

- `settings.json` 解析失败对用户不可见 → **S9**；
- `updater.pubkey` 为空串 → **S9**；
- 前端 `@tauri-apps/plugin-fs` 未用 → **S9**；
- 文件系统插件何时加回 → **S5 / S9**（S3 不需要读写文件，**不加回 fs 插件**）；
- 素材的「用过次数」列**可空**（`INTEGER DEFAULT 0`，没写 `NOT NULL`），
  但读的时候按整数读——那一列要是 NULL，**读素材会直接失败**
  （报「读取素材失败: 数据库操作失败」）。今天读不出来是因为所有写入路径都给了具体值
  （手动录入写 0，采集走列默认值），可列本身允许 NULL → **S4**：读取改成「空值当 0」，
  跟 `bump_used_count` 里的 `COALESCE` 同一口径。

### 质检审查里剩下的推迟项（本切片**只登记，不改**）

Task 3 的代码审查提了 10 条。4 条是无歧义的缺陷，已经在补丁包 C 里修掉
（自定义结尾模板被忽略、字数把 Markdown 标记算进去、结尾检查把整篇正文收成
`Vec<char>`、质检报告缺 `words_ok` 字段）。剩下 5 条**不是缺陷，是产品决策**——
改与不改会改变「一篇文章算不算过质检」，而那正是创作台上用户看到的红绿：

| 推迟项 | 为什么本切片不改 | 什么时候处置 |
|---|---|---|
| 结尾互动段只认 6 个硬编码标志词，「欢迎」「留言」这类通用词也算命中 | 收紧成「必须是问句或祈使句」会误杀大量正常稿子。**误杀比漏报更伤**：用户改到最后一稿还被判结构不完整，只能干瞪眼——**S4 已处置**：标志词做成了 `ip_profile.ending_markers` 列（迁移 003），可配置、可留空回退默认；人设配置页有输入框 | **S4 已处置** |
| 禁用词是**子串匹配**：「第一」会命中「第一步」 | 误杀方向。但中文没有空格，做不了真正的词边界匹配；要修必须先有产品决策：给「整词匹配」开关，还是支持 `*` 通配。眼下的出路是命中词会显示出来，用户自己改词表——**S4 已处置**：加了 `ip_profile.banned_whole_word` 开关与 `*` 通配；整词匹配用 `jieba-rs` 分词 | **S4 已处置** |
| 质检报告的 `persona_ok` 只有两档，没有「未检查」这一档：人设没设固定观点与口头禅时它是 `true`，但那意思其实是「没检查」 | 加第三档要动质检报告、前端类型、创作台红绿渲染三处。半途加只会让「没检查」显示成「一致」，跟现在一样——**S4 已处置**：质检报告加了 `persona_checked` 字段，人设没设固定观点与口头禅时是「未检查」而不是「一致」 | **S4 已处置** |
| 禁用词表切分**不按空格**：「最好 第一个」会被当成一个词 | 按空格切会把英文短语（`New York`）切碎成两个词，**更糟**。得先定「词表该怎么写」的规则——**S4 已处置**：词表切分新规则（中文按标点与顿号切，英文短语按空格保留） | **S4 已处置** |
| `IpProfile.banned_topics` 字段建了但**没有任何代码读它** | 它配的是「选题不该碰的领域」，跟「正文里不该出现的词」是两种东西：前者该在**生成之前**拦（选题阶段），后者在正文里查。本切片的生成入口只有「给素材、给题目」，没有独立的选题步骤可拦 | S5：做选题流程时用上；在此之前它只是人设表里的一列空设置 |

**别在本切片里「顺手」修这五条**：每一条都会改变质检的判过与判不过，
而创作台的质检红标是**照着质检报告的字段直接渲染**的。
中途改语义，前端与测试都要跟着改一遍，本切片的验收就失去了意义。

### Task 9 审查里剩下的推迟项（本切片**只登记，不改**）

Task 9 的代码审查提了 12 条。8 条是无歧义的缺陷，已经在补丁包 E 里修掉
（闸门与建任务记录分居两处、写任务结果时吞掉错误、改写复用生成用的系统提示词、
取消标记靠手动清理且会漏、取消不校验任务状态、素材归属没查、
重写前不比对选区、`run_generate_job` 的注释与代码说的不是一回事）。
剩下 2 条**不是缺陷，是结构上的欠账**——本切片不动：

| 推迟项 | 为什么本切片不改 | 什么时候处置 |
|---|---|---|
| 两条命令里那段「起后台任务」的脚手架几乎逐字重复（各约 45 行）：造 `GenerateInput`、起 `spawn`、装 `Arc<dyn TextGenerator>`、接进度回调 | 这段脚手架**现在**还带着补丁包 E 的两处修正（闸门在建记录之前、写失败要落终态）。抽成一个共用的 `spawn_generate_job(...)` 看着干净，但会把 `Target` / `SectionEdit` 这些**只在生成路径上有意义**的类型提到公共位置，公共位置的参数表反而更长。重复 45 行比「一个签名背 8 个参数」好维护 | S5：生成命令再加第三、第四条时（批量生成、定时生成）再抽——那时能看清公共部分到底有多宽 |
| 「连点两次生成」**没有并发闸门**：采集有 `acquire_collect_slot` 拦着，生成一条都没有 | 采集的并发闸门是因为**采集会写库、会占住 scraper**；生成要花钱、要调模型，并发闸门的语义是「第二次点生成要不要拦住用户」——这是**产品决策**（拦了用户会以为按钮坏了，不拦就是两份钱）。本切片把它登记下来，不替用户定这个语义 | S5：做「生成历史 / 任务列表页」时一并定——那时用户能看见排队情况，闸门可以改成「排队而不是拒绝」 |

**别在本切片里「顺手」抽这段脚手架**：它现在是补丁包 E 的修正落点，
抽走的时候容易只抽走「重复的那部分」，把「闸门在建记录之前」、
「写失败要落终态」这两条**漏在原地**。

### Task 18 复审里剩下的推迟项（本切片**只登记，不改**）

| 推迟项 | 为什么本切片不改 | 什么时候处置 |
|---|---|---|
| 流式的**中继段**没有断言：模型吐的 `delta` → `task://stream` 事件（`ChunkSink` → `StreamChunk { task_id, article_id, delta, done }` → `app.emit`）这一截**全仓库无断言**。`commands/article.rs` 自己的单测里那些 `ChunkSink` 全是空实现；`infra/llm.rs` 的测试守**解析侧**，前端 store 的测试守**接收侧**——**中间那截没人守**。而且 Rust 的 payload 形状与前端期待的形状是**跨语言契约**，前端测试**接不住** Rust 那边改字段名 | 那个闭包在 `generate_article` 里面，而它带 `tauri::AppHandle<Wry>` 参数——`AppHandle<Wry>` **没有**实现 `CommandArg<'_, MockRuntime>`，**mock runtime 里注册不了这个命令**。要把中继段拆出来测，就得把 `AppHandle<Wry>` 改成泛型 `AppHandle<R: Runtime>`，还要验证 mock runtime 的事件系统收不收得到 `emit`——那是**改生产代码的签名**，不是补一条测试 | **S4 已处置**（`tests/stream_contract.rs` + `tests/fixtures/stream_contract.json`，两端对着同一份 fixture 断言） |

### Task 19 复审里剩下的推迟项（本切片**只登记，不改**）

| 推迟项 | 为什么本切片不改 | 什么时候处置 |
|---|---|---|
| `generate_article` 的参数名（`ip_id` / `material_id` → JS 侧必须是 `ipId` / `materialId`）**全仓库没有一条断言**。`tests/article_commands.rs` 里没有它——它带 `tauri::AppHandle<Wry>`，而 `AppHandle<Wry>` **没有**实现 `CommandArg<'_, MockRuntime>`，注册进 mock 的 `generate_handler!` 会**编译报错**；前端 `src/api/__tests__/article.test.ts` 钉的是「前端**发出去**的键名」，不是「Rust **认**的键名」。**两端各钉一半，中间没人钉** | 把 `AppHandle<Wry>` 改成泛型 `AppHandle<R: Runtime>` 才能在 mock runtime 里注册它——那是**改生产代码的签名**，不是补一条测试。而且真正要验的是「Rust 收的键名」与「前端发的键名」**对得上**，那本来就该是**一条跨语言的契约测试**（Rust 侧导出一张键名表，前端测试对着它断言） | **S4 已处置**（`tests/ipc_contract.rs`：camelCase 键必须通过、snake_case 键必须被拒） |

### 补丁包 R 复审里剩下的推迟项（本切片只登记，不改）

| 问题 | 为什么本切片不改 | 留给谁 |
|---|---|---|
| `src-tauri/tests/**` 里仍有裸 SQL，跨**三个文件**：`tests/model_defaults.rs` 的其余 4 条用例（`ip_profile` / `article` / `publish_record` / `task_run` / `source_config` / `material` / `comment` 的 INSERT）、`tests/collect_pipeline.rs:288` 与 `tests/material_commands.rs:70` 各一条 `INSERT INTO ip_profile` | 那是 S0/S2 遗留，不是 S3 引入的；搬它们要跨 5 个实体的 domain 层一起动，是一次独立的搬迁 | **S5**：S5 要加 `publish_record` 的写入路径（`domain/publish_record.rs` 到那时才存在），那时一并搬 |
| 终审 P1-7：已受理的取消可能仍保住结果（`commands/article.rs` 的取消只在拿到整篇之后检查一次，落库前的那段时间窗口里取消会被受理但结果照样留下），前端那句「这次的结果不会保留」因此可能是假的 | 修它要改**取消与落库的先后顺序**（后端编排层），属于行为变更，不该混在文案/前端这一轮里 | S5：S5 做发布回填与状态流转，取消语义要跟状态机一起定 |
| 终审 P1-9：用户主动取消的任务在任务中心显示成红色「失败」（后端把取消写成 `failed` 状态 + 「生成已取消」文案，而 `task_run` 的状态 CHECK 只允许 queued/running/success/failed） | 加一个 `cancelled` 状态要**改表结构**（SQLite 的 CHECK 约束改不了，要重建表 + 加迁移 `003_*.sql`），那是状态机的活 | S5：S5 做 `draft→approved→published` 全链路的状态流转，那时一起加 `cancelled` |
| 终审 P2-13：全仓没有一条断言守住 `Authorization` 头（`infra/llm.rs` 的 `req.bearer_auth(key)`） | 补这条要改 `tests/llm_client.rs` 的假服务器（让它回显请求头），与本轮三条 P0 无关 | **S4 已处置**（`tests/llm_client.rs` 的 `the_api_key_is_sent_as_a_bearer_token`） |
| 终审 P2-15：模型服务报错只给状态码（界面只看到「模型服务返回状态码 401」），用户不知道该查密钥还是模型名 | 要按状态码写一组中文文案，属于错误文案的扩充 | **S5** |
| 终审 P2-16：服务端错误响应体原样进日志（`infra/llm.rs` 的 `tracing::warn!(… body = %detail …)`），部分网关会把整个请求（含系统提示词、人设、素材原文）回显在错误体里 | 要给日志加截断，属于日志卫生 | **S5** |
| 终审 P2-17：`stores/article.ts` 的 `listening === mine` 守卫是死代码（**作废**分支里那行恒假的守卫），`stores/__tests__/article.test.ts` 里那条「早先那次订阅失败时…」的用例名不副实 | 这是**前端**的测试口径问题，与本轮 Rust 侧三条无关 | **S5** |
| 终审 P2-20：`hasChinese` 在 `src/api/client.ts` 与 `src/stores/article.ts` 里各抄一份（**S4 又新建了 `src/stores/variant.ts`，抄了第三份**） | 同上，前端 | **S5** |
| 终审 P2-21：任务中心不自动刷新 | 前端 | **S5** |
| 终审 P2-19：人设字段与**素材正文**里的「IP」没人拦（`domain/prompt.rs` 的护栏测试明写「前提是用户自己的字段里没有」） | 人设字段与素材正文都是**用户自己**的（素材是采集来的原文），不在本切片的文件清单内；且仓库自己记录过：`qwen3:14b` 会把「IP」理解成网络协议。**素材正文进提示词是本切片之前就有的**（本切片只是给它加了边界与截断），不是新引入的 | **规则主人** |
| 终审 P2-18：「IPC」二字出现在 `src/pages/Studio.vue` 与 `src/api/__tests__/article.test.ts` | 「IPC」是技术术语，按硬约束的例外应当允许；但这条判定归规则主人，本切片只登记 | 规则主人 |

---

## 文件结构

```
src-tauri/src/
├── domain/
│   ├── similarity.rs      ← 新建：字符 shingle + Jaccard 相似度
│   ├── qc.rs              ← 新建：质检五项（禁用词/字数/结构/相似度/跑偏）
│   ├── article.rs         ← 新建：article 表的 SQL（insert/get/list/update/history）
│   ├── generate.rs        ← 新建：生成编排（提示词 → 模型 → 质检 → 落库）
│   ├── material.rs        ← 改：加 get / bump_used_count
│   └── task_run.rs        ← 改：加 count_started_today / ensure_daily_budget（成本闸门）
├── infra/
│   └── llm.rs             ← 新建：OpenAI 兼容的 SSE 流式客户端
├── commands/
│   ├── job.rs             ← 新建：任务状态机（从 material.rs 抽出来，采集与生成共用）
│   ├── article.rs         ← 新建：生成/列表/详情/保存草稿/局部重写/取消
│   ├── material.rs        ← 改：状态机迁到 job.rs；终态进度回退到严格口径
│   └── settings.rs        ← 改：set_api_key / has_api_key / delete_api_key
├── models.rs              ← 改：Article.sim_score 可空；加 QualityReport / StreamChunk / ArticleReady
├── state.rs               ← 不改
└── lib.rs                 ← 改：注册 9 个新命令
src-tauri/tests/
├── generate_pipeline.rs   ← 新建：端到端「生成 → 质检 → 落库 → 保存」
├── article_commands.rs    ← 新建：IPC 契约（参数名 camelCase）
└── model_defaults.rs      ← 改：sim_score 可空的默认值断言
src/
├── api/article.ts         ← 新建：文章相关 invoke 封装
├── api/settings.ts        ← 改：三个密钥命令
├── stores/article.ts      ← 新建：创作台状态（流式正文、质检报告、当前文章）
├── stores/task.ts         ← 新建：任务中心状态
├── types/models.ts        ← 改：Article.simScore 可空；加 QualityReport / StreamChunk / ArticleReady
├── pages/Studio.vue       ← 改：左素材右编辑器、流式生成、质检红标、局部重写
├── pages/Tasks.vue        ← 新建：任务中心
├── pages/Materials.vue    ← 改：修 n-space 重复键
├── pages/Settings.vue     ← 改：填 API 密钥
└── router/index.ts        ← 改：加 /tasks 路由
src/layouts/AppShell.vue   ← 改：导航加「任务中心」
```

---
## Task 1：模型层——文章可空相似度 + 质检报告 + 流式分片

**Files:**
- Modify: `src-tauri/src/models.rs`
- Test: `src-tauri/tests/model_defaults.rs`

- [ ] **Step 1: 写失败的测试**

`src-tauri/src/models.rs` 改成：

```rust
    /// 与历史文章的最高相似度。`None` = **没比过**。
    ///
    /// 与 `Some(0.0)` 语义不同：0 是「比过且相似度为 0」，`None` 是「没比过」。
    ///
    /// **写入时必须显式列出这一列**：省略它会命中 `001_init.sql` 里的
    /// `DEFAULT 0`，存成 `0.0`——读回来就成了「比过且完全不相似」，
    /// 与「没比过」混为一谈，而且没有任何测试会红。
    /// 护栏见 `domain::article` 的 `insert_writes_sim_score_explicitly`。
    pub sim_score: Option<f64>,
```

在 `src-tauri/src/models.rs` 的 `mod tests` 里追加：

```rust
    /// 「没比过」与「比过且相似度为 0」必须分得开。
    ///
    /// 这与 `Material::hot_score` 是同一个坑：`article.sim_score` 的列默认值
    /// 也是 `0`，省略该列的 INSERT 会存成 `0.0`。用 `f64` 的话，
    /// 「没比过」与「打了 0 分」在序列化之后长得一模一样。
    #[test]
    fn article_sim_score_is_optional() {
        let a = Article::default();
        assert!(a.sim_score.is_none(), "默认应是「没比过」");
        let v = serde_json::to_value(&a).expect("序列化");
        assert_eq!(
            v.as_object().expect("应是对象").get("simScore"),
            Some(&serde_json::Value::Null),
            "没比过应序列化为显式的 null（键必须存在），实际: {v}"
        );
        let zero = Article { sim_score: Some(0.0), ..Default::default() };
        let zv = serde_json::to_value(&zero).expect("序列化");
        assert_eq!(zv["simScore"], serde_json::json!(0.0), "0 分应序列化为 0");
    }

    /// 质检报告必须整体以 camelCase 出参——前端 `types/models.ts` 靠这个对应。
    #[test]
    fn quality_report_serializes_camel_case() {
        let r = QualityReport {
            words: 1234,
            words_ok: true,
            blocked: true,
            banned_hits: vec!["最".to_string()],
            structure_ok: false,
            sim_score: Some(0.42),
            persona_ok: false,
            notes: vec!["命中禁用词: 最".to_string()],
        };
        let text = serde_json::to_string(&r).expect("序列化");
        assert!(text.contains("\"wordsOk\""), "实际: {text}");
        assert!(text.contains("\"bannedHits\""), "实际: {text}");
        assert!(text.contains("\"structureOk\""), "实际: {text}");
        assert!(text.contains("\"simScore\""), "实际: {text}");
        assert!(text.contains("\"personaOk\""), "实际: {text}");
    }

    /// 流式分片与回执也要 camelCase。
    #[test]
    fn stream_chunk_and_article_ready_serialize_camel_case() {
        let c = StreamChunk {
            task_id: 3,
            article_id: Some(9),
            delta: "正文".into(),
            done: true,
        };
        let text = serde_json::to_string(&c).expect("序列化");
        assert!(text.contains("\"taskId\""), "实际: {text}");
        assert!(text.contains("\"articleId\""), "实际: {text}");
        assert!(text.contains("\"done\":true"), "实际: {text}");

        let ready = ArticleReady {
            task_id: 3,
            article: Article::default(),
            report: QualityReport::default(),
        };
        let text = serde_json::to_string(&ready).expect("序列化");
        assert!(text.contains("\"taskId\""), "实际: {text}");
        assert!(text.contains("\"article\""), "实际: {text}");
        assert!(text.contains("\"report\""), "实际: {text}");
    }
```

- [ ] **Step 2: 运行测试确认失败**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml --lib models:: -j 1
```

Expected: 编译失败——`QualityReport` / `StreamChunk` / `ArticleReady` 未定义，`sim_score` 类型不匹配。

- [ ] **Step 3: 实现**

在 `src-tauri/src/models.rs` 里，`Article` 的 `Default` 实现改成：

```rust
            quality_note: None,
            content_words: 0,
            sim_score: None,
            created_at: None,
            updated_at: None,
```

在 `src-tauri/src/models.rs` 的 `impl Default for Article` **之后**追加三个新结构体：

```rust
/// 一次质检的结果。
///
/// **整份报告以 JSON 原文存进 `article.quality_note`**——
/// 不新增列、不改 `001_init.sql`（它已定稿）。
///
/// 字段名全部 camelCase 出参，前端 `src/types/models.ts` 与之一一对应。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct QualityReport {
    /// 正文字数（不含空白）。
    pub words: i64,
    /// **字数是否落在提示词要求的区间内**。
    ///
    /// `words_ok` 曾经只存在于 `notes` 字符串里，前端拿不到可编程判定的结论，
    /// 于是质检面板把字数那一行写死成「合格」——超区间时界面也在说绿话。
    /// 现在它是一个真字段，前端直接读它判状态。
    pub words_ok: bool,
    /// **是否命中禁用词**。
    ///
    /// 命中时文章**照常落库**（状态 `draft`），创作台标红；
    /// 但 `save_draft` 会二次校验并**拒绝保存**。
    pub blocked: bool,
    /// 命中的禁用词（去重、保持词表顺序）。
    pub banned_hits: Vec<String>,
    /// 结构是否完整：有标题、至少三个小节、结尾有互动段。
    pub structure_ok: bool,
    /// 与历史文章的最高相似度。`None` = 没有可比的历史文章。
    pub sim_score: Option<f64>,
    /// **人设一致性：正文里命中了人设的固定观点或口头禅。**
    ///
    /// **命中才算一致**：一个都没命中，说明正文里没有人设的标志性表达。
    /// 但人设**什么都没设**时**不做这项检查**（判过，不是判不过）——
    /// 那时它表达的是「没检查」，不是「一致」。这两种「过」不是一回事。
    pub persona_ok: bool,
    /// 每一项的人话提示。
    ///
    /// **冒号用半角「: 」**：质检报告是「检查结果 / 问题清单」，
    /// 与 `save_draft` 的错误文案同一口径。**一条笔记里不许两种冒号并存**。
    pub notes: Vec<String>,
}

/// 质检报告的默认态：**一份干净的报告**。
///
/// **手写而不是 derive**：派生出来的默认值是
/// `blocked: false`（干净）却 `structure_ok: false` / `persona_ok: false`（不合格），
/// 一半干净一半脏——拿它当「没检查过」的样子会误导。
impl Default for QualityReport {
    fn default() -> Self {
        Self {
            words: 0,
            words_ok: true,
            blocked: false,
            banned_hits: Vec::new(),
            structure_ok: true,
            sim_score: None,
            persona_ok: true,
            notes: Vec::new(),
        }
    }
}

/// 流式生成的一个文本增量（事件 `task://stream`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StreamChunk {
    /// 任务记录 id（`task_run.id`）。
    pub task_id: i64,
    /// 文章 id。生成过程中还没落库，所以是 `None`；
    /// 终态那一块（`done = true`）才有值。
    pub article_id: Option<i64>,
    /// 本次新增的正文片段。
    pub delta: String,
    /// 最后一块。`done = false` 的后面可能还有。
    ///
    /// **失败路径不发 `done = true`**：生成失败时前端永远收不到这一块，
    /// 只能靠终态进度事件（`task://progress`）判断失败。
    pub done: bool,
}

/// 生成结束时的完整回执。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ArticleReady {
    /// 任务记录 id。
    pub task_id: i64,
    /// 落库后的文章。
    pub article: Article,
    /// 质检报告。
    pub report: QualityReport,
}
```

在 `src-tauri/src/models.rs` 的 `CollectReport` 结构体里追加一个字段：

```rust
    /// **塌缩掉的条目数**：同一条源里「既无标题又无链接」的条目指纹相同，
    /// 会被 `ON CONFLICT` 静默合并成一行——等于丢了数据。
    ///
    /// 指纹公式已被 `001_init.sql` 冻结，改公式会让所有现存素材的指纹全变，
    /// 所以本轮**不改公式**，改为**显式计数**：至少**不静默**。
    ///
    /// **目前恒为 0**：采集器侧的统计还没做（那是 S3 后段的活儿），
    /// 这里先把字段占住，省得到时再改模型与前端类型。
    pub collapsed: i64,
```

- [ ] **Step 4: 运行测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml --lib models:: -j 1
```

Expected: PASS（`article_sim_score_is_optional`、`quality_report_serializes_camel_case`、`stream_chunk_and_article_ready_serialize_camel_case` 全绿）。

- [ ] **Step 5: 补一条「时间戳不列」的护栏（`src-tauri/tests/model_defaults.rs`）**

`src-tauri/tests/model_defaults.rs` 改成：

```rust
/// `article.sim_score` 的列默认值是 `0`——省略该列的 INSERT 会存成 `0.0`。
///
/// 「没比过」与「比过且相似度为 0」在业务上完全不同，
/// 所以 `domain::article::insert` 必须**显式列出**该列。
/// 这条护栏钉的是**列的默认值**：将来有人给 `001_init.sql` 加迁移改了默认值，
/// 这里会红。
#[test]
fn article_sim_score_column_defaults_to_zero() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let pool = db::open(&dir.path().join("sim_score.db")).expect("打开数据库");
    let conn = db::conn(&pool).expect("取连接");
    conn.execute_batch("INSERT INTO ip_profile (name, domain, persona) VALUES ('t','d','p');")
        .expect("插入 ip_profile");
    conn.execute(
        "INSERT INTO article (ip_id, title, content_md) VALUES (1, 't', 'c')",
        [],
    )
    .expect("省略 sim_score 插入");
    let raw: Option<f64> = conn
        .query_row("SELECT sim_score FROM article WHERE id = 1", [], |r| r.get(0))
        .expect("读回 sim_score");
    assert_eq!(
        raw,
        Some(0.0),
        "sim_score 的列默认值是 0——这正是「省略该列会静默变成 0 分」的陷阱来源"
    );
}
```

- [ ] **Step 6: 跑全量 Rust 测试并提交**

```bash
cargo test --manifest-path src-tauri/Cargo.toml -j 1
git add src-tauri/src/models.rs src-tauri/tests/model_defaults.rs
git commit -m "feat(models): 文章相似度可空化并新增质检报告与流式分片"
```

---

## Task 2：相似度——字符 shingle + Jaccard

**Files:**
- Create: `src-tauri/src/domain/similarity.rs`
- Modify: `src-tauri/src/domain/mod.rs`

- [ ] **Step 1: 创建文件**

创建 `src-tauri/src/domain/similarity.rs`：

```rust
use std::collections::HashSet;

/// shingle 的长度（**字符**数，不是字节数）。
///
/// 中文一个字是 3 个字节，按字节切会把一个字切成三半，
/// 拼出来的 shingle 永远对不上——相似度会恒等于 0。
pub const SHINGLE_SIZE: usize = 4;

/// 相似度达到这个值就算「和历史文章太像」。
pub const SIMILARITY_THRESHOLD: f64 = 0.6;

/// 取文本的字符 shingle 集合。
///
/// **先去掉空白**：正文里的换行与缩进不影响内容相似度，
/// 留着会让「同一篇文章的不同排版」算出不同的相似度。
pub fn shingles(text: &str, size: usize) -> HashSet<String> {
    let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    if chars.is_empty() || size == 0 {
        return HashSet::new();
    }
    if chars.len() < size {
        // 文本比一个 shingle 还短：整段当成一个 shingle。
        let whole: String = chars.iter().collect();
        return HashSet::from([whole]);
    }
    let mut out = HashSet::new();
    for w in chars.windows(size) {
        out.insert(w.iter().collect::<String>());
    }
    out
}

/// 两个 shingle 集合的 Jaccard 相似度：`|A ∩ B| / |A ∪ B|`。
///
/// **两个都空时返回 0**（不是 1）：两篇都没内容的稿子不该算「完全一样」。
pub fn jaccard_sets(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    let inter = a.iter().filter(|s| b.contains(*s)).count();
    let union = a.len() + b.len() - inter;
    if union == 0 {
        return 0.0;
    }
    inter as f64 / union as f64
}

/// 两段正文的 Jaccard 相似度。
pub fn jaccard(a: &str, b: &str) -> f64 {
    jaccard_sets(&shingles(a, SHINGLE_SIZE), &shingles(b, SHINGLE_SIZE))
}

/// 与一组历史正文的**最高**相似度。
///
/// 返回 `None` = **没有可比的历史文章**（历史全为空）。
/// 这与「相似度是 0」是两种不同的意思，别混成 0——
/// `article.sim_score` 存的就是这个值，`None` 才能表达「没比过」。
pub fn max_similarity(content: &str, history: &[String]) -> Option<f64> {
    let base = shingles(content, SHINGLE_SIZE);
    let mut best: Option<f64> = None;
    for h in history {
        if h.trim().is_empty() {
            continue;
        }
        let s = jaccard_sets(&base, &shingles(h, SHINGLE_SIZE));
        best = Some(match best {
            None => s,
            Some(m) => m.max(s),
        });
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_texts_are_fully_similar() {
        let a = "今天聊聊幂等设计的三个要点";
        let s = jaccard(a, a);
        assert!((s - 1.0).abs() < f64::EPSILON, "同一段文本应完全相似，实际: {s}");
    }

    #[test]
    fn unrelated_texts_are_not_similar() {
        let s = jaccard("今天聊聊幂等设计的三个要点", "完全不相干的另一段内容讲的是园艺与施肥");
        assert!(s < 0.2, "不相干的文本不该相似，实际: {s}");
    }

    /// 空白**不该**影响相似度——排版变了不等于内容变了。
    #[test]
    fn whitespace_does_not_change_similarity() {
        let a = "今天聊聊幂等设计的三个要点";
        let b = "今天聊聊\n幂等 设计的\n三个要点\n";
        let s = jaccard(a, b);
        assert!((s - 1.0).abs() < f64::EPSILON, "空白不该影响相似度，实际: {s}");
    }

    /// 两段都空 → 0，**不是 1**。
    ///
    /// 返回 1 会让「两篇空稿」被判成「完全重复」——
    /// 而空稿本来就该被字数检查拦下来，不该在这里再叠一条误报。
    #[test]
    fn empty_text_scores_zero_not_one() {
        assert_eq!(jaccard("", ""), 0.0, "两段都空不该算「完全一样」");
    }

    /// 没有可比的历史文章 → `None`（「没比过」），不是 `Some(0.0)`。
    #[test]
    fn max_similarity_returns_none_when_there_is_nothing_to_compare() {
        assert_eq!(max_similarity("正文", &[]), None, "没有历史文章时是「没比过」");
        assert_eq!(
            max_similarity("正文", &[String::new()]),
            None,
            "历史全是空串时也是「没比过」"
        );
    }

    #[test]
    fn max_similarity_picks_the_highest_history_score() {
        let content = "今天聊聊幂等设计的三个要点";
        let history = [
            "完全不相干的内容讲园艺与施肥".to_string(),
            "今天聊聊幂等设计的三个要点".to_string(),
        ];
        let best = max_similarity(content, &history).expect("有可比的历史文章");
        assert!((best - 1.0).abs() < f64::EPSILON, "应取最高分，实际: {best}");
    }

    /// shingle 必须按**字符**切，不按字节。
    ///
    /// 「中文测试」是 4 个字 = 12 个字节。按字节切 4 字节会切出
    /// 3 个乱码碎片，跟任何别的文本都对不上——相似度恒为 0。
    #[test]
    fn shingles_are_cut_by_character_not_by_byte() {
        let s = shingles("中文测试", 4);
        assert_eq!(s.len(), 1, "四个字正好一个 shingle，实际: {s:?}");
        assert!(s.contains("中文测试"), "实际: {s:?}");
    }
}
```

`src-tauri/src/domain/mod.rs` 改成：

```rust
pub mod classify;
pub mod collector;
pub mod fingerprint;
pub mod ip_profile;
pub mod material;
pub mod prompt;
pub mod score;
pub mod similarity;
pub mod source_config;
pub mod task_run;
```

- [ ] **Step 2: 运行测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml --lib similarity:: -j 1
```

Expected: PASS（7 条）。

- [ ] **Step 3: 提交**

```bash
git add src-tauri/src/domain/similarity.rs src-tauri/src/domain/mod.rs
git commit -m "feat(domain): 字符 shingle 与 Jaccard 相似度"
```

---

## Task 3：质检五项

**Files:**
- Create: `src-tauri/src/domain/qc.rs`
- Modify: `src-tauri/src/domain/mod.rs`

- [ ] **Step 1: 创建文件**

创建 `src-tauri/src/domain/qc.rs`：

```rust
use crate::domain::prompt;
use crate::domain::similarity;
use crate::models::{IpProfile, QualityReport};

/// 质检需要的输入。
pub struct QcInput<'a> {
    /// 人设（禁用词、固定观点、口头禅都从这里来）。
    pub profile: &'a IpProfile,
    /// 文章标题。
    pub title: &'a str,
    /// 正文（Markdown）。
    pub content: &'a str,
    /// 历史正文，用来比相似度。
    pub history: &'a [String],
}

/// 最少几个小节才算「结构完整」。
pub const MIN_SECTIONS: usize = 3;

/// 结尾互动段的标志词。
///
/// **为什么用标志词而不是「必须以问号结尾」**：实测模型的结尾互动段是
/// 「欢迎在评论区留言，一起交流、共同成长！」——以感叹号收尾。
/// 只认问号会把正常的稿子全判成结构残缺。
pub const ENDING_MARKERS: [&str; 6] = ["欢迎", "留言", "评论", "一起交流", "你怎么看", "求评论"];

/// 按换行与逗号切词表（禁用词）。
pub fn split_terms(raw: &str) -> Vec<String> {
    raw.split(['\n', '\r', ',', '，', '、', ';', '；'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 只按换行切（口头禅与固定观点是**短语**，不能按顿号切碎）。
pub fn split_lines(raw: &str) -> Vec<String> {
    raw.split(['\n', '\r'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 正文字数。
///
/// **跟中文「字数」的习惯对齐**，不是「非空白字符数」：
/// - 一个**连续的英文/数字串**算 **1** 个字（`Hello` 算 1，不是 5）；
/// - **汉字**、**中文标点**各算 1 个；
/// - **ASCII 标点与符号不算字**——Markdown 标记（`###`、`**`、`-`）
///   全是 ASCII 符号，把它们算进字数，界面上显示的字数就是虚的。
///
/// 这条数字要跟提示词里的「1200-2000 字」对齐，所以口径必须先定死。
pub fn count_words(content: &str) -> i64 {
    let mut n: i64 = 0;
    let mut in_ascii_word = false;
    for c in content.chars() {
        if c.is_whitespace() {
            in_ascii_word = false;
            continue;
        }
        if c.is_ascii_alphanumeric() {
            // **连续的英文/数字串算 1 个字**。
            if !in_ascii_word {
                n += 1;
                in_ascii_word = true;
            }
            continue;
        }
        in_ascii_word = false;
        if c.is_ascii_punctuation() {
            // Markdown 标记等，不算字。
            continue;
        }
        n += 1;
    }
    n
}

/// 从 `1200-2000 字` 里解析出 (下限, 上限)。
///
/// **解析不出来返回 (0, 0)**，由调用方当作「区间未知」处理——
/// 宁可不做字数检查，也不要用一个猜出来的区间把好稿子判成残缺。
///
/// **区间反了也返回 (0, 0)**：`(min..=max)` 是空区间时 `contains` 恒为 false，
/// 于是每一篇文章都会被判成「低于下限」。
pub fn parse_word_range(spec: &str) -> (i64, i64) {
    let nums = digit_runs(spec);
    let (min, max) = match nums.len() {
        0 => (0, 0),
        1 => (nums[0], nums[0]),
        _ => (nums[0], nums[1]),
    };
    if min > max {
        return (0, 0);
    }
    (min, max)
}

/// 取文本里所有**连续的数字**。
fn digit_runs(spec: &str) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    let mut cur = String::new();
    for ch in spec.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            out.push(cur.parse::<i64>().unwrap_or(0));
            cur.clear();
        }
    }
    if !cur.is_empty() {
        out.push(cur.parse::<i64>().unwrap_or(0));
    }
    out
}

/// 正文里命中的禁用词（去重、保持词表顺序）。
pub fn banned_hits(profile: &IpProfile, content: &str) -> Vec<String> {
    let words = split_terms(profile.banned_words.as_deref().unwrap_or(""));
    let mut hits = Vec::new();
    for w in words {
        if content.contains(&w) && !hits.contains(&w) {
            hits.push(w);
        }
    }
    hits
}

/// 小节数：正文里以 `###` 开头的行数。
pub fn section_count(content: &str) -> usize {
    content
        .lines()
        .filter(|l| l.trim_start().starts_with("###"))
        .count()
}

/// 取文本末尾最多 `n` 个字符。
///
/// **从尾部往回数，不整体 collect**：
/// 之前为了看最后 120 个字把整篇正文收成 `Vec<char>`——
/// 一篇 2000 字的文章就是几千个 `char` 的堆分配加一次全量拷贝。
fn tail_chars(content: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    match content.char_indices().rev().nth(n - 1) {
        // 从尾数第 n 个字的位置开始的那一段，就是末尾 n 个字。
        Some((i, _)) => content[i..].to_string(),
        // 不足 n 个字：整篇都是「末尾」。
        None => content.to_string(),
    }
}

/// 结尾有没有互动段。
///
/// **用户自定义了结尾模板时，模板本身就算互动段**。
///
/// 提示词里会把 `ending_tpl` 告诉模型，模型照着写结尾——
/// 那质检就该认这个结尾。只认硬编码标志词的话，
/// 用了自定义模板的用户**每一篇稿子**都会被误判成「结构不完整」。
///
/// **模板命中按整篇正文找**（不是只找末尾 120 字）：
/// 模板可能比 120 字长，也可能模型把它放在了稍微靠前一点的位置。
pub fn has_ending_interaction(content: &str, profile: &IpProfile) -> bool {
    if let Some(tpl) = profile
        .ending_tpl
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        && content.contains(tpl)
    {
        return true;
    }
    let tail = tail_chars(content, 120);
    ENDING_MARKERS.iter().any(|m| tail.contains(m))
}

/// 人设一致性：正文里命中的固定观点 / 口头禅。
pub fn persona_hits(profile: &IpProfile, content: &str) -> Vec<String> {
    let mut terms = split_lines(profile.catchphrases.as_deref().unwrap_or(""));
    terms.extend(split_lines(profile.fixed_views.as_deref().unwrap_or("")));
    let mut hits = Vec::new();
    for term in terms {
        if !term.is_empty() && content.contains(&term) && !hits.contains(&term) {
            hits.push(term);
        }
    }
    hits
}

/// 跑完质检五项：禁用词、字数区间、结构完整性、相似度、人设一致性。
///
/// **纯函数**：不碰数据库、不碰网络——同样的入参永远得到同样的报告。
/// 落库由 `domain::generate` 负责。
///
/// **报告里的文案用半角「: 」**：质检报告是「检查结果 / 问题清单」，
/// 与 `save_draft` 的错误文案同一口径；**一条笔记里不许两种冒号并存**。
pub fn check(input: &QcInput<'_>) -> QualityReport {
    let words = count_words(input.content);
    let hits = banned_hits(input.profile, input.content);
    let blocked = !hits.is_empty();
    let mut notes: Vec<String> = Vec::new();

    // 1) 禁用词
    if blocked {
        notes.push(format!("命中禁用词: {}", hits.join("、")));
    } else {
        notes.push("未命中禁用词".to_string());
    }

    // 2) 字数区间
    let (min, max) = parse_word_range(prompt::DEFAULT_WORD_RANGE);
    let words_ok = if min <= 0 || max <= 0 {
        true
    } else {
        (min..=max).contains(&words)
    };
    if min <= 0 || max <= 0 {
        // **区间未设定就说未设定**：不写「在区间 0-0 字内」这种自相矛盾的话。
        notes.push(format!("字数 {words}，字数区间未设定，未做字数检查"));
    } else if !words_ok {
        let side = if words < min { "低于下限" } else { "高于上限" };
        notes.push(format!("字数 {words} {side}，区间是 {min}-{max} 字"));
    } else {
        notes.push(format!("字数 {words}，在区间 {min}-{max} 字内"));
    }

    // 3) 结构完整性
    let sections = section_count(input.content);
    let title_ok = !input.title.trim().is_empty();
    let ending_ok = has_ending_interaction(input.content, input.profile);
    let structure_ok = title_ok && sections >= MIN_SECTIONS && ending_ok;
    if structure_ok {
        notes.push(format!("结构完整: {sections} 个小节，结尾有互动段"));
    } else {
        let mut missing: Vec<&str> = Vec::new();
        if !title_ok {
            missing.push("标题");
        }
        if sections < MIN_SECTIONS {
            missing.push("小节");
        }
        if !ending_ok {
            missing.push("结尾互动段");
        }
        notes.push(format!("结构不完整: 缺少{}", missing.join("、")));
    }

    // 4) 与历史文章的相似度
    let sim_score = similarity::max_similarity(input.content, input.history);
    match sim_score {
        None => notes.push("没有可比的历史文章，未做相似度检查".to_string()),
        Some(s) if s >= similarity::SIMILARITY_THRESHOLD => {
            notes.push(format!("与历史文章相似度 {:.0}%，偏高", s * 100.0));
        }
        Some(s) => notes.push(format!("与历史文章相似度 {:.0}%", s * 100.0)),
    }

    // 5) 人设一致性
    let has_persona_terms = !split_lines(input.profile.catchphrases.as_deref().unwrap_or("")).is_empty()
        || !split_lines(input.profile.fixed_views.as_deref().unwrap_or("")).is_empty();
    let hits_of_persona = persona_hits(input.profile, input.content);
    let persona_ok = if !has_persona_terms {
        notes.push("人设未设置固定观点与口头禅，未做人设一致性检查".to_string());
        true
    } else if hits_of_persona.is_empty() {
        notes.push("正文未命中人设的固定观点或口头禅".to_string());
        false
    } else {
        notes.push(format!("人设一致性命中: {}", hits_of_persona.join("、")));
        true
    };

    QualityReport {
        words,
        words_ok,
        blocked,
        banned_hits: hits,
        structure_ok,
        sim_score,
        persona_ok,
        notes,
    }
}

/// 禁用词拦截的**错误文案**（`save_draft` 用）。
///
/// **半角「: 」**：这是错误文案，与后端所有错误文案同一口径。
pub fn blocked_message(hits: &[String]) -> String {
    format!("正文包含禁用词: {}", hits.join("、"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::IpProfile;

    fn profile() -> IpProfile {
        IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            catchphrases: Some("一起交流".into()),
            fixed_views: Some("小步快跑".into()),
            banned_words: Some("最好\n第一".into()),
            ..Default::default()
        }
    }

    fn good_content() -> String {
        let mut s = String::new();
        s.push_str("小步快跑，才是稳稳的进步。\n");
        s.push_str("### 一、先想清楚问题\n");
        s.push_str("### 二、再动手实现\n");
        s.push_str("### 三、回头复盘\n");
        s.push_str("欢迎在评论区留言，一起交流、共同成长！\n");
        s
    }

    fn input<'a>(p: &'a IpProfile, content: &'a str, history: &'a [String]) -> QcInput<'a> {
        QcInput {
            profile: p,
            title: "标题",
            content,
            history,
        }
    }

    #[test]
    fn word_range_is_parsed_from_the_prompt_spec() {
        assert_eq!(parse_word_range("1200-2000 字"), (1200, 2000));
        assert_eq!(parse_word_range("800 字"), (800, 800));
        assert_eq!(parse_word_range("没有数字"), (0, 0));
        // **区间反了当作「未设定」**：空区间会让 contains 恒为 false，
        // 于是每一篇文章都被判成「低于下限」。
        assert_eq!(parse_word_range("2000-1200 字"), (0, 0));
    }

    /// **提示词里的字数区间必须可解析**。
    ///
    /// `DEFAULT_WORD_RANGE` 被改坏（比如写成 `"1200~2000"`）时，
    /// 质检第 2 项会静默地变成「区间未设定」——不报错，只是不再检查字数。
    #[test]
    fn the_default_word_range_is_parseable() {
        assert_eq!(
            parse_word_range(prompt::DEFAULT_WORD_RANGE),
            (1200, 2000),
            "提示词里的字数区间必须能解析出上下限"
        );
    }

    /// **字数口径**：汉字与中文标点各算 1，连续英文/数字串算 1，
    /// ASCII 标点与符号（Markdown 标记）不算。
    #[test]
    fn words_count_text_and_not_markdown_marks() {
        assert_eq!(count_words("一 二\n三\t四"), 4, "空白不算字");
        assert_eq!(
            count_words("### 一、开始"),
            4,
            "Markdown 标记不算字，实际: {}",
            count_words("### 一、开始")
        );
        assert_eq!(count_words("**加粗**"), 2, "强调标记不算字");
        assert_eq!(count_words("Hello 世界"), 3, "英文串算 1 个字");
    }

    #[test]
    fn a_clean_article_passes_every_check() {
        let p = profile();
        let c = good_content();
        let r = check(&input(&p, &c, &[]));
        assert!(!r.blocked, "不该命中禁用词");
        assert!(r.structure_ok, "结构应完整，实际: {:?}", r.notes);
        assert!(r.persona_ok, "应命中人设口头禅");
        assert_eq!(r.sim_score, None, "没有历史文章时是「没比过」");
    }

    /// 禁用词命中 → `blocked = true`。
    #[test]
    fn a_banned_word_blocks_the_article() {
        let p = profile();
        let c = format!("{}这里写了最好两个字", good_content());
        let r = check(&input(&p, &c, &[]));
        assert!(r.blocked, "应命中禁用词");
        assert_eq!(r.banned_hits, vec!["最好".to_string()]);
        assert!(
            r.notes.iter().any(|n| n.contains("命中禁用词")),
            "提示里要说清命中了什么，实际: {:?}",
            r.notes
        );
    }

    /// 禁用词表里的多个词命中时，**全部**报出来（用户要一次改干净）。
    #[test]
    fn every_hit_banned_word_is_reported() {
        let p = profile();
        let c = format!("{}最好第一", good_content());
        let r = check(&input(&p, &c, &[]));
        assert_eq!(r.banned_hits, vec!["最好".to_string(), "第一".to_string()]);
    }

    /// 结构残缺要**说清缺什么**，不能只说「结构不完整」。
    #[test]
    fn structure_report_names_the_missing_parts() {
        let p = profile();
        let c = "小步快跑\n### 一、只有一个小节\n";
        let r = check(&input(&p, c, &[]));
        assert!(!r.structure_ok);
        let note = r.notes.iter().find(|n| n.contains("结构不完整")).expect("应有结构提示");
        assert!(note.contains("小节"), "应指出缺小节，实际: {note}");
        assert!(note.contains("结尾互动段"), "应指出缺结尾互动段，实际: {note}");
    }

    /// 结尾以**感叹号**收尾的互动段要被认出来。
    ///
    /// 这是实测踩过的坑：只认问号会把正常稿子全判成结构残缺。
    #[test]
    fn ending_with_an_exclamation_mark_still_counts_as_interaction() {
        let p = profile();
        let mut c = good_content();
        c.push_str("欢迎在评论区留言，一起交流、共同成长！");
        let r = check(&input(&p, &c, &[]));
        assert!(r.structure_ok, "感叹号结尾的互动段应被认出来，实际: {:?}", r.notes);
    }

    /// **自定义结尾模板也算结尾互动段**。
    ///
    /// 用户在创作台填了「结尾模板」，提示词会把模板告诉模型，模型照着写结尾——
    /// 质检却只认 6 个硬编码标志词，于是**每一篇稿子**都被判成「结构不完整」。
    ///
    /// 模板**前后带空格**也要认：模板先 `trim` 过再比。
    #[test]
    fn a_custom_ending_template_counts_as_the_ending_interaction() {
        let mut p = profile();
        p.ending_tpl = Some("  说说你的看法  ".into());
        let c = "小步快跑\n### 一、先想清楚问题\n### 二、再动手实现\n### 三、回头复盘\n说说你的看法\n";
        let r = check(&input(&p, c, &[]));
        assert!(
            r.structure_ok,
            "自定义模板应算结尾互动段，实际: {:?}",
            r.notes
        );
    }

    /// **自定义模板没出现在正文里** → 仍按硬编码标志词判。
    ///
    /// 模板命中是「多认一条路」，不是「顶替标志词」：
    /// 模型没照模板写时，标志词那条路还得留着。
    #[test]
    fn a_missing_custom_ending_template_falls_back_to_the_markers() {
        let mut p = profile();
        p.ending_tpl = Some("说说你的看法".into());
        let c = "小步快跑\n### 一、只有一个小节\n";
        let r = check(&input(&p, c, &[]));
        assert!(!r.structure_ok, "正文里没有模板时应判结构不完整");
        let note = r
            .notes
            .iter()
            .find(|n| n.contains("结构不完整"))
            .expect("应有结构提示");
        assert!(note.contains("结尾互动段"), "应指出缺结尾互动段，实际: {note}");
    }

    /// **空白模板等同没设**。
    ///
    /// `ending_tpl` 是 `Some("")` 或全是空白时，不该拿它当模板去正文里找。
    #[test]
    fn a_blank_ending_template_is_treated_as_unset() {
        for tpl in ["", "   ", "\n\t"] {
            let mut p = profile();
            p.ending_tpl = Some(tpl.into());
            let c = "小步快跑\n### 一、换个说法\n### 二、再换个说法\n### 三、还是换个说法\n说说你的看法\n";
            let r = check(&input(&p, c, &[]));
            assert!(
                !r.structure_ok,
                "空白模板应等同没设，实际: {:?}",
                r.notes
            );
            let note = r
                .notes
                .iter()
                .find(|n| n.contains("结构不完整"))
                .expect("应有结构提示");
            assert!(note.contains("结尾互动段"), "应指出缺结尾互动段，实际: {note}");
        }
    }

    /// **取末尾 n 个字符**的三种边界都要钉住。
    ///
    /// 不足 n 个字返回整篇、正好 n 个字返回全部、超过 n 个字只返回最后 n 个。
    #[test]
    fn tail_chars_takes_the_last_n_characters() {
        assert_eq!(tail_chars("一二三", 5), "一二三", "不足 n 个字应返回整篇");
        assert_eq!(tail_chars("一二三", 3), "一二三", "正好 n 个字应返回全部");
        assert_eq!(tail_chars("一二三四五", 3), "三四五", "超过 n 个字只取末尾");
        assert_eq!(tail_chars("中文abc", 4), "文abc", "多字节字符不能切坏");
        assert_eq!(tail_chars("", 3), "", "空串返回空串");
    }

    /// 与历史文章高度雷同时要报出来，且 `sim_score` 要有值。
    #[test]
    fn a_near_duplicate_is_flagged() {
        let p = profile();
        let c = good_content();
        let history = [c.clone()];
        let r = check(&input(&p, &c, &history));
        let s = r.sim_score.expect("有历史文章就该有相似度");
        assert!(s > 0.9, "应判定为高度雷同，实际: {s}");
        assert!(
            r.notes.iter().any(|n| n.contains("偏高")),
            "应提示相似度偏高，实际: {:?}",
            r.notes
        );
    }

    /// 人设的固定观点一个都没命中 → 人设一致性不通过。
    #[test]
    fn missing_every_persona_marker_fails_the_persona_check() {
        let p = profile();
        let c = "### 一、换个说法\n### 二、再换个说法\n### 三、还是换个说法\n欢迎留言交流\n";
        let r = check(&input(&p, c, &[]));
        assert!(!r.persona_ok, "没命中人设标记应不通过");
    }

    /// 人设什么都没设 → **不做检查**（判过），而不是判不过。
    #[test]
    fn no_persona_markers_means_no_persona_check() {
        let mut p = profile();
        p.catchphrases = None;
        p.fixed_views = None;
        let c = good_content();
        let r = check(&input(&p, &c, &[]));
        assert!(r.persona_ok, "没设标记时不该判不过");
        assert!(
            r.notes.iter().any(|n| n.contains("未做人设一致性检查")),
            "应说明没做这项检查，实际: {:?}",
            r.notes
        );
    }

    /// 拦截文案用**半角冒号**，与后端所有错误文案同口径。
    #[test]
    fn blocked_message_uses_a_half_width_colon() {
        let msg = blocked_message(&["最".to_string()]);
        assert_eq!(msg, "正文包含禁用词: 最");
        assert!(!msg.contains("："), "不该用全角冒号，实际: {msg}");
    }

    /// 一条笔记里不许两种冒号并存。
    #[test]
    fn no_note_mixes_half_width_and_full_width_colons() {
        let p = profile();
        let c = format!("{}最好第一", good_content());
        let r = check(&input(&p, &c, &[]));
        for n in &r.notes {
            assert!(!n.contains("："), "笔记里不该出现全角冒号，实际: {n}");
        }
    }
}
```

`src-tauri/src/domain/mod.rs` 改成：

```rust
pub mod classify;
pub mod collector;
pub mod fingerprint;
pub mod ip_profile;
pub mod material;
pub mod prompt;
pub mod qc;
pub mod score;
pub mod similarity;
pub mod source_config;
pub mod task_run;
```

- [ ] **Step 2: 运行测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml --lib qc:: -j 1
```

Expected: PASS（12 条）。

- [ ] **Step 3: 提交**

```bash
git add src-tauri/src/domain/qc.rs src-tauri/src/domain/mod.rs
git commit -m "feat(domain): 质检五项与禁用词拦截文案"
```

---

## Task 4：文章表读写

**Files:**
- Create: `src-tauri/src/domain/article.rs`
- Modify: `src-tauri/src/domain/mod.rs`

- [ ] **Step 1: 创建文件**

创建 `src-tauri/src/domain/article.rs`：

```rust
use crate::infra::db::{brief_db_error, DbConn};
use crate::models::Article;
use rusqlite::params;

const COLUMNS: &str = "id, ip_id, material_id, prompt_id, title, content_md, variants, \
                       status, quality_note, content_words, sim_score, created_at, updated_at";

/// 列表默认条数。
pub const DEFAULT_LIMIT: i64 = 100;

/// 列表条数上限。
pub const MAX_LIMIT: i64 = 1000;

/// 把传入的 limit 夹到 `[1, MAX_LIMIT]`；`None` 用默认条数。
fn effective_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// 写入一篇文章，返回**落库后**的那份。
///
/// **`sim_score` 必须显式列出**：该列的默认值是 `0`，省略它会存成 `0.0`——
/// 读回来就成了「比过且相似度为 0」，与「没比过」混为一谈。
/// 护栏见 `insert_writes_sim_score_explicitly`。
///
/// **不列 `created_at` / `updated_at`**：两列由数据库默认值填充，
/// 显式写空串会覆盖掉 `datetime('now','localtime')`。
pub fn insert(conn: &DbConn, a: &Article) -> Result<Article, String> {
    if a.title.trim().is_empty() {
        return Err("文章标题不能为空".to_string());
    }
    conn.execute(
        "INSERT INTO article (ip_id, material_id, prompt_id, title, content_md, variants,
                              status, quality_note, content_words, sim_score)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            a.ip_id,
            a.material_id,
            a.prompt_id,
            a.title.trim(),
            a.content_md,
            a.variants,
            a.status,
            a.quality_note,
            a.content_words,
            a.sim_score,
        ],
    )
    .map_err(|e| format!("写入文章失败: {}", brief_db_error(&e)))?;
    let id = conn.last_insert_rowid();
    get(conn, id)
}

/// 读一篇文章。
pub fn get(conn: &DbConn, id: i64) -> Result<Article, String> {
    let sql = format!("SELECT {COLUMNS} FROM article WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备文章查询失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_article)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "文章不存在".to_string(),
            other => format!("读取文章失败: {}", brief_db_error(&other)),
        })?;
    Ok(row)
}

/// 列出某人设的文章。
///
/// `status` 为 `None` 表示不限状态。排序：id 降序（新的在前）。
pub fn list(
    conn: &DbConn,
    ip_id: i64,
    status: Option<&str>,
    limit: Option<i64>,
) -> Result<Vec<Article>, String> {
    let limit = effective_limit(limit);
    let sql = format!(
        "SELECT {COLUMNS} FROM article \
         WHERE ip_id = ?1 AND (?2 IS NULL OR status = ?2) \
         ORDER BY id DESC LIMIT ?3"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备文章列表查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![ip_id, status, limit], row_to_article)
        .map_err(|e| format!("查询文章列表失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取文章出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 更新一篇草稿的标题、正文与质检报告。
///
/// **`updated_at` 必须显式写**：它是「最后修改时间」，
/// 省掉它的话文章改了也看不出改过。
///
/// **不碰 `status`**：升 `approved` 是 S5 的事，草稿保存不该顺手改状态。
///
/// **`sim_score` 与 `quality_note` 一起写**：相似度有**两份**数据——
/// `sim_score` 列与 `quality_note` 里那份质检报告 JSON。
/// 两份**必须同源、同一次计算**：只写 JSON 不写列，
/// 界面读 JSON 显示「最高 25%」、而将来查重/排行读列拿到 80%，
/// 同一篇文章两套口径。
/// `None` 写 NULL（「没比过」，与 `Article.sim_score` 的 `Option` 语义一致；
/// 该列 `sim_score REAL DEFAULT 0` 允许 NULL）。
pub fn update_draft(
    conn: &DbConn,
    id: i64,
    title: &str,
    content_md: &str,
    content_words: i64,
    quality_note: Option<&str>,
    sim_score: Option<f64>,
) -> Result<Article, String> {
    if title.trim().is_empty() {
        return Err("文章标题不能为空".to_string());
    }
    let n = conn
        .execute(
            "UPDATE article SET title = ?2, content_md = ?3, content_words = ?4,
             quality_note = ?5, sim_score = ?6, updated_at = datetime('now','localtime')
             WHERE id = ?1",
            params![id, title.trim(), content_md, content_words, quality_note, sim_score],
        )
        .map_err(|e| format!("更新文章失败: {}", brief_db_error(&e)))?;
    if n == 0 {
        return Err("文章不存在，可能已被删除".to_string());
    }
    get(conn, id)
}

/// 取某人设最近若干篇文章的正文（用来比相似度）。
///
/// **排除 `exclude_id`**：局部重写时正在改的这一篇不该跟它自己比。
pub fn history_contents(
    conn: &DbConn,
    ip_id: i64,
    exclude_id: i64,
    limit: i64,
) -> Result<Vec<String>, String> {
    let limit = effective_limit(Some(limit));
    let sql = "SELECT content_md FROM article WHERE ip_id = ?1 AND id <> ?2 \
               ORDER BY id DESC LIMIT ?3";
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("准备历史正文查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![ip_id, exclude_id, limit], |r| r.get::<_, String>(0))
        .map_err(|e| format!("查询历史正文失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取历史正文出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 行 → 实体（按列名取值）。
fn row_to_article(row: &rusqlite::Row<'_>) -> rusqlite::Result<Article> {
    Ok(Article {
        id: row.get("id")?,
        ip_id: row.get("ip_id")?,
        material_id: row.get("material_id")?,
        prompt_id: row.get("prompt_id")?,
        title: row.get("title")?,
        content_md: row.get("content_md")?,
        variants: row.get("variants")?,
        status: row.get("status")?,
        quality_note: row.get("quality_note")?,
        content_words: row.get("content_words")?,
        // `sim_score` 列可空，而模型里是 `Option<f64>`：NULL 正好是「没比过」。
        sim_score: row.get("sim_score")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::db::{conn, DbPool};

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 建一个人设，返回它的 id。
    fn seed_ip(conn: &DbConn) -> i64 {
        conn.execute(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设')",
            [],
        )
        .expect("插入人设");
        conn.last_insert_rowid()
    }

    fn draft(ip_id: i64, title: &str) -> Article {
        Article {
            ip_id,
            title: title.to_string(),
            content_md: "正文".to_string(),
            content_words: 2,
            ..Default::default()
        }
    }

    /// **`sim_score` 必须被显式写进 SQL**。
    ///
    /// 该列的默认值是 `0`：省略它会存成 `0.0`，读回来就成了
    /// 「比过且相似度为 0」，与「没比过」混为一谈——
    /// 而且**没有任何测试会红**（这是 S2 在 `material.hot_score` 上踩过的坑）。
    #[test]
    fn insert_writes_sim_score_explicitly() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);

        let a = draft(ip_id, "标题");
        assert!(a.sim_score.is_none(), "前提：这条没比过");
        let stored = insert(&conn, &a).expect("写入");
        assert_eq!(stored.sim_score, None, "读回来应是「没比过」");

        // 直接查库确认存的是 NULL 而不是 0.0。
        let raw: Option<f64> = conn
            .query_row("SELECT sim_score FROM article WHERE id = ?1", params![stored.id], |r| {
                r.get(0)
            })
            .expect("读库");
        assert!(raw.is_none(), "库里必须存成 NULL，实际: {raw:?}");
    }

    /// 「没比过」与「比过且相似度为 0」在库里必须分得开。
    #[test]
    fn unscored_and_zero_similarity_are_different_in_the_database() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);

        let none = insert(&conn, &draft(ip_id, "没比过")).expect("写入");
        let zero = insert(
            &conn,
            &Article {
                sim_score: Some(0.0),
                ..draft(ip_id, "比过")
            },
        )
        .expect("写入");

        assert_eq!(none.sim_score, None);
        assert_eq!(zero.sim_score, Some(0.0));
        let raw: Option<f64> = conn
            .query_row(
                "SELECT sim_score FROM article WHERE title = '没比过'",
                [],
                |r| r.get(0),
            )
            .expect("读库");
        assert!(raw.is_none(), "没比过必须是 NULL，实际: {raw:?}");
    }

    /// `article.sim_score` 的列默认值是 `0`——省略该列的 INSERT 会存成 `0.0`。
    ///
    /// 「没比过」与「比过且相似度为 0」在业务上完全不同，
    /// 所以 `domain::article::insert` 必须**显式列出**该列。
    /// 这条护栏钉的是**列的默认值**：将来有人给 `001_init.sql` 加迁移改了默认值，
    /// 这里会红。
    ///
    /// **它住在 domain 层**：硬约束是「SQL 只出现在 `domain/<实体>.rs`」，
    /// 测试里也不许直接写 SQL。
    #[test]
    fn article_sim_score_column_defaults_to_zero() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        conn.execute(
            "INSERT INTO article (ip_id, title, content_md) VALUES (?1, 't', 'c')",
            params![ip_id],
        )
        .expect("省略 sim_score 插入");
        let id = conn.last_insert_rowid();
        let raw: Option<f64> = conn
            .query_row("SELECT sim_score FROM article WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .expect("读回 sim_score");
        assert_eq!(
            raw,
            Some(0.0),
            "sim_score 的列默认值是 0——这正是「省略该列会静默变成 0 分」的陷阱来源"
        );
    }

    #[test]
    fn insert_rejects_an_empty_title() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let err = insert(&conn, &draft(ip_id, "   ")).expect_err("空标题应被拒绝");
        assert!(err.contains("标题"), "实际: {err}");
    }

    #[test]
    fn update_draft_keeps_the_status_and_bumps_updated_at() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let a = insert(&conn, &draft(ip_id, "标题")).expect("写入");

        // **先把修改时间钉成一个旧值**：INSERT 时这两列由数据库默认值填，
        // 直接断言 `updated_at.is_some()` 证明不了 UPDATE 真的 bump 了它——
        // 把 UPDATE 里那一列整列删掉，断言照样会绿。
        conn.execute(
            "UPDATE article SET updated_at = '2000-01-01 00:00:00' WHERE id = ?1",
            params![a.id],
        )
        .expect("钉住修改时间");

        let updated = update_draft(&conn, a.id, "新标题", "新正文", 3, Some("{}"), None)
            .expect("更新");
        assert_eq!(updated.title, "新标题");
        assert_eq!(updated.content_md, "新正文");
        assert_eq!(updated.status, "draft", "保存草稿不该改状态");
        assert_ne!(
            updated.updated_at.as_deref(),
            Some("2000-01-01 00:00:00"),
            "更新后修改时间应被刷新"
        );
        assert!(updated.updated_at.is_some(), "更新后应有修改时间");
    }

    #[test]
    fn update_draft_of_a_missing_article_fails() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let err = update_draft(&conn, 999, "t", "c", 1, None, None).expect_err("不存在的文章应报错");
        assert!(err.contains("不存在"), "实际: {err}");
    }

    /// **`update_draft` 写进去的 `sim_score` 必须能读回来**。
    ///
    /// 相似度有**两份**：列 `sim_score` 与质检报告 JSON 里的那个。
    /// 以前 `update_draft` 只写 JSON 不写列——
    /// 用户改稿保存后，后端重算的分数在 JSON 里，
    /// 列里还留着生成时那一份（或者干脆是 NULL），
    /// 界面与将来的排行各说各话。
    #[test]
    fn update_draft_writes_the_similarity_score_into_the_column() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let a = insert(&conn, &draft(ip_id, "标题")).expect("写入");

        let updated = update_draft(&conn, a.id, "标题", "正文", 2, Some("{}"), Some(0.42))
            .expect("更新");
        assert_eq!(updated.sim_score, Some(0.42), "相似度应写进列并能读回来");

        // 直接查库确认列里就是那个值。
        let raw: Option<f64> = conn
            .query_row("SELECT sim_score FROM article WHERE id = ?1", params![a.id], |r| {
                r.get(0)
            })
            .expect("读库");
        assert_eq!(raw, Some(0.42), "库里应存着 0.42，实际: {raw:?}");
    }

    /// **「没比过」与「打了 0 分」要分得开**。
    ///
    /// `None` 要写成 **NULL**，不能变成 `0.0`——
    /// `0.0` 的意思是「比过，且完全不相似」。
    #[test]
    fn update_draft_keeps_none_as_null_not_zero() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let a = insert(&conn, &draft(ip_id, "标题")).expect("写入");

        let updated = update_draft(&conn, a.id, "标题", "正文", 2, Some("{}"), None)
            .expect("更新");
        assert_eq!(updated.sim_score, None, "没比过应读回 None");

        let raw: Option<f64> = conn
            .query_row("SELECT sim_score FROM article WHERE id = ?1", params![a.id], |r| {
                r.get(0)
            })
            .expect("读库");
        assert!(raw.is_none(), "库里必须存成 NULL，实际: {raw:?}");
    }

    #[test]
    fn list_filters_by_status() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        insert(&conn, &draft(ip_id, "甲")).expect("写入");
        let b = insert(&conn, &draft(ip_id, "乙")).expect("写入");
        conn.execute(
            "UPDATE article SET status = 'archived' WHERE id = ?1",
            params![b.id],
        )
        .expect("改状态");

        let drafts = list(&conn, ip_id, Some("draft"), None).expect("列出");
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].title, "甲");
        let all = list(&conn, ip_id, None, None).expect("列出");
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn list_clamps_limit() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        insert(&conn, &draft(ip_id, "甲")).expect("写入");
        insert(&conn, &draft(ip_id, "乙")).expect("写入");
        assert_eq!(list(&conn, ip_id, None, Some(0)).expect("列出").len(), 1);
        assert_eq!(list(&conn, ip_id, None, Some(9999)).expect("列出").len(), 2);
    }

    /// **`effective_limit` 的夹取逻辑要直接测**。
    ///
    /// `list_clamps_limit` 靠「返回了几行」间接判断，造 2 行数据时
    /// 「夹到 1000」和「完全不夹」都满足 `len == 2`——上限根本测不出来。
    /// `domain::material.rs` 当初把这个函数抽成纯函数，正是为了这个。
    #[test]
    fn effective_limit_clamps_into_the_allowed_range() {
        assert_eq!(effective_limit(None), DEFAULT_LIMIT, "没给就用默认条数");
        assert_eq!(effective_limit(Some(0)), 1, "0 要夹到下限 1");
        assert_eq!(effective_limit(Some(-5)), 1, "负数要夹到下限 1");
        assert_eq!(effective_limit(Some(50)), 50, "区间内原样");
        assert_eq!(effective_limit(Some(MAX_LIMIT)), MAX_LIMIT);
        assert_eq!(effective_limit(Some(9999)), MAX_LIMIT, "超上限要夹到上限");
    }

    /// 写入前标题会被裁掉首尾空白，读回来是裁过的。
    #[test]
    fn insert_trims_the_title() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let stored = insert(&conn, &draft(ip_id, "  甲  ")).expect("写入");
        assert_eq!(stored.title, "甲", "标题应被裁掉首尾空白");
    }

    /// 历史正文要**排除自己**——局部重写时正在改的这一篇不该跟它自己比。
    #[test]
    fn history_contents_excludes_the_article_being_edited() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let a = insert(&conn, &draft(ip_id, "甲")).expect("写入");
        let b = insert(&conn, &draft(ip_id, "乙")).expect("写入");

        let hist = history_contents(&conn, ip_id, a.id, 10).expect("取历史");
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0], "正文");
        let _ = b;
    }
}
```

`src-tauri/src/domain/mod.rs` 改成：

```rust
pub mod article;
pub mod classify;
pub mod collector;
pub mod fingerprint;
pub mod ip_profile;
pub mod material;
pub mod prompt;
pub mod qc;
pub mod score;
pub mod similarity;
pub mod source_config;
pub mod task_run;
```

- [ ] **Step 2: 运行测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml --lib domain::article:: -j 1
```

Expected: PASS（8 条）。

- [ ] **Step 3: 提交**

```bash
git add src-tauri/src/domain/article.rs src-tauri/src/domain/mod.rs
git commit -m "feat(domain): 文章表读写与相似度显式落库"
```

---
## Task 5：模型客户端——OpenAI 兼容的 SSE 流式调用

**Files:**
- Create: `src-tauri/src/infra/llm.rs`
- Modify: `src-tauri/src/infra/mod.rs`

- [ ] **Step 1: 创建文件**

创建 `src-tauri/src/infra/llm.rs`：

```rust
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::infra::http::{brief_http_error, USER_AGENT};

/// 连接超时（比整体超时短，避免连不上时干等）。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// 一次生成请求。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LlmRequest {
    /// 系统段。
    pub system: String,
    /// 用户段：四段提示词拼成的完整提示词。
    pub user: String,
    /// 模型名。
    pub model: String,
    /// 采样温度。
    pub temperature: f64,
    /// 单次生成的最大 token 数（成本闸门的第一道）。
    pub max_tokens: i64,
}

/// 增量回调：每收到一块正文就被调一次。
///
/// **用 `Arc` 而不是裸闭包引用**：回调要跨 `await` 存活，
/// 而 `Send + Sync` 的要求也让 `Arc<dyn Fn(&str) + Send + Sync>` 最省事。
pub type ChunkSink = Arc<dyn Fn(&str) + Send + Sync>;

/// 文本生成器。
///
/// **做成 trait 而不是直接调 HTTP**：领域层与命令层要能在单测里塞一个
/// 假的生成器（不联网、不依赖真实模型），整条链路照样跑通。
///
/// **不用 `async_trait`**：那要加一个依赖。返回 `Pin<Box<dyn Future>>`
/// 就能保持 dyn-safe，且不引入新依赖。
pub trait TextGenerator: Send + Sync {
    /// 生成正文。`on_chunk` 每收到一块正文就被调一次（用于流式展示）。
    fn generate(
        &self,
        req: LlmRequest,
        on_chunk: ChunkSink,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>>;
}

/// OpenAI 兼容端点的流式客户端。
///
/// **只支持 `/v1/chat/completions` 这一种形态**：本项目用的是本地
/// Ollama 的 OpenAI 兼容层，别的形态（SSE 的 `event:` 行、
/// 非流式的 `choices[0].message`）一律不认——认了也用不上。
pub struct OpenAiCompatClient {
    /// 基地址，形如 `http://192.168.18.14:11434/v1`。
    base_url: String,
    /// API Key。**`None` 表示不带头**（本地模型通常不需要）。
    api_key: Option<String>,
    /// HTTP 客户端。
    client: reqwest::Client,
}

impl OpenAiCompatClient {
    /// 建一个客户端。
    ///
    /// `timeout_secs` 是**整篇生成**的超时，不是单次请求的超时：
    /// 一篇 1200-2000 字的长文实测要 125 秒，默认给 300 秒（约 2.4 倍余量）。
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        timeout_secs: u64,
    ) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(timeout_secs))
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(|e| {
                // 英文原文只进日志，不进用户可见文案。
                tracing::debug!(error = %e, "创建模型客户端失败");
                "创建模型客户端失败: 无法初始化网络组件".to_string()
            })?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            client,
        })
    }

    /// 拼请求体。
    ///
    /// `suppress_reasoning` 为真时带 `"reasoning_effort": "none"`——
    /// 这是**唯一实测有效**的关推理开关：`think: false` 与
    /// `reasoning_format: "none"` 都被服务端**静默忽略**
    /// （实测见计划开头「开工前必须知道的十条」第 1 条）。
    pub fn request_body(&self, req: &LlmRequest, suppress_reasoning: bool) -> serde_json::Value {
        let mut body = serde_json::json!({
            "model": req.model,
            "messages": [
                {"role": "system", "content": req.system},
                {"role": "user", "content": req.user},
            ],
            "temperature": req.temperature,
            "max_tokens": req.max_tokens,
            "stream": true,
        });
        if suppress_reasoning {
            body["reasoning_effort"] = serde_json::json!("none");
        }
        body
    }

    /// 发一次请求。**不检查状态码**——状态码由调用方判断。
    async fn post(&self, body: &serde_json::Value) -> Result<reqwest::Response, String> {
        let mut req = self
            .client
            .post(format!("{}/chat/completions", self.base_url))
            .json(body);
        if let Some(key) = &self.api_key {
            let key = key.trim();
            if !key.is_empty() {
                req = req.bearer_auth(key);
            }
        }
        req.send().await.map_err(|e| brief_http_error(&e))
    }

    /// 发起一次流式生成，返回**拼好的完整正文**。
    ///
    /// **每收到一块正文就调一次 `on_chunk`**——创作台靠它边生成边显示。
    pub async fn stream(&self, req: &LlmRequest, on_chunk: ChunkSink) -> Result<String, String> {
        let body = self.request_body(req, true);
        let first = self.post(&body).await?;
        let resp = if first.status().as_u16() == 400 {
            // **服务端不认 `reasoning_effort` 这个字段**：去掉它再试一次。
            // 不重试的话整个生成直接失败，而用户什么都没配错——
            // 换一家 OpenAI 兼容服务就彻底用不了。
            //
            // **注意代价**：去掉之后推理会回来（实测慢 23 倍），
            // 所以这里必须留一条日志，别让它变成「悄悄变慢」。
            tracing::warn!("模型服务不接受 reasoning_effort，去掉后重试一次");
            let body = self.request_body(req, false);
            self.post(&body).await?
        } else {
            first
        };

        let status = resp.status();
        if !status.is_success() {
            // 原始响应体**只进日志**：它是服务端自己的英文报错，
            // 漏给用户既看不懂也不是我们的问题。
            let detail = resp.text().await.unwrap_or_default();
            tracing::warn!(status = status.as_u16(), body = %detail, "模型服务返回错误");
            return Err(format!("模型服务返回状态码 {}", status.as_u16()));
        }

        let mut resp = resp;
        let mut text = String::new();
        // **按字节累积，不按字符累积**：一个汉字是 3 个 UTF-8 字节，
        // 被分片边界切成两半时，半个汉字单独解码会变成 U+FFFD 这个替换字符，
        // 而那个替换字符会永久留在正文里。
        //
        // UTF-8 的多字节序列里不会出现 `0x0A`，所以按 `b'\n'` 切出来的
        // 每一行一定落在字符边界上——切完再解码就是安全的。
        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| brief_http_error(&e))? {
            buf.extend_from_slice(&chunk);
            // **按行切**：SSE 的事件以换行分隔，一行可能同时带来半块正文。
            while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buf.drain(..pos + 1).collect();
                let line = String::from_utf8_lossy(&line);
                if handle_sse_line(&line, &mut text, &on_chunk) {
                    return Ok(text);
                }
            }
        }
        // 最后一行可能没有换行符（服务端直接断流）。
        if !buf.is_empty() {
            let line = String::from_utf8_lossy(&buf);
            if !line.trim().is_empty() {
                handle_sse_line(&line, &mut text, &on_chunk);
            }
        }
        Ok(text)
    }
}

impl TextGenerator for OpenAiCompatClient {
    fn generate(
        &self,
        req: LlmRequest,
        on_chunk: ChunkSink,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
        Box::pin(async move { self.stream(&req, on_chunk).await })
    }
}

/// 处理一行 SSE 数据。
///
/// 返回 `true` 表示流已结束（收到 `[DONE]`）。
///
/// **只取 `delta.content`**：`delta.reasoning` 是推理增量，
/// **一个字都不许进正文**，也不许显示给用户
/// （见「提示词铁律 #4」，实测见计划开头第 2 条）。
///
/// **一行解析不了就跳过这一行**，不该中断整条流：
/// 服务端偶尔会发心跳行、注释行、非 JSON 的事件行。
pub fn handle_sse_line(line: &str, text: &mut String, on_chunk: &ChunkSink) -> bool {
    let line = line.trim();
    if line.is_empty() || line.starts_with(':') {
        return false;
    }
    let Some(payload) = line.strip_prefix("data:") else {
        // 不是 `data:` 行（事件名、注释等）——不认，跳过。
        return false;
    };
    let payload = payload.trim();
    if payload == "[DONE]" {
        return true;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
        tracing::debug!(payload, "跳过无法解析的 SSE 分片");
        return false;
    };
    let Some(choices) = value.get("choices").and_then(|c| c.as_array()) else {
        return false;
    };
    for choice in choices {
        let Some(delta) = choice.get("delta") else {
            continue;
        };
        // **只读 `content`**。`delta.reasoning`（推理增量）在这里被**完全忽略**——
        // 读了它就等于把推理混进正文。
        let Some(content) = delta.get("content").and_then(|c| c.as_str()) else {
            continue;
        };
        if content.is_empty() {
            continue;
        }
        text.push_str(content);
        on_chunk(content);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    fn request() -> LlmRequest {
        LlmRequest {
            system: "系统段".into(),
            user: "用户段".into(),
            model: "qwen3:14b".into(),
            temperature: 0.7,
            max_tokens: 4096,
        }
    }

    fn client() -> OpenAiCompatClient {
        OpenAiCompatClient::new("http://127.0.0.1:1/v1", None, 5).expect("建客户端")
    }

    /// 收增量回调的收集器。
    fn sink() -> (Arc<Mutex<Vec<String>>>, ChunkSink) {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let s = seen.clone();
        let cb: ChunkSink = Arc::new(move |part: &str| {
            s.lock().expect("锁增量").push(part.to_string());
        });
        (seen, cb)
    }

    /// 关推理的开关必须是 `reasoning_effort: "none"`。
    #[test]
    fn the_request_body_carries_reasoning_effort_none() {
        let body = client().request_body(&request(), true);
        assert_eq!(body["reasoning_effort"], serde_json::json!("none"));
    }

    /// **`think` 字段不许出现**。
    ///
    /// 实测 `think: false` 被服务端**静默忽略**（推理字数不降、耗时不变）。
    /// 谁「顺手」把 `think` 加回来，谁就把生成速度打回 1/23。
    /// 这条断言把那个开关钉死在 `reasoning_effort` 上。
    #[test]
    fn the_request_body_never_carries_a_think_field() {
        let body = client().request_body(&request(), true);
        assert!(
            body.get("think").is_none(),
            "think 字段实测无效，不许出现在请求体里，实际: {body}"
        );
    }

    #[test]
    fn the_request_body_is_a_streaming_chat_completion() {
        let body = client().request_body(&request(), true);
        assert_eq!(body["model"], serde_json::json!("qwen3:14b"));
        assert_eq!(body["stream"], serde_json::json!(true));
        assert_eq!(body["max_tokens"], serde_json::json!(4096));
        assert_eq!(body["temperature"], serde_json::json!(0.7));
        let messages = body["messages"].as_array().expect("messages 应是数组");
        assert_eq!(messages.len(), 2, "应有一段系统、一段用户，实际: {messages:?}");
        assert_eq!(messages[0]["role"], serde_json::json!("system"));
        assert_eq!(messages[0]["content"], serde_json::json!("系统段"));
        assert_eq!(messages[1]["role"], serde_json::json!("user"));
        assert_eq!(messages[1]["content"], serde_json::json!("用户段"));
    }

    /// 不抑制推理时**不该**带这个字段（400 重试走这条路）。
    #[test]
    fn the_request_body_can_omit_reasoning_effort() {
        let body = client().request_body(&request(), false);
        assert!(
            body.get("reasoning_effort").is_none(),
            "不抑制推理时不该带该字段，实际: {body}"
        );
    }

    /// **推理增量一个字都不许进正文**。
    ///
    /// 这是「提示词铁律 #4」：SSE 分片里 `delta.reasoning` 与
    /// `delta.content` 是**两个并列字段**，前者是推理、后者才是正文。
    /// 把它当正文拼进去，用户看到的就是一堆自言自语。
    #[test]
    fn reasoning_chunks_never_reach_the_text() {
        let (seen, cb) = sink();
        let mut text = String::new();
        let line = r#"data: {"choices":[{"delta":{"reasoning":"让我想想，幂等是指"}}]}"#;
        assert!(!handle_sse_line(line, &mut text, &cb));
        assert_eq!(text, "", "推理增量不许进正文，实际: {text}");
        assert!(
            seen.lock().expect("锁增量").is_empty(),
            "推理增量不许回调给界面"
        );
    }

    /// 正文增量既进正文，也回调给界面。
    #[test]
    fn content_chunks_reach_both_the_text_and_the_callback() {
        let (seen, cb) = sink();
        let mut text = String::new();
        let line = r#"data: {"choices":[{"delta":{"content":"幂等是指"}}]}"#;
        assert!(!handle_sse_line(line, &mut text, &cb));
        assert_eq!(text, "幂等是指");
        assert_eq!(seen.lock().expect("锁增量").clone(), vec!["幂等是指".to_string()]);
    }

    /// 同一块里既有推理又有正文时，**只取正文**。
    #[test]
    fn a_chunk_with_both_reasoning_and_content_keeps_only_the_content() {
        let (_seen, cb) = sink();
        let mut text = String::new();
        let line = r#"data: {"choices":[{"delta":{"reasoning":"思考中","content":"答案"}}]}"#;
        handle_sse_line(line, &mut text, &cb);
        assert_eq!(text, "答案", "实际: {text}");
    }

    /// `[DONE]` 表示流结束。
    #[test]
    fn the_done_marker_ends_the_stream() {
        let (_seen, cb) = sink();
        let mut text = String::new();
        assert!(handle_sse_line("data: [DONE]", &mut text, &cb));
    }

    /// 空行、注释行、非 `data:` 行都**不该**报错，也**不该**产出内容。
    #[test]
    fn non_data_lines_are_ignored() {
        let (seen, cb) = sink();
        let mut text = String::new();
        for line in ["", "   ", ": ping", "event: message", "id: 42"] {
            assert!(!handle_sse_line(line, &mut text, &cb));
        }
        assert_eq!(text, "");
        assert!(seen.lock().expect("锁增量").is_empty());
    }

    /// 坏 JSON **跳过这一行**就完了，不该把整条流打断。
    #[test]
    fn a_malformed_chunk_is_skipped() {
        let (_seen, cb) = sink();
        let mut text = String::new();
        assert!(!handle_sse_line("data: {不是 JSON", &mut text, &cb));
        assert!(!handle_sse_line("data: {}", &mut text, &cb));
        assert_eq!(text, "");
    }

    /// 一行里多个 choice 时**都要取**。
    #[test]
    fn every_choice_in_a_chunk_is_read() {
        let (_seen, cb) = sink();
        let mut text = String::new();
        let line = r#"data: {"choices":[{"delta":{"content":"甲"}},{"delta":{"content":"乙"}}]}"#;
        handle_sse_line(line, &mut text, &cb);
        assert_eq!(text, "甲乙");
    }

    /// 空正文分片不产出内容（只推一个空串会让界面闪一下）。
    #[test]
    fn an_empty_content_chunk_produces_nothing() {
        let (seen, cb) = sink();
        let mut text = String::new();
        let line = r#"data: {"choices":[{"delta":{"content":""}}]}"#;
        handle_sse_line(line, &mut text, &cb);
        assert_eq!(text, "");
        assert!(seen.lock().expect("锁增量").is_empty());
    }
}
```

`src-tauri/src/infra/mod.rs` 改成：

```rust
pub mod config;
pub mod db;
pub mod http;
pub mod keyring;
pub mod llm;
pub mod robots;
```

- [ ] **Step 2: 运行测试确认通过**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml --lib infra::llm:: -j 1
```

Expected: PASS（12 条）。

- [ ] **Step 3: 提交**

```bash
git add src-tauri/src/infra/llm.rs src-tauri/src/infra/mod.rs
git commit -m "feat(infra): OpenAI 兼容的流式模型客户端"
```

---

## Task 6：把任务状态机抽成 `commands/job.rs`（采集与生成共用）

**Files:**
- Create: `src-tauri/src/commands/job.rs`
- Modify: `src-tauri/src/commands/material.rs`
- Modify: `src-tauri/src/commands/mod.rs`

- [ ] **Step 1: 创建文件**

创建 `src-tauri/src/commands/job.rs`：

```rust
//! 任务状态机：**采集与生成共用**。
//!
//! **为什么从 `commands/material.rs` 抽出来**：生成任务要走同一套
//! 「落一条 queued → 标记 running → 写结果 → 保证落终态」的流程。
//! 抄一遍的话，「panic 之后任务永远停在 running」这类坑要踩两次，
//! 而且两边的修法会慢慢分叉。
//!
//! **进度出口刻意不依赖 Tauri**：进度出口是注入的 sink，
//! 所以它能被单测直接驱动；命令层只负责把 `AppHandle::emit` 适配成 sink。
//!
//! **唯一的例外是 `start_task`**：它用 `tauri::async_runtime::spawn_blocking`
//! 把同步的数据库调用挪出 worker 线程——这跟 `commands/` 下别的命令一致，
//! 也跟仓库里「命令层用 Tauri 的异步运行时」的做法一致。
//! 任务主体与写库重试那部分（`write_with_retry` / `run_guarded`）
//! 则刻意只用 `tokio::task::spawn_blocking`，不碰 `tauri::`。

use std::sync::Arc;

use crate::domain::task_run;
use crate::infra::db::{conn, DbConn, DbPool};
use crate::models::{Progress, TaskRun};

/// 进度事件名。**前端必须用同一个字符串**（前端那侧叫 `PROGRESS_EVENT`，
/// 见 `src/api/material.ts`）。
pub const PROGRESS_EVENT: &str = "task://progress";

/// 进度出口：把一条进度交给调用方。
///
/// **做成注入的 sink**（而不是在任务流程里直接 `app.emit`）是为了让后台任务
/// 主体不依赖 Tauri——这样它能被单测直接驱动，任务状态机才有覆盖。
pub type ProgressSink = Arc<dyn Fn(Progress) + Send + Sync>;

/// 写库操作：拿一条连接，做一次写库。
///
/// **用 `Arc<dyn Fn(..)>` 而不是泛型 `FnOnce`**：重试要把闭包**再搬一次**，
/// `FnOnce` 只能搬一次；`Arc` 克隆的是指针，闭包本体不动。
pub type WriteOp = Arc<dyn Fn(&DbConn) -> Result<(), String> + Send + Sync>;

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
/// 把这一步做成**可替换的写入口**（生产传真实实现，测试传一个会失败的实现），
/// 这条路径才**测得到**。**生产行为不变**：生产传的就是原来那个实现。
pub type TaskResultWriter = Arc<dyn Fn(&DbConn, i64, &str, &str) -> Result<(), String> + Send + Sync>;

/// 新建一条**排队中**的任务记录，返回落库后的那一份。
///
/// **不填 `started_at`**：那列有 DEFAULT，会在 INSERT 的瞬间就写入，
/// 于是「排队中」的任务看起来已经开始了。`domain::task_run::start` 显式写 NULL，
/// 等 `mark_running` 时再填真正的开始时间。
///
/// `ctx` 写**动作**（「创建采集任务」），用于把底层英文错误翻成中文。
pub async fn start_task(
    pool: &DbPool,
    job_name: &str,
    ctx: &'static str,
) -> Result<TaskRun, String> {
    let p = pool.clone();
    let name = job_name.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let c = conn(&p)?;
        task_run::start(&c, &name)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed(ctx, &e))?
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
pub async fn write_with_retry(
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
pub async fn mark_task_running(pool: DbPool, task_id: i64) -> Result<(), String> {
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
pub fn real_task_result_writer() -> TaskResultWriter {
    Arc::new(|c: &DbConn, task_id: i64, status: &str, message: &str| {
        task_run::finish(c, task_id, status, Some(message))
    })
}

/// 跑一个后台任务，**并保证任务行一定落到终态**。
///
/// **为什么要单独抽出来**：panic → 标 failed 这条路径没法在
/// `collect_materials` 里测（那个命令要 `AppHandle`）。
/// 把「接 panic + 标终态 + 发终态进度」抽成一个**能注入 job 体**的函数，
/// 测试就能塞一个 `panic!()` 的 job 进去——否则这条路径**零覆盖**，
/// 谁把 `tokio::spawn` 改回去都没人拦得住。
///
/// **`job_name` 是参数**：采集与生成的任务名不同，
/// 终态进度必须报出**自己那个**任务名——前端靠它把进度路由到对应任务。
///
/// **job 体自己不发终态进度**（那是各 job 自己的事）；
/// 这里发的是「异常中断」那一条。
pub async fn run_guarded(
    pool: DbPool,
    job_name: &'static str,
    task_id: i64,
    body: impl std::future::Future<Output = ()> + Send + 'static,
    sink: ProgressSink,
) {
    let handle = tokio::spawn(body);
    if let Err(e) = handle.await {
        tracing::error!(error = %e, job = %job_name, "任务异常中断");
        // **必须补发终态进度**：前端只等 `done = true`，
        // 不发的话采集页的进度条会永远转圈——
        // 用户看到的是「界面卡住」，而不是「任务失败」。
        //
        // **文案说的是「任务体崩了」，不是「任务失败了」**：
        // panic 可能发生在 success 已经写进库之后（最后那次进度发送里炸了），
        // 此时任务行仍是「成功」——见 domain::task_run::finish_if_not_finished 的守卫。
        sink(Progress {
            job: job_name.to_string(),
            task_id,
            pct: 100,
            msg: "任务异常中断".to_string(),
            done: true,
        });
        // 标终态。**用带守卫的那版**：panic 可能发生在任务已经写完
        // success 之后（最后那次进度发送里炸了），
        // 无守卫的 finish 会把那条成功的任务改回 failed，还把汇总文案抹掉。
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

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    use crate::infra::db::conn;

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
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

    /// `mark_task_running` 必须真的把任务标成「执行中」。
    ///
    /// 以前这一步的失败被 `let _ =` 吞掉：任务永远停在 queued，
    /// 而用户看到的终态进度却说「做完了」——两个真相互相矛盾。
    #[tokio::test]
    async fn mark_task_running_marks_the_task_as_running() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, "collect_materials").expect("创建任务");

        mark_task_running(pool.clone(), t.id).await.expect("标记执行中");

        let row = task_row(&pool, t.id);
        assert_eq!(row.status, task_run::STATUS_RUNNING, "任务应处于执行中");
        assert!(row.attempt >= 1, "应记录尝试次数，实际: {}", row.attempt);
        assert!(row.started_at.is_some(), "执行中的任务应有开始时间");
        assert!(row.ended_at.is_none(), "还没结束，不该有结束时间");
    }

    /// 新建的任务**一开始是排队中**，且**没有开始时间**。
    ///
    /// `started_at` 有 DEFAULT：若不显式写 NULL，任务一落库就带着开始时间，
    /// 「排队中」看起来像「已经在跑」。
    #[tokio::test]
    async fn a_new_task_starts_queued_without_a_start_time() {
        let (_dir, pool) = temp_pool();
        let t = start_task(&pool, "generate_article", "创建生成任务")
            .await
            .expect("创建任务");
        assert_eq!(t.status, task_run::STATUS_QUEUED, "新任务应是排队中");
        assert!(t.started_at.is_none(), "新任务不该有开始时间");
        assert_eq!(t.job, "generate_article", "任务名要如实记下");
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
        let task = task_run::start(&c, "collect_materials").expect("创建任务");
        task_run::mark_running(&c, task.id).expect("标记运行");

        let (seen, sink) = progress_sink();

        run_guarded(
            pool.clone(),
            "collect_materials",
            task.id,
            async { panic!("采集任务炸了") },
            sink,
        )
        .await;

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

    /// **终态进度必须报出它自己的任务名**。
    ///
    /// 采集与生成共用这一套状态机，两者的任务名不同
    /// （`collect_materials` / `generate_article`）。前端靠这个字段把进度
    /// 路由到对应的那条任务——写死成某一个的话，生成任务的进度会跑到采集页去。
    #[tokio::test]
    async fn the_terminal_progress_carries_the_given_job_name() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, "generate_article").expect("创建任务");
        task_run::mark_running(&c, task.id).expect("标记运行");

        let (seen, sink) = progress_sink();
        run_guarded(
            pool.clone(),
            "generate_article",
            task.id,
            async { panic!("生成任务炸了") },
            sink,
        )
        .await;

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert_eq!(last.job, "generate_article", "任务名应如实报出");
        assert_eq!(last.task_id, task.id, "任务 id 应如实报出");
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
        let task = task_run::start(&c, "collect_materials").expect("创建任务");
        task_run::mark_running(&c, task.id).expect("标记运行");
        // 采集已经跑完，结果也已经写进库了。
        task_run::finish(&c, task.id, task_run::STATUS_SUCCESS, Some("采到 3 条")).expect("写成功");

        let (seen, sink) = progress_sink();
        // 最后那次进度发送里炸了。
        run_guarded(
            pool.clone(),
            "collect_materials",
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
}
```

- [ ] **Step 2: 运行测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml --lib commands::job:: -j 1
```

Expected: PASS（5 条）。

- [ ] **Step 3: 改 `commands/material.rs`——把搬走的东西删掉**

`src-tauri/src/commands/material.rs` 改成：

```rust
use tauri::Emitter;

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use crate::commands::job::{self, ProgressSink, TaskResultWriter};
use crate::domain::{collector, ip_profile, material, source_config, task_run};
use crate::infra::db::{DbConn, DbPool};
use crate::models::{CollectReport, Material, Progress, SourceConfig, SourceConfigInput, TaskRun};
use crate::state::AppState;

// **本文件现在只承担采集这一件事**：Tauri 命令的适配层（6 个 `#[tauri::command]`）、
// 采集任务的编排（`run_collect_job` / `finish_collect_job`）与报告文案
// （`summarize` 与 `summarize_progress`），
// 以及**进程级的采集位注册表**（`RUNNING_COLLECTS` / `CollectSlot`）。
//
// **任务状态机在 `commands/job.rs`**：采集与生成共用同一套，
// 这里只调 `job::` 里的函数。
//
// 编排部分**刻意不依赖 Tauri**——进度出口是注入的 sink，所以它能被单测直接驱动；
// 命令层只负责把 `AppHandle::emit` 适配成 sink。
```

然后**逐段删除**下面这些内容（它们已经搬到 `commands/job.rs`）：

| 搬走的东西 | 原位置（`commands/material.rs`） | 新位置 |
|---|---|---|
| `pub const PROGRESS_EVENT` | 文件头常量区 | `job::PROGRESS_EVENT` |
| `type ProgressSink` | 常量区 | `job::ProgressSink` |
| `type WriteOp` | 常量区 | `job::WriteOp` |
| `type TaskResultWriter` | 常量区 | `job::TaskResultWriter` |
| `async fn write_with_retry` | 文件中部 | `job::write_with_retry` |
| `async fn mark_task_running` | 文件中部 | `job::mark_task_running` |
| `fn real_task_result_writer` | 文件中部 | `job::real_task_result_writer` |
| `async fn run_guarded` | 文件中部 | `job::run_guarded` |

**保留**在 `material.rs` 的：`RUNNING_COLLECTS` / `CollectSlot` / `acquire_collect_slot`
（采集位是**采集专有**的）、`JOB_COLLECT`、`run_collect_guarded`、
`run_collect_job`、`finish_collect_job` / `finish_collect_job_with`、
`summarize` / `summarize_progress` / `to_progress_punctuation` / `summarize_with`。

- [ ] **Step 4: 改 `commands/material.rs` 的调用点**

`src-tauri/src/commands/material.rs` 改成：

```rust
    // 先落一条 queued 任务记录——前端马上就能看到「任务已创建」。
    let task = job::start_task(&pool, JOB_COLLECT, "创建采集任务").await?;
```

`src-tauri/src/commands/material.rs` 改成：

```rust
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            let _ = emit_app.emit(job::PROGRESS_EVENT, p);
        });
```

`src-tauri/src/commands/material.rs` 改成：

```rust
async fn run_collect_guarded(
    _slot: CollectSlot,
    pool: DbPool,
    task_id: i64,
    body: impl std::future::Future<Output = ()> + Send + 'static,
    sink: ProgressSink,
) {
    job::run_guarded(pool, JOB_COLLECT, task_id, body, sink).await;
}
```

`src-tauri/src/commands/material.rs` 改成：

```rust
    if let Err(e) = job::mark_task_running(pool.clone(), task_id).await {
        tracing::error!(error = %e, "标记采集任务开始执行失败");
    }
```

`src-tauri/src/commands/material.rs` 改成：

```rust
    finish_collect_job_with(pool, task_id, report, sink, job::real_task_result_writer()).await
```

`src-tauri/src/commands/material.rs` 改成：

```rust
    let write_outcome = job::write_with_retry(
        pool.clone(),
        "写入任务结果",
        Arc::new(move |c: &DbConn| writer(c, task_id, &status, &message)),
    )
    .await;
```

`src-tauri/src/commands/material.rs` 改成：

```rust
            let _ = job::write_with_retry(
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
```

- [ ] **Step 5: 把三条测试搬去 `commands/job.rs`**

**从 `commands/material.rs` 的 `mod tests` 里删掉**这三条（它们已经写进
`commands/job.rs` 的 `mod tests`）：

- `mark_task_running_marks_the_task_as_running`
- `panicking_job_marks_task_failed_and_emits_terminal_progress`
- `panic_after_a_successful_write_keeps_the_task_successful`

`commands/material.rs` 的 `mod tests` 里**还要留**的辅助函数：`report` / `temp_pool` /
`unmigrated_pool` / `seed_ip` / `progress_sink` / `task_row`。

**注意**：`material.rs` 的 `mod tests` 里，`progress_sink` 与 `task_row`
在搬走三条测试后**仍然被用到**（`finish_collect_job_*` 那几条还要用），
**不许删**——删了会编译不过，而「用不到就删」是最容易犯的错。

另外：`conn` 原来在 `material.rs` 的顶层 `use` 里，搬走任务创建代码之后
**生产代码里不再用它**（只有测试用）。留着会报 `unused_imports`，
**clippy `-D warnings` 会因此失败**。所以：

- 顶层改成 `use crate::infra::db::{DbConn, DbPool};`（**去掉 `conn`**）；
- 在 `mod tests` 里补一行 `use crate::infra::db::conn;`。

`src-tauri/src/commands/material.rs` 改成：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    use crate::infra::db::conn;
    use crate::models::IpProfile;
```

- [ ] **Step 6: 注册新模块**

`src-tauri/src/commands/mod.rs` 改成：

```rust
/// 命令层：**只做参数校验与事务编排**，不写业务规则。
///
/// **SQL 只允许出现在 `domain/<实体>.rs`**；
/// `infra/db.rs` 只留连接池与迁移，不放一行业务查询。
/// 这样切 S1–S9 时分层不会腐化：查询语句有了唯一的落点。
pub mod ip;
pub mod job;
pub mod material;
pub mod settings;
pub mod task;
```

> `article` 模块是 Task 9 才建的，**本任务不许加**——
> 多加一个还不存在的模块会直接编译不过。

- [ ] **Step 7: 跑全量 Rust 测试确认没有回归**

```bash
cargo test --manifest-path src-tauri/Cargo.toml -j 1
```

Expected: PASS。搬走的 3 条在 `job` 模块里重新出现（不是丢失），
但 `job.rs` 的代码块里**另有 2 条是全新测试**——
`a_new_task_starts_queued_without_a_start_time` 与
`the_terminal_progress_carries_the_given_job_name`——
所以全量条数应当比改动前**多 2 条**，不是持平。

- [ ] **Step 8: 提交**

```bash
git add src-tauri/src/commands/job.rs src-tauri/src/commands/material.rs src-tauri/src/commands/mod.rs
git commit -m "refactor(commands): 把任务状态机抽到 job.rs 供采集与生成共用"
```

---

## Task 7：生成编排——提示词、UTF-16 偏移、标题正文拆分、落库

**Files:**
- Create: `src-tauri/src/domain/generate.rs`
- Modify: `src-tauri/src/domain/mod.rs`

- [ ] **Step 1: 创建文件**

创建 `src-tauri/src/domain/generate.rs`：

```rust
use crate::domain::{article as article_store, prompt, qc};
use crate::infra::db::DbConn;
use crate::infra::llm::LlmRequest;
use crate::models::{Article, IpProfile, QualityReport};

/// 草稿状态。`article.status` 的 CHECK 约束允许它。
pub const STATUS_DRAFT: &str = "draft";

/// 生成用的系统段。
///
/// **只是一句「怎么写」的交代**：人设、领域、语气、读者那些全在四段提示词里。
/// 系统段**不重复人设**——重复一遍等于白烧 token。
pub const GENERATE_SYSTEM: &str =
    "你是一名中文长文作者。严格按用户给出的四段提示词写作，只输出标题与正文，不要解释。";

/// **局部重写**用的系统段。
///
/// **为什么要自己的**：整篇生成的系统段说的是「只输出标题与正文」，
/// 而局部重写的用户段说的是「只重写这一段……不要加标题」。
/// 两段指令**打架**时，模型有一半的可能会听系统段的话——多吐一行标题。
/// 而那一行标题会被原样插进文章正文里（用户看到的是段落里凭空多出一个标题）。
///
/// **所以这里另起一套**：局部重写要的输出形状**根本不同**
/// （一段正文，没有标题），系统段必须跟着变。
///
/// **分隔符协议**：用 `<<<` 开头、`>>>` 结尾把结果包起来。
/// 它给解析留了**唯一的确定性抓手**——见 [`extract_rewrite_body`]。
pub const REWRITE_SYSTEM: &str = "你正在改写一篇文章里的一段。只输出改写后的这一段正文本身，不要标题、不要解释、不要 markdown 标题标记。用 <<< 开头、>>> 结尾把结果包起来。";

/// 从模型输出里取出**改写后的正文**。
///
/// **返回的是「正文本身」**，不是「标题 + 正文」——
/// 局部重写要回填的是一段正文，多一行标题就会在正文里凭空多出一个标题。
///
/// **两条路**：
/// 1. **有分隔符**（`<<<` … `>>>`，取**第一个** `<<<` 与**最后一个** `>>>` 之间）：
///    这是提示词里明说的协议，是**确定性的**那一半。
///    **分隔符里是空的** → **没有正文**（返回空串），由调用方报错。
/// 2. **没有分隔符**：模型没听话。这时**不能**猜「第一行是不是标题」——
///    改写结果本来就常是一两行短句，猜错就等于**吃掉正文的第一行**，
///    那比标题混进正文更糟（见下面的说明）。
///    这时只做一件**保守**的事：剥掉开头**连续的 markdown 标题行**
///    （**真正的 ATX 标题**，判据见 [`is_atx_heading`]），其余**一个字都不动**。
///
/// **为什么绝不「丢掉第一行」**：改写结果常常就是一两行，
/// 第一行是**内容**而不是标题。丢掉它 = 静默吞掉用户选中段落的一部分，
/// 而用户完全看不出来（正文里就是少了一句话）。
/// 同样**不能**复用 [`split_title_content`]——它**永远**把第 0 行当标题，
/// 于是照样会吃掉第一行。
///
/// **宁可少修，不误伤正文**：这里的所有取舍都服从这一条。
///
/// **空结果**由调用方报错（「模型没有输出改写内容，请重试」）。
pub fn extract_rewrite_body(raw: &str) -> String {
    match delimited_body(raw.trim()) {
        Delimited::Body(body) => body,
        // **分隔符里是空的** → **没有内容**。
        // 返回空串，调用方那句「模型没有输出改写内容，请重试」才生效。
        Delimited::Empty => String::new(),
        // **没找到分隔符** → 走保守的兜底（整段当正文）。
        //
        // **这里传的是 `raw` 而不是 `raw.trim()`**：`trim()` 会把**第一行的缩进**
        // 也掐掉，于是「4 空格缩进的代码块」的第一行变成 `# 不是标题`——
        // 那行**看起来**就是标题，于是被当成标题剥掉，
        // 用户的代码就**被静默删掉了一行**。
        Delimited::Absent => strip_leading_headings(raw),
    }
}

/// 分隔符协议的**结果**。
///
/// **为什么要三态**：「没找到分隔符」与「分隔符里是空的」是**两件不同的事**：
/// - 前者 → 模型**没按协议来** → 走**保守兜底**（整段当正文）；
/// - 后者 → 模型**按协议来了，却没写内容** → **没有正文**，
///   该由调用方报「模型没有输出改写内容，请重试」。
///
/// 合成一个 `Option` 的话，这两种情况都会变成 `None`——
/// 于是「分隔符里是空的」被当成「模型没听话」，`<<<>>>` 会被**原样写进正文**。
enum Delimited {
    /// 没找到成对的分隔符 → 走兜底（把整段当正文）。
    Absent,
    /// 找到了分隔符，但区间是空的 → **没有内容**。
    Empty,
    /// 找到了分隔符，正文就是它。
    Body(String),
}

/// 取 `<<<` 与 `>>>` 之间的内容。
///
/// **取舍**：取的是**第一个** `<<<` 与**最后一个** `>>>` 之间。
/// 模型要是**忘了收尾**（只吐了 `<<<` 却没吐 `>>>`），整段都会被丢掉；
/// 模型要是**正文里出现了 `>>>`**，尾于最后一个 `>>>` 的内容会被丢掉。
///
/// **这个取舍是有意的**：协议是提示词里明说的（`<<<` 开头、`>>>` 结尾），
/// 改行为就得引入「像启发式」的猜法——而猜错就是**改坏正文**。
/// 「宁可少修，不误伤正文」在这里表现为：**宁可少取，不乱猜**。
fn delimited_body(text: &str) -> Delimited {
    let Some(open) = text.find("<<<") else {
        return Delimited::Absent;
    };
    let Some(close) = text.rfind(">>>") else {
        return Delimited::Absent;
    };
    // 分隔符必须**前后各留出内容**：开头的 `<<<` 在 `>>>` 之后就不算了。
    if open + 3 > close {
        return Delimited::Absent;
    }
    let body = text[open + 3..close].trim();
    // 分隔符里是空的 → **没有内容**（不是「模型没按协议来」）。
    if body.is_empty() {
        return Delimited::Empty;
    }
    Delimited::Body(body.to_string())
}

/// 判断一行是不是 markdown 的 **ATX 标题**。
///
/// **CommonMark 的规则**：`#` 1..=6 个，其后必须是**行尾或空格/制表符**。
///
/// **为什么不能只看「以 `#` 开头」**：`#标签` 是**行内 hashtag**，不是标题。
/// 把它当标题剥掉 = **静默吞掉正文的第一行**，而用户完全看不出来。
/// 局部重写的结果第一行经常就是 `#今日话题` 这种行内 hashtag。
///
/// **七个井号也不是标题**：ATX 标题最多 6 个 `#`，再多就只是正文。
///
/// **缩进 4 列及以上也不是标题**：按 CommonMark，那是**缩进代码块**
/// （代码块里的 `#` 是**代码的一部分**，不是标题）。
/// 把它当标题剥掉 = **静默删掉了用户的一段代码**。
fn is_atx_heading(line: &str) -> bool {
    // **先判缩进**：`trim_start()` 会把缩进**全去掉**，
    // 不先拦一道的话，`    # 不是标题`（4 空格 = 代码块）会被当成标题。
    if indent_columns(line) >= 4 {
        return false;
    }
    let t = line.trim_start();
    // `#` 是 ASCII 单字节，所以**字符数 == 字节下标**，`&t[hashes..]` 安全。
    let hashes = t.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&hashes) {
        return false;
    }
    let rest = &t[hashes..];
    rest.is_empty() || rest.starts_with([' ', '\t'])
}

/// 算一行的**缩进列数**（CommonMark 的列宽算法）。
///
/// **空格**算 1 列；**制表符**跳到下一个 4 的倍数（`4 - (cols % 4)`）——
/// 所以行首那个制表符是 4 列（正好够格进缩进代码块），
/// 而已经缩了 1 列的制表符只占 3 列。
///
/// **为什么按「列」不按「字符数」**：制表符的宽度**取决于它落在哪一列**，
/// 按字符数算会把 `\t# 标题` 误判成 1 列缩进（= 标题），
/// 而它其实是 4 列缩进（= 代码块）。
fn indent_columns(line: &str) -> usize {
    let mut cols = 0usize;
    for c in line.chars() {
        match c {
            ' ' => cols += 1,
            '\t' => cols += 4 - (cols % 4),
            _ => break,
        }
    }
    cols
}

/// 剥掉开头**连续的 markdown 标题行**（**真正的 ATX 标题**），其余一字不动。
///
/// **只剥开头**：正文中间出现的 `#`（比如话题标签）不是标题。
///
/// **判据是 [`is_atx_heading`]**，不是「以 `#` 开头」——
/// `#标签` 是行内 hashtag，剥掉它就是**静默吞掉正文的第一行**。
fn strip_leading_headings(text: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut seen_body = false;
    for line in text.lines() {
        // **开头的空行不算正文**：它们只是把标题往后推了几行。
        // 跳过它们，标题区才继续往后延——
        // 否则模型在标题前面多吐一个空行，那行标题就剥不掉了。
        if !seen_body && line.trim().is_empty() {
            continue;
        }
        if !seen_body && is_atx_heading(line) {
            continue;
        }
        seen_body = true;
        kept.push(line);
    }
    // **只掐尾部**：两头都掐会把**第一行的缩进**也掐掉，
    // 而那正是「这一行是代码块里的代码」的信号——
    // 掐掉等于**改了正文**（代码块的第一行会被提成标题）。
    kept.join("\n").trim_end().to_string()
}

/// 拼一次生成请求。
///
/// **用户段就是四段提示词拼出来的完整提示词**（`prompt::build` 的 `full`），
/// 不再拆开——拆开就等于把「系统段」的内容又抄一遍。
pub fn build_request(
    profile: &IpProfile,
    options: &prompt::PromptOptions<'_>,
    model: &str,
    temperature: f64,
    max_tokens: i64,
) -> LlmRequest {
    let preview = prompt::build(profile, options);
    LlmRequest {
        system: GENERATE_SYSTEM.to_string(),
        user: preview.full,
        model: model.to_string(),
        temperature,
        max_tokens,
    }
}

/// 把 JS 的 **UTF-16 下标**换成 Rust 的**字节下标**。
///
/// **为什么**：前端 `selectionStart` / `selectionEnd` 是 UTF-16 code unit 下标，
/// Rust 的 `&str` 是**字节**下标。中文一个字在 JS 里是 1 个 code unit、
/// 在 Rust 里是 3 个字节——直接当字节下标用会切在字符中间，`&str` 切片直接 panic。
///
/// 返回 `None` = **越界**，或落在一个代理对（emoji）中间。
/// 调用方必须把它变成一句中文错误，**不许 panic**。
pub fn utf16_to_byte_offset(text: &str, utf16_offset: usize) -> Option<usize> {
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if units == utf16_offset {
            return Some(byte_idx);
        }
        units += ch.len_utf16();
        if units > utf16_offset {
            // 落在一个代理对中间：那里没有合法的字节边界。
            return None;
        }
    }
    if units == utf16_offset {
        return Some(text.len());
    }
    None
}

/// 用 `replacement` 替换 UTF-16 区间 `[start, end)`。
///
/// **两端都必须换算成功才动手**：只换算一端就切片，切出来的正文是半截的，
/// 而用户看不出来。
pub fn replace_utf16_range(
    text: &str,
    start: usize,
    end: usize,
    replacement: &str,
) -> Result<String, String> {
    if start > end {
        return Err("选区起点不能大于终点".to_string());
    }
    let s = utf16_to_byte_offset(text, start)
        .ok_or_else(|| "选区起点不在正文范围内，请重新选中".to_string())?;
    let e = utf16_to_byte_offset(text, end)
        .ok_or_else(|| "选区终点不在正文范围内，请重新选中".to_string())?;
    let mut out = String::with_capacity(text.len() + replacement.len());
    out.push_str(&text[..s]);
    out.push_str(replacement);
    out.push_str(&text[e..]);
    Ok(out)
}

/// 把模型输出拆成标题与正文。
///
/// **模型按提示词输出「标题 + 空行 + 正文」**（见 `prompt::CURRENT_TEMPLATE`）：
/// 第一行是标题，其余是正文。
///
/// 标题前的 `#` 会被去掉：模型很爱输出 Markdown 标题标记，
/// 而 `article.title` 是纯文本，前端直接显示它。
///
/// **第一行是空行时标题留空**（不往后找）：标题是给人看的，
/// 猜一个「第一段非空行」当标题，常常把正文第一句当成了标题。
/// 标题为空时由调用方报错，让用户重试。
pub fn split_title_content(raw: &str) -> (String, String) {
    // **只去尾不去头**：`trim()` 会把开头的空行也吃掉，于是「第一行是空行」
    // 这件事根本不会发生——第一行变成了后面那行非空内容，标题就被「猜」出来了，
    // 正是这段注释说不许做的事。这里只去掉尾部空白（模型输出末尾常带换行），
    // 开头的空行原样留着，让「标题留空」这条规则真的能生效。
    let cleaned = raw.trim_end().trim_start_matches('\u{feff}');
    let mut title = String::new();
    let mut body: Vec<&str> = Vec::new();
    for (idx, line) in cleaned.lines().enumerate() {
        if idx == 0 {
            let t = line.trim().trim_start_matches('#').trim();
            if !t.is_empty() {
                title = t.to_string();
                continue;
            }
        }
        body.push(line);
    }
    (title, body.join("\n").trim().to_string())
}

/// 质检 + 落库：把生成出来的正文存成一篇草稿。
///
/// **落库顺序**：先质检再落库——质检报告要写进 `article.quality_note`，
/// 所以必须先拿到报告再插。
///
/// **命中禁用词也照常落库**（状态 `draft`）：拦截的语义是
/// 「改干净之前存不进草稿」，不是「不生成」。
/// 真正拒绝的是 `save_draft`——见 `domain::qc::blocked_message`。
///
/// **`sim_score` 显式写**：报告里的 `sim_score` 是 `Option<f64>`，
/// 「没比过」时是 `None`——省略这一列会存成 `0.0`（列默认值），
/// 「没比过」与「打了 0 分」就混成了一件事。
///
/// **不写 `created_at` / `updated_at`**：两列由数据库默认值填充。
pub fn store_generated(
    conn: &DbConn,
    profile: &IpProfile,
    material_id: Option<i64>,
    title: &str,
    content: &str,
    history: &[String],
) -> Result<(Article, QualityReport), String> {
    let report = qc::check(&qc::QcInput {
        profile,
        title,
        content,
        history,
    });
    let note = serde_json::to_string(&report).map_err(|e| {
        tracing::error!(error = %e, "序列化质检报告失败");
        "序列化质检报告失败".to_string()
    })?;
    let draft = Article {
        id: 0,
        ip_id: profile.id,
        material_id,
        prompt_id: None,
        title: title.to_string(),
        content_md: content.to_string(),
        variants: None,
        status: STATUS_DRAFT.to_string(),
        quality_note: Some(note),
        content_words: report.words,
        sim_score: report.sim_score,
        created_at: None,
        updated_at: None,
    };
    let stored = article_store::insert(conn, &draft)?;
    Ok((stored, report))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::db::{conn, DbPool};
    use crate::models::IpProfile;

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    fn profile() -> IpProfile {
        IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            catchphrases: Some("一起交流".into()),
            banned_words: Some("最好".into()),
            ..Default::default()
        }
    }

    /// 造一个已落库的人设。
    fn seed_profile(pool: &DbPool) -> IpProfile {
        crate::domain::ip_profile::save(pool, &profile()).expect("建人设")
    }

    /// 纯 ASCII：UTF-16 下标 == 字节下标。
    #[test]
    fn utf16_offsets_match_byte_offsets_for_ascii() {
        let text = "hello";
        assert_eq!(utf16_to_byte_offset(text, 0), Some(0));
        assert_eq!(utf16_to_byte_offset(text, 3), Some(3));
        assert_eq!(utf16_to_byte_offset(text, 5), Some(5));
        assert_eq!(utf16_to_byte_offset(text, 6), None, "越界应是 None");
    }

    /// **中文一个字是 3 个字节，但只占 1 个 UTF-16 码元**。
    ///
    /// 这是整套局部重写最容易踩的坑：把 JS 下标当字节下标用会切在字中间。
    #[test]
    fn utf16_offsets_are_not_byte_offsets_for_chinese() {
        let text = "中文测试";
        assert_eq!(utf16_to_byte_offset(text, 0), Some(0));
        assert_eq!(utf16_to_byte_offset(text, 1), Some(3), "第二个字在第 3 个字节");
        assert_eq!(utf16_to_byte_offset(text, 4), Some(12), "整串是 12 个字节");
    }

    /// 落在一个代理对（emoji）中间 → `None`。
    ///
    /// JS 的 `selectionStart` **不会**落在代理对中间，但前端传错下标时可能。
    /// 那里没有合法的字节边界，返回 `None` 让调用方报中文错误，
    /// 而不是 panic。
    #[test]
    fn an_offset_inside_a_surrogate_pair_is_rejected() {
        let text = "a😀b";
        assert_eq!(utf16_to_byte_offset(text, 1), Some(1), "a 之后");
        assert_eq!(utf16_to_byte_offset(text, 2), None, "落在代理对中间");
        assert_eq!(utf16_to_byte_offset(text, 3), Some(5), "😀 之后");
    }

    /// 用 UTF-16 下标替换中文区间，替换后其余内容一字不动。
    #[test]
    fn replace_by_utf16_range_keeps_the_rest_intact() {
        let text = "前面中文后面";
        // 「中文」是第 2、3 个码元（字节 3..9）。
        let out = replace_utf16_range(text, 2, 4, "改写").expect("替换");
        assert_eq!(out, "前面改写后面");
    }

    /// 越界时返回**中文错误**，不是 panic。
    #[test]
    fn replacing_an_out_of_range_selection_fails_in_chinese() {
        let err = replace_utf16_range("正文", 0, 99, "x").expect_err("越界应报错");
        assert!(err.contains("选区"), "实际: {err}");
        assert!(!err.contains("panic"), "实际: {err}");
    }

    /// 起点大于终点 → 报错。
    #[test]
    fn a_reversed_selection_is_rejected() {
        let err = replace_utf16_range("正文", 2, 1, "x").expect_err("反了应报错");
        assert!(err.contains("起点"), "实际: {err}");
    }

    /// 模型输出「标题 + 空行 + 正文」→ 拆成标题与正文。
    #[test]
    fn the_title_is_the_first_line_and_the_body_is_the_rest() {
        let (title, content) = split_title_content("幂等设计三问\n\n第一问是什么\n第二问怎么做");
        assert_eq!(title, "幂等设计三问");
        assert_eq!(content, "第一问是什么\n第二问怎么做");
    }

    /// 标题前的 `#` 要去掉。
    #[test]
    fn a_markdown_heading_marker_is_stripped_from_the_title() {
        let (title, _content) = split_title_content("## 幂等设计三问\n\n正文");
        assert_eq!(title, "幂等设计三问");
    }

    /// 第一行是空行时，标题留空（**不猜**）。
    #[test]
    fn an_empty_first_line_leaves_the_title_empty() {
        let (title, content) = split_title_content("\n正文第一句");
        assert_eq!(title, "", "标题不该猜");
        assert_eq!(content, "正文第一句");
    }

    /// 落库：文章是草稿、质检报告进了 `quality_note`。
    #[test]
    fn a_generated_article_is_stored_as_a_draft_with_its_report() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let p = seed_profile(&pool);

        let content = "小步快跑\n### 一、先想清楚\n### 二、再动手\n### 三、回头看\n欢迎留言交流\n";
        let (stored, report) = store_generated(&c, &p, None, "标题", content, &[])
            .expect("落库");

        assert_eq!(stored.status, STATUS_DRAFT, "生成出来就是草稿");
        assert!(stored.quality_note.is_some(), "应存质检报告");
        assert_eq!(stored.content_words, report.words);
        assert!(stored.created_at.is_some(), "创建时间应由数据库默认值填上");
    }

    /// **「没比过」必须落成 NULL**，不是 `0.0`。
    ///
    /// 没有历史文章时相似度是 `None`；`sim_score` 的列默认值是 `0`，
    /// 省略这一列就存成了「打了 0 分」——与「没比过」混为一谈。
    #[test]
    fn an_unscored_article_stores_a_null_similarity() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let p = seed_profile(&pool);

        let (stored, report) = store_generated(&c, &p, None, "标题", "正文", &[]).expect("落库");
        assert_eq!(report.sim_score, None, "没有历史文章时是「没比过」");
        assert_eq!(stored.sim_score, None, "库里必须存成 NULL");
    }

    /// 命中禁用词的文章**照样落库**（拦截发生在保存时，不在生成时）。
    #[test]
    fn a_blocked_article_is_still_stored() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let p = seed_profile(&pool);

        let content = "这里写了最好两个字\n### 一、甲\n### 二、乙\n### 三、丙\n欢迎留言交流\n";
        let (stored, report) = store_generated(&c, &p, None, "标题", content, &[])
            .expect("命中禁用词也要落库");
        assert!(report.blocked, "应命中禁用词");
        assert_eq!(stored.status, STATUS_DRAFT, "仍是草稿");
    }

    /// **没有分隔符时，正文的第一行不许被吃掉**。
    ///
    /// 改写结果本来就常是一两行短句——第一行是**内容**，不是标题。
    /// 「丢掉第一行」这种做法会静默吞掉用户选中段落的一部分，
    /// 而用户完全看不出来（正文里就是少了一句话）。
    #[test]
    fn a_rewrite_without_delimiters_keeps_every_line() {
        let body = extract_rewrite_body("改写后的第一行\n改写后的第二行");
        assert!(
            body.contains("改写后的第一行"),
            "第一行是正文，不许被当成标题丢掉，实际: {body}"
        );
        assert!(
            body.contains("改写后的第二行"),
            "第二行也不许丢，实际: {body}"
        );
        assert_eq!(body, "改写后的第一行\n改写后的第二行");
    }

    /// **模型多吐了一行 markdown 标题时，那行标题不许进正文**。
    ///
    /// 标题混进正文里，用户看到的是段落里凭空多出一个标题。
    #[test]
    fn a_leading_markdown_heading_is_stripped_from_the_rewrite_body() {
        let body = extract_rewrite_body("## 标题\n\n正文");
        assert!(
            !body.contains("## 标题"),
            "标题行不该混进正文，实际: {body}"
        );
        assert!(
            !body.contains("标题"),
            "标题一个字都不该进正文，实际: {body}"
        );
        assert_eq!(body, "正文");
    }

    /// **按分隔符协议取正文**。
    #[test]
    fn a_delimited_rewrite_yields_the_wrapped_body() {
        assert_eq!(extract_rewrite_body("<<<正文内容>>>"), "正文内容");
        // 分隔符里有多余的空白，要去掉。
        assert_eq!(extract_rewrite_body("<<<  正文内容  >>>"), "正文内容");
    }

    /// **分隔符里是空的** → **没有正文**（返回空串）。
    ///
    /// 模型**按协议来了，却没写内容**——这不是「模型没按协议来」。
    /// 返回空串，调用方那句「模型没有输出改写内容，请重试」才生效。
    ///
    /// **不能**把 `<<<` 与 `>>>` 本身当成正文（那等于把分隔符写进文章）。
    #[test]
    fn an_empty_delimited_rewrite_yields_no_body() {
        assert_eq!(extract_rewrite_body("<<<>>>"), "");
        assert_eq!(extract_rewrite_body("<<< >>>"), "");
        assert_eq!(extract_rewrite_body("<<< \n >>>"), "");
    }

    /// **`#标签` 是行内 hashtag，不是标题**——第一行**必须保留**。
    ///
    /// 局部重写的结果第一行经常就是 `#今日话题` 这种行内 hashtag。
    /// 把它当标题剥掉 = **静默吞掉正文的第一行**，而用户完全看不出来。
    #[test]
    fn a_hashtag_on_the_first_line_is_not_stripped() {
        let body = extract_rewrite_body("#标签\n正文");
        assert_eq!(
            body, "#标签\n正文",
            "行内 hashtag 不是标题，第一行必须保留"
        );
    }

    /// **`# 标题`（井号后有空格）才是标题**——那一行**必须被剥掉**。
    ///
    /// 这是上面那条的**对照**：两条合起来才把判据钉死
    /// （只看「以 `#` 开头」的话，上面那条会红）。
    #[test]
    fn a_real_atx_heading_on_the_first_line_is_stripped() {
        assert_eq!(extract_rewrite_body("# 标题\n正文"), "正文");
        assert_eq!(extract_rewrite_body("## 标题\n正文"), "正文");
    }

    /// **七个井号不是标题**（ATX 最多 6 个）——保留。
    #[test]
    fn seven_hashes_are_not_a_heading() {
        let body = extract_rewrite_body("####### 七个井号\n正文");
        assert_eq!(
            body, "####### 七个井号\n正文",
            "七个井号不是 ATX 标题，不该被剥掉"
        );
    }

    /// **缩进 4 列的行是「缩进代码块」，不是标题**——必须**原样保留**。
    ///
    /// 按 CommonMark，4 空格（或一个制表符）缩进的块是**代码**，
    /// 代码里的 `#` 是**代码的一部分**。把它当标题剥掉 =
    /// **静默删掉了用户的一段代码**。
    ///
    /// **这是 `a_real_atx_heading_on_the_first_line_is_stripped` 的反向对照**：
    /// 缩进 3 列是标题（要剥），缩进 4 列是代码（要留）——
    /// 差一列，方向完全相反。
    #[test]
    fn an_indented_code_block_is_not_stripped() {
        let body = extract_rewrite_body("    # 不是标题\n正文");
        assert_eq!(
            body, "    # 不是标题\n正文",
            "4 空格缩进的是代码块，不该被剥掉，实际: {body}"
        );
    }

    /// **缩进 3 列仍然是标题**——要剥掉。
    ///
    /// CommonMark 允许标题**最多缩进 3 列**；4 列才变成代码块。
    /// 少了这条，`an_indented_code_block_is_not_stripped` 那种
    /// 「一律按缩进拒掉」的写法也能全绿——那会把 3 缩进的真标题留在正文里。
    #[test]
    fn a_three_space_indented_heading_is_stripped() {
        assert_eq!(extract_rewrite_body("   # 是标题\n正文"), "正文");
    }

    /// **行首一个制表符 = 4 列缩进 = 代码块**——保留。
    ///
    /// **为什么单独一条**：制表符的宽度**取决于它落在哪一列**。
    /// 按「字符数」算缩进的话，`\t# x` 会被当成 1 列缩进（= 标题）而剥掉，
    /// 那就**删掉了用户的一段代码**。
    #[test]
    fn a_tab_indented_line_is_not_stripped() {
        let body = extract_rewrite_body("\t# 不是标题\n正文");
        assert_eq!(
            body, "\t# 不是标题\n正文",
            "制表符缩进 4 列，是代码块，不该被剥掉，实际: {body}"
        );
    }

    /// **正文中间出现的 `#` 不是标题**，不许被剥掉。
    ///
    /// 只剥**开头连续**的标题行——中间的 `#` 是内容的一部分。
    #[test]
    fn a_hash_inside_the_body_is_not_stripped() {
        let body = extract_rewrite_body("正文第一行\n# 中间的话题标签\n正文第二行");
        assert!(
            body.contains("# 中间的话题标签"),
            "正文中间的 # 行不该被剥掉，实际: {body}"
        );
    }

    /// **空输出** → 空串（由调用方报「模型没有输出改写内容，请重试」）。
    #[test]
    fn an_empty_rewrite_yields_an_empty_body() {
        assert_eq!(extract_rewrite_body(""), "");
        assert_eq!(extract_rewrite_body("   \n  "), "");
    }

    /// **系统段里不许出现「IP」**。
    ///
    /// **为什么这条护栏放在这个文件里**：护栏要守着**常量所在的文件**——
    /// `domain/prompt.rs` 那条只扫它自己的四个模板常量，
    /// 扫不到这里的 `GENERATE_SYSTEM` 与 `REWRITE_SYSTEM`。
    /// 今天两个常量都没「IP」，但护栏护不住就等于没护。
    ///
    /// **为什么禁**：模型很容易把「IP」理解成网络协议，
    /// 于是整篇文章去谈网络协议而不是个人品牌的内容创作。
    #[test]
    fn the_system_prompts_never_contain_ip() {
        for (name, sys) in [
            ("GENERATE_SYSTEM", GENERATE_SYSTEM),
            ("REWRITE_SYSTEM", REWRITE_SYSTEM),
        ] {
            assert!(
                !sys.to_uppercase().contains("IP"),
                "{name} 里出现了「IP」，实测会把模型带偏到网络协议：{sys}"
            );
        }
    }
}
```

`src-tauri/src/domain/mod.rs` 改成：

```rust
pub mod article;
pub mod classify;
pub mod collector;
pub mod fingerprint;
pub mod generate;
pub mod ip_profile;
pub mod material;
pub mod prompt;
pub mod qc;
pub mod score;
pub mod similarity;
pub mod source_config;
pub mod task_run;
```

- [ ] **Step 2: 运行测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml --lib domain::generate:: -j 1
```

Expected: PASS（18 条）。

- [ ] **Step 3: 提交**

```bash
git add src-tauri/src/domain/generate.rs src-tauri/src/domain/mod.rs
git commit -m "feat(domain): 生成编排与 UTF-16 选区换算"
```

---

## Task 8：成本闸门的计数 + 素材的读取与使用次数

**Files:**
- Modify: `src-tauri/src/domain/task_run.rs`
- Modify: `src-tauri/src/domain/material.rs`

- [ ] **Step 1: 给 `task_run` 加「今天跑了多少次」**

`src-tauri/src/domain/task_run.rs` 改成：

```rust
/// 数**今天已经开始执行过**的某类任务有多少个。
///
/// **为什么按 `started_at` 算**：成本闸门要数的是「今天真的发出去几次请求」。
/// `started_at` 由 `mark_running` 写入，正是任务真正开始的那一刻；
/// 排队中的任务（`started_at` 是 NULL）**不计入**——它还没消耗任何一次调用。
///
/// **「今天」是本地日历日，不是滚动 24 小时**：`date('now','localtime')`
/// 取的是**当天零点**（`YYYY-MM-DD`），`started_at` 存的是
/// `datetime('now','localtime')`（`YYYY-MM-DD HH:MM:SS`）——
/// 两者做**字符串比较**，昨天的行自然小于今天的起点。
/// 副作用是：跨过本地午夜的那一刻，「今天」会从 23:59 的那批切到 00:00 的那批。
///
/// **日期比较同时是索引条件**：`started_at >= date('now','localtime')`
/// 能走 `idx_taskrun_started` 的范围扫描；把日期**拿回来**再跟列比
/// （例如 `WHERE date(started_at) = date('now')`）就把索引废掉了，退化成全表扫描。
pub fn count_started_today(conn: &DbConn, job: &str) -> Result<i64, String> {
    let sql = "SELECT COUNT(*) FROM task_run WHERE job = ?1 \
               AND started_at IS NOT NULL AND started_at >= date('now','localtime')";
    let n: i64 = conn
        .query_row(sql, params![job], |r| r.get(0))
        .map_err(|e| format!("统计今日任务数失败: {}", brief_db_error(&e)))?;
    Ok(n)
}

/// **单日调用闸门**。
///
/// 数今天已经开始了多少次 `job`——**排队中的不算**
/// （它还没消耗任何一次调用）。
///
/// 超限直接返回中文错误，**一个模型请求都不发**：
/// 调用方必须**在创建任务记录之前**问它——
/// 闸门放在创建任务之后的话，界面上会多出一条「没跑成」的任务记录，
/// 用户以为模型被叫了但其实没有，白白心疼一次配额。
///
/// **`max_per_day <= 0` 是一律拦掉**（fail-closed），**不是「不限次数」**：
/// 判断是 `today >= max_per_day`，额度为 0 时 `0 >= 0` 为真，
/// 于是今天一次都不许。宁可拦住，也不要在配置出错（额度读成了 0）时
/// 把成本闸门放开。
///
/// **闸门是尽力而为，不是原子预留**：数今天几次与创建任务记录**不是原子的**，
/// 两个并发触发可能都过闸——它是个**省钱闸门**，不是并发锁。
/// 想要严格的上限得靠别的手段（串行化、唯一约束之类），这里不提供。
///
/// `label` 是给人看的用途名（「生成」），拼进错误文案里。
///
/// **参数顺序：`job` → `max_per_day` → `label`**。
/// `label` 排在最后**不是随手排的**：`job` 与 `label` **都是 `&str`**，
/// 两个挨在一起时**传反了编译也过**——而传反的后果是
/// 「今日生成次数已达上限」变成「今日generate_article次数已达上限」
/// （任务名被当成用途名拼进了文案）。
/// 把 `max_per_day`（`i64`）插在中间，两种类型不同，**传反就是编译错误**。
pub fn ensure_daily_budget(
    conn: &DbConn,
    job: &str,
    max_per_day: i64,
    label: &str,
) -> Result<(), String> {
    let today = count_started_today(conn, job)?;
    if today >= max_per_day {
        return Err(format!(
            "今日{label}次数已达上限（{max_per_day} 次），请明天再试"
        ));
    }
    Ok(())
}
```

- [ ] **Step 2: 写这条计数的测试**

在 `src-tauri/src/domain/task_run.rs` 的 `mod tests` 里追加：

```rust
    /// **排队中的任务不计入**——它还没消耗任何一次调用。
    ///
    /// 「今天已经用了几次」是成本闸门的依据，
    /// 把还没开始的排队任务算进去等于凭空少叫一次模型。
    #[test]
    fn queued_tasks_do_not_count_towards_todays_total() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let queued = start(&c, "generate_article").expect("创建任务");
        assert_eq!(
            count_started_today(&c, "generate_article").expect("计数"),
            0,
            "排队中的任务不该计数"
        );
        mark_running(&c, queued.id).expect("标记运行");
        assert_eq!(
            count_started_today(&c, "generate_article").expect("计数"),
            1,
            "开始执行后才计数"
        );
    }

    /// **只数同一个任务名**：采集任务不该占掉生成任务的配额。
    #[test]
    fn only_the_given_job_is_counted() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = start(&c, "collect_materials").expect("创建任务");
        mark_running(&c, t.id).expect("标记运行");
        assert_eq!(
            count_started_today(&c, "generate_article").expect("计数"),
            0,
            "采集任务不该计入生成配额"
        );
        assert_eq!(
            count_started_today(&c, "collect_materials").expect("计数"),
            1
        );
    }

    /// **闸门在第 N+1 次拦住**，且**拦住时不留下任何任务记录**。
    ///
    /// 「一个请求都不发」是命令层的事，这里守的是**它能守的那一半**：
    /// 闸门问的是「今天还能不能叫模型」，答「不能」时**连任务记录都不该建**——
    /// 建了的话界面上会多出一条「没跑成」的任务，
    /// 用户以为模型被叫了、其实没有，白白心疼一次配额。
    ///
    /// **闸门与创建是「一问一答」**：每次问过闸门放行之后，调用方就会
    /// 建任务、跑起来（计数 +1）。所以配额 2 次时，问两次、放行两次、
    /// 第三次就该被拦住。
    #[test]
    fn the_daily_budget_stops_the_next_call() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");

        // 配额 2 次。
        ensure_daily_budget(&c, "generate_article", 2, "生成").expect("第一次应放行");
        let t1 = start(&c, "generate_article").expect("创建任务");
        mark_running(&c, t1.id).expect("标记运行");
        ensure_daily_budget(&c, "generate_article", 2, "生成").expect("第二次应放行");
        let t2 = start(&c, "generate_article").expect("创建任务");
        mark_running(&c, t2.id).expect("标记运行");

        // 第三次：配额已用完。
        let err = ensure_daily_budget(&c, "generate_article", 2, "生成")
            .expect_err("超限应被拦住");
        assert!(
            err.contains("今日生成次数已达上限"),
            "错误文案应说清是今日次数超限，实际: {err}"
        );
        assert!(
            err.contains("2 次"),
            "错误文案应带上限值，实际: {err}"
        );

        // **拦住时不该新建任务记录**：任务表里还是那两条（都是 running），
        // 被拦住的那一次**连创建都没有**。
        assert_eq!(
            count_started_today(&c, "generate_article").expect("计数"),
            2,
            "超限的那次不该留下开始执行的任务记录"
        );
        assert_eq!(
            list(&c, Some(100)).expect("列出").len(),
            2,
            "被拦住的那次不该在任务表里留下任何记录"
        );
    }

    /// **昨天开始的任务不算今天的**。
    ///
    /// 「今天」是**本地日历日**（`date('now','localtime')`），不是滚动 24 小时。
    /// 现有几条测试全都在「此刻」造任务，所以把日期比较改成滚动窗口也照样绿——
    /// 这条测试把「本地日历日」钉死。
    ///
    /// **为什么把开始时间定在「昨天的 23:59:59」**：那一刻是**昨天**，
    /// 但离现在**不到 24 小时**——按滚动 24 小时窗口算它算「今天」，
    /// 按日历日算它算「昨天」。这一行正好卡在两种口径的分界上，
    /// 日期比较一改，**一定**看得出差别。
    #[test]
    fn a_task_started_yesterday_does_not_count_towards_todays_total() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = start(&c, "generate_article").expect("创建任务");
        mark_running(&c, t.id).expect("标记运行");
        c.execute(
            "UPDATE task_run SET started_at = datetime(date('now','localtime','-1 day'), '23:59:59')
             WHERE id = ?1",
            params![t.id],
        )
        .expect("把开始时间挪到昨天");
        assert_eq!(
            count_started_today(&c, "generate_article").expect("计数"),
            0,
            "昨天开始的任务不该算进今天"
        );
    }

    /// **额度是 0（或负数）时一律拦掉**，不是「不限次数」。
    ///
    /// `0 >= 0` 为真，所以额度为 0 时**今天一次都不许**——
    /// 这是 fail-closed：宁可拦住，也不要在配置出错时放开成本闸门。
    #[test]
    fn a_zero_budget_blocks_every_call() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");

        let err = ensure_daily_budget(&c, "generate_article", 0, "生成")
            .expect_err("额度为 0 时应一律拦掉");
        assert!(err.contains("上限"), "错误文案应说明是超上限，实际: {err}");

        let err = ensure_daily_budget(&c, "generate_article", -1, "生成")
            .expect_err("负额度应一律拦掉");
        assert!(err.contains("上限"), "错误文案应说明是超上限，实际: {err}");

        // 被拦下来的时候**一条任务记录都不该留下**。
        assert_eq!(
            list(&c, Some(10)).expect("列出").len(),
            0,
            "被拦住的调用不该留下任务记录"
        );
    }
```

> **注意**：本文件自己的测试里，函数**不带 `task_run::` 前缀**
> （`use super::*` 已经把它们引进来了）。写成 `task_run::start` 会编译不过
> ——本模块里没有名为 `task_run` 的东西。

- [ ] **Step 3: 给 `material` 加 `get` 与 `bump_used_count`，并让读侧对 NULL 耐受**

`src-tauri/src/domain/material.rs` 改成（`get` / `bump_used_count` / 行映射 `row_to_material`）：

```rust
/// 读一条素材（按 id）。
///
/// **连接级的要紧设置是 `busy_timeout`**：连接被别的写占用时，
/// 它决定「等一等」还是「立刻报 `database is locked`」。
/// 连接池给每条连接都显式设了 5 秒超时。
///
/// **外键在这里无关**：`get` 是**纯 SELECT**，不插入也不更新任何行，
/// `material.ip_id → ip_profile(id)` 这条外键约束在这条路径上根本不会被触发——
/// 所以「这里没开外键」不是隐患，别照着 `upsert` 的要求去改这个签名。
pub fn get(conn: &rusqlite::Connection, id: i64) -> Result<Material, String> {
    let sql = format!("SELECT {COLUMNS} FROM material WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备素材查询失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_material)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "素材不存在，可能已被删除".to_string(),
            other => format!("读取素材失败: {}", brief_db_error(&other)),
        })?;
    Ok(row)
}

/// 把素材的「被用过次数」加一。
///
/// **选题消费时累加**：同一条素材被反复用来生成文章，
/// 用户要能从「用过几次」看出哪条是主力素材。
///
/// **`COALESCE(used_count, 0)`**：该列可空，NULL 直接加一会得到 NULL。
///
/// **外键在这里也无关**：这条 UPDATE 只改 `used_count` 一列，不碰 `ip_id`，
/// `material.ip_id → ip_profile(id)` 的外键约束不参与。
/// 连接级真正要紧的是 `busy_timeout`（连接被占用时等一等，
/// 而不是立刻报 `database is locked`）。
pub fn bump_used_count(conn: &rusqlite::Connection, id: i64) -> Result<(), String> {
    let n = conn
        .execute(
            "UPDATE material SET used_count = COALESCE(used_count, 0) + 1 WHERE id = ?1",
            params![id],
        )
        .map_err(|e| format!("更新素材使用次数失败: {}", brief_db_error(&e)))?;
    if n == 0 {
        return Err("素材不存在，可能已被删除".to_string());
    }
    Ok(())
}

/// 行 → 实体。
///
/// **按列名取值**而不是按下标：列序一变就全错位，而错位读出来的
/// 是另一个同类型字段的值，不报错、测试也可能照样绿。
///
/// **`used_count` 要显式兜 NULL**：该列可空（`used_count INTEGER DEFAULT 0`，
/// 没写 `NOT NULL`），而实体字段是**整数** `i64`。
/// 直读整数遇 NULL 会让**整行**映射失败——`get` 读不出这一条，
/// `list` 整张表都读不出来，**一行脏数据毁掉整个列表**。
/// 写侧用 `COALESCE` 兜，读侧用 `unwrap_or(0)` 兜，两侧口径一致。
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
        used_count: row.get::<_, Option<i64>>("used_count")?.unwrap_or(0),
        fingerprint: row.get("fingerprint")?,
        published_at: row.get("published_at")?,
        created_at: row.get("created_at")?,
    })
}
```

- [ ] **Step 4: 写这几条的测试**

在 `src-tauri/src/domain/material.rs` 的 `mod tests` 里追加：

```rust
    /// 读回一条素材，`used_count` 从 0 起。
    #[test]
    fn a_material_can_be_read_back_by_id() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let m = add_manual(&pool, ip_id, "标题", Some("正文"), None, None).expect("录入");
        let got = get(&conn, m.id).expect("读取");
        assert_eq!(got.id, m.id);
        assert_eq!(got.title, "标题");
        assert_eq!(got.used_count, 0, "新素材的用过次数是 0");
    }

    /// **用过次数要真的加一**，且素材不存在时要报错。
    #[test]
    fn bumping_the_used_count_adds_one_and_fails_for_a_missing_row() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let m = add_manual(&pool, ip_id, "标题", Some("正文"), None, None).expect("录入");

        bump_used_count(&conn, m.id).expect("第一次加一");
        bump_used_count(&conn, m.id).expect("第二次加一");
        assert_eq!(get(&conn, m.id).expect("读取").used_count, 2);

        let err = bump_used_count(&conn, 9999).expect_err("不存在的素材应报错");
        assert!(err.contains("不存在"), "实际: {err}");

        // **计数列为空时也要能加一**：该列可空（schema 是
        // `used_count INTEGER DEFAULT 0`，没写 `NOT NULL`），库里可能有 NULL 的行。
        // `NULL + 1` 还是 NULL——计数会永远停在「空」，
        // 用户看到的「用过几次」永远是空的，而不是 1。
        //
        // 这里必须**先把那一行置空**才能暴露差别：默认插出来的行是 0，
        // 0 与 NULL 在 `+ 1` 之后都是 1，光用默认行测不出 `COALESCE` 在不在。
        let blank = add_manual(&pool, ip_id, "标题二", Some("正文"), None, None).expect("录入");
        conn.execute(
            "UPDATE material SET used_count = NULL WHERE id = ?1",
            params![blank.id],
        )
        .expect("把用过次数置空");
        bump_used_count(&conn, blank.id).expect("对空计数加一");
        assert_eq!(
            get(&conn, blank.id).expect("读取").used_count,
            1,
            "空计数应按 0 次起算，加一后是 1"
        );
    }

    /// **`used_count` 为 NULL 的行照样读得出来**。
    ///
    /// 该列可空（`used_count INTEGER DEFAULT 0`，没写 `NOT NULL`），
    /// 库里可能有 NULL 的行。读侧直读整数的话，一行 NULL 就让
    /// `get` 失败、`list` 整张表失败——一行脏数据毁掉整个列表。
    ///
    /// 写侧已经用 `COALESCE` 兜住了，读侧也得兜：两侧口径必须一致。
    #[test]
    fn a_material_with_a_null_used_count_can_still_be_read() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&conn);
        let (stored, _) = upsert(&conn, &rss_material(ip_id, "标题", 1.0)).expect("写入");

        // **先把那一行置空**：默认插出来的行是 0，
        // 0 与 NULL 在读侧的行为完全不同（一个读得出，一个整行报错）。
        conn.execute(
            "UPDATE material SET used_count = NULL WHERE id = ?1",
            params![stored.id],
        )
        .expect("把用过次数置空");

        // 前提：库里确实是 NULL。
        let raw: Option<i64> = conn
            .query_row(
                "SELECT used_count FROM material WHERE id = ?1",
                params![stored.id],
                |r| r.get(0),
            )
            .expect("读库里的值");
        assert!(raw.is_none(), "库里必须存成 NULL，实际: {raw:?}");

        // `get` 要读得出来，且 NULL 回落成 0。
        let got = get(&conn, stored.id).expect("读取");
        assert_eq!(got.id, stored.id);
        assert_eq!(got.used_count, 0, "NULL 应回落到 0 次");

        // `list` 也要读得出来——**整张表**不能被这一行脏数据毁掉。
        let rows = list(&pool, ip_id, None, None).expect("列出");
        assert_eq!(rows.len(), 1, "列表不该被这一行脏数据毁掉");
        assert_eq!(rows[0].used_count, 0, "列表里的 NULL 也应回落到 0 次");
    }
```

> `seed_ip` 与 `add_manual` 的用法**照本文件既有的测试写**——
> 它们已经在 `mod tests` 里了，直接用即可。

- [ ] **Step 5: 运行测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml --lib domain:: -j 1
```

Expected: PASS。

- [ ] **Step 6: 提交**

```bash
git add src-tauri/src/domain/task_run.rs src-tauri/src/domain/material.rs
git commit -m "feat(domain): 今日任务计数与素材使用次数"
```


- [ ] **Step 7: 审查补丁 D-1（代码质量审查后的修订）**

Task 8 的实现被审查后改了四处，**都在本节里**，别再改回去：

1. **`used_count` 的读侧对 NULL 耐受**：`material.used_count` 是
   `INTEGER DEFAULT 0`（**没有** `NOT NULL`），写侧已经用
   `COALESCE(used_count, 0) + 1` 兜住了 NULL，读侧原来却是直读整数——
   **一行 NULL 就让整行映射失败**，`get` 读不出、`list` 整张表读不出。
   现在读侧也兜：`row.get::<_, Option<i64>>("used_count")?.unwrap_or(0)`，
   两侧口径一致。
2. **`get` / `bump_used_count` 的连接级说明订正**：这两条路径上**外键无关**
   （`get` 是纯 SELECT；`bump_used_count` 只改不带外键的列），
   真正要紧的是 `busy_timeout`。签名**不动**（继续 `&rusqlite::Connection`，
   与同模块的 `upsert` / `count` / `count_by_source` 一致）。
3. **两个闸门函数的注释订正**：「今天」= **本地日历日**
   （`date('now','localtime')`，不是滚动 24 小时），且这个日期比较
   **同时是索引条件**（走 `idx_taskrun_started` 的范围扫描）；
   `ensure_daily_budget` 是**尽力而为**（数次数与建任务记录不是原子的），
   且 `max_per_day <= 0` 是一律拦掉（fail-closed），不是「不限次数」。
4. **配套测试**：新增
   `a_material_with_a_null_used_count_can_still_be_read`、
   `a_task_started_yesterday_does_not_count_towards_todays_total`、
   `a_zero_budget_blocks_every_call`。

> **签名已经改过**：`ensure_daily_budget(conn, job, label, max_per_day)`
> 在补丁包 D-2 里改成了 `(conn, job, max_per_day, label)`——见下面的 Step 8。

- [ ] **Step 8: 审查补丁 D-2 与 E（签名重排 + 读单条任务）**

Task 8 的实现被审查后改了四处，**都在本节里**，别再改回去：

1. **`ensure_daily_budget` 的参数顺序**：`label` 原本排在 `max_per_day`
   前面，而 `job` 与 `label` **都是 `&str`**——两个挨在一起时
   **传反了编译也过**，而传反的后果是错误文案里的
   「今日**任务名**次数已达上限」。把 `max_per_day`（`i64`）插在中间，
   **传反就是编译错误**。改后的签名是
   `(conn, job, max_per_day, label)`。
2. **新增 `ERR_NOT_FOUND` 常量**：「任务不存在」要与「数据库正忙」分开——
   错误的类型是 `String`，**比对文案是唯一的办法**，
   所以文案必须是**常量**而不是散落的字面量。
3. **新增 `pub fn get(conn, id)`**：命令层要判断「这条任务是不是已经结束了」
   （取消一个已经跑完的任务是没意义的），而 SQL 只许出现在
   `domain/<实体>.rs`——命令层拿不到单条任务，只能拿到整个列表。
4. **配套测试**：新增 `get_reads_a_task_back_by_id`、
   `get_of_a_missing_task_reports_not_found`、
   `get_does_not_report_not_found_when_the_database_is_broken`。

在 `src-tauri/src/domain/task_run.rs` 的常量区追加：

```rust
/// 「这条任务不存在」的错误文案。
///
/// **为什么要它是一个常量**：命令层要区分「任务不存在」（用户取消了一个
/// 已经没掉的任务）与「数据库正忙」（数据库的问题）——两者混成一句话，
/// 用户会去查错方向。错误的类型是 `String`，**比对文案是唯一的办法**。
///
/// **⚠ 改这里必须同时改命令层**：`commands/article.rs` 的
/// `map_task_read_error` 拿这条文案做**字符串比对**，把「任务不存在」
/// 翻成「任务不存在或已被清理」。只改这一处的话，命令层会静默地不再匹配，
/// 于是「任务不存在」**原样**透给用户（而不是那句更完整的说法），
/// 而且**没有任何测试会红**。
pub const ERR_NOT_FOUND: &str = "任务不存在";
```

在 `src-tauri/src/domain/task_run.rs` 的 `effective_limit` 后面追加：

```rust
/// 读一条任务（按 id）。
///
/// **为什么要有它**：命令层要判断「这条任务是不是已经结束了」
/// （取消一个已经跑完的任务是没意义的），而 SQL 只许出现在
/// `domain/<实体>.rs`——命令层拿不到单条任务，只能拿到整个列表。
///
/// **不存在时返回 `Err(ERR_NOT_FOUND)`**：调用方要把它与「数据库正忙」分开，
/// 前者是「用户点错了一个任务」，后者是「数据库的问题」。
pub fn get(conn: &DbConn, id: i64) -> Result<TaskRun, String> {
    get_with(conn, id)
}
```

`get_with` 的「查无此行」分支要改成回 `ERR_NOT_FOUND.to_string()`：

```rust
    let row = stmt
        .query_row(params![id], row_to_task)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => ERR_NOT_FOUND.to_string(),
            other => format!("读取任务失败: {}", brief_db_error(&other)),
        })?;
```

在 `src-tauri/src/domain/task_run.rs` 的 `mod tests` 里追加：

```rust
    /// **`get` 要能按 id 读回一条任务**。
    ///
    /// 命令层判断「这条任务是不是已经结束了」靠它——
    /// 没有它，命令层只能拉整个列表去猜。
    #[test]
    fn get_reads_a_task_back_by_id() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = start(&c, "generate_article").expect("创建任务");
        mark_running(&c, t.id).expect("标记运行");

        let got = get(&c, t.id).expect("读取");
        assert_eq!(got.id, t.id, "读回的应该是同一条任务");
        assert_eq!(got.job, "generate_article");
        assert_eq!(got.status, STATUS_RUNNING, "状态要如实读回");
    }

    /// **读不存在的任务时，报的是 `ERR_NOT_FOUND`**——
    /// 命令层靠它把「用户点错了一个任务」与「数据库正忙」分开。
    #[test]
    fn get_of_a_missing_task_reports_not_found() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let err = get(&c, 999).expect_err("不存在的任务应报错");
        assert_eq!(
            err, ERR_NOT_FOUND,
            "不存在时必须报「任务不存在」，实际: {err}"
        );
    }

    /// **「不存在」与「数据库故障」必须分开**。
    ///
    /// 用一个**没迁移过**的库 → 查询直接失败（不是「查无此行」）。
    /// 这时**不能**报 `ERR_NOT_FOUND`——那会把用户带偏
    /// （用户会去检查任务列表，而真正的原因是数据库坏了）。
    ///
    /// **不在这里写 `DROP TABLE`**：命令层与 domain 层都不写裸 SQL，
    /// 空库是靠「不迁移」得到的。
    #[test]
    fn get_does_not_report_not_found_when_the_database_is_broken() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let manager = r2d2_sqlite::SqliteConnectionManager::file(dir.path().join("empty.db"));
        let pool = r2d2::Pool::builder()
            .max_size(4)
            .build(manager)
            .expect("建连接池");
        let c = conn(&pool).expect("取连接");

        let err = get(&c, 1).expect_err("表没了，查询应该失败");
        assert_ne!(
            err, ERR_NOT_FOUND,
            "数据库故障不该报成「任务不存在」，实际: {err}"
        );
        assert!(
            !err.contains("no such table") && !err.contains("SQL"),
            "不该漏出 SQLite 英文原文，实际: {err}"
        );
    }
```

- [ ] **Step 9: 审查补丁 F（指定 id 建任务 + 「不存在」文案的跨层约定）**

Task 8 的实现被审查后又改了两处，**都在本节里**，别再改回去：

1. **新增 `start_with_id`**（**只给测试用**）：每个测试的临时库都**从 1 开始编号**，
   而取消标记（`cancelled_tasks`）是**进程全局**的、按 task id 索引——
   测试之间会**撞号**：A 测试插进去的取消标记会让 B 测试的作业**提前收场**
   （报「生成已取消」而不是本来该报的错），整套测试于是变成 **flaky** 的
   （实测：连跑 200 次失败 2 次）。
   用**互不重叠的 id 段**（命令层测试从 9101 开始全局递增）来避免。
2. **`ERR_NOT_FOUND` 与命令层的比对是跨层约定**：domain 那边改了文案，
   命令层就静默地不再匹配（于是「任务不存在」原样透给用户），
   而且**没有任何测试会红**。两处各写了一句注释写明「必须一起改」，
   并在命令层补了一条用例钉住这个映射。

在 `src-tauri/src/domain/task_run.rs` 的 `start` 后面追加：

```rust
/// 建一条任务记录，**指定 id**。
///
/// **只给测试用**（`#[cfg(test)]`，不进发布构建）：
/// 每个测试的临时库都**从 1 开始编号**，而取消标记（`cancelled_tasks`）
/// 是**进程全局**的、按 task id 索引——测试之间会**撞号**：
/// A 测试插进去的取消标记会让 B 测试的作业提前收场（「生成已取消」），
/// 测试于是变成 flaky 的。用**互不重叠的 id 段**来避免。
///
/// **显式插 id 是允许的**：`task_run.id` 是 `INTEGER PRIMARY KEY AUTOINCREMENT`，
/// 显式插 id 会把 `sqlite_sequence` 推到那个值——同一个池里后续自动分配的 id
/// 不会跟它撞。
///
/// **不写 `created_at` / `updated_at`**：`task_run` 表**没有**这两列。
#[cfg(test)]
pub fn start_with_id(conn: &DbConn, id: i64, job: &str) -> Result<TaskRun, String> {
    conn.execute(
        "INSERT INTO task_run (id, job, status, started_at) VALUES (?1, ?2, ?3, NULL)",
        params![id, job, STATUS_QUEUED],
    )
    .map_err(|e| format!("创建任务记录失败: {}", brief_db_error(&e)))?;
    get_with(conn, id)
}
```

在 `src-tauri/src/domain/task_run.rs` 的 `mod tests` 里追加：

```rust
    /// **指定 id 建任务**：id 就是给定的那个，状态是「排队中」。
    ///
    /// **为什么需要它**：每个测试的临时库都**从 1 开始编号**，
    /// 而取消标记是**进程全局**的、按 task id 索引——
    /// 测试之间会撞号，于是整套测试变成 flaky 的。
    #[test]
    fn start_with_id_uses_the_given_id() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start_with_id(&conn, 9101, "generate_article").expect("创建任务");
        assert_eq!(t.id, 9101, "id 必须就是给定的那个");
        assert_eq!(t.status, STATUS_QUEUED, "新任务是排队中");
        assert!(t.started_at.is_none(), "排队中的任务不应有开始时间");
    }
```


---

## Task 9：生成命令——发起、流式、保存、局部重写、取消

**Files:**
- Create: `src-tauri/src/commands/article.rs`
- Modify: `src-tauri/src/commands/mod.rs`

- [ ] **Step 1: 创建文件**

创建 `src-tauri/src/commands/article.rs`：

```rust
use tauri::Emitter;

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use crate::commands::job::{self, ProgressSink, TaskResultWriter};
use crate::domain::{
    article as article_store, generate, ip_profile, material as material_store, prompt, qc,
    task_run,
};
use crate::infra::config::{Settings, DEFAULT_KEYRING_SERVICE};
use crate::infra::db::{conn, DbConn, DbPool};
use crate::infra::keyring;
use crate::infra::llm::{ChunkSink, LlmRequest, OpenAiCompatClient, TextGenerator};
use crate::models::{
    Article, ArticleReady, IpProfile, Material, Progress, StreamChunk, TaskRun,
};
use crate::state::AppState;

/// 生成任务名。**局部重写也用这个任务名**——
/// 成本闸门数的是「今天发出去几次模型请求」，两种都得算。
pub const JOB_GENERATE: &str = "generate_article";

/// 每日额度超限时文案里的**用途名**。
///
/// **两条路径必须用同一个名字**：整篇生成与局部重写共用
/// `job = generate_article` 这**一个计数桶**，
/// 文案却说「重写」的话，用户会以为重写另有 200 次额度、今天只用了 1 次——
/// 而实际上他刚刚被拦下的正是那个共用的桶。
pub const BUDGET_USAGE_LABEL: &str = "生成与重写";

/// 流式正文事件名。前端靠它边生成边显示。
pub const STREAM_EVENT: &str = "task://stream";

/// 生成完成事件名。载荷是**整篇回执**（文章 + 质检报告）。
pub const READY_EVENT: &str = "task://ready";

/// **已请求取消的任务**（按任务 id 记）。
///
/// **只存在内存里**：进程重启后集合自然清空——这正是我们要的。
/// 取消标记留在数据库里的话，重启之后那些任务会被永远判成「已取消」。
static CANCELLED: OnceLock<Mutex<HashSet<i64>>> = OnceLock::new();

fn cancelled_tasks() -> &'static Mutex<HashSet<i64>> {
    CANCELLED.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 标记一个任务要取消。
fn mark_cancelled(task_id: i64) {
    let mut set = match cancelled_tasks().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    set.insert(task_id);
}

/// 这个任务是不是被要求取消了。
fn is_cancelled(task_id: i64) -> bool {
    match cancelled_tasks().lock() {
        Ok(set) => set.contains(&task_id),
        Err(poisoned) => poisoned.into_inner().contains(&task_id),
    }
}

/// **取消标记的清理守卫**。`Drop` 时把那个 id 从集合里拿掉。
///
/// **为什么要有它**：取消标记是**别的命令**（`cancel_generate`）插进去的，
/// 而任务体**不知道**自己什么时候被取消。于是标记有两种泄漏方式：
/// - 任务体**正常跑完**（原先靠一句手写的 `clear_cancelled`）；
/// - 任务体 **panic**（栈展开时那句手写的清理**根本跑不到**）。
///
/// 改成守卫之后，任务体只要**持有**它，标记就在任务体结束时（含 panic 展开）
/// 自动清掉——**不靠任务体记得清理**。
///
/// **为什么有「武装」这个开关**：守卫有两种用法——
/// - **任务体持有它**：任务体结束时（含 panic 展开）标记自动清掉；
/// - **取消命令持有它**：取消**失败**时标记必须清掉（没有任务体会来清它），
///   取消**成功**时标记要**留下**（留给任务体去消费）。
///
/// 「武装」= 析构时清标记；[`CancelMark::disarm`] = 解除武装，析构时**不动**标记。
///
/// **锁中毒也要把锁拿回来**（照 `commands::material` 的 `CollectSlot`）：
/// 临界区里只有 `HashSet::remove`，不会 panic、也不会把集合弄坏。
struct CancelMark {
    /// 被标记的任务 id。
    task_id: i64,
    /// 是否还「武装」。**武装状态下 `Drop` 会清标记**。
    armed: bool,
}

impl CancelMark {
    /// 造一个**武装着**的守卫：析构时会把标记清掉。
    fn new(task_id: i64) -> Self {
        Self {
            task_id,
            armed: true,
        }
    }

    /// **解除武装**：这次取消**成功**，标记要留给任务体去消费。
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CancelMark {
    fn drop(&mut self) {
        // **已解除武装**：标记要留给任务体消费，**不许**清。
        if !self.armed {
            return;
        }
        // **毒化也要把锁拿回来**：否则这个任务的取消标记**永久泄漏**。
        let mut set = match cancelled_tasks().lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                // 锁中毒：把锁拿回来继续用（临界区里只做集合增删，不会写坏），
                // 但**要留痕**——否则将来真出事时，这里是零痕迹的。
                tracing::warn!("取消状态锁中毒，已取回锁继续使用");
                poisoned.into_inner()
            }
        };
        set.remove(&self.task_id);
    }
}

/// 清掉一个取消标记（**只用于「刚插进去就要拿掉」的场景**）。
///
/// 任务体那边的清理由 [`CancelMark`] 负责（那是主路径）；
/// 取消命令那边的清理由**守卫**负责（`cancel_task_with` 里那个武装着的
/// [`CancelMark`]）——它顺带守着「第二次读失败」那条错误路径。
///
/// **只给测试用**（`#[cfg(test)]`）：生产路径已经不需要它了，
/// 而留着不用的私有函数会被 clippy 的 `dead_code` 拦下。
#[cfg(test)]
fn clear_cancelled(task_id: i64) {
    drop(CancelMark::new(task_id));
}

/// 完成回执的出口：把「生成完了，文章在这儿」交给调用方。
///
/// **为什么做成注入的 sink**：**顺序**是这个出口存在的全部理由。
/// 成功时必须**先发完成回执、再发终态进度**——
/// 终态进度只说「生成完成」/「生成失败」，**不带详情**（严格口径），
/// 前端只能靠「有没有收到回执」判断成败。
/// 要是先发终态进度，前端会在回执到达之前就把这次生成当成失败，
/// 然后把回执丢掉——用户看到的是「失败了」，可文章其实好好地躺在库里。
///
/// 顺序写在这个函数里（而不是命令里），**才能被单测钉住**。
pub type ReadySink = Arc<dyn Fn(&ArticleReady) + Send + Sync>;

/// 这次生成要做的事。
enum Target {
    /// 整篇生成：产出一篇**新**文章。
    NewArticle {
        /// 用了哪条素材（可选）。
        material_id: Option<i64>,
    },
    /// 局部重写：把现有文章的某个区间改写掉，**回填**原文章。
    Section(SectionEdit),
}

/// 局部重写要改的那一段。
///
/// **打包成结构体**：参数一多，函数签名就变成一长串位置参数——
/// 仓库里已有同样的做法（`GenerateInput` / `domain::qc::QcInput`）。
struct SectionEdit {
    /// 被改写的文章 id。
    article_id: i64,
    /// UTF-16 起点（含）。
    start: usize,
    /// UTF-16 终点（不含）。
    end: usize,
    /// **命令阶段算出来的选区原文**。
    ///
    /// **为什么带着它**：命令阶段用**当时**的正文把 UTF-16 下标换算成字节偏移，
    /// 任务阶段却**重读文章**、再用同一组下标换算。这十几秒里用户若又保存了草稿，
    /// 被替换的就是**另一段文字**，而提示词里给的还是旧选区。
    ///
    /// 任务阶段拿**新选区文本**与它比对，不一致就拒绝重写（见 `rewrite_section`）。
    selected: String,
}

/// 一次生成要用的东西。
///
/// **打包成结构体**：仓库里已有同样的做法（`domain::qc::QcInput`）——
/// 参数一多，签名就变成一长串位置参数，调用处谁也分不清
/// 哪个是「模型」哪个是「出口」。打包之后每个字段自带名字，
/// 函数签名也短到门禁（clippy 的参数个数上限）过得去。
struct GenerateInput {
    /// 连接池。
    pool: DbPool,
    /// 文本生成器（生产是模型客户端，单测是假生成器）。
    generator: Arc<dyn TextGenerator>,
    /// 人设。
    profile: IpProfile,
    /// 提示词请求。
    req: LlmRequest,
    /// 这次要产出什么。
    target: Target,
    /// 任务记录 id。
    task_id: i64,
}

/// 取模型密钥。**取不到不算错**——本地模型往往不需要密钥。
///
/// **服务名用 Rust 侧的常量**，不用 `settings.llm.keyring_service`：
/// 那个字段前端可写，照它取就等于允许 webview 把密钥写进任意凭据条目。
/// 前端只能配**条目名**（`keyring_user`）。
fn api_key(settings: &Settings) -> Option<String> {
    match keyring::get_secret(DEFAULT_KEYRING_SERVICE, &settings.llm.keyring_user) {
        Ok(k) if !k.trim().is_empty() => Some(k),
        Ok(_) => None,
        Err(e) => {
            tracing::debug!(error = %e, "读取模型密钥失败，按「没有密钥」处理");
            None
        }
    }
}

/// 问单日闸门 + 落一条 queued 任务记录。
///
/// **顺序是这条函数存在的全部理由**：闸门在**创建任务记录之前**——
/// 超限时连一条任务记录都不留，界面上的任务列表不会多出一条「没跑成」，
/// 用户也不会以为模型被叫过了。
///
/// **为什么不分开放回两个命令里**：分开放的话，下次改代码就可能把顺序颠倒，
/// 而那样的 bug 只有真超了配额才看得见。
///
/// **`label` 是给人看的用途名**（`BUDGET_USAGE_LABEL`），拼进错误文案里；
/// `job_name` 是**计数的口径**（两种都是 `generate_article`——成本闸门数的是
/// 「今天发出去几次模型请求」，整篇生成与局部重写都得算）。
///
/// **文案里的用途名必须与计数口径一致**：两条路径共用一个计数桶，
/// 文案却说「重写」的话，用户会以为重写另有额度。
///
/// **抽成独立函数是为了能单测**：命令要 `AppHandle`，单测驱动不了；
/// 而「超限时不留任务记录」这条**零覆盖**的话，把闸门挪到建任务之后
/// 不会有任何测试变红。
async fn create_generate_task(
    pool: &DbPool,
    job_name: &'static str,
    ctx: &'static str,
    max_per_day: i64,
    label: &str,
) -> Result<TaskRun, String> {
    // **闸门先问**：超限直接拒绝，**一个模型请求都不发**。
    //
    // 计数用的是 `started_at`——排队中的任务不计入（它还没消耗调用）。
    let p = pool.clone();
    let job_owned = job_name.to_string();
    let label_owned = label.to_string();
    tokio::task::spawn_blocking(move || {
        let c = conn(&p)?;
        task_run::ensure_daily_budget(&c, &job_owned, max_per_day, &label_owned)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("统计今日生成次数", &e))??;

    // **闸门放行之后**才建任务记录——前端马上就能看到「任务已创建」。
    job::start_task(pool, job_name, ctx).await
}

/// 读素材（可选）并**校验归属**。
///
/// **为什么校验归属**：不校验的话，用户可以拿 B 人设的素材去生成 A 人设的文章——
/// 落库的 `article.ip_id` 是 A、`material_id` 却指向 B，
/// 素材的「被用过次数」也算到 B 头上。
///
/// **为什么在这里（而不是落库时）校验**：在这里报错**一个模型请求都不发**。
/// 放到落库那一步的话，用户已经等了一百多秒，最后只换来一句「素材不属于该人设」。
///
/// **抽成独立函数是为了能单测**（命令要 `AppHandle`）。
async fn load_material_for(
    pool: &DbPool,
    ip_id: i64,
    material_id: Option<i64>,
) -> Result<Option<Material>, String> {
    let Some(id) = material_id else {
        return Ok(None);
    };
    let p = pool.clone();
    let material = tokio::task::spawn_blocking(move || {
        let c = conn(&p)?;
        material_store::get(&c, id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取素材", &e))??;
    if material.ip_id != ip_id {
        return Err("素材不属于该人设".to_string());
    }
    Ok(Some(material))
}

/// 发起一次生成。**立刻返回**任务记录，实际生成在后台跑。
///
/// **单日调用闸门在这里**：超限直接拒绝，**一个请求都不发**。
#[tauri::command]
pub async fn generate_article(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    material_id: Option<i64>,
) -> Result<TaskRun, String> {
    let pool = state.db().clone();
    let settings = state.settings()?;

    // **先确认人设还在**：否则生成会白跑一百多秒，最后什么也没落库。
    let profile = tauri::async_runtime::spawn_blocking({
        let p = pool.clone();
        move || ip_profile::get(&p, ip_id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取人设", &e))??;

    // 素材（可选）——**顺带校验归属**（不是这个人设的素材直接拒绝）。
    let material = load_material_for(&pool, ip_id, material_id).await?;

    let options = prompt::PromptOptions {
        directives: None,
        topic: material.as_ref().map(|m| m.title.as_str()),
        material_summary: material
            .as_ref()
            .and_then(|m| m.summary.as_deref().or(m.content.as_deref())),
    };
    let req = generate::build_request(
        &profile,
        &options,
        &settings.llm.model,
        settings.llm.temperature as f64,
        settings.max_tokens_per_article as i64,
    );

    let generator: Arc<dyn TextGenerator> = Arc::new(OpenAiCompatClient::new(
        settings.llm.base_url.clone(),
        api_key(&settings),
        settings.llm.timeout_secs,
    )?);

    // **闸门 + 建任务记录**（顺序由这个函数保证）。
    let task = create_generate_task(
        &pool,
        JOB_GENERATE,
        "创建生成任务",
        settings.max_calls_per_day as i64,
        BUDGET_USAGE_LABEL,
    )
    .await?;

    let work_pool = pool.clone();
    let task_id = task.id;
    let emit_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            let _ = emit_app.emit(job::PROGRESS_EVENT, p);
        });
        let emit_app2 = app.clone();
        let chunk_sink: ChunkSink = Arc::new(move |delta: &str| {
            let _ = emit_app2.emit(
                STREAM_EVENT,
                StreamChunk {
                    task_id,
                    article_id: None,
                    delta: delta.to_string(),
                    done: false,
                },
            );
        });
        // 同一个出口克隆一份给守卫用：`ProgressSink` 是 `Arc`，
        // 克隆的是指针，两边发的是同一条通道。
        let panic_sink = sink.clone();
        let guard_pool = work_pool.clone();
        let body_pool = work_pool.clone();
        let body_sink = sink.clone();
        // **完成回执的出口**：流式终态那一块 + 完整回执。
        //
        // **做成注入的 sink**（而不是在命令里直接 emit）是为了让
        // 「ready 先于终态进度」这个**顺序**能被单测钉住——
        // 前端靠这个顺序区分成功与失败（终态进度只说「生成失败」，不带详情）。
        let emit_app3 = app.clone();
        let ready_sink: ReadySink = Arc::new(move |ready: &ArticleReady| {
            let _ = emit_app3.emit(
                STREAM_EVENT,
                StreamChunk {
                    task_id,
                    article_id: Some(ready.article.id),
                    delta: String::new(),
                    done: true,
                },
            );
            let _ = emit_app3.emit(READY_EVENT, ready.clone());
        });
        job::run_guarded(
            guard_pool,
            JOB_GENERATE,
            task_id,
            async move {
                let outcome = run_generate_job(
                    GenerateInput {
                        pool: body_pool.clone(),
                        generator,
                        profile,
                        req,
                        target: Target::NewArticle { material_id },
                        task_id,
                    },
                    body_sink,
                    chunk_sink,
                    ready_sink,
                )
                .await;
                if let Err(e) = outcome {
                    tracing::error!(error = %e, "生成失败");
                }
            },
            panic_sink,
        )
        .await;
    });

    Ok(task)
}

/// 局部重写：把文章里选中的一段改写掉，**回填原文章**。
///
/// **区间是 UTF-16 下标**（前端原生下标），后端换算成字节下标再切片。
///
/// **不做成流式**：整篇生成要流式是因为它慢（上百秒）；
/// 局部重写只出一小段，前端一个 loading 就够了，多一套流式协议不值当。
#[tauri::command]
pub async fn regenerate_section(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    id: i64,
    start: usize,
    end: usize,
) -> Result<TaskRun, String> {
    let pool = state.db().clone();
    let settings = state.settings()?;

    if start > end {
        return Err("选区起点不能大于终点".to_string());
    }

    // 把文章、选中的原文、人设一起取出来。
    let (profile, article, selected) =
        tauri::async_runtime::spawn_blocking({
            let p = pool.clone();
            move || {
                let c = conn(&p)?;
                let article = article_store::get(&c, id)?;
                let profile = ip_profile::get(&p, article.ip_id)?;
                // **换算越界要报错，不许 panic**：前端下标与后端正文对不上时，
                // 直接切片会切在字符中间。
                let s = generate::utf16_to_byte_offset(&article.content_md, start)
                    .ok_or_else(|| "选区起点不在正文范围内，请重新选中".to_string())?;
                let e = generate::utf16_to_byte_offset(&article.content_md, end)
                    .ok_or_else(|| "选区终点不在正文范围内，请重新选中".to_string())?;
                let selected = article.content_md[s..e].to_string();
                Ok::<_, String>((profile, article, selected))
            }
        })
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取待改写的文章", &e))??;

    let req = build_rewrite_request(&profile, &article, &selected, &settings);

    let generator: Arc<dyn TextGenerator> = Arc::new(OpenAiCompatClient::new(
        settings.llm.base_url.clone(),
        api_key(&settings),
        settings.llm.timeout_secs,
    )?);

    // **闸门 + 建任务记录**（顺序由这个函数保证）。
    //
    // **局部重写也要问闸门**：它同样是一次真实的上百秒模型请求。
    // 不问的话，用户可以无限次点「重写这一段」，而闸门一次都不拦；
    // 每点一次反而把「今日生成次数」推高，把**后续的整篇生成**挡在门外。
    let task = create_generate_task(
        &pool,
        JOB_GENERATE,
        "创建重写任务",
        settings.max_calls_per_day as i64,
        BUDGET_USAGE_LABEL,
    )
    .await?;

    let work_pool = pool.clone();
    let task_id = task.id;
    let emit_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            let _ = emit_app.emit(job::PROGRESS_EVENT, p);
        });
        let panic_sink = sink.clone();
        let guard_pool = work_pool.clone();
        let body_pool = work_pool.clone();
        let body_sink = sink.clone();
        // **局部重写也发完成回执**：前端靠它把改写后的文章换上去。
        // 不发流式分片——重写只出一小段，前端一个 loading 就够了。
        let emit_app2 = app.clone();
        let ready_sink: ReadySink = Arc::new(move |ready: &ArticleReady| {
            let _ = emit_app2.emit(READY_EVENT, ready.clone());
        });
        job::run_guarded(
            guard_pool,
            JOB_GENERATE,
            task_id,
            async move {
                let outcome = run_generate_job(
                    GenerateInput {
                        pool: body_pool.clone(),
                        generator,
                        profile,
                        req,
                        target: Target::Section(SectionEdit {
                            article_id: id,
                            start,
                            end,
                            selected,
                        }),
                        task_id,
                    },
                    body_sink,
                    Arc::new(|_: &str| {}),
                    ready_sink,
                )
                .await;
                if let Err(e) = outcome {
                    tracing::error!(error = %e, "局部重写失败");
                }
            },
            panic_sink,
        )
        .await;
    });

    Ok(task)
}

/// 取消一次生成。
///
/// **只是打标记**：真正停下来要等模型吐完当前这一块——
/// 一次 `await` 中途强行砍掉 SSE 流会漏掉半个响应，
/// 那种「取消」反而更容易留下半截文章。
///
/// **要校验**：取消一个**不存在**的任务、或一个**已经结束**的任务，
/// 都是没意义的操作——而且若照单全收地打上标记，那个标记会**永远留在集合里**
/// （没有任务体会来清它）。
///
/// **前端参数不变**：只传 `{ taskId }`；`state` 由 Tauri 注入。
#[tauri::command]
pub async fn cancel_generate(
    state: tauri::State<'_, AppState>,
    task_id: i64,
) -> Result<(), String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || cancel_task(&pool, task_id))
        .await
        .map_err(|e| crate::error::blocked_task_failed("取消任务", &e))?
}

/// 校验并打上取消标记。**收 `DbPool`**（不是 `AppState`）是为了能单测。
fn cancel_task(pool: &DbPool, task_id: i64) -> Result<(), String> {
    cancel_task_with(pool, task_id, task_run::get)
}

/// 取消的实现。**「读任务行」这一步是可注入的**。
///
/// **为什么要能注入**：第二道终态校验守的是**竞态**——
/// 「第一次读时任务还在跑，插标记的这几毫秒里它跑完了」。
/// 那个场景在真实时间线上**没法稳定复现**（跑得慢一点、慢一点就过去了），
/// 只能靠**注入一个每次返回不同结果的 reader**（第一次 `running`、
/// 第二次 `success`）来钉死。
/// 仓库里已有同样的做法（`job::TaskResultWriter` / `real_task_result_writer()`）。
///
/// **三步，顺序有讲究**：
/// 1. 读任务行。不存在 → 拒绝（用户点错了一个任务）。
/// 2. 状态已是终态（`success` / `failed`）→ 拒绝（它已经跑完了，取消没有意义）。
/// 3. 打上取消标记；**再读一次**任务行——任务可能刚好在这两步之间跑完了。
///    这时把标记**拿掉**并拒绝：标记留着的话，没有任务体会来清它。
fn cancel_task_with(
    pool: &DbPool,
    task_id: i64,
    read: impl Fn(&DbConn, i64) -> Result<TaskRun, String>,
) -> Result<(), String> {
    let c = conn(pool)?;
    let row = read(&c, task_id).map_err(map_task_read_error)?;
    if is_terminal_status(&row.status) {
        return Err("任务已经结束，无需取消".to_string());
    }

    mark_cancelled(task_id);
    // **守卫是武装着的**：下面**任何一条**退出路径（读失败、任务已结束）
    // 都会在析构时把标记清掉——没有任务体会来清它（它可能已经结束了），
    // 留着就是**永久泄漏**（集合只进不出）。
    let mut guard = CancelMark::new(task_id);

    // **再读一次**：任务可能刚好在这两步之间跑完了。
    let again = read(&c, task_id).map_err(map_task_read_error)?;
    if is_terminal_status(&again.status) {
        // 守卫析构 → 标记被清掉（不用手写 `clear_cancelled`）。
        return Err("任务已经结束，无需取消".to_string());
    }
    // **取消成功**：标记要**留给任务体**去消费——解除武装，析构时不清。
    guard.disarm();
    Ok(())
}

/// 把「读任务行」的失败翻成用户可见文案。
///
/// **「不存在」与「数据库正忙」必须分开**：前者是用户点错了，
/// 后者是数据库的问题——混成一句话会让用户去查错方向。
///
/// **⚠ 依赖 `task_run::ERR_NOT_FOUND` 的文案**：domain 层改了那个常量，
/// 这里就会**静默地不再匹配**——于是「任务不存在」原样透给用户
/// （而不是「任务不存在或已被清理」），而且**没有任何测试会红**。
/// **两处必须一起改**：`domain/task_run.rs` 的 `ERR_NOT_FOUND` 与这里的比对。
fn map_task_read_error(msg: String) -> String {
    if msg == task_run::ERR_NOT_FOUND {
        "任务不存在或已被清理".to_string()
    } else {
        msg
    }
}

/// 这个状态是不是**终态**（跑完了，再取消没有意义）。
fn is_terminal_status(status: &str) -> bool {
    status == task_run::STATUS_SUCCESS || status == task_run::STATUS_FAILED
}

/// 列出某人设的文章。
#[tauri::command]
pub async fn list_articles(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    status: Option<String>,
    limit: Option<i64>,
) -> Result<Vec<Article>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = conn(&pool)?;
        article_store::list(&c, ip_id, status.as_deref(), limit)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取文章列表", &e))?
}

/// 读一篇文章。
#[tauri::command]
pub async fn get_article(state: tauri::State<'_, AppState>, id: i64) -> Result<Article, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = conn(&pool)?;
        article_store::get(&c, id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取文章", &e))?
}

/// 保存草稿。
///
/// **禁用词在这里二次校验并拒绝**：生成时只是**标红**（照常落库），
/// 真正拦住的是保存这一步——「改之前存不进去」。
#[tauri::command]
pub async fn save_draft(
    state: tauri::State<'_, AppState>,
    id: i64,
    title: String,
    content_md: String,
) -> Result<Article, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = conn(&pool)?;
        let article = article_store::get(&c, id)?;
        let profile = ip_profile::get(&pool, article.ip_id)?;

        // **二次校验禁用词**：命中就拒绝保存。
        let hits = qc::banned_hits(&profile, &content_md);
        if !hits.is_empty() {
            return Err(qc::blocked_message(&hits));
        }

        let history = article_store::history_contents(&c, article.ip_id, id, 20)?;
        let report = qc::check(&qc::QcInput {
            profile: &profile,
            title: &title,
            content: &content_md,
            history: &history,
        });
        let note = serde_json::to_string(&report).map_err(|e| {
            tracing::error!(error = %e, "序列化质检报告失败");
            "序列化质检报告失败".to_string()
        })?;
        article_store::update_draft(
            &c,
            id,
            &title,
            &content_md,
            report.words,
            Some(&note),
            report.sim_score,
        )
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("保存草稿", &e))?
}

/// 拼「局部重写」的提示词。
///
/// **只把选中那一段给模型**：整篇给过去，模型会把没选中的地方也重写一遍——
/// 用户选三句话，结果整段被推翻。
///
/// **系统段用的是 `REWRITE_SYSTEM` 而不是 `GENERATE_SYSTEM`**：
/// 后者说的是「只输出标题与正文」，与这里要的「只输出这一段正文」**打架**——
/// 模型有一半的可能会听系统段的话多吐一行标题，
/// 而那一行标题会被原样插进文章正文里。
fn build_rewrite_request(
    profile: &IpProfile,
    article: &Article,
    selected: &str,
    settings: &Settings,
) -> LlmRequest {
    let user = format!(
        "以下是这篇文章里的一段，请**只重写这一段**，保持人设与语气，不要加标题、不要解释：\n\n{selected}\n\n文章标题：{}\n人设：{}",
        article.title, profile.persona
    );
    LlmRequest {
        system: generate::REWRITE_SYSTEM.to_string(),
        user,
        model: settings.llm.model.clone(),
        temperature: settings.llm.temperature as f64,
        max_tokens: settings.max_tokens_per_article as i64,
    }
}

/// 跑一次生成：标记开始 → 调模型 → 质检 → 落库 → 收尾。
///
/// **不依赖 Tauri**：进度出口与流式出口都是注入的 sink，
/// 所以这段编排能被单测直接驱动。
///
/// **因此这里不许出现 `tauri::` 符号**：需要挪到别的线程上跑就用
/// `tokio::task::spawn_blocking`（`commands::job` 里也是这么约定的）。
async fn run_generate_job(
    input: GenerateInput,
    sink: ProgressSink,
    chunk_sink: ChunkSink,
    on_ready: ReadySink,
) -> Result<ArticleReady, String> {
    let GenerateInput {
        pool,
        generator,
        profile,
        req,
        target,
        task_id,
    } = input;
    // **取消标记的清理守卫**：任务体结束（**含 panic 展开**）时自动清掉。
    //
    // **为什么放在这里而不是命令的闭包里**：那个闭包要 `AppHandle` 驱不动，
    // 测试**碰不到**——守卫放在这里，创建它的这条路径**才测得到**
    // （把这一行删掉，现在有的测试就会红）。
    let _cancel_mark = CancelMark::new(task_id);
    // 标记开始执行。**写失败不能吞**：吞了这条任务会一直停在「排队中」。
    // 但它**不致命**——后面的 `write_task_result` 会把终态写进去。
    if let Err(e) = job::mark_task_running(pool.clone(), task_id).await {
        tracing::error!(error = %e, "标记生成任务开始执行失败");
    }
    sink(Progress {
        job: JOB_GENERATE.to_string(),
        task_id,
        pct: 5,
        msg: "正在生成".to_string(),
        done: false,
    });

    let raw = match generator.generate(req, chunk_sink).await {
        Ok(raw) => raw,
        Err(e) => {
            finish_task(
                &pool,
                task_id,
                task_run::STATUS_FAILED,
                &e,
                "生成失败",
                &sink,
            )
            .await;
            return Err(e);
        }
    };

    // **取消在拿到整篇之后才生效**：一次 `await` 中途砍流会漏掉半个响应。
    if is_cancelled(task_id) {
        let msg = "生成已取消".to_string();
        finish_task(
            &pool,
            task_id,
            task_run::STATUS_FAILED,
            &msg,
            "生成已取消",
            &sink,
        )
        .await;
        return Err(msg);
    }

    // **落库/回填失败也要把任务标成失败**。
    //
    // 少了这一段，这条任务会永远停在「执行中」——任务中心里看得见，
    // 但它既不是成功也不是失败，用户完全没法判断发生了什么。
    let ready = match store_result(&pool, &profile, &target, &raw, task_id).await {
        Ok(r) => r,
        Err(e) => {
            finish_task(
                &pool,
                task_id,
                task_run::STATUS_FAILED,
                &e,
                "生成失败",
                &sink,
            )
            .await;
            return Err(e);
        }
    };

    // **素材的「被用过次数」加一**：素材是消费的原料，
    // 用户要能从这个数看出哪条是主力素材。
    //
    // **加一失败不影响生成结果**：素材已经用过了，
    // 计数只是统计口径问题，不该让整次生成变成失败。
    if let Target::NewArticle {
        material_id: Some(id),
    } = &target
    {
        let _ = tokio::task::spawn_blocking({
            let p = pool.clone();
            let id = *id;
            move || {
                let c = conn(&p)?;
                material_store::bump_used_count(&c, id)
            }
        })
        .await;
    }

    let task_message = if ready.report.blocked {
        format!(
            "生成完成，共 {} 字，正文包含禁用词: {}",
            ready.report.words,
            ready.report.banned_hits.join("、")
        )
    } else {
        format!("生成完成，共 {} 字", ready.report.words)
    };
    // **先写任务行，再发回执，最后发终态进度**——
    // 顺序是有讲究的，见下面 `on_ready` 的说明。
    let written = write_task_result(&pool, task_id, task_run::STATUS_SUCCESS, &task_message).await;
    on_ready(&ready);
    // **写库失败时进度文案要带上「结果没记上」**——
    // 不能还报喜（用户会以为一切正常，而任务行其实停在 failed）。
    let progress_message = if written {
        "生成完成".to_string()
    } else {
        "生成完成（任务结果未能写入数据库）".to_string()
    };
    emit_terminal_progress(&sink, task_id, &progress_message);

    Ok(ready)
}

/// 落库或回填。**两种目标走两条路**，但对外是同一个结果形状。
async fn store_result(
    pool: &DbPool,
    profile: &IpProfile,
    target: &Target,
    raw: &str,
    task_id: i64,
) -> Result<ArticleReady, String> {
    match target {
        Target::NewArticle { material_id } => {
            store_new_article(pool, profile, *material_id, raw, task_id).await
        }
        Target::Section(edit) => rewrite_section(pool, profile, edit, raw, task_id).await,
    }
}

/// 把整篇生成的结果落成一篇新文章。
///
/// **同步的数据库调用整体搬进 `spawn_blocking`**：
/// 库被写锁占住时（`busy_timeout` 是 5 秒），直接跑在 tokio worker 线程上
/// 会**阻塞一个 worker 最长 5 秒**——那一段时间里这个 worker 什么也干不了。
async fn store_new_article(
    pool: &DbPool,
    profile: &IpProfile,
    material_id: Option<i64>,
    raw: &str,
    task_id: i64,
) -> Result<ArticleReady, String> {
    let (title, content) = generate::split_title_content(raw);
    if title.is_empty() {
        return Err("模型没有输出标题，请重试".to_string());
    }
    if content.is_empty() {
        return Err("模型没有输出正文，请重试".to_string());
    }
    let p = pool.clone();
    let profile = profile.clone();
    let title = title.clone();
    let content = content.clone();
    let (article, report) = tokio::task::spawn_blocking(move || {
        let c = conn(&p)?;
        // **素材归属再校验一次**（命令层已经校验过一遍）：
        // 这一层是**兜底**——将来别的入口调到这里时，不会把别人的素材挂到别人的人设上。
        if let Some(mid) = material_id {
            let m = material_store::get(&c, mid)?;
            if m.ip_id != profile.id {
                return Err("素材不属于该人设".to_string());
            }
        }
        // **历史正文**用来比相似度：新文章不能跟旧文章长得一模一样。
        let history = article_store::history_contents(&c, profile.id, 0, 20)?;
        generate::store_generated(&c, &profile, material_id, &title, &content, &history)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("落库生成的文章", &e))??;
    Ok(ArticleReady {
        task_id,
        article,
        report,
    })
}

/// 把局部重写的结果回填到原文章。
///
/// **同步的数据库调用整体搬进 `spawn_blocking`**（理由同 `store_new_article`）。
///
/// **重读文章 → 重新换算偏移 → 比对选区原文**：
/// 命令阶段用的是**当时**的正文，这十几秒里用户若又保存了草稿，
/// 被替换的就是**另一段文字**，而提示词里给的还是旧选区。
/// 比对的是**选区文本**（不是整篇正文、也不是长度）——精确、开销小。
async fn rewrite_section(
    pool: &DbPool,
    profile: &IpProfile,
    edit: &SectionEdit,
    raw: &str,
    task_id: i64,
) -> Result<ArticleReady, String> {
    // **解析模型输出**：优先按分隔符协议取正文，取不到才走保守的兜底。
    // **绝不「丢掉第一行」**——改写结果本来就常是一两行短句，
    // 那一行是内容，不是标题（详见 `generate::extract_rewrite_body`）。
    let replacement = generate::extract_rewrite_body(raw);
    if replacement.is_empty() {
        return Err("模型没有输出改写内容，请重试".to_string());
    }
    let p = pool.clone();
    let profile = profile.clone();
    let article_id = edit.article_id;
    let start = edit.start;
    let end = edit.end;
    let selected = edit.selected.clone();
    let replacement = replacement.clone();
    let (updated, report) = tokio::task::spawn_blocking(move || {
        let c = conn(&p)?;
        let article = article_store::get(&c, article_id)?;

        // **选区陈旧比对**：重读文章后重新换算偏移，再比文本。
        // 换算失败也是「文章被改过了」——正文变短了，原来的下标已经越界。
        let stale = || "文章已被修改，请重新选择要重写的段落".to_string();
        let s = generate::utf16_to_byte_offset(&article.content_md, start).ok_or_else(stale)?;
        let e = generate::utf16_to_byte_offset(&article.content_md, end).ok_or_else(stale)?;
        let current = &article.content_md[s..e];
        if current != selected {
            return Err(stale());
        }

        let new_content = generate::replace_utf16_range(&article.content_md, start, end, &replacement)?;

        // **改完要重新质检**：字数、结构、相似度都可能变了。
        let history = article_store::history_contents(&c, article.ip_id, article_id, 20)?;
        let report = qc::check(&qc::QcInput {
            profile: &profile,
            title: &article.title,
            content: &new_content,
            history: &history,
        });
        let note = serde_json::to_string(&report).map_err(|e| {
            tracing::error!(error = %e, "序列化质检报告失败");
            "序列化质检报告失败".to_string()
        })?;
        let updated = article_store::update_draft(
            &c,
            article_id,
            &article.title,
            &new_content,
            report.words,
            Some(&note),
            report.sim_score,
        )?;
        Ok::<_, String>((updated, report))
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("回填改写结果", &e))??;
    Ok(ArticleReady {
        task_id,
        article: updated,
        report,
    })
}

/// 给任务收尾：**失败路径**专用——写任务行 + 发终态进度。
///
/// **任务行**是错误文案（半角「: 」）；**进度文案不嵌错误详情**
/// （原因去任务中心看），所以两句话是分开的两个参数。
///
/// **成功路径不走这里**：成功要先发完成回执再发终态进度，
/// 顺序由 `run_generate_job` 自己排（见那里的说明）。
async fn finish_task(
    pool: &DbPool,
    task_id: i64,
    status: &str,
    task_message: &str,
    progress_message: &str,
    sink: &ProgressSink,
) {
    let written = write_task_result(pool, task_id, status, task_message).await;
    // **写库失败时要在进度文案里说清楚「结果没记上」**——
    // 不能还报喜（用户会以为一切正常，而任务行其实停在 failed）。
    // **不把原因拼进来**：原因是**错误文案**（半角冒号），
    // 拼进**进度文案**（全角冒号）会让同一条消息里两种冒号并存。
    let final_message = if written {
        progress_message.to_string()
    } else {
        format!("{progress_message}（任务结果未能写入数据库）")
    };
    emit_terminal_progress(sink, task_id, &final_message);
}

/// 只写任务行（**不发终态进度**）。
///
/// 返回 `true` = 写进去了；`false` = 写失败了（已尽力把任务标成失败）。
async fn write_task_result(pool: &DbPool, task_id: i64, status: &str, task_message: &str) -> bool {
    let writer = job::real_task_result_writer();
    write_task_result_with(pool, task_id, status, task_message, &writer).await
}

/// 只写任务行，**「写任务结果」这一步的写入口可注入**。
///
/// **为什么要能注入**：「写任务结果失败 → 再尽力标一次 failed」这条恢复路径
/// 用**同一个连接池造不出来**：
/// - `task_run::finish` 只在**行不存在**（或 SQL 报错）时失败；
/// - `task_run::finish_if_not_finished` 在行不存在时返回 `Ok(false)`——**不报错**。
///
/// 于是「第一次写报 `Err`、第二次写真的改到了行」在同一张库上**自然不可能发生**。
/// 把这一步做成**可替换的写入口**（生产传真实实现，测试传一个会失败的实现），
/// 这条路径才**测得到**。**生产行为不变**：生产传的就是原来那个实现。
///
/// **写失败时怎么办**：写不进去 → 那条任务会**永远停在 `running`**，
/// 而前端这边已经收到了「生成完成 / 生成失败」的回执——
/// 任务中心里那条任务会**一直转圈**，而且它还继续占着当天的调用计数。
/// 所以这里**再尽力**把它标成失败（用带守卫的 `finish_if_not_finished`，
/// 不会把已经成功的行改回失败）。
///
/// **口径**：原因写进**任务行**（错误文案，半角「: 」）；
/// **进度文案不嵌原因**（进度文案该用全角「：」，混用会一条消息里两种冒号）。
async fn write_task_result_with(
    pool: &DbPool,
    task_id: i64,
    status: &str,
    task_message: &str,
    writer: &TaskResultWriter,
) -> bool {
    let st = status.to_string();
    let msg = task_message.to_string();
    // `Arc::clone` 而不是 `writer.clone()`：后者的接收者是 `&Arc<..>`，
    // 克隆出来的是**引用**而不是那个 `Arc`（`Clone` 对 `&T` 也实现了）。
    let writer = Arc::clone(writer);
    let outcome = job::write_with_retry(
        pool.clone(),
        "写入任务结果",
        Arc::new(move |c: &DbConn| writer(c, task_id, &st, &msg)),
    )
    .await;
    match outcome {
        Ok(()) => true,
        Err(msg) => {
            tracing::error!(error = %msg, "写入生成任务结果失败");
            // **原因写进任务行**：任务行是**错误文案**（半角冒号），
            // 原因本身也是错误文案（半角冒号）——同一条里口径一致。
            let failure = format!("任务结果未能写入数据库: {msg}");
            // 状态写不进去 → 这条任务会永远停在 running。
            // **再尽力把它标成失败**：这一次写**也可能**失败（库真的坏了）——
            // 库彻底坏掉时，那条行**就是**会停在 running，所以这里只能说「尽力」。
            let _ = job::write_with_retry(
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
            false
        }
    }
}

/// 发终态进度。
fn emit_terminal_progress(sink: &ProgressSink, task_id: i64, progress_message: &str) {
    sink(Progress {
        job: JOB_GENERATE.to_string(),
        task_id,
        pct: 100,
        msg: progress_message.to_string(),
        done: true,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::llm::TextGenerator;
    use std::future::Future;
    use std::pin::Pin;
    // **名字是 `Ordering`，不是 `AtomicOrdering`**——标准库里没有后者。
    use std::sync::atomic::{AtomicI64, Ordering};

    /// **测试用的任务 id 发放器**。
    ///
    /// **从 9101 开始、全局递增**——保证同一个进程里任何两个测试拿到的 id
    /// 都不相同。
    ///
    /// **为什么必须唯一**：取消标记（`cancelled_tasks`）是**进程全局**的、
    /// 按 task id 索引；而每个测试的临时库都**从 1 开始编号**。
    /// 撞号时，A 测试插进去的取消标记会让 B 测试的作业**提前收场**
    /// （报「生成已取消」而不是本来该报的错），测试于是变成 **flaky** 的。
    ///
    /// **实测**：不修的时候，连跑 50 次会偶发失败（见补丁包 F 的汇报）。
    static NEXT_TEST_TASK_ID: AtomicI64 = AtomicI64::new(9101);

    /// 领一个**全局唯一**的任务 id。
    fn next_test_task_id() -> i64 {
        NEXT_TEST_TASK_ID.fetch_add(1, Ordering::SeqCst)
    }

    /// **假模型**：不联网，按预设的片段吐出正文。
    struct FakeGenerator {
        /// 依次吐出的片段。
        chunks: Vec<String>,
        /// 吐完之后返回的整体正文。
        full: String,
        /// 失败时返回这句话（`None` 表示成功）。
        fail: Option<String>,
    }

    impl FakeGenerator {
        fn ok(full: &str) -> Self {
            Self {
                chunks: vec![full.to_string()],
                full: full.to_string(),
                fail: None,
            }
        }

        fn failing(msg: &str) -> Self {
            Self {
                chunks: vec![],
                full: String::new(),
                fail: Some(msg.to_string()),
            }
        }
    }

    impl TextGenerator for FakeGenerator {
        fn generate(
            &self,
            _req: LlmRequest,
            on_chunk: ChunkSink,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
            Box::pin(async move {
                if let Some(msg) = &self.fail {
                    return Err(msg.clone());
                }
                for c in &self.chunks {
                    on_chunk(c);
                }
                Ok(self.full.clone())
            })
        }
    }

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    fn seed_profile(pool: &DbPool) -> IpProfile {
        let p = IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            catchphrases: Some("一起交流".into()),
            banned_words: Some("最好".into()),
            ..Default::default()
        };
        ip_profile::save(pool, &p).expect("建人设")
    }

    /// 一篇能过质检的正文。
    fn good_body() -> String {
        "小步快跑，才是稳稳的进步。\n### 一、先想清楚问题\n### 二、再动手实现\n### 三、回头复盘\n欢迎在评论区留言，一起交流、共同成长！\n".to_string()
    }

    /// 事件日志：把「回执」与「进度」按**发生顺序**记在一起。
    ///
    /// **顺序本身就是被测的东西**：成功时必须**先回执、后终态进度**。
    /// 前端靠这个顺序区分成功与失败（终态进度不带详情）。
    ///
    /// 条目格式：`ready` / `progress:<文案>` / `progress-done:<文案>`。
    #[derive(Clone)]
    struct EventLog {
        entries: Arc<Mutex<Vec<String>>>,
    }

    impl EventLog {
        fn new() -> Self {
            Self {
                entries: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn push(&self, tag: &str) {
            self.entries.lock().expect("锁日志").push(tag.to_string());
        }

        fn tags(&self) -> Vec<String> {
            self.entries.lock().expect("锁日志").clone()
        }

        /// 最后一条终态进度的文案。
        fn last_terminal_progress(&self) -> String {
            let entries = self.entries.lock().expect("锁日志");
            let last = entries
                .iter()
                .rfind(|t| t.starts_with("progress-done:"))
                .expect("应有终态进度")
                .clone();
            last.trim_start_matches("progress-done:").to_string()
        }
    }

    /// 造一对出口：回执出口与进度出口，**都记进同一份日志**。
    fn sinks(log: &EventLog) -> (ReadySink, ProgressSink) {
        let l1 = log.clone();
        let ready: ReadySink = Arc::new(move |_r: &ArticleReady| l1.push("ready"));
        let l2 = log.clone();
        let progress: ProgressSink = Arc::new(move |p: Progress| {
            if p.done {
                l2.push(&format!("progress-done:{}", p.msg))
            } else {
                l2.push(&format!("progress:{}", p.msg))
            }
        });
        (ready, progress)
    }

    /// 造一个任务行（`run_generate_job` 不会自己建任务）。
    ///
    /// **id 必须由调用方指定**：见 [`next_test_task_id`] 的说明——
    /// 每个测试的临时库都从 1 开始编号，而取消标记是**进程全局**的、
    /// 按 task id 索引，撞号会让测试变成 flaky 的。
    fn seed_task(pool: &DbPool, id: i64) -> i64 {
        let c = conn(pool).expect("取连接");
        task_run::start_with_id(&c, id, JOB_GENERATE).expect("创建任务").id
    }

    /// **生成成功**：正文落库、质检报告也落库、任务行记成功。
    #[tokio::test]
    async fn a_successful_generation_stores_the_article_and_the_report() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool, next_test_task_id());
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok(&format!(
            "幂等设计三问\n\n{}",
            good_body()
        )));

        let req = generate::build_request(
            &p,
            &prompt::PromptOptions::default(),
            "qwen3:14b",
            0.7,
            4096,
        );
        let ready = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p,
                req,
                target: Target::NewArticle { material_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect("生成");

        assert_eq!(ready.article.status, "draft", "生成出来就是草稿");
        assert_eq!(ready.article.title, "幂等设计三问");
        assert!(ready.article.quality_note.is_some(), "应存质检报告");
        assert!(!ready.report.blocked, "不该命中禁用词");

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(row.status, task_run::STATUS_SUCCESS, "任务应成功");
    }

    /// **回执必须先于终态进度**。
    ///
    /// 前端靠「有没有收到回执」判断这次生成是成是败——
    /// 终态进度只说「生成完成」/「生成失败」，**不带详情**。
    /// 要是终态进度先到，前端会在回执到达前就把这次生成判成失败，
    /// 然后把回执丢掉：用户看到「失败了」，可文章其实好好地躺在库里。
    #[tokio::test]
    async fn the_ready_receipt_precedes_the_terminal_progress() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool, next_test_task_id());
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok(&format!(
            "幂等设计三问\n\n{}",
            good_body()
        )));

        let req = generate::build_request(
            &p,
            &prompt::PromptOptions::default(),
            "qwen3:14b",
            0.7,
            4096,
        );
        run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p,
                req,
                target: Target::NewArticle { material_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect("生成");

        let tags = log.tags();
        let ready_at = tags.iter().position(|t| t == "ready").expect("应有回执");
        let done_at = tags
            .iter()
            .position(|t| t.starts_with("progress-done"))
            .expect("应有终态进度");
        assert!(
            ready_at < done_at,
            "回执必须先于终态进度，实际顺序: {tags:?}"
        );
    }

    /// **终态进度不许嵌错误详情**：失败原因只进任务行。
    #[tokio::test]
    async fn a_failed_generation_keeps_the_reason_in_the_task_row_only() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool, next_test_task_id());
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::failing("模型服务返回状态码 400"));

        let req = generate::build_request(
            &p,
            &prompt::PromptOptions::default(),
            "qwen3:14b",
            0.7,
            4096,
        );
        let err = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p,
                req,
                target: Target::NewArticle { material_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect_err("应失败");

        assert!(err.contains("400"), "错误本身要如实返回，实际: {err}");

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(row.status, task_run::STATUS_FAILED, "任务应失败");
        let msg = row.message.as_deref().expect("失败任务应有说明");
        assert!(msg.contains("400"), "原因要进任务行，实际: {msg}");

        // **失败时没有回执**：前端据此判定失败。
        assert!(
            !log.tags().iter().any(|t| t == "ready"),
            "失败不该有回执，实际: {:?}",
            log.tags()
        );

        // **终态进度只说「生成失败」，不带详情**。
        let terminal = log.last_terminal_progress();
        assert_eq!(terminal, "生成失败", "进度文案不该嵌错误详情");
        assert!(
            !terminal.contains("400"),
            "原因只进任务行，进度文案里不该有，实际: {terminal}"
        );
    }

    /// **命中禁用词的文章照常落库**，但质检报告标红。
    #[tokio::test]
    async fn a_blocked_article_is_stored_and_flagged() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool, next_test_task_id());
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok(&format!(
            "标题\n\n这里写了最好两个字\n{}",
            good_body()
        )));

        let req = generate::build_request(
            &p,
            &prompt::PromptOptions::default(),
            "qwen3:14b",
            0.7,
            4096,
        );
        let ready = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p,
                req,
                target: Target::NewArticle { material_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect("生成");

        assert!(ready.report.blocked, "应命中禁用词");
        assert_eq!(ready.article.status, "draft", "仍是草稿");
    }

    // ------------------------------------------------------------------
    // 以下是 Task 9 代码质量审查（补丁包 E）带进来的用例。
    // ------------------------------------------------------------------

    /// **闸门超限时，不许留下任何任务记录**。
    ///
    /// **这条守的是「闸门与建任务记录的顺序」**：闸门放在建任务之后的话，
    /// 界面上会多出一条「没跑成」的任务，用户以为模型被叫了、其实没有，
    /// 白白心疼一次配额。
    ///
    /// **为什么现有 4 条用例都杀不掉这个变异**：它们全都跑在「此刻」——
    /// 额度没被用尽，闸门永远放行。把闸门与建任务**对调**，
    /// 这 4 条照样全绿。只有「额度用尽」这一条能把差别显出来。
    #[tokio::test]
    async fn the_daily_budget_blocks_before_a_task_record_is_created() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        // 额度 1 次，先用掉它（`mark_running` 之后才开始计数）。
        let used = task_run::start(&c, JOB_GENERATE).expect("创建任务");
        task_run::mark_running(&c, used.id).expect("标记运行");
        let before = task_run::list(&c, Some(100)).expect("列任务").len();

        let err = create_generate_task(&pool, JOB_GENERATE, "创建生成任务", 1, BUDGET_USAGE_LABEL)
            .await
            .expect_err("额度用尽时应该被拦住");
        assert!(
            err.contains("今日生成与重写次数已达上限"),
            "错误文案应说清是今日次数超限，实际: {err}"
        );

        let after = task_run::list(&c, Some(100)).expect("列任务").len();
        assert_eq!(
            after, before,
            "超限时不该留下任务记录（闸门必须在建任务记录之前）"
        );
    }

    /// **闸门放行时，任务记录照常建**（对照上一条）。
    ///
    /// 只钉「拦住」那一侧的话，把闸门改成「永远拒绝」也能过——
    /// 那会让生成功能整个不能用。
    #[tokio::test]
    async fn a_task_record_is_created_when_the_budget_allows_it() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let before = task_run::list(&c, Some(100)).expect("列任务").len();

        let task = create_generate_task(&pool, JOB_GENERATE, "创建生成任务", 5, BUDGET_USAGE_LABEL)
            .await
            .expect("额度够时应该放行");
        assert_eq!(task.status, task_run::STATUS_QUEUED, "新任务是排队中");

        let after = task_run::list(&c, Some(100)).expect("列任务").len();
        assert_eq!(after, before + 1, "放行时应该建一条任务记录");
    }

    /// **局部重写也要问闸门**。
    ///
    /// 局部重写同样是一次真实的上百秒模型请求——不问闸门的话，
    /// 用户可以无限次点「重写这一段」，而闸门一次都不拦。
    ///
    /// **文案里说的是「生成与重写」**：两条路径共用 `generate_article`
    /// 这一个计数桶，用户看到的额度就是那一个。
    #[tokio::test]
    async fn a_section_rewrite_also_asks_the_daily_budget() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let used = task_run::start(&c, JOB_GENERATE).expect("创建任务");
        task_run::mark_running(&c, used.id).expect("标记运行");
        let before = task_run::list(&c, Some(100)).expect("列任务").len();

        let err = create_generate_task(&pool, JOB_GENERATE, "创建重写任务", 1, BUDGET_USAGE_LABEL)
            .await
            .expect_err("额度用尽时重写也应该被拦住");
        assert!(
            err.contains("今日生成与重写次数已达上限"),
            "错误文案应说清是今日次数超限，实际: {err}"
        );
        let after = task_run::list(&c, Some(100)).expect("列任务").len();
        assert_eq!(after, before, "重写被拦住时也不该留下任务记录");
    }

    /// **写任务结果失败 → 任务行必须落到 `failed`**。
    ///
    /// 以前 `write_task_result` 用 `let _ = ...` 把错误**整个吞掉**：
    /// 两次重试都失败时，任务行停在 `running`，而前端已经收到了完成回执——
    /// 任务中心里那条任务会**一直转圈**，而且它还继续占着当天的调用计数。
    ///
    /// **怎么造出「写不进去」**：注入一个**必定失败**的写入口，
    /// 而随后的「标 failed」走**真实**的库（同池造不出这个差别，
    /// 理由见 `job::TaskResultWriter` 的注释）。
    #[tokio::test]
    async fn a_failed_task_result_write_still_marks_the_task_failed() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_GENERATE).expect("创建任务");

        let failing: TaskResultWriter = Arc::new(
            |_c: &DbConn, _task_id: i64, _status: &str, _message: &str| {
                Err("注入的失败: 模拟写任务结果失败".to_string())
            },
        );

        let written = write_task_result_with(
            &pool,
            task.id,
            task_run::STATUS_SUCCESS,
            "生成完成，共 12 字",
            &failing,
        )
        .await;
        assert!(!written, "写失败时该返回 false（调用方据此改进度文案）");

        let rows = task_run::list(&c, Some(100)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task.id).expect("任务行");
        assert_eq!(
            row.status,
            task_run::STATUS_FAILED,
            "写任务结果失败后，应尽力把任务标成失败（而不是永远停在 running）"
        );
        let msg = row.message.as_deref().expect("失败任务应有说明");
        assert!(
            msg.starts_with("任务结果未能写入数据库: "),
            "任务行应写明结果没记上（错误文案用半角冒号），实际: {msg}"
        );
        // **不许出现全角冒号**：任务行是**错误文案**，分句冒号一律半角。
        //
        // 这条**不是**「含半角冒号」——那一条已被上面那句
        // `starts_with("任务结果未能写入数据库: ")` **完全蕴含**，恒真、测不出任何东西。
        // 有区分度的是**反向**断言：任务行里不该混进全角「：」。
        assert!(
            !msg.contains('：'),
            "任务行是错误文案，分句冒号应是半角，不该出现全角，实际: {msg}"
        );
    }

    /// **写任务结果成功时，任务行按写入的内容落终态**（对照上一条）。
    ///
    /// 只钉「失败」那一侧的话，把整段兜底逻辑删掉也能过——
    /// 那会让**每一次**成功的生成都变成失败。
    #[tokio::test]
    async fn a_successful_task_result_write_keeps_the_status() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_GENERATE).expect("创建任务");

        let writer = job::real_task_result_writer();
        let written = write_task_result_with(
            &pool,
            task.id,
            task_run::STATUS_SUCCESS,
            "生成完成，共 12 字",
            &writer,
        )
        .await;
        assert!(written, "写成功时该返回 true");

        let rows = task_run::list(&c, Some(100)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task.id).expect("任务行");
        assert_eq!(row.status, task_run::STATUS_SUCCESS, "任务应成功");
        assert_eq!(
            row.message.as_deref(),
            Some("生成完成，共 12 字"),
            "任务行文案应如实写进去"
        );
    }

    /// **取消标记在任务体结束后必须被清掉**。
    ///
    /// **集合不能只进不出**：标记留着的话，集合单调增长，
    /// 而且那个 id 会被**永远**判成「已取消」。
    ///
    /// **这条守的是「守卫活到任务体结束」**：以前清标记靠任务体里一句手写的
    /// `clear_cancelled`——任务体 **panic** 时那句话根本跑不到，
    /// 标记就永远留下了。
    #[tokio::test]
    async fn the_cancel_mark_is_cleared_when_the_task_body_finishes() {
        // **用专门的 id 段（8001）**：这些用例在同一个进程里**并行**跑，
        // 共用同一个全局集合——共用 id 会互相干扰。
        // **不许用 9101 那一段**：那是 `next_test_task_id` 的号段，
        // 别的用例的作业正跑在那些 id 上。
        let task_id = 8001i64;
        mark_cancelled(task_id);
        assert!(is_cancelled(task_id), "取消标记应已插入");

        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_GENERATE).expect("创建任务");
        let sink: ProgressSink = Arc::new(|_| {});
        // 记录任务体运行期间标记的状态——**不能在里面写 assert**：
        // `run_guarded` 会把 panic 接成 `JoinError` 吞掉，断言失败没人看得见。
        let seen_inside = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen2 = seen_inside.clone();

        job::run_guarded(
            pool.clone(),
            JOB_GENERATE,
            task.id,
            async move {
                let _cancel_mark = CancelMark::new(task_id);
                seen2.store(is_cancelled(task_id), std::sync::atomic::Ordering::SeqCst);
            },
            sink,
        )
        .await;

        assert!(
            seen_inside.load(std::sync::atomic::Ordering::SeqCst),
            "前提：任务体运行期间取消标记还在"
        );
        assert!(
            !is_cancelled(task_id),
            "任务体结束后取消标记必须被清掉（集合不能只进不出）"
        );
    }

    /// **任务体 panic 时，取消标记也必须被清掉**。
    ///
    /// 这正是「守卫」相对「手写清理」的全部价值：
    /// panic 时栈展开会跑 `Drop`，而手写的那句清理**跑不到**。
    #[tokio::test]
    async fn the_cancel_mark_is_cleared_even_when_the_task_body_panics() {
        // **专用 id 段（8002）**：理由同上面那条。
        let task_id = 8002i64;
        mark_cancelled(task_id);
        assert!(is_cancelled(task_id), "取消标记应已插入");

        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_GENERATE).expect("创建任务");
        let sink: ProgressSink = Arc::new(|_| {});

        job::run_guarded(
            pool.clone(),
            JOB_GENERATE,
            task.id,
            async move {
                let _cancel_mark = CancelMark::new(task_id);
                panic!("任务体炸了");
            },
            sink,
        )
        .await;

        assert!(
            !is_cancelled(task_id),
            "任务体 panic 之后取消标记也必须被清掉"
        );
    }

    /// **取消一个不存在的任务要报错**。
    ///
    /// 以前 `cancel_generate` 不做任何校验：取消一个不存在的 id 也会
    /// **成功返回**，还往集合里塞了一个永远不会被清掉的标记。
    ///
    /// **断言的是确切的那句文案**：命令层拿 `task_run::ERR_NOT_FOUND`
    /// 做**字符串比对**，把「任务不存在」翻成「任务不存在或已被清理」。
    /// 只断 `contains` 的话，domain 那边改了文案也照样绿——
    /// 那样用户会看到「任务不存在」而不是更完整的说法。
    #[test]
    fn cancelling_a_missing_task_is_refused() {
        let (_dir, pool) = temp_pool();
        let err = cancel_task(&pool, 9999).expect_err("不存在的任务不该能取消");
        assert_eq!(
            err, "任务不存在或已被清理",
            "「任务不存在」必须被翻成更完整的说法（domain 的 ERR_NOT_FOUND 与命令层的比对要一起改）"
        );
    }

    /// **取消一个已经结束的任务要报错，而且不许留下取消标记**。
    ///
    /// 「已经结束」的任务没有任务体会来清标记——标记插进去就永远留下了。
    #[test]
    fn cancelling_a_finished_task_is_refused_and_leaves_no_mark() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        // **多建几条**：这些用例在同一个进程里并行跑，而取消标记是**全局**的、
        // 按 task id 索引——**id 必须全局唯一**（见 `next_test_task_id`）。
        let mut ids = Vec::new();
        for _ in 0..5 {
            ids.push(seed_task(&pool, next_test_task_id()));
        }
        let task_id = *ids.last().expect("应有任务");
        task_run::mark_running(&c, task_id).expect("标记运行");
        task_run::finish(&c, task_id, task_run::STATUS_SUCCESS, Some("生成完成，共 12 字"))
            .expect("写成功");

        let err = cancel_task(&pool, task_id).expect_err("已结束的任务不该能取消");
        assert!(
            err.contains("任务已经结束"),
            "应说明任务已经结束，实际: {err}"
        );
        assert!(
            !is_cancelled(task_id),
            "拒绝取消时不该留下取消标记（没有任务体会来清它）"
        );
    }

    /// **正在跑的任务可以取消**（取消标记确实被插进去了）。
    ///
    /// 与上面那条成对：只钉「拒绝」那一侧的话，把 `cancel_task`
    /// 改成「永远拒绝」也能过——那会让取消功能整个不能用。
    #[test]
    fn cancelling_a_running_task_inserts_the_cancel_mark() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task_id = seed_task(&pool, next_test_task_id());
        task_run::mark_running(&c, task_id).expect("标记运行");

        cancel_task(&pool, task_id).expect("正在跑的任务应该能取消");
        assert!(is_cancelled(task_id), "取消标记应已插入");

        // 收尾：清掉标记，别留给别的用例（全局集合是共用的）。
        clear_cancelled(task_id);
    }

    /// **任务在「插标记」与「再读一次」之间跑完了** → 必须拒绝，而且**不许留下标记**。
    ///
    /// 这就是 `cancel_task` 的**第二道**终态校验守的场景：
    /// 第一次读时任务还在跑，插标记的这几毫秒里它跑完了。
    /// - 有第二道校验 → 报「任务已经结束，无需取消」；
    /// - 没有 → **返回 `Ok` 谎报取消成功**，而且取消标记插进去就
    ///   **永远没人清**（任务体早就退出了）。
    ///
    /// **怎么造出这个竞态**：真实时间线上没法稳定复现，所以**注入**一个
    /// 「第一次返回 `running`、第二次返回 `success`」的 reader。
    #[test]
    fn a_task_that_finished_while_the_mark_was_inserted_is_refused() {
        let (_dir, pool) = temp_pool();
        let task_id = next_test_task_id();
        let calls = std::cell::Cell::new(0u32);
        let reader = |_c: &DbConn, _id: i64| -> Result<TaskRun, String> {
            let n = calls.get() + 1;
            calls.set(n);
            let status = if n == 1 {
                task_run::STATUS_RUNNING
            } else {
                task_run::STATUS_SUCCESS
            };
            Ok(TaskRun {
                id: task_id,
                job: JOB_GENERATE.to_string(),
                status: status.to_string(),
                message: None,
                attempt: 1,
                started_at: None,
                ended_at: None,
            })
        };

        let err = cancel_task_with(&pool, task_id, reader)
            .expect_err("任务已经结束，不该报取消成功");
        assert!(
            err.contains("任务已经结束，无需取消"),
            "应说明任务已经结束，实际: {err}"
        );
        assert!(
            !is_cancelled(task_id),
            "拒绝取消时不该留下取消标记（没有任务体会来清它）"
        );
    }

    /// **第二次读失败时，取消标记不许留在集合里**。
    ///
    /// 原来那条错误路径是 `?` 直接返回——**标记留在集合里**。
    /// 行被删（`ERR_NOT_FOUND`）时，那个 id 的标记**永久留在全局集合里**，
    /// 与本模块「集合不能只进不出」的设计前提**直接冲突**。
    #[test]
    fn a_failed_second_read_does_not_leak_the_cancel_mark() {
        let (_dir, pool) = temp_pool();
        let task_id = next_test_task_id();
        let calls = std::cell::Cell::new(0u32);
        let reader = |_c: &DbConn, _id: i64| -> Result<TaskRun, String> {
            let n = calls.get() + 1;
            calls.set(n);
            if n == 1 {
                return Ok(TaskRun {
                    id: task_id,
                    job: JOB_GENERATE.to_string(),
                    status: task_run::STATUS_RUNNING.to_string(),
                    message: None,
                    attempt: 1,
                    started_at: None,
                    ended_at: None,
                });
            }
            Err(task_run::ERR_NOT_FOUND.to_string())
        };

        let err = cancel_task_with(&pool, task_id, reader).expect_err("第二次读失败应报错");
        assert_eq!(
            err, "任务不存在或已被清理",
            "读不到任务时该说的是「任务不存在或已被清理」，实际: {err}"
        );
        assert!(
            !is_cancelled(task_id),
            "读失败时取消标记不许留在集合里（集合不能只进不出）"
        );
    }

    /// **别人的素材不能拿来生成**。
    ///
    /// 不校验归属的话：落库的 `article.ip_id` 是 A、`material_id` 却指向 B，
    /// 素材的「被用过次数」也算到 B 头上。
    #[tokio::test]
    async fn a_material_of_another_persona_is_refused() {
        let (_dir, pool) = temp_pool();
        let a = seed_profile(&pool);
        let b = seed_profile(&pool);
        let material = material_store::add_manual(
            &pool,
            b.id,
            "别人的素材",
            Some("素材正文"),
            None,
            None,
        )
        .expect("录入素材");

        // **命令阶段就该拒绝**（一个模型请求都不发）。
        let err = load_material_for(&pool, a.id, Some(material.id))
            .await
            .expect_err("不该接受别人人设的素材");
        assert!(
            err.contains("素材不属于该人设"),
            "应说明素材不属于该人设，实际: {err}"
        );

        // **落库那一步也要兜住**（命令层之外的入口）。
        let task_id = seed_task(&pool, next_test_task_id());
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok("标题\n\n正文"));
        let err = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: a.clone(),
                req: generate::build_request(
                    &a,
                    &prompt::PromptOptions::default(),
                    "qwen3:14b",
                    0.7,
                    4096,
                ),
                target: Target::NewArticle {
                    material_id: Some(material.id),
                },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect_err("落库时也要拦住别人人设的素材");
        assert!(
            err.contains("素材不属于该人设"),
            "应说明素材不属于该人设，实际: {err}"
        );

        // **一条文章都不许落**。
        let c = conn(&pool).expect("取连接");
        assert!(
            article_store::list(&c, a.id, None, None)
                .expect("列文章")
                .is_empty(),
            "素材归属不对时不该落任何文章"
        );
    }

    /// **文章在任务跑之前被改过 → 拒绝重写，且原文不被替换**。
    ///
    /// 命令阶段用**当时**的正文把 UTF-16 下标换算成字节偏移；
    /// 任务阶段**重读文章**、再用同一组下标换算。这十几秒里用户若又保存了
    /// 草稿，被替换的就是**另一段文字**，而提示词里给的还是旧选区。
    #[tokio::test]
    async fn a_rewrite_is_refused_when_the_article_changed_in_the_meantime() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let c = conn(&pool).expect("取连接");
        let article = article_store::insert(
            &c,
            &Article {
                ip_id: p.id,
                title: "标题".into(),
                content_md: "第一段原文\n第二段原文".into(),
                content_words: 8,
                ..Default::default()
            },
        )
        .expect("写入文章");

        // **命令阶段算出来的选区**（UTF-16 下标 0..5 → 「第一段原文」）。
        let start = 0usize;
        let end = 5usize;
        let selected = "第一段原文".to_string();

        // 用户在这十几秒里又保存了草稿：正文变了。
        let changed = "改过的第一段\n第二段原文";
        article_store::update_draft(&c, article.id, "标题", changed, 8, None, None).expect("改稿");

        let task_id = seed_task(&pool, next_test_task_id());
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok("改写后的内容"));
        let err = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p.clone(),
                req: build_rewrite_request(
                    &p,
                    &article,
                    &selected,
                    &Settings::default(),
                ),
                target: Target::Section(SectionEdit {
                    article_id: article.id,
                    start,
                    end,
                    selected,
                }),
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect_err("文章被改过之后不该重写");
        assert!(
            err.contains("文章已被修改"),
            "应说明文章已被修改，实际: {err}"
        );

        let after = article_store::get(&c, article.id).expect("读文章");
        assert_eq!(
            after.content_md, changed,
            "原文不该被替换掉——被替换的会是另一段文字"
        );
    }

    /// **模型多吐的标题行不许进正文**。
    ///
    /// 局部重写用的系统段已经换成「只输出这一段正文」，
    /// 可模型未必听话——它若照整篇生成那样多吐一行标题，
    /// 那一行标题会**原样插进文章正文里**。
    #[tokio::test]
    async fn a_rewrite_does_not_put_a_title_into_the_article_body() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let c = conn(&pool).expect("取连接");
        let article = article_store::insert(
            &c,
            &Article {
                ip_id: p.id,
                title: "标题".into(),
                content_md: "第一段原文\n第二段原文".into(),
                content_words: 8,
                ..Default::default()
            },
        )
        .expect("写入文章");

        let start = 0usize;
        let end = 5usize;
        let selected = "第一段原文".to_string();

        let task_id = seed_task(&pool, next_test_task_id());
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        // **模型不听话**：先吐一行 markdown 标题，再吐正文。
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::ok("## 模型吐的标题\n\n改写后的正文"));
        let ready = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p.clone(),
                req: build_rewrite_request(
                    &p,
                    &article,
                    &selected,
                    &Settings::default(),
                ),
                target: Target::Section(SectionEdit {
                    article_id: article.id,
                    start,
                    end,
                    selected,
                }),
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect("重写");

        assert!(
            !ready.article.content_md.contains("模型吐的标题"),
            "标题不该混进正文，实际: {}",
            ready.article.content_md
        );
        assert!(
            ready.article.content_md.contains("改写后的正文"),
            "改写后的正文应该在，实际: {}",
            ready.article.content_md
        );
        // 被替换掉的确实就是用户选中的那一段。
        assert!(
            ready.article.content_md.contains("第二段原文"),
            "没选中的部分不该被动，实际: {}",
            ready.article.content_md
        );
    }

    // ------------------------------------------------------------------
    // 以下是补丁包 F（代码质量复审）带进来的用例。
    // ------------------------------------------------------------------

    /// **生产路径上真的挂着取消标记的清理守卫**。
    ///
    /// **这条守的是「守卫挂在哪儿」**：守卫原来挂在命令的 async 闭包里——
    /// 那个闭包要 `AppHandle` 驱不动，测试**碰不到**，
    /// 于是把守卫的创建删掉，现在有的测试**照样全绿**。
    /// 守卫下沉到 `run_generate_job` 开头之后，这条路径才**测得到**。
    ///
    /// **顺带钉住「取消标记会被作业消费」**：作业跑完时看到自己被取消了，
    /// 于是报「生成已取消」——而守卫随即把标记清掉（集合不能只进不出）。
    #[tokio::test]
    async fn the_production_path_clears_the_cancel_mark_when_the_job_finishes() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool, next_test_task_id());
        // 先插取消标记：作业跑起来时就会看到自己被取消了。
        mark_cancelled(task_id);
        assert!(is_cancelled(task_id), "前提：取消标记应已插入");

        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::ok(&format!("标题\n\n{}", good_body())));
        let req = generate::build_request(
            &p,
            &prompt::PromptOptions::default(),
            "qwen3:14b",
            0.7,
            4096,
        );

        let err = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p,
                req,
                target: Target::NewArticle { material_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect_err("被取消的作业应该报「生成已取消」");
        assert!(
            err.contains("生成已取消"),
            "被取消的作业应报「生成已取消」，实际: {err}"
        );

        assert!(
            !is_cancelled(task_id),
            "作业结束后取消标记必须被清掉（守卫挂在生产路径上，集合不能只进不出）"
        );
    }

    /// **任务行是错误文案、进度行不带错误详情**——两种口径**各自钉住**。
    ///
    /// **为什么要两种都钉**：它们是**故意**不同的（职责不同）：
    /// - **任务行**是**错误文案**（「哪里失败了、为什么」）→ 分句冒号**半角**；
    /// - **进度行**只回答「这一轮干完了没有」，**不嵌错误详情**——
    ///   所以它整条里**一个分句冒号都没有**（半角全角都没有）。
    ///
    /// 只钉一种的话，把另一种改掉没有测试会红。
    ///
    /// **抄自 `commands/material.rs` 的同类护栏**（采集侧），
    /// 文案按**生成侧的实际措辞**改。
    #[tokio::test]
    async fn the_task_row_keeps_half_width_colons_and_the_progress_text_does_not() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_GENERATE).expect("创建任务");

        // **注入一个必定失败的写入口**：写失败时任务行才会拿到那句
        // 「任务结果未能写入数据库: …」（错误文案口径，半角冒号）。
        let failing: TaskResultWriter = Arc::new(
            |_c: &DbConn, _task_id: i64, _status: &str, _message: &str| {
                Err("注入的失败: 模拟写任务结果失败".to_string())
            },
        );
        let written = write_task_result_with(
            &pool,
            task.id,
            task_run::STATUS_SUCCESS,
            "生成完成，共 12 字",
            &failing,
        )
        .await;
        assert!(!written, "写失败时该返回 false");

        // **任务行**：半角。
        let rows = task_run::list(&c, Some(100)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task.id).expect("任务行");
        let task_text = row.message.as_deref().expect("失败任务应有说明");
        assert!(
            task_text.contains(": "),
            "任务行是错误文案，分句冒号应是半角，实际: {task_text}"
        );
        assert!(
            !task_text.contains('：'),
            "任务行是错误文案，不该混进全角冒号，实际: {task_text}"
        );

        // **进度行**：这里整条里一个分句冒号都没有（不嵌错误详情）。
        let log = EventLog::new();
        let (_ready_sink, sink) = sinks(&log);
        finish_task(
            &pool,
            task.id,
            task_run::STATUS_FAILED,
            "模型服务返回状态码 400",
            "生成失败",
            &sink,
        )
        .await;
        let progress_text = log.last_terminal_progress();
        assert!(
            !progress_text.contains(": "),
            "这条进度文案里不该有半角分句冒号（没有要分句的内容），实际: {progress_text}"
        );
        assert!(
            !progress_text.contains('：'),
            "这条进度文案里不该有全角分句冒号（没有要分句的内容），实际: {progress_text}"
        );
    }

    /// **进度文案的后缀不该嵌错误详情**。
    ///
    /// **失败原因只进任务行**：进度文案只说「生成失败」。
    /// 任务行是**错误文案**（分句冒号半角），进度文案**不嵌错误详情**——
    /// 两者不在同一条消息里，冒号也就不会混。
    ///
    /// **写库失败时进度文案要补一句「结果没记上」**——
    /// 但那**不是错误详情**：它不带原因，只带一个固定的括号后缀。
    #[tokio::test]
    async fn the_terminal_progress_suffix_does_not_embed_the_error_details() {
        let (_dir, pool) = temp_pool();
        let log = EventLog::new();
        let (_ready_sink, sink) = sinks(&log);

        // **任务行不存在** → 写不进去 → 进度文案要补上那个后缀。
        finish_task(
            &pool,
            987654,
            task_run::STATUS_FAILED,
            "模型服务返回状态码 400",
            "生成失败",
            &sink,
        )
        .await;

        let msg = log.last_terminal_progress();
        assert!(
            msg.contains("生成失败"),
            "进度文案该说清是生成失败，实际: {msg}"
        );
        assert!(
            !msg.contains("400"),
            "错误详情只进任务行，进度文案里不该有，实际: {msg}"
        );
        let suffix = msg.rsplit_once('（').map(|(_, s)| s).unwrap_or("");
        assert_eq!(
            suffix, "任务结果未能写入数据库）",
            "进度文案的后缀不该嵌错误详情（详情只在任务行里），实际: {msg}"
        );
    }

    /// **事件名常量不许漂移**。
    ///
    /// 前端 `src/api/article.ts` 里有一份**手工抄写**的副本
    /// （`STREAM_EVENT` / `READY_EVENT`）——两侧都没有断言这个字面量，
    /// 任一侧漂移，前端就会去订阅**后端永远不发**的事件：
    /// 生成界面一直转圈，而所有测试全绿。
    ///
    /// **两边各钉一半**：前端侧也有一条断言同名常量的测试，
    /// 合起来才抓得住单侧漂移。**只钉一边没有用**——
    /// 另一边改了字面量，照样全绿。
    #[test]
    fn the_event_names_are_pinned() {
        assert_eq!(STREAM_EVENT, "task://stream", "流式正文事件名不许漂移");
        assert_eq!(READY_EVENT, "task://ready", "生成完成事件名不许漂移");
    }

    /// **生成任务的 job 名不许漂移**。
    ///
    /// 进度事件带着 `job` 名，前端要靠它把「生成」的终态与「采集」的终态分开
    /// （前端 `src/api/article.ts` 里有一份**手工抄写**的 `GENERATE_JOB` 副本）。
    ///
    /// 任一侧漂移，前端就会**静默丢掉所有终态进度**——
    /// 界面一直转圈、没有任何报错，而所有测试全绿。
    ///
    /// **两边各钉一半**：前端侧也有一条断言同名常量的测试。
    #[test]
    fn the_job_name_is_pinned() {
        assert_eq!(JOB_GENERATE, "generate_article", "生成任务名不许漂移");
    }

    /// **生产路径要自己去取历史**——新文章必须跟**库里已有**的文章比相似度。
    ///
    /// **为什么这条不能省**：`generate_pipeline.rs` 里那条相似度用例
    /// **自己**调 `history_contents` 再**手传**给 `store_generated`——
    /// 那是**测试路径**。生产路径是 `store_new_article` **自己**取历史，
    /// 那条接线一旦断掉（历史取空），**全仓库没有一条断言会红**。
    ///
    /// **所以这条走的是生产入口**：`store_new_article` 两次，
    /// 第二篇必须拿到相似度——历史是它**自己**取的。
    #[tokio::test]
    async fn the_production_path_scores_a_new_article_against_the_stored_ones() {
        let (_dir, pool) = temp_pool();
        let profile = seed_profile(&pool);
        let body = "小步快跑，才是稳稳的进步。\n### 一、先想清楚问题\n### 二、再动手实现\n### 三、回头复盘\n欢迎在评论区留言，一起交流、共同成长！\n";

        // 第一篇：库里还没有别的东西可比。
        let first = store_new_article(
            &pool,
            &profile,
            None,
            &format!("第一篇\n\n{body}"),
            next_test_task_id(),
        )
        .await
        .expect("第一篇应落库");
        assert!(
            first.article.sim_score.is_none(),
            "库里还没有别的文章，第一篇不该有相似度"
        );

        // 第二篇：正文几乎一样，**生产路径自己**去取历史比。
        let second = store_new_article(
            &pool,
            &profile,
            None,
            &format!("第二篇\n\n{body}"),
            next_test_task_id(),
        )
        .await
        .expect("第二篇应落库");
        let s = second
            .article
            .sim_score
            .expect("生产路径该自己去取历史比相似度");
        assert!(s > 0.9, "两篇几乎一样，相似度该很高，实际: {s}");
        assert!(
            second.report.notes.iter().any(|n| n.contains("偏高")),
            "应提示相似度偏高，实际: {:?}",
            second.report.notes
        );
    }
}
```

> **实现时对计划代码做的两处订正**（都已落在下面的代码块里）：
>
> 1. `run_generate_job` 的参数打包成 `GenerateInput` 结构体。
>    原写法是 9 个位置参数，**过不了 clippy 门禁**
>    （`too_many_arguments`，上限 7 个）。
>    打包的做法是仓库里的既有惯例（见 `domain::qc::QcInput`），
>    函数体一行没改，调用处按字段名填。
> 2. 测试辅助函数 `last_terminal_progress` 用 `.iter().rfind(..)`，
>    不用 `.filter(..).next_back()`——后者触发 clippy 的 `filter_next`。

- [ ] **Step 2: 注册模块**

`src-tauri/src/commands/mod.rs` 改成：

```rust
/// 命令层：**只做参数校验与事务编排**，不写业务规则。
///
/// **SQL 只允许出现在 `domain/<实体>.rs`**；
/// `infra/db.rs` 只留连接池与迁移，不放一行业务查询。
/// 这样切 S1–S9 时分层不会腐化：查询语句有了唯一的落点。
pub mod article;
pub mod ip;
pub mod job;
pub mod material;
pub mod settings;
pub mod task;
```

- [ ] **Step 3: 写命令层的测试**

测试模块已并入 Step 1 的代码块——`tools/sync_plan_code.py` 只同步 `Create:` 标记的文件，
测试模块单独成块会被跳过（它的首行 `#[cfg(test)]` 与文件首行 `use tauri::Emitter;` 对不上，
同步脚本的首行一致性检查对不上就整块跳过，不做替换）。

- [ ] **Step 4: 运行测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml --lib commands::article:: -j 1
```

Expected: PASS（17 条）。

> **计划里的两个代码块对应仓库里的同一个文件**：`tools/sync_plan_code.py`
> 只同步 `Create:` 标记的文件，而且**只在代码块首行与文件首行一致时才替换**。
> 测试模块那块的首行是 `#[cfg(test)]`，与文件首行 `use tauri::Emitter;` 对不上，
> **永远不会被同步**——所以实现完之后，**Step 1 的代码块要装下整个文件**
> （实现 + 测试模块）：先写完文件，再跑一次同步脚本的**写入模式**
> （`python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s3-generate-qc.md`），
> 它会把文件内容回填进 Step 1 的代码块；再跑 `--check`，**退出码必须是 0**。

- [ ] **Step 5: 提交**

```bash
git add src-tauri/src/commands/article.rs src-tauri/src/commands/mod.rs
git commit -m "feat(commands): 生成、保存草稿、局部重写与取消"
```

- [ ] **Step 6: 审查补丁 E（Task 9 的审查后修订）**

Task 9 的实现被审查后改了十处，**都在本节里**，别再改回去：

1. **闸门与建任务记录合并进 `create_generate_task`**（必改①）：
   原来两条命令各自「先问闸门、后建任务」，中间隔着好几步——
   闸门与建记录**不在同一个函数里**，就没人能保证「闸门在前面」。
   现在两条命令都调同一个 `create_generate_task(pool, job, ctx, max_per_day, label)`，
   闸门**在同一个函数里、建任务记录之前**问。
   配套测试：`the_daily_budget_blocks_before_a_task_record_is_created`、
   `a_task_record_is_created_when_the_budget_allows_it`、
   `a_section_rewrite_also_asks_the_daily_budget`。
2. **`write_task_result` 不许吞错误**（必改②）：原来写失败只打日志，
   任务行会永远停在「运行中」。现在写失败时把原因写进任务行
   （`format!("任务结果未能写入数据库: {msg}")`，**半角冒号**），
   并尽力把任务落到 `failed`；**进度文案不许嵌错误原因**
   （`format!("{progress_message}（任务结果未能写入数据库）")`）。
   「生成完成」/「生成失败」两个文案**一个字都没改**。
   配套测试：`a_failed_task_result_write_still_marks_the_task_failed`、
   `a_successful_task_result_write_keeps_the_status`。
3. **局部重写有自己的系统提示词**（必改③）：原来改写用的是生成用的那份，
   模型照着「写一篇文章」的要求吐，标题也跟着一起来了。
   现在 `domain/generate.rs` 里另有一份 `REWRITE_SYSTEM`，
   并有确定的兜底解析 `extract_rewrite_body`：
   优先取 `<<<` 与 `>>>` 之间的内容；没有分隔符时**整段当正文**，
   只剥**开头连续**的 markdown 标题行。
   **绝不「丢掉第一行」**（那是正文，不是标题），也**绝不复用 `split_title_content`**
   （它同样会吃掉第一行）。
   配套测试：`a_rewrite_without_delimiters_keeps_every_line`、
   `a_leading_markdown_heading_is_stripped_from_the_rewrite_body`、
   `a_delimited_rewrite_yields_the_wrapped_body`。
4. **取消标记改用 RAII 守卫**（必改④）：原来取消标记是插进一个全局集合、
   靠任务体跑完时手动 `clear_cancelled` 清掉的——任务体**中途 panic** 就漏标记，
   这个任务 id 之后**永远取消不掉**。现在有 `CancelMark(i64)`，
   它的 `Drop` 负责把 id 从集合里拿掉，任务体持有它，
   **正常结束与 panic 展开都会清掉**。
   锁中毒时 `poisoned.into_inner()` 继续用并 `tracing::warn!`
   （与 `CollectSlot::drop` 同一个路数）。
5. **`cancel_generate` 要校验任务状态**（必改④）：原来它连任务存不存在都不看，
   取消一个已经跑完的任务也会说「取消成功」。
   现在抽出 `fn cancel_task(pool, task_id)`：任务不存在 → 报「任务不存在或已被清理」；
   已经是终态（`success` / `failed`）→ 报「任务已经结束，无需取消」；
   否则插标记，**再读一次**任务行（防竞态），这回是终态就**拿掉标记**再报错。
   配套测试：`cancelling_a_missing_task_is_refused`、
   `cancelling_a_finished_task_is_refused_and_leaves_no_mark`、
   `cancelling_a_running_task_inserts_the_cancel_mark`、
   `the_cancel_mark_is_cleared_when_the_task_body_finishes`、
   `the_cancel_mark_is_cleared_even_when_the_task_body_panics`。
6. **同步的数据库调用挪进 `spawn_blocking`**（建议⑥）：
   `store_new_article` 与 `rewrite_section` 里的数据库调用
   会占住 Tauri 的异步线程——它们是同步的 SQLite 调用。
   现在把要用的数据**克隆进闭包**，在 `spawn_blocking` 里做。
7. **`run_generate_job` 的注释订正**（建议⑦）：原来写着「写失败不能吞」，
   而代码只打了日志——**注释与代码说的不是一回事**。
   现在补上后半句：「但它**不致命**——后面的 `write_task_result` 会把终态写进去」。
8. **素材归属校验**（建议⑨）：原来只按 id 取素材，
   **没查它是不是这个人设的**——拿别人人设的素材生成文章也能过。
   现在不匹配时报「素材不属于该人设」。
   配套测试：`a_material_of_another_persona_is_refused`。
9. **重写前比对选区**（建议⑩）：命令阶段记下用户选中的那段文字，
   任务阶段**重新读一次文章**、重新换算偏移、比对文字——
   文章在这中间被改过（别人改了、或用户又存了一次）时，
   偏移就对不上了，改写会写坏地方。
   现在不一致时报「文章已被修改，请重新选择要重写的段落」。
   配套测试：`a_rewrite_is_refused_when_the_article_changed_in_the_meantime`。
10. **取消命令的签名**：`cancel_generate` 改成吃
    `state: tauri::State<'_, AppState>`（前端参数**不变**，仍然只传 `{ taskId }`），
    这样才能拿到连接池去做状态校验。

---

## Task 10：模型密钥的三个命令

**Files:**
- Modify: `src-tauri/src/infra/keyring.rs`
- Modify: `src-tauri/src/commands/settings.rs`

- [ ] **Step 1: 先给钥匙串加一个「删不存在的记录不算错」的函数**

在 `src-tauri/src/infra/keyring.rs` 的 `delete_secret` 后面追加：

```rust
/// 删掉一条记录。**记录不存在时返回 `Ok`**。
///
/// 「清除密钥」按钮点两遍不该报错——第一次删成功，第二次是空操作。
///
/// **为什么不在 `delete_secret` 里直接这么干**：那个函数是通用出口，
/// 「删一个确实存在的东西」失败了要报错；本函数专供「清除密钥」这类
/// **幂等删除**的场景用。
pub fn delete_secret_if_exists(service: &str, user: &str) -> Result<(), String> {
    let entry =
        Entry::new(service, user).map_err(|e| keyring_error("打开钥匙串条目失败", &e))?;
    match entry.delete_credential() {
        Ok(()) => Ok(()),
        // **只放过「没有这条记录」**：其它错误（钥匙串打不开、内容坏了）
        // 照样要报出来——静默吞掉它们会让用户以为密钥删掉了，其实还在。
        Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(keyring_error("删除钥匙串条目失败", &e)),
    }
}

/// 测试专用的**全局锁**：钥匙串是**进程外**的共享资源（Windows 凭据管理器）。
///
/// 多个测试线程同时动它会**偶发丢条目**——`CredWriteW` 返回成功，
/// 紧接着的 `CredReadW` 却报「没有这条记录」。
/// 凭据集在并发改动时会重载，落盘慢的那次写入就凭空消失了。
/// （实测：钥匙串测试并行跑 200 次，失败 3～5 次。）
///
/// **所有碰钥匙串的测试都要先拿这把锁**，测试之间才不会互相踩。
```

再追加一把**测试专用的全局锁**——钥匙串是**进程外**的共享资源，
多个测试线程同时动它会**偶发丢条目**（`CredWriteW` 返回成功，
紧接着的 `CredReadW` 却报「没有这条记录」）。
**所有碰钥匙串的测试都要先拿这把锁**：

```rust
/// 测试专用的**全局锁**：钥匙串是**进程外**的共享资源（Windows 凭据管理器）。
///
/// 多个测试线程同时动它会**偶发丢条目**——`CredWriteW` 返回成功，
/// 紧接着的 `CredReadW` 却报「没有这条记录」。
/// 凭据集在并发改动时会重载，落盘慢的那次写入就凭空消失了。
/// （实测：钥匙串测试并行跑 200 次，失败 3～5 次。）
///
/// **所有碰钥匙串的测试都要先拿这把锁**，测试之间才不会互相踩。
#[cfg(test)]
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 拿测试锁。
///
/// **锁被毒化也要拿**：前一个测试 panic 不该让后面的测试全挂。
#[cfg(test)]
pub(crate) fn lock_for_test() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}
```

> **本文件里原有的三条测试也要各加一行 `let _guard = lock_for_test();`**——
> 它们同样会读写真实钥匙串，不加锁就跟新测试互相踩。

- [ ] **Step 2: 给钥匙串补一条测试**

在 `src-tauri/src/infra/keyring.rs` 的 `mod tests` 里追加
（**先拿 Step 1 那把测试锁**——这条测试会动真实钥匙串）：

```rust
    /// 幂等删除：删一条不存在的记录**不算错**。
    #[test]
    fn deleting_a_missing_entry_is_not_an_error() {
        let _guard = lock_for_test();
        let service = "com.lumen.personip.test";
        let user = "delete-missing-test";
        let _ = delete_secret_if_exists(service, user);
        delete_secret_if_exists(service, user).expect("删不存在的记录不该报错");
    }
```

- [ ] **Step 3: 在命令层加三个密钥命令**

把 `src-tauri/src/commands/settings.rs` 改成下面这样（在原有三个命令之后追加）：

```rust
use crate::infra::config::{Settings, DEFAULT_KEYRING_SERVICE};
use crate::infra::keyring;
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
        .map_err(|e| crate::error::blocked_task_failed("保存设置", &e))?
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
    .map_err(|e| crate::error::blocked_task_failed("健康检查", &e))?
}

/// 写入模型密钥。
///
/// **明文只进系统钥匙串**：不落配置文件、不进日志、**不回前端**。
/// 命令返回 `()`——没有任何明文会穿过这条边界。
#[tauri::command]
pub async fn set_api_key(
    state: tauri::State<'_, AppState>,
    api_key: String,
) -> Result<(), String> {
    let settings = state.settings()?;
    tauri::async_runtime::spawn_blocking(move || store_api_key(&settings, &api_key))
        .await
        .map_err(|e| crate::error::blocked_task_failed("保存模型密钥", &e))?
}

/// 查有没有配模型密钥。**只回有没有，绝不回明文**。
///
/// 钥匙串读不出来（没这条记录 / 钥匙串打不开）都算「没有」——
/// 这里问的是「配没配」，不是「钥匙串健康吗」。
///
/// **读钥匙串是阻塞 IO**（它要去问操作系统的凭据管理器），
/// 在 `async` 命令里直接调会占住 tokio 的工作线程——
/// 同文件的另两个命令都走了 `spawn_blocking`，这个也得走。
#[tauri::command]
pub async fn has_api_key(state: tauri::State<'_, AppState>) -> Result<bool, String> {
    let settings = state.settings()?;
    tauri::async_runtime::spawn_blocking(move || api_key_present(&settings))
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取模型密钥状态", &e))
}

/// 删掉模型密钥。**删不存在的记录不算错**。
#[tauri::command]
pub async fn delete_api_key(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let settings = state.settings()?;
    tauri::async_runtime::spawn_blocking(move || clear_api_key(&settings))
        .await
        .map_err(|e| crate::error::blocked_task_failed("删除模型密钥", &e))?
}

/// 把密钥写进钥匙串。
///
/// **服务名用 Rust 侧的常量** `DEFAULT_KEYRING_SERVICE`，
/// **不用** `settings.llm.keyring_service`：后者前端可写，
/// 照它取就等于允许 webview 把密钥写进任意凭据条目。
/// 前端能配的只有**条目名**（`keyring_user`）。
pub fn store_api_key(settings: &Settings, api_key: &str) -> Result<(), String> {
    let secret = api_key.trim();
    if secret.is_empty() {
        return Err("模型密钥不能为空".to_string());
    }
    keyring::set_secret(DEFAULT_KEYRING_SERVICE, &settings.llm.keyring_user, secret)
}

/// 有没有配密钥。**只回有没有**。
pub fn api_key_present(settings: &Settings) -> bool {
    match keyring::get_secret(DEFAULT_KEYRING_SERVICE, &settings.llm.keyring_user) {
        Ok(k) => !k.trim().is_empty(),
        Err(e) => {
            tracing::debug!(error = %e, "读取模型密钥失败，按「没配」处理");
            false
        }
    }
}

/// 删掉密钥。**没有这条记录也算成功**。
pub fn clear_api_key(settings: &Settings) -> Result<(), String> {
    keyring::delete_secret_if_exists(DEFAULT_KEYRING_SERVICE, &settings.llm.keyring_user)
}
```

- [ ] **Step 4: 给密钥命令补测试**

在 `src-tauri/src/commands/settings.rs` 的末尾追加
（**每条测试都先拿 Step 1 那把测试锁**——它们会动真实钥匙串，
不拿锁就跟 `infra/keyring.rs` 的测试互相踩，
`CredWriteW` 说成功、紧接着的 `CredReadW` 却报「没有这条记录」）：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    /// 造一份**只用于测试**的设置：钥匙串条目名带测试前缀，
    /// 不碰用户真实的那条。
    fn test_settings(user: &str) -> Settings {
        let mut s = Settings::default();
        s.llm.keyring_user = user.to_string();
        s
    }

    /// 写入 → 有 → 删除 → 没有。
    ///
    /// **全程不把明文回前端**：`api_key_present` 的返回类型是 `bool`，
    /// 结构上就带不出明文——这是「明文永不回前端」这条硬约束的落点。
    #[test]
    fn api_key_round_trip_never_exposes_the_plaintext() {
        let _guard = crate::infra::keyring::lock_for_test();
        let settings = test_settings("test-api-key-round-trip");
        let secret = "sk-test-1234567890";
        // 清掉可能的残留
        let _ = clear_api_key(&settings);

        store_api_key(&settings, secret).expect("写入密钥");
        assert!(api_key_present(&settings), "写入后应查得到");

        clear_api_key(&settings).expect("删除密钥");
        assert!(!api_key_present(&settings), "删除后应查不到");
    }

    /// 空密钥是**配置错误**，不该写进钥匙串。
    #[test]
    fn an_empty_api_key_is_rejected() {
        let _guard = crate::infra::keyring::lock_for_test();
        let settings = test_settings("test-api-key-empty");
        let err = store_api_key(&settings, "   ").expect_err("空密钥应报错");
        assert!(err.contains("不能为空"), "实际: {err}");
        assert!(!api_key_present(&settings), "空密钥不该写进去");
    }

    /// 钥匙串里存着**空白**密钥时，也算「没配」。
    ///
    /// `store_api_key` 拒收空密钥，但钥匙串里的内容不由本进程独占——
    /// 别的写入方（轻量模型那条条目、手工写进凭据管理器）都可能留下空白值。
    ///
    /// 这一条钉住 `api_key_present` 里「空白 == 没有」那半截判断：
    /// **少了它，把 `!k.trim().is_empty()` 换成 `true` 也能全绿**——
    /// 删掉条目后走的是 `Err` 分支，`Ok` 分支的空白值从来没被触达过。
    #[test]
    fn a_blank_secret_in_the_keyring_counts_as_absent() {
        let _guard = crate::infra::keyring::lock_for_test();
        let settings = test_settings("test-api-key-blank");
        let _ = clear_api_key(&settings);
        // **绕开 `store_api_key`**：它本来就拒收空白密钥。
        // 这里要造的是「钥匙串里已经躺着空白值」这个状态。
        keyring::set_secret(DEFAULT_KEYRING_SERVICE, &settings.llm.keyring_user, "   ")
            .expect("写入空白密钥");
        assert!(!api_key_present(&settings), "空白密钥不该算「已配置」");

        let _ = clear_api_key(&settings);
    }

    /// 删一条不存在的记录**不算错**——「清除密钥」按钮点两遍不该报错。
    #[test]
    fn deleting_a_missing_api_key_is_not_an_error() {
        let _guard = crate::infra::keyring::lock_for_test();
        let settings = test_settings("test-api-key-missing");
        let _ = clear_api_key(&settings);
        clear_api_key(&settings).expect("删不存在的记录不该报错");
    }

    /// **服务名必须是 Rust 侧的常量**：前端能改的只有条目名。
    ///
    /// 守的是头号硬约束的前半截——若有人改成读 `settings.llm.keyring_service`
    /// （那个字段前端可写），webview 就能把密钥写进任意凭据条目。
    #[test]
    fn the_keyring_service_name_is_not_user_configurable() {
        let _guard = crate::infra::keyring::lock_for_test();
        let mut settings = test_settings("test-api-key-service-name");
        // 前端把服务名改成了别的。
        settings.llm.keyring_service = "evil-service".to_string();

        let _ = clear_api_key(&settings);
        store_api_key(&settings, "sk-test-9999").expect("写入密钥");

        // 密钥必须落在**常量**那个服务名下：改后的 `keyring_service` 被无视。
        let under_constant =
            keyring::get_secret(DEFAULT_KEYRING_SERVICE, &settings.llm.keyring_user)
                .expect("常量服务名下应能读到");
        assert_eq!(under_constant, "sk-test-9999");
        // 前端指定的那个服务名下**不该有**这条记录。
        let under_evil = keyring::get_secret("evil-service", &settings.llm.keyring_user);
        assert!(under_evil.is_err(), "前端指定的服务名必须被无视");

        let _ = clear_api_key(&settings);
    }
}
```

- [ ] **Step 5: 运行测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml --lib keyring -j 1
cargo test --manifest-path src-tauri/Cargo.toml --lib commands::settings -j 1
```

Expected: PASS（钥匙串 4 条 + 密钥命令 5 条）。

- [ ] **Step 6: 提交**

```bash
git add src-tauri/src/infra/keyring.rs src-tauri/src/commands/settings.rs
git commit -m "feat(settings): 密钥三命令——写入、查询、清除"
```

---

## Task 11：注册命令

**Files:**
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: 把新命令加进 `generate_handler!`**

把 `src-tauri/src/lib.rs` 的 `invoke_handler` 那一段改成：

```rust
        .invoke_handler(tauri::generate_handler![
            commands::settings::get_settings,
            commands::settings::save_settings,
            commands::settings::ping,
            commands::settings::set_api_key,
            commands::settings::has_api_key,
            commands::settings::delete_api_key,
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
            commands::article::generate_article,
            commands::article::regenerate_section,
            commands::article::cancel_generate,
            commands::article::list_articles,
            commands::article::get_article,
            commands::article::save_draft,
        ])
```

- [ ] **Step 2: 编译确认通过**

```bash
cargo build --manifest-path src-tauri/Cargo.toml -j 1
```

Expected: 编译成功，无警告。

- [ ] **Step 3: 提交**

```bash
git add src-tauri/src/lib.rs
git commit -m "feat(lib): 注册生成与密钥命令"
```

---

## Task 12：前端类型与 API 封装

**Files:**
- Modify: `src/types/models.ts`
- Create: `src/api/article.ts`
- Modify: `src/api/settings.ts`
- Create: `src/api/__tests__/article.test.ts`

- [ ] **Step 1: 改前端类型**

在 `src/types/models.ts` 里把 `Article` 的 `simScore` 改成可空：

```ts
  /**
   * 与历史文章的最高相似度。
   *
   * `null` = **没有可比的历史文章**（这个人设下的第一篇）。
   * 与 `0` 语义不同：0 是「比过了，最高相似度是 0」。
   */
  simScore: number | null
```

并在文件末尾追加三个类型：

```ts
/**
 * 一次质检的结果（后端 `models::QualityReport`）。
 *
 * 整份报告以 JSON 原文存进 `article.qualityNote`——
 * 后端不新增列，`001_init.sql` 已定稿。
 */
export interface QualityReport {
  /** 正文字数（不含空白）。 */
  words: number
  /** 字数是否落在提示词要求的区间内。 */
  wordsOk: boolean
  /**
   * 是否命中禁用词。
   *
   * 命中时文章**照常落库**（状态 `draft`），创作台标红；
   * 但 `save_draft` 会二次校验并**拒绝保存**。
   */
  blocked: boolean
  /** 命中的禁用词（去重、保持词表顺序）。 */
  bannedHits: string[]
  /** 结构是否完整：有标题、至少三个小节、结尾有互动段。 */
  structureOk: boolean
  /** 与历史文章的最高相似度。`null` = 没有可比的历史文章。 */
  simScore: number | null
  /**
   * **人设一致性：正文里命中了人设的固定观点或口头禅。**
   *
   * **命中才算一致**：一个都没命中，说明正文里没有人设的标志性表达。
   * 但人设**什么都没设**时**不做这项检查**（判过，不是判不过）——
   * 那时它表达的是「没检查」，不是「一致」。这两种「过」不是一回事。
   */
  personaOk: boolean
  /**
   * 每一项的人话提示。
   *
   * **冒号用半角「: 」**：质检报告是「检查结果 / 问题清单」，
   * 与 `save_draft` 的错误文案同一口径。**一条笔记里不许两种冒号并存**。
   */
  notes: string[]
}

/**
 * 流式生成的一个文本增量（事件 `task://stream`）。
 *
 * **只带增量不带全量**：正文是拼出来的，
 * 前端必须自己按到达顺序拼接。
 */
export interface StreamChunk {
  /** 任务记录 id（`task_run.id`）。 */
  taskId: number
  /** 文章 id。生成过程中还没落库，所以是 `null`；终态那一块才有值。 */
  articleId: number | null
  /** 本次新增的正文片段。 */
  delta: string
  /** 最后一块。`done = false` 的后面可能还有。 */
  done: boolean
}

/** 生成结束时的完整回执（事件 `task://ready`）。 */
export interface ArticleReady {
  /** 任务记录 id。 */
  taskId: number
  /** 落库后的文章。 */
  article: Article
  /** 质检报告。 */
  report: QualityReport
}
```

- [ ] **Step 2: 建文章 API**

创建 `src/api/article.ts`：

```ts
import { invokeApi } from './client'
import type {
  Article,
  ArticleReady,
  QualityReport,
  StreamChunk,
  TaskRun,
} from '../types/models'

/** 流式正文事件名。与后端 `commands::article::STREAM_EVENT` 一致。 */
export const STREAM_EVENT = 'task://stream'

/** 生成完成事件名。与后端 `commands::article::READY_EVENT` 一致。 */
export const READY_EVENT = 'task://ready'

/**
 * 生成任务的 job 名。与后端 `commands::article::JOB_GENERATE` 一致。
 *
 * **进度事件带着 job 名**，前端要靠它把「生成」的进度与「采集」的进度分开。
 * 这里手抄一份的话，后端一改名，前端就会**静默丢掉所有终态进度**——
 * 界面一直转圈、没有任何报错，而**所有测试照样全绿**。
 *
 * **两边各钉一半**：Rust 侧有一条断言这个字面量的测试，
 * 前端侧也有一条（`src/api/__tests__/article.test.ts`）。
 */
export const GENERATE_JOB = 'generate_article'

/**
 * 列出文章。
 *
 * **参数名是 camelCase**：后端 Rust 侧写的是 `ip_id`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`，
 * 所以这里必须传 `ipId`——传 `ip_id` 会得到 "missing required key"。
 *
 * **`status` 收窄成 `Article['status']`**：后端的列表查询是**参数化查询**，
 * 状态值对不上时它**静默返回空列表、不报错**——
 * 用户看到的只是「没有文章」，一句诊断都没有。
 * 取值范围在前端这一层就钉死，别放出去。
 */
export const listArticles = (
  ipId: number,
  status?: Article['status'] | null,
  limit?: number | null,
) =>
  invokeApi<Article[]>('list_articles', {
    ipId,
    status: status ?? null,
    limit: limit ?? null,
  })

/** 读一篇文章。 */
export const getArticle = (id: number) => invokeApi<Article>('get_article', { id })

/**
 * 保存草稿。
 *
 * **命中禁用词时后端会拒绝**（抛错），错误文案是
 * 「正文包含禁用词: …」。这里**不包 try/catch**——
 * 让错误原样冒到调用方，由 `withToast` 弹一句中文。
 */
export const saveDraft = (id: number, title: string, contentMd: string) =>
  invokeApi<Article>('save_draft', { id, title, contentMd })

/**
 * 发起生成。**立刻返回**任务记录，正文在后台流式产出。
 *
 * `materialId` 传 `null` 表示「不用素材，凭人设写」。
 */
export const generateArticle = (ipId: number, materialId?: number | null) =>
  invokeApi<TaskRun>('generate_article', { ipId, materialId: materialId ?? null })

/**
 * 局部重写。**区间是 UTF-16 下标**（前端原生下标），
 * 后端换算成字节下标再切片——前端**不要**自己换算。
 */
export const regenerateSection = (id: number, start: number, end: number) =>
  invokeApi<TaskRun>('regenerate_section', { id, start, end })

/**
 * 取消生成。
 *
 * **Rust 侧返回 `()`，序列化成 JSON 就是 `null`**——直接透传的话，
 * 调用方拿到的是 `null`，跟 `withToast` 的「失败也返回 `null`」撞在一起，
 * 分不清「取消成功了」和「取消失败了」。这里包一层：成功返回 `true`。
 */
export const cancelGenerate = async (taskId: number): Promise<boolean> => {
  await invokeApi<null>('cancel_generate', { taskId })
  return true
}

/**
 * 把 `article.qualityNote` 里的 JSON 原文解析成质检报告。
 *
 * **解析失败返回 `null`，不抛错**：这一列是自由文本，
 * 旧行里可能躺着别的内容——解析不出来就当「没有报告」，
 * 不该让打开文章这件事整个失败。
 *
 * **八个字段每一个都要验**：报告的类型有八个必填字段
 * （`words` / `wordsOk` / `blocked` / `bannedHits` / `structureOk` /
 * `simScore` / `personaOk` / `notes`）。**少验一个，那一个字段就是
 * `undefined`**——类型上却会被当成 `boolean` / `number | null`，
 * 那是**类型撒谎**。创作台的质检面板会照样渲染它：
 * 「字数合格」显示成不合格、「人设一致」显示成不一致、
 * `simScore` 渲染出「最高 undefined%」。**那比没有报告更糟**——
 * 用户会以为质检真的判了不合格。
 *
 * **所以少一个字段就返回 `null`**（当「没有报告」），
 * 而不是塞一个半份的报告进去。
 *
 * **`simScore` 的 `null` 是合法值**：它表示「没有可比的历史文章」
 * （这个人设下的第一篇），**不是**「字段缺失」——两者要分清。
 */
export const parseQualityReport = (
  note: string | null | undefined,
): QualityReport | null => {
  // **`note == null` 同时挡 `null` 与 `undefined`**：
  // 只挡 `null` 的话，`undefined` 会走到 `.trim()` 上抛 TypeError——
  // 那与「解析失败返回 null，不抛错」的承诺相悖。
  if (note == null || note.trim() === '') return null
  let parsed: unknown
  try {
    parsed = JSON.parse(note)
  } catch {
    return null
  }
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return null
  const v = parsed as Record<string, unknown>
  const { words, wordsOk, blocked, bannedHits, structureOk, simScore, personaOk, notes } = v
  if (typeof words !== 'number') return null
  if (typeof wordsOk !== 'boolean') return null
  if (typeof blocked !== 'boolean') return null
  if (!Array.isArray(bannedHits)) return null
  if (typeof structureOk !== 'boolean') return null
  // **`null` 合法**（没有可比的历史文章）；**键整个缺失不合法**。
  if (typeof simScore !== 'number' && simScore !== null) return null
  if (typeof personaOk !== 'boolean') return null
  if (!Array.isArray(notes)) return null
  // **数组的元素也必须是字符串**：报告里这两个数组都是字符串列表
  // （`Vec<String>`），混进别的类型时面板会渲染出乱七八糟的内容。
  if (!bannedHits.every((x) => typeof x === 'string')) return null
  if (!notes.every((x) => typeof x === 'string')) return null
  return {
    words,
    wordsOk,
    blocked,
    bannedHits: bannedHits as string[],
    structureOk,
    simScore,
    personaOk,
    notes: notes as string[],
  }
}

/**
 * **重导出三个事件载荷类型**。
 *
 * 生成界面要订阅那两个事件，拿到载荷得先有类型——
 * 所以这三个类型在这一层就拿得到：
 * - `StreamChunk` 是流式正文事件的载荷；
 * - `ArticleReady` 是生成完成事件的载荷；
 * - `QualityReport` 是 `ArticleReady.report` 的类型。
 */
export type { ArticleReady, QualityReport, StreamChunk }
```

- [ ] **Step 3: 给设置 API 加三个密钥命令**

在 `src/api/settings.ts` 末尾追加：

```ts
/**
 * 写入模型密钥。
 *
 * **明文只进系统钥匙串**：不落配置文件、不进日志、**后端不回显**。
 * 后端返回 `null`（Rust 侧的 `()`），所以这里包一层，
 * 让调用方拿到的是「成功 / 失败」而不是 `null`。
 */
export const setApiKey = async (apiKey: string): Promise<boolean> => {
  await invokeApi<null>('set_api_key', { apiKey })
  return true
}

/**
 * 有没有配模型密钥。**只回有没有，绝不回明文**。
 *
 * **钥匙串读不出来也按「没有」算**：没这条记录、钥匙串打不开，
 * 都回「没有」——这里问的是「配没配」，不是「钥匙串健康吗」。
 */
export const hasApiKey = () => invokeApi<boolean>('has_api_key')

/** 删掉密钥。**删不存在的记录也算成功**（后端是幂等删除）。 */
export const deleteApiKey = async (): Promise<boolean> => {
  await invokeApi<null>('delete_api_key')
  return true
}
```

- [ ] **Step 4: 写 API 契约测试**

创建 `src/api/__tests__/article.test.ts`：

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
  cancelGenerate,
  generateArticle,
  GENERATE_JOB,
  getArticle,
  listArticles,
  parseQualityReport,
  READY_EVENT,
  regenerateSection,
  saveDraft,
  STREAM_EVENT,
} from '../article'

/**
 * IPC 契约护栏：命令名与参数键不得漂移。
 *
 * 后端 Rust 侧写的是 `ip_id` / `material_id`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`——
 * 前端必须发 `ipId` / `materialId`。传 snake_case 会得到
 * "missing required key"，而那是**运行期**才炸，编译期看不出来。
 */
describe('api/article 命令契约', () => {
  /** 依次调用全部命令，返回 invoke 的调用记录。 */
  async function callAll() {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)
    await listArticles(7)
    await getArticle(3)
    await saveDraft(3, '标题', '正文')
    await generateArticle(7)
    await regenerateSection(3, 10, 20)
    await cancelGenerate(9)
    return vi.mocked(invoke).mock.calls
  }

  it('命令名不得漂移', async () => {
    const calls = await callAll()

    expect(calls.map((c) => c[0])).toEqual([
      'list_articles',
      'get_article',
      'save_draft',
      'generate_article',
      'regenerate_section',
      'cancel_generate',
    ])
  })

  it('参数键必须是 camelCase', async () => {
    const calls = await callAll()

    expect(calls[0][1]).toEqual({ ipId: 7, status: null, limit: null })
    expect(calls[1][1]).toEqual({ id: 3 })
    expect(calls[2][1]).toEqual({ id: 3, title: '标题', contentMd: '正文' })
    expect(calls[3][1]).toEqual({ ipId: 7, materialId: null })
    // **区间是 UTF-16 下标**：原样传，不在前端换算。
    expect(calls[4][1]).toEqual({ id: 3, start: 10, end: 20 })
    expect(calls[5][1]).toEqual({ taskId: 9 })
  })

  it('可选参数的非 null 值必须原样传给后端', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)

    await listArticles(7, 'draft', 20)
    await generateArticle(7, 42)

    // **为什么单独钉这一档**：上面那条只验了「不传」的那一档（全是 null）。
    // 把 `materialId: materialId ?? null` 改成写死的 `materialId: null`，
    // 「用素材生成」这条路就被悄悄掐掉了，而上面那条**照样全绿**。
    const calls = vi.mocked(invoke).mock.calls
    expect(calls[0][1]).toEqual({ ipId: 7, status: 'draft', limit: 20 })
    expect(calls[1][1]).toEqual({ ipId: 7, materialId: 42 })
  })

  it('取消命令成功时回 true 而不是 null', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue(null as never)

    await expect(cancelGenerate(9)).resolves.toBe(true)
  })
})

/**
 * 事件名不许漂移。
 *
 * 前端这两个常量是后端 `commands::article` 里那两个常量的**手工抄写**副本，
 * 两侧之前都没有断言这个字面量。任一侧漂移，前端就会去订阅
 * **后端永远不发**的事件——生成界面一直转圈，而所有测试全绿。
 *
 * **Rust 侧也有一条断言同名常量的测试**：两边各钉一半，
 * 合起来才抓得住单侧漂移（只钉一边的话，另一边改了照样全绿）。
 */
describe('api/article 事件名', () => {
  it('流式正文与生成完成的事件名不得漂移', () => {
    expect(STREAM_EVENT).toBe('task://stream')
    expect(READY_EVENT).toBe('task://ready')
  })
})

/**
 * **生成任务的 job 名不许漂移。**
 *
 * 进度事件带着 `job` 名，前端要靠它把「生成」的终态与「采集」的终态分开。
 * 手抄一份的话，后端一改名，前端就会**静默丢掉所有终态进度**——
 * 界面一直转圈、没有任何报错，而**所有测试照样全绿**。
 *
 * **Rust 侧也有一条断言同名常量的测试**：两边各钉一半，
 * 合起来才抓得住单侧漂移（只钉一边的话，另一边改了照样全绿）。
 */
describe('api/article 任务名', () => {
  it('生成任务的 job 名不得漂移', () => {
    expect(GENERATE_JOB).toBe('generate_article')
  })
})

/**
 * 质检报告的解析。
 *
 * **后端把整份报告以 JSON 原文存进 `article.quality_note`**，
 * 打开一篇已存文章时要把那份原文解析回结构化的报告——
 * 不解析的话「打开旧文章」时质检面板永远是空的。
 *
 * **这一列是自由文本**：旧行里可能躺着别的内容（甚至不是 JSON），
 * 所以解析失败必须**返回 `null` 而不是抛错**——
 * 不该让「打开一篇文章」这件事整个失败。
 */
describe('api/article 质检报告解析', () => {
  /** 一份完整的报告（字段与后端 `models::QualityReport` 一一对应）。 */
  const aReport = {
    words: 120,
    wordsOk: true,
    blocked: false,
    bannedHits: [] as string[],
    structureOk: true,
    simScore: null as number | null,
    personaOk: true,
    notes: ['字数合格'],
  }

  it('能解析出完整的质检报告', () => {
    expect(parseQualityReport(JSON.stringify(aReport))).toEqual(aReport)
  })

  /**
   * **`simScore` 的 `null` 是合法值**，不是「字段缺失」。
   *
   * `null` 表示「没有可比的历史文章」（这个人设下的第一篇）——
   * 后端 `models::QualityReport` 的 `sim_score` 是 `Option<f64>`，
   * 没有 `#[serde(default)]` 也没有 `skip_serializing_if`，
   * 所以 `None` **一定**序列化成 `null`。
   */
  it('simScore 为 null 时也能解析出来', () => {
    const raw = { ...aReport, simScore: null }
    expect(parseQualityReport(JSON.stringify(raw))).toEqual(raw)
  })

  it('空内容与空白都算「没有报告」', () => {
    expect(parseQualityReport(null)).toBeNull()
    expect(parseQualityReport('')).toBeNull()
    expect(parseQualityReport('   ')).toBeNull()
  })

  it('undefined 也算「没有报告」，且不抛错', () => {
    // **只挡 `null` 的话，`undefined` 会走到 `.trim()` 上抛 TypeError**——
    // 那与「解析失败返回 null，不抛错」的承诺相悖。
    expect(() => parseQualityReport(undefined)).not.toThrow()
    expect(parseQualityReport(undefined)).toBeNull()
  })

  it('不是 JSON 的文本解析不出报告，且不抛错', () => {
    expect(() => parseQualityReport('这不是 JSON')).not.toThrow()
    expect(parseQualityReport('这不是 JSON')).toBeNull()
    // 截断的 JSON 也是「不是 JSON」
    expect(parseQualityReport('{"words": 1')).toBeNull()
  })

  it('形状不对的 JSON 解析不出报告', () => {
    // 少字段
    expect(parseQualityReport('{"a":1}')).toBeNull()
    // 类型不对
    expect(parseQualityReport(JSON.stringify({ ...aReport, words: '120' }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, blocked: 'false' }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, bannedHits: '无' }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, notes: {} }))).toBeNull()
    // 数组不是报告
    expect(parseQualityReport('[]')).toBeNull()
    expect(parseQualityReport('null')).toBeNull()
  })

  /**
   * **八个字段每一个都要验。**
   *
   * 少验一个，那一个字段就是 `undefined`——类型上却会被当成
   * `boolean` / `number | null`，那是**类型撒谎**：
   * 质检面板会把「字数合格」显示成不合格、「人设一致」显示成不一致、
   * `simScore` 渲染出「最高 undefined%」。
   * **那比没有报告更糟**：用户会以为质检真的判了不合格。
   *
   * 所以缺任何一个字段都必须**整个当「没有报告」**。
   */
  it('八个字段缺任何一个都解析不出报告', () => {
    // 少一个布尔字段
    expect(parseQualityReport(JSON.stringify({ ...aReport, wordsOk: undefined }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, structureOk: undefined }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, personaOk: undefined }))).toBeNull()
    // **`simScore` 的键整个缺失** ≠ `simScore: null`：
    // 前者是「字段没有」，后者是「没有可比的历史文章」。
    expect(parseQualityReport(JSON.stringify({ ...aReport, simScore: undefined }))).toBeNull()
    // 类型不对
    expect(parseQualityReport(JSON.stringify({ ...aReport, simScore: '0.5' }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, wordsOk: 'yes' }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, structureOk: 1 }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, personaOk: 'yes' }))).toBeNull()
  })
})
```

- [ ] **Step 5: 运行测试确认通过**

```bash
pnpm test -- src/api/__tests__/article.test.ts
```

Expected: PASS（13 条）。

- [ ] **Step 6: 类型检查**

```bash
pnpm exec vue-tsc --noEmit
```

Expected: 无错误。

- [ ] **Step 7: 提交**

```bash
git add src/types/models.ts src/api/article.ts src/api/settings.ts src/api/__tests__/article.test.ts
git commit -m "feat(web): 文章与密钥的前端类型和 API 封装"
```

---

## Task 13：创作台状态

**Files:**
- Create: `src/stores/article.ts`
- Create: `src/stores/__tests__/article.test.ts`
- Modify: `src/api/article.ts`
- Modify: `src/api/__tests__/article.test.ts`
- Modify: `src-tauri/src/commands/article.rs`

- [ ] **Step 1: 写失败测试**

创建 `src/stores/__tests__/article.test.ts`：

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

/**
 * **必须用 `vi.hoisted`**：`vi.mock` 的工厂函数会被 vitest 提升到文件顶部，
 * 而 `import` 语句又比模块体先执行。若把 `vi.fn()` 写在普通 `const` 里，
 * 工厂在模块体执行**之前**就跑到了 → 变量还在 TDZ。
 */
const { api, toast, info } = vi.hoisted(() => ({
  api: {
    listArticles: vi.fn(),
    getArticle: vi.fn(),
    saveDraft: vi.fn(),
    generateArticle: vi.fn(),
    regenerateSection: vi.fn(),
    cancelGenerate: vi.fn(),
    parseQualityReport: vi.fn(),
  },
  toast: vi.fn(),
  /**
   * **中性提示的出口，要与 `toastError` 分开**：
   * 复用同一个 mock 就分不清「弹的是哪种提示」，
   * 「取消已受理」这类**不是错误**的提示会被红色错误条吞掉。
   */
  info: vi.fn(),
}))

vi.mock('../../api/article', () => ({
  STREAM_EVENT: 'task://stream',
  READY_EVENT: 'task://ready',
  GENERATE_JOB: 'generate_article',
  listArticles: api.listArticles,
  getArticle: api.getArticle,
  saveDraft: api.saveDraft,
  generateArticle: api.generateArticle,
  regenerateSection: api.regenerateSection,
  cancelGenerate: api.cancelGenerate,
  parseQualityReport: api.parseQualityReport,
}))

/**
 * 必须 mock 掉 `../../api/material`。
 *
 * store 从 `../api/material` import `PROGRESS_EVENT`（**不在本地重抄一份**：
 * 抄的那份会漂移，而漂移的后果是「前端去订阅后端永远不发的事件」）。
 *
 * 不 mock 的话会加载真的 `api/material.ts`——它 `import { invokeApi } from './client'`，
 * 而 `../../api/client` 被 mock 掉了、`invokeApi` 不存在：
 * 眼下不会立刻炸，但这个隐患不该留着。
 *
 * 参考 `src/stores/__tests__/material.test.ts` 的写法。
 */
vi.mock('../../api/material', () => ({
  PROGRESS_EVENT: 'task://progress',
}))

/**
 * 捕获事件订阅的处理器，测试里手动触发。
 *
 * **累积式**（同一个事件被订阅几次就有几个处理器）：
 * 覆盖式（`handlers[name] = h`）会**天然看不见重复订阅**——
 * 重复订一遍时后一个把前一个盖掉，看起来一切正常，
 * 而实际上同一条事件会被**处理两遍**（正文变成双份）。
 */
const handlers: Record<string, Array<(p: unknown) => void>> = {}

/** 触发一次事件：把它的**所有**处理器都叫一遍。 */
function emit(name: string, payload: unknown): void {
  for (const h of handlers[name] ?? []) h(payload)
}

vi.mock('../../api/events', () => ({
  onEvent: vi.fn(async (name: string, h: (p: unknown) => void) => {
    ;(handlers[name] ??= []).push(h)
    return () => {}
  }),
}))

/**
 * 必须 mock 掉 `api/client`：它在模块顶层 import 了 naive-ui 的
 * `createDiscreteApi`，而本机 vitest 是 `environment: 'node'`（没有 DOM）。
 *
 * **语义要跟真的 `withToast` 一致**：失败时返回 `null`，
 * 而且**弹一句中文**（真的那个是 `${label}失败: ${中文原因}`）。
 *
 * **不照抄这句的后果**：「订阅失败要弹一句中文」那条就测不出来——
 * 真的 `withToast` 会弹，mock 里的不会，两边语义不一样。
 */
vi.mock('../../api/client', () => ({
  withToast: async (p: Promise<unknown>, label: string) => {
    try {
      return await p
    } catch (e) {
      const raw = e instanceof Error ? e.message : String(e)
      toast(`${label}失败: ${/[一-龥]/.test(raw) ? raw : '未知原因'}`)
      return null
    }
  },
  toastError: toast,
  toastInfo: info,
}))

import { useArticleStore } from '../article'
import { onEvent } from '../../api/events'
import type { Article, QualityReport } from '../../types/models'

/** 让挂起的 promise 有机会推进。 */
const flush = () => new Promise((r) => setTimeout(r, 0))

/** 一篇够用的文章。 */
function anArticle(id = 1, ipId = 7): Article {
  return {
    id,
    ipId,
    materialId: null,
    promptId: null,
    title: '标题',
    contentMd: '正文',
    variants: null,
    status: 'draft',
    qualityNote: null,
    contentWords: 2,
    simScore: null,
    createdAt: null,
    updatedAt: null,
  }
}

/** 一份「全绿」的质检报告。 */
function aReport(): QualityReport {
  return {
    words: 2,
    wordsOk: true,
    blocked: false,
    bannedHits: [],
    structureOk: true,
    simScore: null,
    personaOk: true,
    notes: [],
  }
}

/** 一条任务记录。 */
function aTask(id = 42) {
  return {
    id,
    job: 'generate_article',
    status: 'queued',
    message: null,
    attempt: 0,
    startedAt: null,
    endedAt: null,
  }
}

describe('创作台 store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    for (const k of Object.keys(handlers)) delete handlers[k]
    vi.mocked(toast).mockReset()
    vi.mocked(info).mockReset()
    for (const fn of Object.values(api)) vi.mocked(fn).mockReset()
    // **事件订阅的 mock 也要重置**：否则上一条测试订过的次数会被算到下一条头上，
    // 「只订阅一次」那条断言就成了假阳性。
    vi.mocked(onEvent).mockReset()
    vi.mocked(onEvent).mockImplementation(async (name: string, h: (p: unknown) => void) => {
      ;(handlers[name] ??= []).push(h)
      return () => {}
    })
    api.listArticles.mockResolvedValue([anArticle()])
    api.getArticle.mockResolvedValue(anArticle())
    api.saveDraft.mockResolvedValue(anArticle())
    api.generateArticle.mockResolvedValue(aTask(42))
    api.regenerateSection.mockResolvedValue(aTask(43))
    api.cancelGenerate.mockResolvedValue(true)
    api.parseQualityReport.mockReturnValue(null)
  })

  it('流式片段按到达顺序拼成正文', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://stream', { taskId: 42, articleId: null, delta: '第一段', done: false })
    emit('task://stream', { taskId: 42, articleId: null, delta: '第二段', done: false })

    expect(store.streaming).toBe('第一段第二段')
  })

  it('别人任务的片段不许拼进来', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://stream', { taskId: 999, articleId: null, delta: '别人的', done: false })

    expect(store.streaming).toBe('')
  })

  it('收到完成回执后文章与质检报告都到位', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })

    expect(store.current?.id).toBe(5)
    expect(store.report?.blocked).toBe(false)
    expect(store.generating).toBe(false)
  })

  it('保存命中禁用词时报错并把原因留在界面上', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    api.saveDraft.mockRejectedValue(new Error('正文包含禁用词: 最好'))

    const ok = await store.save('标题', '这里有最好两个字')

    expect(ok).toBe(false)
    expect(store.lastError, '后端给的中文原因原样留在界面上').toBe('正文包含禁用词: 最好')
    expect(toast, '后端给的中文原因原样弹出来').toHaveBeenCalledWith('正文包含禁用词: 最好')
  })

  /**
   * **英文异常不进界面。**
   *
   * `api/client.ts` 的口径是「**英文原文只进控制台**」
   * （`withToast` 里是 `hasChinese(raw) ? raw : '未知原因'`）。
   * `save()` 自己 try/catch 之后弹的那一句也要走同一道检查，
   * 否则 Tauri 框架产的英文异常会直接糊在界面上。
   *
   * **`lastError` 也走同一道检查**：页面是 `<n-alert>{{ art.lastError }}</n-alert>`，
   * **原样上屏**。Tauri 框架级的错误（参数键不对、命令找不到）会把
   * `"invalid args: missing field ..."` 直接糊在红条上——
   * 与「英文原文只进控制台」的口径冲突。
   *
   * **兜底那一句要自带上下文**：光一个「未知原因」用户不知道是什么失败——
   * 红条上写着「未知原因」、弹出来的也是「未知原因」，两边都只有四个字。
   * 所以英文兜底拼成「保存草稿失败: 未知原因」。
   *
   * **两个通道用同一个字符串**：红条上写什么，弹出来就是什么。
   */
  it('保存失败时，英文异常只进控制台，界面上说「保存草稿失败: 未知原因」', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    api.saveDraft.mockRejectedValue(new Error('invalid args: missing field `kind`'))

    const ok = await store.save('标题', '正文')

    expect(ok).toBe(false)
    expect(store.lastError, '英文原文不许上屏').not.toContain('missing field')
    expect(store.lastError, '英文异常给一句自带上下文的兜底中文').toBe('保存草稿失败: 未知原因')
    expect(toast, '英文原文不进界面').toHaveBeenCalledWith('保存草稿失败: 未知原因')
  })

  /**
   * **没有正在编辑的文章时，局部重写也要说一句。**
   *
   * 与 `save()` 同一口径（`save()` 会写 `lastError`）——
   * 同一情形下两套口径不齐，是「这个按钮怎么没反应」的来源。
   *
   * **不弹 toast**：页面的 `onRewrite` 自己已经有一道守卫会弹「先打开一篇文章」，
   * store 再弹一句就是**两条**。
   */
  it('没有正在编辑的文章时，局部重写会说一句', async () => {
    const store = useArticleStore()

    await store.rewriteSection(0, 2)

    expect(store.lastError).toBe('没有正在编辑的文章')
    expect(api.regenerateSection, '没有文章就不该发请求').not.toHaveBeenCalled()
    expect(toast, '页面自己有守卫，store 不再弹一句').not.toHaveBeenCalled()
  })

  /**
   * **还没加载过人设列表时，保存照样要写回编辑态。**
   *
   * `ipId` 为 `null` 的意思是「**还不知道在看谁的人设**」，
   * **不是**「换了人设」——后者是 `ipId.value !== a.ipId`。
   *
   * 把两者混为一谈的话：没加载过列表就用 `selectArticle` 打开一篇、
   * 保存成功后**编辑态不写回**（正文与质检报告都停在保存前那一份），
   * 而保存本身是成功的——用户看不到任何提示。
   */
  it('还没加载过人设列表时，保存照样要写回编辑态', async () => {
    const newNote = '{"words":9}'
    const saved = { ...anArticle(1), contentMd: '新正文', qualityNote: newNote }
    const newReport = aReport()
    api.saveDraft.mockResolvedValue(saved)
    // **按 qualityNote 区分**：打开时那一列是空的 → 没有报告；
    // 保存后后端重算并写回 → 这一列有内容 → 才解析出报告。
    api.parseQualityReport.mockImplementation((note: string | null) =>
      (note === newNote ? newReport : null),
    )
    const store = useArticleStore()
    // **不调 `loadArticles`**：`ipId` 还是 null——「还不知道在看谁」
    await store.selectArticle(1)
    expect(store.report, '打开时还没有报告').toBeNull()

    const ok = await store.save('标题', '新正文')

    expect(ok).toBe(true)
    expect(store.current?.contentMd, '保存后那一份要写回').toBe('新正文')
    expect(store.streaming, '流式正文要写回保存后的新正文').toBe('新正文')
    expect(store.report, '质检报告要重新解析保存后那一份').toEqual(newReport)
  })

  /**
   * **保存响应回来时，不许把编辑态拉回上一篇。**
   *
   * 保存期间 `generating` 一直是 false，所以「点保存 → 立刻点另一篇文章」
   * 是**可达**的：此时 `current` 已经被换成 B，保存响应回来又把编辑态
   * 拉回 A → 用户选 B 的动作被**静默回滚**、B 里刚敲的字被覆盖。
   * 跨人设更糟（会把 A 的正文写进 B 的编辑框）。
   */
  it('保存响应回来时，不许把编辑态拉回上一篇', async () => {
    const articleA = { ...anArticle(1), contentMd: 'A 的正文' }
    const articleB = { ...anArticle(2), contentMd: 'B 的正文' }
    let resolveSave: (v: unknown) => void = () => {}
    api.saveDraft.mockReset()
    api.saveDraft.mockImplementationOnce(
      () => new Promise((r) => { resolveSave = r }),
    )
    const store = useArticleStore()
    // **先加载人设的列表**：这样「还在同一个人设下」这一条是成立的，
    // 落下来时只能由「还是不是同一篇」这一条来判——测的才是这一条。
    await store.loadArticles(7)
    api.getArticle.mockResolvedValueOnce(articleA)
    await store.selectArticle(1)
    expect(store.current?.id).toBe(1)

    // 保存在飞
    const p = store.save('标题', 'A 的正文')
    await flush()

    // 用户在保存还在飞的时候点了另一篇
    api.getArticle.mockResolvedValueOnce(articleB)
    await store.selectArticle(2)
    expect(store.current?.id, '已经切到 B 了').toBe(2)

    // 保存的响应这时才回来
    resolveSave(articleA)
    await p

    expect(store.current?.id, '保存响应不许把编辑态拉回 A').toBe(2)
    expect(store.streaming, 'B 的正文不许被 A 覆盖').toBe('B 的正文')
  })

  /**
   * **文章不属于当前在看的人设时，保存响应不许写回编辑态。**
   *
   * 这是「**还在同一个人设下**」那条纵深检查的护栏：
   * `current` 还是同一篇（`sameArticle` 成立），但这篇文章属于**别的人设**
   * ——写回编辑态就等于把别的人设的文章摆到当前人设的界面里。
   *
   * **换人设通常走 `loadArticles`**，它会**同步**把 `current` 清成 null，
   * 于是「还是不是同一篇」那条先拦住了。这条测的是**那个夹缝**：
   * 文章本身不属于当前人设，而编辑框里还开着它。
   */
  it('文章不属于当前在看的人设时，保存响应不许写回编辑态', async () => {
    const foreign = { ...anArticle(1, 9), contentMd: '原正文' }
    const saved = { ...anArticle(1, 9), contentMd: '保存后的正文', qualityNote: '{"words":9}' }
    const newReport = aReport()
    api.saveDraft.mockResolvedValue(saved)
    // **按 qualityNote 区分**：打开时那列是空的 → 没有报告；
    // 保存后后端写回 → 这一列有内容 → 才解析出报告。
    api.parseQualityReport.mockImplementation((note: string | null) =>
      (note === saved.qualityNote ? newReport : null),
    )
    const store = useArticleStore()
    // **正在看人设 7**
    await store.loadArticles(7)
    // **打开的却是人设 9 的那篇**
    api.getArticle.mockResolvedValueOnce(foreign)
    await store.selectArticle(1)
    expect(store.current?.ipId, '开着的是别的人设的那篇').toBe(9)
    expect(store.report, '打开时还没有报告').toBeNull()

    const ok = await store.save('标题', '保存后的正文')

    expect(ok, '保存本身是成功的（存回这篇文章自己的人设名下）').toBe(true)
    expect(store.current?.contentMd, '编辑态不许被写回').toBe('原正文')
    expect(store.streaming, '流式正文不许被写回').toBe('原正文')
    expect(store.report, '质检报告不许被写回').toBeNull()
  })

  it('取消生成会调后端的取消命令', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    await store.cancel()

    expect(api.cancelGenerate).toHaveBeenCalledWith(42)
  })

  it('收到终态进度却没收到回执 = 这次失败了', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    expect(store.generating).toBe(false)
    expect(store.lastError).toContain('生成失败')
  })

  /**
   * **终态进度的文案有四种**，不是一种。
   *
   * 后端给的是「生成已取消」时，界面就要说「生成已取消」——
   * **不能**改写成「生成失败」：用户自己点的取消，
   * 显示「失败」是倒退（他会以为出错了）。
   */
  it('终态进度是「生成已取消」时就说取消，不说失败', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成已取消',
      done: true,
    })

    expect(store.lastError).toBe('生成已取消')
    expect(store.lastError, '取消不是失败').not.toContain('生成失败')
    expect(store.generating).toBe(false)
  })

  /**
   * 任务体崩了时后端给的是「任务异常中断」——
   * 那句话比笼统的「生成失败」具体，**照原样留着**。
   */
  it('终态进度是「任务异常中断」时保留后端原话', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '任务异常中断',
      done: true,
    })

    expect(store.lastError).toBe('任务异常中断')
    expect(store.generating).toBe(false)
  })

  /**
   * **生成失败后，编辑框里不许留着半截正文。**
   *
   * `onProgress` 收到**终态**进度时只清了 `streamingTaskId` 与 `lastError`，
   * **没动 `streaming`**——而 `streaming` 里此时是**流式吐出来的半截正文**。
   * 创作台的编辑框是 `watch(() => art.streaming, …)` 喂的，
   * 于是那半截正文直接进了编辑框。
   *
   * 此时的 `current` 还是**上一篇**（生成的是**新**文章）→
   * 用户一点「保存」，半截正文就被写进**上一篇**——
   * 上一篇已保存的原文被覆盖。
   *
   * **要恢复的不变量**：`streaming` 永远属于 `current`。
   */
  it('生成失败后，编辑框回到当前文章的正文，不留半截正文', async () => {
    const store = useArticleStore()
    // 先打开一篇：生成的是**新**文章，`current` 仍然是这一篇
    await store.selectArticle(1)
    await store.generate(7, null)
    await flush()

    // 流式吐了几段
    emit('task://stream', { taskId: 42, articleId: null, delta: '半截正文', done: false })
    expect(store.streaming, '流式正文先进来').toBe('半截正文')

    // 收到终态失败进度
    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    expect(store.streaming, '半截正文不许留在编辑框里').toBe(store.current?.contentMd)
    expect(store.streaming, '要回到当前文章的正文').toBe('正文')
    expect(store.lastError, '失败原因要留在界面上').toContain('生成失败')
  })

  it('采集任务的进度不影响创作台', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'collect_materials',
      taskId: 42,
      pct: 100,
      msg: '采集完成',
      done: true,
    })

    expect(store.generating).toBe(true)
    expect(store.lastError).toBeNull()
  })

  /**
   * **生成中的进度（`done = false`）不许被当成终态。**
   *
   * 后端每次生成都会**先发一条 `done = false` 的「正在生成」**，
   * 之后才是分片与终态进度。`onProgress` 里那句 `if (!p.done) return`
   * 就是把非终态挡在外面的闸门。
   *
   * 去掉它，那条「正在生成」会被当成**失败**：转圈立刻停掉、
   * 正文永远不流，而界面上只显示「正在生成」四个字——**一句报错都没有**。
   */
  it('生成中的进度（done 为 false）不改变状态，正文照常流', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 10,
      msg: '正在生成',
      done: false,
    })

    expect(store.generating, '还在生成，不该停').toBe(true)
    expect(store.lastError, '非终态进度不许变成错误文案').toBeNull()

    emit('task://stream', { taskId: 42, articleId: null, delta: '第一段', done: false })
    expect(store.streaming, '正文照常流').toBe('第一段')
  })

  /**
   * **生成新文章时，旧的流式正文要清掉。**
   *
   * `onChunk` 只做 `streaming.value += c.delta`，它**不认得**缓冲区里
   * 原来装的是谁的内容。所以发起生成时必须清空——不然第一片分片会
   * **拼在上一篇的正文后面**，点保存就把这段混合文本写进库里。
   */
  it('生成新文章时，旧的流式正文要清掉', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    expect(store.streaming, '先打开一篇，编辑框里有正文').toBe('正文')

    await store.generate(7, null)

    expect(store.streaming, '生成新文章，旧正文不许留着').toBe('')

    emit('task://stream', { taskId: 42, articleId: null, delta: '第一段', done: false })
    expect(store.streaming, '分片不许拼在旧正文后面').toBe('第一段')
  })

  /**
   * **局部重写不许清空 `streaming`。**
   *
   * 创作台的编辑框是 `watch(() => art.streaming, v => { draftBody.value = v })`
   * 喂的：`streaming` 一清空，编辑框**立刻**就没了——
   * 不是「等重写完了才换」，是**点下按钮那一刻就空了**。
   *
   * 而局部重写要走一次模型调用，可能要几十秒。
   */
  it('局部重写发起后不会清空编辑框里的正文', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    expect(store.streaming).toBe('正文')

    await store.rewriteSection(0, 2)

    expect(store.streaming, '局部重写不是流式的，正文要保持原样').toBe('正文')
    expect(store.generating).toBe(true)
  })

  /**
   * **重写失败时，正文更不能消失。**
   *
   * 早先 `rewriteSection` 里那句 `streaming.value = ''` 会让失败路径
   * 把编辑框**永久停在空白**——用户刚才那段正文在界面上消失了，
   * 他会以为改坏了（其实后端根本没改，原文还在库里）。
   */
  it('局部重写失败时不会把用户的正文清空', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    await store.rewriteSection(0, 2)

    emit('task://progress', {
      job: 'generate_article',
      taskId: 43,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    expect(store.streaming, '失败时也不能把正文清空').toBe('正文')
    expect(store.lastError).toContain('生成失败')
    expect(store.generating).toBe(false)
  })

  /**
   * **成功那次的终态进度不许被当成失败。**
   *
   * 后端保证**先发完成回执、再发终态进度**，所以回执已经进了缓冲时，
   * 同 task id 的终态进度就是成功那次的**尾巴**——
   * 它要是被当成失败记下来，这次生成就会被判成「失败」。
   *
   * **为什么它不会被当成失败**：尾巴进的是失败缓冲，
   * 但 `consumeEarly()` **先查成功缓冲**——认领到回执时，
   * 会连带删掉**同一个 task id** 的那条失败记录。
   */
  it('回执先到之后同 task id 的终态进度不会把这次判成失败', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    // 回执先到（进缓冲）
    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })
    // 成功那次的尾巴：同 task id 的终态进度
    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成完成',
      done: true,
    })
    resolveGen(aTask(42))
    await p

    expect(store.current?.id, '这次是成功的').toBe(5)
    expect(store.lastError, '成功就不该有失败文案').toBeNull()
    expect(store.generating).toBe(false)
  })

  /**
   * **正常顺序下（invoke 先返回），成功那次的尾巴也不该被当成失败。**
   *
   * 这一条与上面那条走的是**不同的路径**：
   * 上面是「回执先到」（尾巴进缓冲，靠 `consumeEarly()` 认领时清掉），
   * 这一条是「invoke 先返回」——回执已经把这次收尾了，
   * 尾巴到达时 `streamingTaskId` 已经是 null，**不是自己那个任务**。
   *
   * **这条真正验证的是**：尾巴**不会**把这次判成失败。
   * 断言只有三条：文章到位（`current.id`）、没有失败文案（`lastError`）、
   * 不再转圈（`generating`）。
   *
   * **它没有验证的**：尾巴到底进没进缓冲。
   * `onProgress` 里 `if (pendingGenerates.value > 0)` 那个判据
   * **在正确性上是观察不到的**（任务 id 唯一，陈旧记录不会被误认领），
   * 它是**内存卫生**（别让陈旧事件占着缓冲、把有用的挤出去）——
   * 那条不变量另有测试盯着（缓冲封顶那两条）。
   */
  it('正常顺序下（任务记录先返回），成功那次的尾巴不会把这次判成失败', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    // 回执到了：这次已经收尾
    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })
    // 后端紧接着补的终态进度（成功那次的尾巴）
    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成完成',
      done: true,
    })

    expect(store.current?.id, '这次是成功的').toBe(5)
    expect(store.lastError, '成功就不该有失败文案').toBeNull()
    expect(store.generating).toBe(false)
  })

  /**
   * **第二次生成被入口守卫拒绝，第一个生成不受影响。**
   *
   * `streamingTaskId` 只有一个槽：第二个任务回来时会把第一个的任务 id 顶掉，
   * 第一个的回执（`42 !== 43`）就被当成「别人的」丢掉 →
   * **文章已经在后端落库了，界面永远不显示**；失败时更是**一句报错都没有**。
   *
   * 所以**本页面一次只支持一个生成**，第二个在**入口**就被拒绝：
   * **连请求都不发**（`generateArticle` 只被调一次）。
   *
   * 这条同时钉住两件事：
   * - **入口守卫还在**：去掉它 → 两个 invoke 都发出去 → `generateArticle` 变两次；
   * - **在途订阅的去重还在**：两个并发调用 await 的是**同一个**订阅 promise，
   *   去掉 `listening` 那个在途缓存 → 两个调用各订一遍 → `onEvent` 变六次 →
   *   重复订阅会把同一条分片处理两遍（正文变成双份）。
   */
  it('并发发起第二次生成时：它被入口守卫拒绝，第一个生成不受影响', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    // **同一个 tick 里的第二次点击**（不等第一个发起完）：
    // 两个调用会 await **同一个**在途订阅 promise（`listening` 缓存保证的），
    // 续体按注册顺序跑 → 第一个先过守卫，第二个看到 `generating` 已被顶高 → 被拒。
    const p = store.generate(7, null)
    const p2 = store.generate(7, null)
    await flush()

    expect(vi.mocked(onEvent), '三个事件只订阅一次').toHaveBeenCalledTimes(3)
    expect(api.generateArticle, '第二个生成不许发 invoke').toHaveBeenCalledTimes(1)
    expect(store.generating, '第一个生成还在进行').toBe(true)
    expect(toast, '要告诉用户为什么没反应').toHaveBeenCalledWith('已有生成在进行，请等它结束')

    // 第一个生成照常收尾
    resolveGen(aTask(42))
    await Promise.all([p, p2])

    // **同一条分片只处理一遍**：重复订阅会让正文变成双份。
    emit('task://stream', { taskId: 42, articleId: null, delta: '第一段', done: false })
    expect(store.streaming, '正文不能是双份').toBe('第一段')

    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })

    expect(store.current?.id, '第一个生成要照常完成').toBe(5)
    expect(store.lastError, '不该有失败文案').toBeNull()
    expect(store.generating).toBe(false)
  })

  /**
   * **生成在进行时，局部重写也被入口守卫拒绝。**
   *
   * 与「第二个生成」同一个道理：一次只支持一个生成，
   * 否则局部重写会把 `streamingTaskId` 顶掉，生成的那篇就再也回不来了。
   */
  it('生成在进行时，局部重写也被入口守卫拒绝', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    // 先打开一篇文章（局部重写得有文章才能改）
    await store.selectArticle(1)
    const p = store.generate(7, null)
    await flush()

    await store.rewriteSection(0, 2)

    expect(api.regenerateSection, '局部重写不许发 invoke').not.toHaveBeenCalled()
    expect(toast, '要告诉用户为什么没反应').toHaveBeenCalledWith('已有生成在进行，请等它结束')

    resolveGen(aTask(42))
    await p
  })

  /**
   * **订阅还没装上就退订了，要说一句话。**
   *
   * `ensureListening()` 返回 `false` 有两种含义：**订阅失败**（真故障，
   * `withToast` 已经弹过中文）与**订阅作废**（页面在订阅 resolve 之前就走了）。
   * 两者都静默吞掉的话，用户点了「生成」却既不转圈也不报错，
   * 像按钮坏了。
   */
  it('订阅还没装上就退订了，要说「本次生成已取消」', async () => {
    // 让订阅卡住：我们自己决定它什么时候装上。
    let release: () => void = () => {}
    const gate = new Promise<void>((r) => { release = r })
    vi.mocked(onEvent).mockImplementation(async (name: string, h: (p: unknown) => void) => {
      await gate
      ;(handlers[name] ??= []).push(h)
      return () => {}
    })
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    // 页面在订阅装上之前就走了
    store.stopListening()
    release()
    await p

    expect(info, '要告诉用户这次没跑起来').toHaveBeenCalledWith('本次生成已取消，页面已离开')
    expect(api.generateArticle, '订阅没成就不该发起生成').not.toHaveBeenCalled()
  })

  /**
   * **重写还没订阅上就退订了，要说「本次重写已取消」。**
   *
   * 与「本次生成已取消」**同一口径**：这是**中性提示**，不是错误——
   * 页面走了，这次重写本来就没跑起来，没有谁做错了什么。
   * 所以用 `toastInfo`，也不用半角冒号。
   */
  it('重写还没订阅上就退订了，要说「本次重写已取消」', async () => {
    // 让订阅卡住：我们自己决定它什么时候装上。
    let release: () => void = () => {}
    const gate = new Promise<void>((r) => { release = r })
    vi.mocked(onEvent).mockImplementation(async (name: string, h: (p: unknown) => void) => {
      await gate
      ;(handlers[name] ??= []).push(h)
      return () => {}
    })
    const store = useArticleStore()
    // **先打开一篇文章**：局部重写得有文章才能改
    await store.selectArticle(1)
    const p = store.rewriteSection(0, 2)
    await flush()

    // 页面在订阅装上之前就走了
    store.stopListening()
    release()
    await p

    expect(info, '要告诉用户这次没跑起来').toHaveBeenCalledWith('本次重写已取消，页面已离开')
    expect(api.regenerateSection, '订阅没成就不该发起重写').not.toHaveBeenCalled()
  })

  /**
   * **订阅失败时，已经装上的那几个监听器要退掉。**
   *
   * 三个事件订阅里只要有一个失败，另两个**已经装上了**：
   * 不退掉的话，它们会继续活着（`unlistenStream` 等仍是 `null`，
   * 下次还会再订一遍）→ 同一条事件被处理两遍（正文变成双份）。
   *
   * **而且失败要能重试**：不能把一个失败的 promise 永久缓存住。
   */
  it('三个事件里有一个订阅失败时，已经装上的那两个要退掉，并且还能重试', async () => {
    const unsubscribed: string[] = []
    vi.mocked(onEvent).mockImplementation(async (name: string, h: (p: unknown) => void) => {
      if (name === 'task://ready') throw new Error('无法订阅事件')
      ;(handlers[name] ??= []).push(h)
      return () => { unsubscribed.push(name) }
    })
    const store = useArticleStore()

    await store.generate(7, null)

    expect(api.generateArticle, '订阅没成功就不该发起生成').not.toHaveBeenCalled()
    expect(
      unsubscribed,
      '半装着的监听器会把同一条事件处理两遍，必须退掉',
    ).toEqual(['task://stream', 'task://progress'])

    // **失败要能重试**：订阅恢复正常后，再发起一次就该成。
    vi.mocked(onEvent).mockImplementation(async (name: string, h: (p: unknown) => void) => {
      ;(handlers[name] ??= []).push(h)
      return () => {}
    })
    await store.generate(7, null)

    expect(api.generateArticle, '重试要真的把请求发出去').toHaveBeenCalledTimes(1)
  })

  /**
   * **完成回执可能早于 invoke 的返回。**
   *
   * 后端 `generate_article` 的顺序是「建任务行 → 起后台任务 → 立刻返回任务记录」，
   * 于是回执完全可能比 invoke 的响应先到前端。
   *
   * 这时**不能**把它当成「别人的回执」丢掉：丢掉的话这次生成就永远收不了尾，
   * `generating` 永远是 true——界面上一直转圈，而且**没有任何报错**。
   *
   * 所以回执要先存进缓冲，等任务记录回来时再认领。
   */
  it('完成回执早于任务记录返回时，文章与报告照样到位', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    // 等订阅装上、请求发出去
    await flush()

    // **回执先到**：invoke 还没回来
    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })
    // 任务记录这时才回来
    resolveGen(aTask(42))
    await p

    expect(store.current?.id, '早到的回执必须被认领').toBe(5)
    expect(store.report, '早到的回执里带着质检报告').not.toBeNull()
    expect(store.generating, '这次已经结束了，不该还在转圈').toBe(false)
  })

  /**
   * **失败也可能早于 invoke 的返回。**
   *
   * 后端的失败路径**只发终态进度、不发完成回执**（失败详情在任务行里），
   * 所以这条进度是失败时**唯一**的状态收敛点。
   *
   * 丢掉它 → `generating` 永远为 true → 界面上一直转圈，而且没有任何报错。
   */
  it('终态进度早于任务记录返回时，不会一直转圈', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    // **失败先到**：invoke 还没回来
    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败',
      done: true,
    })
    resolveGen(aTask(42))
    await p

    expect(store.generating, '失败了就不该还在转圈').toBe(false)
    expect(store.lastError, '失败原因要留在界面上').toContain('生成失败')
  })

  /**
   * **打开一篇已存文章时，质检报告要从 `qualityNote` 里读出来。**
   *
   * 后端把整份报告以 JSON 原文存进这一列；不读的话「打开旧文章」时
   * 质检面板永远是空的——尽管这篇文章明明有报告。
   *
   * 解析放在 api 层（`parseQualityReport`），store 只调它。
   */
  it('打开已存文章时，质检报告从 qualityNote 里解析出来', async () => {
    const report = aReport()
    api.parseQualityReport.mockReturnValue(report)
    const store = useArticleStore()

    await store.selectArticle(1)

    expect(api.parseQualityReport, '要把 qualityNote 交给 api 层解析').toHaveBeenCalledWith(null)
    // **用 `toEqual` 不用 `toBe`**：报告存进 `ref` 之后是响应式代理，
    // 引用已经不是原来那个对象了（内容一样）。
    expect(store.report, '打开的文章要带着它的质检报告').toEqual(report)
  })

  /**
   * **保存成功后，质检面板要显示后端重算的那一份。**
   *
   * 后端 `save_draft` **会重算质检并写回 `quality_note`**，
   * 返回的 `Article` 里带着**新的** `qualityNote`。
   *
   * 不重新解析的话，用户改了正文再保存，面板里的字数、是否合格、相似度
   * 全是**保存前**那一份——**面板在说一件与库里不一致的事**。
   */
  it('保存成功后，质检报告刷新成后端重算的那一份', async () => {
    const store = useArticleStore()
    // 界面上正在看某个人设的列表（保存后要刷它）
    // **顺序与真实界面一致**：先刷列表，再从列表里打开一篇文章。
    await store.loadArticles(7)
    // 再打开一篇没有报告的旧文章
    await store.selectArticle(1)
    expect(store.report, '打开时还没有报告').toBeNull()
    vi.mocked(api.listArticles).mockClear()

    const newReport = aReport()
    const newNote = '{"words":9}'
    api.parseQualityReport.mockReturnValue(newReport)
    api.saveDraft.mockResolvedValue({ ...anArticle(1), contentMd: '新正文', qualityNote: newNote })

    const ok = await store.save('标题', '新正文')

    expect(ok).toBe(true)
    expect(
      api.parseQualityReport,
      '要用保存后返回的那份 qualityNote 重新解析',
    ).toHaveBeenCalledWith(newNote)
    expect(store.report, '面板要显示新报告，不是保存前那一份').toEqual(newReport)
    expect(api.listArticles, '保存后要刷新文章列表').toHaveBeenCalledTimes(1)
  })

  /**
   * **退订之后状态必须复位。**
   *
   * `stopListening()` 是导出的公开 API（页面卸载时调）：
   * 退订 = 这些任务的终态**永远收不到**了，所以转圈必须停、
   * 半截正文也必须清掉——否则用户看到的是「永远在生成」的假象。
   */
  it('退订之后不再转圈，编辑框里的半截正文也清空', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()
    emit('task://stream', { taskId: 42, articleId: null, delta: '半截正文', done: false })
    expect(store.generating).toBe(true)

    store.stopListening()

    expect(store.generating, '退订 = 终态永远收不到，必须复位').toBe(false)
    expect(store.streaming, '半截正文不该留在编辑框里').toBe('')

    // **退订之后还能重新订阅**：在途的订阅缓存要一起清掉，
    // 否则下一次会拿到那个「早就 resolve 过的旧 promise」，
    // 以为还订着（其实监听器已经退掉了）→ 终态永远收不到 → 永远转圈。
    vi.mocked(onEvent).mockClear()
    await store.generate(7, null)
    await flush()
    expect(vi.mocked(onEvent), '退订之后要重新订阅').toHaveBeenCalledTimes(3)
  })

  /**
   * **生成进行中不许换文章。**
   *
   * `streaming` 是**流式正文缓冲区**，而 `onChunk` 只按 `taskId` 放行、
   * **不看** `streaming` 里装的是谁的内容。
   * 中途换文章 → 下一片分片**拼在别篇文章的正文后面** →
   * 点「保存」把混合文本写进那篇文章，那篇文章被覆盖。
   *
   * 所以生成期间**不换文章**，并且要说一句话（不许静默）。
   */
  it('生成进行中不许换文章', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    await store.selectArticle(2)

    expect(api.getArticle, '生成期间不许去取别的文章').not.toHaveBeenCalled()
    expect(store.current, '当前文章不能被换掉').toBeNull()
    expect(toast, '要告诉用户为什么没反应').toHaveBeenCalledWith('已有生成在进行，请等它结束')

    // **分片照常拼进流式缓冲**：守卫不许把正文也弄丢。
    emit('task://stream', { taskId: 42, articleId: null, delta: '第一段', done: false })
    expect(store.streaming).toBe('第一段')
  })

  /**
   * **生成进行中不许保存。**
   *
   * 生成期间 `current` 仍然是**上一篇打开的文章**，而页面传给 `save()` 的正文
   * 跟着 `art.streaming` 走 → 保存下来的是那段**正在生成的正文**，
   * 写进了上一篇。
   *
   * 而且生成期间保存的语义本来就不成立：回执一到，正文会被整体换掉。
   */
  it('生成进行中不许保存', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    await store.generate(7, null)
    await flush()

    const ok = await store.save('标题', '正在生成的正文')

    expect(ok).toBe(false)
    expect(api.saveDraft, '生成期间不许发保存请求').not.toHaveBeenCalled()
    expect(toast, '要告诉用户为什么没反应').toHaveBeenCalledWith('生成正在进行，暂时不能保存')
  })

  /**
   * **早先那次订阅失败时，不许把后来那次的订阅缓存冲掉。**
   *
   * `listening` 缓存的是「在途的订阅动作」。失败分支原来**无条件**把它置 null，
   * 而它并不知道此刻 `listening` 里装的已经不是自己那个 promise 了。
   *
   * 后果：后来那次（在途的）订阅被冲掉 → 再点一次「生成」就**又订一遍** →
   * 两套监听器同时活着 → 同一条流式分片被两个 handler 各拼一次 → **正文变成双份**。
   *
   * **断言的是 `onEvent` 的调用次数**：订了几遍是这件事唯一能观测到的后果，
   * 只断言「结果对不对」是**杀不掉**这个变异的。
   */
  it('早先那次订阅失败时，不许把后来那次的订阅缓存冲掉', async () => {
    // **三次订阅尝试**，各自一道闸门：第 0 次里「ready」那个订阅会失败。
    const releases: Array<() => void> = []
    const gates: Array<Promise<void>> = []
    for (let i = 0; i < 3; i += 1) {
      let release: () => void = () => {}
      gates.push(new Promise<void>((r) => { release = r }))
      releases.push(release)
    }
    let calls = 0
    vi.mocked(onEvent).mockImplementation(async (name: string, h: (p: unknown) => void) => {
      const attempt = Math.floor(calls / 3)
      calls += 1
      await gates[attempt]
      if (attempt === 0 && name === 'task://ready') throw new Error('无法订阅事件')
      ;(handlers[name] ??= []).push(h)
      return () => {}
    })
    const store = useArticleStore()
    // 第 0 次尝试（在途）
    const p0 = store.generate(7, null)
    await flush()
    // 页面卸载 → 在途的订阅作废，缓存被清掉
    store.stopListening()
    // 第 1 次尝试（**在途**）
    const p1 = store.generate(7, null)
    await flush()
    // 第 0 次这时才 resolve，并且失败
    releases[0]()
    await flush()
    // 第 2 次尝试：缓存被冲掉的话，这里会**多订一遍**
    const p2 = store.generate(7, null)
    await flush()

    expect(
      vi.mocked(onEvent),
      '后来那次订阅的缓存不许被冲掉（不然会重复订阅 → 正文双份）',
    ).toHaveBeenCalledTimes(6)

    releases[1]()
    releases[2]()
    await Promise.all([p0, p1, p2])
  })

  /**
   * **订阅真失败时要说一句中文，不能静悄悄。**
   *
   * `ensureListening()` 把失败**抛出去**，由 `withToast` 弹一句中文。
   * 静悄悄的话，用户点了「生成」，界面毫无动静，像按钮坏了。
   *
   * **「订阅作废」（页面在 resolve 之前就走了）不是错误**：
   * 那一条不弹「失败」，弹的是「本次生成已取消」。
   */
  it('订阅真失败时要说一句中文，不能静悄悄', async () => {
    vi.mocked(onEvent).mockImplementation(async (name: string) => {
      if (name === 'task://ready') throw new Error('无法订阅事件')
      return () => {}
    })
    const store = useArticleStore()

    await store.generate(7, null)

    expect(toast, '订阅失败要说一句中文').toHaveBeenCalledWith('订阅生成事件失败: 无法订阅事件')
    expect(info, '这不是取消，不该说「页面已离开」').not.toHaveBeenCalledWith('本次生成已取消，页面已离开')
    expect(api.generateArticle, '订阅没成功就不该发起生成').not.toHaveBeenCalled()
  })

  /**
   * **订阅失败且页面已经离开时，只说「本次生成已取消」。**
   *
   * 订阅**既失败又被退订作废**时，本来会弹**两条** toast：
   * 「订阅生成事件失败: 无法订阅事件」与「本次生成已取消，页面已离开」。
   *
   * **作废要先判**：页面已经走了，「订阅失败」那句话**没有接收者**；
   * 故障也不会丢——`stopListening()` 已经把 `listening` 缓存清掉，
   * 下一次进页面重订阅时会重新报失败。
   */
  it('订阅失败且页面已经离开时，只说「本次生成已取消」', async () => {
    // 让失败**晚一点**发生：先退订（页面离开），再让它失败。
    let release: () => void = () => {}
    const gate = new Promise<void>((r) => { release = r })
    vi.mocked(onEvent).mockImplementation(async (name: string) => {
      if (name === 'task://ready') {
        await gate
        throw new Error('无法订阅事件')
      }
      return () => {}
    })
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    // 页面在订阅装上之前就走了
    store.stopListening()
    // 这时订阅才失败
    release()
    await p

    expect(info, '要告诉用户这次没跑起来').toHaveBeenCalledWith('本次生成已取消，页面已离开')
    expect(
      toast,
      '页面已经走了，订阅失败那句没有接收者',
    ).not.toHaveBeenCalledWith('订阅生成事件失败: 无法订阅事件')
    expect(api.generateArticle, '订阅没成就不该发起生成').not.toHaveBeenCalled()
  })

  /**
   * **换人设时，上一个人设的编辑态要清掉。**
   *
   * 编辑框里若还留着上一个人设那篇的正文，用户改一改点保存 →
   * **写回上一个人设名下**。用户以为在写新人设的东西。
   *
   * **清空要趁在请求之前**（先例见 `stores/material.ts` 的 `loadMaterials()`）：
   * 请求失败时列表不会更新，旧行会一直赖着。
   */
  it('换人设时，上一个人设的列表与编辑态都要清掉', async () => {
    const store = useArticleStore()
    await store.loadArticles(7)
    await store.selectArticle(1)
    expect(store.current, '先打开一篇').not.toBeNull()
    expect(store.streaming).toBe('正文')

    // **新人设的列表请求失败**：清空必须已经做过了。
    api.listArticles.mockRejectedValueOnce(new Error('读取文章列表失败'))
    await store.loadArticles(8)

    expect(store.articles, '换人设要换列表空间').toEqual([])
    expect(store.current, '编辑态不许留着别人人设的正文').toBeNull()
    expect(store.report, '质检报告也要清').toBeNull()
    expect(store.streaming, '流式正文也要清').toBe('')
  })

  /**
   * **同一个人设重复加载列表**（`applyReady()` 刷列表走的就是这条路）
   * **不许清编辑态**：清了会把用户正在看的东西抹掉。
   */
  it('同一个人设重复加载列表时，不许把正在看的文章抹掉', async () => {
    const store = useArticleStore()
    await store.loadArticles(7)
    await store.selectArticle(1)

    await store.loadArticles(7)

    expect(store.current, '刷列表不该把用户正在看的文章抹掉').not.toBeNull()
    expect(store.streaming).toBe('正文')
  })

  /**
   * **旧的人设列表响应不许覆盖新人设的列表。**
   *
   * 快速切人设时，甲的请求比乙慢、甲的响应后到 → 列表里是**甲**的文章，
   * 而界面在看**乙**——正是 `stores/material.ts` 的 `materialsSeq`
   * 防掉的那一类错位。
   *
   * 序号守卫只管**请求回填**：「换人设要清空列表与编辑态」那段是**同步**的
   * （在 await 之前），早一步做掉。
   */
  it('旧的人设列表响应不许覆盖新人设的列表', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    api.listArticles.mockReset()
    // 第一次（甲）：慢
    api.listArticles.mockImplementationOnce(
      () => new Promise((r) => { resolveFirst = r }),
    )
    // 第二次（乙）：快
    api.listArticles.mockResolvedValueOnce([anArticle(2, 8)])
    const store = useArticleStore()

    const p1 = store.loadArticles(7)
    const p2 = store.loadArticles(8)
    await p2
    expect(store.articles.map((a) => a.id), '新人设的列表先到').toEqual([2])

    // 甲的响应后到
    resolveFirst([anArticle(1, 7)])
    await p1

    expect(
      store.articles.map((a) => a.id),
      '旧响应不许覆盖新列表',
    ).toEqual([2])
  })

  /**
   * **回执属于别的人设时，不许落进编辑态。**
   *
   * 在甲的人设下发起生成 → 生成期间切到乙 → 回执到达 →
   * 编辑框里出现**甲**的那篇新文章，而左栏列表是乙的 →
   * 用户改一改点保存 → **写回甲名下**。
   *
   * 文章**已经落库**了（后端写的），切回原人设就能在列表里看到。
   */
  it('回执属于别的人设时，不许落进编辑态', async () => {
    const store = useArticleStore()
    await store.loadArticles(7)
    await store.generate(7, null)
    await flush()

    // 生成期间切到别的人设
    await store.loadArticles(8)
    // 回执到了：它属于**原来那个人设**
    emit('task://ready', { taskId: 42, article: anArticle(5, 7), report: aReport() })

    expect(store.current, '别人人设的文章不许落进编辑态').toBeNull()
    expect(store.report, '质检报告也不许落进编辑态').toBeNull()
    expect(store.streaming, '流式正文也不许落进编辑态').toBe('')
    // **这不是错误**：文章已经生成成功了，只是它属于别的人设。
    // 所以用**中性**提示，不用红色错误条，也不用半角冒号。
    expect(info, '要告诉用户文章在哪').toHaveBeenCalledWith('文章已在原人设下生成完成，切回原人设就能看到')
    expect(toast, '这不是错误，不该用错误提示').not.toHaveBeenCalled()
  })

  /**
   * **退订时清掉早到事件的缓冲。**
   *
   * 退订之后不会再有新的事件来认领缓冲里的回执/失败，
   * 留着只是白占地方。
   *
   * **不清的后果**：退订之后任务记录才回来 → `consumeEarly()` 认领了
   * 那条早就作废的回执 → 界面显示一篇**根本没在生成**的文章。
   */
  it('退订时清掉早到事件的缓冲', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    // 早到的回执与早到的失败都进了缓冲
    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })
    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    store.stopListening()
    resolveGen(aTask(42))
    await p

    expect(store.current, '退订后早到的回执不许再被认领').toBeNull()
    expect(store.lastError, '退订后早到的失败不许再被认领').toBeNull()
  })

  /**
   * **早到事件的缓冲满了要丢最早的一条。**
   *
   * 缓冲只用来应对「终态先于 invoke 返回」那一种竞态，用完即可丢。
   * 应用长时间开着时它会一直涨，所以留个上限（64 条）。
   *
   * **这里依赖 `Map` 的插入顺序**：最早进来的就是最早该走的。
   */
  it('早到事件的缓冲满了，最早的一条被丢出去', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    // 塞 65 条（上限 64）：最早的那条（task id 1）要被丢出去
    for (let id = 1; id <= 65; id += 1) {
      emit('task://ready', { taskId: id, article: anArticle(id), report: aReport() })
    }
    resolveGen(aTask(1))
    await p

    expect(store.current, '最早的那条已经被丢出去了').toBeNull()
  })

  it('早到事件的缓冲满了，最新的一条还在', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    for (let id = 1; id <= 65; id += 1) {
      emit('task://ready', { taskId: id, article: anArticle(id), report: aReport() })
    }
    resolveGen(aTask(65))
    await p

    expect(store.current, '最新的一条不能被丢').not.toBeNull()
    expect(store.current?.id).toBe(65)
  })

  /**
   * **没有正在编辑的文章时，保存要说一句。**
   */
  it('没有正在编辑的文章时，保存会说一句', async () => {
    const store = useArticleStore()

    const ok = await store.save('标题', '正文')

    expect(ok).toBe(false)
    expect(store.lastError).toBe('没有正在编辑的文章')
    expect(api.saveDraft, '没有文章就不该发请求').not.toHaveBeenCalled()
  })

  /**
   * **生成还在发起中时点「取消」，要说一句话。**
   *
   * invoke 还没返回的窗口里 `streamingTaskId` 还是 null，
   * 用户点「取消」毫无反应，像按钮坏了。
   */
  it('生成还在发起中时点取消，要说一句话', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    await store.cancel()

    expect(api.cancelGenerate, '还没有任务 id 就不该发取消命令').not.toHaveBeenCalled()
    expect(toast, '要告诉用户为什么没反应').toHaveBeenCalledWith('生成还在发起中，暂时不能取消')

    resolveGen(aTask(42))
    await p
  })

  it('什么都没生成时点取消，也要说一句话', async () => {
    const store = useArticleStore()

    await store.cancel()

    expect(api.cancelGenerate, '没有任务就不该发取消命令').not.toHaveBeenCalled()
    expect(toast, '不许静默').toHaveBeenCalledWith('当前没有正在进行的生成')
  })

  /**
   * **取消的文案要说清「不会立刻停下」。**
   *
   * 后端 `commands/article.rs`：取消标记只在**整篇返回之后**才检查，
   * 所以模型会把这一篇跑完（token 与当日次数闸门照扣），结果被丢弃。
   * 早先的文案写「模型会在当前这一段结束后停下」，与后端实际语义不符。
   */
  it('取消的文案要说清「不会立刻停下」', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    await store.cancel()

    expect(api.cancelGenerate).toHaveBeenCalledWith(42)
    // **取消已受理不是错误**：用**中性**提示，别弹成红色。
    expect(info).toHaveBeenCalledWith('已请求取消，模型会把这一篇跑完才作废，这次的结果不会保留')
    expect(toast, '取消不是错误，不该用错误提示').not.toHaveBeenCalled()
  })

  /**
   * **任务行没写进去时，不许说「详情见任务中心」。**
   *
   * 后端 `finish_task` 在写任务行失败时给进度文案加后缀
   * 「（任务结果未能写入数据库）」。恰恰是这种情况下任务行**没**写进去，
   * 任务中心里**没有**详情——说「详情见任务中心」是把用户指到死路。
   *
   * **后缀要留住**：那是「这次的结果没记上」的唯一线索。
   */
  it('任务行没写进去时，不说「详情见任务中心」，但把后缀留住', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败（任务结果未能写入数据库）',
      done: true,
    })

    expect(store.lastError, '后缀要留住').toContain('任务结果未能写入数据库')
    expect(store.lastError, '任务行没写进去，任务中心里没有详情').not.toContain('详情见任务中心')
  })

  /**
   * **任务行写进去了时说「详情见任务中心」**——那种情况下详情确实在任务行里。
   */
  it('任务行写进去了时说「详情见任务中心」', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    expect(store.lastError).toBe('生成失败，详情见任务中心')
  })

  /**
   * **「生成已取消」带后缀时也保留后缀**——
   * 与「生成失败」带后缀时**同一套口径**（早先是一个丢一个留）。
   */
  it('「生成已取消」带后缀时也保留后缀', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成已取消（任务结果未能写入数据库）',
      done: true,
    })

    expect(store.lastError).toBe('生成已取消（任务结果未能写入数据库）')
    expect(store.lastError).not.toContain('详情见任务中心')
  })

  /**
   * **草稿归 store 管。**
   *
   * 早先草稿是**页面本地的 ref**：切换路由把组件销毁 → 那个 ref 跟着没了 →
   * 用户刚敲的字**静默丢失**，没有任何提示，`dirty` 还变回 false。
   *
   * 现在草稿在 store 里（store 跨路由存活），离开页面再回来时
   * 编辑框里还是刚才那段。
   */
  it('选中一篇文章后，草稿在 store 里，内容就是那篇的标题与正文', async () => {
    const store = useArticleStore()

    await store.selectArticle(1)

    expect(store.draftTitle, '草稿标题就是那篇的标题').toBe('标题')
    expect(store.draftBody, '草稿正文就是那篇的正文').toBe('正文')
  })

  /**
   * **换人设时草稿要跟着清空。**
   *
   * 编辑框里若还留着上一个人设的正文，用户改一改点保存 →
   * **写回上一个人设名下**。用户以为在写新人设的东西。
   */
  it('换人设时草稿要跟着清空', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    store.draftBody = '用户敲的字'

    await store.loadArticles(8)

    expect(store.draftBody, '不许把上一个人设的草稿带过去').toBe('')
    expect(store.draftTitle, '标题草稿也要清').toBe('')
  })

  /**
   * **刷新同一个人的列表不许冲掉草稿。**
   *
   * `applyReady()` 刷列表走的就是 `loadArticles(同一个 id)` 这条路。
   * 清了草稿就把用户正在看的东西抹掉——而生成刚完成时正是走这条路。
   */
  it('刷新同一个人的列表不许冲掉草稿', async () => {
    const store = useArticleStore()
    await store.loadArticles(7)
    await store.selectArticle(1)
    store.draftBody = '用户敲的字'

    await store.loadArticles(7)

    expect(store.draftBody, '列表刷新不许把草稿冲掉').toBe('用户敲的字')
  })

  /**
   * **选中另一篇时草稿换成那篇的。**
   *
   * 否则编辑框里留着上一篇的正文，用户一点保存就把它写进刚打开的那篇。
   */
  it('选中另一篇时草稿换成那篇的', async () => {
    const articleA = { ...anArticle(1), title: '甲的标题', contentMd: '甲的正文' }
    const articleB = { ...anArticle(2), title: '乙的标题', contentMd: '乙的正文' }
    api.getArticle.mockReset()
    api.getArticle.mockResolvedValueOnce(articleA).mockResolvedValueOnce(articleB)
    const store = useArticleStore()

    await store.selectArticle(1)
    store.draftBody = '用户敲的字'
    await store.selectArticle(2)

    expect(store.draftTitle).toBe('乙的标题')
    expect(store.draftBody, '草稿要换成刚选中的那篇').toBe('乙的正文')
  })

  /**
   * **保存成功后不再算脏。**
   *
   * 用户可能输入了带首尾空白的标题，服务端会 trim。
   * 不同步草稿的话，保存成功后草稿仍与库里那篇不一致 →
   * 界面还在说「有未保存的改动」，而正文明明已经存进去了。
   */
  it('保存成功后草稿与库里那篇对齐，不再算脏', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    // **服务端会把标题的首尾空白 trim 掉**
    api.saveDraft.mockReset()
    api.saveDraft.mockImplementation(async (_id: number, title: string) => ({
      ...anArticle(1),
      title: title.trim(),
      contentMd: '新正文',
    }))
    // 用户敲进去的样子
    store.draftTitle = '  标题  '
    store.draftBody = '新正文'

    const ok = await store.save('  标题  ', '新正文')

    expect(ok).toBe(true)
    expect(store.draftTitle, '标题要跟着服务端 trim 过的来').toBe('标题')
    expect(store.draftBody, '正文要跟着服务端存进去的来').toBe('新正文')
    expect(store.draftTitle, '标题不许与库里那篇不一致').toBe(store.current?.title)
    expect(store.draftBody, '正文不许与库里那篇不一致').toBe(store.current?.contentMd)
  })

  /**
   * **生成中编辑框显示的是流式正文。**
   *
   * 这样离开页面再回来时，编辑框里是**正在生成的那一段**，
   * 而不是上一段。
   */
  it('生成中编辑框显示的是流式正文', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://stream', { taskId: 42, articleId: null, delta: '第一段', done: false })
    emit('task://stream', { taskId: 42, articleId: null, delta: '第二段', done: false })

    expect(store.draftBody, '生成中编辑框显示流式正文').toBe('第一段第二段')
  })

  /**
   * **生成新文章时，草稿要跟着旧正文一起清掉。**
   *
   * 生成的是一篇**新文章**，旧正文本来就不该留着。
   */
  it('生成新文章时草稿要跟着旧正文一起清掉', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    expect(store.draftBody, '先打开一篇，草稿里有正文').toBe('正文')

    await store.generate(7, null)

    expect(store.draftBody, '旧正文不许留着').toBe('')
  })

  /**
   * **后到的响应不许把用户的选择改回去。**
   *
   * 文章列表里点甲、隔几百毫秒点乙 → `getArticle(甲)` 后到 →
   * `current` = 甲、编辑框 = 甲的正文、列表高亮甲——
   * 而用户最后点的是乙，被**静默回退**，无报错、无提示。
   */
  it('后到的响应不许把用户的选择改回去', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    const first = new Promise((r) => { resolveFirst = r })
    api.getArticle.mockReset()
    api.getArticle
      // 甲：慢
      .mockImplementationOnce(() => first)
      // 乙：快
      .mockResolvedValueOnce({ ...anArticle(2), title: '第二篇' })
    const store = useArticleStore()

    const p1 = store.selectArticle(1)
    const p2 = store.selectArticle(2)
    await p2

    expect(store.current?.id, '第二篇先到').toBe(2)

    // 甲这时才返回（过期）
    resolveFirst({ ...anArticle(1), title: '第一篇' })
    await p1

    expect(store.current?.id, '后到的响应不许把选择改回去').toBe(2)
    expect(store.draftTitle, '草稿也不许被旧响应换掉').toBe('第二篇')
  })

  /**
   * **生成完成后，草稿要换成刚生成的那篇。**
   *
   * 回执到了之后 `current` 换成了新文章，编辑框要跟着换——
   * 否则用户接着编辑的还是上一篇的正文，一点保存就把新文章覆盖了。
   */
  it('生成完成后，草稿换成刚生成的那篇', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://ready', {
      taskId: 42,
      article: { ...anArticle(5), title: '新文章', contentMd: '新正文' },
      report: aReport(),
    })

    expect(store.current?.id).toBe(5)
    expect(store.draftTitle, '草稿标题要换成新文章的').toBe('新文章')
    expect(store.draftBody, '草稿正文要换成新文章的').toBe('新正文')
  })

  /**
   * **别人人设的分片不许拼进来。**
   *
   * 点「生成」→ 生成期间切到别的人设 → 迟到的分片仍被认领 →
   * 编辑框里出现**属于别人人设**的半截文章，而界面在当前人设的名下 →
   * 那段文字**存不进去也删不掉**。
   */
  it('别人人设的分片不许拼进来', async () => {
    const store = useArticleStore()
    await store.loadArticles(7)
    await store.generate(7, null)
    await flush()

    // 生成期间切到别的人设
    await store.loadArticles(8)

    // 甲人设的迟到分片：task id 还是对的那个
    emit('task://stream', { taskId: 42, articleId: null, delta: '甲的半截正文', done: false })

    expect(store.streaming, '别人人设的分片不许拼进来').not.toContain('甲的半截正文')
    expect(store.draftBody, '草稿里也不许有别人人设的分片').not.toContain('甲的半截正文')
  })

  /**
   * **回执属于别人人设时，要把流式正文清掉。**
   *
   * 拒收时编辑框里那段是**别人人设**的内容——
   * 留着它就是在当前人设的名下显示别人的半截文章。
   */
  it('回执属于别人人设时，要把流式正文清掉', async () => {
    const store = useArticleStore()
    await store.loadArticles(7)
    await store.generate(7, null)
    await flush()

    // 甲人设的半截正文已经在流式缓冲区里
    emit('task://stream', { taskId: 42, articleId: null, delta: '甲的半截正文', done: false })
    expect(store.streaming, '半截正文先进来').toBe('甲的半截正文')

    // 回执属于**别人人设**（不是当前在看的人设）→ 拒收
    emit('task://ready', { taskId: 42, article: anArticle(5, 9), report: aReport() })

    expect(store.current, '别人人设的文章不许落进编辑态').toBeNull()
    expect(store.streaming, '别人人设的半截正文必须清掉').toBe('')
    expect(store.draftBody, '草稿也要跟着清').toBe('')
  })

  /**
   * **生成成功后，这次的归属要作废**（`streamingIpId` 归 null）。
   *
   * **不清的后果**：下一次生成的分片可能被误判成「别人人设的」——
   * `onChunk` 的守卫是「`streamingIpId` 不是 null 且与当前人设不同就拒收」，
   * 于是**新生成的那篇**的分片被拒收，正文永远出不来。
   *
   * **前置必须先让它非 null**：否则断言恒真（`null` 本来就是初值）。
   */
  it('生成成功后，这次生成的归属要作废', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()
    expect(store.streamingIpId, '生成中要有归属').toBe(7)

    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })

    expect(store.streamingIpId, '收尾后归属要作废').toBeNull()
  })

  /**
   * **回执属于别人人设时（拒收分支），这次的归属也要作废。**
   *
   * 拒收 = 这次生成已经收尾了（文章落在别的人设名下）。
   * 归属还留着的话，下一次生成的分片会被误判成「别人人设的」。
   */
  it('回执属于别人人设时，这次生成的归属要作废', async () => {
    const store = useArticleStore()
    // **先加载人设的列表**：拒收分支的条件是「当前人设不是 null 且与回执不符」
    await store.loadArticles(7)
    await store.generate(7, null)
    await flush()
    expect(store.streamingIpId, '生成中要有归属').toBe(7)

    // 回执属于**别人人设** → 走拒收分支
    emit('task://ready', { taskId: 42, article: anArticle(5, 9), report: aReport() })

    expect(store.streamingIpId, '拒收后归属要作废').toBeNull()
  })

  /**
   * **生成失败后，这次的归属也要作废。**
   *
   * 失败路径只发终态进度、不发完成回执，那条进度是**唯一**的收尾点——
   * 归属不清的话就没有别的机会清了。
   */
  it('生成失败后，这次生成的归属要作废', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()
    expect(store.streamingIpId, '生成中要有归属').toBe(7)

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    expect(store.streamingIpId, '失败收尾后归属要作废').toBeNull()
  })

  /**
   * **刷新同一个人的列表，不许作废在途的「打开某一篇」。**
   *
   * `loadArticles()` 里那句 `selectSeq += 1` 只在**换人设**时该 bump：
   * 同一个人设的列表刷新（`applyReady()` 刷列表走的就是这条路）
   * bump 了会把用户正在看的那篇的在途请求作废 →
   * 请求被作废 → `current` 不变 → **界面像是没反应**（点了文章打不开）。
   */
  it('刷新同一个人的列表，不许作废在途的「打开某一篇」', async () => {
    let resolveGet: (v: unknown) => void = () => {}
    api.getArticle.mockReset()
    api.getArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGet = r }),
    )
    const store = useArticleStore()
    // **先加载人设的列表**：这样后面那次才是「同一个人设的刷新」，
    // 而不是「换人设」（换人设本来就该作废在途的打开请求）。
    await store.loadArticles(7)

    // 「打开某一篇」在飞（**不要 await**）
    const p = store.selectArticle(1)
    await flush()

    // 同一个人设的列表刷新
    await store.loadArticles(7)

    // 这时才回来
    resolveGet(anArticle(1))
    await p

    expect(store.current?.id, '这次打开没有被打断').toBe(1)
  })

  /**
   * **退订不许销毁用户自己敲的标题草稿。**
   *
   * 草稿是**用户的字**。退订只是一个事件收不到的通知，
   * 它没有资格销毁用户敲的东西。
   *
   * **更不能清整份草稿**：`stopListening` 是**对外导出**的，
   * 将来页面在 `onUnmounted` 里调它时，
   * 清草稿会把 P0-1 刚修好的「切页丢字」重新引进来。
   */
  it('退订不许销毁用户自己敲的标题草稿', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    store.draftTitle = '用户敲的标题'

    store.stopListening()

    expect(store.draftTitle, '退订没有资格销毁用户敲的字').toBe('用户敲的标题')
  })

  /**
   * **退订后正文回到当前文章的正文**，不留半截生成内容。
   *
   * 退订之后半截正文**永远收不到后续分片**，
   * 留着它就是一段**残缺**的文章摆在编辑框里。
   * 回退到当前文章的正文，与「生成失败」那条路径同一口径。
   */
  it('退订后正文回到当前文章的正文，不留半截生成内容', async () => {
    const store = useArticleStore()
    // 先打开一篇：生成的是**新**文章，`current` 仍然是这一篇
    await store.selectArticle(1)
    await store.generate(7, null)
    await flush()

    // 流式吐了几段
    emit('task://stream', { taskId: 42, articleId: null, delta: '半截正文', done: false })
    expect(store.draftBody, '流式正文先进来').toBe('半截正文')

    store.stopListening()

    expect(store.draftBody, '半截正文不许留在编辑框里').toBe(store.current?.contentMd)
    expect(store.draftBody, '要回到当前文章的正文').toBe('正文')
  })

  /**
   * **生成开始时，标题与正文草稿一起清掉。**
   *
   * 生成的是一篇**新文章**：旧正文本来就不该留着，
   * **标题也一起清**——否则「当前没有文章」时用户敲的标题留在标题框里，
   * 而正文框是空的，**一屏自相矛盾**。
   *
   * **这不会丢用户的字**：`Studio.vue` 的 `onGenerate` 里有 `dirty` 守卫，
   * 有未保存的改动时那次生成根本发不出去。
   */
  it('生成开始时，标题与正文草稿一起清掉', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    store.draftTitle = '标题草稿'
    store.draftBody = '正文草稿'

    await store.generate(7, null)

    expect(store.draftTitle, '标题草稿不许留着').toBe('')
    expect(store.draftBody, '旧正文不许留着').toBe('')
  })
})
```

- [ ] **Step 2: 运行测试确认失败**

```bash
pnpm test -- src/stores/__tests__/article.test.ts
```

Expected: FAIL（`src/stores/article.ts` 不存在）。

- [ ] **Step 3: 写实现**

创建 `src/stores/article.ts`：

```ts
import { defineStore } from 'pinia'
import { computed, onScopeDispose, ref } from 'vue'
import {
  cancelGenerate,
  generateArticle,
  GENERATE_JOB,
  getArticle,
  listArticles,
  parseQualityReport,
  regenerateSection,
  saveDraft,
  READY_EVENT,
  STREAM_EVENT,
} from '../api/article'
/**
 * 进度事件名**从 api 层 import**，不在这里另抄一份。
 *
 * `api/material.ts` 已经导出了它（后端 `commands::job::PROGRESS_EVENT`），
 * 本地再抄一份就是「同一个字面量抄两遍」：抄的那份会漂移，
 * 而漂移的后果是「前端去订阅后端永远不发的事件」。
 */
import { PROGRESS_EVENT } from '../api/material'
import { onEvent } from '../api/events'
import { toastError, toastInfo, withToast } from '../api/client'
import type { Article, ArticleReady, Progress, QualityReport, StreamChunk } from '../types/models'

/**
 * 「早到事件」缓冲的上限。
 *
 * 缓冲只用来应对「终态先于 invoke 返回」那一种竞态，用完即可丢。
 * 应用长时间开着时它会一直涨，所以留个上限。
 */
const EARLY_EVENTS_MAX = 64

/**
 * 终态进度的文案**不止一种**：有「生成失败」「生成已取消」「任务异常中断」
 * 「生成完成」（后端 `commands/article.rs` 的 `finish_task` 与 `run_generate_job`，
 * 以及 `commands/job.rs` 的 panic 分支）。
 *
 * **「生成失败」只是其中一种**，不是唯一的一种。
 *
 * **失败详情在任务行里**（任务中心看），**进度文案本身不带错误详情**——
 * 「生成失败」只有四个字，不带原因。
 *
 * 这里是**错误文案**（不是进度文案）：一条消息里不许两种冒号并存。
 *
 * **这一句文案本身不含冒号**：半角「: 」的冒号口径是给**带原因**的
 * 错误文案用的（「动作: 原因」），而这一句只有一句结论、没有原因
 * （原因在任务行里，去任务中心看）。
 */
const GENERATE_FAILED = '生成失败，详情见任务中心'

/**
 * 后端在「任务行没写进去」时给终态进度加的后缀。
 *
 * 后端 `commands/article.rs` 的 `finish_task` 里：写任务行失败时，
 * 进度文案变成 `{progress_message}（任务结果未能写入数据库）`。
 * 于是「生成失败（任务结果未能写入数据库）」
 * 「生成已取消（任务结果未能写入数据库）」都可能出现。
 *
 * **这个后缀必须留着**：它说明**任务行没写进去** →
 * 任务中心里**没有**详情 → **不许**说「详情见任务中心」。
 */
const TASK_RESULT_NOT_SAVED = '任务结果未能写入数据库'

/**
 * 保存草稿失败、且**异常是英文**时的兜底文案。
 *
 * **要自带上下文**：光一个「未知原因」用户不知道是什么失败——
 * 红条上写着「未知原因」、弹出来的也是「未知原因」，两边都只有四个字。
 * 这一句说的是**哪个动作**失败了。
 *
 * **错误文案**：冒号用半角「: 」，一条消息里不许两种冒号并存。
 *
 * **只用于英文兜底**：后端给了中文就**原样**上屏与弹出，不拼前缀
 * （后端给的中文原文一律原样保留，见 `failureText` 的说明）。
 */
const SAVE_FAILED_UNKNOWN = '保存草稿失败: 未知原因'

/**
 * 错误文案里有没有中文。
 *
 * **与 `api/client.ts` 的 `withToast` 同一口径**：英文原文只进控制台，
 * 界面上要么显示后端给的中文原因，要么给一句兜底的中文。
 */
function hasChinese(s: string): boolean {
  return /[一-龥]/.test(s)
}

/**
 * 把终态进度里的文案变成创作台的错误文案。
 *
 * **统一口径：后端给的中文原文一律原样保留**（含「（任务结果未能写入数据库）」这类后缀）。
 * 早先的写法对「生成失败」一律改写成兜底文案，**把后缀丢了**；
 * 而「生成已取消（任务结果未能写入数据库）」却留着整个后缀——
 * 同一类后缀，一种丢一种留。现在**两种都留**。
 *
 * **只有一种例外**：不带后缀的「生成失败」——那种情况下任务行**写进去了**，
 * 失败详情在任务行里（任务中心看），所以补一句「详情见任务中心」。
 *
 * **带后缀的绝不能补这句指引**：恰恰是任务行没写进去的时候，
 * 任务中心里**没有**详情，指过去是死路。
 *
 * **后端给的中文优先**：用户自己点的取消，后端给的是「生成已取消」——
 * 那就显示「生成已取消」，**不要**改写成「生成失败」（那是倒退：
 * 用户会以为出错了，而他刚刚点的就是取消）。
 * 万一后端哪天给了英文，才退回兜底文案（界面只说中文）。
 *
 * **「生成完成」为什么走不到这里**：后端成功时是「**先发完成回执、
 * 再发终态进度**」，回执已经把这次收尾了（`streamingTaskId` 已清成 null），
 * 于是「生成完成」到达时走的是「不是自己那个任务」的分支，被**忽略**。
 * 这个顺序在 Rust 侧**有单测钉着**（后端 `commands/article.rs`）。
 *
 * **万一它真的走到了这里**（`streamingTaskId` 还指着这个任务），
 * 意味着**完成回执丢了**——那这次生成没有文章落到界面上，
 * 只有一句「生成完成」。那是另一个缺陷，不该由这个函数来补。
 */
function failureText(msg: string): string {
  if (!hasChinese(msg)) return GENERATE_FAILED
  // 带「结果没记上」的后缀 → 任务行**没**写进去 → 任务中心里没有详情 →
  // **不许**说「详情见任务中心」。后端原文原样保留。
  if (msg.includes(TASK_RESULT_NOT_SAVED)) return msg
  // 不带后缀的「生成失败」：任务行写进去了 → 详情在任务中心。
  if (msg.includes('生成失败')) return GENERATE_FAILED
  return msg
}

export const useArticleStore = defineStore('article', () => {
  /** 当前人设 id。创作台围绕一个人设工作。 */
  const ipId = ref<number | null>(null)
  /** 文章列表。 */
  const articles = ref<Article[]>([])
  /** 当前编辑的文章。 */
  const current = ref<Article | null>(null)
  /**
   * **正在流式产出的正文**。
   *
   * 生成过程中它比 `current.contentMd` 新——
   * 界面显示的是它，保存时才写回 `current`。
   */
  const streaming = ref('')
  /**
   * 正在流式生成的任务 id。`null` = 没在生成。
   *
   * **不因 `done = true` 的分片而清空**：那份分片只说「流结束了」，
   * 文章与质检报告要等 `task://ready` 事件才到。
   * 提前清空的话，`onReady` 会因为「不是自己那个任务」而把回执丢掉。
   */
  const streamingTaskId = ref<number | null>(null)
  /** 最近一次质检报告。 */
  const report = ref<QualityReport | null>(null)
  /** 最近一次失败的原因（中文）。 */
  const lastError = ref<string | null>(null)
  /** 已发起但还没拿到任务记录的生成次数。 */
  const pendingGenerates = ref(0)

  /**
   * **标题草稿。草稿归 store 管。**
   *
   * **为什么不能放在页面里**：草稿放页面本地时，切换路由会把组件销毁，
   * 两个 ref 跟着没了 → 用户刚敲的字**静默丢失**，没有任何提示。
   * 而 store 是**跨路由存活**的，草稿跟着它走 →
   * 离开页面再回来，编辑框里还是刚才那段。
   */
  const draftTitle = ref('')
  /**
   * **正文草稿。草稿归 store 管**（理由同 `draftTitle`）。
   *
   * 生成期间它装的是**正在流式产出的正文**。
   */
  const draftBody = ref('')
  /**
   * **这次生成/重写是给哪个人设做的。**
   *
   * `null` = **还不知道**（还没开始生成，或已经收尾）。
   *
   * **为什么要它**：生成期间用户可能切到别的人设。那时
   * A 人设的半截正文会出现在 B 的编辑框里——界面在 B 的名下，
   * 内容是 A 的，存也存不进、删也删不掉。
   */
  const streamingIpId = ref<number | null>(null)

  /** 是否正在生成。 */
  const generating = computed(
    () => pendingGenerates.value > 0 || streamingTaskId.value !== null,
  )

  /** 各事件的退订函数。 */
  let unlistenStream: (() => void) | null = null
  let unlistenReady: (() => void) | null = null
  let unlistenProgress: (() => void) | null = null
  /**
   * **在途的订阅动作**。用来防止并发时重复订阅。
   *
   * 守卫「已经订上了没有」（`unlistenStream` 等）只看得到**上一次 await 之后**的状态：
   * 两个调用在同一个 tick 里进来时，两边都看到「还没订上」→ **各订一遍** →
   * 同一条流式分片被两个 handler 各拼一次（正文变成双份），
   * 而且第一套订阅的退订函数被第二套覆盖，**第一套永远退不掉**。
   *
   * 缓存在途的 promise，两个调用共用同一个 → 只订一遍。
   */
  let listening: Promise<boolean> | null = null
  /** 订阅的「代」。用来防止并发时重复订阅。 */
  let listenGeneration = 0
  /**
   * **早到的完成回执**：invoke 还没回来，回执就到了。
   *
   * 后端 `generate_article` 的顺序是「建任务行 → 起后台任务 → 立刻返回任务记录」，
   * 所以回执完全可能**先于** invoke 的响应到达前端。
   * 这时还不知道自己的任务 id，回执只能先存着，等任务记录回来再认领。
   */
  const earlyReady = new Map<number, ArticleReady>()
  /**
   * **早到的失败**：invoke 还没回来，终态进度就到了。
   *
   * 后端的失败路径**只发终态进度、不发完成回执**（失败详情在任务行里），
   * 所以这条进度是失败时**唯一**的状态收敛点——丢掉它就永远转圈。
   */
  const earlyFailed = new Map<number, string>()
  /**
   * 文章列表的**请求序号**：只有最后一次请求的响应才允许写入列表。
   *
   * **在途请求序号守卫**（先例见 `stores/material.ts` 的 `materialsSeq`
   * 与 `stores/ip.ts` 的 `selectSeq`）。
   *
   * 快速切人设时，甲的请求比乙慢、甲的响应后到 → 列表里是**甲**的文章，
   * 而界面在看**乙**。不看序号的话，这个错位**没有任何报错**。
   */
  let articlesSeq = 0
  /**
   * **「打开单篇」的请求序号**：只有最后一次请求的响应才允许写入编辑态。
   *
   * **在途请求序号守卫**（先例见 `stores/ip.ts` 的 `selectSeq`
   * 与 `stores/material.ts` 的 `materialsSeq`）。
   *
   * 文章列表里点 A、隔几百毫秒点 B → `getArticle(A)` 后到 →
   * `current` = A、编辑框 = A 的正文、列表高亮 A ——
   * 而用户最后点的是 B，被**静默回退**，无报错、无提示。
   */
  let selectSeq = 0

  /**
   * 把草稿与某篇文章对齐。
   *
   * **草稿的生命周期归 store 管**：草稿存在 store 里，跨路由存活，
   * 所以「离开页面再回来」不会把用户没保存的字弄丢。
   *
   * @param a 文章；`null` 表示**没有正在编辑的文章**（草稿清空）。
   */
  function syncDraft(a: Article | null): void {
    if (a == null) {
      draftTitle.value = ''
      draftBody.value = ''
      return
    }
    draftTitle.value = a.title
    draftBody.value = a.contentMd
  }

  /**
   * 记一条早到的事件，并给缓冲封顶。
   *
   * **满了就丢最早的一条**：缓冲用完即可丢，但应用长时间开着时它会一直涨。
   */
  function remember<T>(buf: Map<number, T>, taskId: number, value: T): void {
    buf.set(taskId, value)
    while (buf.size > EARLY_EVENTS_MAX) {
      const oldest = buf.keys().next().value
      if (oldest === undefined) break
      buf.delete(oldest)
    }
  }

  /**
   * 退订所有事件监听，并**复位状态**。
   *
   * 退订 = 这些任务的终态我永远收不到，所以必须复位：
   * 不清 `streamingTaskId` 的话，`generating` 会永久为 true——
   * 用户看到的转圈永远不消失，而且没有任何报错。
   *
   * **草稿的口径：只回退正文，不动标题**——理由见下面那段注释。
   */
  function stopListening(): void {
    listenGeneration += 1
    streamingTaskId.value = null
    // **正文回到当前文章的正文**（与生成失败那条路径同口径）：
    // 退订之后半截正文**永远收不到后续分片**，
    // 留着它就是一段**残缺**的文章摆在编辑框里。
    streaming.value = current.value?.contentMd ?? ''
    // **草稿正文跟 `streaming` 同一口径**：生成期间草稿里装的是**流式正文**，
    // 退订后那半截再也收不到后续分片 → 回退到当前文章的正文。
    //
    // **这不丢用户的东西**：用户自己敲的字在**生成开始时**就已经被清掉了
    // （见 `generate()` 里的 `syncDraft(null)`），草稿里此时装的是流式正文。
    draftBody.value = streaming.value
    // **标题原样保留**：那是用户自己敲的字，**退订事件没有资格销毁它**。
    //
    // **为什么不能在退订时清草稿**：`stopListening` 是**对外导出**的，
    // 将来页面在 `onUnmounted` 里调它时，
    // 清草稿会把 P0-1 刚修好的「切页丢字」重新引进来。
    // **这次生成也作废了**：归属不明的分片不许再拼进来。
    streamingIpId.value = null
    // **缓冲里的回执也作废**：退订之后不会再有新的事件来认领它们，
    // 留着只是白占地方。
    earlyReady.clear()
    earlyFailed.clear()
    if (unlistenStream) {
      unlistenStream()
      unlistenStream = null
    }
    if (unlistenReady) {
      unlistenReady()
      unlistenReady = null
    }
    if (unlistenProgress) {
      unlistenProgress()
      unlistenProgress = null
    }
    // **在途的订阅也不算数了**：它 resolve 时会发现自己过期（`listenGeneration` 变了）
    // 而把自己退掉，所以这里清掉缓存，下次重新订阅。
    listening = null
  }

  onScopeDispose(stopListening)

  /** 处理一块流式正文。 */
  function onChunk(c: StreamChunk): void {
    // **只认自己那个任务**：别的事件（别的任务、别的页面）发来的片段不能拼进来。
    // **本页面一次只支持一个生成**（见 `generate()` 的入口守卫），
    // 所以同一时刻只有一个任务在飞——这里防的是「历史任务的迟到片段」。
    if (c.taskId !== streamingTaskId.value) return
    // **别人人设的分片不许拼进来**：生成期间用户可能切到别的人设。
    // 那样的话，甲人设的半截正文会出现在乙的编辑框里——
    // 界面在乙的名下，内容是甲的，存也存不进、删也删不掉。
    //
    // **`ipId` 为 null 是「还不知道在看谁」→ 放行**，
    // 与 `applyReady` 的既有口径一致。
    if (
      streamingIpId.value !== null &&
      ipId.value !== null &&
      streamingIpId.value !== ipId.value
    ) {
      return
    }
    streaming.value += c.delta
    // **草稿跟着流式正文走**：生成期间编辑框显示的就是这段正文。
    // 这样离开页面再回来时，编辑框里是**正在生成的那一段**，
    // 而不是上一段。
    draftBody.value = streaming.value
  }

  /**
   * 应用一份完成回执：文章、质检报告、流式正文都到位。
   *
   * **不碰 `streamingTaskId`**：清它由调用方决定——
   * 事件到达时该清，早到的回执在 invoke 返回时**不该**设它
   * （那个任务已经结束了，再设上去就永远收不到它的终态，转圈永不消失）。
   *
   * **回执属于别的人设时不许落进编辑态**：生成期间用户可能切到别的人设。
   * 这时把回执写进编辑框，界面上会出现「一篇属于别人人设的文章」，
   * 而左栏列表是当前人设的——用户改一改点保存，就会写回**原来那个人设**名下。
   *
   * 文章**已经落库**了（后端写的），切回原人设就能在列表里看到。
   */
  function applyReady(ready: ArticleReady): void {
    if (ipId.value !== null && ready.article.ipId !== ipId.value) {
      // **这不是错误**：文章已经生成成功了，只是它属于别的人设。
      // 所以用**中性**提示（不是红色错误条），也不用半角冒号。
      toastInfo('文章已在原人设下生成完成，切回原人设就能看到')
      // **拒收时要把流式正文清掉**：编辑框里那段是**别人人设**的内容，
      // 留着它就是在当前人设的名下显示别人的半截文章——
      // 存也存不进、删也删不掉。
      streaming.value = current.value?.contentMd ?? ''
      draftBody.value = streaming.value
      // **这次生成已经收尾了**：归属作废，迟到的分片不许再拼进来。
      streamingIpId.value = null
      return
    }
    current.value = ready.article
    report.value = ready.report
    // **生成成功就把流式正文收进正文**：界面上显示的仍是同一段文字，
    // 用户接着编辑的就是这一份。
    streaming.value = ready.article.contentMd
    // **草稿与库里那篇对齐**：编辑框里显示的正文要跟着换过去。
    syncDraft(ready.article)
    // **文章已经落库，左边的列表要跟上**——否则用户看不到刚生成的那篇，
    // 只能靠刷新页面才发现。
    // **刷的是「界面正在看」那个人设的列表**：`ipId` 是 `loadArticles()` 时记下的，
    // 没加载过列表就不刷（`loadArticles` 也得有个 id 才有意义）。
    if (ipId.value !== null) void loadArticles(ipId.value)
    // **这次生成收尾了**：归属作废，迟到的分片不许再拼进来。
    streamingIpId.value = null
  }

  /** 处理「生成完成」回执。 */
  function onReady(ready: ArticleReady): void {
    if (ready.taskId !== streamingTaskId.value) {
      // **早到**：invoke 还没回来，回执就到了。
      // 只在「正在等任务 id」时才存着——不在等的时候收到的是别的任务的历史回执，
      // 存下来是纯浪费。
      if (pendingGenerates.value > 0) {
        remember(earlyReady, ready.taskId, ready)
      }
      return
    }
    streamingTaskId.value = null
    // **成功回执到了 → 同任务 id 的失败记录作废**：
    // 后端成功时是「先发回执、再发终态进度」，两条事件会先后到。
    earlyFailed.delete(ready.taskId)
    applyReady(ready)
  }

  /**
   * 处理生成任务的进度事件。
   *
   * **只用它收尾**：失败的详情在**任务行**里（任务中心看），
   * 进度文案**本身不带错误详情**（「生成失败」只有四个字）。
   *
   * **成功时这条事件会被忽略**：后端**先发完成回执、再发终态进度**，
   * 回执已经把 `streamingTaskId` 清成 `null`了。
   * 于是「终态进度到达时任务 id 还在」= **这次没成**
   * （终态进度的文案有四种：生成失败 / 生成已取消 / 任务异常中断 / 生成完成）。
   */
  function onProgress(p: Progress): void {
    // **job 名从 api 层 import**（`GENERATE_JOB`），不在这里手抄：
    // 后端一改名，前端就会**静默丢掉所有终态进度**——
    // 永久转圈、没有任何报错，而所有测试照样全绿。
    if (p.job !== GENERATE_JOB) return
    if (!p.done) return
    if (p.taskId !== streamingTaskId.value) {
      // **不是自己那个任务**。
      //
      // **本页面一次只支持一个生成**（见 `generate()` 的入口守卫），
      // 同一时刻只有一个任务在飞。于是这条终态进度只有两种来路：
      // - **成功那次的尾巴**：后端**先发完成回执、再发终态进度**，
      //   回执已经把这次收尾了（`streamingTaskId` 已清空）；
      // - **早到的失败**：invoke 还没回来，终态进度就到了。
      //
      // **尾巴进了失败缓冲也没用**：`consumeEarly()` 先查成功缓冲，
      // 认领回执时会连带删掉**同一个 task id** 的失败记录——
      // 那条陈旧记录永远不会被读到。
      //
      // **早到**：只在「正在等任务 id」时才存着——
      // 不在等的时候收到的是别的任务的历史终态，存下来是纯浪费。
      if (pendingGenerates.value > 0) {
        remember(earlyFailed, p.taskId, p.msg)
      }
      return
    }
    // **还没收到回执就收到终态进度 = 这次失败了**。
    streamingTaskId.value = null
    lastError.value = failureText(p.msg)
    // **把编辑框拉回当前文章**：流式吐出来的半截正文**不属于任何一篇**
    // （生成的是**新**文章，`current` 还是上一篇）。
    // 不清掉的话，编辑框里留的是半截正文，用户一点「保存」
    // 就把它写进**上一篇**——已保存的原文被覆盖。
    streaming.value = current.value?.contentMd ?? ''
    // **草稿跟着一起回到当前文章的正文**（与 `streaming` 同一口径）。
    draftBody.value = streaming.value
    // **这次生成收尾了**：归属作废，迟到的分片不许再拼进来。
    streamingIpId.value = null
  }

  /**
   * 订阅三个事件。
   *
   * **在途的订阅 promise 缓存起来**（`listening`）：两个调用在同一个 tick 里
   * 进来时共用同一个 promise → **只订一遍**。
   *
   * **用 `Promise.allSettled`，不是 `Promise.all`**：
   * `Promise.all` 里只要有一个 reject，另外两个**已经装上的订阅**的退订函数
   * 就被整个丢掉（既没赋值也没被调用）→ 它们继续活着，而 `unlistenStream` 等
   * 仍是 `null` → 下次再订一遍 → 现场好几个监听器，
   * 同一条事件被处理两遍（正文变成双份）。
   *
   * 所以：**任一个订阅失败，就把已经装上的那几个退掉**，并**把失败抛出去**。
   *
   * **订阅失败要抛出去**（与 `stores/material.ts` 的 `ensureListening` 同一口径）：
   * 调用方用 `withToast` 包着，会弹一句**中文**（「订阅生成事件失败: …」）。
   * 静悄悄返回的话，用户点了「生成」界面毫无动静，像按钮坏了。
   * **「订阅作废」（页面在 resolve 之前就走了）不是错误**：那一条返回 `false`，
   * 由调用方单独说一句「本次生成已取消」。
   *
   * **失败要能重试**：不把失败的 promise 永久缓存住（缓存置回 `null`）。
   */
  async function ensureListening(): Promise<boolean> {
    if (unlistenStream && unlistenReady && unlistenProgress) return true
    if (!listening) {
      const gen = listenGeneration
      /**
       * **这一次订阅的身份**：失败时用它判断「缓存里装的还是不是我」。
       *
       * 写成 `let` + 先给 `null`：闭包里读它时它已经赋值了
       * （闭包在第一个 `await` 之后才继续跑，而赋值在那之前就完成了）。
       */
      let mine: Promise<boolean> | null = null
      mine = (async () => {
        const results = await Promise.allSettled([
          onEvent<StreamChunk>(STREAM_EVENT, onChunk),
          onEvent<ArticleReady>(READY_EVENT, onReady),
          onEvent<Progress>(PROGRESS_EVENT, onProgress),
        ])
        // 已经装上的那几个（`allSettled` 保序，与订阅顺序一致）。
        const unsubs = results.flatMap((r) => (r.status === 'fulfilled' ? [r.value] : []))
        // **先判「作废」**：退订发生在订阅 resolve 之前 → 这次订阅作废。
        //
        // **作废要排在「失败」前面**：订阅**既失败又被退订作废**时，
        // 「订阅失败」那句话**没有接收者**（页面已经走了），
        // 而「本次生成已取消」才是用户该看到的那一句。
        // 故障不会丢——`stopListening()` 已经把 `listening` 缓存清掉，
        // 下一次进页面重订阅时会重新报失败。
        if (gen !== listenGeneration) {
          for (const u of unsubs) u()
          // **这行恒为 false，是纵深检查**：作废分支只可能在 `stopListening()`
          // 之后到达（`listenGeneration` 只在那里 bump），而 `stopListening()`
          // 末尾已经把 `listening` 清成 null 了。
          // 万一将来别处 bump 了 `listenGeneration` 却没清缓存，这行能兜住。
          if (listening === mine) listening = null
          return false
        }
        // **任一个订阅失败 → 把已经装上的那几个退掉**：
        // 半装着的监听器会把同一条事件处理两遍。
        if (results.some((r) => r.status === 'rejected')) {
          for (const u of unsubs) u()
          // **只有自己仍是当前那一次**才清缓存：
          // 不然会把后来那次订阅的缓存冲掉 → 下次再订一遍 → 重复订阅 → 正文双份。
          // （中途发生过 `stopListening()` 说明那次已经把缓存清了，轮不到这里再清。）
          if (listening === mine) listening = null
          // **失败抛出去**：由调用方的 `withToast` 弹一句中文。
          throw new Error('无法订阅事件')
        }
        unlistenStream = unsubs[0]
        unlistenReady = unsubs[1]
        unlistenProgress = unsubs[2]
        return true
      })()
      listening = mine
    }
    return await listening
  }

  /**
   * 拉文章列表。
   *
   * **换人设就换列表空间**（先例见 `stores/material.ts` 的 `loadMaterials()`）：
   * 换人设时把列表、当前文章、质检报告、流式正文**一起清空**。
   *
   * **为什么编辑态也要清**：编辑框里若还留着上一个人设那篇的正文，
   * 用户改一改点保存 → **写回上一个人设名下**。用户以为在写新人设的东西。
   *
   * **清空要趁在请求之前**：请求失败时列表不会更新，旧行会一直赖着——
   * 那正是本条要防的错位。
   *
   * **同一个人设重复加载不清**：`applyReady()` 刷列表走的就是这条路，
   * 清了会把用户正在看的东西抹掉。
   *
   * **在途请求序号守卫**：快速切人设时，甲的请求比乙慢、甲的响应后到 →
   * 列表里是甲的文章，而界面在看乙。看序号的话，这个错位**没有任何报错**。
   * 守卫**只管请求回填**——上面那段清空是**同步**的（在 await 之前），
   * 不受守卫影响。
   */
  async function loadArticles(id: number): Promise<void> {
    if (ipId.value !== id) {
      ipId.value = id
      articles.value = []
      current.value = null
      report.value = null
      streaming.value = ''
      // **草稿也要清**：编辑框里若还留着上一个人设的正文，
      // 用户改一改点保存 → **写回上一个人设名下**。用户以为在写新人设的东西。
      syncDraft(null)
      // **让在途的「打开某一篇」作废**：切换人设之后，
      // 之前那次打开文章的响应回来时若无条件写回编辑态，
      // 就会把**上一个人设**的文章摆到新人设的界面上。
      //
      // **同一个人设的列表刷新不要 bump**：那是 `applyReady()` 走的路，
      // bump 了会把用户正在看的那篇的在途请求作废。
      selectSeq += 1
    }
    // **序号在请求发出之前取**：晚到的旧响应会发现自己过期（`seq !== articlesSeq`），
    // 于是**不许**写回列表。
    const seq = ++articlesSeq
    const list = await withToast(listArticles(id), '读取文章列表')
    if (seq !== articlesSeq) return
    if (list) articles.value = list
  }

  /**
   * 打开一篇文章。
   *
   * **生成进行中不许换文章**：`streaming` 是**流式正文缓冲区**，
   * 而 `onChunk` 只按 `taskId` 放行、**不看** `streaming` 里装的是谁的内容。
   * 中途换文章 → 下一片分片会**拼在别篇文章的正文后面** →
   * 点「保存」把混合文本写进那篇文章，那篇文章被覆盖。
   */
  async function selectArticle(id: number): Promise<void> {
    if (generating.value) {
      // **不静默**：用户点了没反应，只当是按钮坏了。
      toastError('已有生成在进行，请等它结束')
      return
    }
    // **序号在请求发出之前取**：晚到的旧响应会发现自己过期。
    const seq = ++selectSeq
    const a = await withToast(getArticle(id), '读取文章')
    // **在途请求序号守卫**：后到的旧响应会发现自己过期（`seq !== selectSeq`），
    // 于是**不许**写回编辑态——用户最后点的是哪篇，界面上就该是哪篇。
    if (seq !== selectSeq) return
    if (!a) return
    current.value = a
    streaming.value = a.contentMd
    // **草稿与这篇文章对齐**（草稿归 store 管，跨路由存活）。
    syncDraft(a)
    // **质检报告要从 `qualityNote` 里读出来**：后端把整份报告以 JSON 原文
    // 存进这一列（不新增列）。不读的话「打开一篇已存文章」时质检面板是空的——
    // 明明这篇文章有报告。解析放在 api 层（`parseQualityReport`），
    // 解析不出来就当「没有报告」。
    report.value = parseQualityReport(a.qualityNote)
    lastError.value = null
  }

  /**
   * 任务记录回来之后，先看有没有**早到**的事件。
   *
   * 有 → 这次生成**已经结束了**：不能再把它算成「正在生成」，
   * 否则转圈永远不消失，而且没有任何报错。
   * 没有 → 走正常流程（这次还在跑）。
   *
   * @returns 是否已经提前收尾（是的话调用方不要再设 `streamingTaskId`）。
   */
  function consumeEarly(taskId: number): boolean {
    const ready = earlyReady.get(taskId)
    if (ready) {
      earlyReady.delete(taskId)
      // 成功回执到了 → 同任务 id 的失败记录作废。
      earlyFailed.delete(taskId)
      applyReady(ready)
      return true
    }
    const failedMsg = earlyFailed.get(taskId)
    if (failedMsg !== undefined) {
      earlyFailed.delete(taskId)
      lastError.value = failureText(failedMsg)
      return true
    }
    return false
  }

  /**
   * 发起生成。**立刻返回**，正文在后台流式产出。
   *
   * **本页面一次只支持一个生成**：已经有生成在进行时，
   * 第二次调用**直接拒绝**（连请求都不发）。
   *
   * **为什么不做成真并发**：`streamingTaskId` 只有一个槽，
   * 第二个任务回来时会把第一个的任务 id 顶掉 → 第一个的回执
   * （`42 !== 43`）会被当成「别人的」丢掉 →
   * **文章已经在后端落库了，界面永远不显示**；
   * 第一个失败时更是**一句报错都没有**。
   * 界面也没法同时显示两篇文档，所以不支持并发。
   *
   * **订阅失败就不发起**：没有流式事件就看不到正文，
   * 界面上会是一片空白——比「这次没生成成」更糟。
   *
   * @param personaId 人设 id（**不是文章 id**）。
   *
   * **与 store 里的 `ipId` ref 不是一回事**：
   * - `ipId`（ref）= **界面正在看的人设**（`loadArticles()` 记下的那个）；
   * - `personaId`（形参）= **这次给谁生成**。
   *
   * 早先形参也叫 `ipId`，把 store 里那个 ref **遮蔽**了——
   * 函数体里一写 `ipId.value` 拿到的就是形参（一个 number），不是 ref。
   * 眼下没出事只是因为函数体里没用到 `ipId.value`；改名把这个坑填掉。
   */
  async function generate(personaId: number, materialId: number | null): Promise<void> {
    // 记下发起时的订阅代：退订发生在下面 await 的期间时，
    // 终态事件永远收不到，那时不能再把它算成「正在生成」。
    const gen = listenGeneration
    const subscribed = await withToast(ensureListening(), '订阅生成事件')
    if (!subscribed) {
      // **订阅作废 ≠ 订阅失败**：
      // - 订阅失败是真正的故障：`ensureListening()` 把失败**抛出去**，
      //   `withToast` 已经弹过一句中文（「订阅生成事件失败: …」）；
      // - 订阅作废是「页面在订阅 resolve 之前就离开了」，那**不是错误**，
      //   返回 `false`，不弹「失败」。
      // 两者都会走到这里，所以要分清：**只有作废那一种才由这里说话**。
      //
      // **这是中性提示，不是错误**：页面走了，这次生成本来就没跑起来，
      // 没有谁做错了什么。所以用 `toastInfo`，也不用半角冒号。
      if (gen !== listenGeneration) toastInfo('本次生成已取消，页面已离开')
      return
    }
    // **入口守卫在订阅之后**：已有生成在进行 → 拒绝这次（连请求都不发）。
    //
    // **为什么非得排在订阅后面**：守卫要在**订阅成功之后**才判断，
    // 这样两个并发的调用会**先共用同一次订阅**（这正是 `listening`
    // 那个在途缓存要干的活），订阅完成后两个调用才逐个跑下面的守卫。
    //
    // **并发时只有一个能过，靠的是 promise 续体的执行顺序**：
    // 两个调用 await 的是**同一个** promise（`listening` 缓存保证的），
    // 续体按**注册顺序**执行 → 第一个续体先跑 → 它在下一个 await 之前
    // **同步**把 `pendingGenerates` 加上去 → 第二个续体跑到守卫时
    // `generating` 已经是 true → 被拒绝 → **只有一个 invoke 发得出去**。
    //
    // **守卫放在订阅之前**的话，第二个调用在到达 `ensureListening()`
    // 之前就被挡掉了 → 「两个 `ensureListening()` 并发」这个状态
    // 从公开 API **造不出来** → 订阅去重的效果就**测不到**。
    if (generating.value) {
      toastError('已有生成在进行，请等它结束')
      return
    }
    // **错误文案在守卫之后才清**：被拒绝的那次调用**不该**把
    // 第一次的错误文案清掉。
    lastError.value = null
    // **上一次那份质检报告这时已经过期了**：它说的是**上一篇**，
    // 而屏幕上现在**什么都没有**——留着它就是在说一件不存在的事。
    report.value = null
    // **`pendingGenerates` 的语义是「已发起但还没拿到任务记录」**：
    // 它同时也是早到事件缓冲的判据（`pendingGenerates > 0` = 正在等任务 id）。
    // 守卫之后、invoke 之前加：这时请求还没发出去，
    // 本次任务的任何事件都还不可能到 → 语义是准的。
    pendingGenerates.value += 1
    try {
      const task = await withToast(generateArticle(personaId, materialId), '发起生成')
      if (!task) return
      // **终态可能比 invoke 返回先到**（后端先起后台任务、再返回任务记录）。
      // 先认领早到的事件：认领到了就说明这次已经结束了。
      if (consumeEarly(task.id)) return
      if (gen !== listenGeneration) {
        // 退订发生在请求还在飞的时候 → 终态永远收不到 → 不能算成「正在生成」。
        return
      }
      streamingTaskId.value = task.id
      // **记下这次生成是给谁做的**：生成期间用户可能切到别的人设，
      // 那时迟到的分片不许拼进当前人设的编辑框（见 `onChunk`）。
      streamingIpId.value = personaId
      // **这里清空是对的**：生成的是一篇**新文章**，旧正文本来就不该留着。
      // （局部重写正相反——它改的是同一篇，`rewriteSection()` 里**不能**清空。）
      streaming.value = ''
      // **草稿（标题与正文）一起清**：生成的是一篇**新文章**，
      // 旧正文本来就不该留着；**标题也一起清**——
      // 否则「当前没有文章」时用户敲的标题会**留在标题框里**，
      // 而正文框是空的，一屏自相矛盾。
      //
      // **这不会丢用户的字**：`Studio.vue` 的 `onGenerate` 里有 `dirty` 守卫，
      // 有未保存的改动时那次生成**根本发不出去**。
      // 所以能走到这里时，标题草稿要么等于当前文章的标题、要么压根没有当前文章。
      syncDraft(null)
    } finally {
      pendingGenerates.value -= 1
    }
  }

  /**
   * 保存草稿。
   *
   * **命中禁用词时后端会拒绝**：错误文案原样留在 `lastError` 里，
   * 界面据此标红——不改一个字，因为那是后端给的准确原因。
   *
   * **生成进行中不许保存**：生成期间 `current` 仍然是**上一篇打开的文章**，
   * 而页面传给这里的正文跟着 `art.streaming` 走 →
   * 保存下来的是那段**正在生成的正文**，写进了上一篇。
   * 而且生成期间保存的语义本来就不成立：回执一到，正文会被整体换掉。
   *
   * **响应落地前先判身份**：保存期间 `generating` 一直是 false，
   * 所以「点保存 → 立刻点另一篇文章」是**可达**的。
   * 那时 `current` 已经被换成 B，保存响应回来若无条件写回 →
   * 用户选 B 的动作被**静默回滚**、B 里刚敲的字被覆盖。跨人设更糟。
   *
   * 身份判定分**三层**看：
   * - **还是同一篇吗**（`current.value?.id === a.id`）？
   *   「换了人设还留着上一篇」这种情况**这一条就拦住了**——
   *   `loadArticles` 在换人设时会把 `current` 清成 null。
   * - **还没加载过人设列表**（`ipId.value === null`）？
   *   这是「**还不知道在看谁**」，**不是**「换了人设」→ **不拦**。
   *   这时候根本没有「换了人设」这回事。
   * - **还在同一个人设下**（`ipId.value === a.ipId`）？
   *   这一条是**多一道**的纵深检查。
   *
   * **列表刷新与错误文案清空照旧**：保存确实成功了，列表要跟上。
   */
  async function save(title: string, contentMd: string): Promise<boolean> {
    if (generating.value) {
      lastError.value = '生成正在进行，暂时不能保存'
      toastError('生成正在进行，暂时不能保存')
      return false
    }
    const a = current.value
    if (!a) {
      lastError.value = '没有正在编辑的文章'
      return false
    }
    try {
      const saved = await saveDraft(a.id, title, contentMd)
      // **判身份**：还是同一篇 **且**（还没加载过人设列表 **或** 还在同一个人设下）。
      const sameArticle = current.value?.id === a.id
      // **`ipId` 为 null 不拦**：那是「还不知道在看谁的人设」，不是「换了人设」。
      const samePersona = ipId.value === null || ipId.value === a.ipId
      if (sameArticle && samePersona) {
        current.value = saved
        streaming.value = saved.contentMd
        // **草稿要跟库里那篇对齐**。
        //
        // **必须**：用户可能输入了带首尾空白的标题，服务端会 trim；
        // 不同步的话，保存成功后草稿仍与库里那篇不一致 →
        // 界面还在说「有未保存的改动」，而正文明明已经存进去了。
        syncDraft(saved)
        // **后端在保存时重算了质检**（`save_draft` 会把新报告写回 `quality_note`），
        // 不重新解析的话，面板显示的还是**保存前**那一份——
        // 面板在说一件与库里不一致的事。
        report.value = parseQualityReport(saved.qualityNote)
      }
      // 标题也可能在保存时被改过 → 列表要跟上（与 `applyReady` 同一个理由）。
      if (ipId.value !== null) void loadArticles(ipId.value)
      lastError.value = null
      return true
    } catch (e) {
      const raw = e instanceof Error ? e.message : String(e)
      // **`lastError` 走中文判定**（与 `api/client.ts` 的 `withToast` 同一口径）：
      // 页面是 `<n-alert>{{ art.lastError }}</n-alert>`，**原样上屏**。
      // Tauri 框架级的错误（参数键不对、命令找不到）是英文，
      // 直接糊在红条上就成了「英文原文进界面」——
      // 英文原文只进控制台，界面上换成一句兜底的中文。
      //
      // **后端给的中文一律原样保留**（不拼前缀）：那是后端给的准确原因，
      // 改写它就丢信息了（与 `failureText` 的「后端给的中文优先」同一口径）。
      // **只有英文兜底才由我们自己拼**：这一句要**自带上下文**——
      // 光一个「未知原因」用户不知道是什么失败（红条与 toast 都只有四个字）。
      lastError.value = hasChinese(raw) ? raw : SAVE_FAILED_UNKNOWN
      console.error('[创作台] 保存草稿失败', e)
      // **两个通道用同一个字符串**：红条上写什么，弹出来就是什么。
      toastError(hasChinese(raw) ? raw : SAVE_FAILED_UNKNOWN)
      return false
    }
  }

  /**
   * 局部重写。
   *
   * **区间是 UTF-16 下标**（`textarea.selectionStart` / `selectionEnd`），
   * 原样传给后端——前端**不换算**。
   *
   * **不清空 `streaming`**：局部重写是**改同一篇文章**
   * （后端 `regenerate_section` 是「回填原文章」），
   * 而且它**不是流式**的——新正文到达之前，编辑框里保持原来那段。
   *
   * 清空的话：界面上正文在**点下按钮那一刻**就没了，
   * 失败时更是**永久停在空白**——用户刚才那段正文在界面上消失了，
   * 他会以为改坏了（其实后端根本没改，原文还在库里）。
   * 新正文到了之后 `applyReady` 会整体换掉它。
   */
  async function rewriteSection(start: number, end: number): Promise<void> {
    const a = current.value
    if (!a) {
      // **与 `save()` 同一口径**（那里也是写 `lastError`）：
      // 同一情形下两套口径不齐，是「这个按钮怎么没反应」的来源。
      //
      // **不弹 toast**：页面的 `onRewrite` 自己已经有一道守卫会弹
      // 「先打开一篇文章」，store 再弹一句就是**两条**。
      lastError.value = '没有正在编辑的文章'
      return
    }
    // 记下发起时的订阅代：理由与 `generate()` 一样。
    const gen = listenGeneration
    const subscribed = await withToast(ensureListening(), '订阅生成事件')
    if (!subscribed) {
      // **订阅作废 ≠ 订阅失败**：理由与 `generate()` 一样。
      // **这是中性提示，不是错误**：与「本次生成已取消」同一口径。
      if (gen !== listenGeneration) toastInfo('本次重写已取消，页面已离开')
      return
    }
    // **入口守卫在订阅之后**：与 `generate()` 同一条规矩——**一次只支持一个生成**。
    // 排在订阅之后的理由（并发的续体顺序、`listening` 缓存的可测性）
    // 见 `generate()` 里的说明。
    if (generating.value) {
      toastError('已有生成在进行，请等它结束')
      return
    }
    // **错误文案在守卫之后才清**：被拒绝的那次不该把上次的错误文案清掉。
    lastError.value = null
    // **`pendingGenerates` 在守卫之后、invoke 之前加**：理由与 `generate()` 一样
    // （语义是「已发起但还没拿到任务记录」）。
    pendingGenerates.value += 1
    try {
      const task = await withToast(regenerateSection(a.id, start, end), '发起局部重写')
      if (!task) return
      // 早到的终态（回执或失败）同样要认领——理由与 `generate()` 一样。
      if (consumeEarly(task.id)) return
      if (gen !== listenGeneration) return
      streamingTaskId.value = task.id
      // **局部重写改的是当前文章**，它属于当前人设——
      // 归属就是当前文章归属的那个人设。
      streamingIpId.value = a.ipId
    } finally {
      pendingGenerates.value -= 1
    }
  }

  /**
   * 取消生成。
   *
   * **取消不是「立刻停下」**：后端 `commands/article.rs` 里，
   * 取消标记只在**整篇返回之后**才检查（一次 `await` 中途砍流会漏掉半个响应），
   * 所以模型会把这一篇跑完，token 与当日次数闸门照扣，最后结果被丢弃、
   * 任务标成「生成已取消」。**这一轮等于白跑**，文案必须说清楚。
   *
   * **没有可取消的任务时不静默**：invoke 还没返回的窗口里
   * `streamingTaskId` 还是 null，用户点「取消」毫无反应，像按钮坏了。
   */
  async function cancel(): Promise<void> {
    const id = streamingTaskId.value
    if (id === null) {
      toastError(
        generating.value
          ? '生成还在发起中，暂时不能取消'
          : '当前没有正在进行的生成',
      )
      return
    }
    const ok = await withToast(cancelGenerate(id), '取消生成')
    if (!ok) return
    toastInfo('已请求取消，模型会把这一篇跑完才作废，这次的结果不会保留')
  }

  return {
    ipId, articles, current, streaming, streamingTaskId, report, lastError, generating,
    draftTitle, draftBody, streamingIpId,
    loadArticles, selectArticle, generate, save, rewriteSection, cancel,
    stopListening,
  }
})
```

- [ ] **Step 4: 运行测试确认通过**

```bash
pnpm test -- src/stores/__tests__/article.test.ts
```

Expected: PASS（48 条）。

- [ ] **Step 5: 类型检查**

```bash
pnpm exec vue-tsc --noEmit
```

Expected: 无错误。

- [ ] **Step 6: 提交**

```bash
git add src/stores/article.ts src/stores/__tests__/article.test.ts src/api/article.ts src/api/__tests__/article.test.ts docs/superpowers/plans/2026-12-10-s3-generate-qc.md
git commit -m "feat(web): 创作台状态——流式正文、质检报告、保存与重写"
```

---

## Task 14：创作台页面 + 设置页的密钥输入

**Files:**
- Modify: `src/pages/Studio.vue`
- Modify: `src/pages/Settings.vue`

> **这一页为什么没有单元测试**：本仓库的 vitest 是 `environment: 'node'`，jsdom 31 在本机是坏的，
> 所以**不许写组件测试**。创作台的行为全部落在**已经测过的**两层里——
> 状态在 `src/stores/article.ts`（Task 13，48 条测试），
> 后端调用在 `src/api/article.ts`（Task 12，13 条测试）。
> 这一层只做「把状态画出来、把点击翻译成 store 调用」，靠 `vue-tsc` 与 `pnpm build` 把关。

- [ ] **Step 1: 写 `src/pages/Studio.vue`**

整个文件替换成：

```vue
<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { NAlert, NButton, NCard, NEmpty, NInput, NSpace, NTag, NText } from 'naive-ui'
import { useArticleStore } from '../stores/article'
import { useIpStore } from '../stores/ip'
import { useMaterialStore } from '../stores/material'
import { toastError } from '../api/client'

const ip = useIpStore()
const mat = useMaterialStore()
const art = useArticleStore()

/**
 * 正文编辑框的 DOM 引用。
 *
 * **用原生 `<textarea>` 而不是 `NInput`**：局部重写要拿选区下标
 * （`selectionStart` / `selectionEnd`），naive-ui 的 `NInput` 不把
 * 这个作为稳定接口暴露出来，跨版本就可能取不到。
 * 原生 textarea 的选区下标是浏览器标准行为，
 * 而且**正好是 UTF-16 code unit 下标**——后端要的就是这个。
 */
const bodyEl = ref<HTMLTextAreaElement | null>(null)

/**
 * **标题草稿。草稿在 store 里**，这里只是它的读写口。
 *
 * **为什么不能是页面本地的 ref**：草稿放页面里时，切换路由会把组件销毁，
 * 那个 ref 跟着没了 → 用户刚敲的字**静默丢失**，没有任何提示。
 * store 是**跨路由存活**的，草稿跟着它走 →
 * 离开页面再回来，编辑框里还是刚才那段。
 */
const draftTitle = computed({
  get: () => art.draftTitle,
  set: (v: string) => { art.draftTitle = v },
})
/**
 * **正文草稿。草稿在 store 里**（理由同 `draftTitle`）。
 *
 * 生成期间它装的是**正在流式产出的正文**。
 */
const draftBody = computed({
  get: () => art.draftBody,
  set: (v: string) => { art.draftBody = v },
})
/** 选中的素材 id；`null` = 不带素材生成。 */
const materialId = ref<number | null>(null)
/** 正在保存。 */
const saving = ref(false)

/** 当前人设 id。 */
const ipId = computed(() => ip.currentId)
/** 创作台只看前 20 条素材，够用又不至于把左栏撑爆。 */
const usableMaterials = computed(() => mat.materials.slice(0, 20))
/**
 * 顶部那条提示的文案。
 *
 * **「没有人」与「没选中」是两回事**：
 * - **正在新建**（`ip.isDraftingNew`）：人设**已经在建了**，只是还没存下来；
 * - **没选中**：可能是压根没人设，也可能是没选。
 *
 * **创作台分不清这两种**：人设列表只在「人设配置」页与「素材」页拉过
 * （`src/stores/ip.ts` 的 `loadIps()`），创作台**没拉过**——
 * 所以这里**只说「没选中」**，把「人设配置」指过去，
 * **不替用户断言「还没有人设」**：
 * 那是拿「不知道」说成「没有」，与 `src/pages/Settings.vue` 的 `failed` 同一类错。
 *
 * **但也不能指一条死路**：一个人设都还没有的用户看到「选一个」是选不着的，
 * 所以文案里带上「一个都还没有就新建一个」——
 * 那是**指引**，不是**断言**（没有说「现在一个都没有」）。
 */
const ipHint = computed(() => {
  if (ip.isDraftingNew) {
    return '正在新建人设：先到「人设配置」把新建的这个存下来，再回来生成'
  }
  return '还没有选中人设：先到「人设配置」挑一个（一个都还没有就新建一个），再回来生成'
})

/** 质检面板每一行的三种状态。 */
type QcState = 'ok' | 'warn' | 'info'

/**
 * 质检面板的五行。
 *
 * **相似度一行不判对错**：阈值是后端的 `similarity::SIMILARITY_THRESHOLD`，
 * 前端再抄一份就会漂移——抄的值一旦过期，界面显示「合格」而实际偏高，
 * 是比不显示更糟的错。判定结论由后端写在 `notes` 里，前端原样显示。
 *
 * **字数一行判对错**：结论由后端算好放在 `wordsOk` 里，
 * 前端不自己比区间（比了也会漂移）。
 */
const qcRows = computed<{ label: string; state: QcState; detail: string }[]>(() => {
  const r = art.report
  if (!r) return []
  return [
    { label: '字数', state: r.wordsOk ? 'ok' : 'warn', detail: `${r.words} 字` },
    {
      label: '禁用词',
      state: r.blocked ? 'warn' : 'ok',
      detail: r.blocked ? `命中 ${r.bannedHits.join('、')}` : '未命中',
    },
    { label: '结构', state: r.structureOk ? 'ok' : 'warn', detail: r.structureOk ? '完整' : '不完整' },
    {
      label: '相似度',
      state: 'info',
      detail:
        r.simScore === null ? '没有可比的历史文章' : `最高 ${(r.simScore * 100).toFixed(0)}%`,
    },
    { label: '人设', state: r.personaOk ? 'ok' : 'warn', detail: r.personaOk ? '一致' : '跑偏' },
  ]
})

/**
 * 质检面板右上角那个标签。
 *
 * **它原先在说假话**：只看「有没有禁用词」，
 * 字数不够、结构不完整、人设跑偏时它照样说「通过」。
 *
 * **按 `qcRows` 算**：
 * - 有禁用词 → `error` / 「有禁用词」；
 * - 别的行有 `warn` → `warning` / 「需确认」；
 * - 全都 `ok` → `success` / 「通过」。
 *
 * **相似度那一行恒为 `info`**，不算 `warn`（它不判对错）。
 */
const qcTag = computed<{ type: 'error' | 'warning' | 'success'; text: string }>(() => {
  if (art.report?.blocked) return { type: 'error', text: '有禁用词' }
  if (qcRows.value.some((r) => r.state === 'warn')) return { type: 'warning', text: '需确认' }
  return { type: 'success', text: '通过' }
})

/**
 * 当前编辑框里的内容与库里那篇**是不是不一样**。
 *
 * **为什么要它**：局部重写的选区下标是**编辑器内容**里的位置，
 * 而后端把它当成**库里已保存的正文**里的位置去换算
 * （`regenerate_section` 用的是 `article.content_md`）。
 * 两者不一样时，后端改的是**另一段**；
 * 而重写成功后 store 会把编辑框整体换成后端返回的那篇——
 * 用户没保存的改动就这样**被静默丢掉**。
 *
 * **标题也算**：重写成功后 `applyReady` 会换掉 `current`，
 * 编辑框里的标题草稿也会跟着回到库里的那个。
 *
 * **没有正在编辑的文章时不算脏**：没有东西可丢。
 *
 * **生成中也不算脏**：那时编辑框里装的是**正在生成的正文**，
 * 不是用户改出来的东西——拿它跟库里那篇比，比出来的差异是假的。
 */
const dirty = computed(() => {
  const a = art.current
  if (!a) return false
  // **生成中不算脏**：那时编辑框里装的是**正在生成的正文**，
  // 不是用户改出来的东西——拿它跟库里那篇比，比出来的差异是假的。
  if (art.generating) return false
  return draftTitle.value !== a.title || draftBody.value !== a.contentMd
})
/**
 * **未保存改动的统一提示**。
 *
 * **两个通道用同一个字符串**：红条上写什么，弹出来就是什么。
 * （`src/stores/article.ts` 里是同一处做法。）
 *
 * **半角冒号**：这是错误文案，冒号用「: 」。
 */
const DIRTY_HINT = '正文有未保存的改动: 先保存，再生成或重写选中段'

/**
 * 本地「正在发起生成」。
 *
 * **`art.generating` 要等 `ensureListening()` 那次 await 结束才为真**：
 * store 里 `pendingGenerates` 是在 `await ensureListening()` **之后**才加的
 * （`src/stores/article.ts`），而 `ensureListening()` 首次可能要等一次真实 IPC。
 * 那段窗口里 `art.generating` 还是 false，编辑框能敲字，
 * 而生成结束时整篇换掉 → 那几毫秒里敲进去的字会丢。
 * 这个 ref 从**点按钮那一刻**起就把编辑框锁上。
 */
const starting = ref(false)

/**
 * 质检面板底下那行说明。
 *
 * **面板显示的是最近一次「生成 / 重写 / 保存」时的报告**：编辑正文不重算——
 * 后端只在**保存**、**生成**与**重写**时算质检，前端不自己算
 * （自己算会与后端漂移）。
 *
 * **界面必须说明这一点**：不然用户把正文删到 50 字，
 * 面板还写着「1200 字 / 通过」，与编辑框里的内容对不上。
 */
const qcNote = computed(() => {
  if (!art.report) return ''
  if (dirty.value) {
    return '这份报告是最近一次生成、重写或保存时算的；正文改过还没保存，保存后才会重算。'
  }
  return '这份报告是最近一次生成、重写或保存时算的。'
})

/**
 * 人设切换时重新拉文章与素材。
 *
 * `immediate: true` 覆盖「打开页面时人设已经选好了」这一种
 * （`currentId` 是异步加载的，首帧可能是 `null`）。
 */
watch(
  () => ip.currentId,
  async (id) => {
    if (id == null) return
    // **换人设就把上一个人设的素材收回来**：`materialId` 是素材的 id，
    // 而素材**属于某一个人设**——换过人设后它还留在那儿，
    // 点「生成」会被后端拒掉（后端校验素材归属，`load_material_for`）。
    materialId.value = null
    // **两次拉取并行**：互不依赖，串行只是白等一轮。
    await Promise.all([art.loadArticles(id), mat.loadMaterials(id)])
  },
  { immediate: true },
)

/**
 * **草稿的生命周期归 store 管**，页面这边**不再 watch** `art.streaming`
 * 与 `art.current`。
 *
 * - 「`current` 变 null 就清空编辑框」由 store 的 `loadArticles()`
 *   （换人设 → `syncDraft(null)`）承担；
 * - 「`current` 变了就换成那篇的标题正文」由 store 的 `selectArticle()`
 *   与 `applyReady()`（→ `syncDraft(那篇)`）承担；
 * - 「流式正文实时灌进编辑框」由 store 的 `onChunk()` 承担。
 *
 * **删掉 watch 之后，「切回创作台时编辑框是空的」这个老问题不会回来**：
 * 草稿在 store 里，store 跨路由存活，编辑框的内容跟着 store 走。
 */

/**
 * 发起生成。
 *
 * **有未保存的改动就不许生成**：生成出来的是**新的一篇**，
 * 生成结束时 `current` 被整体换掉 → 编辑框里没保存的改动**被静默丢掉**。
 *
 * **按钮不置灰**：置灰了用户只当按钮坏了；这里开口说话，
 * 告诉他「先保存」（与「重写选中段」同一个口径）。
 */
async function onGenerate() {
  const id = ipId.value
  if (id == null) {
    toastError('先在「人设配置」里选一个人设')
    return
  }
  if (art.generating) return
  if (dirty.value) {
    toastError(DIRTY_HINT)
    return
  }
  // **从点按钮那一刻就把编辑框锁上**（见 `starting` 的注释）。
  starting.value = true
  try {
    await art.generate(id, materialId.value)
  } finally {
    starting.value = false
  }
}

/** 取消生成。 */
async function onCancel() {
  await art.cancel()
}

/** 保存草稿。 */
async function onSave() {
  if (!art.current) {
    toastError('还没有可保存的文章')
    return
  }
  saving.value = true
  try {
    await art.save(draftTitle.value, draftBody.value)
  } finally {
    saving.value = false
  }
}

/**
 * 重写选中的那一段。
 *
 * 选区下标是 **UTF-16 code unit**，**原样**传给后端——
 * 前端不换算，后端换算成字节偏移（`generate::utf16_to_byte_offset`）。
 */
async function onRewrite() {
  const el = bodyEl.value
  if (!el) return
  if (!art.current) {
    toastError('先打开一篇文章')
    return
  }
  // **有未保存的改动就不许重写**：选区下标是**编辑器内容**里的位置，
  // 后端却按**库里那篇**的正文去换算 → 改错段；
  // 而且重写成功后编辑框会被整体换掉，用户没保存的改动**被静默丢掉**。
  //
  // 按钮已经置灰，这里再自保一道（函数本身也要经得起直接调用）。
  if (dirty.value) {
    toastError(DIRTY_HINT)
    return
  }
  const start = el.selectionStart
  const end = el.selectionEnd
  if (start === end) {
    toastError('先选中要重写的一段')
    return
  }
  await art.rewriteSection(start, end)
}
</script>

<template>
  <!--
    **这一层用普通 flex 容器，是布局的需要**：创作台要三栏
    （素材与文章 / 正文 / 质检），中间那栏要能伸展（`flex: 1`），
    `n-space` 给不了这种控制。

    **顺带把 `n-space` 的重复 key 说清楚**：naive-ui 的 `n-space` 给**每一个**
    子元素都包一层 `<div key="1">`——所有壳子的 key 都一样。
    Vue 的重复键检查**只在「keyed diff」那条分支上跑**：
    头尾两次同步把子元素配平了，剩下的就直接挂载，**不查**重复键；
    只有剩下**两个以上**壳子落进那条分支，才会报
    「Duplicate keys found during update」。
    **条件渲染（`v-if`）的子元素是元凶**：它变成 Comment，
    会把头尾同步打断，让中间的壳子落进那条分支。
    本页的 `n-space` 里条件渲染的子元素**一个都没有** → 不会报。
  -->
  <div style="display: flex; flex-direction: column; gap: 16px">
    <n-alert v-if="art.lastError" type="error" :show-icon="false">
      {{ art.lastError }}
    </n-alert>
    <!--
      **没选人设时要看得见**：不然用户点「生成」只得到一句弹窗，
      页面看上去一切正常，像按钮坏了。
    -->
    <n-alert v-if="ipId === null" type="warning" :show-icon="false">
      {{ ipHint }}
    </n-alert>

    <div style="display: flex; gap: 16px; align-items: flex-start">
      <n-space vertical size="medium" style="width: 300px; flex: none">
        <n-card title="素材" size="small">
          <n-space vertical size="small">
            <n-button
              size="small"
              :type="materialId === null ? 'primary' : 'default'"
              @click="materialId = null"
            >
              不带素材
            </n-button>
            <n-button
              v-for="m in usableMaterials"
              :key="m.id"
              size="small"
              :type="materialId === m.id ? 'primary' : 'default'"
              style="text-align: left"
              @click="materialId = m.id"
            >
              {{ m.title }}
            </n-button>
          </n-space>
          <!--
            **空状态放在 `n-space` 外面**：让它独占一整行。
            （`n-space` 的重复 key 警告是全仓既有的开发期噪音，与这里无关。）
          -->
          <n-empty v-if="usableMaterials.length === 0" description="素材库还是空的" size="small" />
        </n-card>

        <n-card title="文章" size="small">
          <n-space vertical size="small">
            <!--
              **生成中不许换文章**：`selectArticle` 里已经有一道守卫会开口说话，
              这里再置灰一道，是为了让「不能点」这件事**看得见**——
              按钮亮着却点不动，用户只会当它坏了。

              **`starting` 也算**：从点「生成」到 `ensureListening()` 返回之间，
              列表还能点就会让用户「刚选中的那篇」被生成结果顶掉——
              那个选择被静默覆盖，界面还不提示。
            -->
            <n-button
              v-for="a in art.articles"
              :key="a.id"
              size="small"
              :type="art.current?.id === a.id ? 'primary' : 'default'"
              :disabled="art.generating || starting"
              style="text-align: left"
              @click="art.selectArticle(a.id)"
            >
              {{ a.title }}
            </n-button>
          </n-space>
          <!-- **空状态放在 `n-space` 外面**，理由同上（独占一整行）。 -->
          <n-empty v-if="art.articles.length === 0" description="还没有文章" size="small" />
        </n-card>
      </n-space>

      <n-space vertical size="medium" style="flex: 1; min-width: 0">
        <n-card title="正文" size="small">
          <template #header-extra>
            <n-space>
              <n-button
                size="small"
                type="primary"
                :loading="art.generating || starting"
                @click="onGenerate"
              >
                生成
              </n-button>
              <n-button size="small" :disabled="!art.generating" @click="onCancel">取消</n-button>
              <!--
                **生成中不许保存**：`save()` 里也有守卫（会弹一句中文），
                同样在这里置灰一道。

                **`starting` 也算**：那几十毫秒里能点保存，
                「生成期间不许保存」这条不变量就有洞。
              -->
              <n-button
                size="small"
                :loading="saving"
                :disabled="!art.current || art.generating || starting"
                @click="onSave"
              >
                保存
              </n-button>
              <!--
                **有未保存的改动就不许重写**：选区下标是编辑器内容里的位置，
                后端却按库里那篇的正文去换算——改错段；
                而且重写成功后编辑框会被整体换掉，
                用户没保存的改动**被静默丢掉**。
              -->
              <n-button
                size="small"
                :disabled="!art.current || art.generating || starting || dirty"
                @click="onRewrite"
              >
                重写选中段
              </n-button>
            </n-space>
          </template>

          <!--
            **这里用普通 div**：标题、正文、提示这三块要自己控制间距（`gap: 8px`）。
            （`n-space` 的重复 key 警告是全仓既有的开发期噪音，与这里无关。）
          -->
          <div style="display: flex; flex-direction: column; gap: 8px">
            <n-input
              v-model:value="draftTitle"
              placeholder="标题"
              size="small"
              :disabled="art.generating || starting"
            />
            <textarea
              ref="bodyEl"
              v-model="draftBody"
              placeholder="生成后在这里继续编辑"
              :disabled="art.generating || starting"
              style="
                width: 100%;
                min-height: 420px;
                padding: 12px;
                font-family: inherit;
                font-size: 14px;
                line-height: 1.7;
                border: 1px solid rgb(224, 224, 230);
                border-radius: 3px;
                resize: vertical;
              "
            ></textarea>
            <!--
              **不许说「正文已保存」**：后端命中禁用词时**拒绝保存**，
              那句话对当前编辑框里的文本是假的（界面会同时说「禁用词」与
              「正文已保存」两条自相矛盾的话）。
              这一句只说两件**真的**事：这份报告是**最近一次**算的，
              以及**保存时会重新校验**、命中就拒绝。
            -->
            <n-alert v-if="art.report?.blocked" type="error" :show-icon="false">
              最近一次质检命中禁用词「{{ art.report.bannedHits.join('」「') }}」。保存时会重新校验，命中就拒绝。
            </n-alert>
            <n-alert v-if="dirty" type="warning" :show-icon="false">
              {{ DIRTY_HINT }}
            </n-alert>
          </div>
        </n-card>

        <n-card title="质检" size="small">
          <template #header-extra>
            <n-tag v-if="art.report" :type="qcTag.type" size="small">
              {{ qcTag.text }}
            </n-tag>
          </template>
          <n-space v-if="art.report" vertical size="small">
            <div
              v-for="row in qcRows"
              :key="row.label"
              style="display: flex; gap: 8px; align-items: center"
            >
              <n-tag
                :type="row.state === 'warn' ? 'error' : row.state === 'ok' ? 'success' : 'default'"
                size="small"
              >
                {{ row.label }}
              </n-tag>
              <n-text :depth="row.state === 'warn' ? 1 : 3">{{ row.detail }}</n-text>
            </div>
            <n-text v-for="(note, i) in art.report.notes" :key="i" depth="3" style="display: block">
              · {{ note }}
            </n-text>
            <!--
              **说明这份报告是什么时候算的**：面板显示的是最近一次生成、重写或保存时的报告，
              编辑正文不重算——不说明的话，用户把正文删到 50 字，
              面板还写着「1200 字 / 通过」，与编辑框里的内容对不上。
            -->
            <n-text depth="3" style="display: block">{{ qcNote }}</n-text>
          </n-space>
          <n-text v-else depth="3">还没有质检报告</n-text>
        </n-card>
      </n-space>
    </div>
  </div>
</template>
```

- [ ] **Step 2: 给 `src/pages/Settings.vue` 加密钥输入**

在 `<script setup>` 里把 import 改成：

```ts
import { onMounted, ref } from 'vue'
import {
  NButton,
  NCard,
  NDescriptions,
  NDescriptionsItem,
  NDivider,
  NInput,
  NSpace,
  NSpin,
  NTag,
  NText,
} from 'naive-ui'
import { deleteApiKey, getSettings, hasApiKey, ping, setApiKey } from '../api/settings'
import { withToast } from '../api/client'
import type { Settings } from '../types/models'
```

在 `check` 函数后面追加：

```ts
/**
 * 密钥输入框的内容。**不回显**——
 * 后端只回答「有没有」，明文不回前端，界面也不留。
 */
const keyInput = ref('')
/**
 * 密钥的状态。**三态**，不是布尔：
 * - `true` = 已配置；
 * - `false` = 确认没有；
 * - `null` = **还没问到**（还没读，或读失败了）。
 *
 * **为什么不能是布尔**：查询失败时后端给的是「不知道」，
 * 界面却显示「未配置」——那是**假话**，用户会去重新粘一遍密钥。
 * 与本文件里的 `failed` 约定同一个道理。
 */
const keyPresent = ref<boolean | null>(null)
/** 读密钥状态失败。 */
const keyFailed = ref(false)
/** 正在保存密钥。 */
const keySaving = ref(false)

/** 读密钥的存在状态。 */
async function loadKeyState() {
  keyFailed.value = false
  const r = await withToast(hasApiKey(), '查询模型密钥')
  // **读失败时保留原值**：不知道就是不知道，
  // 不能把「不知道」写成「没有」。
  if (r === null) {
    keyFailed.value = true
    return
  }
  keyPresent.value = r
}

/** 保存密钥。 */
async function onSaveKey() {
  keySaving.value = true
  try {
    const ok = await withToast(setApiKey(keyInput.value), '保存模型密钥')
    if (!ok) return
    keyInput.value = ''
    await loadKeyState()
  } finally {
    keySaving.value = false
  }
}

/** 删除密钥。 */
async function onDeleteKey() {
  const ok = await withToast(deleteApiKey(), '删除模型密钥')
  if (!ok) return
  await loadKeyState()
}
```

在 `onMounted(load)` 改成：

```ts
onMounted(() => {
  void load()
  void loadKeyState()
})
```

在 `</n-card>` 之前（`n-card` 的内容里，`n-text v-if="health"` 那段**前面**）插入：

```vue
    <n-divider style="margin: 16px 0" />
    <n-space vertical size="small">
      <n-space align="center">
        <n-text strong>模型密钥</n-text>
        <n-tag v-if="keyFailed" type="warning" size="small">读取失败</n-tag>
        <n-tag v-else-if="keyPresent === true" type="success" size="small">已配置</n-tag>
        <n-tag v-else-if="keyPresent === false" type="default" size="small">未配置</n-tag>
        <n-tag v-else type="default" size="small">尚未查询</n-tag>
      </n-space>
      <n-text depth="3">
        密钥只写进系统钥匙串，不落库、不回显。删掉之后需要在模型服务方重新取一次。
      </n-text>
      <n-space align="center">
        <n-input
          v-model:value="keyInput"
          type="password"
          show-password-on="click"
          placeholder="粘贴模型服务的密钥"
          style="max-width: 480px"
          :disabled="keySaving"
        />
        <n-button type="primary" :loading="keySaving" :disabled="keyInput === ''" @click="onSaveKey">
          保存
        </n-button>
        <n-button :disabled="keyPresent !== true || keySaving" @click="onDeleteKey">删除</n-button>
      </n-space>
    </n-space>
```

- [ ] **Step 3: 类型检查**

```bash
pnpm exec vue-tsc --noEmit
```

Expected: 无错误。

- [ ] **Step 4: 构建**

```bash
pnpm build
```

Expected: 构建成功。

- [ ] **Step 5: 提交**

```bash
git add src/pages/Studio.vue src/pages/Settings.vue
git commit -m "feat(web): 创作台页面与设置页的密钥输入"
```

---

## Task 15：任务中心

**Files:**
- Create: `src/stores/task.ts`
- Create: `src/stores/__tests__/task.test.ts`
- Create: `src/pages/Tasks.vue`
- Modify: `src/router/index.ts`
- Modify: `src/layouts/AppShell.vue`

> **为什么任务中心排在「回退严格口径」前面**：任务中心把**任务行**渲染出来之后，
> 任务行才是用户唯一的诊断入口——那时才能把错误详情从进度行里撤掉
> （Task 16）。顺序反过来就会有一段「两边都没有诊断入口」的空窗。

- [ ] **Step 1: 写失败测试**

创建 `src/stores/__tests__/task.test.ts`：

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

/**
 * **必须用 `vi.hoisted`**：`vi.mock` 的工厂函数会被 vitest 提升到文件顶部，
 * 而 `import` 语句又比模块体先执行。若把 `vi.fn()` 写在普通 `const` 里，
 * 工厂在模块体执行**之前**就跑到了 → 变量还在 TDZ。
 */
const { api } = vi.hoisted(() => ({
  api: { listTaskRuns: vi.fn() },
}))

vi.mock('../../api/material', () => ({
  listTaskRuns: api.listTaskRuns,
}))

/**
 * 必须 mock 掉 `api/client`：它在模块顶层 import 了 naive-ui 的
 * `createDiscreteApi`，而本机 vitest 是 `environment: 'node'`（没有 DOM）。
 *
 * **语义要跟真的 `withToast` 一致**：失败时返回 `null`。
 */
vi.mock('../../api/client', () => ({
  withToast: async (p: Promise<unknown>) => {
    try {
      return await p
    } catch {
      return null
    }
  },
  toastError: vi.fn(),
}))

import { useTaskStore } from '../task'
import type { TaskRun } from '../../types/models'

/** 让挂起的 promise 有机会推进。 */
const flush = () => new Promise((r) => setTimeout(r, 0))

/** 一条够用的任务记录。 */
function aTask(over: Partial<TaskRun> = {}): TaskRun {
  return {
    id: 1,
    job: 'collect_materials',
    status: 'success',
    message: '处理 2 个源，抓到 5 条',
    attempt: 1,
    startedAt: '2026-12-14 10:00:00',
    endedAt: '2026-12-14 10:00:01',
    ...over,
  }
}

describe('任务中心 store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.mocked(api.listTaskRuns).mockReset()
  })

  it('拉到的任务原样进列表', async () => {
    api.listTaskRuns.mockResolvedValue([aTask(), aTask({ id: 2, job: 'generate_article' })])
    const store = useTaskStore()

    await store.loadTasks()

    expect(store.tasks).toHaveLength(2)
    expect(store.tasks[1]?.job).toBe('generate_article')
  })

  it('只看失败时把别的都滤掉', async () => {
    api.listTaskRuns.mockResolvedValue([
      aTask({ id: 1, status: 'success' }),
      aTask({ id: 2, status: 'failed' }),
      aTask({ id: 3, status: 'running' }),
    ])
    const store = useTaskStore()
    await store.loadTasks()

    store.onlyFailed = true

    expect(store.visibleTasks.map((t) => t.id)).toEqual([2])
  })

  /**
   * **默认（`onlyFailed === false`）时显示的是全部任务。**
   *
   * 早先只测了 `onlyFailed === true` 的那一条分支，
   * 默认那条分支没被测到——把 `visibleTasks` 写成
   * 「永远只留失败的那些」的话，测试照样全绿。
   */
  it('默认显示全部任务', async () => {
    api.listTaskRuns.mockResolvedValue([
      aTask({ id: 1, status: 'success' }),
      aTask({ id: 2, status: 'failed' }),
      aTask({ id: 3, status: 'running' }),
    ])
    const store = useTaskStore()

    expect(store.onlyFailed, '默认不是「只看失败」').toBe(false)
    await store.loadTasks()

    expect(store.visibleTasks.map((t) => t.id)).toEqual([1, 2, 3])
  })

  /**
   * **在途时 `loading` 是 `true`。**
   *
   * 界面靠它显示「正在读取」：请求还没回来时列表是空的，
   * 而这时候**已经有记录了**——不显示「正在读取」就说了一句假话。
   */
  it('拉取还在飞的时候 loading 是 true', async () => {
    let resolveList: (v: unknown) => void = () => {}
    api.listTaskRuns.mockReset()
    api.listTaskRuns.mockImplementationOnce(
      () => new Promise((r) => { resolveList = r }),
    )
    const store = useTaskStore()

    const p = store.loadTasks()
    await flush()

    expect(store.loading, '请求还在飞').toBe(true)

    resolveList([aTask()])
    await p

    expect(store.loading, '请求回来了').toBe(false)
  })

  it('机器名翻成中文', async () => {
    const store = useTaskStore()

    expect(store.jobLabel('collect_materials')).toBe('采集素材')
    expect(store.jobLabel('generate_article')).toBe('生成文章')
    expect(store.statusLabel('failed')).toBe('失败')
    expect(store.statusLabel('running')).toBe('执行中')
  })

  /**
   * **`queued` 与 `success` 的中文名也要测到。**
   *
   * 早先只测了 `failed` 与 `running` 两个状态，
   * 「排队中」与「成功」这两个中文名没人盯着——
   * 映射表里写错了也没人知道。
   */
  it('排队中与成功也翻成中文', () => {
    const store = useTaskStore()

    expect(store.statusLabel('queued')).toBe('排队中')
    expect(store.statusLabel('success')).toBe('成功')
  })

  it('没见过的机器名原样返回而不是空串', () => {
    const store = useTaskStore()

    expect(store.jobLabel('some_new_job')).toBe('some_new_job')
    expect(store.statusLabel('weird_status')).toBe('weird_status')
  })

  it('拉失败时保留旧列表', async () => {
    api.listTaskRuns.mockResolvedValue([aTask()])
    const store = useTaskStore()
    await store.loadTasks()

    api.listTaskRuns.mockRejectedValue(new Error('boom'))
    await store.loadTasks()

    expect(store.tasks).toHaveLength(1)
    expect(store.loading).toBe(false)
  })

  /**
   * **读失败要单独记一笔**：`failed` 为真。
   *
   * **「不知道」不等于「没有」**：界面靠它说「读取失败」，
   * 而不是「还没有任务记录」。
   */
  it('读失败时记下 failed', async () => {
    api.listTaskRuns.mockRejectedValue(new Error('boom'))
    const store = useTaskStore()

    await store.loadTasks()

    expect(store.failed).toBe(true)
  })

  /**
   * **读回来了就把 `failed` 清掉**：上一次失败不代表现在还失败。
   */
  it('读成功之后 failed 清掉', async () => {
    api.listTaskRuns.mockRejectedValue(new Error('boom'))
    const store = useTaskStore()
    await store.loadTasks()
    expect(store.failed).toBe(true)

    api.listTaskRuns.mockResolvedValue([aTask()])
    await store.loadTasks()

    expect(store.failed).toBe(false)
    expect(store.tasks).toHaveLength(1)
  })

  /**
   * **请求时带上 100 条的上限**。
   *
   * `TASK_LIMIT` 是**请求参数**（传给后端当 limit 用），
   * 不是「只留 100 条」——库里有多少条就显示多少条。
   * 改这个数字要有测试变红。
   */
  it('请求时带上 100 条的上限', async () => {
    api.listTaskRuns.mockResolvedValue([])
    const store = useTaskStore()

    await store.loadTasks()

    expect(api.listTaskRuns).toHaveBeenCalledWith(100)
  })

  /**
   * **在途保护**：后发起的请求先回来时，**先发起的那个不许写列表**。
   *
   * 做法与 `src/stores/material.ts` 的 `materialsSeq` 一样：
   * 只有最后一次请求能写列表、才能收掉 `loading`。
   */
  it('只有最后一次请求能写列表', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    api.listTaskRuns.mockReset()
    api.listTaskRuns
      .mockImplementationOnce(() => new Promise((r) => { resolveFirst = r }))
      .mockImplementationOnce(() => Promise.resolve([aTask({ id: 2 })]))
    const store = useTaskStore()

    const first = store.loadTasks()
    await flush()
    const second = store.loadTasks()
    await second

    // 第二次先回来：列表是它的。
    expect(store.tasks.map((t) => t.id)).toEqual([2])

    // 第一次后回来：它是过期的，不许覆盖。
    resolveFirst([aTask({ id: 1 })])
    await first

    expect(store.tasks.map((t) => t.id)).toEqual([2])
    expect(store.loading).toBe(false)
  })

  /**
   * **在途保护的另一个方向**：过期的请求**不许收掉 `loading`**。
   *
   * 上一条测的是「过期请求不许写列表」；
   * 这里测的是另一半：**过期的那次先回来、新的那次还在飞**——
   * `loading` 必须仍然是 `true`（界面还在转圈）。
   * 把 `finally` 里的 `if (seq === tasksSeq)` 去掉，这条测试会红：
   * 转圈会在新请求还在飞的时候消失，空状态文案就从
   * 「正在读取任务记录…」跳回「还没有任务记录」。
   */
  it('过期的请求先回来时 loading 仍然是 true', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    let resolveSecond: (v: unknown) => void = () => {}
    api.listTaskRuns.mockReset()
    api.listTaskRuns
      .mockImplementationOnce(() => new Promise((r) => { resolveFirst = r }))
      .mockImplementationOnce(() => new Promise((r) => { resolveSecond = r }))
    const store = useTaskStore()

    const first = store.loadTasks()
    await flush()
    const second = store.loadTasks()
    await flush()

    // **过期的那次先回来**，新的那次还在飞。
    resolveFirst([aTask({ id: 1 })])
    await first

    expect(store.loading, '新的请求还在飞，转圈不能消失').toBe(true)

    resolveSecond([aTask({ id: 2 })])
    await second

    expect(store.loading, '都回来了才收掉').toBe(false)
    expect(store.tasks.map((t) => t.id)).toEqual([2])
  })
})
```

- [ ] **Step 2: 运行测试确认失败**

```bash
pnpm test -- src/stores/__tests__/task.test.ts
```

Expected: FAIL（`src/stores/task.ts` 不存在）。

- [ ] **Step 3: 写实现**

创建 `src/stores/task.ts`：

```ts
import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { listTaskRuns } from '../api/material'
import { withToast } from '../api/client'
import type { TaskRun } from '../types/models'

/**
 * 任务列表的**拉取上限**：后端一次最多给这么多条。
 *
 * **不是「只留 100 条」**：它是一个**请求参数**（传给后端当 limit 用），
 * 界面上有多少条取决于库里有多少条——库里只有 7 条就只显示 7 条。
 */
const TASK_LIMIT = 100

/**
 * 任务类型的中文名。
 *
 * **后端存的是机器名**（`collect_materials` / `generate_article`），
 * 界面上要给人看——这里做一次映射。
 */
export const JOB_LABELS: Record<string, string> = {
  collect_materials: '采集素材',
  generate_article: '生成文章',
}

/** 任务状态的中文名。 */
export const STATUS_LABELS: Record<string, string> = {
  queued: '排队中',
  running: '执行中',
  success: '成功',
  failed: '失败',
}

export const useTaskStore = defineStore('task', () => {
  /** 任务记录。 */
  const tasks = ref<TaskRun[]>([])
  /** 正在拉列表。 */
  const loading = ref(false)
  /**
   * **上一次读取失败**。
   *
   * **「不知道」不等于「没有」**：读失败时列表可能一条都没读到，
   * 界面若还说「还没有任务记录」，就是在断言「从来没有过任务记录」。
   * 分法照 `src/pages/Settings.vue` 的 `failed`（本仓库的先例）。
   */
  const failed = ref(false)
  /** 只看失败的任务。 */
  const onlyFailed = ref(false)

  /**
   * **在途请求的序号**。
   *
   * 用途与 `src/stores/material.ts` 的 `materialsSeq` 一样：
   * 只有最后一次请求能写列表、才能收掉 `loading`。
   */
  let tasksSeq = 0

  /** 界面上要显示的任务。 */
  const visibleTasks = computed(() =>
    onlyFailed.value ? tasks.value.filter((t) => t.status === 'failed') : tasks.value,
  )

  /**
   * 拉任务列表。
   *
   * **拉失败时保留旧列表**：清空的话，用户会以为「任务都没了」，
   * 而真相只是这一次刷新失败。
   *
   * **失败要单独记一笔**：读失败时列表可能一条都没读到，
   * 界面得能说「读取失败」而不是「还没有任务记录」。
   *
   * **在途保护**：只有最后一次请求能写列表、才能收掉 `loading`——
   * 与 `src/stores/material.ts` 的 `materialsSeq` 同一做法。
   */
  async function loadTasks(): Promise<void> {
    const seq = ++tasksSeq
    loading.value = true
    try {
      const list = await withToast(listTaskRuns(TASK_LIMIT), '读取任务记录')
      if (seq !== tasksSeq) return
      if (list) {
        tasks.value = list
        failed.value = false
      } else {
        failed.value = true
      }
    } finally {
      // 只有最后一次请求结束时才把 `loading` 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === tasksSeq) loading.value = false
    }
  }

  /** 任务类型的中文名。 */
  function jobLabel(job: string): string {
    return JOB_LABELS[job] ?? job
  }

  /** 任务状态的中文名。 */
  function statusLabel(status: string): string {
    return STATUS_LABELS[status] ?? status
  }

  return {
    tasks,
    loading,
    failed,
    onlyFailed,
    visibleTasks,
    loadTasks,
    jobLabel,
    statusLabel,
  }
})
```

- [ ] **Step 4: 运行测试确认通过**

```bash
pnpm test -- src/stores/__tests__/task.test.ts
```

Expected: PASS（5 条）。

- [ ] **Step 5: 写任务中心页面**

创建 `src/pages/Tasks.vue`：

```vue
<script setup lang="ts">
import { computed, onMounted } from 'vue'
import { NButton, NCard, NEmpty, NSpace, NSwitch, NTag, NText } from 'naive-ui'
import { useTaskStore } from '../stores/task'

const tasks = useTaskStore()

/** 状态标签的颜色。 */
function statusTagType(status: string): 'default' | 'info' | 'success' | 'error' {
  if (status === 'success') return 'success'
  if (status === 'failed') return 'error'
  if (status === 'running') return 'info'
  return 'default'
}

/**
 * 空状态的文案。
 *
 * **原来只有一句「还没有任务记录」**，在三种**可达**的状态下是错的：
 * - **正在加载**：第一次打开页面时列表还没到，界面说「还没有任务记录」——其实有；
 * - **读取失败**：`withToast` 失败时返回 `null`，列表可能一条都没读到——
 *   这时说「还没有任务记录」是在断言「从来没有过任务记录」；
 *   **「不知道」不等于「没有」**（与 `src/pages/Settings.vue` 的 `failed` 同一道理）；
 * - **「只看失败」打开着、但一条失败都没有**：界面说「还没有任务记录」——
 *   其实有一堆成功的。
 *
 * **「读取失败」排在「只看失败」前面**：读失败时可能压根没读到任何一条，
 * 这时说「没有失败的任务」是在断言「确实没有失败的任务」。
 *
 * 做法照 `src/pages/Materials.vue` 的 `emptyDescription`（本仓库的先例）。
 */
const emptyDescription = computed(() => {
  if (tasks.loading) return '正在读取任务记录…'
  if (tasks.failed) return '读取失败，请点「刷新」重试'
  if (tasks.onlyFailed) return '没有失败的任务'
  return '还没有任务记录'
})

onMounted(() => {
  void tasks.loadTasks()
})
</script>

<template>
  <n-card title="任务中心" :bordered="false">
    <template #header-extra>
      <n-space align="center">
        <n-switch v-model:value="tasks.onlyFailed" size="small">
          <template #checked>只看失败</template>
          <template #unchecked>全部</template>
        </n-switch>
        <n-button size="small" :loading="tasks.loading" @click="tasks.loadTasks()">刷新</n-button>
      </n-space>
    </template>

    <n-space vertical size="small">
      <n-card
        v-for="t in tasks.visibleTasks"
        :key="t.id"
        size="small"
        :title="`#${t.id} ${tasks.jobLabel(t.job)}`"
      >
        <template #header-extra>
          <n-tag :type="statusTagType(t.status)" size="small">
            {{ tasks.statusLabel(t.status) }}
          </n-tag>
        </template>
        <n-space vertical size="small">
          <n-text v-if="t.message" style="white-space: pre-wrap">{{ t.message }}</n-text>
          <n-text v-else depth="3">没有说明</n-text>
          <n-text depth="3" style="font-size: 12px">
            开始 {{ t.startedAt ?? '—' }}　结束 {{ t.endedAt ?? '—' }}
          </n-text>
        </n-space>
      </n-card>
    </n-space>
    <!--
      **空状态放在 `n-space` 外面**：让它独占一整行。

      **顺带把 `n-space` 的重复 key 说清楚**：naive-ui 的 `n-space` 给**每一个**
      子元素都包一层 `<div key="1">`——所有壳子的 key 都一样。
      Vue 的重复键检查**只在「keyed diff」那条分支上跑**：
      头尾两次同步把子元素配平了，剩下的就直接挂载，**不查**重复键；
      只有剩下**两个以上**壳子落进那条分支，才会报
      「Duplicate keys found during update」。
      **条件渲染（`v-if`）的子元素是元凶**：它变成 Comment，
      会把头尾同步打断，让中间的壳子落进那条分支。
      本页的 `n-space` 里条件渲染的子元素**最多只有一个** → 不会报。
    -->
    <n-empty v-if="tasks.visibleTasks.length === 0" :description="emptyDescription" />
  </n-card>
</template>
```

- [ ] **Step 6: 加路由**

`src/router/index.ts` 里，在 `{ path: '/studio', ... }` 那一行**下面**插入：

```ts
    { path: '/tasks', name: 'tasks', component: () => import('../pages/Tasks.vue'), meta: { title: '任务中心' } },
```

- [ ] **Step 7: 加导航**

`src/layouts/AppShell.vue` 里，把 `menuOptions` 改成：

```ts
const menuOptions: MenuOption[] = [
  { label: '人设配置', key: '/ip' },
  { label: '素材库', key: '/materials' },
  { label: '创作台', key: '/studio' },
  { label: '任务中心', key: '/tasks' },
  { label: '发布管理', key: '/publish' },
  { label: '数据看板', key: '/dashboard' },
  { label: '设置', key: '/settings' },
]
```

- [ ] **Step 8: 类型检查与构建**

```bash
pnpm exec vue-tsc --noEmit
pnpm build
```

Expected: 都成功。

- [ ] **Step 9: 提交**

```bash
git add src/stores/task.ts src/stores/__tests__/task.test.ts src/pages/Tasks.vue src/router/index.ts src/layouts/AppShell.vue
git commit -m "feat(web): 任务中心——任务记录列表与失败筛选"
```

---

## Task 16：回退严格冒号口径（进度文案不再嵌错误文案）

**Files:**
- Modify: `src-tauri/src/commands/material.rs`
- Modify: `src-tauri/src/domain/collector.rs`
- Modify: `src/types/models.ts`

> **Task 6 的那张「保留」表里提到 `to_progress_punctuation`**——它在本任务里被删掉。
> 那是计划演进，不是矛盾：Task 6 负责搬家，Task 16 负责口径。

- [ ] **Step 1: 换掉四个文案函数**

`src-tauri/src/commands/material.rs` 里，把 `fn summarize` 及其后面的
`fn summarize_progress` / `fn to_progress_punctuation` / `fn summarize_with`
**整段**（从 `/// 把采集报告压成一句话（**任务行**文案）。` 那行注释开始，
到 `summarize_with` 函数的收尾 `}` 为止）替换成：

```rust
/// 汇总文案的**计数骨架**。任务行与进度行共用这一段。
///
/// **计数部分（几个源、几条、跳过几个、超限几条、出错几个源）
/// 两种口径完全一致**——用户看到的数字不该因为文案落在哪一行而变。
///
/// **错误详情不在这一层**：任务行要、进度行不要，各由各自那层决定。
///
/// **「出错」的口径**：命令层与采集器的收尾文案**必须同源同口径**——
/// 采集器数的是「出错的**源**」（`report.failed_sources`），
/// 这里也用同一个数；剩下的才算系统级问题（读源列表失败、撞总时长上限）。
/// 两边口径不一致的话，用户会在同一次会话里先看到「有 2 个源出错」、
/// 紧接着看到「3 个源出错」两个对不上的数字。
///
/// **被上限砍掉的条数也要报**：否则用户看到「抓到 300 条，新增 50 条」，
/// 会以为另外 250 条丢了。条数取 `report.truncated`（真的被砍掉的），
/// **不能**用 `fetched - inserted`——那会把「已存在而被更新」的条目也算成被砍掉的。
fn summarize_counts(report: &CollectReport) -> String {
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
        if report.failed_sources > 0 {
            s.push_str(&format!("，{} 个源出错", report.failed_sources));
        }
        let system_errors = report.errors.len() as i64 - report.failed_sources;
        if system_errors > 0 {
            s.push_str(&format!("，另有 {system_errors} 处系统级问题"));
        }
    }
    s
}

/// 把采集报告压成一句话（**任务行**文案）。
///
/// **口径**：**错误文案**——分句冒号是**半角**「: 」。
/// 任务行记的是「哪里失败了、为什么」，与后端所有错误文案同一口径。
///
/// **计数部分在 `summarize_counts` 里**：任务行与进度行共用那一份，
/// 数字不会因为文案落在哪一行而变。
///
/// **错误详情在这里拼**：前 3 条逐条列出，其余用「其余 N 条错误未列出」概括。
/// **原样保留错误原文**——半角冒号不动、URL 里的冒号也不动。
fn summarize_task(report: &CollectReport) -> String {
    let mut s = summarize_counts(report);
    for msg in report.errors.iter().take(3) {
        s.push_str(&format!("；{}", msg));
    }
    if report.errors.len() > 3 {
        s.push_str(&format!("；其余 {} 条错误未列出", report.errors.len() - 3));
    }
    s
}

/// 把采集报告压成一句话（**进度文案**）。
///
/// **不嵌错误详情**：S3 起任务中心落地，**任务行**才是诊断入口
/// （那里有完整的错误原文、半角冒号）。进度行只回答「这一轮干完了没有」。
///
/// **为什么要回退**：S2 里终态进度是用户**唯一的**诊断入口，
/// 所以那时进度行也带着错误详情——**那一行的分句冒号当时已经被换成全角**
/// （S2 用 `to_progress_punctuation` 做这件事，Task 16 里那个函数已被删掉），
/// 所以它**本身并不混排**。
/// 真正难看的是**一屏里两种冒号并存**：采集器发的中间进度
/// （「正在采集：源A」）是全角，最后那条终态进度却是半角——
/// 用户看到的是「前面全角、最后一条半角」。
/// 任务中心落地之后，**进度行不必再背第二份错误详情**，
/// 那个「把半角冒号转成全角」的转写也**整个不需要了**——
/// 终态进度从此只有计数，**一个分句冒号都没有**。
///
/// **出错的源数仍然报**：「N 个源出错」是**计数**不是错误详情，
/// 进度行留着它，用户才知道「这一轮有问题，去任务中心看」。
///
/// **它现在就是 `summarize_counts` 的别名**——回退之后两条通道的**计数骨架**
/// 完全一样，差别只在**错误详情**那一层（任务行要、进度行不要）。
/// 留着这个函数是因为它是「进度行」这条通道的语义锚点：
/// 以后口径再分岔时，改这里就行。
fn summarize_progress(report: &CollectReport) -> String {
    summarize_counts(report)
}
```

- [ ] **Step 2: 改 `finish_collect_job_with` 的两处调用与注释**

`src-tauri/src/commands/material.rs` 里，把

```rust
    // **任务行文案**：错误语境 → 错误文案的标点口径（分句冒号**半角**）。
    let message = summarize(report);
    // **进度文案**：进度语境 → 进度文案的标点口径（分句冒号**全角**）。
    //
    // **两种口径故意不同**：任务行记的是「哪里失败了、为什么」（错误文案），
    // 进度行说的是「这一轮干完了没有」（进度文案）——语境不同，标点口径就不同。
    // 采集器自己发的每一条进度（「正在采集：源A」）都是全角，
    // 终态进度**必须**跟它们同口径，否则用户看到的是「前面全角、最后一条半角」。
    let progress_message = summarize_progress(report);
```

换成

```rust
    // **任务行文案**：错误语境 → **错误文案**口径（分句冒号**半角**），
    // **带完整的错误详情**——它是诊断入口。
    let message = summarize_task(report);
    // **进度文案**：进度语境 → **进度文案**口径，**不嵌错误详情**。
    //
    // **两种口径故意不同**：任务行记的是「哪里失败了、为什么」（错误文案），
    // 进度行说的是「这一轮干完了没有」（进度文案）。
    // 诊断入口是**任务行**（任务中心渲染它），所以进度行不必也不该
    // 再背一份错误详情——带着它就会出现「前面全角、最后一条半角」的混排。
    let progress_message = summarize_progress(report);
```

再把写库失败那段的注释

```rust
            // **原因写进任务行**：任务行是**错误文案**（半角冒号），
            // 原因本身也是错误文案（半角冒号）——同一条里口径一致。
            // 进度文案那边**不嵌**原因：进度文案该用全角冒号，
            // 两者混在一条消息里会看到一半一半的冒号。
```

换成

```rust
            // **原因写进任务行**：任务行是**错误文案**（半角冒号），
            // 原因本身也是错误文案（半角冒号）——同一条里口径一致。
            // 进度文案那边**不嵌**原因：进度文案**不嵌**错误文案，
            // 两者混在一条消息里会看到一半一半的冒号。
```

再把

```rust
            // 至少要让用户从文案里知道「结果没记上」，不能还报喜。
            // **不把 `{msg}` 拼进来**：它是**错误文案**（半角冒号），
            // 拼进**进度文案**（全角冒号）会让同一条消息里两种冒号混用。
```

换成

```rust
            // 至少要让用户从文案里知道「结果没记上」，不能还报喜。
            // **不把 `{msg}` 拼进来**：它是**错误文案**（半角冒号），
            // 进度文案**不嵌**错误文案——拼进来会让同一条消息里两种冒号混用。
```

- [ ] **Step 3: 改文件头的注释**

`src-tauri/src/commands/material.rs` 里，把

```rust
// （`summarize` 与 `summarize_progress`），
```

换成

```rust
// （`summarize_task` 与 `summarize_progress`），
```

- [ ] **Step 4: 改测试里的调用名**

`src-tauri/src/commands/material.rs` 的测试模块里，把这九处

```rust
let s = summarize(&r);
let s0 = summarize(&r0);
```

里的 `summarize(` 全改成 `summarize_task(`。

（`summarize_reports_the_four_counters`、
`summarize_mentions_skipped_only_when_there_are_skipped_sources`、
`summarize_mentions_truncated_only_when_entries_were_cut`、
`summarize_counts_failed_sources_and_system_errors_separately`、
`summarize_lists_first_three_errors_and_counts_the_rest`、
`summarize_does_not_add_a_tail_note_for_exactly_three_errors`、
`summarize_stays_quiet_when_there_are_no_errors` 这七条测试。）

**这些测试断言的仍然是任务行的行为**，所以换成 `summarize_task` 之后
**一条断言都不用改**。

- [ ] **Step 5: 改写两条口径测试**

`src-tauri/src/commands/material.rs` 里，把整条测试
`the_task_row_keeps_half_width_colons_and_the_progress_text_does_not`
（连它的文档注释）替换成：

```rust
    /// **任务行留详情，进度行不留**——S3 起的严格口径。
    ///
    /// **为什么要回退**：S2 里终态进度是用户**唯一的**诊断入口，
    /// 所以那时进度行也带着错误详情——**那一行的分句冒号当时已经被换成全角**，
    /// 所以它**本身并不混排**。S3 任务中心落地后，**任务行**才是诊断入口，
    /// 进度行就只回答「这一轮干完了没有」。
    ///
    /// **回退之后得到什么**：
    /// - 任务行：完整的错误原文，半角冒号（**错误文案**口径）；
    /// - 进度行：只有计数，**一个字错误详情都没有**。
    ///
    /// 这条测试钉的就是这个分工：两边各写各的，不许互相渗。
    #[test]
    fn the_task_row_keeps_the_error_details_and_the_progress_text_does_not() {
        let mut r = report();
        r.failed_sources = 1;
        r.errors = vec!["源A: 采集源返回状态码 404: https://example.com/feed.xml".to_string()];

        // 任务行：错误详情原文保留，分句冒号半角。
        let task_text = summarize_task(&r);
        assert!(
            task_text.contains("源A: 采集源返回状态码 404"),
            "任务行应保留错误详情原文，实际: {task_text}"
        );
        assert!(
            task_text.contains("https://example.com/feed.xml"),
            "任务行应保留 URL 原文，实际: {task_text}"
        );
        assert!(
            task_text.contains("1 个源出错"),
            "应报出出错的源数，实际: {task_text}"
        );

        // 进度行：只有计数，**不许出现错误详情**。
        let progress_text = summarize_progress(&r);
        assert!(
            !progress_text.contains("源A"),
            "进度文案不嵌错误详情，实际: {progress_text}"
        );
        assert!(
            !progress_text.contains("404"),
            "进度文案不嵌错误详情，实际: {progress_text}"
        );
        assert!(
            !progress_text.contains(": "),
            "进度文案里不该有半角冒号，实际: {progress_text}"
        );
        assert!(
            progress_text.contains("1 个源出错"),
            "出错源数是计数不是错误详情，进度行要留着，实际: {progress_text}"
        );
    }
```

再把整条测试 `the_terminal_progress_message_uses_progress_punctuation`
（连它的文档注释）替换成：

```rust
    /// **终态进度文案**（用户屏幕上最后那一行）**不许嵌错误详情**。
    ///
    /// S2 时这一行带着错误详情，**那一行的分句冒号当时已经被换成全角**
    /// （S2 用 `to_progress_punctuation` 做这件事，Task 16 里那个函数已被删掉），
    /// 所以它**本身并不混排**——难看的是**一屏里两种冒号并存**：
    /// 中间那些进度（「正在采集：源A」）是全角，最后这条却是半角。
    ///
    /// S3 任务中心落地后，**任务行**才是诊断入口，
    /// 所以终态进度退回成纯进度文案：只有计数，没有错误详情。
    ///
    /// 这里钉的是**整条**终态进度文案：不含半角「: 」，
    /// 也不含错误详情里的关键字。
    #[tokio::test]
    async fn the_terminal_progress_message_does_not_embed_the_error_details() {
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
            "终态进度文案里不该有半角冒号，实际: {msg}"
        );
        assert!(
            !msg.contains("源A") && !msg.contains("404"),
            "终态进度文案不嵌错误详情（详情在任务行里），实际: {msg}"
        );
        assert!(msg.contains("1 个源出错"), "应报出出错源数，实际: {msg}");

        // **任务行是诊断入口**：错误详情原文与半角冒号都在那里。
        let row = task_row(&pool, t.id);
        assert_eq!(row.status, task_run::STATUS_FAILED, "有错误应记失败");
        let row_msg = row.message.as_deref().expect("失败任务应有说明");
        assert!(
            row_msg.contains("源A: 采集源返回状态码 404: https://example.com/feed.xml"),
            "任务行应保留错误详情原文，实际: {row_msg}"
        );
    }
```

- [ ] **Step 6: 改剩下两条测试的注释**

`src-tauri/src/commands/material.rs` 里，
`finish_collect_job_reports_a_failed_write_in_chinese` 的那段注释

```rust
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
```

换成

```rust
        // **进度文案的后缀里不许嵌错误详情**——
        // 错误文案用半角冒号、进度文案不嵌错误文案，
        // 两者混在同一条消息里会看到一半一半的冒号。
        //
        // **现在可以钉整条消息了**：终态进度文案走的是**进度口径**的渲染
        // （`summarize_progress`），它**只有计数、没有错误详情**，
        // 所以整条消息里**不该再有半角「: 」**。
        //
        // 这条报告**没有错误**，所以整条消息里连一个分句冒号都没有——
        // 真正带错误详情的那条由
        // `the_terminal_progress_message_does_not_embed_the_error_details` 钉。
```

再把 `the_terminal_progress_message_has_no_stray_separator_without_errors`
的文档注释

```rust
    /// **没有错误时，终态进度文案里不该有多余的分号。**
    ///
    /// 错误详情是用「；」串进汇总的——一条错误都没有时，
    /// 那个「；」不该出现（否则末尾挂着一个孤零零的分号）。
```

换成

```rust
    /// **终态进度文案里一个分号都不该有。**
    ///
    /// 错误详情是用「；」串进**任务行**的；进度行只有计数，
    /// 计数之间用的是「，」。于是进度行里一个「；」都不该有——
    /// 有的话就是错误详情漏进来了。
```

- [ ] **Step 7: 改 `domain/collector.rs` 的一句注释**

`src-tauri/src/domain/collector.rs` 里，把

```rust
                // 它会被 `summarize` 串成一整句给用户看。原始信息只进日志。
```

换成

```rust
                // 它会被 `summarize_task` 串成一整句给用户看。原始信息只进日志。
```

- [ ] **Step 8: 改前端类型里的过期函数名**

`summarize` 改名成 `summarize_task` 之后，前端类型里指着旧名字的注释就指空了。

`src/types/models.ts` 里，把

```ts
 * `task_run.message`（`commands::material::summarize`），
```

换成

```ts
 * `task_run.message`（`commands::material::summarize_task`），
```

- [ ] **Step 9: 跑测试**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
```

Expected: 全绿。**特别确认**这三条还在（名字变了）：

- `the_task_row_keeps_the_error_details_and_the_progress_text_does_not`
- `the_terminal_progress_message_does_not_embed_the_error_details`
- `the_terminal_progress_message_has_no_stray_separator_without_errors`

- [ ] **Step 10: 提交**

```bash
git add src-tauri/src/commands/material.rs src-tauri/src/domain/collector.rs src/types/models.ts
git commit -m "fix(domain): 回退严格口径——终态进度不再嵌错误文案，详情只留在任务行"
```

- [ ] **Step 11: 变异测试——把回退撤掉，测试必须红**

**先提交再变异**：`git checkout --` 会把整个文件的改动全还原掉，
不先提交的话前面 10 步的工作会一起丢。

把 `summarize_progress` 改回带错误详情：

```rust
fn summarize_progress(report: &CollectReport) -> String {
    summarize_task(report)
}
```

再跑：

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1 commands::material
```

Expected: FAIL——`the_task_row_keeps_the_error_details_and_the_progress_text_does_not`
与 `the_terminal_progress_message_does_not_embed_the_error_details` 两条都红。

**然后还原**：

```bash
git checkout -- src-tauri/src/commands/material.rs
```

再跑一次 `cargo test --manifest-path src-tauri/Cargo.toml -j 1` 确认回到全绿。

---

## Task 17：处置两条推迟项（塌缩显式计数 + 修 n-space 重复键）

**Files:**
- Modify: `src-tauri/src/models.rs`
- Modify: `src-tauri/src/domain/collector.rs`
- Modify: `src-tauri/src/commands/material.rs`
- Modify: `src/types/models.ts`
- Modify: `src/pages/Materials.vue`

### 17.1 指纹塌缩——显式计数，不改指纹公式

- [ ] **Step 1: 写失败测试**

`src-tauri/src/domain/collector.rs` 的测试模块里追加：

```rust
    /// 「既无标题又无链接」的条目会**塌缩成一行**。
    ///
    /// 指纹是 `sha256(source_id || SEP || url || SEP || title)`，
    /// 这类条目的指纹完全相同，于是 upsert 把它们**互相覆盖**——
    /// 同一个源里有几条就只剩一条，其余**静默**消失。
    ///
    /// **不改指纹公式**（改了会让所有现存素材的指纹全变，
    /// 下次采集把每一行都重插一遍），改为**显式计数**：至少不静默。
    #[test]
    fn collapsed_entries_are_counted() {
        let entries = [
            FeedEntry {
                title: "有标题".to_string(),
                url: Some("https://example.com/a".to_string()),
                summary: None,
                content: None,
                published_at: None,
            },
            FeedEntry {
                title: NO_TITLE.to_string(),
                url: None,
                summary: None,
                content: None,
                published_at: None,
            },
            FeedEntry {
                title: NO_TITLE.to_string(),
                url: None,
                summary: None,
                content: None,
                published_at: None,
            },
        ];
        assert_eq!(
            collapsed_count(&entries),
            2,
            "两条既无标题又无链接的条目应被计数"
        );
    }

    /// **有链接的条目不算塌缩**——指纹里有 url，不会撞。
    #[test]
    fn entries_with_a_link_are_not_counted_as_collapsed() {
        let entries = [FeedEntry {
            title: NO_TITLE.to_string(),
            url: Some("https://example.com/a".to_string()),
            summary: None,
            content: None,
            published_at: None,
        }];
        assert_eq!(collapsed_count(&entries), 0, "有链接的条目不该被算成塌缩");
    }
```

- [ ] **Step 2: 运行测试确认失败**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1 domain::collector
```

Expected: FAIL（`collapsed_count` 与 `NO_TITLE` 不存在）。

- [ ] **Step 3: `models.rs` 加 `collapsed` 字段**

> **注意**：这一字段在 **Task 1** 里已经加好了（位置就是下面说的
> `truncated` 下面、`failed_sources` 上面），只是当时**恒为 0**（占位）。
> 本步要做的是**把它的注释换成下面这段更完整的**，**不要重复插入字段**——
> 插两次会编译不过。

`src-tauri/src/models.rs` 里，把 `CollectReport` 的 `collapsed` 字段的注释换成：

```rust
    /// **被合并成一条的条目数**。
    ///
    /// 「既无标题又无链接」的条目指纹完全相同
    /// （`sha256(source_id || SEP || url || SEP || title)`），
    /// 于是 `ON CONFLICT(ip_id, fingerprint) DO UPDATE` 把它们**互相覆盖**——
    /// 同一个源里有几条就只剩一条，其余静默消失。
    ///
    /// **不改指纹公式**（改了会让所有现存素材的指纹全变，
    /// 下次采集把每一行都重插一遍），改为**显式计数**：至少不静默。
    pub collapsed: i64,
```

- [ ] **Step 4: `collector.rs` 统计塌缩条数**

`src-tauri/src/domain/collector.rs` 里：

第一，把 `parse_feed` 里的兜底标题

```rust
            .unwrap_or_else(|| "(无标题)".to_string());
```

改成

```rust
            .unwrap_or_else(|| NO_TITLE.to_string());
```

第二，在 `FeedEntry` 结构体定义的**上面**插入常量：

```rust
/// 标题缺失时的兜底文案。
///
/// **它同时是「这条本来就没有标题」的标记**——
/// `collapsed_count` 靠它把「解析器补的标题」与「真标题」分开。
const NO_TITLE: &str = "(无标题)";
```

第三，在 `fn truncated_count` **上面**插入：

```rust
/// 数一数这个源里有几条「既无标题又无链接」的条目。
///
/// **它们会塌缩成一行**：指纹是 `sha256(source_id || SEP || url || SEP || title)`，
/// 既无标题又无链接的条目指纹完全相同，于是
/// `ON CONFLICT(ip_id, fingerprint) DO UPDATE` 把它们**互相覆盖**——
/// 同一个源里有几条就只剩一条，其余静默消失。
///
/// **不改指纹公式**（改了会让所有现存素材的指纹全变，
/// 下次采集把每一行都重插一遍），改为**显式计数**：至少不静默。
///
/// **标题是解析器兜底出来的也算**：那是「本来就没有标题」的痕迹。
fn collapsed_count(entries: &[FeedEntry]) -> usize {
    entries
        .iter()
        .filter(|e| {
            let no_url = e.url.as_deref().map(str::trim).unwrap_or("").is_empty();
            let no_title = e.title.trim().is_empty() || e.title.trim() == NO_TITLE;
            no_url && no_title
        })
        .count()
}
```

第四，在采集循环里，把

```rust
                let materials = build_materials(ip_id, &source, &entries, now);
                // 单源条数上限砍掉的部分必须**报出来**：
                // 否则报告会写「抓到 300 条，新增 50 条」，用户以为丢了 250 条。
                report.truncated += truncated_count(entries.len(), materials.len());
```

改成

```rust
                let materials = build_materials(ip_id, &source, &entries, now);
                // 单源条数上限砍掉的部分必须**报出来**：
                // 否则报告会写「抓到 300 条，新增 50 条」，用户以为丢了 250 条。
                report.truncated += truncated_count(entries.len(), materials.len());
                // **塌缩的条目也要报出来**：它们会互相覆盖、只剩一条，
                // 不报的话就是**静默丢数据**。
                //
                // **只数真正处理过的那一段**：`build_materials` 只取前
                // `MAX_ENTRIES_PER_SOURCE` 条，被上限砍掉的那些**根本没入库**，
                // 也就谈不上「合并」——数进去就是说了句假话。
                let taken = entries.len().min(MAX_ENTRIES_PER_SOURCE);
                report.collapsed += collapsed_count(&entries[..taken]) as i64;
```

- [ ] **Step 5: 汇总文案里报出塌缩条数**

`src-tauri/src/commands/material.rs` 里，在 `summarize_counts` 的
`if report.truncated > 0 { … }` 那一段**下面**插入：

```rust
    if report.collapsed > 0 {
        s.push_str(&format!(
            "，{} 条条目既无标题又无链接，已合并",
            report.collapsed
        ));
    }
```

**这一句放在计数骨架里**，于是任务行与进度行都会报它——
它是**计数**，不是错误详情。

- [ ] **Step 6: 给汇总文案补一条测试**

`src-tauri/src/commands/material.rs` 的测试模块里追加：

```rust
    /// **塌缩的条目数要报出来**——至少不静默。
    ///
    /// 这是**计数**不是错误详情，所以任务行与进度行都报。
    #[test]
    fn summarize_reports_the_collapsed_count() {
        let mut r = report();
        r.collapsed = 2;
        let s = summarize_task(&r);
        assert!(
            s.contains("2 条条目既无标题又无链接"),
            "应报出被合并的条目数，实际: {s}"
        );
        let p = summarize_progress(&r);
        assert!(
            p.contains("2 条条目既无标题又无链接"),
            "进度行也要报出被合并的条目数，实际: {p}"
        );
    }
```

- [ ] **Step 7: 前端镜像加字段**

`src/types/models.ts` 的 `CollectReport` 接口里，在 `truncated` 字段**下面**插入：

```ts
  /**
   * **被合并成一条的条目数**。
   *
   * 「既无标题又无链接」的条目指纹相同，upsert 会把它们互相覆盖——
   * 同一个源里有几条就只剩一条。这是**计数**，会出现在采集的汇总文案里。
   */
  collapsed: number
```

**再把接口上方那段文档注释里的字段个数改掉**：这个接口的文档注释写着
「所以前端**拿不到**这八个字段」——加了 `collapsed` 之后是**九个**，
数字不跟着改，注释就在说假话。

把

```ts
 * 所以前端**拿不到**这八个字段——
```

换成

```ts
 * 所以前端**拿不到**这九个字段——
```

- [ ] **Step 8: 跑测试**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
```

Expected: 全绿。

### 17.2 修 `n-space` 的重复键警告

- [ ] **Step 9: 改 `Materials.vue`——改的是**进度区**那个 `n-space`**

**先说清楚触发条件**（已读源码 + 浏览器实测确认，照抄下面这段，别再照旧版本改）：

Vue 3.5.47 的 `patchKeyedChildren`
（`node_modules/.pnpm/@vue+runtime-core@3.5.47/node_modules/@vue/runtime-core/dist/runtime-core.esm-bundler.js`
第 6722 行起）分三段：**从开头同步** → **从尾同步** → **keyed diff**。
**重复键的检查只写在第三段**（`Duplicate keys found during update:`，
约第 6799 行）。前两段把子元素配平了就直接挂载，**根本不查重复键**。

naive-ui 2.45.3 的 `Space`（`es/space/src/Space.mjs`）给**每一个**子元素
包一层 `<div key="1">`——所有壳子的 key 都一样。
`v-if` 为假时那个位置留下的是 **Comment**（naive-ui 不包它），
Comment 与 div **类型不同** → 头尾同步被打断 → 中间的壳子落进 keyed diff
→ 扫出两个 `key="1"` → 报 `[Vue warn]: Duplicate keys found during update: 1`。

**于是触发条件是**：同一个 `n-space` 里**至少两个**条件渲染（`v-if`）的子元素
（这样才有两个以上的壳子落进 keyed diff 那段）。
**只有一个 `v-if` 时进不去那条分支**：中间只剩一个壳子，扫不出重复。
**`v-for` 的子元素不是元凶**：`v-for` 展开成的是元素不是 Comment，
头尾同步照样配得平。

**全仓唯一会报的地方是 `src/pages/Materials.vue` 的进度区**（`n-space vertical size="medium"`，
里面是进度条、进度文案、素材表格三块）：它有**两个**条件渲染的子元素——
进度条与进度文案都写着 `v-if="mat.progress"`。
采集一开始，`mat.progress` 从 `null` 变成有值 → 两个位置**同时**从 Comment 变成 div
→ 报重复键。

**改成 `v-show`**：子元素**数量恒定**，永远是三个 div → 头尾同步配得平
→ keyed diff 那条分支走不到 → 警告消失。

**`v-if` 换成 `v-show` 不是无脑替换**，有两个后果：
- **元素一直挂在那儿** → `mat.progress` 为 `null` 时也要能渲染 → 绑定要**空值安全**；
- **`v-show` 加在组件上**是给组件的**根元素**加 `display: none`，
  naive-ui 的 `n-progress` / `n-text` 都有根元素 → 生效。

`src/pages/Materials.vue` 里，把

```vue
        <n-progress
          v-if="mat.progress"
          type="line"
          :percentage="mat.progress.pct"
          :status="mat.progress.done ? 'success' : 'default'"
          :processing="!mat.progress.done"
        />
        <n-text v-if="mat.progress" depth="3">{{ progressText }}</n-text>
```

改成

```vue
        <!--
          **用 `v-show` 而不是 `v-if`**：naive-ui 的 `n-space` 给每个子元素
          写死 `key="1"`，而 `v-if` 为假时留下的是一个**注释节点**——
          它会把 Vue 的头尾同步打断，让中间的壳子落进 keyed diff，
          扫出一堆重复的 key，报 `[Vue warn]: Duplicate keys found during update: 1`。
          `v-show` 让子元素**数量恒定**，那条分支就走不到了。

          **这个 `n-space` 里有**两个**条件渲染的子元素**（进度条与进度文案），
          所以这两个必须**一起**改成 `v-show`——只改一个，剩下那个还会断同步。

          **`v-show` 的元素一直挂在那儿**，所以绑定要**空值安全**：
          `mat.progress` 为 `null` 时也得能渲染。
        -->
        <n-progress
          v-show="mat.progress != null"
          type="line"
          :percentage="mat.progress?.pct ?? 0"
          :status="mat.progress?.done ? 'success' : 'default'"
          :processing="mat.progress != null && !mat.progress.done"
        />
        <n-text v-show="mat.progress != null" depth="3">{{ progressText }}</n-text>
```

**不要改采集源那个 `n-space`**：它只有**一个**条件渲染的子元素（空状态），
加上 `v-for` 展开的源列表——`v-for` 展开成的是元素不是 Comment，
头尾同步配得平，**那里从来不会报重复键**。
（旧版本这一节改的就是它，前提是错的。）

- [ ] **Step 10: 类型检查与构建**

```bash
pnpm exec vue-tsc --noEmit
pnpm build
```

Expected: 都成功。

- [ ] **Step 11: Playwright 复现——证明「改之前会报、改之后不报」**

**光说「理论上不报了」不算数**，要证据。
用一个**临时** Vite 工程（放仓库里、复用仓库的 `node_modules`、**验完删掉、不许提交**），
并排放两个 `n-space`，形状照抄 `src/pages/Materials.vue` 的进度区：

- **形状 A（改之前）**：两个子元素都是 `v-if`；
- **形状 B（改之后）**：两个子元素都是 `v-show`。

两个都用按钮切换条件，`main.ts` 里挂 `app.config.warnHandler`
把 Vue 的警告收进 `window.__warnings`。

**必须同时看到两件事**（只看到一件说明不了问题）：

- 切形状 A → `window.__warnings` 里**出现** `Duplicate keys found during update`；
- 切形状 B → `window.__warnings` 里**没有**这条。

（形状 A 是**阳性对照**：它要是不报，就说明这个复现根本没触发，
后面「不报」的结论就是空的。）

**最小工程**（四个文件）：

`index.html`：

```html
<!doctype html>
<html lang="zh-CN">
  <head>
    <meta charset="UTF-8" />
    <title>n-space 重复键复现</title>
  </head>
  <body>
    <div id="app"></div>
    <script type="module" src="/main.ts"></script>
  </body>
</html>
```

`vite.config.ts`：

```ts
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

export default defineConfig({
  plugins: [vue()],
  // 缓存目录**放在仓库外**：本仓库的 `node_modules/.vite` 正被别人用着，
  // 两个 vite 抢同一个缓存目录会互相删对方的产物。
  cacheDir: 'C:/Users/wma19/AppData/Local/Temp/s3spec/.vite-cache',
  server: { port: 5199, strictPort: true },
})
```

`main.ts`：

```ts
import { createApp } from 'vue'
import App from './App.vue'

const app = createApp(App)

/** 把 Vue 的警告收集起来：断言要看的就是它。 */
const warnings: string[] = []
app.config.warnHandler = (msg, _instance, trace) => {
  warnings.push(`${msg}\n${trace ?? ''}`)
  console.warn('[VUE-WARN-HANDLER]', msg, trace ?? '')
}
;(window as unknown as Record<string, unknown>).__warnings = warnings

app.mount('#app')
```

`App.vue`：

```vue
<script setup lang="ts">
import { ref } from 'vue'
import { NButton, NEmpty, NProgress, NSpace, NSpin, NText } from 'naive-ui'

const aOn = ref(false)
const bOn = ref(false)
</script>

<template>
  <div>
    <NSpace vertical size="medium">
      <NProgress v-if="aOn" type="line" :percentage="50" />
      <NText v-if="aOn" depth="3">progress 50%</NText>
      <NSpin :show="false">
        <NEmpty description="empty" />
      </NSpin>
    </NSpace>
  </div>
  <div>
    <NSpace vertical size="medium">
      <NProgress v-show="bOn" type="line" :percentage="50" />
      <NText v-show="bOn" depth="3">progress 50%</NText>
      <NSpin :show="false">
        <NEmpty description="empty" />
      </NSpin>
    </NSpace>
  </div>
  <NButton @click="aOn = !aOn">toggle A</NButton>
  <NButton @click="bOn = !bOn">toggle B</NButton>
</template>
```

起服务器（**在临时目录里**，端口 5199）：

```bash
pnpm exec vite .tmp-nspace-verify --port 5199
```

用 Playwright 打开 `http://localhost:5199/`，点「toggle A」与「toggle B」，
数 `window.__warnings` 的条数。

Expected（控制者已实测过）：

```
[A_two_v_if]   warns_before=0 warns_after=1 dup_lines=1
   >> Duplicate keys found during update:1Make sure keys are unique. at <Space> at <App>
[B_two_v_show] warns_before=1 warns_after=1 dup_lines=1
```

**看两行就够**：形状 A **多出一条**重复键警告（0 → 1），
形状 B **一条都没有**（1 → 1）。

**验完把 `.tmp-nspace-verify/` 删掉**（临时目录，不许提交）。

- [ ] **Step 12: 提交**

```bash
git add src-tauri/src/models.rs src-tauri/src/domain/collector.rs src-tauri/src/commands/material.rs src/types/models.ts src/pages/Materials.vue
git commit -m "fix: 塌缩条目显式计数；修 n-space 的重复键警告"
```

---

## Task 18：端到端测试——生成 → 质检 → 落库 → 保存

**Files:**
- Create: `src-tauri/tests/generate_pipeline.rs`

- [ ] **Step 1: 创建文件**

创建 `src-tauri/tests/generate_pipeline.rs`：

```rust
//! 生成流水线的端到端测试：生成 → 质检 → 落库 → 保存。
//!
//! 这一份文件钉的是**整条链路连起来对不对**：
//! 模型的输出被拆成标题与正文 → 质检 → 落库 → 界面保存 → 落库更新。
//!
//! **为什么不用真的模型**：生成要发 HTTP 请求，慢且不稳。
//! 这里驱动的是**模型吐完字之后的那一半**（`domain::generate`）。
//! 发请求那一半由 `infra::llm` 的流式解析测试与前端 API 测试守着。
//!
//! **`generate_article` / `regenerate_section` 不在这里**：
//! 它们带 `tauri::AppHandle` 参数，而 `AppHandle<Wry>` 没有实现
//! `CommandArg<'_, MockRuntime>`——注册进 mock 的 `generate_handler!`
//! 会**编译报错**。命令层能被 mock 测的那部分（列表 / 详情 / 保存 / 取消）
//! 在本文件与 `tests/article_commands.rs` 里。

use ip_desk_lib::commands::article;
use ip_desk_lib::domain::{article as article_store, generate, ip_profile, task_run};
use ip_desk_lib::infra::config::SettingsStore;
use ip_desk_lib::infra::db;
use ip_desk_lib::models::IpProfile;
use ip_desk_lib::state::AppState;
use serde_json::{Value, json};
use std::path::Path;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindowBuilder};

/// 造一个带真实 SQLite 的 mock 应用。
fn mock_app(dir: &Path) -> tauri::App<MockRuntime> {
    let pool = db::open(&dir.join("ip.db")).expect("打开数据库");
    let store = SettingsStore::new(dir.join("settings.json"));
    let app = mock_builder()
        .manage(AppState::new(pool, store))
        .invoke_handler(tauri::generate_handler![
            article::list_articles,
            article::get_article,
            article::save_draft,
            article::cancel_generate,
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

/// 建人设（走 domain 层，不直接写 SQL）。
fn seed_profile(app: &tauri::App<MockRuntime>) -> IpProfile {
    let pool = app.state::<AppState>().db().clone();
    ip_profile::save(
        &pool,
        &IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            catchphrases: Some("一起交流".into()),
            banned_words: Some("最好".into()),
            ..Default::default()
        },
    )
    .expect("建人设")
}

/// 一篇**结构完整、口径干净**的正文：有标题、三个小节、结尾互动段、命中人设口头禅。
///
/// **注意它的字数远低于区间**（约 55 字，区间是 1200-2000），
/// 所以 `words_ok` 是 **false**——本文件**不拿它当「字数达标」的样本**，
/// 字数那一项在下面由 `wordsOk` 断言显式钉住。
fn good_content() -> String {
    "小步快跑，才是稳稳的进步。\n### 一、先想清楚问题\n### 二、再动手实现\n### 三、回头复盘\n欢迎在评论区留言，一起交流、共同成长！\n"
        .to_string()
}

/// **整条链路**：模型输出 → 拆标题正文 → 质检 → 落库 → 界面保存。
///
/// 这是本切片**最核心的一条**：前面每个零件都单测过，
/// 这里证明它们**接在一起**时也对。
#[test]
fn the_pipeline_generates_checks_stores_and_saves() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let profile = seed_profile(&app);
    let pool = app.state::<AppState>().db().clone();
    let c = db::conn(&pool).expect("取连接");

    // 模型输出：「标题 + 空行 + 正文」。
    let raw = format!("幂等设计三问\n\n{}", good_content());
    let (title, content) = generate::split_title_content(&raw);
    assert_eq!(title, "幂等设计三问", "第一行是标题");

    // 质检 + 落库。
    let (stored, report) =
        generate::store_generated(&c, &profile, None, &title, &content, &[]).expect("落库");
    assert_eq!(stored.status, "draft", "生成出来就是草稿");
    assert!(!report.blocked, "这篇不该命中禁用词，实际: {:?}", report.notes);
    assert!(report.structure_ok, "结构应完整，实际: {:?}", report.notes);
    assert_eq!(stored.content_words, report.words, "字数应与质检报告一致");

    // **质检报告落在 `quality_note` 里，是一份 JSON**。
    let note: Value =
        serde_json::from_str(stored.quality_note.as_deref().expect("应有质检报告"))
            .expect("质检报告应是合法 JSON");
    assert_eq!(note["words"], report.words, "报告里的字数应与库里对得上");
    assert_eq!(note["blocked"], false, "报告里应标出「没命中禁用词」");
    assert_eq!(note["structureOk"], true);

    // **`wordsOk` 与 `personaOk` 的值也要钉住**：
    // 这两个字段全仓库**没有别的断言**断过它们的值——
    // 把 `words_ok` 改成恒 `true`、把 `persona_ok` 改成恒 `false`，
    // Rust 与前端**都照样全绿**，而界面上的红绿跟着错。
    //
    // `good_content()` 只有约 55 字，区间是 1200-2000 → **字数不达标**；
    // 它带着人设的口头禅「一起交流」→ **人设口径通过**。
    assert_eq!(note["wordsOk"], false, "55 字低于下限，字数这一项该不通过");
    assert_eq!(note["personaOk"], true, "正文里有口头禅「一起交流」，人设这一项该通过");

    // 界面上的列表能看见它。
    let list = invoke(&app, "list_articles", json!({ "ipId": profile.id }))
        .expect("list_articles 应成功");
    let arr = list.as_array().expect("应返回数组");
    assert_eq!(arr.len(), 1, "刚生成的那篇该在列表里");
    assert_eq!(arr[0]["id"], stored.id, "列表里就该是刚生成的那篇");
    assert_eq!(arr[0]["contentMd"], content, "列表里的正文应是正文");
    assert_eq!(arr[0]["status"], "draft");

    // 保存草稿：改标题与正文。
    let new_body = format!("{}\n补充一句。\n", good_content());
    let saved = invoke(
        &app,
        "save_draft",
        json!({ "id": stored.id, "title": "幂等设计三问（改）", "contentMd": new_body }),
    )
    .expect("保存应成功");
    assert_eq!(saved["title"], "幂等设计三问（改）");
    assert_eq!(saved["contentMd"], new_body);
    assert_eq!(saved["status"], "draft", "保存草稿不改状态");
    assert!(
        saved["qualityNote"].as_str().is_some_and(|s| !s.is_empty()),
        "保存后应重新写了一份质检报告"
    );

    // **重新质检**：字数跟着新正文走。
    let new_words = saved["contentWords"].as_i64().expect("字数应是数字");
    assert!(
        new_words > report.words,
        "补了一句之后字数应变多，实际 {new_words}，原来 {}",
        report.words
    );
}

/// **命中禁用词**：照样落库，但**保存被拒**。
///
/// 这是本切片的**验收标准第 2 条**：拦截必须看得见，
/// 不能是「生成不出来」，也不能是「静默放过」。
#[test]
fn a_banned_word_is_stored_but_refuses_to_be_saved() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let profile = seed_profile(&app);
    let pool = app.state::<AppState>().db().clone();
    let c = db::conn(&pool).expect("取连接");

    // 正文里塞了禁用词「最好」。
    let raw = format!("标题\n\n这里写了最好两个字\n{}", good_content());
    let (title, content) = generate::split_title_content(&raw);
    let (stored, report) =
        generate::store_generated(&c, &profile, None, &title, &content, &[]).expect("命中禁用词也要落库");
    assert!(report.blocked, "应命中禁用词");
    assert_eq!(report.banned_hits, vec!["最好".to_string()]);
    assert_eq!(stored.status, "draft", "命中禁用词也还是草稿");

    // 界面保存 → **拒绝**。
    let err = invoke(
        &app,
        "save_draft",
        json!({ "id": stored.id, "title": title, "contentMd": content }),
    )
    .expect_err("命中禁用词不该保存成功");
    let msg = err.to_string();
    assert!(msg.contains("禁用词"), "错误文案应说清是禁用词，实际: {msg}");
    assert!(msg.contains("最好"), "错误文案应点名命中的词，实际: {msg}");
    // **错误文案用半角分句冒号**——只断「没有全角」的话，
    // 把文案改成「正文包含禁用词 最好」（干脆不用冒号）这条照样绿。
    assert!(msg.contains(": "), "错误文案该用半角分句冒号，实际: {msg}");
    assert!(!msg.contains("："), "错误文案不该用全角冒号，实际: {msg}");

    // **拒绝时正文一个字都不许动**——否则用户改了一半就丢了。
    //
    // **`save_draft` 一次写四列**（正文、标题、字数、质检报告），
    // 只验前两列的话，「正文不变、字数先更新」这种**部分更新**的 bug
    // 就溜过去了——字数与报告跟正文对不上，界面显示的是旧数据的口径。
    let again = article_store::get(&c, stored.id).expect("读取");
    assert_eq!(again.content_md, stored.content_md, "拒绝保存时正文不该被改");
    assert_eq!(again.title, stored.title, "拒绝保存时标题不该被改");
    assert_eq!(
        again.content_words, stored.content_words,
        "拒绝保存时字数不该被改"
    );
    assert_eq!(
        again.quality_note, stored.quality_note,
        "拒绝保存时质检报告不该被改"
    );

    // 改干净了就能存。
    let clean = good_content();
    let saved = invoke(
        &app,
        "save_draft",
        json!({ "id": stored.id, "title": title, "contentMd": clean }),
    )
    .expect("改干净后应能保存");
    assert_eq!(saved["contentMd"], clean);
}

/// **第二篇要跟第一篇比相似度**——雷同要报出来。
///
/// 相似度是**拿库里已有的文章**比的，
/// 所以这里必须先落一篇，再让第二篇对着它算。
#[test]
fn a_second_article_is_scored_against_the_first_one() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let profile = seed_profile(&app);
    let pool = app.state::<AppState>().db().clone();
    let c = db::conn(&pool).expect("取连接");

    let raw = format!("第一篇\n\n{}", good_content());
    let (title, content) = generate::split_title_content(&raw);
    let (first, _) =
        generate::store_generated(&c, &profile, None, &title, &content, &[]).expect("落库");

    // 历史正文来自**库里**（排除正在比的这篇）。
    let history = article_store::history_contents(&c, profile.id, 999, 20).expect("取历史");
    assert_eq!(history.len(), 1, "历史里该有第一篇");
    assert_eq!(history[0], content);

    // 第二篇正文与第一篇几乎一样。
    let raw2 = format!("第二篇\n\n{}", good_content());
    let (title2, content2) = generate::split_title_content(&raw2);
    let (second, report) =
        generate::store_generated(&c, &profile, None, &title2, &content2, &history).expect("落库");

    let s = report.sim_score.expect("有历史文章就该有相似度");
    assert!(s > 0.9, "两篇几乎一样，相似度该很高，实际: {s}");
    assert_eq!(second.sim_score, Some(s), "相似度要落库");
    assert!(
        report.notes.iter().any(|n| n.contains("偏高")),
        "应提示相似度偏高，实际: {:?}",
        report.notes
    );

    // 历史正文**排除自己**：比第一篇时不该把它自己算进去。
    let hist_excluding_first = article_store::history_contents(&c, profile.id, first.id, 20)
        .expect("取历史");
    assert_eq!(
        hist_excluding_first.len(),
        1,
        "排除第一篇之后应剩下第二篇"
    );
    assert_eq!(hist_excluding_first[0], content2);
}

/// **单日闸门在第 N+1 次拦住**，且**文案说得清**。
///
/// **这里守的是「闸门本身」**：额度用尽时它答「不能」，
/// 而且文案要说清是**今日次数**超限、带**上限值**。
///
/// **文案里的用途名是「生成与重写」**：整篇生成与局部重写共用
/// `generate_article` 这**一个计数桶**，
/// 文案却说「重写」的话，用户会以为重写另有 200 次额度、今天只用了 1 次。
///
/// **「一个请求都不发」「连任务记录都不建」那一半不在这里**——
/// 那由 `commands/article.rs` 的
/// `the_daily_budget_blocks_before_a_task_record_is_created` 守着：
/// **闸门与建任务记录的顺序只有它能断**——
/// `ensure_daily_budget` 结构上就没有 INSERT 路径，
/// 把闸门挪到建记录之后，本文件这些用例**照样全绿**。
#[test]
fn the_daily_budget_stops_the_next_generation_with_a_clear_message() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let pool = app.state::<AppState>().db().clone();
    let c = db::conn(&pool).expect("取连接");

    // 配额 1 次，已经用掉一次。
    let t = task_run::start(&c, "generate_article").expect("创建任务");
    task_run::mark_running(&c, t.id).expect("标记运行");

    let err = task_run::ensure_daily_budget(&c, "generate_article", 1, article::BUDGET_USAGE_LABEL)
        .expect_err("超限应被拦住");
    assert!(
        err.contains("今日生成与重写次数已达上限"),
        "错误文案应说清是今日次数超限，实际: {err}"
    );
    assert!(err.contains("1 次"), "错误文案应带上限值，实际: {err}");

    // **生产代码里的两个调用点必须传同一个 label**。
    //
    // 整篇生成与局部重写隔着 `tauri::AppHandle`，
    // 端到端测试**驱动不到**那两个命令（`AppHandle<Wry>`
    // 没实现 `CommandArg<'_, MockRuntime>`）——
    // 唯一能守住「两处传的是同一个 label」的办法就是把源码读出来对一遍。
    assert_all_budget_call_sites_use_the_same_label();
}

/// **两个调用点的 label 必须一致**（扫源码）。
///
/// 传字面量「生成」「重写」的话，两条路径的文案就会各说各话，
/// 而它们**计的是同一个桶**。
fn assert_all_budget_call_sites_use_the_same_label() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands/article.rs");
    let src = std::fs::read_to_string(&path).expect("读 commands/article.rs");

    let mut sites = 0usize;
    let mut rest = src.as_str();
    while let Some(i) = rest.find("create_generate_task(") {
        let before = &rest[..i];
        let after = &rest[i + "create_generate_task(".len()..];
        // **跳过函数定义本身**（`async fn create_generate_task(`）。
        if !before.trim_end().ends_with("fn") {
            let mut depth = 1usize;
            let mut end = None;
            for (idx, ch) in after.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(idx);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let end = end.expect("调用点的参数表应是闭合的");
            let args = &after[..end];
            assert!(
                args.contains("BUDGET_USAGE_LABEL"),
                "create_generate_task 的调用点必须传 BUDGET_USAGE_LABEL（两条路径共用一个计数桶），实际: {args}"
            );
            sites += 1;
        }
        rest = after;
    }
    assert!(sites >= 2, "应至少有两个调用点，实际: {sites}");
}

/// 一段**够长且互不相同**的正文。
///
/// **为什么不用 `good_content()` 重复几遍**：相似度是 shingle 集合的
/// Jaccard，正文一重复，集合就不再变大——
/// 末尾多一句就多出几个只属于它的 shingle，
/// 「相似度 > 0.9」这种断言在重复正文上根本稳不住。
fn long_distinct_content() -> String {
    (0..400)
        .map(|i| char::from_u32(0x4e00 + i as u32).expect("有效码点"))
        .collect()
}

/// **改稿保存之后，相似度的两份数据必须同源**。
///
/// 相似度存了**两份**：`article.sim_score` 列与质检报告 JSON 里的那个。
/// 以前 `save_draft` 重算了报告（JSON 里有新分）却**不写列**，
/// 于是界面显示「最高 25%」、列里还留着生成时那一份——
/// 同一篇文章两套口径，将来的查重/排行会各说各话。
#[test]
fn saving_a_draft_keeps_the_column_and_the_report_in_sync() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let profile = seed_profile(&app);
    let pool = app.state::<AppState>().db().clone();
    let c = db::conn(&pool).expect("取连接");

    // **第一篇**：没有历史可比 → 相似度是「没比过」（None）。
    //
    // **正文要够长、且不重复**：相似度是 Jaccard（shingle 集合的交并比）。
    // 正文一重复，shingle 集合就不再变大——
    // 末尾多一句就多出几个只属于它的 shingle，短正文上稳不住「> 0.9」。
    let body_a = long_distinct_content();
    let (title, content) = generate::split_title_content(&format!("第一篇\n\n{body_a}"));
    let (first, report) =
        generate::store_generated(&c, &profile, None, &title, &content, &[]).expect("落库");
    assert_eq!(first.sim_score, None, "没有历史文章时是「没比过」");
    assert_eq!(report.sim_score, None, "报告里也是「没比过」");

    // **第二篇**：正文是第一篇的近似 → 相似度很高。
    let body_b = format!("{body_a}补充一句。");
    let (title2, content2) = generate::split_title_content(&format!("第二篇\n\n{body_b}"));
    let history = article_store::history_contents(&c, profile.id, 999, 20).expect("取历史");
    let (second, report2) =
        generate::store_generated(&c, &profile, None, &title2, &content2, &history).expect("落库");
    let s = report2.sim_score.expect("有历史文章就该有相似度");
    assert!(s > 0.9, "两篇几乎一样，相似度该很高，实际: {s}");
    assert_eq!(second.sim_score, Some(s), "相似度要落库");

    // **改稿保存第一篇**：正文改成第一篇正文的近似。
    let new_body = format!("{body_a}改了一版。");
    let saved = invoke(
        &app,
        "save_draft",
        json!({ "id": first.id, "title": title, "contentMd": new_body }),
    )
    .expect("保存应成功");

    // **列里的分数不是 null**：保存时重算过，且有历史可比。
    let sim = saved["simScore"]
        .as_f64()
        .expect("simScore 应是数字（没比过才是 null）");
    let note: Value = serde_json::from_str(
        saved["qualityNote"].as_str().expect("保存后应有一份质检报告"),
    )
    .expect("质检报告应是合法 JSON");
    let note_sim = note["simScore"].as_f64().expect("报告里的 simScore 应是数字");

    // **两份必须相等**：同一次计算、同一个口径。
    assert_eq!(
        sim, note_sim,
        "列与报告里的相似度必须同源，实际列 {sim}、报告 {note_sim}"
    );
    assert!(sim > 0.9, "相似度该很高，实际: {sim}");
}
```

- [ ] **Step 2: 运行测试确认通过**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml --test generate_pipeline -j 1
```

Expected: PASS（4 条：`the_pipeline_generates_checks_stores_and_saves`、
`a_banned_word_is_stored_but_refuses_to_be_saved`、
`a_second_article_is_scored_against_the_first_one`、
`the_daily_budget_stops_the_next_generation_and_leaves_no_task_row`）。

- [ ] **Step 3: 提交**

```bash
git add src-tauri/tests/generate_pipeline.rs
git commit -m "test: 生成流水线的端到端测试"
```

---
## Task 19：IPC 契约测试——参数名必须是 camelCase

**Files:**
- Create: `src-tauri/tests/article_commands.rs`

- [ ] **Step 1: 创建文件**

创建 `src-tauri/tests/article_commands.rs`：

```rust
//! 文章命令的 IPC 契约测试（走 Tauri 的 mock runtime）。
//!
//! 参照 `tests/material_commands.rs`：这里证明「从 webview 发出的 invoke
//! 能真的跑通」——命令名、参数键（`{ ipId }` / `{ contentMd }`）、
//! serde 的 camelCase 命名、返回结构。
//!
//! **注意**：`generate_article` / `regenerate_section` 不在这里。
//! 它们带 `tauri::AppHandle` 参数，而 `AppHandle<Wry>` 没有实现
//! `CommandArg<'_, MockRuntime>`——注册进 mock 的 `generate_handler!`
//! 会**编译报错**。

use ip_desk_lib::commands::article;
use ip_desk_lib::domain::{generate, ip_profile, task_run};
use ip_desk_lib::infra::config::SettingsStore;
use ip_desk_lib::infra::db;
use ip_desk_lib::models::{Article, IpProfile};
use ip_desk_lib::state::AppState;
use serde_json::{Value, json};
use std::path::Path;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindowBuilder};

/// 造一个带真实 SQLite 的 mock 应用。
fn mock_app(dir: &Path) -> tauri::App<MockRuntime> {
    let pool = db::open(&dir.join("ip.db")).expect("打开数据库");
    let store = SettingsStore::new(dir.join("settings.json"));
    let app = mock_builder()
        .manage(AppState::new(pool, store))
        .invoke_handler(tauri::generate_handler![
            article::list_articles,
            article::get_article,
            article::save_draft,
            article::cancel_generate,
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

/// 建人设并落一篇草稿，返回（人设、文章）。
///
/// **走 domain 层建数据**：不直接写 SQL——SQL 只该出现在 `domain/<entity>.rs`。
fn seed_article(app: &tauri::App<MockRuntime>) -> (IpProfile, Article) {
    let pool = app.state::<AppState>().db().clone();
    let profile = ip_profile::save(
        &pool,
        &IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            catchphrases: Some("一起交流".into()),
            ..Default::default()
        },
    )
    .expect("建人设");
    let content = "小步快跑。\n### 一、甲\n### 二、乙\n### 三、丙\n欢迎留言，一起交流！\n";
    let c = db::conn(&pool).expect("取连接");
    let (article, _report) =
        generate::store_generated(&c, &profile, None, "幂等设计三问", content, &[]).expect("落库");
    (profile, article)
}

/// **参数名必须是 camelCase**：传 `ip_id` 必须失败。
///
/// 这条测试钉的是「tauri-macros 的 `argument_case = ArgumentCase::Camel`」
/// 这条约定。哪天有人改了 `argument_case`，或者前端把 `ipId` 写成 `ip_id`，
/// 这条会红——而没有它，两边会各自绿到真机才炸。
#[test]
fn list_articles_over_ipc_reads_the_camel_case_ip_id() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let (profile, article) = seed_article(&app);

    let ok = invoke(&app, "list_articles", json!({ "ipId": profile.id }))
        .expect("camelCase 应成功");
    let arr = ok.as_array().expect("应返回数组");
    assert_eq!(arr.len(), 1, "刚落的文章该在列表里");
    assert_eq!(arr[0]["id"], article.id);

    let err = invoke(&app, "list_articles", json!({ "ip_id": profile.id }))
        .expect_err("snake_case 的 ip_id 必须被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("`ipId`"),
        "错误信息应点名期望的键名 ipId，实际: {msg}"
    );
}

/// **列表必须按人设过滤**——不能把别人家的文章列出来。
///
/// **为什么这条不能省**：本文件原来只种**一个人设、一篇文章**，
/// 所以「列表里有一篇」根本断不了「`ip_id` 真进了 `WHERE`」。
/// 把 `domain/article.rs` 里那句 `WHERE ip_id = ?1` 改坏，
/// **A 人设的文章会出现在 B 人设的列表里**——跨人设串号。
///
/// **种两个人设各一篇文章**，然后各查各的：
/// 查 A 只该看见 A 的，查 B 只该看见 B 的。
#[test]
fn list_articles_over_ipc_never_returns_another_profile_s_articles() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let pool = app.state::<AppState>().db().clone();

    // 两个人设，各落一篇文章（正文不同，好分辨）。
    let profile_a = ip_profile::save(
        &pool,
        &IpProfile {
            name: "甲".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            ..Default::default()
        },
    )
    .expect("建人设甲");
    let profile_b = ip_profile::save(
        &pool,
        &IpProfile {
            name: "乙".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            ..Default::default()
        },
    )
    .expect("建人设乙");
    let c = db::conn(&pool).expect("取连接");
    let (article_a, _) = generate::store_generated(
        &c,
        &profile_a,
        None,
        "甲的文章",
        "小步快跑。\n### 一、甲\n### 二、乙\n### 三、丙\n欢迎留言，一起交流！\n",
        &[],
    )
    .expect("落甲的文章");
    let (article_b, _) = generate::store_generated(
        &c,
        &profile_b,
        None,
        "乙的文章",
        "慢慢来。\n### 一、丁\n### 二、戊\n### 三、己\n欢迎留言，一起交流！\n",
        &[],
    )
    .expect("落乙的文章");

    // 查甲：只该看见甲的那一篇。
    let a = invoke(&app, "list_articles", json!({ "ipId": profile_a.id }))
        .expect("camelCase 应成功");
    let a_arr = a.as_array().expect("应返回数组");
    assert_eq!(a_arr.len(), 1, "甲的列表里只该有甲自己的文章");
    assert_eq!(a_arr[0]["id"], article_a.id, "甲的列表里不该有别人的文章");

    // 查乙：只该看见乙的那一篇。
    let b = invoke(&app, "list_articles", json!({ "ipId": profile_b.id }))
        .expect("camelCase 应成功");
    let b_arr = b.as_array().expect("应返回数组");
    assert_eq!(b_arr.len(), 1, "乙的列表里只该有乙自己的文章");
    assert_eq!(b_arr[0]["id"], article_b.id, "乙的列表里不该有别人的文章");
}

/// **`status` 与 `limit` 两个可选参数要真的生效**。
///
/// **为什么不能省**：前端 `src/api/article.ts` 每次都发这两个键
/// （默认 null），可它们**一次都没被传过**——
/// 参数名改了、或者中间少一次转换，Option 收到 None
/// → **静默不筛选、不限条**，界面看着正常，数据是错的。
///
/// **注意**：可选参数**传错名字不会报错**——
/// tauri 收到缺键的 `Option` 会当 None 处理，
/// 所以「不传」与「传错名字」长得一模一样，
/// 光看「没报错」断不出差别。
///
/// 这条要靠**值的变化**来断：键名真被认下时，
/// `limit` 给 1 就只回一篇、`status` 给 "published" 就一篇不剩；
/// 键名被忽略（当 None）时，这两种情况**都回三篇**。
#[test]
fn list_articles_over_ipc_honours_the_status_and_limit_arguments() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let pool = app.state::<AppState>().db().clone();
    let profile = ip_profile::save(
        &pool,
        &IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            ..Default::default()
        },
    )
    .expect("建人设");
    let c = db::conn(&pool).expect("取连接");
    for i in 1..=3 {
        generate::store_generated(
            &c,
            &profile,
            None,
            &format!("第{i}篇"),
            "小步快跑。\n### 一、甲\n### 二、乙\n### 三、丙\n欢迎留言，一起交流！\n",
            &[],
        )
        .expect("落库");
    }

    // **limit 真的限条**：三篇只回来一篇。
    let limited = invoke(
        &app,
        "list_articles",
        json!({ "ipId": profile.id, "status": null, "limit": 1 }),
    )
    .expect("camelCase 应成功");
    assert_eq!(
        limited.as_array().expect("应返回数组").len(),
        1,
        "limit 传 1 就该只回来一篇"
    );

    // **status 真的筛**：只传 status 不传 limit，三篇都在（都是 draft）。
    let filtered = invoke(
        &app,
        "list_articles",
        json!({ "ipId": profile.id, "status": "draft", "limit": null }),
    )
    .expect("camelCase 应成功");
    assert_eq!(
        filtered.as_array().expect("应返回数组").len(),
        3,
        "全是 draft 时不该被筛掉"
    );

    // **status 传一个不存在的状态**：该一篇都不剩。
    let none = invoke(
        &app,
        "list_articles",
        json!({ "ipId": profile.id, "status": "published", "limit": null }),
    )
    .expect("camelCase 应成功");
    assert!(
        none.as_array().expect("应返回数组").is_empty(),
        "没有 published 的文章时不该返回"
    );
}

/// **`save_draft` 的正文参数名是 `contentMd`**。
///
/// Rust 侧是 `content_md`，前端发的是 `contentMd`——
/// 中间少一次转换就意味着前端永远存不进去正文。
#[test]
fn save_draft_over_ipc_uses_the_camel_case_content_md() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let (_profile, article) = seed_article(&app);

    let body = "小步快跑。\n### 一、甲\n### 二、乙\n### 三、丙\n欢迎留言，一起交流！\n";
    let saved = invoke(
        &app,
        "save_draft",
        json!({ "id": article.id, "title": "新标题", "contentMd": body }),
    )
    .expect("camelCase 应成功");
    assert_eq!(saved["title"], "新标题");
    assert_eq!(saved["contentMd"], body);

    let err = invoke(
        &app,
        "save_draft",
        json!({ "id": article.id, "title": "新标题", "content_md": body }),
    )
    .expect_err("snake_case 的 content_md 必须被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("`contentMd`"),
        "错误信息应点名期望的键名 contentMd，实际: {msg}"
    );
}

/// **返回体的字段名也必须是 camelCase**。
///
/// 前端 `types/models.ts` 与后端**一一对应**：
/// `contentMd` / `qualityNote` / `contentWords` / `simScore`。
/// 后端一旦改成 snake_case，前端的字段就全是 `undefined`——
/// 而且界面**不会报错**，只是内容悄悄变空。
#[test]
fn get_article_over_ipc_returns_camel_case_fields() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let (_profile, article) = seed_article(&app);

    let got = invoke(&app, "get_article", json!({ "id": article.id })).expect("get_article 应成功");
    assert_eq!(got["id"], article.id);
    assert_eq!(got["ipId"], article.ip_id);
    // **剩下几个 camelCase 敏感字段也要断**——
    // `materialId` / `promptId` / `createdAt` / `updatedAt` 一个都没断过，
    // 给它们任何一个改成 snake_case，前端那边就是 undefined、
    // 界面**不报错**只是内容悄悄变空。
    assert!(
        got["materialId"].is_null(),
        "没挂素材时应是 null，实际: {}",
        got["materialId"]
    );
    assert!(
        got["promptId"].is_null(),
        "没挂提示词时应是 null，实际: {}",
        got["promptId"]
    );
    assert!(
        got["createdAt"].as_str().is_some_and(|s| !s.is_empty()),
        "创建时间该由数据库默认值填上，实际: {}",
        got["createdAt"]
    );
    assert!(
        got["updatedAt"].as_str().is_some_and(|s| !s.is_empty()),
        "更新时间该由数据库默认值填上，实际: {}",
        got["updatedAt"]
    );
    // **值要钉住，不只是「非空」**：
    // `contentWords` 坏成恒 0 时「是数字」照样绿，
    // `contentMd` 被截断成 5 个字时「非空」照样绿。
    assert_eq!(
        got["contentMd"], article.content_md,
        "返回的正文应与落库的那份逐字一致"
    );
    assert_eq!(
        got["contentWords"], article.content_words,
        "返回的字数应与落库的那份一致"
    );
    assert!(
        article.content_words > 0,
        "落库时的字数就该是正数，实际: {}",
        article.content_words
    );
    assert!(got["qualityNote"].as_str().is_some_and(|s| !s.is_empty()));
    // 没比过时是 **null**，不是 0——「没比过」与「打了 0 分」要分得开。
    assert!(
        got["simScore"].is_null(),
        "没比过的相似度应是 null，实际: {}",
        got["simScore"]
    );
}

/// **取消任务的参数名是 `taskId`**。
///
/// **必须先种一条真任务**：命令拿到 `task_id` 之后**先读任务行**，
/// 读不到就拒绝（「用户点错了一个任务」）——那是业务校验，
/// 不是参数名的锅。所以这里先建一条 `running` 的任务再取消它。
#[test]
fn cancel_generate_over_ipc_uses_the_camel_case_task_id() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let pool = app.state::<AppState>().db().clone();
    let c = db::conn(&pool).expect("取连接");
    let t = task_run::start(&c, "generate_article").expect("创建任务");
    task_run::mark_running(&c, t.id).expect("标记运行");

    // **返回体也要钉**：命令返回 `()` → 序列化成 **null**。
    // 前端 `src/api/article.ts` 靠「返回 null」与 `withToast` 的 null
    // 区分「成功但没内容」——返回体一变，这条约定就没人守了。
    let body = invoke(&app, "cancel_generate", json!({ "taskId": t.id })).expect("camelCase 应成功");
    assert_eq!(body, Value::Null, "取消成功时返回体应是 null，实际: {body}");

    let err = invoke(&app, "cancel_generate", json!({ "task_id": t.id }))
        .expect_err("snake_case 的 task_id 必须被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("`taskId`"),
        "错误信息应点名期望的键名 taskId，实际: {msg}"
    );
}
```

- [ ] **Step 2: 运行测试确认通过**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml --test article_commands -j 1
```

Expected: PASS（4 条）。

- [ ] **Step 3: 提交**

```bash
git add src-tauri/tests/article_commands.rs
git commit -m "test: 文章命令的 IPC 契约"
```

---
## Task 20：验收

**Files:**
- Modify: `docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md`

- [ ] **Step 1: 跑全量 Rust 测试**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
```

Expected: 全绿，退出码 0。

- [ ] **Step 2: 跑 Rust 门禁**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
```

Expected: 退出码 0（**一条 warning 都不许有**）。

- [ ] **Step 3: 跑前端测试与类型检查**

```bash
pnpm test
pnpm exec vue-tsc --noEmit
pnpm build
```

Expected: 三条命令全部退出码 0。

> **不要写组件测试**——本机 jsdom 31 是坏的。前端测试只覆盖 store 与 API 封装。

- [ ] **Step 4: 更新总览计划的 S3 行**

`docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md` 的切片表里，
把 S3 那一行的状态从「📝 计划已就绪」改成「✅ 已验收（NN Rust + NN 前端测试）」：

```
| S3 | `2026-12-10-s3-generate-qc.md` | 生成 + 流式 + 质检五项 | 产出达标文并保存；禁用词拦截生效 | ✅ 已验收（NN Rust + NN 前端测试） |
```

> NN 填 Step 1 与 Step 3 的**实际**数字，不要抄计划里的预估。
> （写计划时这一行的状态已经是「📝 计划已就绪」了，所以本步是**改**它，
> 不是把它设成「计划已就绪」。）

- [ ] **Step 5: 提交**

```bash
git add docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md
git commit -m "docs: S3 切片验收完成"
```
