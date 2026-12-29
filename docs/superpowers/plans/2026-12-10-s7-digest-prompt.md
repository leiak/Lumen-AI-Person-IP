# S7 复盘摘要 + 提示词版本 + 切换 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让系统能**自我迭代**：跑一次复盘，把周期内的发布数据与评论标签交给轻量模型，产出一份「下一轮该怎么写」的反馈指令；把这份指令存成**提示词版本**，人工确认后启用；随时**切回旧版本**。验收：**反馈指令实际改变下一批文章写法，可回滚**。

**Architecture:** 沿用四层单向依赖（渲染层 → 命令层 → 领域层 → 基础层）。领域层新增三个模块：`domain/llm_json.rs`（从模型输出里抠 JSON 的公共件）、`domain/prompt_version.rs`（版本 CRUD + spec 解析 + 激活）、`domain/feedback.rs`（周期统计 + 复盘提示词 + 解析 + 落库）；命令层新增 `commands/prompt.rs`（3 个命令）与 `commands/feedback.rs`（2 个命令）。**表结构不动**——`001_init.sql` 里已经有 `prompt_version` / `feedback_digest` 两张表，`article.prompt_id` 那一列也已经在。

**Tech Stack:** Rust 2024（rusqlite 0.43 + r2d2 0.8、reqwest 0.13、chrono 0.4、serde_json）+ Tauri 2.13；Vue 3.5 + TS 6 + Naive UI 2.45 + Pinia 4 + vitest 5.1（`environment: 'node'`，**不写组件测试**）。**本切片不新增任何依赖**（`chrono` / `serde_json` 已在 `Cargo.toml` 里）。

---

## 一、本切片已定的决策（不要再讨论，也不要改）

| 决策 | 结论 |
|---|---|
| 表结构 | **不动**。`001_init.sql:37-46` 已有 `prompt_version`（`version` / `body` / `spec` / `is_active`），`:133-144` 已有 `feedback_digest`（`period` / `summary` / `directives` / `top_topics` / `bad_topics`），`article.prompt_id`（`:84`）也已有。**不写迁移** |
| 复盘的**周期**口径 | **一段日期区间**，写成 `YYYY-MM-DD~YYYY-MM-DD`（例：`2026-12-18~2026-12-24`）。界面给「最近 7 天」「最近 30 天」两个快捷值，用户也能手改。**不是 ISO 周**——周号对用户没有直观的含义，而区间能一眼看懂「复盘的是哪几天」 |
| 周期里算哪些记录 | 按 `publish_record.published_at` 的**日期部分**落在区间内（`substr(published_at,1,10) BETWEEN 起 AND 止`）。**用日期部分而不是整串比较**：整串比较时 `2026-12-24 10:00:00 > '2026-12-24'`，**区间最后一天会被整段漏掉** |
| 老库里格式不对的发布时间 | **管不了**。`2026/12/20` 这种老格式的 `substr` 出来还是 `2026/12/20`，比不过 `2026-12-20` → **静默落选**。这是总览计划书里已登记的推迟项「老库里已有的自由文本发布时间没清洗」，**本切片不做**（那是一次独立的存量清洗） |
| 复盘的**输入** | **Rust 侧先算好统计**，模型只做**解读**——模型不负责算数（它会把 3 篇说成「很多篇」）。统计口径：发布条数、总阅读/点赞/收藏/转发/涨粉、评论条数、评论三组标签的分布、阅读最高的三篇 |
| 复盘用哪个模型 | **轻量模型**（`settings.llm_light`）。复盘是归纳任务，用主模型是浪费 |
| 复盘算不算进每日的模型调用上限 | **算**。与整篇生成、平台改写、评论打标**共用同一个计数桶**（`generate_article`）——不然用户点几次「生成复盘」就把当天的额度用光了 |
| **额度什么时候扣** | **发模型请求之前**才扣。与评论打标**不一样**：打标是「先扣额度、再看有没有待打标的评论」（见 `commands/comment.rs` 的注释），而复盘的「这个周期没有发布记录」是**查库就能知道**的——**不查模型就别扣额度**。所以复盘的顺序是「解析周期 → 查统计 → 没数据就报错（不扣额度）→ 扣额度 → 调模型」 |
| 复盘的**输出** | 一条 `feedback_digest`：`summary`（整体情况）、`directives`（给下一轮写作的自然语言指令）、`top_topics`（表现好的话题）、`bad_topics`（表现差的话题）。`top_topics` / `bad_topics` 在 Rust 模型里是 `Option<Vec<String>>`，**库里存 JSON 数组文本**（列是 TEXT） |
| 同一个周期重跑 | **覆盖**（`ON CONFLICT(ip_id, period) DO UPDATE`）。唯一索引 `idx_digest_ip_period` 是 `(ip_id, period)` |
| 覆盖时 `created_at` | **不动**。它是「这行第一次建的时间」，不是「最后一次复盘的时间」。`feedback_digest` **没有 `updated_at` 列**，加一列要写迁移 006——**本切片不做**，登记成推迟项 |
| 提示词版本的 **`spec`** 是什么 | **JSON 文本**，形如 `{"wordRange": "1200-2000 字", "structure": "标题 + 3-5 个小节 + 结尾互动段"}`。**由前端用两个输入框拼出来**（`JSON.stringify`），用户**不写 JSON** |
| `spec` 解析失败 | **报错，不许静默退回默认值**。`domain/prompt.rs` 的注释早就写明了这个担心（「用户改了提示词版本却看不到任何变化，且没有任何测试会红」）——所以解析失败时**创建与启用都要拒绝**，并把原因记进 `tracing` |
| `spec` 里**没写的字段** | 用默认值（`DEFAULT_WORD_RANGE` / `DEFAULT_STRUCTURE`）。**字段没写 ≠ 写错了**：前者是明示的默认，后者是错误，必须分开 |
| `spec` 里**写错的键名** | **报错**（`deny_unknown_fields`）。`wordrange` 这种拼错若被放过，用户改了参数却什么都没发生——与「解析失败」同一类错误 |
| 版本的 **`body`** | 自然语言指令（人话），接进提示词的 `[历史]` 段。**空 body 允许**（那种版本只改参数）——但 body 与 spec 都空时**拒绝创建** |
| 版本的**名字** | 自动生成 `v1` / `v2`……（该人设下已有版本数 + 1）。界面上另显示创建时间，排序按 id |
| **同时只有一个生效版本** | 激活时在一个**事务**里先把该人设的所有版本置 0、再把目标置 1。不靠应用层自觉 |
| 版本能不能删 | **不能**（本切片不实现删除）。要删得先想清楚「删掉正在用的版本会怎样」——登记成推迟项 |
| 提示词**怎么接生效版本** | `[约束]` 段的**字数区间**与**结构**由生效版本的 `spec` 覆盖；`[历史]` 段在「上一周期反馈指令」**下面多一行**「生效版本指令：{body}」。**四段不变**——S1 的人设页预览是四段，不能因为 S7 变成五段 |
| `[历史]` 段的**两行**分别是什么 | 第一行「上一周期反馈指令」= **最近一条复盘**的 `directives`（**自动**更新，复盘一跑下一批就变）；第二行「生效版本指令」= **生效版本**的 `body`（**手动**切换，可回滚）。**两行都是真的**：复盘给的是「这一周期的观察」，版本给的是「当前生效的写法」 |
| 生成时用哪一版 | `generate_article` 的入参多一个 `prompt_id`（可选）。**不传就用该人设的生效版本**；传了就用那一版（校验它属于该人设）。用哪一版**记进 `article.prompt_id`** |
| 生成路径要不要改签名 | **`store_generated` 不改**（有 8 处测试在调）；**`build_draft` 多一个 `word_range: Option<&str>` 参数**（质检要按「这篇文章用的那一份」判，区间不能写死在里面）。**返回值不变**（还是 `(Article, QualityReport)`），`draft.prompt_id` **仍然在命令层写**（落库前写），再插库 |
| `preview_prompt` 怎么办 | 命令**多收一个 `version` 参数**（整个 `PromptVersion` 对象），`domain::prompt::build` 仍然是**纯函数**（不碰数据库）。前端把生效版本传进去——人设页的预览因此能显示「生效版本指令」那一行 |
| 前端放在哪 | **设置页**（设计文档 §7.1 明写「`/settings`：……**提示词版本管理与切换**」）。复盘摘要也放设置页——它与版本是一件事的两半（复盘产出指令，版本承载指令） |
| 设置页怎么知道是哪个人设 | 用 `src/stores/ip.ts` 的 `currentId`（全局「当前选中的人设」）。挂载时 `await ip.loadIps()` + `await ip.ensureSelected()`，与素材库页、发布管理页**同一口径** |
| 前端组件测试 | **不写**（全局约定：vitest 是 `environment: 'node'`，jsdom 在本机装不上）。界面**只能靠真机点** |

---

## 二、本切片要消掉的既有技术债（总览计划书推迟项登记里挂在 S7 名下的）

总览计划书「推迟项登记（别忘）」里**没有**挂在 S7 名下的条目——S7 本身是总览计划书里 S7 那一行要交付的内容。

**但有三个「下一个动……」的推迟项正好落在本切片的地盘上，本切片顺手做掉两条**（做完要在总览计划书里把「挂在」那一列改掉）：

| 债 | 挂在 | 处置 | 任务 |
|---|---|---|---|
| 「只去首尾换行」这条规则**写了两遍**，将来会悄悄漂（`domain/rewrite.rs` 的 `trim_blank_edges` 与 `domain/generate.rs` 的 `split_title_content` 里那句） | 下一个动改写/生成路径的切片 | **本切片不做**：那是改写路径，与 S7 无关。登记项保持原样 | — |
| 选区改写路径上还有**同类**的 trim 在吃行尾空格 | 下一个动选区改写的切片 | **本切片不做**：同上 | — |
| `JOB_GENERATE` / `JOB_REWRITE` / `BUDGET_USAGE_LABEL` 三个常量的归属（住在 `commands/article.rs` 与 `commands/rewrite.rs`，按 Task 8 立的依赖方向该住 `commands/job.rs`） | 下一个动命令层依赖方向的切片 | **本切片不做**：搬常量要改 `tests/generate_pipeline.rs` 与 `tests/stream_contract.rs` 两处**契约**，与 S7 无关 | — |

**本切片新登记的推迟项**登记在 **Task 10 Step 5** 的推迟项表里。

---

## 三、全局约定（本切片所有任务都遵守）

1. **注释与文案里不许出现「IP」二字**（例外：`ip_id` / `ipId` / `ip_profile` / `IPC` / `IpProfile` 等标识符与技术术语，以及产品名「个人IP内容闭环系统」）。**检测「IP」的那条护栏测试里出现「IP」是允许的**。
2. **错误文案用半角冒号「: 」，进度文案用全角「：」**；一条消息里不许两种冒号并存；**进度文案不嵌错误文案**；**中性/成功提示不用半角冒号**。**英文原文只进 `tracing` 日志，不进用户可见文案**。
3. **SQL 只出现在 `domain/<实体>.rs`**（**测试里也不许直接写 SQL**——造数 SQL 归 `domain/test_support.rs`）；`domain/**` **不许** `use tauri::`。
   - 本切片的业务 SQL 归 `domain/prompt_version.rs` 与 `domain/feedback.rs`；
   - **造数**用 `domain::test_support` 的函数。**若 `test_support.rs` 里缺造 `prompt_version` / `feedback_digest` 的函数，本切片加**（加在 `test_support.rs` 里，不许在测试文件里写裸 SQL）。
   - **例外**：`infra/db.rs` 是数据库基建层，它**自己**的测试里用 SQL 是本分。
4. **插 SQL 不写 `created_at` / `updated_at`**（UPDATE 必须显式写 `updated_at`——本切片没有需要 UPDATE 时间戳的表）。
5. **只用 pnpm**；`vue-tsc` 用 `pnpm exec vue-tsc --noEmit`；vitest 是 `environment: 'node'` → **不许写组件测试**。
6. **`cargo fmt` 不是门禁**；`cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings` 退出码必须 0。
7. **变异测试是硬门禁**：每条新测试都要做一次变异验证（改坏生产代码 → 那条测试必须红 → **用 `cp` 备份还原**，**不许 `git checkout --`** → 还原后绿）。**不许删断言让测试变绿**。
   - **还原必须用 `cp`，不许用保留 mtime 的写法**（`cp -p` / Python 的 `shutil.copy2`）：那会把备份文件的**旧 mtime** 一起带回来，cargo 认为「文件比上次编译记录还旧 = 没改过」→ **拿变异后的旧二进制跑测试** → 还原后的「绿检」是**假绿**。用 `cp`（当前 mtime）还原，cargo 才会重编。
   - **每次改坏生产代码，都要确认 cargo 输出里有 `Compiling ip-desk v0.1.0`** 再看测试结果——只有 `Finished` 没有 `Compiling`，说明跑的是旧二进制，测试会**假绿**。还原后同样要确认**重新编过**。
8. Git Bash 里跑任何 cargo 命令前先 `export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"`，并加 `-j 1`（**`-j 1` 必须写在 `--` 前面**）。**一次只跑一个 cargo。**
9. **一个实现者同时只能跑一个**（共享工作区，避免 `git add` → `index.lock` 竞争）；**审查者只读且禁跑 cargo**；**绝不让审查者建 git worktree**。
10. 计划文档的**代码块**必须与仓库文件逐字一致：`python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s7-digest-prompt.md --check` 退出码 0。**只有 `Create:` 标记的文件参与自动同步**（写模式是**计划 ← 仓库**，仓库是唯一真相）；`Modify:` 文件的代码块**不会**自动同步（需手工保持一致）。
    - **标记的写法有讲究**：同步工具认的是 `- Create: \`路径\`` / `- Modify: \`路径\`` ——**前面那个 `- ` 必须有**。光秃秃一行 `Create: \`路径\``（没有 `- `）**工具认不出来**，代码块会挂到**上一个**标记头上，归属就错了。
    - **每个 `Create:` 文件只有**紧跟其后的第一块**参与同步**——那一块必须是**整个文件**（实现 + `mod tests` 一起），且**首行与仓库文件首行一致**。后面再出现的同路径代码块一律跳过（那是局部片段，整文件替换会把它们抹掉）。
11. **迁移文件里不许写 `BEGIN` / `COMMIT`**——本切片**不写迁移**。
12. **任务体（`run_*_job`）不许出现 `tauri::` 符号**——要用 `tokio::task::spawn_blocking`（只有命令层才用 `tauri::async_runtime::spawn_blocking`）。
13. **API Key 只进系统钥匙串**，明文永不回前端；**不许把凭证写进命令行**。
14. **提交时用显式路径 `git add <file>`**，不许 `git add -A`（`target_review/` 是复审者的草稿目录，**不许 add**；实现者的 `src-tauri/.mut/` 变异备份目录也不许 add）。**提交信息不许直接用中文命令行参数**——Git Bash 的 cp936 会把它弄坏：写进 UTF-8 文件后用 `git commit -F <file>`。

---

## 四、文件地图

| 文件 | 动作 | 职责 |
|---|---|---|
| `src-tauri/src/domain/llm_json.rs` | Create | 从模型输出里抠 JSON 的公共件（剥围栏 + 抠数组 + 抠对象） |
| `src-tauri/src/domain/prompt_version.rs` | Create | `spec` 解析、版本 CRUD、激活（唯一生效）、取生效版本 |
| `src-tauri/src/domain/feedback.rs` | Create | 周期解析、周期统计、复盘提示词、结果解析、落库（upsert） |
| `src-tauri/src/domain/comment_tag.rs` | Modify | `extract_json_array` 与 `strip_fence` 搬去 `llm_json`（**行为变了**，见 Task 1 正文） |
| `src-tauri/src/domain/prompt.rs` | Modify | `PromptOptions` 加三个字段；`[约束]` 段可被覆盖；`[历史]` 段多一行版本指令 |
| `src-tauri/src/domain/mod.rs` | Modify | 加 3 个 `pub mod` |
| `src-tauri/src/domain/test_support.rs` | Modify | 加造 `prompt_version` / `feedback_digest` 的函数 |
| `src-tauri/src/models.rs` | Modify | `FeedbackDigest.top_topics` / `bad_topics` 改成 `Option<Vec<String>>` |
| `src-tauri/src/commands/feedback.rs` | Create | 2 个命令（生成复盘 / 复盘历史） |
| `src-tauri/src/commands/prompt.rs` | Create | 3 个命令（版本列表 / 新建版本 / 启用版本） |
| `src-tauri/src/commands/mod.rs` | Modify | 加 2 个 `pub mod` |
| `src-tauri/src/commands/article.rs` | Modify | `generate_article` 加 `prompt_id` 参数；取生效版本；`Target::NewArticle` 加 `prompt_id`；`draft.prompt_id` 落库 |
| `src-tauri/src/commands/ip.rs` | Modify | `preview_prompt` 加 `version` 参数 |
| `src-tauri/src/lib.rs` | Modify | 注册 5 个新命令 |
| `src-tauri/tests/prompt_commands.rs` | Create | 5 个命令的 IPC 契约测试 |
| `src/types/models.ts` | Modify | 加 `FeedbackDigest` / `PromptVersion` |
| `src/api/prompt.ts` | Create | 3 个 invoke 封装 |
| `src/api/feedback.ts` | Create | 2 个 invoke 封装 |
| `src/api/__tests__/prompt.test.ts` | Create | 前端 invoke 的载荷形状 |
| `src/api/__tests__/feedback.test.ts` | Create | 前端 invoke 的载荷形状 |
| `src/stores/prompt.ts` | Create | 提示词版本的状态 |
| `src/stores/feedback.ts` | Create | 复盘摘要的状态 |
| `src/stores/__tests__/prompt.test.ts` | Create | 版本 store 的测试 |
| `src/stores/__tests__/feedback.test.ts` | Create | 复盘 store 的测试 |
| `src/pages/Settings.vue` | Modify | 新增「复盘摘要」与「提示词版本」两个区块 |
| `src/pages/IpProfile.vue` | Modify | 预览接上生效版本与最近一条复盘指令 |
| `src/pages/Studio.vue` | Modify | 文章列表显示「用的哪个版本」 |

---

## 五、任务清单

| Task | 内容 | 依赖 |
|---|---|---|
| 1 | `domain/llm_json.rs`：抠 JSON 的公共件 | — |
| 2 | `domain/prompt_version.rs`：`spec` 解析 + 版本 CRUD + 激活 | — |
| 3 | `domain/feedback.rs`：周期统计 + 复盘提示词 + 解析 + 落库 | 1 |
| 4 | `commands/prompt.rs` + `commands/feedback.rs`：5 个命令 + 注册 | 2、3 |
| 5 | 生成链路接生效版本（`prompt::build` / `generate_article` / `article.prompt_id` / `preview_prompt`） | 2、3 |
| 6 | IPC 契约测试（Rust）+ 前端 api 层测试 | 4、5 |
| 7 | 前端 API + 类型 | 6 |
| 8 | 前端 store（prompt / feedback）+ 测试 | 7 |
| 9 | 设置页 + 人设页 + 创作台 | 8 |
| 10 | 验收：门禁 + 真机 + 更新总览与推迟项登记 | 1–9 |

**执行顺序就是编号顺序**：1 → 2 → 3 → 4 → 5 → 6 → 7 → 8 → 9 → 10。

**为什么 Task 3 排在 Task 4 前面**：`commands/feedback.rs` 要用 `domain::feedback` 的函数。

---

## Task 1：`domain/llm_json.rs` —— 抠 JSON 的公共件

**Files:**
- Create: `src-tauri/src/domain/llm_json.rs`
- Modify: `src-tauri/src/domain/comment_tag.rs`
- Modify: `src-tauri/src/domain/mod.rs`

**为什么要单独一个模块**：S6 的 `domain/comment_tag.rs` 里有 `strip_fence` 与 `extract_json_array`，S7 的复盘摘要要抠的是 **JSON 对象**（不是数组）。抄一份会漂，搬过去又会让 `comment_tag.rs` 的测试跟着改。**搬**：两个函数搬进新模块，`comment_tag.rs` 改成调用新模块的。

**搬过去时发现 S6 那个 `strip_fence` 有三个真 bug，顺手修了**：

**第一个（空串）**：S6 原实现里 `inner.trim_start()` 把**换行也吃掉了**，随后「取第一个 `\n` 之后的内容」这一步就分不清「语言名那一行」与「内容第一行」——于是**不带语言名的围栏**（``` ```\n[1]\n``` ```）里，内容那一行被当成语言名丢掉，抠出来是**空串**。S6 的五条断言里没有这一种输入，所以它一直没被发现。修法是**一处**：`trim_start()` 换成 `trim_start_matches([' ', '\t'])`（**只去空格与制表符、保留换行**），切点改成 `inner[i + 1..]`。

**第二个（panic）**：守卫写的是 `last <= first`，但真正要挡的是 `first + 3 <= last`——**围栏标记彼此重叠**时（连续四个以上反引号，`find` 落在最前面、`rfind` 落在最后面但两者相距不足 3），`&trimmed[first + 3..last]` 的**起点大于终点** → **切片 panic**。release profile 是 `panic = "abort"`，所以那是**整个应用 abort**，不是「命令失败」。守卫改成 `if last < first + 3`。

**第三个（静默截断）**：「丢掉第一行」的启发式是**无条件**的——围栏**没有语言名**、而内容与 ` ``` ` 同行且内部带换行时（``` ```[1, 2,\n3]``` ```），第一行的内容被丢掉，抠出来是 `3]`——**静默产出非法 JSON**。改法是**收紧启发式**：只有当第一行**像语言名**（全是 ASCII 字母数字或 `+ - _ .`）时才丢，否则保留它（那是内容的一部分）。

**这三条都算「行为变了」，但没有一条破坏已钉住的行为**：变的只有「围栏里第一行是空白行」「围栏标记重叠」「第一行不是语言名」这几种输入；S6 那五种输入（` ```json `、` ```JSON `、半个围栏、` ```[1,2]``` `、没有围栏）的结果**一个字都没变**。

**收紧启发式的取舍要记账**：JSON 的第一行只要是内容，就必然含 `[` `{` `"` 之一（**不可能像语言名**）——所以「含括号的闲话」与「JSON 内容」在信息上**不可区分**，只能二选一。选的是**宁可保留**：换来的是**响亮的解析失败**（「模型返回的内容不是合法的 JSON」），而不是**静默产出半截 JSON**。副作用是：**围栏里第一行是带方括号的闲话**（例如 ` ```说明：[见下]\n[1]\n``` `）时，区间会被那个括号带偏——这条已经登记进 `extract_json_array` 的「已知边界」（**围栏里的闲话同样算正文**）。

**判据不必完美**：像 `c#`、`text/x-python` 这种语言名判不出来，后果只是**多留一行文字**——语言名里不会有方括号，区间端点不受影响，抠出来的 JSON 照样是对的。

**`comment_tag.rs` 里那个 `the_language_name_in_the_fence_is_stripped` 用例改写成走 `extract_json_array`**——`strip_fence` 收回私有（它对外公开纯粹是为了这个用例），断言的那五种输入**搬家到 `llm_json.rs` 自己的 `mod tests` 里**（公共件的用例就该在公共件自己家里）。

**`extract_json_array` 那个「模型正文里有方括号会被带偏」的已知问题本切片不修**（那是总览计划书里挂在「下一个动评论打标的切片」的推迟项）。

- [ ] **Step 1：写新模块（连测试一起）**

创建 `src-tauri/src/domain/llm_json.rs`：

```rust
//! 从模型输出里抠 JSON 的公共件。
//!
//! **模型客户端只有流式一种形态**（`infra/llm.rs` 的 `TextGenerator`），
//! 没有「让模型直接吐 JSON」的开关——所以拿到的永远是一整段文本，
//! **自己从里面抠出 JSON**。
//!
//! **模型爱在 JSON 外面套一层 ``` 围栏**，还爱加一句「好的，这是结果：」——
//! 所以先剥围栏，再按括号找区间。
//!
//! **抠不到就返回 `None`**：调用方据此报错，
//! **不拿半截文本去解析**（那样报出来的是「JSON 不合法」，而真相是「压根没有 JSON」）。

/// 去掉 ``` 围栏。
///
/// **连语言名与首尾空白一起剥掉**：```json\n[...]\n``` → `[...]`。
///
/// **只有一个 ``` 时（模型只吐半个围栏），或者两个围栏标记彼此重叠时
/// （连续四个以上反引号），去掉首尾空白后整段返回**——
/// 那时**不能去切**（切出来的区间起止颠倒，**会 panic**）。
///
/// **第一行不像语言名时保留它**：```[1, 2,\n3]``` 的第一行是内容的一部分，
/// 丢它等于**静默产出半截 JSON**。
fn strip_fence(text: &str) -> &str {
    let trimmed = text.trim();
    let Some(first) = trimmed.find("```") else {
        return trimmed;
    };
    let Some(last) = trimmed.rfind("```") else {
        return trimmed;
    };
    // **围栏标记重叠时整段返回**：第一个与最后一个 ``` 只隔 1~2 字节时
    // （例如连续四个反引号），`first + 3` 会越过 `last` → 切片 panic。
    if last < first + 3 {
        return trimmed;
    }
    let inner = &trimmed[first + 3..last];
    // 围栏后面可能跟着语言名（```json / ```JSON）。
    // **只去空格与制表符，换行不去**：换行是「语言名那一行」与「内容第一行」的分界，
    // 一起去掉就分不出来了——```\n[1]``` 这种**没有语言名**的围栏，
    // 内容那一行**不是**语言名，要靠下面那道判据保住，不能靠「吃掉换行」来区分。
    let inner = inner.trim_start_matches([' ', '\t']);
    match inner.find('\n') {
        Some(i) => {
            let (head, rest) = inner.split_at(i);
            let head = head.trim();
            if head.is_empty() || looks_like_a_language_name(head) {
                rest.trim()
            } else {
                // **第一行不是语言名**——它是内容的一部分，不许丢。
                inner.trim()
            }
        }
        None => inner.trim(),
    }
}

/// 第一行**像不像**一个围栏语言名（`json` / `JSON` / `c++`）。
///
/// **判据**：全是 ASCII 字母数字或 `+ - _ .`。
/// 中文、JSON 的括号与引号都**不算**——那些是**内容**，不是语言名。
///
/// **判据不必完美**：像 `c#`、`text/x-python` 这种判不出来，
/// 后果只是**多留一行文字**——语言名里不会有方括号，
/// 区间端点不受影响，抠出来的 JSON 照样是对的。
fn looks_like_a_language_name(head: &str) -> bool {
    !head.is_empty()
        && head
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '_' | '.'))
}

/// 抠出 JSON **数组**的文本（第一个 `[` 到最后一个 `]`）。
///
/// **模型常在 JSON 外面套一层 ``` 围栏**，还爱加一句「好的，这是结果：」。
/// 所以这里先去掉围栏，再取**第一个 `[` 到最后一个 `]`** 之间那一段。
///
/// **已知边界**：模型正文里若在 JSON **之前或之后**写了带方括号的闲话
/// （例如「详见 [注]」），区间会被那个括号带偏，抠出来的东西不是合法 JSON。
/// **围栏里的闲话同样算正文**——第一行只有「像语言名」时才会被剥掉。
/// **本任务不改这条规则**（总览计划书里已登记为推迟项）。
pub fn extract_json_array(raw: &str) -> Option<String> {
    let text = strip_fence(raw);
    let start = text.find('[')?;
    let end = text.rfind(']')?;
    if end <= start {
        return None;
    }
    Some(text[start..=end].to_string())
}

/// 抠出 JSON **对象**的文本（第一个 `{` 到最后一个 `}`）。
///
/// 与 [`extract_json_array`] 同一套思路，区别只在括号种类。
///
/// **已知边界**：同 [`extract_json_array`]——JSON **前后**的闲话里
/// 带了花括号，区间会被带偏（`rfind` 取的是最后一个 `}`）。
pub fn extract_json_object(raw: &str) -> Option<String> {
    let text = strip_fence(raw);
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    Some(text[start..=end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fence_and_the_language_name_are_stripped() {
        assert_eq!(strip_fence("```json\n[1]\n```"), "[1]");
        assert_eq!(strip_fence("```JSON\n[1]\n```"), "[1]");
    }

    /// **不带语言名的围栏也要留住内容**——
    /// 老版本那版会把内容那一行当成语言名丢掉，抠出来是空串。
    #[test]
    fn a_fence_without_a_language_name_keeps_its_content() {
        assert_eq!(strip_fence("```\n[1]\n```"), "[1]");
    }

    #[test]
    fn a_text_without_a_fence_is_returned_after_trimming() {
        assert_eq!(strip_fence("  [1]  "), "[1]");
        assert_eq!(strip_fence("   没有围栏   "), "没有围栏");
    }

    #[test]
    fn a_half_fence_is_not_cut() {
        // **不能 panic**：只有一个 ``` 时切出来的区间起止颠倒。
        assert_eq!(strip_fence("```json\n[1]"), "```json\n[1]");
    }

    /// **围栏标记重叠时也不能切**——
    /// 连续四个以上反引号时，`first + 3` 会越过 `last` → 切片 panic。
    #[test]
    fn overlapping_fences_are_not_cut() {
        assert_eq!(strip_fence("````"), "````");
        assert_eq!(strip_fence("`````"), "`````");
    }

    /// **第一行不是语言名时不许丢**——
    /// 丢了等于**静默产出半截 JSON**（`[1, 2,\n3]` 会变成 `3]`）。
    #[test]
    fn a_first_line_that_is_not_a_language_name_is_kept() {
        assert_eq!(strip_fence("```[1, 2,\n3]```"), "[1, 2,\n3]");
    }

    /// **第一行是 `{` 时也是内容，不许丢**——
    /// 那是对象的第一行（`{` 不在语言名的判据里）。
    /// 丢了会把对象截成 `"a":1}`——**那不是合法 JSON**。
    #[test]
    fn a_fence_whose_content_starts_with_a_brace_keeps_its_content() {
        assert_eq!(strip_fence("```{\n\"a\":1}\n```"), "{\n\"a\":1}");
    }

    /// **围栏内容里没有换行**时也照样剥干净。
    #[test]
    fn a_fence_whose_content_has_no_newline_is_stripped() {
        assert_eq!(strip_fence("```[1,2]```"), "[1,2]");
    }

    #[test]
    fn the_json_array_is_extracted() {
        let raw = "好的，这是结果：\n```json\n[{\"id\": 1}]\n```";
        assert_eq!(extract_json_array(raw).as_deref(), Some("[{\"id\": 1}]"));
    }

    /// **空数组也是合法答案**——模型回「没有标签」时给的就是 `[]`。
    #[test]
    fn an_empty_json_array_is_extracted() {
        assert_eq!(extract_json_array("[]").as_deref(), Some("[]"));
    }

    #[test]
    fn a_text_without_an_array_extracts_nothing() {
        assert!(extract_json_array("模型只说了一句话").is_none());
    }

    /// **`]` 早于 `[`**——抠不出数组，返回 `None`（不许 panic）。
    #[test]
    fn an_array_whose_brackets_are_reversed_extracts_nothing() {
        assert_eq!(extract_json_array("]x["), None);
    }

    #[test]
    fn the_json_object_is_extracted() {
        let raw = "```json\n{\"summary\": \"还行\"}\n```";
        assert_eq!(
            extract_json_object(raw).as_deref(),
            Some("{\"summary\": \"还行\"}")
        );
    }

    /// **空对象也是合法答案**。
    #[test]
    fn an_empty_json_object_is_extracted() {
        assert_eq!(extract_json_object("{}").as_deref(), Some("{}"));
    }

    #[test]
    fn a_text_without_an_object_extracts_nothing() {
        assert!(extract_json_object("模型只说了一句话").is_none());
    }

    /// **`}` 早于 `{`**——抠不出对象，返回 `None`（不许 panic）。
    #[test]
    fn an_object_whose_braces_are_reversed_extracts_nothing() {
        assert_eq!(extract_json_object("}x{"), None);
    }

    /// **嵌套的对象要抠全**——
    /// 取的是**最后一个 `}`**，不是第一个：
    /// 只取第一个的话，嵌套的那一层就被截断了（抠出来的不是合法 JSON）。
    #[test]
    fn a_nested_object_is_extracted_whole() {
        let raw = "```json\n{\"summary\": {\"good\": 1}}\n```";
        assert_eq!(
            extract_json_object(raw).as_deref(),
            Some("{\"summary\": {\"good\": 1}}")
        );
    }
}
```

- [ ] **Step 2：在 `domain/mod.rs` 里加模块声明**

`src-tauri/src/domain/mod.rs` 里加（**按字母序插到 `ip_profile` 之后**）：

```rust
pub mod llm_json;
```

- [ ] **Step 3：把 `comment_tag.rs` 里的两个函数换成调用新模块**

`src-tauri/src/domain/comment_tag.rs`：

1. 删掉 `pub fn extract_json_array`（`:64-76`）与 `fn strip_fence`（`:78-102`）这两个函数；
2. 在文件顶部的 `use` 里加 `use crate::domain::llm_json::extract_json_array;`；
3. `mod tests` 里那几条调用 `extract_json_array(...)` 的用例**不用改**（`use super::*` 会带进新 import 的名字）；
4. **`strip_fence` 收回私有**（`llm_json.rs` 里改成 `fn strip_fence`）——它对外公开纯粹是为了 `comment_tag.rs` 的测试。**那几条断言搬家到 `llm_json.rs` 自己的 `mod tests` 里**（公共件的用例就该在公共件自己家里），并**删掉** `comment_tag.rs` 模块顶层那条 `#[cfg(test)] use crate::domain::llm_json::strip_fence;`（仓库没有这个先例——「只为测试」的反向 import 放在 `mod tests` 块内部，见 `commands/job.rs:395-401`）；
5. `comment_tag.rs` 里那个 `the_language_name_in_the_fence_is_stripped` 用例**改写成走 `extract_json_array`**（本模块生产代码真正依赖的那个函数），**断言的那五种输入一个不许少**；其中「没有围栏」那一条（`"   没有围栏   "`）表达不出「剥完是什么」，**挪到 `llm_json.rs` 里**。

改完 `cargo test` 必须**全绿**——**改写后的断言结果与改写前一个字都不许变**（它们是「搬过去之后行为没变」的证据）。

- [ ] **Step 4：跑测试**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1 llm_json
```

期望：17 条新用例全绿；再跑 `cargo test -j 1 comment_tag` 确认搬动没打破评论打标的用例。

- [ ] **Step 5：变异验证（每条用例一次，共 17 处）**

流程固定：把生产文件 `cp` 到 `src-tauri/.mut/llm_json.rs.bak`（**`cp`，不许 `cp -p`**）→ 改坏 → 跑 `cargo test -j 1 llm_json` → **确认 cargo 输出里出现 `Compiling ip-desk v0.1.0`** → 确认**指定的那条用例变红** → 用 `cp` 还原（**当前 mtime**）→ `cmp` 逐字节比对 → 重跑确认全绿。

**不许删断言让测试变绿**，**不许改测试**。

| # | 目标用例 | 变异 |
|---|---|---|
| 1 | `the_fence_and_the_language_name_are_stripped` | `looks_like_a_language_name` 里 `c.is_ascii_alphanumeric()` → `c.is_ascii_lowercase()` |
| 2 | `a_fence_without_a_language_name_keeps_its_content` | `rest.trim()` → `rest` |
| 3 | `a_text_without_a_fence_is_returned_after_trimming` | `let trimmed = text.trim();` → `let trimmed = text;` |
| 4 | `a_half_fence_is_not_cut` | `if last < first + 3` → `if last < first` |
| 5 | `overlapping_fences_are_not_cut` | `if last < first + 3` → `if last <= first` |
| 6 | `a_first_line_that_is_not_a_language_name_is_kept` | `looks_like_a_language_name` 改成**永远返回 true** |
| 7 | `a_fence_whose_content_has_no_newline_is_stripped` | `&trimmed[first + 3..last]` → `&trimmed[first..last]` |
| 8 | `the_json_array_is_extracted` | `extract_json_array` 里 `text.find('[')` → `text.find(']')` |
| 9 | `an_empty_json_array_is_extracted` | `extract_json_array` 里 `text[start..=end]` → `text[start..end]` |
| 10 | `a_text_without_an_array_extracts_nothing` | `extract_json_array` 里 `text.find('[')?` → `text.find('[').unwrap_or(0)` **且** `text.rfind(']')?` → `text.rfind(']').unwrap_or(text.len().saturating_sub(1))`（两处一起改） |
| 11 | `an_array_whose_brackets_are_reversed_extracts_nothing` | 删掉 `extract_json_array` 里的 `if end <= start { return None; }` 整块 |
| 12 | `the_json_object_is_extracted` | `extract_json_object` 里 `text.find('{')` → `text.find('}')` |
| 13 | `an_empty_json_object_is_extracted` | `extract_json_object` 里 `text[start..=end]` → `text[start..end]` |
| 14 | `a_text_without_an_object_extracts_nothing` | `extract_json_object` 里 `text.find('{')?` → `text.find('{').unwrap_or(0)` **且** `text.rfind('}')?` → `text.rfind('}').unwrap_or(text.len().saturating_sub(1))`（两处一起改） |
| 15 | `an_object_whose_braces_are_reversed_extracts_nothing` | 删掉 `extract_json_object` 里的 `if end <= start { return None; }` 整块 |
| 16 | `a_nested_object_is_extracted_whole` | `extract_json_object` 里 `text.rfind('}')` → `text.find('}')` |
| 17 | `a_fence_whose_content_starts_with_a_brace_keeps_its_content` | `looks_like_a_language_name` 的判据里加上 `'{'`（`matches!(c, '+' \| '-' \| '_' \| '.' \| '{')`）——把 `{` 当成语言名 |

**第 16 条为什么必须是它**：其余对象用例的 JSON 里**只有一个 `}`**，改成 `find` 之后抠出来的东西**一模一样**，测试照样绿——那种「变异了但没被抓住」等于没做变异验证。嵌套对象的 JSON 里有**两个 `}`**（`{"summary": {"good": 1}}`），`find` 只取到第一个，抠出来的不是合法 JSON → 那一条必红。

**第 4、5、11、15 条会 panic**（切片起止颠倒）——panic 也算「变红」，算通过。
**第 1、7、8、9、12、13 条可能连带让别的用例也红**——只要**目标用例确实红了**就算通过。

- [ ] **Step 6：提交**

```bash
git add src-tauri/src/domain/llm_json.rs src-tauri/src/domain/comment_tag.rs
```

（`domain/mod.rs` 的 `pub mod llm_json;` 在前一个提交里已经加过了。**只 add 这两个文件**，不许 `git add -A`，`target_review/` 与 `src-tauri/.mut/` 都不许 add。）

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
fix(domain): 抠 JSON 的公共件修掉围栏重叠时的 panic，并收紧剥围栏的启发式
```

---

## Task 2：`domain/prompt_version.rs` —— `spec` 解析 + 版本 CRUD + 激活

**Files:**
- Create: `src-tauri/src/domain/prompt_version.rs`
- Modify: `src-tauri/src/domain/mod.rs`
- Modify: `src-tauri/src/domain/test_support.rs`

- [ ] **Step 1：写 `domain/prompt_version.rs`（连测试一起）**

> **复审整改清单（本任务被代码质量审查提过一轮，以下 6 条是要点，
> 代码块以仓库为准——`Create:` 标记的文件由 `tools/sync_plan_code.py`
> 在写模式里从仓库同步回来）**：
>
> 1. **错误文案必须区分「查无此行」与「数据库出错」**——
>    `get` 不能把两者都报成「提示词版本不存在」：
>    数据库正忙时用户看到的是「这个版本没了」，会以为自己的版本被删了。
>    照 `domain/ip_profile.rs:105-111` 的成例分开判
>    （`QueryReturnedNoRows` → 「提示词版本不存在」，
>    其余 → `format!("读取提示词版本失败: {}", brief_db_error(&e))`）。
> 2. **本模块所有 SQL 失败都走 `infra::db::brief_db_error`**，
>    不许再自己造一句笼统的「读取提示词版本失败」——
>    `brief_db_error` 才分得出「数据库正忙」「引用的数据不存在或已被删除」
>    「数据已存在（重复）」。**注意冒号是半角 + 一个空格**。
> 3. **`list` / `get` / `active` 三处重复的 SELECT 与行映射要抽出来**——
>    照 `domain/article.rs` 的成例：一个 `const COLUMNS: &str` +
>    一个 `fn row_to_version(row: &rusqlite::Row<'_>) -> rusqlite::Result<PromptVersion>`，
>    三处查询都用 `format!("SELECT {COLUMNS} FROM prompt_version ...")`。
>    列顺序改一次要改三处，少改一处就是「某个查询少读一列」的静默 bug。
> 4. **每个有取舍的选择都要写清楚取舍**——
>    `activate` 的事务为什么用 `unchecked_transaction()`（收 `&DbConn` 而不是 `&mut`）、
>    为什么不需要 `IMMEDIATE`（两条 UPDATE 之间没有「先读后写」的升级路径），
>    都要有注释说清楚。
> 5. **注释必须说真话**：
>    - 模块文档里 `body` 那行要标明「**S7 Task 5 接线**」——
>      到本任务为止 `body` **没有**接进任何提示词，
>      `domain/prompt.rs` 的 `HISTORY_TEMPLATE` 仍然只有「上一周期反馈指令」。
>      仓库的既有写法是会标明的（`domain/prompt.rs:25-28`：「S7 接提示词版本时再加」）。
>    - 「版本名按已有数量顺延」要写明前提「**本切片不删版本**」——
>      一旦支持删除，条数会回退，新版本会与旧版本重名。
>    - `activate` 的文档要补一句「**回滚就是启用旧版本**」——
>      本模块**没有**单独的 `rollback` 函数。
>    - 「同时只有一个生效版本」那句不要说成「DB 层保证」——
>      DB **没有**部分唯一索引，保证来自 `activate()` 这条唯一写路径 +
>      两条 UPDATE 在**同一个事务**里。
>    - `body` 与 `spec` **没有长度上限**这件事要写清楚（登记成推迟项），
>      别让读者以为已经有上限了。
> 6. **测试造数走 `domain::test_support.rs`**，不许调生产函数
>    `ip_profile::save` 造数（那是生产路径，将来它一变，
>    这个测试失败的原因就变成「人设保存失败」而不是「版本行为不对」）。

创建 `src-tauri/src/domain/prompt_version.rs`：

```rust
//! 提示词版本：一套**生效的写作指令**，可切换、可回滚。
//!
//! **版本里存两样东西**：
//! - `body`：自然语言指令（**S7 Task 5 已接线**——它进 `domain/prompt.rs` 的
//!   `HISTORY_TEMPLATE` **第二行**「生效版本指令」）；
//! - `spec`：结构化参数（字数区间、结构模板），**JSON 文本**。
//!
//! **`spec` 解析失败必须报错，不许静默退回默认值**——
//! `domain/prompt.rs` 的注释早就写明了这个担心：
//! 「用户改了提示词版本却看不到任何变化，且没有任何测试会红」。
//!
//! **同时只有一个生效版本**：激活时在一个事务里
//! 先把该人设的所有版本置 0、再把目标置 1——不靠应用层自觉。
//!
//! **但这不是数据库层给的保证**：`prompt_version` 表**没有**部分唯一索引
//! （`001_init.sql` 里只有普通索引 `idx_prompt_ip`），
//! 保证来自 **`activate()` 这条唯一的写路径** +
//! 那两条 UPDATE 在**同一个事务**里。
//!
//! **`body` 与 `spec` 都没有长度上限**（推迟项）：两者都会原样进提示词，
//! 超长会撑爆上下文——本切片不做长度校验。

use crate::infra::db::{brief_db_error, DbConn};
use crate::models::PromptVersion;
use rusqlite::params;

/// 版本表的列（**三处查询共用**）。
///
/// **为什么抽出来**：列顺序（或列集合）改一次要改三处，
/// 少改一处就是「某个查询少读一列」的静默 bug。
const COLUMNS: &str = "id, ip_id, version, body, spec, is_active, created_at";

/// 版本的**结构化参数**。
///
/// **键名用 camelCase**：前端用 `JSON.stringify` 拼出来，与实体模型的口径一致。
///
/// **`deny_unknown_fields`**：键名拼错（`wordrange`）必须报错——
/// 放过它的话，用户改了参数却什么都没发生，且没有任何测试会红。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptSpec {
    /// 字数区间（如「1200-2000 字」）。`None` = 用默认值。
    #[serde(default)]
    pub word_range: Option<String>,
    /// 结构模板（如「标题 + 3-5 个小节 + 结尾互动段」）。`None` = 用默认值。
    #[serde(default)]
    pub structure: Option<String>,
}

impl PromptSpec {
    /// 这个 spec **有没有**给出任何一项参数。
    ///
    /// **「没给」不等于「给错了」**：字段没写 = 用默认值（由 `domain::prompt` 决定）；
    /// 字段写错了 = 解析阶段就报错。两件事不许混。
    pub fn is_empty(&self) -> bool {
        self.word_range.is_none() && self.structure.is_none()
    }
}

/// 解析 `spec` 文本。
///
/// **空 / 没有这一列 → 空的 spec**（两个字段都 `None`，用默认值）。
///
/// **不是合法 JSON → 报错**（不许静默退回默认）。
/// **英文原文只进 `tracing`**，用户看到的是一句中文。
///
/// **键名拼错也走这一条文案**（说不太准：「不是合法 JSON」这说法对拼错的键名不严格，
/// 但键名拼错时 JSON **是**合法的、只是键不对）。前端用 `JSON.stringify` 拼参数、
/// 用户不手写，这条路径用户基本看不到，不值得为它单开一句文案。
pub fn parse_spec(raw: Option<&str>) -> Result<PromptSpec, String> {
    let Some(text) = raw else {
        return Ok(PromptSpec::default());
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(PromptSpec::default());
    }
    // **把错误类型钉死成 `serde_json::Error`**：`from_str` 的错误类型本来就固定，
    // 但**不写这个标注**，把右值换成 `Ok(PromptSpec::default())`
    // （=「静默退回默认值」，本模块最该防的坏法）就**编不过**——`e` 的类型推不出来。
    // 写上它，那个变异就能写成一行，变异验证才做得动。
    let parsed: Result<PromptSpec, serde_json::Error> = serde_json::from_str::<PromptSpec>(trimmed);
    parsed.map_err(|e| {
        tracing::warn!(error = %e, "解析提示词版本参数失败");
        "提示词版本的参数格式不对: 请检查是不是合法的 JSON".to_string()
    })
}

/// 行 → 实体（按列名取值）。
fn row_to_version(row: &rusqlite::Row<'_>) -> rusqlite::Result<PromptVersion> {
    Ok(PromptVersion {
        id: row.get("id")?,
        ip_id: row.get("ip_id")?,
        version: row.get("version")?,
        body: row.get("body")?,
        spec: row.get("spec")?,
        is_active: row.get::<_, i64>("is_active")? != 0,
        created_at: row.get("created_at")?,
    })
}

/// 列出这个人设下的所有版本（**按 id 升序**——id 随创建递增，
/// 所以看起来就是 `v1`、`v2` 的顺序）。
pub fn list(conn: &DbConn, ip_id: i64) -> Result<Vec<PromptVersion>, String> {
    let sql = format!("SELECT {COLUMNS} FROM prompt_version WHERE ip_id = ?1 ORDER BY id ASC");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备查询提示词版本失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![ip_id], row_to_version)
        .map_err(|e| format!("查询提示词版本失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取提示词版本的一行失败: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 读一个版本。**不存在就报错**（不返回 `None`）。
///
/// **「查无此行」与「数据库出错」必须分开**：
/// 数据库正忙时若也报成「提示词版本不存在」，用户会以为自己的版本被删了。
pub fn get(conn: &DbConn, id: i64) -> Result<PromptVersion, String> {
    let sql = format!("SELECT {COLUMNS} FROM prompt_version WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备查询提示词版本失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_version)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "提示词版本不存在".to_string(),
            other => format!("读取提示词版本失败: {}", brief_db_error(&other)),
        })?;
    Ok(row)
}

/// 这个人设**当前生效**的版本。**没有就返回 `None`**（不是错误）。
pub fn active(conn: &DbConn, ip_id: i64) -> Result<Option<PromptVersion>, String> {
    let sql = format!(
        "SELECT {COLUMNS} FROM prompt_version WHERE ip_id = ?1 AND is_active = 1 ORDER BY id ASC LIMIT 1"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备查询生效版本失败: {}", brief_db_error(&e)))?;
    let mut rows = stmt
        .query_map(params![ip_id], row_to_version)
        .map_err(|e| format!("查询生效版本失败: {}", brief_db_error(&e)))?;
    match rows.next() {
        Some(row) => Ok(Some(row.map_err(|e| {
            format!("读取生效版本的一行失败: {}", brief_db_error(&e))
        })?)),
        None => Ok(None),
    }
}

/// 新建一个版本（**不激活**——激活是另一件事，由人决定）。
///
/// **`spec` 先解析再插**：参数坏了就**不落库**，
/// 否则库里会留下一条永远启用不了的版本。
pub fn create(
    conn: &DbConn,
    ip_id: i64,
    body: &str,
    spec: Option<&str>,
) -> Result<PromptVersion, String> {
    let parsed = parse_spec(spec)?;
    let body = body.trim().to_string();
    if body.is_empty() && parsed.is_empty() {
        return Err("提示词版本不能是空的: 请至少写一条指令或改一项参数".to_string());
    }
    // **空白 spec 归一成 NULL**：存空串会让「没给参数」与「给了空参数」分不清。
    let spec_text: Option<&str> = match spec {
        Some(s) if s.trim().is_empty() => None,
        other => other,
    };
    // **版本名按已有数量顺延**：`v1`、`v2`……
    //
    // **前提是「本切片不删版本」**：一旦支持删除，条数会回退，
    // 新版本的名字会与旧版本重名。
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM prompt_version WHERE ip_id = ?1",
            params![ip_id],
            |row| row.get(0),
        )
        .map_err(|e| format!("统计提示词版本数量失败: {}", brief_db_error(&e)))?;
    let version = format!("v{}", count + 1);
    // **不写 created_at**：交给 DB 的默认值填。
    conn.execute(
        "INSERT INTO prompt_version(ip_id, version, body, spec) VALUES (?1, ?2, ?3, ?4)",
        params![ip_id, version, body, spec_text],
    )
    .map_err(|e| format!("写入提示词版本失败: {}", brief_db_error(&e)))?;
    let id = conn.last_insert_rowid();
    get(conn, id)
}

/// 启用一个版本（**同一个人设下，原来生效的那个自动失效**）。
///
/// **回滚就是启用旧版本**——本模块**没有**单独的 `rollback` 函数：
/// 旧版本一直留着，启用它就是回去。
///
/// **参数坏了不许启用**——启用它等于让生成用一份「看不懂」的参数，
/// 而那会在**几分钟后**（生成时）才炸，用户根本想不出是自己启用了什么。
pub fn activate(conn: &DbConn, id: i64) -> Result<PromptVersion, String> {
    let v = get(conn, id)?;
    parse_spec(v.spec.as_deref())?;
    // **事务取舍**：用 `unchecked_transaction()`——它收 `&Connection`，
    // 不必把连接借成 `&mut`（这里拿到的是 `&DbConn`，借不出 `&mut`）。
    //
    // **为什么不需要 IMMEDIATE**：这两条 UPDATE 之间没有「先读后写」的升级路径——
    // 事务里第一条语句就是写，撞不到 `SQLITE_BUSY_SNAPSHOT`
    // （那是「读事务读到旧快照、升级写锁时别人已提交」才会撞的）。
    //
    // **`Drop` 会回滚**：第二条 UPDATE 失败时 `tx` 被 drop → 自动 ROLLBACK，
    // 不会出现「全都失效了、新的还没生效」的中间态。
    //
    // **这条原子性目前没有用例钉住**：要区分「有事务」与「无事务」，
    // 得让**第二条** UPDATE 单独失败——没有便宜的注入点
    // （别的连接持写锁时第一条也会先失败，两种写法表现一样）。
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("开启事务失败: {}", brief_db_error(&e)))?;
    tx.execute(
        "UPDATE prompt_version SET is_active = 0 WHERE ip_id = ?1",
        params![v.ip_id],
    )
    .map_err(|e| format!("把旧版本置为失效失败: {}", brief_db_error(&e)))?;
    tx.execute(
        "UPDATE prompt_version SET is_active = 1 WHERE id = ?1",
        params![v.id],
    )
    .map_err(|e| format!("启用提示词版本失败: {}", brief_db_error(&e)))?;
    tx.commit()
        .map_err(|e| format!("提交事务失败: {}", brief_db_error(&e)))?;
    get(conn, v.id)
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

    /// 造一个人设，返回它的 id。
    ///
    /// **为什么走 `domain::test_support` 而不是生产函数 `ip_profile::save`**：
    /// 生产路径将来一改（加校验、改字段），这个测试失败的原因就变成
    /// 「人设保存失败」而不是「版本行为不对」——排错方向被带偏。
    fn seed_ip(c: &DbConn) -> i64 {
        crate::domain::test_support::insert_ip_profile(c).expect("插入人设")
    }

    #[test]
    fn an_absent_spec_parses_into_an_empty_parameter_set() {
        let spec = parse_spec(None).expect("解析");
        assert!(spec.is_empty(), "没有 spec 时不该有任何参数");
    }

    #[test]
    fn a_spec_with_parameters_parses_into_them() {
        let spec = parse_spec(Some(
            r#"{"wordRange": "800 字", "structure": "只有开头"}"#,
        ))
        .expect("解析");
        assert_eq!(spec.word_range.as_deref(), Some("800 字"));
        assert_eq!(spec.structure.as_deref(), Some("只有开头"));
        assert!(!spec.is_empty());
    }

    #[test]
    fn a_spec_that_is_not_valid_json_is_refused() {
        let err = parse_spec(Some("{这不是 JSON")).expect_err("应该报错");
        assert!(err.contains("提示词版本的参数格式不对"));
    }

    #[test]
    fn a_spec_with_a_misspelled_key_is_refused() {
        // **拼错的键名必须报错**：放过它的话，用户改了参数却什么都没发生。
        let err = parse_spec(Some(r#"{"wordrange": "800 字"}"#)).expect_err("应该报错");
        assert!(err.contains("提示词版本的参数格式不对"));
    }

    #[test]
    fn a_spec_with_one_field_leaves_the_other_empty() {
        let spec = parse_spec(Some(r#"{"wordRange": "800 字"}"#)).expect("解析");
        assert_eq!(spec.word_range.as_deref(), Some("800 字"));
        assert!(spec.structure.is_none(), "没写的字段是「没给」，不是「空串」");
        assert!(!spec.is_empty());
    }

    #[test]
    fn a_new_version_is_not_active_by_default() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let v = create(&c, ip_id, "开头直接给结论", None).expect("新建");
        assert!(!v.is_active);
        assert_eq!(v.version, "v1");
        assert!(v.created_at.is_some(), "创建时间应由数据库默认值填上");
        drop(dir);
    }

    #[test]
    fn a_version_with_neither_body_nor_spec_is_refused() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let err = create(&c, ip_id, "   ", None).expect_err("应该报错");
        assert!(err.contains("提示词版本不能是空的"));
        drop(dir);
    }

    #[test]
    fn activating_a_version_deactivates_the_other_one() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let v1 = create(&c, ip_id, "第一条", None).expect("新建");
        let v2 = create(&c, ip_id, "第二条", None).expect("新建");

        activate(&c, v1.id).expect("启用");
        assert!(active(&c, ip_id).expect("读生效版本").expect("有生效版本").id == v1.id);
        assert!(!get(&c, v2.id).expect("读版本").is_active);

        // **切回旧版本就是回滚**
        activate(&c, v2.id).expect("启用");
        assert!(active(&c, ip_id).expect("读生效版本").expect("有生效版本").id == v2.id);
        assert!(!get(&c, v1.id).expect("读版本").is_active);
        drop(dir);
    }

    #[test]
    fn activating_a_version_only_affects_its_own_profile() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip1 = seed_ip(&c);
        let ip2 = seed_ip(&c);
        let a = create(&c, ip1, "甲的", None).expect("新建");
        let b = create(&c, ip2, "乙的", None).expect("新建");
        activate(&c, a.id).expect("启用");
        // **甲已经生效了**——这时再启用乙，甲**不能**被带走。
        // **只断言「乙没生效」是抓不住 bug 的**（乙本来就没生效过）；
        // 必须先让甲生效，再启用乙，然后断言甲**仍然**生效。
        activate(&c, b.id).expect("启用");
        assert!(get(&c, a.id).expect("读版本").is_active, "启用乙不该动到甲");
        assert!(get(&c, b.id).expect("读版本").is_active);
        assert_eq!(
            active(&c, ip1).expect("读生效版本").expect("有生效版本").id,
            a.id
        );
        assert_eq!(
            active(&c, ip2).expect("读生效版本").expect("有生效版本").id,
            b.id
        );
        drop(dir);
    }

    #[test]
    fn a_version_with_a_broken_spec_cannot_be_activated() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let v = create(&c, ip_id, "指令", None).expect("新建");
        // **绕过 create 直接写坏参数**（模拟库里已有的坏行）。
        // **造数 SQL 归 `domain::test_support.rs`**——测试里不许直接写 SQL。
        crate::domain::test_support::set_prompt_version_spec(&c, v.id, "{坏掉的")
            .expect("写坏参数");
        let err = activate(&c, v.id).expect_err("应该报错");
        assert!(err.contains("提示词版本的参数格式不对"));
        drop(dir);
    }

    #[test]
    fn list_returns_the_versions_of_one_profile_in_creation_order() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip1 = seed_ip(&c);
        let ip2 = seed_ip(&c);
        create(&c, ip1, "第一条", None).expect("新建");
        create(&c, ip1, "第二条", None).expect("新建");
        create(&c, ip1, "第三条", None).expect("新建");
        create(&c, ip2, "别人设的", None).expect("新建");

        let mine = list(&c, ip1).expect("读版本列表");
        // **只含这个人设自己的版本**——别把别人设的也列进来。
        assert_eq!(mine.len(), 3, "列表里不该有别人设的版本");
        // **顺序是创建顺序**（列表按 id 升序，id 随创建递增）。
        let names: Vec<&str> = mine.iter().map(|v| v.version.as_str()).collect();
        assert_eq!(names, vec!["v1", "v2", "v3"]);
        // **版本名按已有数量顺延**——这一条也顺手钉死。
        let ids: Vec<i64> = mine.iter().map(|v| v.id).collect();
        assert!(ids[0] < ids[1] && ids[1] < ids[2], "版本应按 id 升序");
        drop(dir);
    }

    #[test]
    fn a_profile_with_no_active_version_has_none() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        create(&c, ip_id, "建了但不启用", None).expect("新建");
        // **「没有生效版本」是正常状态，不是错误**——
        // 文档明写 `active` 返回 `Ok(None)`。
        assert!(
            active(&c, ip_id).expect("读生效版本").is_none(),
            "没人启用过就该是 None"
        );
        drop(dir);
    }

    #[test]
    fn a_blank_spec_parses_into_an_empty_parameter_set() {
        // **空白串 = 没给参数**，不是错误——
        // 文档明写「空 / 没有这一列 → 空的 spec」。
        let spec = parse_spec(Some("   ")).expect("解析");
        assert!(spec.is_empty(), "空白 spec 不该解析出任何参数");
    }

    #[test]
    fn a_version_with_a_broken_spec_is_never_written() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let err = create(&c, ip_id, "指令", Some("{坏掉的")).expect_err("应该报错");
        assert!(err.contains("提示词版本的参数格式不对"));
        // **参数坏了就不许落库**——库里不能留下一条永远启用不了的版本。
        assert!(
            list(&c, ip_id).expect("读版本列表").is_empty(),
            "参数坏了不该写进库"
        );
        drop(dir);
    }

    #[test]
    fn a_version_with_only_parameters_and_no_body_is_allowed() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        // **空 body 允许**：那种版本只改参数、不改指令。
        let v = create(&c, ip_id, "  ", Some(r#"{"wordRange": "800 字"}"#)).expect("新建");
        assert_eq!(v.body, "");
        assert!(!v.is_active, "新建的版本默认不生效");
        drop(dir);
    }

    #[test]
    fn a_blank_spec_is_stored_as_null() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let v = create(&c, ip_id, "指令", Some("   ")).expect("新建");
        // **空白 spec 存成 NULL**（不是空串）：存空串会让「没给参数」
        // 与「给了空参数」分不清——前端拿到的分别是 `null` 与 `""`。
        assert_eq!(v.spec, None, "空白 spec 该存成 NULL");
        drop(dir);
    }

    #[test]
    fn a_missing_version_says_so_in_chinese() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let err = get(&c, 9999).expect_err("应该报错");
        // **「查无此行」要说「不存在」**：数据库正忙时若也说「不存在」，
        // 用户会以为自己的版本被删了——这两条文案必须分开。
        assert!(err.contains("提示词版本不存在"), "文案不对: {err}");
        drop(dir);
    }
}
```

- [ ] **Step 2：在 `domain/mod.rs` 里加模块声明**

```rust
pub mod prompt_version;
```

- [ ] **Step 3：在 `domain/test_support.rs` 里加一个造数函数**

**测试里不许直接写 SQL**——造数 SQL 归 `test_support.rs`。

在 `src-tauri/src/domain/test_support.rs` 里加：

```rust
/// 改一个提示词版本的参数（**造「参数坏了的版本」用**）。
///
/// **为什么单独一个函数**：`create` 走的是「先解析再插」，
/// 插进去的参数一定是好的——要造一条**坏行**，只能绕过它直接改。
pub fn set_prompt_version_spec(
    conn: &rusqlite::Connection,
    id: i64,
    spec: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE prompt_version SET spec = ?1 WHERE id = ?2",
        params![spec, id],
    )
    .map_err(|e| fail(&e, "改测试提示词版本参数失败"))?;
    Ok(())
}
```

- [ ] **Step 4：跑测试**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1 prompt_version
```

期望：17 条用例全绿。

- [ ] **Step 5：变异验证（每条用例一次，共 17 处）**

流程固定：把生产文件 `cp` 到 `src-tauri/.mut/`（**`cp`，不许 `cp -p`**）→ 改坏 → 跑 `cargo test -j 1 prompt_version` → **确认 cargo 输出里出现 `Compiling ip-desk v0.1.0`** → 确认**指定的那条用例变红** → 用 `cp` 还原（**当前 mtime**）→ `cmp` 逐字节比对 → 重跑确认全绿。

**不许删断言让测试变绿**，**不许改测试**。

| # | 目标用例 | 变异 |
|---|---|---|
| 1 | `an_absent_spec_parses_into_an_empty_parameter_set` | `PromptSpec::is_empty` 里的 `self.word_range.is_none() && self.structure.is_none()` → `false` |
| 2 | `a_spec_with_parameters_parses_into_them` | 删掉 `PromptSpec` 上的 `#[serde(rename_all = "camelCase")]` |
| 3 | `a_spec_that_is_not_valid_json_is_refused` | `parse_spec` 里的 `serde_json::from_str::<PromptSpec>(trimmed)` → `Ok(PromptSpec::default())`（**静默退回默认**） |
| 4 | `a_spec_with_a_misspelled_key_is_refused` | 删掉 `PromptSpec` 上的 `deny_unknown_fields` |
| 5 | `a_spec_with_one_field_leaves_the_other_empty` | 把 `structure` 字段的 `#[serde(default)]` 换成 `#[serde(deserialize_with = "require_structure")]`（并加一个 `require_structure` helper，让**缺字段变成必填**） |
| 6 | `a_new_version_is_not_active_by_default` | `create` 里的 `format!("v{}", count + 1)` → `format!("v{}", count)` |
| 7 | `a_version_with_neither_body_nor_spec_is_refused` | 删掉 `create` 里 `if body.is_empty() && parsed.is_empty() { return Err(...) }` 整块 |
| 8 | `activating_a_version_deactivates_the_other_one` | 删掉 `activate` 里第一条 `UPDATE ... SET is_active = 0 WHERE ip_id = ?1` |
| 9 | `activating_a_version_only_affects_its_own_profile` | 把那条 `UPDATE` 的 `WHERE ip_id = ?1` 改成 `WHERE 1 = 1`（**去掉了人设过滤**） |
| 10 | `a_version_with_a_broken_spec_cannot_be_activated` | 删掉 `activate` 里的 `parse_spec(v.spec.as_deref())?;` |
| 11 | `list_returns_the_versions_of_one_profile_in_creation_order` | `list` 里的 `ORDER BY id ASC` → `ORDER BY id DESC` |
| 12 | `a_profile_with_no_active_version_has_none` | `active` 里的 `None => Ok(None)` → `None => Err("没有生效版本".to_string())` |
| 13 | `a_blank_spec_parses_into_an_empty_parameter_set` | 删掉 `parse_spec` 里 `if trimmed.is_empty() { return Ok(PromptSpec::default()); }` 整块 |
| 14 | `a_version_with_a_broken_spec_is_never_written` | 把 `create` 里的 `let parsed = parse_spec(spec)?;` → `let parsed = parse_spec(spec).unwrap_or_default();`（**坏参数被静默吞掉，照样落库**） |
| 15 | `a_version_with_only_parameters_and_no_body_is_allowed` | `create` 里的 `if body.is_empty() && parsed.is_empty()` → `body.is_empty() \|\| parsed.is_empty()` |
| 16 | `a_missing_version_says_so_in_chinese` | `get` 里 `rusqlite::Error::QueryReturnedNoRows => "提示词版本不存在".to_string()` 这一支 → `other => format!("读取提示词版本失败: {}", brief_db_error(&other))`（让「查无此行」也落进 `brief_db_error`，文案变成「记录不存在」） |
| 17 | `a_blank_spec_is_stored_as_null` | 删掉 `create` 里归一化空白 spec 的那三行（`let spec_text: Option<&str> = match spec { ... };`），让空白 spec 原样落库成空串 |

**第 16 条为什么不是「删掉那一支」**：`match e` 少了分支会**编不过**——
编不过的变异证明不了任何东西。所以把那一条**换成** `other =>` 那一支
（`other` 兜住全部错误，包括「查无此行」），文案从「提示词版本不存在」变成
「读取提示词版本失败: 记录不存在」，断言里的「提示词版本不存在」不见了，用例照样打红。

**第 17 条为什么必须加**（代码质量复审新发现）：
「空白 spec 存成 NULL」是**这轮整改新引入的行为**，原先 16 条用例没有一条钉住它——
把归一化那三行删掉，库里存的就是空串，**16 条用例照样全绿**。
而前端 Task 7 拿到的 `spec` 是 `null` 还是 `""`，正是这条归一化要解决的事；
不钉住它，下一个人「顺手简化」掉，前端就悄悄回到「分不清」的状态。

**第 11–16 条为什么必须加**：第 1–10 条是**第一轮实现**的用例，
但质量审查逐条核过之后发现：**有 6 处「改坏生产代码、10 条用例照样全绿」的洞**——
也就是「断言了但抓不住」的存活变异。六处分别是：

- `list` **一条用例都没有**（它是这个模块对外的列表接口，却完全没被执行过）；
- `active` 返回 `None` 的分支没测（文档明写「没有就返回 `None`，不是错误」，
  契约与实现之间没有任何用例）；
- `parse_spec(Some("   "))`（空白串）没测（文档明写「空 / 没有这一列 → 空的 spec」）；
- `create` 的「参数坏了不落库」没测（文档明写「`spec` 先解析再插」，
  把 `parse_spec` 挪到 INSERT 之后，库里会留下一条永远启用不了的版本，全绿）；
- 「body 空但 spec 有值 → 允许创建」没测（计划书决策表明写「空 body 允许」，
  改成 `||` 之后「只改参数不改指令」的版本就建不出来了，全绿）；
- 「查无此行」与「数据库出错」两条文案没分开（`get` 把两者都报成
  「提示词版本不存在」——数据库正忙时用户以为自己的版本被删了）。

**第 16 条是那道「必改」的回归钉子**：改完之后必须有一条用例
明确说「查无此行时用户看到的是『提示词版本不存在』」。

**第 14 条为什么不是「把 `parse_spec` 挪到 INSERT 之后」**：
那一挪**编不过**——空检查 `body.is_empty() && parsed.is_empty()` 要用解析结果，
挪走了就没有 `parsed` 可用了。**语义等价的单点变异**是
`parse_spec(spec)?` → `parse_spec(spec).unwrap_or_default()`：
坏参数被静默吞掉 → 空检查放行 → 照样落库，
库里留下一条永远启用不了的版本——正是那条用例要挡的事。

**「变异了但没被抓住」等于没做变异验证**——第 11–16 条就是为了把这六个洞堵上。

**第 3、4 条为什么必须都在**：两条都指向 `parse_spec` 的同一处，但它们钉的是**两件不同的事**——第 3 条钉「不是合法 JSON 要报错」，第 4 条钉「键名拼错要报错」。只改一处（例如只把 `from_str` 换成默认值）只能抓住其中一条。

**第 5 条为什么不能写成「删掉 `#[serde(default)]`」**：**serde 本来就把 `Option<T>` 字段当可缺失**——
字段没写时，serde 直接给 `None`，**那个标注是多余的**。
所以「删掉它」是个**空变异**：改完测试照样全绿，等于什么都没验。
（这不代表 `#[serde(default)]` 有害——它留着是保险，但**它扛不住任何变异**。）
要让「缺字段 = 报错」真的生效，只能让字段**不再是可缺失的**：
换成 `#[serde(deserialize_with = "...")]`，缺字段就会报错。

**第 9 条为什么那样设计**：只断言「另一个人设的版本没生效」是**抓不住 bug** 的（它本来就没生效过）。所以那条用例是**先让甲生效、再启用乙**，然后断言**甲仍然生效**——去掉人设过滤的变异才会被抓住。

- [ ] **Step 6：提交**

```bash
git add src-tauri/src/domain/prompt_version.rs src-tauri/src/domain/mod.rs src-tauri/src/domain/test_support.rs
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
feat(domain): 提示词版本——spec 解析、版本 CRUD、激活与回滚
```

## Task 3：`domain/feedback.rs` —— 周期统计 + 复盘提示词 + 解析 + 落库

**Files:**
- Create: `src-tauri/src/domain/feedback.rs`
- Modify: `src-tauri/src/domain/mod.rs`
- Modify: `src-tauri/src/models.rs`（`FeedbackDigest.top_topics` / `bad_topics` 改成 `Option<Vec<String>>`）
- Modify: `src-tauri/src/domain/test_support.rs`（加造发布数据与复盘摘要的函数）

> **五条仓库约定（Task 2 的代码质量审查挑出来的，本任务一开始就照着做，
> 免得再返工一轮）**：
>
> 1. **SQL 失败一律走 `infra::db::brief_db_error`**——
>    仓库里**每一个**做 SQL 的 domain 模块都走它
>    （`article.rs` 21 处、`comment.rs` 20 处、`source_config.rs` 15 处、
>    `material.rs` 13 处、`ip_profile.rs` 13 处、`task_run.rs` 12 处、
>    `publish_record.rs` 12 处）。它分得出「数据库正忙，请稍后重试」
>    「引用的数据不存在或已被删除」「数据已存在（重复）」——
>    自己造一句笼统的「统计复盘数据失败」等于把这些信息全丢了。
>    **冒号是半角 + 一个空格**：`format!("统计复盘数据失败: {}", brief_db_error(&e))`。
>    （**serde 的错误不走它**——它只吃 `rusqlite::Error`，
>    `serde_json` 的失败保留一句干净的中文。）
> 2. **「没有这一行」与「数据库出错」是两条文案**——
>    照 `domain/ip_profile.rs:105-111` 的成例分开判：
>    `QueryReturnedNoRows` → 「复盘摘要不存在」，
>    其余 → `format!("读取复盘摘要失败: {}", brief_db_error(&e))`。
>    混成一条的话，数据库正忙时用户会以为自己的复盘被删了。
> 3. **`get_by_period` 与 `list` 的重复 SELECT 与行映射要抽出来**——
>    一个 `const DIGEST_COLUMNS: &str` + 一个
>    `fn row_to_digest(row: &rusqlite::Row<'_>) -> rusqlite::Result<FeedbackDigest>`，
>    两处查询都用 `format!("SELECT {DIGEST_COLUMNS} FROM feedback_digest ...")`。
>    列改一次两处一起改（共用同一个常量），
>    而且 `row_to_digest` 是**按列名取值**的——列的顺序变了也不会读错值。
> 4. **测试造数走 `domain::test_support.rs`**——
>    不调生产函数 `ip_profile::save` 造人设
>    （那是生产路径，将来它一变，测试失败的原因就变成「人设保存失败」
>    而不是「复盘行为不对」，排错方向被带偏）。
>
> 5. **造评论时标签只能用库里允许的值**——
>    `comment` 表的三个标签列都有 CHECK 约束：
>    `sentiment IN ('positive','neutral','negative','question')`、
>    `intent IN ('求更新','质疑','纠错','催更','无')`、
>    `topic IN ('选题','深度','观点','干货','标题')`。
>    写一个不在表里的值（比如「求纠错」「吐槽」），INSERT 直接被约束挡下来，
>    测试会红在「建评论」那一步，**不是**红在断言上——那种红查起来最费时间。

> **本轮整改（两轮审查挑出来的，写代码之前先改好）**：
>
> 1. **`latest_directives` 不许把「读行出错」吞成「没有复盘」**——
>    `Ok(row.ok())` 让「数据库正忙」和「还没复盘过」返回同一个值，
>    而且这条错误路径**连一行日志都不留**。改成把两支分开：
>    没有这一行 → `None`；读行失败 → 报错（走 `brief_db_error`）。
>    （这一支**没有用例钉得住**——`directives` 是 `TEXT NOT NULL`，
>    读行失败实际不可达。代码里如实写清楚，别让人以为它被测过。）
> 2. **`list` 的 limit 要夹**——照 `domain/article.rs` 的 `effective_limit`：
>    签名改成 `limit: Option<i64>`，`None` 用 `DEFAULT_LIMIT`（20），
>    超出 `[1, MAX_LIMIT]`（200）的夹到边界。
>    SQLite 里 `LIMIT -1` 是「不限量」，不夹就等于让前端决定拉多少。
> 3. **周期格式错误那条文案里不许两种冒号并存**——
>    原来写成「例：2026-12-18~2026-12-24」，半角 `": "` 与全角 `"："` 混在一条消息里，
>    改成「例如 2026-12-18~2026-12-24」。
> 4. **三组标签分布的 SQL 要带 `ORDER BY`**——
>    只靠 Rust 那边的稳定排序，并列时的先后取决于 SQLite 的 `GROUP BY` 输出顺序，
>    那不是承诺过的顺序。SQL 里排一次（条数降序、标签升序），Rust 再排一次，
>    两处口径一致，并列也可复现。
> 5. **注释里的理由要说准**：
>    - 「JOIN 之后再 GROUP 会把评论数放大」**说反了**——被 JOIN 放大的是
>      **每篇文章的浏览量合计**（一条发布记录被复制成「评论条数」行），
>      评论条数本身不会因 JOIN 而放大。拆成两条 SQL 是为了不让浏览量被放大。
>    - `decode_topics` 的文档写「读不出来就当空列表」，代码返回的是 `None`
>      不是 `Some(vec![])`——改成「当没有话题」。
> 6. **模块文档补两句**：`published` 数的是**发布记录**不是文章；
>    周期排序实际按 `period` 的**起始日**（周期文本的字典序）。
> 7. **已有那条用例的断言要补全**：`the_best_articles_are_totalled_per_article`
>    现在只断言了篇数与第 0 篇的标题/阅读，
>    第 1 篇的阅读数与两篇的点赞数都没断言——**只加不减**。
>
> **新增的 10 条用例（造数与断言照这张表，别自己发挥）**：
>
> | 用例 | 造数 | 断言 |
> |---|---|---|
> | `a_digest_only_counts_the_given_profile` | 两个 profile（`insert_ip_profile_with` 各建一个）；甲人设一篇文章一条发布记录、阅读 100；乙人设一篇文章一条发布记录、阅读 **999**（故意更大，好让乙那篇挤进「表现最好的三篇」） | `published == 1`、`views == 100`、`top_articles.len() == 1` 且第 0 篇是甲那篇 |
> | `an_article_keeps_its_own_comment_count` | 一篇文章、两个平台各一条发布记录（阅读 100 与 50）、**每条记录各挂一条评论** | `top_articles[0].comments == 2`、`stats.comments == 2` |
> | `only_the_three_best_articles_are_returned` | 四篇文章，阅读 400 / 300 / 200 / 100 | `top_articles.len() == 3`，标题依次是 400、300、200 那三篇 |
> | `articles_with_the_same_reads_keep_a_stable_order` | 两篇文章，阅读都是 100 | 第 0 篇是**先建**的那篇（id 小），第 1 篇是后建的 |
> | `one_article_on_two_platforms_counts_as_two_publishes` | 一篇文章、两个平台各一条发布记录 | `published == 2`、`top_articles.len() == 1`（一篇文章还是一篇文章） |
> | `a_digest_with_extra_fields_is_still_readable` | `parse_content` 喂一段**多出字段**的 JSON | 不报错，`summary` 是「整体还行」 |
> | `re_running_the_same_period_keeps_the_first_created_at` | `insert_feedback_digest` 后用 `set_feedback_digest_created_at` 钉成 `2020-01-01 00:00:00`，再 `save` 同一个周期 | 读回的 `created_at` 还是 `2020-01-01 00:00:00` |
> | `a_digest_with_an_empty_topic_list_is_read_as_no_topics` | 一条摘要把话题列表写成空串 `""`，另一条不写（NULL） | 两条读回来 `top_topics` 都是 `None` |
> | `a_period_with_a_bad_end_date_says_so_in_chinese` | `parse_period("2026-12-18~2026/12/24")` | 错误文案里有「复盘周期的结束日期不对」 |
> | `the_list_limit_is_clamped` | 直接调 `effective_limit` | `None` → `DEFAULT_LIMIT`；`Some(0)` 与 `Some(-1)` → `1`；`Some(9999)` → `MAX_LIMIT` |

- [ ] **Step 1：先改 `models.rs` 里的 `FeedbackDigest`**

`src-tauri/src/models.rs` 里把

```rust
    pub top_topics: Option<String>,
    pub bad_topics: Option<String>,
```

改成

```rust
    /// 表现好的话题。**库里那一列是 TEXT，存的是 JSON 数组文本**。
    ///
    /// Rust 侧用 `Vec<String>` 而不是 `String`：
    /// 前端要把它当**列表**渲染（一个话题一个标签），
    /// 拿一整串 JSON 文本去渲染只会显示成 `["话题一","话题二"]`。
    pub top_topics: Option<Vec<String>>,
    /// 表现差的话题。**同上**，库里存 JSON 数组文本。
    pub bad_topics: Option<Vec<String>>,
```

`models.rs` 里那条 `timestamp_fields_are_optional` 测试不受影响（没动时间字段）。

- [ ] **Step 2：写 `domain/feedback.rs`（连测试一起）**

创建 `src-tauri/src/domain/feedback.rs`：

```rust
//! 复盘：把周期内的发布数据与评论标签交给模型解读，产出一条「下一轮该怎么写」的指令。
//!
//! **模型只做解读，不做算数**：条数、阅读、点赞这些数字**由 Rust 侧查好**再写进提示词——
//! 模型算数会把 3 篇说成「很多篇」，而且没人能核对。
//!
//! **周期是一段日期区间**（`YYYY-MM-DD~YYYY-MM-DD`），不是 ISO 周号：
//! 周号对用户没有直观含义，而区间能一眼看懂「复盘的是哪几天」。
//!
//! **按日期部分比较，不按整串比较**：`substr(published_at, 1, 10) BETWEEN 起 AND 止`。
//! 整串比较时 `2026-12-24 10:00:00 > '2026-12-24'`——**区间最后一天会被整段漏掉**。
//!
//! **周期文本必须定宽**（`YYYY-MM-DD`，年份四位、月份与日期各两位）：
//! 周期文本是**排序键**——`list` 与 `latest_directives` 都按 `period` 排，
//! 定宽不成立的话字典序就不是时间序，
//! 唯一索引 `idx_digest_ip_period` 也是**文本**比较，
//! 同一段日期的两种写法会落成两行。
//!
//! **`published` 数的是发布记录，不是文章**：同一篇文章发在两个平台上，
//! 那就是**两次发布**——「发布了多少」是发布记录的事，不是文章的事。
//!
//! **周期排序实际按 `period` 的起始日**：周期文本是 `起始日~结束日`，
//! 字典序排下来就等于按起始日排（**结束日只在两段周期的起始日相同时才参与比较**——
//! 起始日不同的两段周期，字典序先比起始日就分出先后，结束日根本没机会上场）。

use chrono::{Duration, Local, NaiveDate};
use serde::Deserialize;

use crate::domain::llm_json;
use crate::infra::db::{brief_db_error, DbConn};
use crate::infra::llm::LlmRequest;
use crate::models::FeedbackDigest;

/// 一次复盘用多少 token。
pub const MAX_TOKENS: i64 = 2048;

/// 列表条数默认值。
pub const DEFAULT_LIMIT: i64 = 20;

/// 列表条数上限。
pub const MAX_LIMIT: i64 = 200;

/// 把传入的 limit 夹到 `[1, MAX_LIMIT]`；`None` 用默认条数。
///
/// **为什么要夹**：SQLite 里 `LIMIT -1` 是「不限量」——
/// 不夹就等于让前端决定要拉多少条，一个 `-1` 能把整张表拖回来。
///
/// **`Some(0)` 也夹到 1**：「0 条」在这个列表上没有意义
/// （要问「有没有复盘」有专门的 `latest_directives`），
/// 与仓库其它列表（`domain/article.rs` / `domain/material.rs`）用同一把尺子。
fn effective_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// 默认复盘周期：**最近 7 天**（含今天）。
///
/// **含今天**：复盘的是「刚发出去的那批」，不含今天的话，
/// 用户当天发的文章根本不在这次复盘里。
pub fn default_period() -> String {
    let end = Local::now().date_naive();
    let start = end - Duration::days(6);
    format!("{start}~{end}")
}

/// 判断一段日期文本是不是**定宽**的 `YYYY-MM-DD`，且**每一段都是 ASCII 数字**。
///
/// **为什么要自己校验**：chrono 的 `%Y-%m-%d` **照单全收 1~4 位**——
/// `26-12-20` 会被当成公元 26 年，`2026-1-2` 也能过。
/// 周期文本是**排序键**，定宽不成立的话字典序就不是时间序。
///
/// **为什么还要查「是不是数字」（不只是位宽）**：
/// 位宽查的是**字节数**，而一个汉字占 3 个字节——「：6」正好 4 个字节，
/// 能混过位宽检查，一路走到「回显用户输入」那条路，
/// 错误消息里就带进了全角冒号（**一条消息两种冒号**，违反仓库规矩）。
/// 换个带换行的输入（「2026-1\n-18」里的 `"1\n"` 正好 2 个字节），
/// 消息里还会带进裸换行。
/// **「ABCD-EF-GH」过得了位宽，但它压根不是日期。**
///
/// **只管定宽与数字，不管「是不是个存在的日子」**：
/// 那件事交给 chrono 的解析（`2026-02-30` 解析失败就报错）。
fn is_canonical_date(text: &str) -> bool {
    let Some((year, rest)) = text.split_once('-') else {
        return false;
    };
    let Some((month, day)) = rest.split_once('-') else {
        return false;
    };
    is_ascii_digits(year, 4) && is_ascii_digits(month, 2) && is_ascii_digits(day, 2)
}

/// 一段文本是不是**正好 `n` 个 ASCII 数字**。
///
/// **用字节数就够**：全是 ASCII 数字时，字节数与字符数相等。
fn is_ascii_digits(text: &str, n: usize) -> bool {
    text.len() == n && text.bytes().all(|b| b.is_ascii_digit())
}

/// 解析周期文本，返回（起始日，结束日）。
///
/// **格式必须是 `YYYY-MM-DD~YYYY-MM-DD`**：起始日不晚于结束日。
///
/// **日期必须定宽**（年份四位、月份与日期各两位）——
/// 理由见 [`is_canonical_date`]。
///
/// **日期的两种坏法，文案要分开**：
/// - **格式不对**（位宽不对，或某一段不是数字，如 `2026-1-2`、`：6-12-18`）
///   → 说「请写成 2026-12-18 这样的格式」；
/// - **日子不存在**（写法对、但那天不存在，如 `2026-02-30`）→ 说「不存在」。
///
/// **分成两句不是为了啰嗦**：共用一句的话，
/// **把两条路的文案对调，用户就会收到「格式不对」去改一个格式没问题的日期**。
pub fn parse_period(period: &str) -> Result<(NaiveDate, NaiveDate), String> {
    // **整体先 trim 一次**——其实**是冗余的**：`~` 两边各 trim 一次已经吃干净了，
    // 删掉它行为不变（等价变异，没有用例会红）。
    // 留着是因为「先去掉整体空白」这件事一眼看得见。
    let trimmed = period.trim();
    let Some((from, to)) = trimmed.split_once('~') else {
        return Err("复盘周期的格式不对: 请用「起始日~结束日」，例如 2026-12-18~2026-12-24".to_string());
    };
    let from = from.trim();
    let to = to.trim();
    if !is_canonical_date(from) {
        return Err("复盘周期的起始日期不对: 请写成 2026-12-18 这样的格式（年份四位，月份与日期各两位，且全是数字）".to_string());
    }
    if !is_canonical_date(to) {
        return Err("复盘周期的结束日期不对: 请写成 2026-12-24 这样的格式（年份四位，月份与日期各两位，且全是数字）".to_string());
    }
    let start = NaiveDate::parse_from_str(from, "%Y-%m-%d")
        .map_err(|_| format!("复盘周期的起始日期不存在: {from} 不是一个存在的日子"))?;
    let end = NaiveDate::parse_from_str(to, "%Y-%m-%d")
        .map_err(|_| format!("复盘周期的结束日期不存在: {to} 不是一个存在的日子"))?;
    if start > end {
        return Err("复盘周期的起始日期不能晚于结束日期".to_string());
    }
    Ok((start, end))
}

/// 把一段周期写成规范文本（`起始日~结束日`，定宽）。
///
/// **为什么要有这个出口**：存进去的周期文本必须是规范文本——
/// `save` 与 `get_by_period` 都用它把调用方给的文本归一化，
/// 免得同一段日期落成两种写法。
pub fn format_period(start: NaiveDate, end: NaiveDate) -> String {
    format!("{start}~{end}")
}

/// 周期里的一篇表现最好的文章。
#[derive(Debug, Clone, PartialEq)]
pub struct TopArticle {
    /// 文章标题。
    pub title: String,
    /// 阅读数（这个周期内该文章所有发布记录的合计）。
    pub views: i64,
    /// 点赞数。
    pub likes: i64,
    /// 评论条数。
    pub comments: i64,
}

/// 周期内的统计（**模型看到的全部事实**）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DigestStats {
    /// 发布条数（数的是**发布记录**，不是文章）。
    pub published: i64,
    /// 阅读合计。
    pub views: i64,
    /// 点赞合计。
    pub likes: i64,
    /// 收藏合计。
    pub saves: i64,
    /// 转发合计。
    pub shares: i64,
    /// 涨粉合计。
    pub fans: i64,
    /// 评论条数。
    pub comments: i64,
    /// 阅读最高的三篇。
    pub top_articles: Vec<TopArticle>,
    /// 情感倾向分布（中文标签 → 条数）。
    pub sentiments: Vec<(String, i64)>,
    /// 用户意图分布。
    pub intents: Vec<(String, i64)>,
    /// 话题类型分布。
    pub topics: Vec<(String, i64)>,
}

/// 复盘摘要的列。
///
/// **`get_by_period` 与 `list` 用的是同一个常量**——
/// 列改一次两处一起改，不会「某个查询少读一列」。
/// **`row_to_digest` 按列名取值**（不是按下标），
/// 所以列的**顺序**改了也不会读错值。
const DIGEST_COLUMNS: &str =
    "id, ip_id, period, summary, directives, top_topics, bad_topics, created_at";

/// 把一行读成一条复盘摘要。
fn row_to_digest(row: &rusqlite::Row<'_>) -> rusqlite::Result<FeedbackDigest> {
    Ok(FeedbackDigest {
        id: row.get("id")?,
        ip_id: row.get("ip_id")?,
        period: row.get("period")?,
        summary: row.get("summary")?,
        directives: row.get("directives")?,
        top_topics: decode_topics(row.get("top_topics")?),
        bad_topics: decode_topics(row.get("bad_topics")?),
        created_at: row.get("created_at")?,
    })
}

/// 统计周期内的发布数据与评论标签。
///
/// **发布时间落在周期外的记录不计入**——`published_at` 是 `NULL` 的记录
/// **也算作「不在周期内」**：不知道哪天发的，就不能算进任何一段周期。
///
/// **评论按它所属的发布记录的时间算**：评论没有自己的发布时间列，
/// 只能挂在它那条发布记录上。
pub fn collect_stats(
    conn: &DbConn,
    ip_id: i64,
    start: NaiveDate,
    end: NaiveDate,
) -> Result<DigestStats, String> {
    let from = start.format("%Y-%m-%d").to_string();
    let to = end.format("%Y-%m-%d").to_string();

    let mut stats = DigestStats::default();

    // **总量**：一条发布记录算一条发布。
    {
        let mut stmt = conn
            .prepare(
                "SELECT COUNT(*),
                        COALESCE(SUM(pr.views), 0),
                        COALESCE(SUM(pr.likes), 0),
                        COALESCE(SUM(pr.saves), 0),
                        COALESCE(SUM(pr.shares), 0),
                        COALESCE(SUM(pr.fans), 0)
                 FROM publish_record pr
                 JOIN article a ON a.id = pr.article_id
                 WHERE a.ip_id = ?1
                   AND pr.published_at IS NOT NULL
                   AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3",
            )
            .map_err(|e| {
                tracing::error!(error = %e, "准备统计发布数据失败");
                format!("统计复盘数据失败: {}", brief_db_error(&e))
            })?;
        let row = stmt
            .query_row(rusqlite::params![ip_id, from, to], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })
            .map_err(|e| {
                tracing::error!(error = %e, "统计发布数据失败");
                format!("统计复盘数据失败: {}", brief_db_error(&e))
            })?;
        stats.published = row.0;
        stats.views = row.1;
        stats.likes = row.2;
        stats.saves = row.3;
        stats.shares = row.4;
        stats.fans = row.5;
    }

    // **评论条数**。
    {
        let mut stmt = conn
            .prepare(
                "SELECT COUNT(*)
                 FROM comment c
                 JOIN publish_record pr ON pr.id = c.record_id
                 JOIN article a ON a.id = pr.article_id
                 WHERE a.ip_id = ?1
                   AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3",
            )
            .map_err(|e| {
                tracing::error!(error = %e, "准备统计评论条数失败");
                format!("统计复盘数据失败: {}", brief_db_error(&e))
            })?;
        stats.comments = stmt
            .query_row(rusqlite::params![ip_id, from, to], |r| r.get::<_, i64>(0))
            .map_err(|e| {
                tracing::error!(error = %e, "统计评论条数失败");
                format!("统计复盘数据失败: {}", brief_db_error(&e))
            })?;
    }

    // **三组标签的分布**。
    stats.sentiments = label_distribution(conn, ip_id, &from, &to, SENTIMENT_SQL)?;
    stats.intents = label_distribution(conn, ip_id, &from, &to, INTENT_SQL)?;
    stats.topics = label_distribution(conn, ip_id, &from, &to, TOPIC_SQL)?;

    // **阅读最高的三篇**。
    stats.top_articles = top_articles(conn, ip_id, &from, &to)?;

    Ok(stats)
}

/// 查一组标签的分布。
///
/// **`sql` 是本文件里的三个常量之一**，不是用户输入——
/// 列名要拼进 SQL，所以不许拿外部字符串往里塞。
fn label_distribution(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
    sql: &str,
) -> Result<Vec<(String, i64)>, String> {
    let mut stmt = conn.prepare(sql).map_err(|e| {
        tracing::error!(error = %e, "准备统计标签分布失败");
        format!("统计复盘数据失败: {}", brief_db_error(&e))
    })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "统计标签分布失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取标签分布的一行失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?);
    }
    // **按条数从多到少**：模型先看到最常见的那种反馈。
    // **并列时按标签升序**：SQL 那边已经排过一次（`ORDER BY COUNT(*) DESC, c.xxx ASC`），
    // 这里是**稳定排序**——条数相同的保持 SQL 给的顺序，也就是标签升序。
    // **注意「标签升序」是 BINARY 字节序，不是拼音序**：
    // SQLite 对 TEXT 的 `ASC` 按 UTF-8 字节比，所以 `'negative'`（`n`=110）
    // 排在 `'positive'`（`p`=112）前面——确定性没问题，但别按拼音去猜顺序。
    out.sort_by_key(|a| std::cmp::Reverse(a.1));
    Ok(out)
}

/// 情感倾向分布。
///
/// **三组标签 SQL 的 `ORDER BY` 里那个 `ASC` 是 BINARY 字节序，不是拼音序**：
/// SQLite 对 TEXT 的 `ASC` 按 UTF-8 字节比（`'n'`=110 < `'p'`=112）。
/// 确定性没问题，但别被「升序」两个字误导成拼音序。
const SENTIMENT_SQL: &str = "
    SELECT c.sentiment, COUNT(*)
    FROM comment c
    JOIN publish_record pr ON pr.id = c.record_id
    JOIN article a ON a.id = pr.article_id
    WHERE a.ip_id = ?1
      AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
      AND c.sentiment IS NOT NULL
    GROUP BY c.sentiment
    ORDER BY COUNT(*) DESC, c.sentiment ASC";

/// 用户意图分布。
const INTENT_SQL: &str = "
    SELECT c.intent, COUNT(*)
    FROM comment c
    JOIN publish_record pr ON pr.id = c.record_id
    JOIN article a ON a.id = pr.article_id
    WHERE a.ip_id = ?1
      AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
      AND c.intent IS NOT NULL
    GROUP BY c.intent
    ORDER BY COUNT(*) DESC, c.intent ASC";

/// 话题类型分布。
const TOPIC_SQL: &str = "
    SELECT c.topic, COUNT(*)
    FROM comment c
    JOIN publish_record pr ON pr.id = c.record_id
    JOIN article a ON a.id = pr.article_id
    WHERE a.ip_id = ?1
      AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
      AND c.topic IS NOT NULL
    GROUP BY c.topic
    ORDER BY COUNT(*) DESC, c.topic ASC";

/// 查阅读最高的三篇。
fn top_articles(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
) -> Result<Vec<TopArticle>, String> {
    // **每篇文章的合计**：同一篇文章可能发在多个平台上，
    // 那是多条发布记录——要按文章合计，不是取最大的一条。
    let mut stmt = conn
        .prepare(
            "SELECT a.id, a.title,
                    COALESCE(SUM(pr.views), 0),
                    COALESCE(SUM(pr.likes), 0)
             FROM publish_record pr
             JOIN article a ON a.id = pr.article_id
             WHERE a.ip_id = ?1
               AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
             GROUP BY a.id, a.title
             ORDER BY COALESCE(SUM(pr.views), 0) DESC, a.id ASC
             LIMIT 3",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备查表现最好的文章失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "查表现最好的文章失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?;
    let mut picked = Vec::new();
    for r in rows {
        picked.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取表现最好的文章的一行失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?);
    }
    if picked.is_empty() {
        return Ok(Vec::new());
    }

    // **每篇文章的评论条数**（单独一条 SQL）。
    // **拆开的原因是浏览量会被 JOIN 放大**：一条发布记录挂了几条评论，
    // JOIN 之后它就被复制成好几行，浏览量合计跟着翻倍。
    // 评论条数本身不会因 JOIN 而放大——它数的就是那些复制出来的行。
    let mut cstmt = conn
        .prepare(
            "SELECT pr.article_id, COUNT(*)
             FROM comment c
             JOIN publish_record pr ON pr.id = c.record_id
             JOIN article a ON a.id = pr.article_id
             WHERE a.ip_id = ?1
               AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
             GROUP BY pr.article_id",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备统计各文章评论数失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?;
    let crows = cstmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "统计各文章评论数失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?;
    let mut counts = Vec::new();
    for r in crows {
        counts.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取各文章评论数的一行失败");
            format!("统计复盘数据失败: {}", brief_db_error(&e))
        })?);
    }

    Ok(picked
        .into_iter()
        .map(|(id, title, views, likes)| {
            let comments = counts
                .iter()
                .find(|(aid, _)| *aid == id)
                .map(|(_, n)| *n)
                .unwrap_or(0);
            TopArticle {
                title,
                views,
                likes,
                comments,
            }
        })
        .collect())
}

/// 一条复盘结论（**模型给的内容**）。
#[derive(Debug, Clone, PartialEq)]
pub struct DigestContent {
    /// 整体情况。
    pub summary: String,
    /// 给下一轮的写作指令。
    pub directives: String,
    /// 表现好的话题。
    pub top_topics: Vec<String>,
    /// 表现差的话题。
    pub bad_topics: Vec<String>,
}

/// 模型给的那份 JSON（原始形状）。
///
/// **不用 `deny_unknown_fields`**：模型爱多给字段，
/// 那种多出来的东西不该让整次复盘失败。
/// （版本参数 `spec` 相反——那一份是**用户**给的，拼错键名必须报错。）
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawDigest {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    directives: String,
    #[serde(default)]
    top_topics: Vec<String>,
    #[serde(default)]
    bad_topics: Vec<String>,
}

/// 从模型输出里解析出复盘结论。
///
/// **模型客户端只有流式一种形态**（`infra/llm.rs`），没有「直接吐 JSON」的开关——
/// 所以先从整段文本里**抠出 JSON 对象**，再解析。
///
/// **`summary` 与 `directives` 都必须有内容**：空的话这份结论没法用，
/// 存进库后下一轮提示词里会出现一句空话。
pub fn parse_content(raw: &str) -> Result<DigestContent, String> {
    let json = llm_json::extract_json_object(raw)
        .ok_or_else(|| "模型没有返回可解析的结果".to_string())?;
    let value: serde_json::Value =
        serde_json::from_str(&json).map_err(|_| "模型返回的内容不是合法的 JSON".to_string())?;
    let parsed: RawDigest =
        serde_json::from_value(value).map_err(|_| "模型返回的内容不是一份复盘结论".to_string())?;
    let summary = parsed.summary.trim().to_string();
    let directives = parsed.directives.trim().to_string();
    if summary.is_empty() || directives.is_empty() {
        return Err("模型没有给出可用的复盘结论".to_string());
    }
    Ok(DigestContent {
        summary,
        directives,
        top_topics: clean_list(parsed.top_topics),
        bad_topics: clean_list(parsed.bad_topics),
    })
}

/// 去掉列表里的空白项。
fn clean_list(items: Vec<String>) -> Vec<String> {
    items
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 把复盘结论写进库（**同一个周期重跑就覆盖**）。
///
/// **周期先归一化**：调用方给的文本两边的空格会被去掉，
/// 存进库的是规范文本（`起始日~结束日`）。
/// **周期不合法就直接报错、一条都不写**——
/// 免得库里落下一条永远查不回来的摘要。
///
/// **`created_at` 不动**：它是「这行第一次建的时间」，不是「最后一次复盘的时间」。
/// `feedback_digest` **没有 `updated_at` 列**——加一列要写迁移 006，
/// **本切片不做**（登记成推迟项）。
pub fn save(
    conn: &DbConn,
    ip_id: i64,
    period: &str,
    content: &DigestContent,
) -> Result<FeedbackDigest, String> {
    // **周期先归一化**：存进去的必须是规范文本。
    let (start, end) = parse_period(period)?;
    let period = format_period(start, end);
    // **话题列表存成 JSON 数组文本**：那一列是 TEXT。
    let top = serde_json::to_string(&content.top_topics).map_err(|e| {
        tracing::error!(error = %e, "序列化表现好的话题失败");
        "写入复盘摘要失败".to_string()
    })?;
    let bad = serde_json::to_string(&content.bad_topics).map_err(|e| {
        tracing::error!(error = %e, "序列化表现差的话题失败");
        "写入复盘摘要失败".to_string()
    })?;
    conn.execute(
        "INSERT INTO feedback_digest (ip_id, period, summary, directives, top_topics, bad_topics)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(ip_id, period) DO UPDATE SET
             summary = excluded.summary,
             directives = excluded.directives,
             top_topics = excluded.top_topics,
             bad_topics = excluded.bad_topics",
        rusqlite::params![
            ip_id,
            period,
            content.summary,
            content.directives,
            top,
            bad
        ],
    )
    .map_err(|e| {
        tracing::error!(error = %e, "写入复盘摘要失败");
        format!("写入复盘摘要失败: {}", brief_db_error(&e))
    })?;
    get_by_period(conn, ip_id, &period)
}

/// 读某个周期的那一条复盘。
///
/// **「没有这一行」与「数据库出错」是两条不同的文案**——
/// 照 `domain/ip_profile.rs:105-111` 的成例：
/// 前者是「这个周期还没复盘过」，后者是「数据库正忙」，
/// 混成一条会把用户带偏。
fn get_by_period(
    conn: &DbConn,
    ip_id: i64,
    period: &str,
) -> Result<FeedbackDigest, String> {
    // **查询也走同一套归一化**：存的与查的都是规范文本。
    let (start, end) = parse_period(period)?;
    let period = format_period(start, end);
    let sql = format!(
        "SELECT {DIGEST_COLUMNS} FROM feedback_digest WHERE ip_id = ?1 AND period = ?2"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| {
        tracing::error!(error = %e, "准备读取复盘摘要失败");
        format!("读取复盘摘要失败: {}", brief_db_error(&e))
    })?;
    let mut rows = stmt
        .query_map(rusqlite::params![ip_id, period], row_to_digest)
        .map_err(|e| {
            tracing::error!(error = %e, "读取复盘摘要失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        })?;
    match rows.next() {
        Some(row) => row.map_err(|e| {
            tracing::error!(error = %e, "读取复盘摘要的一行失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        }),
        None => Err("复盘摘要不存在".to_string()),
    }
}

/// 把库里那一列的 JSON 数组文本读回列表。
///
/// **读不出来就当没有话题**：这一列是给模型生成的内容，
/// 坏了一列不该让整条复盘摘要打不开。
fn decode_topics(raw: Option<String>) -> Option<Vec<String>> {
    let text = raw?;
    if text.trim().is_empty() {
        return None;
    }
    match serde_json::from_str::<Vec<String>>(&text) {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::warn!(error = %e, "复盘摘要里的话题列表读不出来，当作没有话题");
            None
        }
    }
}

/// 列出这个人设下的复盘摘要（**按周期倒序**：最近的在前）。
///
/// **按 `period` 排，不按 `created_at`**：`created_at` 是「这行第一次建的时间」，
/// 重跑同一个周期时它不动——按它排的话，重跑过的旧周期会排到新周期后面去。
///
/// **条数会夹**（见 [`effective_limit`]）：`None` 用 [`DEFAULT_LIMIT`]，
/// 超出 `[1, MAX_LIMIT]` 的夹到边界。
pub fn list(
    conn: &DbConn,
    ip_id: i64,
    limit: Option<i64>,
) -> Result<Vec<FeedbackDigest>, String> {
    let limit = effective_limit(limit);
    let sql = format!(
        "SELECT {DIGEST_COLUMNS} FROM feedback_digest
         WHERE ip_id = ?1 ORDER BY period DESC, id DESC LIMIT ?2"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| {
        tracing::error!(error = %e, "准备查询复盘摘要失败");
        format!("读取复盘摘要失败: {}", brief_db_error(&e))
    })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, limit], row_to_digest)
        .map_err(|e| {
            tracing::error!(error = %e, "查询复盘摘要失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取复盘摘要的一行失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        })?);
    }
    Ok(out)
}

/// 最近一条复盘的**反馈指令**（给下一轮提示词用）。
///
/// **没有复盘就返回 `None`**（不是错误）：那是「第一次生成」的正常状态。
///
/// **「没有这一行」与「读行出错」是两条路**：
/// 没有行 → `None`（正常状态）；读行失败 → 报错。
/// **两者混成一条会把用户带偏**——数据库正忙时用户会以为自己的复盘没了。
///
/// **读行失败那一支没有用例钉得住**：`directives` 是 `TEXT NOT NULL`，
/// 库里存的值永远是字符串，**读行失败实际不可达**。
/// 写成两支是为了不把「数据库出错」吞成「没有复盘」，
/// **不是**因为它被测过——改这一支的时候别指望有测试替你把关。
///
/// **按 `period` 倒序取第一条**：周期是这段反馈真正对应的那段时间，
/// 比「哪一行先建的」更贴近语义。
pub fn latest_directives(conn: &DbConn, ip_id: i64) -> Result<Option<String>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT directives FROM feedback_digest
             WHERE ip_id = ?1 AND directives IS NOT NULL AND trim(directives) <> ''
             ORDER BY period DESC, id DESC LIMIT 1",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备查询最新反馈指令失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        })?;
    let mut rows = stmt
        .query_map([ip_id], |row| row.get::<_, String>(0))
        .map_err(|e| {
            tracing::error!(error = %e, "查询最新反馈指令失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        })?;
    match rows.next() {
        Some(row) => row.map(Some).map_err(|e| {
            tracing::error!(error = %e, "读取最新反馈指令的一行失败");
            format!("读取复盘摘要失败: {}", brief_db_error(&e))
        }),
        None => Ok(None),
    }
}

/// 拼复盘提示词。
///
/// **统计是 Rust 侧算好的**：模型只做解读。
pub fn build_request(
    stats: &DigestStats,
    period: &str,
    model: &str,
    temperature: f64,
    max_tokens: i64,
) -> LlmRequest {
    let mut body = String::new();
    body.push_str(&format!("发布条数：{}\n", stats.published));
    body.push_str(&format!(
        "阅读合计：{}　点赞合计：{}　收藏合计：{}　转发合计：{}　涨粉合计：{}\n",
        stats.views, stats.likes, stats.saves, stats.shares, stats.fans
    ));
    body.push_str(&format!("评论条数：{}\n", stats.comments));
    body.push_str("评论情感倾向分布：\n");
    body.push_str(&format_distribution(&stats.sentiments));
    body.push_str("评论用户意图分布：\n");
    body.push_str(&format_distribution(&stats.intents));
    body.push_str("评论话题类型分布：\n");
    body.push_str(&format_distribution(&stats.topics));
    body.push_str("阅读最高的几篇：\n");
    for a in &stats.top_articles {
        body.push_str(&format!(
            "- {}（阅读 {}，点赞 {}，评论 {}）\n",
            a.title, a.views, a.likes, a.comments
        ));
    }
    if stats.top_articles.is_empty() {
        body.push_str("- （无）\n");
    }

    let user = format!(
        "下面是 {period} 这一段时间的发布数据与评论标签统计。\n\
         请解读这些数据，给出下一轮写作的调整建议。\n\
         只输出一个 JSON 对象，形如 {{\"summary\": \"整体情况\", \"directives\": \"给下一轮的写作指令\", \"topTopics\": [\"表现好的话题\"], \"badTopics\": [\"表现差的话题\"]}}，不要输出别的。\n\
         数据如下：\n{body}"
    );
    LlmRequest {
        system: "你是内容复盘助手，只输出 JSON，不要解释。".to_string(),
        user,
        model: model.to_string(),
        temperature,
        max_tokens,
    }
}

/// 把一组分布写成「标签：条数」的行。
fn format_distribution(items: &[(String, i64)]) -> String {
    if items.is_empty() {
        return "- （无）\n".to_string();
    }
    let mut out = String::new();
    for (label, n) in items {
        out.push_str(&format!("- {label}：{n} 条\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::db::DbPool;

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造一个测试人设，返回它的 id。
    ///
    /// **造数走 `domain::test_support.rs`**：不调生产函数
    /// `ip_profile::save`——那是生产路径，将来它一变，
    /// 这个测试失败的原因就变成「人设保存失败」而不是「复盘行为不对」。
    fn seed_ip(pool: &DbPool) -> i64 {
        let c = crate::infra::db::conn(pool).expect("取连接");
        crate::domain::test_support::insert_ip_profile(&c).expect("插入人设")
    }

    /// 造一条「某天发布过、有一组平台数据」的文章。
    fn seed_publish(
        conn: &rusqlite::Connection,
        ip_id: i64,
        title: &str,
        published_at: &str,
        views: i64,
        likes: i64,
    ) -> i64 {
        let aid = crate::domain::test_support::insert_article(conn, ip_id, title, "正文").expect("建文章");
        let rid = crate::domain::test_support::insert_publish_record(conn, aid, "zhihu").expect("建发布记录");
        crate::domain::test_support::set_publish_record_published_at(conn, rid, published_at)
            .expect("写发布时间");
        crate::domain::test_support::set_publish_record_metrics(conn, rid, views, likes, 0, 0, 0)
            .expect("写平台数据");
        rid
    }

    fn period_of(s: &str) -> (NaiveDate, NaiveDate) {
        parse_period(s).expect("解析周期")
    }

    #[test]
    fn the_default_period_is_the_last_seven_days_including_today() {
        // **前后各取一次**：只取一次的话，跨过午夜的那一瞬间
        // 「取到的今天」和「算出来的今天」会差一天，测试假红。
        let before = Local::now().date_naive();
        let p = default_period();
        let after = Local::now().date_naive();
        let (start, end) = parse_period(&p).expect("默认周期要能解析");
        assert!(
            end == before || end == after,
            "默认周期要含今天（取到的今天：{before} 或 {after}，实际：{end}）"
        );
        assert_eq!((end - start).num_days(), 6, "默认周期是 7 天（含今天）");
    }

    #[test]
    fn a_malformed_period_is_refused() {
        let err = parse_period("2026-12-18").expect_err("应该报错");
        assert!(err.contains("复盘周期的格式不对"), "实际: {err}");
        let err = parse_period("2026/12/18~2026/12/24").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
        let err = parse_period("2026-12-24~2026-12-18").expect_err("应该报错");
        assert!(err.contains("不能晚于结束日期"), "实际: {err}");
    }

    #[test]
    fn a_digest_with_an_invalid_period_is_not_written() {
        // **周期不合法时，一条都不写**。
        //
        // **这是 `save` 的函数文档承诺**——文档说了就得有用例兜着：
        // 周期坏掉时如果照样落库，库里会留下一条 `period` 是脏文本的摘要，
        // 而 `get_by_period` 也要过 `parse_period`，
        // **那条摘要永远查不回来**。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let content = DigestContent {
            summary: "整体还行".into(),
            directives: "多用反例".into(),
            top_topics: vec!["反例".into()],
            bad_topics: vec!["口号".into()],
        };
        // **少了 `~`**：不是「起始日~结束日」的形状。
        let result = save(&c, ip_id, "2026-12-18", &content);
        // **先验行为，再验文案**：行为坏掉时，
        // 先看到的是「写进去了」这条，而不是被一句文案挡住。
        let all = list(&c, ip_id, Some(10)).expect("列复盘");
        assert!(
            all.is_empty(),
            "周期不合法时不该写进库，实际写进去了: {all:?}"
        );
        let err = result.expect_err("周期不合法应该报错");
        assert!(err.contains("复盘周期的格式不对"), "实际: {err}");
        drop(dir);
    }

    #[test]
    fn the_publish_data_inside_the_period_is_counted() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        seed_publish(&c, ip_id, "甲", "2026-12-20 10:00:00", 100, 10);
        seed_publish(&c, ip_id, "乙", "2026-12-24 10:00:00", 50, 5);
        seed_publish(&c, ip_id, "丙", "2026-12-10 10:00:00", 999, 99);

        let stats = collect_stats(&c, ip_id, period_of("2026-12-18~2026-12-24").0, period_of("2026-12-18~2026-12-24").1)
            .expect("统计");
        assert_eq!(stats.published, 2, "周期外的那篇不该算进来");
        assert_eq!(stats.views, 150);
        assert_eq!(stats.likes, 15);
        drop(dir);
    }

    #[test]
    fn an_article_on_the_last_day_of_the_period_is_not_missed() {
        // **按整串比较时 `2026-12-24 10:00:00 > '2026-12-24'`**，
        // 区间最后一天会被整段漏掉——这条钉住「按日期部分比较」。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        seed_publish(&c, ip_id, "最后一天", "2026-12-24 23:59:59", 10, 1);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 1, "最后一天那篇必须算进来");
        drop(dir);
    }

    #[test]
    fn a_record_without_a_publish_time_is_not_counted() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let aid = crate::domain::test_support::insert_article(&c, ip_id, "不知道哪天发的", "正文")
            .expect("建文章");
        crate::domain::test_support::insert_publish_record(&c, aid, "zhihu").expect("建发布记录");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 0, "不知道哪天发的，不该算进任何一段周期");
        drop(dir);
    }

    #[test]
    fn the_comments_are_counted_by_their_publish_record() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rid = seed_publish(&c, ip_id, "甲", "2026-12-20 10:00:00", 100, 10);
        crate::domain::test_support::insert_comment(&c, rid, "写得好", Some("positive"), Some("求更新"), Some("干货"))
            .expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.comments, 1);
        assert_eq!(stats.sentiments, vec![("positive".to_string(), 1)]);
        assert_eq!(stats.intents, vec![("求更新".to_string(), 1)]);
        assert_eq!(stats.topics, vec![("干货".to_string(), 1)]);
        drop(dir);
    }

    #[test]
    fn the_best_articles_are_totalled_per_article() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // 同一篇文章发在两个平台上：120 + 80 = 200。
        let aid = crate::domain::test_support::insert_article(&c, ip_id, "两平台", "正文").expect("建文章");
        for (platform, views) in [("zhihu", 120), ("wechat", 80)] {
            let rid = crate::domain::test_support::insert_publish_record(&c, aid, platform).expect("建发布记录");
            crate::domain::test_support::set_publish_record_published_at(&c, rid, "2026-12-20 10:00:00")
                .expect("写发布时间");
            crate::domain::test_support::set_publish_record_metrics(&c, rid, views, 1, 0, 0, 0)
                .expect("写平台数据");
        }
        seed_publish(&c, ip_id, "单平台", "2026-12-20 10:00:00", 150, 1);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.top_articles.len(), 2);
        assert_eq!(stats.top_articles[0].title, "两平台");
        assert_eq!(stats.top_articles[0].views, 200, "同一篇文章的多条发布记录要合计");
        assert_eq!(stats.top_articles[0].likes, 2, "点赞也要合计");
        assert_eq!(stats.top_articles[1].title, "单平台");
        assert_eq!(stats.top_articles[1].views, 150, "只发一条的文章不会被另一篇的数盖住");
        assert_eq!(stats.top_articles[1].likes, 1);
        drop(dir);
    }

    #[test]
    fn the_conclusion_given_by_the_model_is_parsed() {
        let raw = "```json\n{\"summary\": \"  整体还行  \", \"directives\": \"多用反例\", \"topTopics\": [\"反例\"], \"badTopics\": []}\n```";
        let out = parse_content(raw).expect("解析");
        assert_eq!(out.summary, "整体还行", "摘要的首尾空格要去掉");
        assert_eq!(out.directives, "多用反例");
        assert_eq!(out.top_topics, vec!["反例".to_string()]);
        assert!(out.bad_topics.is_empty());
    }

    #[test]
    fn a_conclusion_without_the_essentials_is_refused() {
        let err = parse_content(r#"{"summary": "整体还行", "directives": "  "}"#).expect_err("应该报错");
        assert!(err.contains("模型没有给出可用的复盘结论"), "实际: {err}");
        let err = parse_content("模型只说了一句话").expect_err("应该报错");
        assert!(err.contains("模型没有返回可解析的结果"), "实际: {err}");
    }

    #[test]
    fn a_digest_conclusion_can_be_stored_and_read_back() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let content = DigestContent {
            summary: "整体还行".into(),
            directives: "多用反例".into(),
            top_topics: vec!["反例".into()],
            bad_topics: vec!["口号".into()],
        };
        let saved = save(&c, ip_id, "2026-12-18~2026-12-24", &content).expect("存");
        assert_eq!(saved.summary, "整体还行");
        assert_eq!(saved.top_topics, Some(vec!["反例".to_string()]));
        assert_eq!(saved.bad_topics, Some(vec!["口号".to_string()]));
        assert!(saved.created_at.is_some(), "创建时间应由数据库默认值填上");
        drop(dir);
    }

    #[test]
    fn re_running_the_same_period_overwrites_the_row() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let first = save(
            &c,
            ip_id,
            "2026-12-18~2026-12-24",
            &DigestContent {
                summary: "第一版".into(),
                directives: "第一版指令".into(),
                top_topics: vec![],
                bad_topics: vec![],
            },
        )
        .expect("存");
        let second = save(
            &c,
            ip_id,
            "2026-12-18~2026-12-24",
            &DigestContent {
                summary: "第二版".into(),
                directives: "第二版指令".into(),
                top_topics: vec![],
                bad_topics: vec![],
            },
        )
        .expect("存");
        assert_eq!(first.id, second.id, "同一个周期重跑要落在同一行");
        assert_eq!(second.summary, "第二版");
        let all = list(&c, ip_id, Some(10)).expect("列");
        assert_eq!(all.len(), 1, "重跑不该多出一行");
        drop(dir);
    }

    #[test]
    fn the_list_is_ordered_by_period_descending() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        for p in ["2026-12-01~2026-12-07", "2026-12-18~2026-12-24"] {
            save(
                &c,
                ip_id,
                p,
                &DigestContent {
                    summary: "结论".into(),
                    directives: "指令".into(),
                    top_topics: vec![],
                    bad_topics: vec![],
                },
            )
            .expect("存");
        }
        let all = list(&c, ip_id, Some(10)).expect("列");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].period, "2026-12-18~2026-12-24", "最近的周期要排在前面");
        drop(dir);
    }

    #[test]
    fn the_order_is_by_the_start_date_and_then_by_the_end_date() {
        // **周期排序按 `period` 的字典序**：起始日先比，起始日一样时结束日再比。
        //
        // **两句话都要钉住**：模块文档写着
        // 「结束日只在两段周期的起始日相同时才参与比较」——
        // 「起始日不同时结束日不参与」与「起始日相同时结束日参与」是两句话，
        // 只测一句的话，另一句没人管。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **插入顺序是有意的**：D 先于 C 插入。
        // D 与 C 的起始日一样、结束日不同——
        // **只有真按结束日排，D 才在 C 前面**；
        // 一旦排序退化成「只按起始日排」，并列时就会落成「后插入的在前」，
        // 顺序反过来，本用例变红。
        for p in [
            "2026-12-01~2026-12-31", // 起始日最早，结束日最晚
            "2026-12-02~2026-12-03", // 起始日比上面晚，结束日比上面早
            "2026-12-10~2026-12-20", // 与下一条起始日相同，结束日更晚
            "2026-12-10~2026-12-12", // 与上一条起始日相同，结束日更早
        ] {
            save(
                &c,
                ip_id,
                p,
                &DigestContent {
                    summary: "结论".into(),
                    directives: "指令".into(),
                    top_topics: vec![],
                    bad_topics: vec![],
                },
            )
            .expect("存");
        }
        let all = list(&c, ip_id, Some(10)).expect("列");
        let periods: Vec<&str> = all.iter().map(|d| d.period.as_str()).collect();
        assert_eq!(
            periods,
            vec![
                "2026-12-10~2026-12-20",
                "2026-12-10~2026-12-12",
                "2026-12-02~2026-12-03",
                "2026-12-01~2026-12-31",
            ],
            "周期要按起始日降序；起始日相同时按结束日降序"
        );
        drop(dir);
    }

    #[test]
    fn the_latest_directives_come_from_the_most_recent_period() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        assert!(latest_directives(&c, ip_id).expect("读").is_none(), "没有复盘时是「没有」，不是错误");
        for (p, d) in [
            ("2026-12-01~2026-12-07", "老指令"),
            ("2026-12-18~2026-12-24", "新指令"),
        ] {
            save(
                &c,
                ip_id,
                p,
                &DigestContent {
                    summary: "结论".into(),
                    directives: d.into(),
                    top_topics: vec![],
                    bad_topics: vec![],
                },
            )
            .expect("存");
        }
        assert_eq!(
            latest_directives(&c, ip_id).expect("读").as_deref(),
            Some("新指令")
        );
        drop(dir);
    }

    #[test]
    fn the_prompt_carries_the_figures() {
        let stats = DigestStats {
            published: 3,
            views: 300,
            likes: 30,
            saves: 10,
            shares: 5,
            fans: 2,
            comments: 7,
            top_articles: vec![TopArticle {
                title: "甲".into(),
                views: 100,
                likes: 10,
                comments: 3,
            }],
            sentiments: vec![("positive".into(), 5)],
            intents: vec![("求更新".into(), 2)],
            topics: vec![("干货".into(), 4)],
        };
        let req = build_request(&stats, "2026-12-18~2026-12-24", "m", 0.2, MAX_TOKENS);
        assert!(req.user.contains("2026-12-18~2026-12-24"), "提示词要带上周期");
        assert!(req.user.contains("发布条数：3"), "提示词要带上发布条数");
        assert!(req.user.contains("阅读合计：300"), "提示词要带上阅读合计");
        assert!(req.user.contains("点赞合计：30"), "提示词要带上点赞合计");
        assert!(req.user.contains("收藏合计：10"), "提示词要带上收藏合计");
        assert!(req.user.contains("转发合计：5"), "提示词要带上转发合计");
        assert!(req.user.contains("涨粉合计：2"), "提示词要带上涨粉合计");
        assert!(req.user.contains("评论条数：7"), "提示词要带上评论条数");
        assert!(req.user.contains("positive：5 条"), "提示词要带上标签分布");
        assert!(req.user.contains("甲"), "提示词要带上表现最好的文章");
        assert!(req.user.contains("只输出一个 JSON 对象"), "提示词要说明输出格式");
    }

    #[test]
    fn an_empty_stats_says_so_in_the_prompt() {
        // **没有数据时，提示词里要明写「（无）」**。
        //
        // **空段不能就这么空着**：模型看到一段空白，
        // 要么以为「数据漏查了」，要么自己编一个。
        // **四个空段**（三个分布 + 一份阅读最高的几篇）都要写明「（无）」。
        let stats = DigestStats {
            published: 0,
            views: 0,
            likes: 0,
            saves: 0,
            shares: 0,
            fans: 0,
            comments: 0,
            top_articles: vec![],
            sentiments: vec![],
            intents: vec![],
            topics: vec![],
        };
        let req = build_request(&stats, "2026-12-18~2026-12-24", "m", 0.2, MAX_TOKENS);
        assert!(
            req.user.matches("- （无）").count() == 4,
            "四个空段都要写明「（无）」，实际: {}",
            req.user.matches("- （无）").count()
        );
        assert!(req.user.contains("发布条数：0"), "提示词要带上发布条数");
    }

    #[test]
    fn a_missing_digest_says_so_in_chinese() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let err = get_by_period(&c, ip_id, "2026-12-18~2026-12-24").expect_err("应该报错");
        assert!(err.contains("复盘摘要不存在"), "实际: {err}");
        drop(dir);
    }

    #[test]
    fn a_digest_with_a_broken_topic_list_is_still_readable() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let id = crate::domain::test_support::insert_feedback_digest(
            &c,
            ip_id,
            "2026-12-18~2026-12-24",
            "结论",
            "指令",
        )
        .expect("建复盘摘要");
        crate::domain::test_support::set_feedback_digest_topics(&c, id, "{坏掉的")
            .expect("写坏话题列表");
        let d = get_by_period(&c, ip_id, "2026-12-18~2026-12-24").expect("读");
        assert!(
            d.top_topics.is_none(),
            "话题列表坏了一列，不该让整条复盘摘要打不开"
        );
        assert_eq!(d.summary, "结论", "坏的是话题列表，不是整条摘要");
        drop(dir);
    }

    #[test]
    fn the_empty_items_in_a_topic_list_are_dropped() {
        let raw = r#"{"summary": "整体还行", "directives": "多用反例", "topTopics": ["  反例  ", "   ", ""], "badTopics": []}"#;
        let out = parse_content(raw).expect("解析");
        assert_eq!(
            out.top_topics,
            vec!["反例".to_string()],
            "空项与首尾空格都要清掉"
        );
    }

    #[test]
    fn the_label_distribution_is_ordered_by_count() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rid = seed_publish(&c, ip_id, "甲", "2026-12-20 10:00:00", 100, 10);
        crate::domain::test_support::insert_comment(
            &c,
            rid,
            "第一条",
            Some("positive"),
            Some("求更新"),
            Some("干货"),
        )
        .expect("建评论");
        crate::domain::test_support::insert_comment(
            &c,
            rid,
            "第二条",
            Some("positive"),
            Some("求更新"),
            Some("干货"),
        )
        .expect("建评论");
        crate::domain::test_support::insert_comment(
            &c,
            rid,
            "第三条",
            Some("negative"),
            Some("质疑"),
            Some("观点"),
        )
        .expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.sentiments.len(), 2);
        assert_eq!(stats.sentiments[0].0, "positive", "条数多的要排在前面");
        assert_eq!(stats.sentiments[0].1, 2);
        assert_eq!(stats.sentiments[1].0, "negative");
        drop(dir);
    }

    #[test]
    fn the_label_distribution_breaks_ties_by_label() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rid = seed_publish(&c, ip_id, "甲", "2026-12-20 10:00:00", 100, 10);
        // **两条评论的条数相同**（1 : 1），只剩标签这一根能决定次序。
        crate::domain::test_support::insert_comment(
            &c,
            rid,
            "第一条",
            Some("positive"),
            None,
            None,
        )
        .expect("建评论");
        crate::domain::test_support::insert_comment(
            &c,
            rid,
            "第二条",
            Some("negative"),
            None,
            None,
        )
        .expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.sentiments.len(), 2);
        // **标签升序 = BINARY 字节序，不是拼音序**：
        // SQLite 对 TEXT 的 `ASC` 按 UTF-8 字节比，`'n'`(110) < `'p'`(112)，
        // 所以 `negative` 排在 `positive` 前面。
        assert_eq!(
            stats.sentiments[0].0, "negative",
            "条数并列时按标签升序排（BINARY 字节序）"
        );
        assert_eq!(stats.sentiments[1].0, "positive");
        drop(dir);
    }

    #[test]
    fn a_digest_with_empty_directives_is_not_the_latest_one() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        save(
            &c,
            ip_id,
            "2026-12-01~2026-12-07",
            &DigestContent {
                summary: "旧结论".into(),
                directives: "老指令".into(),
                top_topics: vec![],
                bad_topics: vec![],
            },
        )
        .expect("存");
        save(
            &c,
            ip_id,
            "2026-12-18~2026-12-24",
            &DigestContent {
                summary: "新结论".into(),
                directives: "   ".into(),
                top_topics: vec![],
                bad_topics: vec![],
            },
        )
        .expect("存");
        assert_eq!(
            latest_directives(&c, ip_id).expect("读").as_deref(),
            Some("老指令"),
            "空的反馈指令不该被当成「最新指令」"
        );
        drop(dir);
    }

    /// 造第二个测试人设，返回它的 id。
    fn seed_another_ip(conn: &rusqlite::Connection, name: &str) -> i64 {
        crate::domain::test_support::insert_ip_profile_with(conn, name, "技术", "人设").expect("插入人设")
    }

    #[test]
    fn a_digest_only_counts_the_given_profile() {
        let (dir, pool) = temp_pool();
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let ip_a = seed_ip(&pool);
        let ip_b = seed_another_ip(&c, "另一个人设");
        seed_publish(&c, ip_a, "甲文", "2026-12-20 10:00:00", 100, 10);
        // 乙那篇的阅读**故意更大**：它要是混进来，
        // 就会挤进「表现最好的三篇」里，断言才抓得住。
        let rid_b = seed_publish(&c, ip_b, "乙文", "2026-12-20 10:00:00", 999, 99);
        // **给乙挂一条评论**：一条评论都不造的话，
        // 评论条数那条 SQL 与三组标签分布 SQL 的 `a.ip_id = ?1` 摘掉后
        // **一个字节都不会变**——跨人设隔离就只覆盖了 7 条 SQL 里的 2 条。
        crate::domain::test_support::insert_comment(
            &c,
            rid_b,
            "乙的评论",
            Some("negative"),
            Some("质疑"),
            Some("观点"),
        )
        .expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_a, start, end).expect("统计");
        assert_eq!(stats.published, 1, "别人的人设不该算进来");
        assert_eq!(stats.views, 100, "只统计这个人设下的阅读");
        assert_eq!(stats.top_articles.len(), 1, "表现最好的文章也只算这个人设下的");
        assert_eq!(stats.top_articles[0].title, "甲文");
        assert_eq!(stats.comments, 0, "别人的人设下的评论不该算进来");
        assert!(
            stats.sentiments.is_empty(),
            "别人的人设下的情感标签不该算进来"
        );
        assert!(stats.intents.is_empty(), "别人的人设下的意图标签不该算进来");
        assert!(stats.topics.is_empty(), "别人的人设下的话题标签不该算进来");
        drop(dir);
    }

    #[test]
    fn an_article_keeps_its_own_comment_count() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **两篇文章**：第一篇发在两个平台上（两条发布记录、共 2 条评论），
        // 第二篇只发一条（1 条评论）。
        // **为什么要两篇**：两篇文章的评论数**不一样**，
        // 「评论条数归到自己那篇文章上」这条断言才抓得住归属错。
        // **「把评论 JOIN 进主查询」那个错误实现**：它算出来的评论数
        // 仍然是 2 和 1，**这条用例抓不住它**——
        // 抓住它的是 `a_record_with_many_comments_does_not_inflate_the_views`
        // （那条用例挂 3 条评论，JOIN 之后浏览量会翻成 300）。
        let aid_a = crate::domain::test_support::insert_article(&c, ip_id, "两平台", "正文").expect("建文章");
        for (platform, views, text) in [("zhihu", 100, "第一条"), ("wechat", 50, "第二条")] {
            let rid = crate::domain::test_support::insert_publish_record(&c, aid_a, platform).expect("建发布记录");
            crate::domain::test_support::set_publish_record_published_at(&c, rid, "2026-12-20 10:00:00")
                .expect("写发布时间");
            crate::domain::test_support::set_publish_record_metrics(&c, rid, views, 1, 0, 0, 0)
                .expect("写平台数据");
            crate::domain::test_support::insert_comment(
                &c,
                rid,
                text,
                Some("positive"),
                Some("求更新"),
                Some("干货"),
            )
            .expect("建评论");
        }
        // 第二篇：**阅读比第一篇低**，这样「表现最好的文章」里的次序是确定的
        // （按阅读降序、文章 id 升序），断言才稳。
        let rid_b = seed_publish(&c, ip_id, "单平台", "2026-12-20 10:00:00", 10, 1);
        crate::domain::test_support::insert_comment(
            &c,
            rid_b,
            "第二篇的评论",
            Some("neutral"),
            Some("质疑"),
            Some("观点"),
        )
        .expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.comments, 3, "三条发布记录上的评论都要算");
        assert_eq!(
            stats.top_articles[0].comments, 2,
            "评论条数要归到它自己那篇文章上"
        );
        assert_eq!(
            stats.top_articles[1].comments, 1,
            "另一篇文章只归它自己那一条评论"
        );
        drop(dir);
    }

    #[test]
    fn only_the_three_best_articles_are_returned() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        for (title, views) in [("四百", 400), ("三百", 300), ("两百", 200), ("一百", 100)] {
            seed_publish(&c, ip_id, title, "2026-12-20 10:00:00", views, 1);
        }

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.top_articles.len(), 3, "只取表现最好的三篇");
        assert_eq!(stats.top_articles[0].title, "四百");
        assert_eq!(stats.top_articles[1].title, "三百");
        assert_eq!(stats.top_articles[2].title, "两百");
        drop(dir);
    }

    #[test]
    fn articles_with_the_same_reads_keep_a_stable_order() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        seed_publish(&c, ip_id, "先建的", "2026-12-20 10:00:00", 100, 1);
        seed_publish(&c, ip_id, "后建的", "2026-12-20 10:00:00", 100, 1);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.top_articles.len(), 2);
        assert_eq!(
            stats.top_articles[0].title, "先建的",
            "阅读数并列时按文章 id 升序，先建的排前面"
        );
        assert_eq!(stats.top_articles[1].title, "后建的");
        drop(dir);
    }

    #[test]
    fn one_article_on_two_platforms_counts_as_two_publishes() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let aid = crate::domain::test_support::insert_article(&c, ip_id, "两平台", "正文").expect("建文章");
        for platform in ["zhihu", "wechat"] {
            let rid = crate::domain::test_support::insert_publish_record(&c, aid, platform).expect("建发布记录");
            crate::domain::test_support::set_publish_record_published_at(&c, rid, "2026-12-20 10:00:00")
                .expect("写发布时间");
            crate::domain::test_support::set_publish_record_metrics(&c, rid, 10, 1, 0, 0, 0)
                .expect("写平台数据");
        }

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 2, "发了两次就是两条发布记录");
        assert_eq!(stats.top_articles.len(), 1, "文章还是那一篇");
        drop(dir);
    }

    #[test]
    fn a_digest_with_extra_fields_is_still_readable() {
        let raw = r#"{"summary": "整体还行", "directives": "多用反例", "topTopics": ["反例"], "extraField": 123, "another": {"nested": true}}"#;
        let out = parse_content(raw).expect("多出来的字段不该让整次复盘失败");
        assert_eq!(out.summary, "整体还行");
        assert_eq!(out.directives, "多用反例");
        assert_eq!(out.top_topics, vec!["反例".to_string()]);
    }

    #[test]
    fn re_running_the_same_period_keeps_the_first_created_at() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let id = crate::domain::test_support::insert_feedback_digest(
            &c,
            ip_id,
            "2026-12-18~2026-12-24",
            "第一版",
            "第一版指令",
        )
        .expect("建复盘摘要");
        // **钉成早得多的时间**：默认值只精确到秒，
        // 不钉死的话「建好立刻重跑」跑在同一秒里，这条断言就是碰巧成立。
        crate::domain::test_support::set_feedback_digest_created_at(&c, id, "2020-01-01 00:00:00")
            .expect("钉死创建时间");
        save(
            &c,
            ip_id,
            "2026-12-18~2026-12-24",
            &DigestContent {
                summary: "第二版".into(),
                directives: "第二版指令".into(),
                top_topics: vec![],
                bad_topics: vec![],
            },
        )
        .expect("重跑");
        let d = get_by_period(&c, ip_id, "2026-12-18~2026-12-24").expect("读");
        assert_eq!(
            d.created_at.as_deref(),
            Some("2020-01-01 00:00:00"),
            "重跑不该改创建时间——它是「这行第一次建的时间」"
        );
        assert_eq!(
            crate::domain::test_support::feedback_digest_created_at(&c, d.id).expect("读创建时间"),
            Some("2020-01-01 00:00:00".to_string()),
            "库里那一列还是原来那个时间"
        );
        drop(dir);
    }

    #[test]
    fn a_digest_with_an_empty_topic_list_is_read_as_no_topics() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let id = crate::domain::test_support::insert_feedback_digest(
            &c,
            ip_id,
            "2026-12-18~2026-12-24",
            "结论",
            "指令",
        )
        .expect("建复盘摘要");
        crate::domain::test_support::set_feedback_digest_topics(&c, id, "").expect("写空话题列表");
        // 另一条**不写**话题列表（库里是 NULL）。
        crate::domain::test_support::insert_feedback_digest(
            &c,
            ip_id,
            "2026-12-25~2026-12-31",
            "结论二",
            "指令二",
        )
        .expect("建复盘摘要");

        let d1 = get_by_period(&c, ip_id, "2026-12-18~2026-12-24").expect("读");
        let d2 = get_by_period(&c, ip_id, "2026-12-25~2026-12-31").expect("读");
        assert_eq!(d1.top_topics, None, "空串与没写过一样，都是「没有话题」");
        assert_eq!(d2.top_topics, None, "没写过话题列表就是「没有话题」");
        drop(dir);
    }

    #[test]
    fn a_period_with_a_bad_end_date_says_so_in_chinese() {
        let err = parse_period("2026-12-18~2026/12/24").expect_err("应该报错");
        assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
    }

    #[test]
    fn the_list_limit_is_clamped() {
        assert_eq!(effective_limit(None), DEFAULT_LIMIT, "没给条数就用默认的");
        assert_eq!(effective_limit(Some(0)), 1, "0 条没有意义，夹到 1");
        assert_eq!(
            effective_limit(Some(-1)),
            1,
            "负数在 SQLite 里是「不限量」，必须夹住"
        );
        assert_eq!(
            effective_limit(Some(9999)),
            MAX_LIMIT,
            "超出上限就夹到上限"
        );
    }

    #[test]
    fn the_list_limit_is_clamped_end_to_end() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **两条摘要，两个不同的周期**：这里造数用的是
        // `test_support::insert_feedback_digest`——**那是普通 INSERT**，
        // 同一个周期会撞唯一索引**报错**（不是覆盖）。
        // 所以要造两条摘要就得用两个不同周期。
        for p in ["2026-12-18~2026-12-24", "2026-12-25~2026-12-31"] {
            crate::domain::test_support::insert_feedback_digest(&c, ip_id, p, "结论", "指令")
                .expect("建复盘摘要");
        }

        // **这条用例盯的是 `list` 里那一次 `effective_limit` 调用**，
        // 不是 `effective_limit` 这个纯函数——
        // 少了那一次调用，条数就没人夹了。
        assert_eq!(list(&c, ip_id, Some(0)).expect("列").len(), 1, "0 条夹到 1");
        assert_eq!(
            list(&c, ip_id, Some(-1)).expect("列").len(),
            1,
            "SQLite 里 LIMIT -1 是「不限量」，必须夹住"
        );
        assert_eq!(list(&c, ip_id, Some(1)).expect("列").len(), 1);
        assert_eq!(
            list(&c, ip_id, None).expect("列").len(),
            2,
            "没给条数就用默认的（默认大于两条）"
        );
        assert_eq!(list(&c, ip_id, Some(5)).expect("列").len(), 2);
        drop(dir);
    }

    #[test]
    fn the_period_is_normalized_on_the_way_in_and_out() {
        // **归一化不是装饰**：存进去的与查出来的必须是同一份文本，
        // 否则同一段日期会落成两种写法——
        // 存的是「2026-12-18 ~ 2026-12-24」，
        // 查的是「2026-12-18~2026-12-24」，于是「刚复盘完却查不到」。
        // **喂带空格的周期**：`parse_period` 接受首尾空格，
        // 存进库的必须是规范文本。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let content = DigestContent {
            summary: "整体还行".into(),
            directives: "多用反例".into(),
            top_topics: vec!["反例".into()],
            bad_topics: vec!["口号".into()],
        };
        let saved = save(&c, ip_id, " 2026-12-18 ~ 2026-12-24 ", &content).expect("存");
        assert_eq!(
            saved.period, "2026-12-18~2026-12-24",
            "存进去的必须是规范文本"
        );
        // **查的时候也要走同一套归一化**：调用方给的文本同样带空格，
        // 查到的是同一行。
        let read = get_by_period(&c, ip_id, " 2026-12-18 ~ 2026-12-24 ").expect("读");
        assert_eq!(read.id, saved.id, "查的时候也要走同一套归一化");
        assert_eq!(read.period, "2026-12-18~2026-12-24");
        drop(dir);
    }

    #[test]
    fn a_period_with_spaces_around_the_dates_is_accepted() {
        // **周期文本的两边可以有空格**：`parse_period` 把 `~` 两边各 trim 一次——
        // 「 2026-12-18 ~ 2026-12-24 」这种写法不该被拒。
        //
        // **承重的是内层那两次 trim**：`~` 两边各 trim 一次就已经吃干净了，
        // **外层那次整体 trim 是冗余的**（删掉它行为不变）。
        let (start, end) = parse_period(" 2026-12-18 ~ 2026-12-24 ").expect("应该接受");
        assert_eq!(
            start,
            NaiveDate::from_ymd_opt(2026, 12, 18).expect("起始日"),
            "起始日"
        );
        assert_eq!(
            end,
            NaiveDate::from_ymd_opt(2026, 12, 24).expect("结束日"),
            "结束日"
        );
    }

    #[test]
    fn two_articles_with_the_same_title_are_not_merged() {
        // **同标题的两篇文章是两篇文章**：标题会重复，id 不会。
        // `top_articles` 的 `GROUP BY a.id, a.title` 少写一个 `a.id`，
        // 两篇就被并成一行，阅读数被加起来——
        // 那是「表现最好的文章」列表里凭空少一条。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **同标题、不同阅读**：并成一条的话阅读会变成 150。
        seed_publish(&c, ip_id, "同一个标题", "2026-12-20 10:00:00", 100, 10);
        seed_publish(&c, ip_id, "同一个标题", "2026-12-20 10:00:00", 50, 5);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 2, "两篇文章就是两条发布记录");
        assert_eq!(stats.top_articles.len(), 2, "同标题的两篇不能被并成一条");
        // **阅读要分开**：并成一条的话这里是 150。
        let mut views: Vec<i64> = stats.top_articles.iter().map(|a| a.views).collect();
        views.sort_unstable();
        assert_eq!(views, vec![50, 100], "同标题的两篇的阅读要分开算");
        drop(dir);
    }

    #[test]
    fn the_first_day_of_the_period_is_inside_it() {
        // **起始日当天的数据必须算进来**。
        // **默认周期是「最近 7 天含今天」，起始日就是窗口第一天**——
        // 日期条件写成 `> 起始日` 的话，那一天会整段消失，
        // 而**没有一条旧用例造过起始日当天的记录**
        // （旧用例只有 12-10、12-20、12-24）。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // 起始日当天（12-18），挂一条评论。
        let rid_first = seed_publish(&c, ip_id, "第一天", "2026-12-18 00:00:00", 10, 1);
        crate::domain::test_support::insert_comment(
            &c,
            rid_first,
            "第一天的评论",
            Some("positive"),
            Some("求更新"),
            Some("干货"),
        )
        .expect("建评论");
        // 最后一天（12-24）。
        seed_publish(&c, ip_id, "最后一天", "2026-12-24 23:59:59", 20, 2);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 2, "起始日当天的发布也要算进来");
        assert_eq!(stats.views, 30, "两天的阅读都要算进来");
        assert_eq!(stats.likes, 3);
        assert_eq!(stats.comments, 1, "起始日当天那条评论也要算进来");
        assert_eq!(
            stats.top_articles.len(),
            2,
            "起始日当天的文章也要出现在表现最好的文章里"
        );
        assert_eq!(stats.top_articles[0].title, "最后一天", "按阅读降序：20 在前");
        assert_eq!(stats.top_articles[1].title, "第一天");
        assert_eq!(
            stats.top_articles[1].comments, 1,
            "起始日当天那条评论要归到它自己那篇文章上"
        );
        assert_eq!(
            stats.sentiments,
            vec![("positive".to_string(), 1)],
            "起始日当天的评论也要进标签分布"
        );
        assert_eq!(stats.intents, vec![("求更新".to_string(), 1)]);
        assert_eq!(stats.topics, vec![("干货".to_string(), 1)]);
        drop(dir);
    }

    #[test]
    fn the_data_outside_the_period_is_left_out() {
        // **周期外的数据在每一条 SQL 上都要被排除**：
        // 总量、评论条数、三组标签（**三个独立常量**）、各文章评论数、表现最好的文章——
        // **七个 SQL 各有自己的日期条件**，少写一条就漏。
        // **旧用例只盯住了总量那一条**：它造了周期外的「丙」（阅读 999），
        // 却一句都没提 `top_articles`。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **同一篇文章，两条发布记录**：一条在周期外、一条在周期内。
        // **必须同一篇**：只有这样，「各文章评论数」那条 SQL 的日期条件
        // 才看得见——文章在列表里（周期内的那条记录），
        // 评论数却可能把周期外那条记录的评论也算进来。
        let aid = crate::domain::test_support::insert_article(&c, ip_id, "甲", "正文").expect("建文章");
        let rid_out = crate::domain::test_support::insert_publish_record(&c, aid, "zhihu")
            .expect("建发布记录");
        crate::domain::test_support::set_publish_record_published_at(
            &c,
            rid_out,
            "2026-12-10 10:00:00",
        )
        .expect("写发布时间");
        crate::domain::test_support::set_publish_record_metrics(&c, rid_out, 999, 99, 0, 0, 0)
            .expect("写平台数据");
        crate::domain::test_support::insert_comment(
            &c,
            rid_out,
            "周期外的评论",
            Some("negative"),
            Some("质疑"),
            Some("观点"),
        )
        .expect("建评论");
        // 同一篇文章，周期内的那条发布记录。
        let rid_in = crate::domain::test_support::insert_publish_record(&c, aid, "wechat")
            .expect("建发布记录");
        crate::domain::test_support::set_publish_record_published_at(
            &c,
            rid_in,
            "2026-12-20 10:00:00",
        )
        .expect("写发布时间");
        crate::domain::test_support::set_publish_record_metrics(&c, rid_in, 100, 10, 0, 0, 0)
            .expect("写平台数据");
        crate::domain::test_support::insert_comment(
            &c,
            rid_in,
            "周期内的评论",
            Some("positive"),
            Some("求更新"),
            Some("干货"),
        )
        .expect("建评论");
        // 第二篇：周期内，不挂评论。
        seed_publish(&c, ip_id, "乙", "2026-12-20 10:00:00", 50, 5);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 2, "周期外的那条发布不算");
        assert_eq!(stats.views, 150, "周期外的阅读 999 不算进来");
        assert_eq!(stats.likes, 15);
        assert_eq!(stats.comments, 1, "周期外那条发布记录上的评论也不算");
        assert_eq!(
            stats.top_articles.len(),
            2,
            "周期外那条发布记录不进「表现最好的文章」"
        );
        assert_eq!(stats.top_articles[0].title, "甲", "按阅读降序：100 在前");
        assert_eq!(
            stats.top_articles[0].views, 100,
            "甲的阅读只算周期内那条记录（999 不算）"
        );
        assert_eq!(
            stats.top_articles[0].comments, 1,
            "甲的评论数只算周期内那条记录上的那条评论"
        );
        assert_eq!(
            stats.sentiments,
            vec![("positive".to_string(), 1)],
            "周期外那条评论不进标签分布"
        );
        assert_eq!(stats.intents, vec![("求更新".to_string(), 1)]);
        assert_eq!(stats.topics, vec![("干货".to_string(), 1)]);
        drop(dir);
    }

    #[test]
    fn a_record_with_many_comments_does_not_inflate_the_views() {
        // **「拆成两条 SQL 是为了不让浏览量被 JOIN 放大」这个理由得有人守**。
        // 旧用例里**确实有**挂 2~3 条评论的发布记录
        // （`the_label_distribution_is_ordered_by_count` 那条挂了 3 条），
        // 但**没有一条断言过那些记录的阅读合计**——
        // 所以「把评论 JOIN 进主查询」算出来的浏览量没人看见。
        // 这条用例挂 3 条评论**并且断言阅读是 100**：
        // JOIN 之后那条记录变成 3 行，阅读会翻成 300。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rid = seed_publish(&c, ip_id, "挂三条评论", "2026-12-20 10:00:00", 100, 10);
        for text in ["第一条", "第二条", "第三条"] {
            crate::domain::test_support::insert_comment(
                &c,
                rid,
                text,
                Some("positive"),
                Some("求更新"),
                Some("干货"),
            )
            .expect("建评论");
        }

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.published, 1, "一条发布记录就是一条发布");
        assert_eq!(stats.views, 100, "评论不该把浏览量放大成 300");
        assert_eq!(stats.likes, 10, "评论不该把点赞放大成 30");
        assert_eq!(stats.comments, 3, "三条评论都要算");
        assert_eq!(
            stats.top_articles[0].views, 100,
            "表现最好的文章里的阅读也不能被放大"
        );
        assert_eq!(stats.top_articles[0].comments, 3);
        drop(dir);
    }

    #[test]
    fn the_saves_the_shares_and_the_fans_are_counted() {
        // **收藏、转发、涨粉这三项旧用例一次都没碰过**：
        // `seed_publish` 造数时它们全是 0，断言里也从来没出现过。
        // **三个值互不相同**：一样的话「谁是谁」分不出来。
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let aid = crate::domain::test_support::insert_article(&c, ip_id, "甲", "正文").expect("建文章");
        let rid = crate::domain::test_support::insert_publish_record(&c, aid, "zhihu")
            .expect("建发布记录");
        crate::domain::test_support::set_publish_record_published_at(&c, rid, "2026-12-20 10:00:00")
            .expect("写发布时间");
        crate::domain::test_support::set_publish_record_metrics(&c, rid, 100, 10, 3, 5, 7)
            .expect("写平台数据");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let stats = collect_stats(&c, ip_id, start, end).expect("统计");
        assert_eq!(stats.saves, 3, "收藏合计");
        assert_eq!(stats.shares, 5, "转发合计");
        assert_eq!(stats.fans, 7, "涨粉合计");
        drop(dir);
    }

    #[test]
    fn a_period_with_a_short_year_is_refused() {
        // **两位**：chrono's `%Y` 照单全收 1~4 位，会被当成公元 26 年。
        // 周期文本是**排序键**——定宽不成立的话字典序就不是时间序。
        let err = parse_period("26-12-20~26-12-24").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
        let err = parse_period("2026-12-18~26-12-24").expect_err("应该报错");
        assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
        // **三位**：公元 126 年也是「存在的日子」，同样得拒。
        let err = parse_period("2026-12-18~126-12-24").expect_err("应该报错");
        assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
    }

    #[test]
    fn a_period_with_a_nonexistent_date_is_refused() {
        // **位宽对、但日子不存在**，也得拒。
        //
        // **`2026-02-30` 的位宽是合法的**（年四位、月两位、日两位），
        // 所以 `is_canonical_date` 放它过关——
        // 它走的是 **chrono 解析失败**那条路，
        // 与 `2026/12/18` 那种（被位宽检查挡下的）**不是同一条路**。
        //
        // **二月没有三十号**。
        //
        // **两条路要有各自的文案**：位宽不对说的是「格式不对」，
        // 日子不存在说的是「不存在」。
        // **断言要能区分这两条路**——
        // 共用一句的话，把两条路的文案对调，测试照样绿，
        // 错话就说不出去了。
        let err = parse_period("2026-02-30~2026-03-05").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不存在"), "实际: {err}");
        assert!(err.contains("2026-02-30"), "要指出用户写的那一天: {err}");
        assert!(
            !err.contains("起始日期不对"),
            "日子不存在不该说「格式不对」: {err}"
        );
        let err = parse_period("2026-01-01~2026-02-30").expect_err("应该报错");
        assert!(err.contains("复盘周期的结束日期不存在"), "实际: {err}");
        assert!(err.contains("2026-02-30"), "要指出用户写的那一天: {err}");
        assert!(
            !err.contains("结束日期不对"),
            "日子不存在不该说「格式不对」: {err}"
        );
    }

    /// **日期里的每一段都必须是 ASCII 数字**。
    ///
    /// **为什么**：位宽查的是**字节数**，一个汉字占 3 个字节——
    /// 「：6」正好 4 个字节，能混过位宽检查，一路走到「回显用户输入」那条路，
    /// 错误消息里就带进了全角冒号（**一条消息两种冒号**），
    /// 换个带换行的输入还会把消息搅乱。
    #[test]
    fn a_date_with_non_digit_characters_is_refused() {
        // **全角冒号**：三个字节的「：」加一个「6」，正好四个字节，过得了位宽。
        let err = parse_period("：6-12-18~2026-12-24").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
        assert!(!err.contains('：'), "错误消息里不许出现全角冒号: {err}");
        // **换行**：「1\n」正好两个字节，也过得了位宽。
        let err = parse_period("2026-1\n-18~2026-12-24").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
        assert!(!err.contains('\n'), "错误消息里不许出现换行: {err}");
        // **压根不是日期**：四段位宽全对，但一个数字都没有。
        let err = parse_period("ABCD-EF-GH~2026-12-24").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
        assert!(!err.contains('：'), "错误消息里不许出现全角冒号: {err}");
    }

    /// **本模块里由用户输入与模型输出驱动的错误文案，一律不许用全角冒号**。
    ///
    /// **为什么这条重要**：全角「：」与半角「:」混用时，
    /// 用户看不出哪句是结论、哪句是补充。
    /// 仓库里 `domain/qc.rs`、`domain/publish_record.rs`、
    /// `domain/comment_fetch.rs` 都有护栏在守这条，**本模块原先没有**——
    /// 第七轮把用户输入回显进消息时，全角冒号就是这么漏过去的。
    ///
    /// **覆盖范围**：`parse_period` 的六条分支（周期格式、起始日、结束日、
    /// 起始日不存在、结束日不存在、起始日晚于结束日）
    /// 与 `parse_content` 的四条分支。
    /// **数据库那几条不在这里**——它们是固定模板拼 `brief_db_error` 的结果，
    /// 那份文案在 `infra/db.rs` 自己的用例里守。
    #[test]
    fn the_error_messages_do_not_use_the_full_width_colon() {
        let mut messages: Vec<String> = Vec::new();

        // **周期格式不对**（少了 `~`）。
        messages.push(parse_period("2026-12-18").expect_err("周期格式不对"));
        // **起始日不对**（位宽不对）。
        messages.push(parse_period("26-12-18~2026-12-24").expect_err("起始日不对"));
        // **结束日不对**（位宽不对）。
        messages.push(parse_period("2026-12-18~2026-12-4").expect_err("结束日不对"));
        // **起始日不存在**（写法对、那天不存在）。
        messages.push(parse_period("2026-02-30~2026-03-05").expect_err("起始日不存在"));
        // **结束日不存在**。
        messages.push(parse_period("2026-01-01~2026-02-30").expect_err("结束日不存在"));
        // **起始日晚于结束日**。
        messages.push(parse_period("2026-12-25~2026-12-24").expect_err("起始日晚于结束日"));

        // **模型那头的四条分支**（`parse_content`）。
        // **第三条走的是「不是一份复盘结论」**：得**字段类型不对**（`summary` 是数字）
        // 才走那一条——**多出来的字段是宽容的**（`RawDigest` 每一项都有默认值，
        // 少一个字段只会被填成空串，走的是第四条）。
        messages.push(parse_content("这不是 JSON").expect_err("没有可解析的结果"));
        messages.push(parse_content(r#"{"summary": }"#).expect_err("不是合法 JSON"));
        messages.push(parse_content(r#"{"summary": 123}"#).expect_err("不是复盘结论"));
        messages.push(
            parse_content(r#"{"summary": "", "directives": ""}"#).expect_err("没有可用结论"),
        );

        for msg in &messages {
            assert!(!msg.contains('：'), "错误文案不该用全角冒号，实际: {msg}");
        }
    }

    #[test]
    fn a_period_with_a_short_month_or_day_is_refused() {
        // **月份与日期也必须定宽**：chrono's `%m` / `%d` 同样收 1 位。
        let err = parse_period("2026-1-2~2026-1-9").expect_err("应该报错");
        assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
        let err = parse_period("2026-12-18~2026-1-9").expect_err("应该报错");
        assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
    }

    #[test]
    fn a_period_text_is_written_in_the_canonical_form() {
        // **存进去的周期文本必须是规范文本**：
        // `NaiveDate` 的 `Display` 一定是 `YYYY-MM-DD`（补零），
        // 所以 `format_period` 的输出永远定宽。
        let start = NaiveDate::from_ymd_opt(2026, 1, 2).expect("造起始日");
        let end = NaiveDate::from_ymd_opt(2026, 1, 9).expect("造结束日");
        assert_eq!(format_period(start, end), "2026-01-02~2026-01-09");
    }
}
```

- [ ] **Step 3：在 `domain/mod.rs` 里加模块声明**

```rust
pub mod feedback;
```

- [ ] **Step 4：在 `domain/test_support.rs` 里加六个造数函数**

**测试里不许直接写 SQL**——造数 SQL 归 `test_support.rs`。在
`src-tauri/src/domain/test_support.rs` 的「发布记录」那一节里加前两个，
后四个另起一节「复盘摘要」：

```rust
/// 给一条发布记录写发布时间（造「哪天发布的」）。
///
/// **发布时间不写在 `insert_publish_record` 里**：
/// 那个函数是「只造一条发布记录」，发布时间是**另一件事**——
/// 复盘的周期统计要靠它，把两件事混在一起会让「没有发布时间的记录」
/// 造不出来。
pub fn set_publish_record_published_at(
    conn: &rusqlite::Connection,
    id: i64,
    published_at: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE publish_record SET published_at = ?1 WHERE id = ?2",
        params![published_at, id],
    )
    .map_err(|e| fail(&e, "改测试发布记录发布时间失败"))?;
    Ok(())
}

/// 给一条发布记录写平台侧数据（阅读、点赞、收藏、转发、涨粉）。
pub fn set_publish_record_metrics(
    conn: &rusqlite::Connection,
    id: i64,
    views: i64,
    likes: i64,
    saves: i64,
    shares: i64,
    fans: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE publish_record
         SET views = ?1, likes = ?2, saves = ?3, shares = ?4, fans = ?5
         WHERE id = ?6",
        params![views, likes, saves, shares, fans, id],
    )
    .map_err(|e| fail(&e, "改测试发布记录数据失败"))?;
    Ok(())
}

// ---------- 复盘摘要 ----------

/// 建一条复盘摘要，返回它的 id。
pub fn insert_feedback_digest(
    conn: &rusqlite::Connection,
    ip_id: i64,
    period: &str,
    summary: &str,
    directives: &str,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO feedback_digest (ip_id, period, summary, directives)
         VALUES (?1, ?2, ?3, ?4)",
        params![ip_id, period, summary, directives],
    )
    .map_err(|e| fail(&e, "插入测试复盘摘要失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 给一条复盘摘要写话题列表（造「这一列是坏的」）。
///
/// **坏话题列表不该让整条摘要打不开**——那是模型生成的内容，
/// 坏了一列就当它没有。
pub fn set_feedback_digest_topics(
    conn: &rusqlite::Connection,
    id: i64,
    topics: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE feedback_digest SET top_topics = ?1 WHERE id = ?2",
        params![topics, id],
    )
    .map_err(|e| fail(&e, "改测试复盘摘要话题失败"))?;
    Ok(())
}

/// 读回一条复盘摘要的创建时间（`created_at` 的默认值有没有生效）。
pub fn feedback_digest_created_at(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT created_at FROM feedback_digest WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读复盘摘要创建时间失败"))
}

/// 把一条复盘摘要的创建时间**钉死**（造「这行是早先建的」）。
///
/// **为什么要钉死**：`created_at` 的默认值是 `datetime('now','localtime')`，
/// **只精确到秒**——不钉死的话，「建好立刻重跑」两条用例跑在同一秒里，
/// 「创建时间没变」这条断言就是**碰巧**成立：把 `created_at` 改成
/// 「重跑时重新取当前时间」也照样绿。钉成一个早得多的时间，
/// 那个变异才真的打不死。
pub fn set_feedback_digest_created_at(
    conn: &rusqlite::Connection,
    id: i64,
    created_at: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE feedback_digest SET created_at = ?1 WHERE id = ?2",
        params![created_at, id],
    )
    .map_err(|e| fail(&e, "改测试复盘摘要创建时间失败"))?;
    Ok(())
}
```

- [ ] **Step 5：跑测试**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1 feedback
```

期望：47 条用例全绿。

- [ ] **Step 6：变异验证（一条用例一处，共 66 处）**

流程固定：把生产文件 `cp` 到 `src-tauri/.mut/`（**`cp`，不许 `cp -p`**）→ 改坏 → 跑 `cargo test -j 1 feedback` → **确认 cargo 输出里出现 `Compiling ip-desk v0.1.0`** → 确认**指定的那条用例变红** → 用 `cp` 还原（**当前 mtime**）→ `cmp` 逐字节比对 → 重跑确认全绿。

**不许删断言让测试变绿**，**不许改测试**。

| # | 目标用例 | 变异 |
|---|---|---|
| 1 | `the_default_period_is_the_last_seven_days_including_today` | `default_period` 里的 `end - Duration::days(6)` → `end - Duration::days(7)` |
| 2 | `a_malformed_period_is_refused` | `parse_period` 里的 `if start > end` → `if false` |
| 3 | `the_publish_data_inside_the_period_is_counted` | 总量 SQL 里的 `COALESCE(SUM(pr.views), 0)` → `COALESCE(SUM(pr.likes), 0)` |
| 4 | `an_article_on_the_last_day_of_the_period_is_not_missed` | 总量 SQL 里的 `substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3` → `pr.published_at BETWEEN ?2 AND ?3` |
| 5 | `a_record_without_a_publish_time_is_not_counted` | 总量 SQL 里的 `AND pr.published_at IS NOT NULL` **连同下一行的日期条件** → `AND (pr.published_at IS NULL OR substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3)` |
| 6 | `the_comments_are_counted_by_their_publish_record` | `SENTIMENT_SQL` 里的 `c.sentiment` → `c.intent`（两处都改：`SELECT` 与 `GROUP BY`） |
| 7 | `the_best_articles_are_totalled_per_article` | `top_articles` 里的 `COALESCE(SUM(pr.views), 0)` → `MAX(pr.views)` |
| 8 | `the_conclusion_given_by_the_model_is_parsed` | 删掉 `RawDigest` 上的 `#[serde(rename_all = "camelCase")]` |
| 9 | `a_conclusion_without_the_essentials_is_refused` | `parse_content` 里的 `if summary.is_empty() || directives.is_empty()` → `if false` |
| 10 | `a_digest_conclusion_can_be_stored_and_read_back` | `save` 里的 `serde_json::to_string(&content.top_topics)` → `serde_json::to_string(&Vec::<String>::new())` |
| 11 | `re_running_the_same_period_overwrites_the_row` | 删掉 `save` 里的 `ON CONFLICT(ip_id, period) DO UPDATE SET ...` 整段 |
| 12 | `the_list_is_ordered_by_period_descending` | `list` 里的 `ORDER BY period DESC, id DESC` → `ORDER BY period ASC, id ASC` |
| 13 | `the_latest_directives_come_from_the_most_recent_period` | `latest_directives` 里的 `ORDER BY period DESC, id DESC` → `ORDER BY period ASC, id ASC` |
| 14 | `the_prompt_carries_the_figures` | `build_request` 里的 `"发布条数：{}\n"` → `"发布量：{}\n"` |
| 15 | `a_missing_digest_says_so_in_chinese` | `get_by_period` 里 `None => Err("复盘摘要不存在".to_string())` → `None => Err(format!("读取复盘摘要失败: {}", brief_db_error(&rusqlite::Error::QueryReturnedNoRows)))` |
| 16 | `a_digest_with_a_broken_topic_list_is_still_readable` | `decode_topics` 里 **`Err` 那一支**的 `None` → `Some(Vec::new())` |
| 17 | `the_empty_items_in_a_topic_list_are_dropped` | 删掉 `clean_list` 里的 `.filter(\|s\| !s.is_empty())` |
| 18 | `the_label_distribution_is_ordered_by_count` | `label_distribution` 里的 `out.sort_by_key(\|a\| std::cmp::Reverse(a.1))` → `out.sort_by_key(\|a\| a.1)` |
| 19 | `a_digest_with_empty_directives_is_not_the_latest_one` | 删掉 `latest_directives` SQL 里的 `AND trim(directives) <> ''` |
| 20 | `a_digest_only_counts_the_given_profile` | **总量 SQL**（`FROM publish_record pr` 那条）里的 `WHERE a.ip_id = ?1` → `WHERE (a.ip_id = ?1 OR 1 = 1)`——**锚点连下一行 `AND pr.published_at IS NOT NULL` 一起写**，这一行在本文件出现 7 次，只写一行会改错地方 |
| 21 | `an_article_keeps_its_own_comment_count` | 评论数那条 SQL 里的 `GROUP BY pr.article_id` → `GROUP BY pr.id` |
| 22 | `only_the_three_best_articles_are_returned` | `top_articles` 里的 `LIMIT 3` → `LIMIT 4` |
| 23 | `articles_with_the_same_reads_keep_a_stable_order` | `top_articles` 里的 `ORDER BY COALESCE(SUM(pr.views), 0) DESC, a.id ASC` → `ORDER BY COALESCE(SUM(pr.views), 0) DESC, a.id DESC`（**第四轮把位置引用 `ORDER BY 3` 改成了写明的聚合**，锚点文字跟着改） |
| 24 | `one_article_on_two_platforms_counts_as_two_publishes` | **总量 SQL** 里的 `SELECT COUNT(*),` → `SELECT COUNT(DISTINCT pr.article_id),` |
| 25 | `a_digest_with_extra_fields_is_still_readable` | 给 `RawDigest` 加上 `#[serde(deny_unknown_fields)]` |
| 26 | `re_running_the_same_period_keeps_the_first_created_at` | `save` 的 `DO UPDATE SET` 里加上 `created_at = datetime('now','localtime')` |
| 27 | `a_digest_with_an_empty_topic_list_is_read_as_no_topics` | `decode_topics` 里 `if text.trim().is_empty()` 那一支的 `None` → `Some(Vec::new())` |
| 28 | `a_period_with_a_bad_end_date_says_so_in_chinese` | `parse_period` 里**结束日期**那条错误文案 → 换成**起始日**那条 |
| 29 | `the_list_limit_is_clamped` | `effective_limit` 里的 `.clamp(1, MAX_LIMIT)` → 去掉整个 `.clamp(...)` |
| 30 | `the_list_limit_is_clamped_end_to_end` | `list` 里的 `let limit = effective_limit(limit);` → `let limit = limit.unwrap_or(DEFAULT_LIMIT);` |
| 31 | `a_digest_only_counts_the_given_profile` | **评论条数那条「总量」SQL**（`SELECT COUNT(*)` + `FROM comment c`，**不带 `GROUP BY` 的那条**）里的 `WHERE a.ip_id = ?1` → `WHERE (a.ip_id = ?1 OR 1 = 1)`——锚点连着上面两行 `FROM comment c` 一起写，才唯一 |
| 32 | `a_digest_only_counts_the_given_profile` | `SENTIMENT_SQL` 常量里的 `WHERE a.ip_id = ?1` → `WHERE (a.ip_id = ?1 OR 1 = 1)`——锚点连着下面两行（`AND substr(...)` 与 `AND c.sentiment IS NOT NULL`）一起写，才唯一 |
| 33 | `the_label_distribution_breaks_ties_by_label` | 三组标签 SQL 里的 `ORDER BY COUNT(*) DESC, c.xxx ASC` → `ORDER BY COUNT(*) DESC, c.xxx DESC` |
| 34 | `the_data_outside_the_period_is_left_out` | **总量 SQL** 的日期条件：`BETWEEN ?2 AND ?3` → `BETWEEN date(?2, '-30 day') AND ?3`——锚点连着上面一行 `AND pr.published_at IS NOT NULL` 一起写（**19 空格 + 同样的文字在评论条数 SQL 里也出现一次**，只写日期那一行会改错地方） |
| 35 | `the_data_outside_the_period_is_left_out` | **评论条数 SQL** 的日期条件：同样改写——锚点是它上面四行（`FROM comment c` / `JOIN publish_record pr ON pr.id = c.record_id` / `JOIN article a ON a.id = pr.article_id` / `WHERE a.ip_id = ?1`）+ 日期那一行 |
| 36 | `the_data_outside_the_period_is_left_out` | **`top_articles` SQL** 的日期条件：同样改写——锚点连着下面一行 `GROUP BY a.id, a.title` 一起写（**13 空格的 `WHERE a.ip_id = ?1` + 15 空格的日期行**在「各文章评论数」那条 SQL 里一模一样，只写两行会改错地方） |
| 37 | `the_data_outside_the_period_is_left_out` | **各文章评论数 SQL** 的日期条件：同样改写——锚点连着下面一行 `GROUP BY pr.article_id` 一起写 |
| 38 | `the_data_outside_the_period_is_left_out` | **三组标签常量**（`SENTIMENT_SQL` / `INTENT_SQL` / `TOPIC_SQL`，**三处都改**）的日期条件：同样改写——锚点是 `WHERE a.ip_id = ?1`（4 空格）+ 日期行（6 空格）+ `AND c.xxx IS NOT NULL` 三行一起写 |
| 39 | `the_first_day_of_the_period_is_inside_it` | **总量 SQL** 的日期条件：**整段日期表达式替换**——`substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3` → `substr(pr.published_at, 1, 10) > ?2 AND substr(pr.published_at, 1, 10) <= ?3`（**不能只换 `BETWEEN ?2 AND ?3` 那几个字**：那样会写出 `substr(...) > ?2 AND <= ?3` 这种半截 SQL，跑起来直接报错，测不出东西）——锚点同第 34 条（连 `AND pr.published_at IS NOT NULL` 一起写） |
| 40 | `the_first_day_of_the_period_is_inside_it` | **评论条数 SQL** 的日期条件：同样按第 39 条的写法**整段替换日期表达式**——锚点同第 35 条 |
| 41 | `the_first_day_of_the_period_is_inside_it` | **`top_articles` SQL** 的日期条件：同样按第 39 条的写法**整段替换日期表达式**——锚点连 `GROUP BY a.id, a.title` |
| 42 | `the_first_day_of_the_period_is_inside_it` | **各文章评论数 SQL** 的日期条件：同样按第 39 条的写法**整段替换日期表达式**——锚点连 `GROUP BY pr.article_id` |
| 43 | `the_first_day_of_the_period_is_inside_it` | **三组标签常量**（**三处都改**）的日期条件：同样按第 39 条的写法**整段替换日期表达式**——锚点是 `WHERE a.ip_id = ?1` + 日期行 + `AND c.xxx IS NOT NULL` |
| 44 | `a_record_with_many_comments_does_not_inflate_the_views` | **总量 SQL** 里加一句 `LEFT JOIN comment c ON c.record_id = pr.id`——加在 `JOIN article a ON a.id = pr.article_id`（**17 空格**那一行）后面。JOIN 之后那条挂 3 条评论的发布记录变成 3 行，`COUNT(*)` 变 3、`SUM(pr.views)` 变 300 |
| 45 | `the_saves_the_shares_and_the_fans_are_counted` | **总量 SQL** 里的 `COALESCE(SUM(pr.saves), 0),` → `COALESCE(SUM(pr.shares), 0),`——**这两行一起当锚点**（上面是 `COALESCE(SUM(pr.likes), 0),`、下面是 `COALESCE(SUM(pr.shares), 0),`） |
| 46 | `the_saves_the_shares_and_the_fans_are_counted` | **总量 SQL** 里的 `COALESCE(SUM(pr.shares), 0),` → `COALESCE(SUM(pr.saves), 0),`——锚点连着上面一行 `COALESCE(SUM(pr.saves), 0),` 一起写 |
| 47 | `the_prompt_carries_the_figures` | `build_request` 里的 `stats.likes, stats.saves, stats.shares, stats.fans` → `stats.likes, stats.shares, stats.saves, stats.fans` |
| 48 | `a_period_with_a_short_year_is_refused` | `is_canonical_date` 里的 `year.len() == 4` → `year.len() <= 4` |
| 49 | `a_period_with_a_short_month_or_day_is_refused` | `is_canonical_date` 里的 `month.len() == 2 && day.len() == 2` → `month.len() <= 2 && day.len() <= 2` |
| 50 | `a_period_text_is_written_in_the_canonical_form` | `format_period` 里的 `format!("{start}~{end}")` → `format!("{start} ~ {end}")` |
| 51 | `the_period_is_normalized_on_the_way_in_and_out` | `save` 里的 `let period = format_period(start, end);` → `let period = format_period(start, end).replace('~', " ~ ");`（**存进去的成了带空格的文本**，不是「删掉那两行」——删掉会让 `period` 变回 `&str`，`&period` 成了 `&&str`，编不过，测的是类型不是行为） |
| 52 | `the_period_is_normalized_on_the_way_in_and_out` | `get_by_period` 里的 `let period = format_period(start, end);` → `let period = format_period(start, end).replace('~', " ~ ");`（**查的时候用的键跟存的不一样**） |
| 53 | `a_period_with_spaces_around_the_dates_is_accepted` | `parse_period` 里的 `let from = from.trim();` → **删掉这一行** |
| 54 | `a_period_with_spaces_around_the_dates_is_accepted` | `parse_period` 里的 `let to = to.trim();` → **删掉这一行** |
| 55 | `two_articles_with_the_same_title_are_not_merged` | `top_articles` 里的 `GROUP BY a.id, a.title` → `GROUP BY a.title` |
| 56 | `a_period_with_a_short_year_is_refused` | `is_canonical_date` 里的 `year.len() == 4` → `year.len() >= 3`（**第 48 条钉的是两位，三位没人盯**） |
| 57 | `the_conclusion_given_by_the_model_is_parsed` | `parse_content` 里的 `let summary = parsed.summary.trim().to_string();` → `let summary = parsed.summary.clone();` |
| 58 | `a_digest_with_an_invalid_period_is_not_written` | `save` 里那两行——`// **周期先归一化**：存进去的必须是规范文本。` 下面紧跟的 `let (start, end) = parse_period(period)?;` → `let (start, end) = parse_period(period).unwrap_or((NaiveDate::MIN, NaiveDate::MIN));`（**只改 `save` 里的那一处**，`get_by_period` 里同形的那一行不许动） |
| 59 | `a_period_with_a_nonexistent_date_is_refused` | `parse_period` 里 `let start = NaiveDate::parse_from_str(from, "%Y-%m-%d")` 后面那行 `.map_err(|_| format!("复盘周期的起始日期不存在: {from} 不是一个存在的日子"))?;` → `.unwrap_or_default();`（**`NaiveDate` 在 chrono 0.4 里实现了 `Default`，默认是 1970-01-01**；于是 `2026-02-30~2026-03-05` 变成「起始日 1970-01-01、结束日 2026-03-05」，**周期说得通**，本该报错的地方不报错） |
| 60 | `a_period_with_a_nonexistent_date_is_refused` | `parse_period` 里**结束日**那两行——`.map_err(\|_| format!("复盘周期的结束日期不存在: {to} 不是一个存在的日子"))?;` → `.unwrap_or_default();`（**`NaiveDate` 在 chrono 0.4 里实现了 `Default`，默认是 1970-01-01**；于是 `2026-01-01~2026-02-30` 变成「起始日 2026-01-01、结束日 1970-01-01」，`start > end` 拦下来，报的是「起始日期不能晚于结束日期」而不是「结束日期不存在」——本用例断言的是后者，**照样变红**） |
| 61 | `a_period_with_a_nonexistent_date_is_refused` | **把起始日与结束日两条 chrono 文案对调**：起始日那条改成 `format!("复盘周期的结束日期不存在: {from} 不是一个存在的日子")`，结束日那条改成 `format!("复盘周期的起始日期不存在: {to} 不是一个存在的日子")`（**这条专门验「两条路的文案没有混」**——第六轮那条文案共用前缀「起始日期不对」，对调之后测试照样绿） |
| 62 | `an_empty_stats_says_so_in_the_prompt` | `build_request` 里 `if stats.top_articles.is_empty() { body.push_str("- （无）\n"); }` → **整段删掉**（`if` 与它的花括号一起）。于是「（无）」从 4 处变成 3 处 |
| 63 | `an_empty_stats_says_so_in_the_prompt` | `format_distribution` 里 `if items.is_empty() { return "- （无）\n".to_string(); }` → `return String::new();`。于是三个分布段都不写「（无）」，「（无）」从 4 处变成 1 处 |
| 64 | `the_order_is_by_the_start_date_and_then_by_the_end_date` | `list` 里 SQL 的 `ORDER BY period DESC, id DESC LIMIT ?2` → `ORDER BY substr(period, 1, 10) DESC, id DESC LIMIT ?2`（**只改 `list` 里那一处**，`latest_directives` 里同形的那一行**不许动**）。排序退化成「只按起始日排」，D 与 C 并列时按 `id DESC` 排成 **C 在 D 前面**，与期望相反；**既有的 `the_list_is_ordered_by_period_descending` 不会变红**（那两段的起始日不同）——这正是本用例的价值 |

**第 34～50 条是哪来的**：

| 洞 | 用例 | 钉住什么 |
|---|---|---|
| 「周期外的不算进来」只钉住了总量 SQL | `the_data_outside_the_period_is_left_out` | 另外四条 SQL 各自的日期条件（`top_articles`、评论条数、三组标签、各文章评论数） |
| 起始日当天没有任何用例 | `the_first_day_of_the_period_is_inside_it` | 五条 SQL 的 `BETWEEN ?2 AND ?3` 的**起始日那一端** |
| 「拆两条 SQL 是为了不让浏览量被 JOIN 放大」没人守 | `a_record_with_many_comments_does_not_inflate_the_views` | 总量 SQL 里不能 JOIN 评论表 |
| 收藏/转发/涨粉三项合计没人断言 | `the_saves_the_shares_and_the_fans_are_counted` | 总量 SQL 里三个 `SUM` 与三个字段的对应关系 |
| 提示词里的点赞/收藏/转发/涨粉/评论条数没人断言 | `the_prompt_carries_the_figures`（加强） | 提示词里那五个数 |
| 周期文本没有归一化 | `a_period_with_a_short_year_is_refused` / `a_period_with_a_short_month_or_day_is_refused` / `a_period_text_is_written_in_the_canonical_form` | `parse_period` 的定宽校验与 `format_period` 的输出 |

**第 34～38 条与第 39～43 条为什么是两种改法**：
一条把区间**起始端**改成开区间（`> ?2`），
一条把区间**撑大 30 天**（`date(?2, '-30 day')`）——
前者靠「起始日当天的数据」抓住，后者靠「周期外的数据」抓住。
**只做一种的话，另一半的洞还开着**：
只做开区间的话，「把区间撑大」没人抓；
只做撑大的话，「起始日被写成开区间」没人抓。

**第 3 条与第 4 条为什么不是同一处**：第 3 条钉「**周期外的记录不算进来**」，
第 4 条钉「**周期最后一天算进来**」——两件不同的事，各有各的坑
（前者是漏算，后者是整段漏掉最后一天）。

**第 12 条与第 13 条虽然都是把 `DESC` 改成 `ASC`，但盯的是两处不同的 SQL**：
一处是「列出来的顺序」，一处是「取到的指令是哪一条」。

**第 5 条为什么不是「把谓词反过来」**：
`published_at` 是 `NULL` 时，`substr(NULL, 1, 10)` 还是 `NULL`，
`NULL BETWEEN ?2 AND ?3` 的结果是 `NULL`——**不是真**，
所以 WHERE 本来就不收它。**光删掉 `AND pr.published_at IS NOT NULL`，
这条用例照样全绿**（变异存活了，什么也没钉住）。
**把谓词反过来（`IS NOT NULL` → `IS NULL`）也一样打不死**——
日期条件那一支照样把 NULL 行挡在外面（`TRUE AND NULL` 还是 `NULL`，
而 WHERE 只收 `TRUE`）。**实测：这条变异存活了，用例照样全绿。**
所以这条变异改成**把日期条件也一起打开**：
`AND (pr.published_at IS NULL OR substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3)`
——「不知道哪天发的」那条记录这才被算进来，断言 `published == 0` 才会红。

**第 16 条为什么改的是 `Err` 那一支**：
那条用例造的是**坏掉的**话题列表（`{坏掉了`），
`serde_json::from_str` 解析失败 → 走的是 **`Err` 那一支**，不是 `Ok` 那一支。
改 `Ok(v) => Some(v)` 对这条用例**没有任何影响**
（实测：变异存活了，用例照样全绿，反而打死了另一条
`a_digest_conclusion_can_be_stored_and_read_back`）。
所以这条变异改 `Err` 那一支的 `None` → `Some(Vec::new())`：
「坏了一列就当它没有」这个约定才真的被钉住。

**第 18 条为什么是 `sort_by_key` 而不是 `sort_by`**：
`out.sort_by(|a, b| b.1.cmp(&a.1))` 过不了 clippy
（`clippy::unnecessary_sort_by`；仓库的门禁是
`cargo clippy --all-targets -- -D warnings`，而仓库里**一条 `#[allow]` 都没有**）。
所以生产代码写成 `out.sort_by_key(|a| std::cmp::Reverse(a.1))`，
这条变异相应地改成 `out.sort_by_key(|a| a.1)`（升序 →
断言「条数多的排前面」照样打红）。

**第 15 条为什么不是「删掉那一支」**：
`match rows.next()` 删掉 `None` 分支会**编不过**（分支不全），
编不过的变异不算变异——它证明不了任何东西。
所以改成把这一支的**文案**换掉：「复盘摘要不存在」变成
「读取复盘摘要失败: 记录不存在」。断言里的「复盘摘要不存在」不见了，用例照样打红，
而且这正是「两条文案混成一条」的真实后果。

**第 20～33 条是哪来的**：
Task 3 的代码质量审查与规格审查各挑出几处**行为没人钉住**的地方——
核心算法（按文章合计、评论数单查一条 SQL、日期部分比较、跨人设过滤）
写对了，但**没有一条用例看着它**。这类洞最费事：把生产代码改坏，19 条旧用例照样全绿。
所以补 10 条用例，每条配一处变异：

| 洞 | 用例 | 钉住什么 |
|---|---|---|
| 跨人设隔离没测 | `a_digest_only_counts_the_given_profile` | 四条 SQL 的 `a.ip_id = ?1` |
| 评论条数没人断言 | `an_article_keeps_its_own_comment_count` | 「评论数单查一条 SQL」这个设计 |
| `LIMIT 3` 没人测 | `only_the_three_best_articles_are_returned` | 表现最好的文章只回三篇 |
| 并列时的次序没人测 | `articles_with_the_same_reads_keep_a_stable_order` | `a.id ASC` 兜底 |
| 「发布条数」是记录数还是文章数没人钉 | `one_article_on_two_platforms_counts_as_two_publishes` | 一篇文章两个平台算两条发布 |
| 省略 `deny_unknown_fields` 没测 | `a_digest_with_extra_fields_is_still_readable` | 模型多给字段不该整次失败 |
| `created_at` 不动没测 | `re_running_the_same_period_keeps_the_first_created_at` | 重跑同一周期不改创建时间 |
| `decode_topics` 的空串分支没测 | `a_digest_with_an_empty_topic_list_is_read_as_no_topics` | 空话题列表读成「没有话题」 |
| 结束日期报错那条文案没人看 | `a_period_with_a_bad_end_date_says_so_in_chinese` | 起始日与结束日的文案是两条 |
| `limit` 没夹 | `the_list_limit_is_clamped` | `LIMIT -1` 在 SQLite 里是「不限量」 |
| `limit` 的夹取**没端到端钉住**（复审挑出来的存活变异） | `the_list_limit_is_clamped_end_to_end` | `list` 里那一次 `effective_limit` 调用 |
| 评论条数 SQL 与标签分布 SQL 的跨人设过滤没测 | `a_digest_only_counts_the_given_profile`（加强） | 评论数与三组分布的 `a.ip_id = ?1` |
| 评论数「归到自己那篇文章上」几乎恒真 | `an_article_keeps_its_own_comment_count`（加强） | 两篇文章的评论数各不相同 |
| 「并列时按标签升序」没人钉 | `the_label_distribution_breaks_ties_by_label` | `ORDER BY … c.xxx ASC` 的兜底 |

**第 21 条为什么改 `GROUP BY pr.article_id`**：
这条用例造的是**一篇文章发在两个平台、每条发布记录各带一条评论**——
正确的算法按文章分组，评论数是 2。
改成按**发布记录**分组就变成两条「(文章, 1)」，
Rust 那边按文章去配对时只会拿到第一条的 1 条，断言里的 2 条就红了。
它正好是「JOIN 之后再 GROUP 会把数放大」这个坑的反面：
把评论数塞回上面那条查询会放大的是**浏览量合计**，不是评论数本身。

**第 25 条是「加一行」而不是「删一行」**：
`RawDigest` **故意不写** `#[serde(deny_unknown_fields)]`——
模型爱多给字段，那种多出来的东西不该让整次复盘失败。
要钉住这个取舍，只能**加上**它，让那条用例红。

**第 26 条为什么先把 `created_at` 钉死**：
`created_at` 的默认值 `datetime('now','localtime')` **只精确到秒**。
不钉死的话，「建好立刻重跑」跑在同一秒里，
「创建时间没变」这条断言就是**碰巧**成立——
把 `created_at` 改成「重跑时重新取当前时间」照样绿，那个变异打不死。
所以先用 `set_feedback_digest_created_at` 钉成一个早得多的时间，
再重跑、再读回，断言它还是那个钉死的值。

**第三轮整改（复审挑出来的残角，写代码之前先改好）**：

> **为什么要再开一轮**：两个审查者**各自独立**发现了同一条**存活变异**——
> 把 `list` 里的 `let limit = effective_limit(limit);` 删掉，29 条用例照样全绿。
> 原因很直白：`the_list_limit_is_clamped` 测的是 `effective_limit` 这个**纯函数**，
> `list` 里那一次**调用**没人盯。变异存活了就是没做变异验证，这条洞得关。
>
> 1. **补一条端到端用例** `the_list_limit_is_clamped_end_to_end`：
>    造 2 条摘要，断言 `list(&c, ip_id, Some(0))` 回 **1** 条、
>    `Some(-1)` 回 **1** 条（`LIMIT -1` 在 SQLite 里是「不限量」，不夹就是 2 条）、
>    `Some(1)` 回 1 条、`None` 回 2 条。
> 2. **把 `an_article_keeps_its_own_comment_count` 造得更狠**：
>    原来只有一篇文章、每条记录恰好一条评论——
>    「评论数归到自己那篇文章上」这条断言在那种数据下**几乎恒真**，
>    而且那个 2 与「错误实现（把评论 JOIN 进主查询）」算出来的数**重合**。
>    改成**两篇文章**：第一篇两个平台共 2 条评论，第二篇 1 条评论，
>    断言第一篇 `comments == 2`、第二篇 `comments == 1`、`stats.comments == 3`。
>    **用例名不变**（变异表指着它）。
> 3. **把 `a_digest_only_counts_the_given_profile` 造得更全**：
>    原来**一条评论都没造**，所以评论条数 SQL 与三组标签分布 SQL 的
>    `a.ip_id = ?1` 摘掉后**一个字节都不会变**——隔离只覆盖了 5 条 SQL 里的 2 条。
>    给**乙**那篇挂一条评论（标签用库里允许的值），断言
>    `stats.comments == 0`、`stats.sentiments.is_empty()`、
>    `stats.intents.is_empty()`、`stats.topics.is_empty()`。
>    **用例名不变**。
> 4. **补一条并列用例** `the_label_distribution_breaks_ties_by_label`：
>    造两条**条数相同**的评论标签，断言它们按**标签升序**排。
>    （`ORDER BY` 里的 `ASC` 不能「删掉」来验——SQLite 的 `GROUP BY` 输出
>    本来就常常是分组键升序，删了照样绿。改成把 `ASC` 换成 `DESC` 才打得住。）
> 5. **变异表第 20 条的写法订正**：原来写「总量 SQL 里的 `WHERE a.ip_id = ?1`」，
>    **这一行在本文件出现 7 次**，粗粒度替换会一次改多处。
>    改成连着下一行一起引用，锚点唯一。
> 6. **三处注释订正**：
>    - 模块文档里「结束日只在同一段周期内部才起作用」**不准**——
>      实际是**结束日只在两段周期起始日相同时才参与比较**。
>    - `effective_limit` 的文档补一句「`Some(0)` 也夹到 1：
>      「0 条」在这个列表上没有意义（要问「有没有复盘」有专门的 `latest_directives`），
>      与仓库其它列表（`article.rs` / `material.rs`）用同一把尺子」。
>    - 「标签升序」点明一句：**SQLite 对 TEXT 的 `ASC` 用的是 BINARY（UTF-8 字节序）**，
>      不是拼音序——确定性没问题，但别被「升序」两个字误导。
>
> **第三轮新增与加强的用例（造数与断言照这张表）**：
>
> | 用例 | 造数 | 断言 |
> |---|---|---|
> | `the_list_limit_is_clamped_end_to_end`（**新**） | 造 **2** 条摘要（同一个周期不行——`save` 会覆盖，要两个不同周期） | `list(&c, ip_id, Some(0))` 回 1 条、`Some(-1)` 回 1 条、`Some(1)` 回 1 条、`None` 回 2 条、`Some(5)` 回 2 条 |
> | `an_article_keeps_its_own_comment_count`（**加强**，名字不变） | 第一篇文章：两个平台各一条发布记录、共 **2** 条评论；第二篇文章：一条发布记录、**1** 条评论 | `top_articles[0].comments == 2`、`top_articles[1].comments == 1`、`stats.comments == 3` |
> | `a_digest_only_counts_the_given_profile`（**加强**，名字不变） | 甲人设一篇文章一条发布记录阅读 100；乙人设一篇文章一条发布记录阅读 **999**，并**给乙那条记录挂一条评论**（标签用库里允许的值） | `published == 1`、`views == 100`、`top_articles.len() == 1` 且第 0 篇是甲那篇、`stats.comments == 0`、`stats.sentiments.is_empty()`、`stats.intents.is_empty()`、`stats.topics.is_empty()` |
> | `the_label_distribution_breaks_ties_by_label`（**新**） | 一篇文章一条发布记录，挂**两条**评论，情感标签分别是 `positive` 与 `negative`（条数相同） | `stats.sentiments.len() == 2`，且 `sentiments[0].0 == "negative"`、`sentiments[1].0 == "positive"`（**BINARY 字节序**：`n` < `p`） |

还原都用 `cp`（**不许 `cp -p`**），还原后 `cmp` 逐字节比对，再跑一遍确认全绿。

**第 15–19 条为什么必须加**：写完第一版之后逐条核过，
发现**有 5 处「改坏生产代码、14 条用例照样全绿」的洞**——
也就是「断言了但抓不住」的存活变异：

- `get_by_period` 的「没有这一行」与「数据库出错」两条文案没分开
  （数据库正忙时用户以为自己的复盘被删了）；
- `decode_topics` 的「坏了一列就当它没有」这个约定没钉住；
- `clean_list` 的「空项与首尾空格都清掉」没钉住；
- `label_distribution` 的「条数多的排前面」没钉住
  （模型先看到最常见的那种反馈——顺序错了结论就歪了）；
- `latest_directives` 的「空的反馈指令不算数」没钉住
  （空白指令会被当成「最新指令」塞进下一轮提示词）。

**「变异了但没被抓住」等于没做变异验证**——第 15–19 条就是为了把这五个洞堵上。

**第四轮整改（代码质量审查挑出来的，写代码之前先改好）**：

> **为什么要再开一轮**：代码质量审查独立挑出**三条存活变异**，
> 全落在「周期的时间边界」与「评论数和浏览量的关系」上——
> 也就是这个模块最核心、也最容易被改坏的地方。
>
> 1. **「周期外的不算进来」只在总量 SQL 上被钉住**。
>    另外四条 SQL 各自的日期条件没人盯：`top_articles`、评论条数、
>    三组标签、各文章评论数。**实测**：把 `top_articles` 那条 SQL 的日期条件
>    撑大 30 天，31 条旧用例照样全绿——
>    `the_publish_data_inside_the_period_is_counted` 明明造了周期外的「丙」
>    （阅读 999），却**一句都没提 `top_articles`**。
> 2. **起始日当天没有任何用例**。所有用例造出来的 `published_at` 只有
>    `2026-12-10` / `2026-12-20` / `2026-12-24` / `NULL` 四种，
>    **起始日 `2026-12-18` 一次都没被造过**——
>    `BETWEEN ?2 AND ?3` 改成 `> ?2 AND <= ?3` 全绿。（真去改的时候要把整段 `substr(pr.published_at, 1, 10)` 表达式一起换，只换 `BETWEEN ?2 AND ?3` 那几个字会写出半截 SQL）
>    而默认周期是「最近 7 天含今天」，**起始日就是窗口第一天**：
>    那一行改错了，窗口的第一天会整段消失。
> 3. **「拆两条 SQL 是为了不让浏览量被 JOIN 放大」这个理由没人守**。
>    造了评论的用例里**有**挂 2~3 条评论的发布记录
>    （`the_label_distribution_is_ordered_by_count` 那条挂了 3 条），
>    但**没有一条断言过那些记录的阅读合计**——
>    所以「把评论 JOIN 进主查询」算出来的浏览量没人看见。
>    （**第五轮订正**：这里原来写的是「每条发布记录恰好挂 1 条评论」，
>    那句话不成立——`the_label_distribution_is_ordered_by_count`
>    给同一条记录挂了 3 条评论。）
>
> 外加两条 🟡：
>
> 4. **收藏/转发/涨粉三项合计，以及提示词里的四个数，没有一条断言**。
>    `seed_publish` 造数时这三项全是 0，**没有任何一条断言碰过
>    `stats.saves` / `stats.shares` / `stats.fans`**；
>    `the_prompt_carries_the_figures` 造了 `saves:10, shares:5, fans:2`，
>    却只断言了发布条数、阅读合计、正面情感与文章标题。
> 5. **周期文本没有归一化**：`parse_period` 不校验定宽，
>    chrono 的 `%Y-%m-%d` **照单全收 1~4 位**——
>    `26-12-20~26-12-24` 能过，**被当成公元 26 年**；
>    `2026-1-2~2026-1-9` 也能过，**定宽不成立，字典序 ≠ 时间序**
>    （模块文档里那条排序不变量当场失效），
>    唯一索引 `idx_digest_ip_period` 是**文本**比较，
>    同一段日期的两种写法会落成两行。
>
> 三条 🟢（注释订正与等价改写）：
>
> 6. **`DIGEST_COLUMNS` 上那句「改一次要改两处」是假的**——
>    两条查询共用同一个常量，`row_to_digest` 又是**按列名取值**的，
>    列的**顺序**改了也不会读错值。改成把真话写上。
> 7. **`ORDER BY 3 DESC` 的位置引用**：
>    往 `SELECT` 里插一列，「按阅读降序」就悄悄变成「按点赞降序」。
>    改成把聚合写出来：`ORDER BY COALESCE(SUM(pr.views), 0) DESC, a.id ASC`。
>    （**等价改写**：行为不变，所以**没有新变异**——
>    但第 23 条的锚点文字要跟着更新。）
> 8. **两条用例注释在说假话**：
>    - `an_article_keeps_its_own_comment_count` 里那句
>      「把评论 JOIN 进主查询这个错误实现算出来的数也是 2，两边重合」——
>      **那说的是改写前的老用例**（那时只有一篇文章）。
>      现在两篇文章的情况下，JOIN 错实现算出来的评论数**仍然是 2 和 1**，
>      真正能抓住它的是新加的
>      `a_record_with_many_comments_does_not_inflate_the_views`。注释改成说实话。
>    - `the_list_limit_is_clamped_end_to_end` 里那句「`save` 是 upsert，
>      同一个周期会覆盖」——这条用例造数用的是
>      `test_support::insert_feedback_digest`，**那是普通 INSERT**，
>      同一个周期会**撞唯一索引报错**，不是覆盖。改成实话。
> 9. **`the_default_period_is_the_last_seven_days_including_today` 有午夜竞态**：
>    它调了两次 `Local::now()`（一次在断言里、一次在 `default_period` 里），
>    跨过午夜的那一瞬间会假红。改成**前后各取一次**，
>    断言结束日是其中之一。
>
> **第四轮要改的生产代码（照抄，注释也要抄）**：
>
> **① 模块文档补一条「周期文本必须定宽」**（加在
> 「**按日期部分比较，不按整串比较**」那段后面）：
>
> ```rust
> //! **周期文本必须定宽**（`YYYY-MM-DD`，年份四位、月份与日期各两位）：
> //! 周期文本是**排序键**——`list` 与 `latest_directives` 都按 `period` 排，
> //! 定宽不成立的话字典序就不是时间序，
> //! 唯一索引 `idx_digest_ip_period` 也是**文本**比较，
> //! 同一段日期的两种写法会落成两行。
> ```
>
> **② `parse_period` 与新增的 `is_canonical_date` / `format_period`**：
>
> ```rust
> /// 判断一段日期文本是不是**定宽**的 `YYYY-MM-DD`。
> ///
> /// **为什么要自己校验**：chrono 的 `%Y-%m-%d` **照单全收 1~4 位**——
> /// `26-12-20` 会被当成公元 26 年，`2026-1-2` 也能过。
> /// 周期文本是**排序键**，定宽不成立的话字典序就不是时间序。
> ///
> /// **只管定宽，不管「是不是个存在的日子」**：
> /// 那件事交给 chrono 的解析（`2026-02-30` 解析失败就报错）。
> fn is_canonical_date(text: &str) -> bool {
>     let Some((year, rest)) = text.split_once('-') else {
>         return false;
>     };
>     let Some((month, day)) = rest.split_once('-') else {
>         return false;
>     };
>     year.len() == 4 && month.len() == 2 && day.len() == 2
> }
>
> /// 解析周期文本，返回（起始日，结束日）。
> ///
> /// **格式必须是 `YYYY-MM-DD~YYYY-MM-DD`**：起始日不晚于结束日。
> ///
> /// **日期必须定宽**（年份四位、月份与日期各两位）——
> /// 理由见 [`is_canonical_date`]。
> pub fn parse_period(period: &str) -> Result<(NaiveDate, NaiveDate), String> {
>     let trimmed = period.trim();
>     let Some((from, to)) = trimmed.split_once('~') else {
>         return Err("复盘周期的格式不对: 请用「起始日~结束日」，例如 2026-12-18~2026-12-24".to_string());
>     };
>     let from = from.trim();
>     let to = to.trim();
>     if !is_canonical_date(from) {
>         return Err("复盘周期的起始日期不对: 请写成 2026-12-18 这样的格式（年份四位，月份与日期各两位）".to_string());
>     }
>     if !is_canonical_date(to) {
>         return Err("复盘周期的结束日期不对: 请写成 2026-12-24 这样的格式（年份四位，月份与日期各两位）".to_string());
>     }
>     let start = NaiveDate::parse_from_str(from, "%Y-%m-%d")
>         .map_err(|_| "复盘周期的起始日期不对: 请写成 2026-12-18 这样的格式".to_string())?;
>     let end = NaiveDate::parse_from_str(to, "%Y-%m-%d")
>         .map_err(|_| "复盘周期的结束日期不对: 请写成 2026-12-24 这样的格式".to_string())?;
>     if start > end {
>         return Err("复盘周期的起始日期不能晚于结束日期".to_string());
>     }
>     Ok((start, end))
> }
>
> /// 把一段周期写成规范文本（`起始日~结束日`，定宽）。
> ///
> /// **为什么要有这个出口**：存进去的周期文本必须是规范文本——
> /// `save` 与 `get_by_period` 都用它把调用方给的文本归一化，
> /// 免得同一段日期落成两种写法。
> pub fn format_period(start: NaiveDate, end: NaiveDate) -> String {
>     format!("{start}~{end}")
> }
> ```
>
> **③ `save` 与 `get_by_period` 开头各加两行归一化**：
>
> ```rust
> pub fn save(
>     conn: &DbConn,
>     ip_id: i64,
>     period: &str,
>     content: &DigestContent,
> ) -> Result<FeedbackDigest, String> {
>     // **周期先归一化**：存进去的必须是规范文本。
>     let (start, end) = parse_period(period)?;
>     let period = format_period(start, end);
> ```
>
> ```rust
> fn get_by_period(
>     conn: &DbConn,
>     ip_id: i64,
>     period: &str,
> ) -> Result<FeedbackDigest, String> {
>     // **查询也走同一套归一化**：存的与查的都是规范文本。
>     let (start, end) = parse_period(period)?;
>     let period = format_period(start, end);
> ```
>
> **④ `DIGEST_COLUMNS` 的文档订正**（**只改注释，不改常量**）：
>
> ```rust
> /// 复盘摘要的列。
> ///
> /// **`get_by_period` 与 `list` 用的是同一个常量**——
> /// 列改一次两处一起改，不会「某个查询少读一列」。
> /// **`row_to_digest` 按列名取值**（不是按下标），
> /// 所以列的**顺序**改了也不会读错值。
> const DIGEST_COLUMNS: &str =
>     "id, ip_id, period, summary, directives, top_topics, bad_topics, created_at";
> ```
>
> **⑤ `top_articles` 那条 SQL 的 `ORDER BY`**（**只改这一行**）：
>
> ```rust
>              ORDER BY COALESCE(SUM(pr.views), 0) DESC, a.id ASC
> ```
>
> **⑥ 两条用例注释订正 + 一条用例改造**：
>
> - `an_article_keeps_its_own_comment_count` 的注释改成：
>
>   ```rust
>        // **两篇文章**：第一篇发在两个平台上（两条发布记录、共 2 条评论），
>        // 第二篇只发一条（1 条评论）。
>        // **为什么要两篇**：两篇文章的评论数**不一样**，
>        // 「评论条数归到自己那篇文章上」这条断言才抓得住归属错。
>        // **「把评论 JOIN 进主查询」那个错误实现**：它算出来的评论数
>        // 仍然是 2 和 1，**这条用例抓不住它**——
>        // 抓住它的是 `a_record_with_many_comments_does_not_inflate_the_views`
>        // （那条用例挂 3 条评论，JOIN 之后浏览量会翻成 300）。
> ```
>
> - `the_list_limit_is_clamped_end_to_end` 的注释改成：
>
>   ```rust
>        // **两条摘要，两个不同的周期**：这里造数用的是
>        // `test_support::insert_feedback_digest`——**那是普通 INSERT**，
>        // 同一个周期会撞唯一索引**报错**（不是覆盖）。
>        // 所以要造两条摘要就得用两个不同周期。
> ```
>
> - `the_default_period_is_the_last_seven_days_including_today` 改成：
>
>   ```rust
>        #[test]
>        fn the_default_period_is_the_last_seven_days_including_today() {
>            // **前后各取一次**：只取一次的话，跨过午夜的那一瞬间
>            // 「取到的今天」和「算出来的今天」会差一天，测试假红。
>            let before = Local::now().date_naive();
>            let p = default_period();
>            let after = Local::now().date_naive();
>            let (start, end) = parse_period(&p).expect("默认周期要能解析");
>            assert!(
>                end == before || end == after,
>                "默认周期要含今天（取到的今天：{before} 或 {after}，实际：{end}）"
>            );
>            assert_eq!((end - start).num_days(), 6, "默认周期是 7 天（含今天）");
>        }
>   ```
>
> **⑦ 加 7 条新用例**（**加在 `mod tests` 里的末尾，`the_list_limit_is_clamped_end_to_end` 之后**）：
>
> ```rust
>     #[test]
>     fn the_first_day_of_the_period_is_inside_it() {
>         // **起始日当天的数据必须算进来**。
>         // **默认周期是「最近 7 天含今天」，起始日就是窗口第一天**——
>         // 日期条件写成 `> 起始日` 的话，那一天会整段消失，
>         // 而**没有一条旧用例造过起始日当天的记录**
>         // （旧用例只有 12-10、12-20、12-24）。
>         let (dir, pool) = temp_pool();
>         let ip_id = seed_ip(&pool);
>         let c = crate::infra::db::conn(&pool).expect("取连接");
>         // 起始日当天（12-18），挂一条评论。
>         let rid_first = seed_publish(&c, ip_id, "第一天", "2026-12-18 00:00:00", 10, 1);
>         crate::domain::test_support::insert_comment(
>             &c,
>             rid_first,
>             "第一天的评论",
>             Some("positive"),
>             Some("求更新"),
>             Some("干货"),
>         )
>         .expect("建评论");
>         // 最后一天（12-24）。
>         seed_publish(&c, ip_id, "最后一天", "2026-12-24 23:59:59", 20, 2);
>
>         let (start, end) = period_of("2026-12-18~2026-12-24");
>         let stats = collect_stats(&c, ip_id, start, end).expect("统计");
>         assert_eq!(stats.published, 2, "起始日当天的发布也要算进来");
>         assert_eq!(stats.views, 30, "两天的阅读都要算进来");
>         assert_eq!(stats.likes, 3);
>         assert_eq!(stats.comments, 1, "起始日当天那条评论也要算进来");
>         assert_eq!(
>             stats.top_articles.len(),
>             2,
>             "起始日当天的文章也要出现在表现最好的文章里"
>         );
>         assert_eq!(stats.top_articles[0].title, "最后一天", "按阅读降序：20 在前");
>         assert_eq!(stats.top_articles[1].title, "第一天");
>         assert_eq!(
>             stats.top_articles[1].comments, 1,
>             "起始日当天那条评论要归到它自己那篇文章上"
>         );
>         assert_eq!(
>             stats.sentiments,
>             vec![("positive".to_string(), 1)],
>             "起始日当天的评论也要进标签分布"
>         );
>         assert_eq!(stats.intents, vec![("求更新".to_string(), 1)]);
>         assert_eq!(stats.topics, vec![("干货".to_string(), 1)]);
>         drop(dir);
>     }
>
>     #[test]
>     fn the_data_outside_the_period_is_left_out() {
>         // **周期外的数据在每一条 SQL 上都要被排除**：
>         // 总量、评论条数、三组标签、各文章评论数、表现最好的文章——
>         // **五条 SQL 各有自己的日期条件**，少写一条就漏。
>         // **旧用例只盯住了总量那一条**：它造了周期外的「丙」（阅读 999），
>         // 却一句都没提 `top_articles`。
>         let (dir, pool) = temp_pool();
>         let ip_id = seed_ip(&pool);
>         let c = crate::infra::db::conn(&pool).expect("取连接");
>         // **同一篇文章，两条发布记录**：一条在周期外、一条在周期内。
>         // **必须同一篇**：只有这样，「各文章评论数」那条 SQL 的日期条件
>         // 才看得见——文章在列表里（周期内的那条记录），
>         // 评论数却可能把周期外那条记录的评论也算进来。
>         let aid = crate::domain::test_support::insert_article(&c, ip_id, "甲", "正文").expect("建文章");
>         let rid_out = crate::domain::test_support::insert_publish_record(&c, aid, "zhihu")
>             .expect("建发布记录");
>         crate::domain::test_support::set_publish_record_published_at(
>             &c,
>             rid_out,
>             "2026-12-10 10:00:00",
>         )
>         .expect("写发布时间");
>         crate::domain::test_support::set_publish_record_metrics(&c, rid_out, 999, 99, 0, 0, 0)
>             .expect("写平台数据");
>         crate::domain::test_support::insert_comment(
>             &c,
>             rid_out,
>             "周期外的评论",
>             Some("negative"),
>             Some("质疑"),
>             Some("观点"),
>         )
>         .expect("建评论");
>         // 同一篇文章，周期内的那条发布记录。
>         let rid_in = crate::domain::test_support::insert_publish_record(&c, aid, "wechat")
>             .expect("建发布记录");
>         crate::domain::test_support::set_publish_record_published_at(
>             &c,
>             rid_in,
>             "2026-12-20 10:00:00",
>         )
>         .expect("写发布时间");
>         crate::domain::test_support::set_publish_record_metrics(&c, rid_in, 100, 10, 0, 0, 0)
>             .expect("写平台数据");
>         crate::domain::test_support::insert_comment(
>             &c,
>             rid_in,
>             "周期内的评论",
>             Some("positive"),
>             Some("求更新"),
>             Some("干货"),
>         )
>         .expect("建评论");
>         // 第二篇：周期内，不挂评论。
>         seed_publish(&c, ip_id, "乙", "2026-12-20 10:00:00", 50, 5);
>
>         let (start, end) = period_of("2026-12-18~2026-12-24");
>         let stats = collect_stats(&c, ip_id, start, end).expect("统计");
>         assert_eq!(stats.published, 2, "周期外的那条发布不算");
>         assert_eq!(stats.views, 150, "周期外的阅读 999 不算进来");
>         assert_eq!(stats.likes, 15);
>         assert_eq!(stats.comments, 1, "周期外那条发布记录上的评论也不算");
>         assert_eq!(
>             stats.top_articles.len(),
>             2,
>             "周期外那条发布记录不进「表现最好的文章」"
>         );
>         assert_eq!(stats.top_articles[0].title, "甲", "按阅读降序：100 在前");
>         assert_eq!(
>             stats.top_articles[0].views, 100,
>             "甲的阅读只算周期内那条记录（999 不算）"
>         );
>         assert_eq!(
>             stats.top_articles[0].comments, 1,
>             "甲的评论数只算周期内那条记录上的那条评论"
>         );
>         assert_eq!(
>             stats.sentiments,
>             vec![("positive".to_string(), 1)],
>             "周期外那条评论不进标签分布"
>         );
>         assert_eq!(stats.intents, vec![("求更新".to_string(), 1)]);
>         assert_eq!(stats.topics, vec![("干货".to_string(), 1)]);
>         drop(dir);
>     }
>
>     #[test]
>     fn a_record_with_many_comments_does_not_inflate_the_views() {
>         // **「拆成两条 SQL 是为了不让浏览量被 JOIN 放大」这个理由得有人守**。
>         // 旧用例里**确实有**挂 2~3 条评论的发布记录
>         // （`the_label_distribution_is_ordered_by_count` 那条挂了 3 条），
>         // 但**没有一条断言过那些记录的阅读合计**——
>         // 所以「把评论 JOIN 进主查询」算出来的浏览量没人看见。
>         // 这条用例挂 3 条评论**并且断言阅读是 100**：
>         // JOIN 之后那条记录变成 3 行，阅读会翻成 300。
>         let (dir, pool) = temp_pool();
>         let ip_id = seed_ip(&pool);
>         let c = crate::infra::db::conn(&pool).expect("取连接");
>         let rid = seed_publish(&c, ip_id, "挂三条评论", "2026-12-20 10:00:00", 100, 10);
>         for text in ["第一条", "第二条", "第三条"] {
>             crate::domain::test_support::insert_comment(
>                 &c,
>                 rid,
>                 text,
>                 Some("positive"),
>                 Some("求更新"),
>                 Some("干货"),
>             )
>             .expect("建评论");
>         }
>
>         let (start, end) = period_of("2026-12-18~2026-12-24");
>         let stats = collect_stats(&c, ip_id, start, end).expect("统计");
>         assert_eq!(stats.published, 1, "一条发布记录就是一条发布");
>         assert_eq!(stats.views, 100, "评论不该把浏览量放大成 300");
>         assert_eq!(stats.likes, 10, "评论不该把点赞放大成 30");
>         assert_eq!(stats.comments, 3, "三条评论都要算");
>         assert_eq!(
>             stats.top_articles[0].views, 100,
>             "表现最好的文章里的阅读也不能被放大"
>         );
>         assert_eq!(stats.top_articles[0].comments, 3);
>         drop(dir);
>     }
>
>     #[test]
>     fn the_saves_the_shares_and_the_fans_are_counted() {
>         // **收藏、转发、涨粉这三项旧用例一次都没碰过**：
>         // `seed_publish` 造数时它们全是 0，断言里也从来没出现过。
>         // **三个值互不相同**：一样的话「谁是谁」分不出来。
>         let (dir, pool) = temp_pool();
>         let ip_id = seed_ip(&pool);
>         let c = crate::infra::db::conn(&pool).expect("取连接");
>         let aid = crate::domain::test_support::insert_article(&c, ip_id, "甲", "正文").expect("建文章");
>         let rid = crate::domain::test_support::insert_publish_record(&c, aid, "zhihu")
>             .expect("建发布记录");
>         crate::domain::test_support::set_publish_record_published_at(&c, rid, "2026-12-20 10:00:00")
>             .expect("写发布时间");
>         crate::domain::test_support::set_publish_record_metrics(&c, rid, 100, 10, 3, 5, 7)
>             .expect("写平台数据");
>
>         let (start, end) = period_of("2026-12-18~2026-12-24");
>         let stats = collect_stats(&c, ip_id, start, end).expect("统计");
>         assert_eq!(stats.saves, 3, "收藏合计");
>         assert_eq!(stats.shares, 5, "转发合计");
>         assert_eq!(stats.fans, 7, "涨粉合计");
>         drop(dir);
>     }
>
>     #[test]
>     fn a_period_with_a_short_year_is_refused() {
>         // **两位**：chrono's `%Y` 照单全收 1~4 位，会被当成公元 26 年。
>         // 周期文本是**排序键**——定宽不成立的话字典序就不是时间序。
>         let err = parse_period("26-12-20~26-12-24").expect_err("应该报错");
>         assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
>         let err = parse_period("2026-12-18~26-12-24").expect_err("应该报错");
>         assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
>         // **三位**：公元 126 年也是「存在的日子」，同样得拒。
>         let err = parse_period("2026-12-18~126-12-24").expect_err("应该报错");
>         assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
>     }
>
>     #[test]
>     fn a_period_with_a_short_month_or_day_is_refused() {
>         // **月份与日期也必须定宽**：chrono's `%m` / `%d` 同样收 1 位。
>         let err = parse_period("2026-1-2~2026-1-9").expect_err("应该报错");
>         assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
>         let err = parse_period("2026-12-18~2026-1-9").expect_err("应该报错");
>         assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
>     }
>
>     #[test]
>     fn a_period_text_is_written_in_the_canonical_form() {
>         // **存进去的周期文本必须是规范文本**：
>         // `NaiveDate` 的 `Display` 一定是 `YYYY-MM-DD`（补零），
>         // 所以 `format_period` 的输出永远定宽。
>         let start = NaiveDate::from_ymd_opt(2026, 1, 2).expect("造起始日");
>         let end = NaiveDate::from_ymd_opt(2026, 1, 9).expect("造结束日");
>         assert_eq!(format_period(start, end), "2026-01-02~2026-01-09");
>     }
> ```
>
> **⑧ 强化 `the_prompt_carries_the_figures`**（**加 5 条断言，造数不变**）：
>
> ```rust
>         assert!(req.user.contains("点赞合计：30"), "提示词要带上点赞合计");
>         assert!(req.user.contains("收藏合计：10"), "提示词要带上收藏合计");
>         assert!(req.user.contains("转发合计：5"), "提示词要带上转发合计");
>         assert!(req.user.contains("涨粉合计：2"), "提示词要带上涨粉合计");
>         assert!(req.user.contains("评论条数：7"), "提示词要带上评论条数");
> ```
>
> **第四轮新增与加强的用例（造数与断言照这张表）**：
>
> | 用例 | 造数 | 断言 |
> |---|---|---|
> | `the_first_day_of_the_period_is_inside_it`（**新**） | 甲：一条发布记录在**起始日当天** `2026-12-18 00:00:00`，阅读 10、点赞 1，**挂一条评论**（`positive` / `求更新` / `干货`）；乙：一条发布记录在 `2026-12-24 23:59:59`，阅读 20、点赞 2 | `published == 2`、`views == 30`、`likes == 3`、`comments == 1`、`top_articles.len() == 2`、`top_articles[0].title == "最后一天"`、`top_articles[1].title == "第一天"`、`top_articles[1].comments == 1`、`sentiments == [("positive", 1)]`、`intents == [("求更新", 1)]`、`topics == [("干货", 1)]` |
> | `the_data_outside_the_period_is_left_out`（**新**） | **甲（同一篇）两条发布记录**：`2026-12-10`（周期外，阅读 999、点赞 99，**挂一条评论** `negative`/`质疑`/`观点`）与 `2026-12-20`（周期内，阅读 100、点赞 10，**挂一条评论** `positive`/`求更新`/`干货`）；乙：`2026-12-20`（周期内，阅读 50、点赞 5，不挂评论） | `published == 2`、`views == 150`、`likes == 15`、`comments == 1`、`top_articles.len() == 2`、`top_articles[0].title == "甲"`、`top_articles[0].views == 100`、`top_articles[0].comments == 1`、`sentiments == [("positive", 1)]`、`intents == [("求更新", 1)]`、`topics == [("干货", 1)]` |
> | `a_record_with_many_comments_does_not_inflate_the_views`（**新**） | 一篇文章、一条发布记录（阅读 100、点赞 10），**挂 3 条评论** | `published == 1`、`views == 100`、`likes == 10`、`comments == 3`、`top_articles[0].views == 100`、`top_articles[0].comments == 3` |
> | `the_saves_the_shares_and_the_fans_are_counted`（**新**） | 一篇文章、一条发布记录，阅读 100、点赞 10、**收藏 3、转发 5、涨粉 7**（三个值互不相同） | `stats.saves == 3`、`stats.shares == 5`、`stats.fans == 7` |
> | `a_period_with_a_short_year_is_refused`（**新**） | 无造数 | `parse_period("26-12-20~26-12-24")` 报「起始日期不对」；`parse_period("2026-12-18~26-12-24")` 报「结束日期不对」 |
> | `a_period_with_a_short_month_or_day_is_refused`（**新**） | 无造数 | `parse_period("2026-1-2~2026-1-9")` 报「起始日期不对」；`parse_period("2026-12-18~2026-1-9")` 报「结束日期不对」 |
> | `a_period_text_is_written_in_the_canonical_form`（**新**） | 无造数 | `format_period(2026-01-02, 2026-01-09) == "2026-01-02~2026-01-09"` |
> | `the_prompt_carries_the_figures`（**加强**，名字不变） | 造数不变 | 加断言「点赞合计：30」「收藏合计：10」「转发合计：5」「涨粉合计：2」「评论条数：7」 |
> | `the_default_period_is_the_last_seven_days_including_today`（**加强**，名字不变） | 无造数 | 前后各取一次 `Local::now().date_naive()`，断言结束日是其中之一 |
>
> **⑨ Task 4 的连带改动**：`build_digest` 解析完周期之后**要归一化**，
> 提示词里与库里都用规范文本：
>
> ```rust
>     let (start, end) = feedback::parse_period(&period)?;
>     // **周期归一化**：写进提示词的与存进库的都用规范文本。
>     let period = feedback::format_period(start, end);
> ```

**第五轮整改（代码质量审查挑出来的，写代码之前先改好）**：

> **为什么要再开一轮**：代码质量审查独立挑出**一条假注释**与**四条存活变异**。
> 第四轮补的是「周期的时间边界」，
> 这一轮补的是**「归一化没人守」**与**「分组键少一列没人守」**——
> 形状一模一样：**实现了，但没有任何一条用例会因为它坏掉而变红**。
>
> **一条假注释**（`a_record_with_many_comments_does_not_inflate_the_views` 开头）：
> 原文写「旧用例里每条发布记录恰好挂 1 条评论」——
> **这句是假的**：`the_label_distribution_is_ordered_by_count`
> 给**同一条**发布记录挂了 **3 条**评论，
> `the_label_distribution_breaks_ties_by_label` 挂了 **2 条**。
> 结论没错，理由错了：**没有任何一条旧用例断言过那些记录的阅读合计**
> （那两条只断言了标签分布，一条 views 都没碰），
> 所以「把评论 JOIN 进主查询」算出来的浏览量没人看见。
> （**第四轮整改说明里的第 3 条把这句话也写错了，一并订正。**）
>
> **四条存活变异**：
>
> 1. **`save` 里的周期归一化删掉** → 38 条用例**全绿**。
> 2. **`get_by_period` 里的周期归一化删掉** → **全绿**。
> 3. **`parse_period` 里的 `from.trim()` / `to.trim()` 删掉** → **全绿**。
> 4. **`top_articles` 的 `GROUP BY a.id, a.title` → `GROUP BY a.title`** → **全绿**。
>
> **为什么全是绿的**：
>
> - 38 条用例里的周期字面量**全是规范文本**
>   （`2026-12-18~2026-12-24` 那一串），
>   归一化在这些用例里是**恒等变换**——删掉它，行为一模一样。
>   而 `parse_period` **明确接受**两边的空格
>   （`" 2026-12-18 ~ 2026-12-24 "` 现在能解析），
>   所以归一化**是可观察的**——只是没人看。
>   真删了 `save` 里的归一化还会出事：
>   存的是 `" 2026-12-18 ~ 2026-12-24 "`，
>   `save` 末尾自己用归一化后的键去读，**读不到自己刚写的那一行**
>   ——`save` 明明 INSERT 成功了，却返回「复盘摘要不存在」。
> - **没有任何一条用例造过同标题的两篇文章**：
>   `top_articles` 的分组键少写一个 `a.id`，
>   两篇同标题的文章会被并成一行，阅读数被加起来
>   （100 + 50 → 150），「表现最好的文章」列表里凭空少一条。
>
> **第五轮要改的生产代码（照抄，注释也要抄）**：
>
> **① 订正那条假注释**（`a_record_with_many_comments_does_not_inflate_the_views` 开头三行，
> 换成下面这四行——**只改注释，不改断言**）：
>
> ```rust
>         // **「拆成两条 SQL 是为了不让浏览量被 JOIN 放大」这个理由得有人守**。
>         // 旧用例里**确实有**挂 2~3 条评论的发布记录
>         // （`the_label_distribution_is_ordered_by_count` 那条挂了 3 条），
>         // 但**没有一条断言过那些记录的阅读合计**——
>         // 所以「把评论 JOIN 进主查询」算出来的浏览量没人看见。
>         // 这条用例挂 3 条评论**并且断言阅读是 100**：
>         // JOIN 之后那条记录变成 3 行，阅读会翻成 300。
> ```
>
> **② `save` 的函数文档写明「周期不合法直接报错、一条都不写」**
> （第四轮起 `save` 不再只是「归一化」，它还会**拒绝**不合法的周期；
> 函数文档一个字没提，行为变了文档没变）：
>
> ```rust
> /// 把复盘结论写进库（**同一个周期重跑就覆盖**）。
> ///
> /// **周期先归一化**：调用方给的文本两边的空格会被去掉，
> /// 存进库的是规范文本（`起始日~结束日`）。
> /// **周期不合法就直接报错、一条都不写**——
> /// 免得库里落下一条永远查不回来的摘要。
> ///
> /// **`created_at` 不动**：它是「这行第一次建的时间」，不是「最后一次复盘的时间」。
> /// `feedback_digest` **没有 `updated_at` 列**——加一列要写迁移 006，
> /// **本切片不做**（登记成推迟项）。
> ```
>
> **③ 两条注释里的「五条 SQL」改成「七条 SQL」**
> （**带日期条件的 SQL 一共七条**：总量、评论条数、三组标签
> ——**那是三个独立常量**——各文章评论数、表现最好的文章；
> 按「五条」去看会漏改三处）：
>
> ```rust
>         // **给乙挂一条评论**：一条评论都不造的话，
>         // 评论条数那条 SQL 与三组标签分布 SQL 的 `a.ip_id = ?1` 摘掉后
>         // **一个字节都不会变**——跨人设隔离就只覆盖了 7 条 SQL 里的 2 条。
> ```
>
> ```rust
>         // **周期外的数据在每一条 SQL 上都要被排除**：
>         // 总量、评论条数、三组标签（**三个独立常量**）、各文章评论数、表现最好的文章——
>         // **七个 SQL 各有自己的日期条件**，少写一条就漏。
>         // **旧用例只盯住了总量那一条**：它造了周期外的「丙」（阅读 999），
>         // 却一句都没提 `top_articles`。
> ```
>
> **第五轮新增与加强的用例**：
>
> | 用例 | 状态 | 钉住什么 |
> |---|---|---|
> | `the_period_is_normalized_on_the_way_in_and_out` | **新增** | `save` 与 `get_by_period` 的归一化（第 51、52 条） |
> | `a_period_with_spaces_around_the_dates_is_accepted` | **新增** | `parse_period` 的两处 `trim()`（第 53、54 条） |
> | `two_articles_with_the_same_title_are_not_merged` | **新增** | `GROUP BY a.id, a.title`（第 55 条） |
> | `a_period_with_a_short_year_is_refused` | **加强** | 三位年份（第 56 条） |
> | `the_conclusion_given_by_the_model_is_parsed` | **加强** | `summary.trim()`（第 57 条） |
>
> **新用例的完整代码（照抄）**：
>
> ```rust
>     #[test]
>     fn the_period_is_normalized_on_the_way_in_and_out() {
>         // **归一化不是装饰**：存进去的与查出来的必须是同一份文本，
>         // 否则同一段日期会落成两种写法——
>         // 存的是「2026-12-18 ~ 2026-12-24」，
>         // 查的是「2026-12-18~2026-12-24」，于是「刚复盘完却查不到」。
>         // **喂带空格的周期**：`parse_period` 接受首尾空格，
>         // 存进库的必须是规范文本。
>         let (dir, pool) = temp_pool();
>         let ip_id = seed_ip(&pool);
>         let c = crate::infra::db::conn(&pool).expect("取连接");
>         let content = DigestContent {
>             summary: "整体还行".into(),
>             directives: "多用反例".into(),
>             top_topics: vec!["反例".into()],
>             bad_topics: vec!["口号".into()],
>         };
>         let saved = save(&c, ip_id, " 2026-12-18 ~ 2026-12-24 ", &content).expect("存");
>         assert_eq!(
>             saved.period, "2026-12-18~2026-12-24",
>             "存进去的必须是规范文本"
>         );
>         // **查的时候也要走同一套归一化**：调用方给的文本同样带空格，
>         // 查到的是同一行。
>         let read = get_by_period(&c, ip_id, " 2026-12-18 ~ 2026-12-24 ").expect("读");
>         assert_eq!(read.id, saved.id, "查的时候也要走同一套归一化");
>         assert_eq!(read.period, "2026-12-18~2026-12-24");
>         drop(dir);
>     }
> ```
>
> ```rust
>     #[test]
>     fn a_period_with_spaces_around_the_dates_is_accepted() {
>         // **周期文本的两边可以有空格**：`parse_period` 先整体 trim，
>         // 再把 `~` 两边各 trim 一次——
>         // 「 2026-12-18 ~ 2026-12-24 」这种写法不该被拒。
>         let (start, end) = parse_period(" 2026-12-18 ~ 2026-12-24 ").expect("应该接受");
>         assert_eq!(
>             start,
>             NaiveDate::from_ymd_opt(2026, 12, 18).expect("起始日"),
>             "起始日"
>         );
>         assert_eq!(
>             end,
>             NaiveDate::from_ymd_opt(2026, 12, 24).expect("结束日"),
>             "结束日"
>         );
>     }
> ```
>
> ```rust
>     #[test]
>     fn two_articles_with_the_same_title_are_not_merged() {
>         // **同标题的两篇文章是两篇文章**：标题会重复，id 不会。
>         // `top_articles` 的 `GROUP BY a.id, a.title` 少写一个 `a.id`，
>         // 两篇就被并成一行，阅读数被加起来——
>         // 那是「表现最好的文章」列表里凭空少一条。
>         let (dir, pool) = temp_pool();
>         let ip_id = seed_ip(&pool);
>         let c = crate::infra::db::conn(&pool).expect("取连接");
>         // **同标题、不同阅读**：并成一条的话阅读会变成 150。
>         seed_publish(&c, ip_id, "同一个标题", "2026-12-20 10:00:00", 100, 10);
>         seed_publish(&c, ip_id, "同一个标题", "2026-12-20 10:00:00", 50, 5);
>
>         let (start, end) = period_of("2026-12-18~2026-12-24");
>         let stats = collect_stats(&c, ip_id, start, end).expect("统计");
>         assert_eq!(stats.published, 2, "两篇文章就是两条发布记录");
>         assert_eq!(stats.top_articles.len(), 2, "同标题的两篇不能被并成一条");
>         // **阅读要分开**：并成一条的话这里是 150。
>         let mut views: Vec<i64> = stats.top_articles.iter().map(|a| a.views).collect();
>         views.sort_unstable();
>         assert_eq!(views, vec![50, 100], "同标题的两篇的阅读要分开算");
>         drop(dir);
>     }
> ```
>
> **两条加强的用例（照抄替换）**：
>
> `a_period_with_a_short_year_is_refused`——**三位年份也没人钉**
> （第 48 条只钉了「两位」）：
>
> ```rust
>     #[test]
>     fn a_period_with_a_short_year_is_refused() {
>         // **两位**：chrono's `%Y` 照单全收 1~4 位，会被当成公元 26 年。
>         // 周期文本是**排序键**——定宽不成立的话字典序就不是时间序。
>         let err = parse_period("26-12-20~26-12-24").expect_err("应该报错");
>         assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
>         let err = parse_period("2026-12-18~26-12-24").expect_err("应该报错");
>         assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
>         // **三位**：公元 126 年也是「存在的日子」，同样得拒。
>         let err = parse_period("2026-12-18~126-12-24").expect_err("应该报错");
>         assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
>     }
> ```
>
> `the_conclusion_given_by_the_model_is_parsed`——**`summary` 的 `trim()` 没人钉**
> （`directives` 的 trim 被「空就报错」那条间接钉住了，`summary` 没有）：
>
> ```rust
>     #[test]
>     fn the_conclusion_given_by_the_model_is_parsed() {
>         let raw = "```json\n{\"summary\": \"  整体还行  \", \"directives\": \"多用反例\", \"topTopics\": [\"反例\"], \"badTopics\": []}\n```";
>         let out = parse_content(raw).expect("解析");
>         assert_eq!(out.summary, "整体还行", "摘要的首尾空格要去掉");
>         assert_eq!(out.directives, "多用反例");
>         assert_eq!(out.top_topics, vec!["反例".to_string()]);
>         assert!(out.bad_topics.is_empty());
>     }
> ```
>
> **第五轮新增的变异（接在第 50 条后面，一共 7 条）**：
>
> | 序 | 钉住的用例 | 怎么改坏 |
> |---|---|---|
> | 51 | `the_period_is_normalized_on_the_way_in_and_out` | `save` 里的 `let period = format_period(start, end);` → `let period = format_period(start, end).replace('~', " ~ ");`（**存进去的成了带空格的文本**，`save` 末尾自己读回来就查不到） |
> | 52 | `the_period_is_normalized_on_the_way_in_and_out` | `get_by_period` 里的 `let period = format_period(start, end);` → `let period = format_period(start, end).replace('~', " ~ ");`（**查的时候用的键跟存的不一样**） |
> | 53 | `a_period_with_spaces_around_the_dates_is_accepted` | `parse_period` 里的 `let from = from.trim();` → **删掉这一行** |
> | 54 | `a_period_with_spaces_around_the_dates_is_accepted` | `parse_period` 里的 `let to = to.trim();` → **删掉这一行** |
> | 55 | `two_articles_with_the_same_title_are_not_merged` | `top_articles` 里的 `GROUP BY a.id, a.title` → `GROUP BY a.title` |
> | 56 | `a_period_with_a_short_year_is_refused` | `is_canonical_date` 里的 `year.len() == 4` → `year.len() >= 3`（**第 48 条钉的是两位，三位没人盯**） |
> | 57 | `the_conclusion_given_by_the_model_is_parsed` | `parse_content` 里的 `let summary = parsed.summary.trim().to_string();` → `let summary = parsed.summary.clone();` |
>
> **第 51、52 条为什么用 `.replace('~', " ~ ")` 而不是「删掉那两行」**：
> 删掉那两行会让 `period` 从 `String` 变回 `&str`，
> 后面 `&period` 就成了 `&&str`，**编不过**——
> 那测的是「类型对不对」，不是「归一化有没有做」。
> `.replace` 改的是**行为**（存进去的文本不是规范文本），
> 类型不变，才是「归一化被改坏」的真变异。
>
> **用例从 38 条变 41 条，变异从 50 处变 57 处。**
>
> **第五轮推迟的（登记进切片的推迟项，不在本轮做）**：
>
> - 错误文案只说「年份四位，月份与日期各两位」，
>   但分隔符写错（`2026/12/18`）时也报这一条——文案没覆盖分隔符。
> - `build_request` 的「（无）」分支（空话题列表、空分布）没有用例。
> - `AND pr.published_at IS NOT NULL` 只写在总量 SQL 里，
>   另外六条没有——七处写法不一致，且这一句在语义上是冗余的
>   （`substr(NULL, 1, 10)` 是 NULL，WHERE 本来就不收）。
> - 两条旧用例与新用例重复
>   （`the_publish_data_inside_the_period_is_counted` 的断言值与
>   `the_data_outside_the_period_is_left_out` 一模一样；
>   `an_article_on_the_last_day_of_the_period_is_not_missed` 的「最后一天」
>   已被 `the_first_day_of_the_period_is_inside_it` 覆盖）。
> - `collect_stats(&c, ip_id, period_of("...").0, period_of("...").1)`
>   把 `period_of` 调了两次，与全文件其余二十多处写法不一致。
> - `domain/ip_profile.rs:105-111` 的行号引用实际在 110-113 行。
> - `label_distribution` 的文档说「列名要拼进 SQL，所以不许拿外部字符串往里塞」，
>   但这个函数**不做任何拼接**——三个常量里的列名是写死的。
> - 标签 SQL 的 `ORDER BY COUNT(*) DESC, c.xxx ASC` 去掉 `, c.xxx ASC` 之后
>   SQLite 的输出顺序未指定，那条用例**可能照样绿**——没法确认。

**第六轮整改（代码质量审查挑出来的最后两口，写代码之前先改好）**：

> 第五轮补的是「周期的时间边界」，
> 这一轮补的是**最后两个没人盯的口子**——
> **生产代码的行为一个字都不许改**，只补两条用例与一句注释。
>
> **① `save` 的函数文档承诺「周期不合法就直接报错、一条都不写」，
> 但一条用例都没钉住。**
>
> 那是第五轮新写的文档（`save` 从第四轮起就不只是「归一化」，它还会**拒绝**不合法的周期）。
> 既有四十一条用例里 `save` 的九处调用**全部传合法周期**。
>
> **为什么这条重要**：周期坏掉时如果照样落库，
> 库里会留下一条 `period` 是脏文本的摘要，
> 而 `get_by_period` 也要过 `parse_period`——
> **那条摘要永远查不回来**，正是那段文档要防的后果。
>
> **② `2026-02-30`（二月三十号）那条路没人走过。**
>
> `is_canonical_date` 的文档里点名了它
> （「**只管定宽，不管「是不是个存在的日子」**：那件事交给 chrono 的解析」）。
> 但 `2026-02-30` 的**位宽是合法的**（年四位、月两位、日两位），
> 它走的是 **`NaiveDate::parse_from_str` 失败**那条路——
> 与既有用例里的 `2026/12/18`（被**位宽检查**挡下的）**不是同一条路**，
> 既有四十一条用例**一条都没走到那里**。

> **第六轮要改的生产代码（照抄，注释也要抄）**：
>
> 把
>
> ```rust
> pub fn parse_period(period: &str) -> Result<(NaiveDate, NaiveDate), String> {
>     let trimmed = period.trim();
> ```
>
> 改成
>
> ```rust
> pub fn parse_period(period: &str) -> Result<(NaiveDate, NaiveDate), String> {
>     // **整体先 trim 一次**——其实**是冗余的**：`~` 两边各 trim 一次已经吃干净了，
>     // 删掉它行为不变（等价变异，没有用例会红）。
>     // 留着是因为「先去掉整体空白」这件事一眼看得见。
>     let trimmed = period.trim();
> ```
>
> **不许删那一行**：它不是 bug，只是冗余。
> **这一轮只补说明**——省得后人以为它是承重的。

> **第六轮新增的用例**：
>
> | 用例 | 状态 | 钉住什么 |
> |---|---|---|
> | `a_digest_with_an_invalid_period_is_not_written` | **新增** | `save` 遇到不合法周期时**一条都不写**（第 58 条） |
> | `a_period_with_a_nonexistent_date_is_refused` | **新增** | **chrono 解析失败那条路**（第 59 条） |
>
> **新用例的完整代码（照抄）**：
>
> ```rust
>     #[test]
>     fn a_digest_with_an_invalid_period_is_not_written() {
>         // **周期不合法时，一条都不写**。
>         //
>         // **这是 `save` 的函数文档承诺**——文档说了就得有用例兜着：
>         // 周期坏掉时如果照样落库，库里会留下一条 `period` 是脏文本的摘要，
>         // 而 `get_by_period` 也要过 `parse_period`，
>         // **那条摘要永远查不回来**。
>         let (dir, pool) = temp_pool();
>         let ip_id = seed_ip(&pool);
>         let c = crate::infra::db::conn(&pool).expect("取连接");
>         let content = DigestContent {
>             summary: "整体还行".into(),
>             directives: "多用反例".into(),
>             top_topics: vec!["反例".into()],
>             bad_topics: vec!["口号".into()],
>         };
>         // **少了 `~`**：不是「起始日~结束日」的形状。
>         let err = save(&c, ip_id, "2026-12-18", &content).expect_err("周期不合法应该报错");
>         assert!(err.contains("复盘周期的格式不对"), "实际: {err}");
>         // **一条都不写**：库里还是空的。
>         let all = list(&c, ip_id, Some(10)).expect("列复盘");
>         assert!(
>             all.is_empty(),
>             "周期不合法时不该写进库，实际写进去了: {all:?}"
>         );
>         drop(dir);
>     }
> ```
>
> ```rust
>     #[test]
>     fn a_period_with_a_nonexistent_date_is_refused() {
>         // **位宽对、但日子不存在**，也得拒。
>         //
>         // **`2026-02-30` 的位宽是合法的**（年四位、月两位、日两位），
>         // 所以 `is_canonical_date` 放它过关——
>         // 它走的是 **chrono 解析失败**那条路，
>         // 与 `2026/12/18` 那种（被位宽检查挡下的）**不是同一条路**。
>         //
>         // **二月没有三十号**。
>         let err = parse_period("2026-02-30~2026-03-05").expect_err("应该报错");
>         assert!(err.contains("复盘周期的起始日期不对"), "实际: {err}");
>         let err = parse_period("2026-01-01~2026-02-30").expect_err("应该报错");
>         assert!(err.contains("复盘周期的结束日期不对"), "实际: {err}");
>     }
> ```
>
> **第六轮新增的变异（接在第 57 条后面，一共 2 条）**：
>
> | 序 | 钉住的用例 | 怎么改坏 |
> |---|---|---|
> | 58 | `a_digest_with_an_invalid_period_is_not_written` | `save` 里那两行——`// **周期先归一化**：存进去的必须是规范文本。` 下面紧跟的 `let (start, end) = parse_period(period)?;` → `let (start, end) = parse_period(period).unwrap_or((NaiveDate::MIN, NaiveDate::MIN));`（**只改 `save` 里的那一处**，`get_by_period` 里同形的那一行不许动） |
> | 59 | `a_period_with_a_nonexistent_date_is_refused` | `parse_period` 里 `let start = NaiveDate::parse_from_str(from, "%Y-%m-%d")` 后面那行 `.map_err(\|_\| "复盘周期的起始日期不对: 请写成 2026-12-18 这样的格式".to_string())?;` → `.unwrap_or_default();`（**`NaiveDate` 在 chrono 0.4 里实现了 `Default`，默认是 1970-01-01**；`unwrap_or_default()` 之后 `2026-02-30~2026-03-05` 就变成「起始日 1970-01-01、结束日 2026-03-05」，**周期说得通**，于是本该报错的地方不报错） |
>
> **第 58 条为什么只改 `save` 不改 `get_by_period`**：
> `parse_period(period)?` 这一行在 `save` 与 `get_by_period` 里**长得一模一样**——
> 变异锚点必须唯一，所以要连着上面那行**不一样的注释**一起替换。
> `get_by_period` 里那一处**不许动**：动了会连累别的用例，验的就不是这条了。
>
> **第 59 条为什么不用「改文案」**：
> 那条用例要钉的是「**日子不存在时得被拒**」这个**行为**，不是某句文案。
> 改文案只会证明「用例断言了这句话」，
> 证明不了「坏日子会被挡住」。
>
> **用例从 41 条变 43 条，变异从 57 处变 59 处。**

**第七轮整改（第六轮代码质量审查挑出来的最后一口，必须修）**：

> 第六轮代码质量审查的结论是 **❌ 有必须修（1 条必须修 + 4 条建议）**。
>
> **必须修的那一条**：`parse_period` 里 chrono 解析失败那条路，
> 与**位宽检查**那条路**共用前缀**「复盘周期的起始日期不对」。
> 两条路共用一句话，后果有两个：
>
> 1. **用户被带偏**：写 `2026-02-30` 的人**格式写对了**，
>    却被告知「请写成 2026-12-18 这样的格式」——照着改还是错。
> 2. **测试护不住**：**把两条路的文案对调，用例照样绿**。
>
> **所以这一轮要把两种坏法分成两句话**——
> 「格式不对」与「不存在」是两种错，提示要分开。
>
> **这一轮要改的生产代码**：
>
> 把
>
> ```rust
>     let start = NaiveDate::parse_from_str(from, "%Y-%m-%d")
>         .map_err(|_| "复盘周期的起始日期不对: 请写成 2026-12-18 这样的格式".to_string())?;
>     let end = NaiveDate::parse_from_str(to, "%Y-%m-%d")
>         .map_err(|_| "复盘周期的结束日期不对: 请写成 2026-12-24 这样的格式".to_string())?;
> ```
>
> 改成
>
> ```rust
>     let start = NaiveDate::parse_from_str(from, "%Y-%m-%d")
>         .map_err(|_| format!("复盘周期的起始日期不存在: {from} 不是一个存在的日子"))?;
>     let end = NaiveDate::parse_from_str(to, "%Y-%m-%d")
>         .map_err(|_| format!("复盘周期的结束日期不存在: {to} 不是一个存在的日子"))?;
> ```
>
> **位宽检查那两条一个字都不许动**
> （`复盘周期的起始日期不对: 请写成 2026-12-18 这样的格式（年份四位，月份与日期各两位）`
> 与结束日那条）。
>
> **`parse_period` 的文档要补一段**：
>
> 把
>
> ```rust
> /// **日期必须定宽**（年份四位、月份与日期各两位）——
> /// 理由见 [`is_canonical_date`]。
> pub fn parse_period(period: &str) -> Result<(NaiveDate, NaiveDate), String> {
> ```
>
> 改成
>
> ```rust
> /// **日期必须定宽**（年份四位、月份与日期各两位）——
> /// 理由见 [`is_canonical_date`]。
> ///
> /// **日期的两种坏法，文案要分开**：
> /// - **格式不对**（位宽不对，如 `2026-1-2`）→ 说「请写成 2026-12-18 这样的格式」；
> /// - **日子不存在**（位宽对、但那天不存在，如 `2026-02-30`）→ 说「不存在」。
> ///
> /// **分成两句不是为了啰嗦**：共用一句的话，
> /// **把两条路的文案对调，用户就会收到「格式不对」去改一个格式没问题的日期**。
> pub fn parse_period(period: &str) -> Result<(NaiveDate, NaiveDate), String> {
> ```
>
> **第六轮引用的那段用例代码，本轮改成了下面这样**
> （**断言要能区分两条路**——共用一句的话，对调之后测试照样绿）：
>
> ```rust
>     #[test]
>     fn a_period_with_a_nonexistent_date_is_refused() {
>         // **位宽对、但日子不存在**，也得拒。
>         //
>         // **`2026-02-30` 的位宽是合法的**（年四位、月两位、日两位），
>         // 所以 `is_canonical_date` 放它过关——
>         // 它走的是 **chrono 解析失败**那条路，
>         // 与 `2026/12/18` 那种（被位宽检查挡下的）**不是同一条路**。
>         //
>         // **二月没有三十号**。
>         //
>         // **两条路要有各自的文案**：位宽不对说的是「格式不对」，
>         // 日子不存在说的是「不存在」。
>         // **断言要能区分这两条路**——
>         // 共用一句的话，把两条路的文案对调，测试照样绿，
>         // 错话就说不出去了。
>         let err = parse_period("2026-02-30~2026-03-05").expect_err("应该报错");
>         assert!(err.contains("复盘周期的起始日期不存在"), "实际: {err}");
>         assert!(err.contains("2026-02-30"), "要指出用户写的那一天: {err}");
>         assert!(
>             !err.contains("起始日期不对"),
>             "日子不存在不该说「格式不对」: {err}"
>         );
>         let err = parse_period("2026-01-01~2026-02-30").expect_err("应该报错");
>         assert!(err.contains("复盘周期的结束日期不存在"), "实际: {err}");
>         assert!(err.contains("2026-02-30"), "要指出用户写的那一天: {err}");
>         assert!(
>             !err.contains("结束日期不对"),
>             "日子不存在不该说「格式不对」: {err}"
>         );
>     }
> ```
>
> **既有那两条位宽用例一个字都不许动**：
> `a_period_with_a_short_year_is_refused`（`26-12-20`）与
> `a_period_with_a_short_month_or_day_is_refused`（`2026-1-2`）
> 走的是**位宽检查**那条路，文案仍然是「起始日期不对 / 结束日期不对」。
>
> **另外三处改动**：
>
> 1. **`a_digest_with_an_invalid_period_is_not_written` 的断言顺序**：
>    **先验行为、再验文案**——文案断言在前时，
>    `save` 一边写库一边报错的话，测试会先停在文案那条上，
>    **人看不到真正坏掉的地方**。改成
>
>    ```rust
>         // **少了 `~`**：不是「起始日~结束日」的形状。
>         let result = save(&c, ip_id, "2026-12-18", &content);
>         // **先验行为，再验文案**：行为坏掉时，
>         // 先看到的是「写进去了」这条，而不是被一句文案挡住。
>         let all = list(&c, ip_id, Some(10)).expect("列复盘");
>         assert!(
>             all.is_empty(),
>             "周期不合法时不该写进库，实际写进去了: {all:?}"
>         );
>         let err = result.expect_err("周期不合法应该报错");
>         assert!(err.contains("复盘周期的格式不对"), "实际: {err}");
>     ```
>
> 2. **`a_period_with_spaces_around_the_dates_is_accepted` 的注释**：
>    原注释写「先整体 trim，再把 `~` 两边各 trim 一次」，
>    读起来像**外层那次 trim 在干活**——而它其实是冗余的（第六轮已注明）。
>    **注释必须说真话。** 改成
>
>    ```rust
>         // **周期文本的两边可以有空格**：`parse_period` 把 `~` 两边各 trim 一次——
>         // 「 2026-12-18 ~ 2026-12-24 」这种写法不该被拒。
>         //
>         // **承重的是内层那两次 trim**：`~` 两边各 trim 一次就已经吃干净了，
>         // **外层那次整体 trim 是冗余的**（删掉它行为不变）。
>     ```
>
> 3. **两条新用例**：补上「（无）」两个分支与「周期排序」的覆盖。
>
> **第七轮新增的用例**：
>
> | 用例 | 状态 | 钉住什么 |
> |---|---|---|
> | `an_empty_stats_says_so_in_the_prompt` | **新增** | 四个空段都要写明「（无）」（第 62、63 条） |
> | `the_order_is_by_the_start_date_and_then_by_the_end_date` | **新增** | 周期按起始日降序；起始日相同时按结束日降序（第 64 条） |
>
> **新用例的完整代码（照抄）**：
>
> ```rust
>     #[test]
>     fn an_empty_stats_says_so_in_the_prompt() {
>         // **没有数据时，提示词里要明写「（无）」**。
>         //
>         // **空段不能就这么空着**：模型看到一段空白，
>         // 要么以为「数据漏查了」，要么自己编一个。
>         // **四个空段**（三个分布 + 一份阅读最高的几篇）都要写明「（无）」。
>         let stats = DigestStats {
>             published: 0,
>             views: 0,
>             likes: 0,
>             saves: 0,
>             shares: 0,
>             fans: 0,
>             comments: 0,
>             top_articles: vec![],
>             sentiments: vec![],
>             intents: vec![],
>             topics: vec![],
>         };
>         let req = build_request(&stats, "2026-12-18~2026-12-24", "m", 0.2, MAX_TOKENS);
>         assert!(
>             req.user.matches("- （无）").count() == 4,
>             "四个空段都要写明「（无）」，实际: {}",
>             req.user.matches("- （无）").count()
>         );
>         assert!(req.user.contains("发布条数：0"), "提示词要带上发布条数");
>     }
> ```
>
> ```rust
>     #[test]
>     fn the_order_is_by_the_start_date_and_then_by_the_end_date() {
>         // **周期排序按 `period` 的字典序**：起始日先比，起始日一样时结束日再比。
>         //
>         // **两句话都要钉住**：模块文档写着
>         // 「结束日只在两段周期的起始日相同时才参与比较」——
>         // 「起始日不同时结束日不参与」与「起始日相同时结束日参与」是两句话，
>         // 只测一句的话，另一句没人管。
>         let (dir, pool) = temp_pool();
>         let ip_id = seed_ip(&pool);
>         let c = crate::infra::db::conn(&pool).expect("取连接");
>         // **插入顺序是有意的**：D 先于 C 插入。
>         // D 与 C 的起始日一样、结束日不同——
>         // **只有真按结束日排，D 才在 C 前面**；
>         // 一旦排序退化成「只按起始日排」，并列时就会落成「后插入的在前」，
>         // 顺序反过来，本用例变红。
>         for p in [
>             "2026-12-01~2026-12-31", // 起始日最早，结束日最晚
>             "2026-12-02~2026-12-03", // 起始日比上面晚，结束日比上面早
>             "2026-12-10~2026-12-20", // 与下一条起始日相同，结束日更晚
>             "2026-12-10~2026-12-12", // 与上一条起始日相同，结束日更早
>         ] {
>             save(
>                 &c,
>                 ip_id,
>                 p,
>                 &DigestContent {
>                     summary: "结论".into(),
>                     directives: "指令".into(),
>                     top_topics: vec![],
>                     bad_topics: vec![],
>                 },
>             )
>             .expect("存");
>         }
>         let all = list(&c, ip_id, Some(10)).expect("列");
>         let periods: Vec<&str> = all.iter().map(|d| d.period.as_str()).collect();
>         assert_eq!(
>             periods,
>             vec![
>                 "2026-12-10~2026-12-20",
>                 "2026-12-10~2026-12-12",
>                 "2026-12-02~2026-12-03",
>                 "2026-12-01~2026-12-31",
>             ],
>             "周期要按起始日降序；起始日相同时按结束日降序"
>         );
>         drop(dir);
>     }
> ```
>
> **第七轮新增的变异（接在第 59 条后面，一共 5 条）**：
>
> | 序 | 钉住的用例 | 怎么改坏 |
> |---|---|---|
> | 60 | `a_period_with_a_nonexistent_date_is_refused` | `parse_period` 里**结束日**那两行——`.map_err(\|_\| format!("复盘周期的结束日期不存在: {to} 不是一个存在的日子"))?;` → `.unwrap_or_default();`（**`NaiveDate` 在 chrono 0.4 里实现了 `Default`，默认是 1970-01-01**；于是 `2026-01-01~2026-02-30` 变成「起始日 2026-01-01、结束日 1970-01-01」，`start > end` 拦下来，报的是「起始日期不能晚于结束日期」而不是「结束日期不存在」——本用例断言的是后者，**照样变红**） |
> | 61 | `a_period_with_a_nonexistent_date_is_refused` | **把起始日与结束日两条 chrono 文案对调**：起始日那条改成 `format!("复盘周期的结束日期不存在: {from} 不是一个存在的日子")`，结束日那条改成 `format!("复盘周期的起始日期不存在: {to} 不是一个存在的日子")`（**这条专门验「两条路的文案没有混」**——第六轮那条文案共用前缀「起始日期不对」，对调之后测试照样绿） |
> | 62 | `an_empty_stats_says_so_in_the_prompt` | `build_request` 里 `if stats.top_articles.is_empty() { body.push_str("- （无）\n"); }` → **整段删掉**（`if` 与它的花括号一起）。于是「（无）」从 4 处变成 3 处 |
> | 63 | `an_empty_stats_says_so_in_the_prompt` | `format_distribution` 里 `if items.is_empty() { return "- （无）\n".to_string(); }` → `return String::new();`。于是三个分布段都不写「（无）」，「（无）」从 4 处变成 1 处 |
> | 64 | `the_order_is_by_the_start_date_and_then_by_the_end_date` | `list` 里 SQL 的 `ORDER BY period DESC, id DESC LIMIT ?2` → `ORDER BY substr(period, 1, 10) DESC, id DESC LIMIT ?2`（**只改 `list` 里那一处**，`latest_directives` 里同形的那一行**不许动**）。排序退化成「只按起始日排」，D 与 C 并列时按 `id DESC` 排成 **C 在 D 前面**，与期望相反；**既有的 `the_list_is_ordered_by_period_descending` 不会变红**（那两段的起始日不同）——这正是本用例的价值 |
>
> **第 60 条为什么值得单独做**：第六轮的变异 59 只验了**起始日**那条解析路径，
> **结束日那条路径从来没被变异验过**——测试层有断言，变异层却是空的。
>
> **第 61 条为什么必要**：这是「必须修」那条的核心——
> **共用前缀的文案，对调之后测试不会红**。
> 只有文案彻底分开（`不对` vs `不存在`），对调才会被抓住。
>
> **第六轮第 59 条的锚点文案变了**
> （`.map_err(\|_\| "复盘周期的起始日期不对: 请写成 2026-12-18 这样的格式".to_string())?;`
> → `.map_err(\|_\| format!("复盘周期的起始日期不存在: {from} 不是一个存在的日子"))?;`），
> **照第六轮那段文字去改会找不到锚点**。
>
> **用例从 43 条变 45 条，变异从 59 处变 64 处。**

**第八轮整改（第七轮实现者自己报出来的硬约束违反，必须修）**：

> 第七轮整改（`10c01a8`）把「日期格式不对」与「日子不存在」分成两句话，**方向是对的**——
> 但它引入了一个**新的硬约束违反**，**第七轮的实现者自己报了出来**：
>
> 新文案把**用户输入原样回显**进了错误消息：
>
> ```rust
> .map_err(|_| format!("复盘周期的起始日期不存在: {from} 不是一个存在的日子"))?;
> ```
>
> 而 `from` 是**未经净化的用户输入**。实测：
>
> - 输入 `：6-12-18~2026-12-24` → 消息是
>   `复盘周期的起始日期不存在: ：6-12-18 不是一个存在的日子`
>   ——**一条消息里同时出现半角冒号和全角冒号**，
>   违反仓库规矩「一条消息里不许两种冒号并存」；
> - 输入 `2026-1\n-18~2026-12-24` → 消息里带**裸换行**。
>
> **根因**：`is_canonical_date` **只查位宽**（`year.len() == 4 && month.len() == 2 && day.len() == 2`），
> 而 `len()` 查的是**字节数**——一个汉字占 3 个字节，「：6」正好 4 个字节，
> 于是它能混过位宽检查，一路走到「回显用户输入」那条路。
> 「2026-1\n-18」同理（`"1\n"` 正好 2 个字节）。
>
> **所以本轮治根**：位宽之外，**每一段还必须是 ASCII 数字**。
> 这样非数字的输入压根走不到回显那条路，回显里只可能有数字与连字符。
>
> **顺带补上护栏**：`domain/qc.rs`、`domain/publish_record.rs`、
> `domain/comment_fetch.rs` 都有「本模块的错误文案不许用全角冒号」的护栏用例，
> **`domain/feedback.rs` 没有**——第七轮那个洞就是这么漏过去的。本轮补上。
>
> **落地提交**：`411cef6`
> `fix(domain): 复盘——日期每一段都必须是数字，别把全角冒号带进错误消息`
> （一个文件，+91 / -7；`domain::feedback::tests` 45 → **47** 条；仓库总数 837 → **839** 条）

**（1）`is_canonical_date` 加「必须是 ASCII 数字」。**

```rust
/// 判断一段日期文本是不是**定宽**的 `YYYY-MM-DD`，且**每一段都是 ASCII 数字**。
///
/// **为什么要自己校验**：chrono 的 `%Y-%m-%d` **照单全收 1~4 位**——
/// `26-12-20` 会被当成公元 26 年，`2026-1-2` 也能过。
/// 周期文本是**排序键**，定宽不成立的话字典序就不是时间序。
///
/// **为什么还要查「是不是数字」（不只是位宽）**：
/// 位宽查的是**字节数**，而一个汉字占 3 个字节——「：6」正好 4 个字节，
/// 能混过位宽检查，一路走到「回显用户输入」那条路，
/// 错误消息里就带进了全角冒号（**一条消息两种冒号**，违反仓库规矩）。
/// 换个带换行的输入（「2026-1\n-18」里的 `"1\n"` 正好 2 个字节），
/// 消息里还会带进裸换行。
/// **「ABCD-EF-GH」过得了位宽，但它压根不是日期。**
///
/// **只管定宽与数字，不管「是不是个存在的日子」**：
/// 那件事交给 chrono 的解析（`2026-02-30` 解析失败就报错）。
fn is_canonical_date(text: &str) -> bool {
    let Some((year, rest)) = text.split_once('-') else {
        return false;
    };
    let Some((month, day)) = rest.split_once('-') else {
        return false;
    };
    is_ascii_digits(year, 4) && is_ascii_digits(month, 2) && is_ascii_digits(day, 2)
}

/// 一段文本是不是**正好 `n` 个 ASCII 数字**。
///
/// **用字节数就够**：全是 ASCII 数字时，字节数与字符数相等。
fn is_ascii_digits(text: &str, n: usize) -> bool {
    text.len() == n && text.bytes().all(|b| b.is_ascii_digit())
}
```

**（2）两条「格式不对」文案补上「且全是数字」。**

判据变了，文案必须说真话——用户填的是「：6-12-18」，
只说「年份四位、月份与日期各两位」，他数了字节还是数不明白。

```rust
    if !is_canonical_date(from) {
        return Err("复盘周期的起始日期不对: 请写成 2026-12-18 这样的格式（年份四位，月份与日期各两位，且全是数字）".to_string());
    }
    if !is_canonical_date(to) {
        return Err("复盘周期的结束日期不对: 请写成 2026-12-24 这样的格式（年份四位，月份与日期各两位，且全是数字）".to_string());
    }
```

**（3）`parse_period` 的文档订正。**

```rust
/// **日期的两种坏法，文案要分开**：
/// - **格式不对**（位宽不对，或某一段不是数字，如 `2026-1-2`、`：6-12-18`）
///   → 说「请写成 2026-12-18 这样的格式」；
/// - **日子不存在**（写法对、但那天不存在，如 `2026-02-30`）→ 说「不存在」。
```

**（4）新增用例（2 条）。**

| 用例 | 状态 | 钉住什么 |
|---|---|---|
| `a_date_with_non_digit_characters_is_refused` | **新增** | 每一段都必须是 ASCII 数字（全角冒号、换行、非数字都要被拒，且消息里不许带全角冒号与换行） |
| `the_error_messages_do_not_use_the_full_width_colon` | **新增** | 本模块由用户输入与模型输出驱动的错误文案**一律不许用全角冒号**（`parse_period` 六条分支 + `parse_content` 四条分支） |

> **护栏用例覆盖的十条分支**：
> `parse_period` 的六条——周期格式不对、起始日不对、结束日不对、
> 起始日不存在、结束日不存在、起始日晚于结束日；
> `parse_content` 的四条——没有可解析的结果、不是合法 JSON、不是复盘结论、没有可用结论。
>
> **实现时发现的一处事实订正**（规格里写错了，实现者照事实改了）：
> `parse_content` 的第三条（「不是一份复盘结论」）**用 `{"别的字段": 1}` 走不到**——
> `RawDigest` 每一项都有 `#[serde(default)]` 且**没有** `deny_unknown_fields`，
> 多余的字段被忽略、`summary` / `directives` 被填成空串 → 落到**第四条**。
> **第三条要用 `{"summary": 123}`**（字段类型不对 = 不是复盘结论的形状）。
> 四条分支要**逐条对应、一条不漏**。

**（5）变异验证（接第六、七轮的 64 处，本轮是 **65-66**）。**

| # | 目标用例 | 变异 |
|---|---|---|
| 65 | `a_date_with_non_digit_characters_is_refused` | `is_ascii_digits` 里 `text.bytes().all(\|b\| b.is_ascii_digit())` → `true`（**只留位宽、不要数字**） |
| 66 | `the_error_messages_do_not_use_the_full_width_colon` | `parse_period` 里「起始日期不对」那条文案改成 `复盘周期的起始日期不对：请写成 2026-12-18 这样的格式`（**冒号换成全角**） |

> **第 65 条的预期**：三条输入**都会**变红，
> 但**只有这一条新用例**应该红（既有的用例不受影响——
> 它们的输入全是数字，位宽那条路的判据没变）。
> **实际上只会看到第一条输入变红**：`assert!` 一 panic 就中止本用例，
> 后两条输入根本没跑到——**这不是「变异改宽了」**，报告里要写清楚。
>
> **第 66 条的预期**：护栏那条断言红，
> **并且 `a_date_with_non_digit_characters_is_refused` 也跟着红**
> ——后者对**同一条消息**也断言 `!contains('：')`。既有用例仍然一条不红。

> **用例从 45 条变 47 条，变异从 64 处变 66 处。**

- [ ] **Step 7：提交**

```bash
git add src-tauri/src/domain/feedback.rs src-tauri/src/domain/mod.rs src-tauri/src/models.rs src-tauri/src/domain/test_support.rs
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
feat(domain): 复盘——周期统计、提示词、结论解析与落库
```

---

## Task 4：五个命令 + 注册

**Files:**
- Create: `src-tauri/src/commands/prompt.rs`
- Create: `src-tauri/src/commands/feedback.rs`
- Modify: `src-tauri/src/commands/mod.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1：写 `commands/prompt.rs`**

创建 `src-tauri/src/commands/prompt.rs`：

```rust
//! 提示词版本相关的命令层。
//!
//! **三个命令**：列版本、新建版本、启用版本。
//!
//! **命令层只做编排**：解析与落库在 `domain::prompt_version`。
//! **启用不删**：版本一旦启用过就留在库里——
//! 要「回滚」就得还能切回去，删掉就没有回滚可说了。

use crate::domain::prompt_version;
use crate::models::PromptVersion;
use crate::state::AppState;

/// 列出这个人设下的所有提示词版本（按 id 升序）。
#[tauri::command]
pub async fn list_prompt_versions(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
) -> Result<Vec<PromptVersion>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        prompt_version::list(&c, ip_id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取提示词版本", &e))?
}

/// 新建一个提示词版本。**不自动启用**——启用是另一件事，由人决定。
#[tauri::command]
pub async fn create_prompt_version(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    body: String,
    spec: Option<String>,
) -> Result<PromptVersion, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        prompt_version::create(&c, ip_id, &body, spec.as_deref())
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("新建提示词版本", &e))?
}

/// 启用一个提示词版本（同一个人设下，原来生效的那个自动失效）。
///
/// **这就是「回滚」**：启用一个旧版本，**它重新成为这个人设的生效版本**。
#[tauri::command]
pub async fn activate_prompt(
    state: tauri::State<'_, AppState>,
    id: i64,
) -> Result<PromptVersion, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        prompt_version::activate(&c, id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("启用提示词版本", &e))?
}
```

- [ ] **Step 2：写 `commands/feedback.rs`**

创建 `src-tauri/src/commands/feedback.rs`：

```rust
//! 复盘相关的命令层。
//!
//! **两个命令**：跑一次复盘、列已有的复盘摘要。
//!
//! **额度什么时候扣**：**统计之后、问模型之前**。
//! 「这个周期没有发布记录」是**查库就能知道**的事——
//! 不查模型就别扣额度，否则用户点几次「生成复盘」就把当天额度用光了。
//!
//! **与整篇生成、评论打标共用同一个计数桶**（`JOB_GENERATE`）：
//! 三者都是模型请求，都该算进「今天的模型调用次数」。

use std::sync::Arc;

use crate::commands::article::{BUDGET_USAGE_LABEL, JOB_GENERATE};
use crate::commands::job::{create_generate_task, mark_task_running, write_task_result};
use crate::commands::settings::api_key_for;
use crate::domain::{feedback, task_run};
use crate::infra::config::Settings;
use crate::infra::db::DbPool;
use crate::infra::llm::{ChunkSink, OpenAiCompatClient, TextGenerator};
use crate::models::FeedbackDigest;
use crate::state::AppState;

/// 跑一次复盘：把周期内的数据交给模型解读，结果存进库。
///
/// **用轻量模型**：复盘是归纳任务，用主模型是浪费。
#[tauri::command]
pub async fn build_digest(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    period: Option<String>,
) -> Result<FeedbackDigest, String> {
    let settings = state.settings()?;
    let pool = state.db().clone();

    // **周期先解析**：用户填的周期不对，一个模型请求都不该发。
    let period = match period.as_deref() {
        Some(p) if !p.trim().is_empty() => p.trim().to_string(),
        _ => feedback::default_period(),
    };
    let (start, end) = feedback::parse_period(&period)?;
    // **周期归一化**：写进提示词的与存进库的都用规范文本。
    let period = feedback::format_period(start, end);

    // **统计先查**：没有发布记录就**不扣额度**直接报错。
    let stats = tauri::async_runtime::spawn_blocking({
        let p = pool.clone();
        move || {
            let c = crate::infra::db::conn(&p)?;
            feedback::collect_stats(&c, ip_id, start, end)
        }
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("统计复盘数据", &e))??;

    if stats.published == 0 {
        return Err("这段时间里没有发布记录，先发布几篇再来复盘".to_string());
    }

    // **闸门 + 建任务记录**（顺序与整篇生成、评论打标一致）。
    let task = create_generate_task(
        &pool,
        JOB_GENERATE,
        "创建复盘任务",
        settings.max_calls_per_day as i64,
        BUDGET_USAGE_LABEL,
    )
    .await?;

    // **标记开始执行**：闸门数的是「今天**开始执行过**几次」——
    // `task_run` 的 `started_at` 由这一步写入，**不写就不计数**。
    // 少了这一步，复盘每次都白嫖一次配额（任务行停在「排队中」，
    // `count_started_today` 看不见它）。
    //
    // **写失败只记日志、不上抛**：它不致命——
    // 后面的 `write_task_result` 用的 `task_run::finish` 是无守卫的 UPDATE，
    // 任务停在「排队中」也会被写成终态。
    // **但额度会白送一次**：写失败意味着 `started_at` 没写上，
    // 闸门数的是 `started_at`，这次调用就**不计入今天的额度**。
    if let Err(e) = mark_task_running(pool.clone(), task.id).await {
        tracing::error!(error = %e, "标记复盘任务开始执行失败");
    }

    match run_digest(&pool, &settings, ip_id, &period, &stats).await {
        Ok(out) => {
            if !write_task_result(&pool, task.id, task_run::STATUS_SUCCESS, "复盘完成").await {
                tracing::error!(task_id = task.id, "复盘任务的成功状态没写进任务表");
            }
            Ok(out)
        }
        Err(e) => {
            // **失败也要收尾**：任务行停在「排队中」的话，
            // 任务中心里会一直挂着一个跑不起来的任务。
            if !write_task_result(&pool, task.id, task_run::STATUS_FAILED, &e).await {
                tracing::error!(task_id = task.id, "复盘任务的失败状态没写进任务表");
            }
            Err(e)
        }
    }
}

/// 列出这个人设下的复盘摘要（**按周期倒序**）。
#[tauri::command]
pub async fn list_digests(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    limit: Option<i64>,
) -> Result<Vec<FeedbackDigest>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        // **limit 的夹取在 domain 层**：`feedback::list` 自己夹到
        // `[1, MAX_LIMIT]`——SQLite 里 `LIMIT -1` 是「不限量」，
        // 前端传个负数就变成全表拉取。命令层不重复夹一遍：
        // 两处夹、夹法不一样时，又是一条静默的 bug。
        feedback::list(&c, ip_id, limit)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取复盘摘要", &e))?
}

/// 问一次模型，把解读写进库（**命令层里的一个函数**，不是任务体）。
///
/// **名字不叫 `run_*_job`**：它不是后台任务，是一次命令调用里的一步。
async fn run_digest(
    pool: &DbPool,
    settings: &Settings,
    ip_id: i64,
    period: &str,
    stats: &feedback::DigestStats,
) -> Result<FeedbackDigest, String> {
    // **轻量模型**：复盘是归纳任务，用主模型是浪费。
    let cfg = settings.llm_light.clone();
    let generator: Arc<dyn TextGenerator> = Arc::new(OpenAiCompatClient::new(
        cfg.base_url.clone(),
        api_key_for(&cfg),
        cfg.timeout_secs,
    )?);
    let req = feedback::build_request(
        stats,
        period,
        &cfg.model,
        cfg.temperature as f64,
        feedback::MAX_TOKENS,
    );
    // **不需要增量展示**：复盘的结果是一整段，攒起来最后取 JSON 就行。
    let sink: ChunkSink = Arc::new(|_chunk: &str| {});
    let text = generator.generate(req, sink).await?;
    let content = feedback::parse_content(&text)?;
    tauri::async_runtime::spawn_blocking({
        let p = pool.clone();
        let period = period.to_string();
        move || {
            let c = crate::infra::db::conn(&p)?;
            feedback::save(&c, ip_id, &period, &content)
        }
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("写入复盘摘要", &e))?
}
```

- [ ] **Step 3：在 `commands/mod.rs` 里加模块声明**

`src-tauri/src/commands/mod.rs` 现在是**按字母序**排的
（article / comment / ip / job / material / publish / rewrite / settings / task）。

**`feedback` 插到 `pub mod comment;` 之后**：

```rust
pub mod feedback;
```

**`prompt` 插到 `pub mod material;` 之后**（`material` 与 `publish` 之间）——
**按字母序 `prompt` 在 `publish` 前面**（`pr` < `pu`），
插到 `publish` 后面就把这个文件原有的字母序弄乱了：

```rust
pub mod prompt;
```

- [ ] **Step 4：在 `lib.rs` 里注册五个命令**

`src-tauri/src/lib.rs` 的 `tauri::generate_handler![...]` 里，
在 `commands::ip::preview_prompt,` 那一行**后面**加：

```rust
            commands::prompt::list_prompt_versions,
            commands::prompt::create_prompt_version,
            commands::prompt::activate_prompt,
            commands::feedback::build_digest,
            commands::feedback::list_digests,
```

- [ ] **Step 5：跑编译与测试**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo clippy --all-targets -j 1 -- -D warnings
```

期望：**退出码 0**（把输出重定向到文件再 `echo $?`，**不要看 `tail` 的退出码**）。

- [ ] **Step 6：提交**

```bash
git add src-tauri/src/commands/prompt.rs src-tauri/src/commands/feedback.rs src-tauri/src/commands/mod.rs src-tauri/src/lib.rs
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
feat(commands): 提示词版本与复盘摘要的五个命令
```

---

## Task 5：生成链路接生效版本

**Files:**
- Modify: `src-tauri/src/domain/prompt.rs`
- Modify: `src-tauri/src/commands/ip.rs`
- Modify: `src-tauri/src/commands/article.rs`

**这一步是整个切片的要害**：前面四个任务造出来的版本与复盘，
**必须真的改变生成出来的东西**，否则「反馈指令实际改变下一批文章写法」就是空话。

- [ ] **Step 1：改 `domain/prompt.rs` 的 `PromptOptions`**

把

```rust
/// 拼装提示词时的可选输入。S1 大多是 `None`，
/// S2/S3/S7 会陆续把素材摘要、反馈指令接进来。
///
/// **没有 `prompt_version.spec` 字段**：S7 接提示词版本时再加。
/// 现在放进来就得定死一个解析格式（哪一行是字数区间、哪一行是结构），
/// 而那个格式一旦定错会**静默退回默认值**——用户改了提示词版本却看不到任何变化，
/// 且没有任何测试会红。等 S7 真有生效版本时，连同格式与测试一起加。
#[derive(Debug, Clone, Default)]
pub struct PromptOptions<'a> {
    /// `feedback_digest.directives` —— 上一周期反馈指令
    pub directives: Option<&'a str>,
    /// 本次选题
    pub topic: Option<&'a str>,
    /// 本次素材（**摘要或原文**：采集存的是 RSS 全文）。
    ///
    /// 原样交给 `material_block`——边界与截断在那里做。
    pub material_summary: Option<&'a str>,
}
```

改成

```rust
/// 拼装提示词时的可选输入。S1 大多是 `None`，
/// S2/S3/S7 会陆续把素材摘要、反馈指令接进来。
///
/// **S7 接上了提示词版本**：`version_body` 是生效版本的自然语言指令，
/// `word_range` / `structure` 是生效版本给的结构化参数。
///
/// **版本参数的解析格式在 `domain::prompt_version` 里定死**
/// （`{"wordRange": ..., "structure": ...}` 的 JSON），
/// **解析失败在那里就报错**——不许静默退回默认值：
/// 用户改了提示词版本却看不到任何变化，且没有任何测试会红。
#[derive(Debug, Clone, Default)]
pub struct PromptOptions<'a> {
    /// `feedback_digest.directives` —— 上一周期反馈指令
    pub directives: Option<&'a str>,
    /// 本次选题
    pub topic: Option<&'a str>,
    /// 本次素材（**摘要或原文**：采集存的是 RSS 全文）。
    ///
    /// 原样交给 `material_block`——边界与截断在那里做。
    pub material_summary: Option<&'a str>,
    /// 生效版本的自然语言指令（接进 `[历史]` 段）。
    pub version_body: Option<&'a str>,
    /// 生效版本给的字数区间。`None` = 用 [`DEFAULT_WORD_RANGE`]。
    pub word_range: Option<&'a str>,
    /// 生效版本给的结构模板。`None` = 用 [`DEFAULT_STRUCTURE`]。
    pub structure: Option<&'a str>,
}
```

- [ ] **Step 2：改 `domain/prompt.rs` 的历史段模板与约束段取值**

把

```rust
/// 历史段模板。
const HISTORY_TEMPLATE: &str = "[历史] 上一周期反馈指令：{directives}";
```

改成

```rust
/// 历史段模板。
///
/// **两行**：第一行是**上一周期反馈指令**（复盘自动更新），
/// 第二行是**生效版本指令**（手动切换、可回滚）。
///
/// **两行都是真的**：复盘给的是「这一周期的观察」，
/// 版本给的是「当前生效的写法」——缺一不可。
const HISTORY_TEMPLATE: &str = "[历史] 上一周期反馈指令：{directives}\n生效版本指令：{version_body}";
```

把

```rust
/// 历史段在没有复盘摘要时的说明。
const NO_DIGEST_HINT: &str = "暂无（这是第一次生成，还没有复盘反馈）";
```

改成

```rust
/// 历史段在没有复盘摘要时的说明。
const NO_DIGEST_HINT: &str = "暂无（这是第一次生成，还没有复盘反馈）";

/// 历史段在没有生效版本时的说明。
///
/// **「没启用版本」与「版本里没写指令」是两件事**：
/// 前者是「用户还没设过」，后者是「设了，但这一版没写自然语言指令」。
/// 但两者的**结果**一样（历史段里没有版本指令），
/// 所以给同一句说明——**分成两句只会让界面多一个说不清的选项**。
const NO_VERSION_HINT: &str = "暂无（还没有启用提示词版本）";
```

把 `build()` 里约束段的那一段

```rust
    let mut constraint = render(
        CONSTRAINT_TEMPLATE,
        &[
            ("banned_topics", &banned_topics),
            ("banned_words", &banned_words),
            ("word_range", DEFAULT_WORD_RANGE),
            ("structure", DEFAULT_STRUCTURE),
        ],
    );
```

改成

```rust
    // **版本覆盖字数区间与结构**：生效版本给了就用版本给的。
    //
    // **默认值住在这里，不住 `domain::prompt_version`**——
    // 那是「这套提示词长什么样」的地盘，两个地方各写一份默认值，
    // 改了一处忘了另一处，用户看到的字数区间就会与质检的口径对不上。
    let word_range = match options.word_range {
        Some(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => DEFAULT_WORD_RANGE.to_string(),
    };
    let structure = match options.structure {
        Some(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => DEFAULT_STRUCTURE.to_string(),
    };
    let mut constraint = render(
        CONSTRAINT_TEMPLATE,
        &[
            ("banned_topics", &banned_topics),
            ("banned_words", &banned_words),
            ("word_range", &word_range),
            ("structure", &structure),
        ],
    );
```

把 `build()` 里历史段的那一段

```rust
    let directives = fallback_text(options.directives, NO_DIGEST_HINT);
    let history = render(HISTORY_TEMPLATE, &[("directives", &directives)]);
```

改成

```rust
    let directives = fallback_text(options.directives, NO_DIGEST_HINT);
    let version_body = fallback_text(options.version_body, NO_VERSION_HINT);
    let history = render(
        HISTORY_TEMPLATE,
        &[("directives", &directives), ("version_body", &version_body)],
    );
```

- [ ] **Step 3：给 `domain/prompt.rs` 加三条测试**

在 `domain/prompt.rs` 的 `mod tests` 里加：

```rust
    /// **生效版本覆盖字数区间与结构**。
    ///
    /// **这是「版本真的起作用」的证据**：不改这里的话，
    /// 版本存进库里也只是存着，生成出来的文章一模一样。
    #[test]
    fn the_active_version_overrides_the_word_range_and_structure() {
        let preview = build(
            &profile(),
            &PromptOptions {
                word_range: Some("800 字"),
                structure: Some("只有开头"),
                ..Default::default()
            },
        );
        assert!(preview.constraint.contains("字数区间：800 字"), "约束段：{}", preview.constraint);
        assert!(preview.constraint.contains("结构：只有开头"), "约束段：{}", preview.constraint);
        // **默认值不该再出现**——出现了说明覆盖没生效。
        assert!(!preview.constraint.contains(DEFAULT_WORD_RANGE), "约束段：{}", preview.constraint);
        assert!(!preview.constraint.contains(DEFAULT_STRUCTURE), "约束段：{}", preview.constraint);
    }

    /// **没给版本参数时用默认值**（一个字都不许多）。
    #[test]
    fn without_a_version_the_defaults_are_used() {
        let preview = build(&profile(), &PromptOptions::default());
        assert!(preview.constraint.contains(DEFAULT_WORD_RANGE), "约束段：{}", preview.constraint);
        assert!(preview.constraint.contains(DEFAULT_STRUCTURE), "约束段：{}", preview.constraint);
    }

    /// **生效版本的指令进历史段的第二行**。
    ///
    /// **第一行是复盘指令，第二行是版本指令**——两行都在，
    /// 少了哪一行，用户都说不清「这一批为什么会这么写」。
    #[test]
    fn the_active_version_body_reaches_the_history_segment() {
        let preview = build(
            &profile(),
            &PromptOptions {
                version_body: Some("开头直接给结论"),
                directives: Some("多用反例"),
                ..Default::default()
            },
        );
        assert!(preview.history.contains("多用反例"), "历史段：{}", preview.history);
        assert!(preview.history.contains("生效版本指令：开头直接给结论"), "历史段：{}", preview.history);
        // **两行**：反馈指令一行、版本指令一行。
        assert_eq!(preview.history.lines().count(), 2, "历史段应该正好两行：{}", preview.history);
    }

    /// **没有生效版本时，历史段要说清楚是「还没启用」**。
    #[test]
    fn without_an_active_version_the_history_segment_says_so() {
        let preview = build(&profile(), &PromptOptions::default());
        assert!(preview.history.contains("还没有启用提示词版本"), "历史段：{}", preview.history);
    }
```

- [ ] **Step 4：改 `commands/ip.rs` 的 `preview_prompt`**

把

```rust
#[tauri::command]
pub fn preview_prompt(
    profile: IpProfile,
    directives: Option<String>,
) -> Result<PromptPreview, String> {
    Ok(prompt::build(
        &profile,
        &PromptOptions {
            directives: directives.as_deref(),
            topic: None,
            material_summary: None,
        },
    ))
}
```

改成

```rust
#[tauri::command]
pub fn preview_prompt(
    profile: IpProfile,
    directives: Option<String>,
    version: Option<PromptVersion>,
) -> Result<PromptPreview, String> {
    // **版本由前端传进来**：领域层的 `prompt::build` 是**纯函数**，
    // 不碰数据库——这里也不查库。
    //
    // **参数坏了就报错**：静默退回默认值的话，
    // 用户改了版本却看不到任何变化，且没有任何测试会红。
    let spec = match version.as_ref() {
        Some(v) => Some(prompt_version::parse_spec(v.spec.as_deref())?),
        None => None,
    };
    Ok(prompt::build(
        &profile,
        &PromptOptions {
            directives: directives.as_deref(),
            topic: None,
            material_summary: None,
            version_body: version.as_ref().map(|v| v.body.as_str()),
            word_range: spec.as_ref().and_then(|s| s.word_range.as_deref()),
            structure: spec.as_ref().and_then(|s| s.structure.as_deref()),
        },
    ))
}
```

文件顶部的 `use` 改成：

```rust
use crate::domain::ip_profile;
use crate::domain::prompt::{self, PromptOptions, PromptPreview};
use crate::domain::prompt_version;
use crate::models::{IpProfile, PromptVersion};
use crate::state::AppState;
```

- [ ] **Step 5：改 `commands/article.rs` 的 `Target` 与 `generate_article`**

**(a) `Target` 枚举加 `prompt_id`**：

把

```rust
enum Target {
    /// 整篇生成：产出一篇**新**文章。
    NewArticle {
        /// 用了哪条素材（可选）。
        material_id: Option<i64>,
    },
    /// 局部重写：把现有文章的某个区间改写掉，**回填**原文章。
    Section(SectionEdit),
}
```

改成

```rust
enum Target {
    /// 整篇生成：产出一篇**新**文章。
    NewArticle {
        /// 用了哪条素材（可选）。
        material_id: Option<i64>,
        /// 用了哪个提示词版本（**记进 `article.prompt_id`**）。
        ///
        /// `None` = 当时没有生效版本。
        /// **局部重写没有这一项**：改写走的是同一条提示词，
        /// 但**不新建文章**，也就没有「这一篇是哪个版本产的」可记。
        prompt_id: Option<i64>,
    },
    /// 局部重写：把现有文章的某个区间改写掉，**回填**原文章。
    Section(SectionEdit),
}
```

**(b) `generate_article` 命令加 `prompt_id` 参数**：

**(b-1) 先加 import**：`src-tauri/src/commands/article.rs` 顶部那一行

```rust
use crate::domain::{
    article as article_store, generate, ip_profile, material as material_store, prompt, qc,
    task_run,
};
```

改成

```rust
use crate::domain::{
    article as article_store, feedback, generate, ip_profile, material as material_store, prompt,
    prompt_version, qc, task_run,
};
```

（**`feedback` 与 `prompt_version` 是这一步新用到的**——
不加 import 编译不过，编译器会替我们数出来。）


把签名

```rust
pub async fn generate_article(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    material_id: Option<i64>,
) -> Result<TaskRun, String> {
```

改成

```rust
pub async fn generate_article(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    material_id: Option<i64>,
    prompt_id: Option<i64>,
) -> Result<TaskRun, String> {
```

把选项那一段

```rust
    let options = prompt::PromptOptions {
        directives: None,
        topic: material.as_ref().map(|m| m.title.as_str()),
        material_summary: material
            .as_ref()
            .and_then(|m| m.summary.as_deref().or(m.content.as_deref())),
    };
```

改成

```rust
    // **版本与反馈指令先查出来**：
    // - 版本：**不传就用这个人生效的那个**；
    // - 反馈指令：最近一条复盘的 `directives`（**没有也不影响**）。
    //
    // **版本参数坏了就报错**：静默退回默认值的话，
    // 用户改了版本却看不到任何变化。
    let (version, directives) = tauri::async_runtime::spawn_blocking({
        let p = pool.clone();
        move || {
            let c = conn(&p)?;
            let version = match prompt_id {
                Some(id) => {
                    let v = prompt_version::get(&c, id)?;
                    if v.ip_id != ip_id {
                        return Err("提示词版本不属于该人设".to_string());
                    }
                    Some(v)
                }
                None => prompt_version::active(&c, ip_id)?,
            };
            let directives = feedback::latest_directives(&c, ip_id)?;
            Ok::<_, String>((version, directives))
        }
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取提示词版本", &e))??;

    let spec = match version.as_ref() {
        Some(v) => prompt_version::parse_spec(v.spec.as_deref())?,
        None => prompt_version::PromptSpec::default(),
    };

    let options = prompt::PromptOptions {
        directives: directives.as_deref(),
        topic: material.as_ref().map(|m| m.title.as_str()),
        material_summary: material
            .as_ref()
            .and_then(|m| m.summary.as_deref().or(m.content.as_deref())),
        version_body: version
            .as_ref()
            .map(|v| v.body.as_str())
            .filter(|b| !b.trim().is_empty()),
        word_range: spec.word_range.as_deref(),
        structure: spec.structure.as_deref(),
    };
```

把落库目标那一行

```rust
                        target: Target::NewArticle { material_id },
```

改成

```rust
                        target: Target::NewArticle {
                            material_id,
                            // **用哪一版就记哪一版**：文章表那一列是「这篇是哪个版本产的」，
                            // 将来回看时才知道它为什么长那样。
                            prompt_id: version.as_ref().map(|v| v.id),
                        },
```

**注意**：`version` 已经被 `options` 借用了（`version.as_ref().map(|v| v.body.as_str())` 借的是 `version` 里的 `String`），
而上面那句 `version.as_ref().map(|v| v.id)` 只是复制一个 `i64`——**不冲突**。

**(c) `store_result` 与 `store_new_article` 带上 `prompt_id`**：

把

```rust
    match target {
        Target::NewArticle { material_id } => {
            store_new_article(pool, profile, *material_id, raw, task_id).await
        }
        Target::Section(edit) => rewrite_section(pool, profile, edit, raw, task_id).await,
    }
```

改成

```rust
    match target {
        Target::NewArticle {
            material_id,
            prompt_id,
        } => {
            store_new_article(pool, profile, *material_id, *prompt_id, raw, task_id).await
        }
        Target::Section(edit) => rewrite_section(pool, profile, edit, raw, task_id).await,
    }
```

把 `store_new_article` 的签名

```rust
async fn store_new_article(
    pool: &DbPool,
    profile: &IpProfile,
    material_id: Option<i64>,
    raw: &str,
    task_id: i64,
) -> Result<ArticleReady, String> {
```

改成

```rust
async fn store_new_article(
    pool: &DbPool,
    profile: &IpProfile,
    material_id: Option<i64>,
    prompt_id: Option<i64>,
    raw: &str,
    task_id: i64,
) -> Result<ArticleReady, String> {
```

并把闭包里 `build_draft` 之后那一句

```rust
        let (draft, report) = generate::build_draft(&profile, material_id, &title, &content, &history)?;
```

改成

```rust
        let (mut draft, report) = generate::build_draft(&profile, material_id, &title, &content, &history)?;
        // **记下这篇是哪个提示词版本产的**。
        //
        // **在落库前写**：落库之后 article 行就有了 id，
        // 那时再改就得再 UPDATE 一遍。
        draft.prompt_id = prompt_id;
```

**(d) 改 `Target::NewArticle` 的构造点与 `store_new_article` 的调用点**

`src-tauri/src/commands/article.rs` 的 `mod tests` 里，
**所有** `Target::NewArticle { material_id: None }` 改成
`Target::NewArticle { material_id: None, prompt_id: None }`，
**所有** `Target::NewArticle { material_id: Some(x) }` 改成
`Target::NewArticle { material_id: Some(x), prompt_id: None }`。

**所有** `store_new_article(&pool, &p, None, &raw, task_id)` 改成
`store_new_article(&pool, &p, None, None, &raw, task_id)`。

**一条命令都不许漏**——漏一处就编译不过，编译器会替我们数出来。

- [ ] **Step 6：给 `commands/article.rs` 加一条测试**

**「版本真的改变生成结果」这条钉在命令层**：领域层只证明 `prompt::build` 会用参数，
命令层要证明**生成时用的是生效版本**、且**文章记下了用的是哪一版**。

在 `commands/article.rs` 的 `mod tests` 里加：

```rust
    /// **生成用的是生效版本，且文章记下了用的是哪一版**。
    ///
    /// **这是整个 S7 的验收点**：版本存进库里只是存着，
    /// 生成时不用它就等于没做。
    #[tokio::test]
    async fn the_generated_article_records_the_active_prompt_version() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        // **这个文件里的造人设 helper 叫 `seed_profile`**（不是 `seed_ip`），
        // 而且它**直接返回 `IpProfile`**（不是 `Result`）——不要多写 `.expect(...)`。
        let p = seed_profile(&pool);
        // **建一个并启用的版本**。
        let v = crate::domain::prompt_version::create(&c, p.id, "开头直接给结论", None)
            .expect("建版本");
        crate::domain::prompt_version::activate(&c, v.id).expect("启用");

        let raw = "标题\n\n正文内容";
        let ready = store_new_article(&pool, &p, None, Some(v.id), raw, 1)
            .await
            .expect("落库");
        assert_eq!(
            ready.article.prompt_id,
            Some(v.id),
            "文章必须记下用的是哪个提示词版本"
        );
    }
```

`temp_pool()` 与 `seed_profile()` **这个文件里已经有了**（`mod tests` 里现成的），
**直接用，不要另写一份**。

- [ ] **Step 7：跑测试**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1 prompt
cd src-tauri && cargo test -j 1 article
```

期望：`domain::prompt` 的新用例与 `commands::article` 的新用例全绿。

- [ ] **Step 8：变异验证（一条新用例一处，共 5 处）**

流程固定：把生产文件 `cp` 到 `src-tauri/.mut/`（**`cp`，不许 `cp -p`**）→ 改坏 → 跑 `cargo test -j 1 prompt` 与 `cargo test -j 1 article` → **确认 cargo 输出里出现 `Compiling ip-desk v0.1.0`** → 确认**指定的那条用例变红** → 用 `cp` 还原（**当前 mtime**）→ `cmp` 逐字节比对 → 重跑确认全绿。

**不许删断言让测试变绿**，**不许改测试**。

| # | 目标用例 | 变异 |
|---|---|---|
| 1 | `the_active_version_overrides_the_word_range_and_structure` | `domain/prompt.rs` 里 `let word_range = match options.word_range {` → `let word_range = DEFAULT_WORD_RANGE.to_string();` |
| 2 | `without_a_version_the_defaults_are_used` | `domain/prompt.rs` 里 `let structure = match options.structure {` 的**兜底分支** `_ => DEFAULT_STRUCTURE.to_string()` → `_ => "随便写".to_string()` |
| 3 | `the_active_version_body_reaches_the_history_segment` | `domain/prompt.rs` 里 `let version_body = fallback_text(options.version_body, NO_VERSION_HINT);` → `let version_body = NO_VERSION_HINT.to_string();` |
| 4 | `without_an_active_version_the_history_segment_says_so` | `domain/prompt.rs` 里 `const NO_VERSION_HINT` 的值改成「暂无（还没启用）」 |
| 5 | `the_generated_article_records_the_active_prompt_version` | `commands/article.rs` 里 `draft.prompt_id = prompt_id;` 整句删掉 |

**第 3 条为什么动 `domain/prompt.rs` 而不是 `commands/article.rs`**：
命令层那处 `version_body: None` 只能让**命令层**的行为变，
**领域层那条用例照样绿**——用例住在哪里，就要在**它所在的层**上做变异，
否则验的不是那条用例。

还原都用 `cp`（**不许 `cp -p`**），还原后 `cmp` 逐字节比对，再跑一遍确认全绿。

- [ ] **Step 9：提交**

```bash
git add src-tauri/src/domain/prompt.rs src-tauri/src/commands/ip.rs src-tauri/src/commands/article.rs
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
feat(prompt): 生成链路接生效版本——参数覆盖、版本指令与版本留痕
```

## Task 5 第二轮整改：质检按「提示词实际要求的那一份」判

> Task 5（`e6a55d6`）**规格审查 ✅，代码质量审查 ❌**：
> 3 条必须修 + 6 条建议（**采纳 4 条**，2 条推迟）。
> 本轮只做那 3 条必须修 + 4 条采纳的建议。**不碰前端**（`src/**` 一行都不动）。
>
> **落地提交**：`dc8fb26`
> `fix(prompt): 质检按「提示词实际要求的那一份」判字数区间；选版本逻辑抽出来能测了`
> （5 个文件，+314 / -32；用例 827 → **837** 条；clippy 退出码 0）

**Files:**
- Modify: `src-tauri/src/domain/prompt.rs`
- Modify: `src-tauri/src/domain/qc.rs`
- Modify: `src-tauri/src/domain/generate.rs`
- Modify: `src-tauri/src/commands/article.rs`
- Modify: `src-tauri/src/models.rs`

### 必须修的 3 条

**① 质检的字数区间必须按「提示词实际要求的那一份」判。**

质检备注里的「字数 3500 高于上限，区间是 1200-2000 字」是一句
**对提示词要求的断言**。提示词版本能覆盖字数区间
（`domain::prompt_version::PromptSpec.word_range`），版本覆盖之后，
质检还拿 `prompt::DEFAULT_WORD_RANGE` 判 → **这句话是假的**，
`QualityReport.words_ok`（前端「字数」那一行的绿/黄）也是按错的区间算的。

> **为什么按文章的 `prompt_id` 反查，而不是把区间一路传下去**：
> 文章是用**哪一版**产的，就该按**哪一版**的区间判。
> 反查只有一个来源（`prompt_version` 表那一行），
> 不必给 `Target` / `store_new_article` 加参数（那会波及十来个测试调用点），
> 也不会出现「提示词用一份、质检用另一份」的缝。

**② `commands/article.rs` 里那句假注释。**

原注释说「局部重写走的是同一条提示词」——**是假的**：
局部重写走的是 `REWRITE_SYSTEM`（只把选中那一段给模型），
**既不经过提示词版本、也不走整篇生成的那条路**。

**③ 版本选择逻辑抽成可测的函数，并补用例。**

选版本（不传 id 用生效版本 / 传 id 用那一版 / 别人人设的版本要报错）
原来埋在 `generate_article` 的 `spawn_blocking` 闭包里 —— **测不到**。

### 逐字改动

#### 1. `domain/prompt.rs`：把「生效区间」的取值抽成两个公开函数

**（1）在 `DEFAULT_STRUCTURE` 之后新增：**

```rust
/// 生效的字数区间。
///
/// **一处逻辑，两处用**：提示词拼装（[`build`]）与质检（`domain::qc`）都调它。
/// 两边各写一份的话，改了一处忘了另一处，
/// 质检就会拿默认区间去判一篇按别的区间写出来的文章——
/// 用户看到的「字数不合格」是假的。
///
/// **空白当作「没给」**：给了一串空白与没给是同一件事。
pub fn effective_word_range(word_range: Option<&str>) -> String {
    match word_range {
        Some(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => DEFAULT_WORD_RANGE.to_string(),
    }
}

/// 生效的结构模板。
///
/// **与 [`effective_word_range`] 同理**：一处逻辑，两处用。
pub fn effective_structure(structure: Option<&str>) -> String {
    match structure {
        Some(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => DEFAULT_STRUCTURE.to_string(),
    }
}
```

**（2）`build` 里那两段 `match` 换成调用：**

```rust
    let word_range = effective_word_range(options.word_range);
    let structure = effective_structure(options.structure);
```

**（3）`PromptOptions` 的文档补「空白当作「没给」」**，
`PromptPreview.history` 的文档改成「**两行**：上一周期反馈指令 + 生效版本指令」。

#### 2. `domain/qc.rs`：`QcInput` 多一个字段，`check` 按它判

```rust
    /// **这篇文章用的那一份字数区间**。
    ///
    /// `None` = 用默认区间（[`prompt::DEFAULT_WORD_RANGE`]）。
    ///
    /// **为什么要传进来**：质检报告里的「区间是 x-y 字」是一句
    /// **对提示词要求的断言**——提示词要求的是哪一份，就该按哪一份判。
    /// 提示词版本能覆盖字数区间，不传的话质检永远拿默认区间判，
    /// 用户看到的「字数不合格」是假的。
    pub word_range: Option<&'a str>,
```

```rust
    // 2) 字数区间
    //
    // **按「这篇文章用的那一份」判**：提示词版本覆盖了区间就按覆盖后的判
    // （提示词要求多少，质检就按多少判）。
    let (min, max) = parse_word_range(&prompt::effective_word_range(input.word_range));
```

#### 3. `domain/generate.rs`：`build_draft` 多一个参数，往下传

```rust
pub fn build_draft(
    profile: &IpProfile,
    material_id: Option<i64>,
    title: &str,
    content: &str,
    history: &[String],
    word_range: Option<&str>,
) -> Result<(Article, QualityReport), String> {
```

`store_generated` 的**签名不变**，里面传 `None`：

```rust
    // **没有版本**：这条路径只在测试里用（生产走 `build_draft` + `article_store::insert`），
    // 没有「提示词版本」的概念，字数区间按默认的判。
    let (draft, report) = build_draft(profile, material_id, title, content, history, None)?;
```

#### 4. `commands/article.rs`：两个新自由函数 + 三条质检路径

```rust
/// 选出这次生成要用哪一版提示词。
///
/// **不传 id 就用这个人生效的那一版**；没有生效版本 → `None`（**不是错误**）。
/// **传了 id 就用那一版**，但**必须是这个人设的**——
/// 别人人设的版本要报错，不许拿它去生成。
///
/// **抽成自由函数是为了能单测**：命令要 `AppHandle`，测不了。
fn select_version(
    conn: &DbConn,
    ip_id: i64,
    prompt_id: Option<i64>,
) -> Result<Option<PromptVersion>, String> {
    match prompt_id {
        Some(id) => {
            let v = prompt_version::get(conn, id)?;
            if v.ip_id != ip_id {
                return Err("提示词版本不属于该人设".to_string());
            }
            Ok(Some(v))
        }
        None => Ok(prompt_version::active(conn, ip_id)?),
    }
}

/// 取一篇文章**实际用的**字数区间。
///
/// **为什么按文章的 `prompt_id` 取**：质检报告里的「区间是 x-y 字」
/// 是一句**对提示词要求的断言**——文章是用哪一版产的，
/// 就该按哪一版的区间判，不然用户看到的是一句假话。
///
/// **文章没有 `prompt_id`（S7 之前生成的）→ `None`**：
/// 那时候只有默认区间，按默认的判。
///
/// **版本读不出来就报错**：宁可让用户看见「版本读不到」，
/// 也不要拿默认区间去判一篇按别的区间写出来的文章。
fn word_range_of(conn: &DbConn, prompt_id: Option<i64>) -> Result<Option<String>, String> {
    let Some(id) = prompt_id else {
        return Ok(None);
    };
    let v = prompt_version::get(conn, id)?;
    let spec = prompt_version::parse_spec(v.spec.as_deref())?;
    Ok(spec.word_range)
}
```

**三条质检入口都用它**：`store_new_article`（生成落库）、
`save_draft`（存草稿）、`rewrite_section`（局部重写）——
每一处都是 `let word_range = word_range_of(&c, …prompt_id…)?;` 再传进 `qc::QcInput`。

**另外两处**：`generate_article` 里的版本选择换成 `select_version(&c, ip_id, prompt_id)?`；
`version_body` 去掉多余的 `.filter(|b| !b.trim().is_empty())`
（**空白与「没给」是同一件事**，`domain::prompt` 的 `fallback_text` 会兜底，
`commands::ip::preview_prompt` 走的也是同一条路）。

**`Target::NewArticle` 的假注释订正**：

```rust
        /// **局部重写没有这一项**：改写走的是**另一条提示词**
        /// （`REWRITE_SYSTEM`，只把选中那一段给模型），
        /// 既不经过版本、也不新建文章，
        /// 就没有「这一篇是哪个版本产的」可记。
```

#### 5. `models.rs`：`QualityReport.words_ok` 的文档说真话

```rust
    /// **字数是否落在这篇文章用的那一份字数区间内**。
    ///
    /// `words_ok` 曾经只存在于 `notes` 字符串里，前端拿不到可编程判定的结论，
    /// 于是质检面板把字数那一行写死成「合格」——超区间时界面也在说绿话。
    /// 现在它是一个真字段，前端直接读它判状态。
    ///
    /// **「用的那一份」**：提示词版本能覆盖字数区间，
    /// 质检就按覆盖后的那份判（提示词要求多少，就按多少判）。
    pub words_ok: bool,
```

### 新增用例（10 条）

| # | 用例 | 住在哪 | 钉住什么 |
|---|---|---|---|
| 6 | `a_version_word_range_wins_over_the_default` | `domain::prompt.rs` | 版本给的区间压过默认值（空白也去掉） |
| 7 | `a_blank_word_range_falls_back_to_the_default` | `domain::prompt.rs` | **空白当作「没给」** |
| 8 | `a_version_structure_wins_over_the_default` | `domain::prompt.rs` | 版本给的结构压过默认值 |
| 9 | `the_word_range_being_checked_is_the_one_that_was_given` | `domain/qc.rs` | 质检按**给的那一份**判 |
| 10 | `without_a_word_range_the_default_one_is_used` | `domain/qc.rs` | 不给区间就用默认那一份 |
| 11 | `without_an_id_the_active_version_is_selected` | `commands/article.rs` | 不传 id 用生效版本 |
| 12 | `without_an_active_version_nothing_is_selected` | `commands/article.rs` | 没有生效版本**不算错**（`None`） |
| 13 | `a_version_of_another_profile_is_refused` | `commands/article.rs` | 别人人设的版本要报错 |
| 14 | `the_word_range_of_an_article_comes_from_its_version` | `commands/article.rs` | 文章的区间按**它自己那版**取 |
| 15 | `the_report_uses_the_word_range_of_the_version_that_made_the_article` | `commands/article.rs` | 整条链：版本参数 → `prompt_id` → 质检用的区间 |

### 变异验证（一条用例一处，共 10 处；接 Task 5 原表的 1-5，本任务共 **15 处**）

流程与 Task 5 原表相同（`cp` 备份 → 改坏 → **确认 `Compiling ip-desk v0.1.0`** →
确认那一条红 → `cp` 还原（**当前 mtime**）→ `cmp` 逐字节比对 → 重跑确认全绿）。
**不许删断言让测试变绿**。

| # | 目标用例 | 变异 |
|---|---|---|
| 6 | `a_version_word_range_wins_over_the_default` | `effective_word_range` 的 `Some` 分支改成 `_ => DEFAULT_WORD_RANGE.to_string()`（总是给默认） |
| 7 | `a_blank_word_range_falls_back_to_the_default` | `effective_word_range` 的守卫改成 `Some(v) if !v.is_empty()`（空白不再算「没给」） |
| 8 | `a_version_structure_wins_over_the_default` | `effective_structure` 的 `Some` 分支改成 `_ => DEFAULT_STRUCTURE.to_string()` |
| 9 | `the_word_range_being_checked_is_the_one_that_was_given` | `qc::check` 里改成 `parse_word_range(prompt::DEFAULT_WORD_RANGE)`（忽略给的那一份） |
| 10 | `without_a_word_range_the_default_one_is_used` | `qc::check` 里改成 `parse_word_range("0-0 字")`（区间永远「未设定」） |
| 11 | `without_an_id_the_active_version_is_selected` | `select_version` 的 `None` 分支改成 `None => Ok(None)`（不再取生效版本） |
| 12 | `without_an_active_version_nothing_is_selected` | `select_version` 的 `None` 分支改成 `None => Err("没有生效版本".to_string())` |
| 13 | `a_version_of_another_profile_is_refused` | 删掉 `select_version` 里 `if v.ip_id != ip_id { return Err(...) }` 那一段 |
| 14 | `the_word_range_of_an_article_comes_from_its_version` | `word_range_of` 里改成 `Ok(None)`（永远说「没有自定义区间」） |
| 15 | `the_report_uses_the_word_range_of_the_version_that_made_the_article` | `store_new_article` 里 `generate::build_draft(...)` 的最后一个参数改成 `None` |

> **第 15 条为什么值得单独看**：它只红在**备注那条断言**上，
> `words_ok` 那条**不红**（53 字的正文在 1200-2000 之下，本来就是 `false`，
> 换成默认区间还是 `false`）。
> **两条断言一起写才抓得住「区间被换成默认」这种变异**——
> 只写 `words_ok` 那条，用例就是**假绿**。

### 门禁

```bash
cargo test -j 1 --all-targets      # 退出码 0；用例 827 → 837 条
cargo clippy --all-targets -j 1 -- -D warnings    # 退出码 0
```

## Task 5 第三轮整改：一个数字不算字数区间；存草稿与局部重写也按文章那一版判

> Task 5 第二轮整改（`dc8fb26`）**规格审查 ✅，代码质量复审 ❌**：
> 1 条必须修 + 3 条建议 + 3 条可选。
> 本轮做那 1 条必须修 + 4 条采纳的建议（另 2 条可选里挑了 2 条做，1 条不做）。
> **不碰前端**（`src/**` 一行都不动）。
>
> **落地提交**：`c5d9c90`
> `fix(prompt): 一个数字不算字数区间；存草稿与局部重写也按文章那一版判`
> （5 个文件，+226 / -23；用例 839 → **843** 条；clippy 退出码 0）

**Files:**
- Modify: `src-tauri/src/domain/prompt.rs`
- Modify: `src-tauri/src/domain/qc.rs`
- Modify: `src-tauri/src/domain/generate.rs`
- Modify: `src-tauri/src/commands/article.rs`
- Modify: `src-tauri/src/models.rs`

### 必须修的 1 条

**① `effective_structure` 的注释说假话：「一处逻辑，两处用」不成立。**

原注释：

```rust
/// **与 [`effective_word_range`] 同理**：一处逻辑，两处用。
pub fn effective_structure(structure: Option<&str>) -> String {
```

**全仓 grep `effective_structure`，生产代码只有一处调用**：`build`（`domain/prompt.rs`）。
**质检的结构判据是 `domain::qc::MIN_SECTIONS`**（≥3 小节 + 结尾互动段），
**完全不读版本给的结构模板**——那是登记在 Task 10 的推迟项。

所以「两处都走」「一处逻辑，两处用」这半句是**假的**；
`effective_word_range` 那半句**是真的**（`build` + `qc::check` 两处都调）。
**规则「注释必须说真话」被违反**，而且这是第二轮新引入的注释。

### 采纳的 4 条建议

| # | 建议 | 落地 |
|---|---|---|
| ② | `models.rs` 的 `words_ok` 文档只说「是否落区间内」，**没交代「区间未设定时按合格算」** | 只改文档，**不加字段**（加字段是改契约，登记为推迟项） |
| ③ | `parse_word_range` 对「只给一个数字」的写法给出 `(N, N)`——**那是猜出来的区间** | 改成 `(0, 0)`＝「区间未设定」 |
| ④ | 存草稿 / 局部重写这两条质检入口**一条用例都没有**（`save_draft` 是命令，单测调不了） | 抽 `quality_report` 共用函数 + 把 `save_draft` 拆成「命令 + `save_draft_inner`」 |
| ⑤ | 第二轮那条用例的 task id 写的是字面量 `1`——**任务 id 必须唯一**（取消标记是进程全局的） | 换成现成的 `next_test_task_id()` |

### 逐字改动

#### 1. `domain/prompt.rs`：两句假注释改成真话

**（1）`effective_structure` 的文档。**

```rust
/// **与 [`effective_word_range`] 同源，但目前只有提示词拼装（[`build`]）在用**——
/// 质检的结构判据仍是 `domain::qc::MIN_SECTIONS`（≥3 小节 + 结尾互动段），
/// **不跟着版本的结构模板走**：自由文本的结构没法机器判定
/// （「版本自定义了结构模板时质检跟着判」是登记在 Task 10 的推迟项）。
///
/// 将来质检真要跟着判时，这里就是两处共用的那一份。
```

**（2）`build` 里那段注释。**

```rust
    //
    // **字数区间两处都走 [`effective_word_range`]**：提示词与质检用的是同一份逻辑，
    // 版本覆盖了区间，质检也跟着按那份判。
    //
    // **结构模板只有提示词这一处用 [`effective_structure]`**：
    // 质检的结构判据是 `domain::qc::MIN_SECTIONS`，不跟着版本的结构模板走
    // （自由文本的结构没法机器判定——推迟项）。
```

#### 2. `models.rs`：`words_ok` 的文档补上「没查过」那一档

```rust
    /// **字数是否落在这篇文章用的那一份字数区间内**。
    ///
    /// `words_ok` 曾经只存在于 `notes` 字符串里，前端拿不到可编程判定的结论，
    /// 于是质检面板把字数那一行写死成「合格」——超区间时界面也在说绿话。
    /// 现在它是一个真字段，前端直接读它判状态。
    ///
    /// **「用的那一份」**：提示词版本能覆盖字数区间，
    /// 质检就按覆盖后的那份判（提示词要求多少，就按多少判）。
    ///
    /// **区间未设定时按「合格」算**：那时**根本没做字数检查**
    /// （报告的 `notes` 里会写「字数区间没写清，未做字数检查」）。
    /// **「没查过」与「查过了且合格」在这个字段上分不开**——
    /// 与 `persona_ok` / `persona_checked` 的三档不同，字数这里只有两档。
    /// （要补第三档就得加一个 `words_checked` 字段，那是改契约，登记为推迟项。）
    pub words_ok: bool,
```

> **仓库自己在这件事上有范式**：`persona_ok` + `persona_checked` 两个字段，
> 文档里明写「这两种『过』不是一回事」。`words_ok` 没有对应的 `words_checked`。

#### 3. `domain/qc.rs`：一个数字**不算**字数区间

**问题**：用户自填的字数区间**没有格式校验**，
而 `parse_word_range` 对「只给一个数字」的写法给出 `(N, N)`：

| 版本里写的 | `parse_word_range` | 报告写出的断言 |
|---|---|---|
| `1500 字` | `(1500, 1500)` | 「字数 1520 高于上限，区间是 **1500-1500** 字」 |
| `1500 字以上` | `(1500, 1500)` | 同上 |

**这是本轮要消灭的那种「对提示词要求的假断言」**：
`(1500, 1500)` 是**猜出来的区间**——除了正好 1500 字以外**每一篇都不合格**
（正文短于它报「低于下限」，长于它报「高于上限」），
用户改不动（怎么写都不合格），界面却显示着一句自相矛盾的「区间是 1500-1500 字」。

**`parse_word_range` 自己的文档早就写明了原则**：

> 宁可不做字数检查，也不要用一个猜出来的区间把好稿子判成残缺。

**`(N, N)` 恰恰就是「猜出来的区间」**。

**修法**：**只给一个数字 → 当作「区间未设定」**（`(0, 0)`），
报告就会明写「字数区间没写清，未做字数检查」——**那是真话**。

```rust
/// 从 `1200-2000 字` 里解析出 (下限, 上限)。
///
/// **解析不出来返回 (0, 0)**，由调用方当作「区间未知」处理——
/// 宁可不做字数检查，也不要用一个猜出来的区间把好稿子判成残缺。
///
/// **只给一个数字也返回 (0, 0)**：`1500 字` / `1500 字以上` 说的**不是**「正好 1500 字」，
/// 猜不出上下限。当成 `(1500, 1500)` 的话，**除了正好 1500 字以外每一篇都不合格**
/// （正文短于它报「低于下限」，长于它报「高于上限」），
/// 而报告里还会写出一句自相矛盾的「区间是 1500-1500 字」。
/// 与其猜错，不如不查（报告里会明写「未做字数检查」）。
///
/// **区间反了也返回 (0, 0)**：`(min..=max)` 是空区间时 `contains` 恒为 false，
/// 于是每一篇文章都会被判成「低于下限」。
pub fn parse_word_range(spec: &str) -> (i64, i64) {
    let nums = digit_runs(spec);
    let (min, max) = match nums.len() {
        0 => (0, 0),
        1 => (0, 0),
        _ => (nums[0], nums[1]),
    };
    if min > max {
        return (0, 0);
    }
    (min, max)
}
```

**既有那条用例的断言要跟着改**（**不是删断言，是这条断言钉的判据变了**）：

```rust
    #[test]
    fn word_range_is_parsed_from_the_prompt_spec() {
        assert_eq!(parse_word_range("1200-2000 字"), (1200, 2000));
        // **只给一个数字 = 猜不出区间** → 当作「未设定」，
        // 不猜成 `(800, 800)`（那会让除了正好 800 字以外的每一篇都不合格）。
        assert_eq!(parse_word_range("800 字"), (0, 0));
        assert_eq!(parse_word_range("没有数字"), (0, 0));
        // **区间反了当作「未设定」**：空区间会让 contains 恒为 false，
        // 于是每一篇文章都被判成「低于下限」。
        assert_eq!(parse_word_range("2000-1200 字"), (0, 0));
    }
```

> **`the_default_word_range_is_parseable` 那条一个字都不许动**：
> 默认区间是 `1200-2000 字`（两个数字），仍然解析成 `(1200, 2000)`。

#### 4. `commands/article.rs`：质检报告抽成共用函数 + 两条入口补用例

**（1）新增自由函数 `quality_report`。**

```rust
/// 给一篇文章算质检报告（**按它自己用的那一份版本**判字数区间）。
///
/// **存草稿与局部重写共用**：两处少一处，就有一处的「字数不合格」是假的。
///
/// **区间按文章的 `prompt_id` 反查**（见 [`word_range_of`]）：
/// 文章是用哪一版产的，就按哪一版的区间判。
fn quality_report(
    conn: &DbConn,
    profile: &IpProfile,
    prompt_id: Option<i64>,
    title: &str,
    content: &str,
    history: &[String],
) -> Result<QualityReport, String> {
    let word_range = word_range_of(conn, prompt_id)?;
    Ok(qc::check(&qc::QcInput {
        profile,
        title,
        content,
        history,
        word_range: word_range.as_deref(),
    }))
}
```

**`models` 的 import 要加上 `QualityReport`**：

```rust
use crate::models::{
    Article, ArticleReady, IpProfile, Material, Progress, PromptVersion, QualityReport, StreamChunk,
    TaskRun,
};
```

**（2）`save_draft` 拆成「命令 + 内层函数」。**

**为什么拆**：命令签名里带 `tauri::State<'_, AppState>`，
**单测没法直接调**——于是这一条质检路径**一条用例都没有**。
拆成 `save_draft_inner(pool: &DbPool, …)` 之后就能单测了
（与本文件里 `rewrite_section` 的写法同形）。

```rust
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
    save_draft_inner(&pool, id, title, content_md).await
}

/// 保存草稿的正文（**命令体与测试共用**）。
///
/// **命令层只做一件事**：把 `State` 里的连接池取出来，
/// 剩下的活儿都在这里——这样单测不用造 `AppHandle`。
async fn save_draft_inner(
    pool: &DbPool,
    id: i64,
    title: String,
    content_md: String,
) -> Result<Article, String> {
    let pool = pool.clone();
    tauri::async_runtime::spawn_blocking(move || {
        // …（原函数体，质检那三行换成调用 `quality_report`）
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("保存草稿", &e))?
}
```

**（3）`rewrite_section` 里的质检改成调用 `quality_report`。**

```rust
        let history = article_store::history_contents(&c, article.ip_id, article_id, 20)?;
        // **按这篇文章用的那一份版本取字数区间**（理由同 `save_draft`）。
        let report = quality_report(
            &c,
            &profile,
            article.prompt_id,
            &article.title,
            &new_content,
            &history,
        )?;
```

**（4）`word_range_of` 的文档补一句「调用方保证」。**

```rust
///
/// **不做归属校验**：`article.prompt_id` 是**这篇文章自己的**版本 id
/// （写入前 `select_version` 已经校验过人设归属），这里按「调用方保证」处理。
```

#### 5. `domain/generate.rs`：`build_draft` 的文档补 `None` 的含义

```rust
///
/// **字数区间从外面传进来**：质检要按「这篇文章用的那一份」判
/// （提示词版本能覆盖区间），所以这里不能自己写死默认值。
/// **`None` = 用默认区间**（`prompt::DEFAULT_WORD_RANGE`）。
```

#### 6. `commands/article.rs`：第二轮那条用例的 task id 别写字面量

```rust
        let ready = store_new_article(&pool, &p, None, Some(v.id), &raw, next_test_task_id())
```

**为什么**：**任务 id 必须唯一**——取消标记 `cancelled_tasks` 是**进程全局**的、按 task id 索引；
撞号时别的测试插进去的取消标记会让本测试的作业提前收场，测试变 flaky。
本文件里已有现成的 `next_test_task_id()`。

### 新增用例（4 条）

> **Rust 测试函数名一律英文 snake_case**。

| # | 用例 | 位置 | 钉住什么 |
|---|---|---|---|
| 16 | `a_single_number_is_not_a_word_range` | `domain/qc.rs` | 只给一个数字**不是**区间（`1500 字` / `1500 字以上` → `(0, 0)`） |
| 17 | `a_word_range_with_one_number_is_not_checked` | `domain/qc.rs` | 报告明写「未做字数检查」，且**不许**写出「区间是 1500-1500 字」 |
| 18 | `the_report_of_a_saved_draft_uses_the_word_range_of_the_version_that_made_the_article` | `commands/article.rs` | **存草稿**这条质检入口按文章那一版的区间判 |
| 19 | `the_report_of_a_rewritten_section_uses_the_word_range_of_the_version_that_made_the_article` | `commands/article.rs` | **局部重写**这条质检入口按文章那一版的区间判 |

**第 17 条的断言里有三句**，第三句是补上去的：

```rust
        let r = check(&input_with_range(&p, &c, &[], Some("1500 字")));
        assert!(
            r.words_ok,
            "区间未设定时按「合格」算（没查过，不是不合格），实际: {}",
            r.words_ok
        );
        assert!(
            r.notes.iter().any(|n| n.contains("未做字数检查")),
            "报告里要明写没做字数检查，实际: {:?}",
            r.notes
        );
        assert!(
            !r.notes.iter().any(|n| n.contains("1500-1500")),
            "不许写出「区间是 1500-1500 字」这种自相矛盾的断言，实际: {:?}",
            r.notes
        );
```

> **第 17 条为什么必须断言 `words_ok`**：
> 「区间未设定时按合格算」这件事**也要钉住**，
> 否则下面第 17 号变异（`true` → `false`）抓不住——那两条备注断言在这个变异下**不会红**。

### 明确**不做**的事

1. **不许加 `words_checked` 字段**（改契约，登记为推迟项）。
2. **不许在 `domain::prompt_version::create` 里校验字数区间的写法**
   （那是产品决定：哪些写法算合法，登记为推迟项）。
3. **不许把 `select_version` / `word_range_of` 的参数名 `conn` 改成 `c`**（纯风格）。
4. **不许碰前端**（`src/**` 一行都不动）。
5. **不许改 `001_init.sql`、不许加迁移**。
6. **不许 `#[allow]`**（仓库里一条都没有）。
7. **不许跑 `cargo fmt`**（仓库当前不是 rustfmt 干净的，跑了会改花一堆无关文件）。
8. **不许改 `parse_word_range` 之外的地方**（`digit_runs` 一个字都不许动）。

### 变异验证（**硬门禁**）

流程与前几轮相同（`cp` 备份 → 改坏 → **确认 `Compiling ip-desk v0.1.0`** →
确认那一条红 → `cp` 还原（**当前 mtime**，不许 `cp -p` / `shutil.copy2`）→
`cmp` 逐字节比对 → 重跑确认全绿）。**不许删断言让测试变绿**。

| # | 目标用例 | 变异（改坏生产代码） | 预期红在哪 |
|---|------|----------------------|-----------|
| 16 | `a_single_number_is_not_a_word_range` | `parse_word_range` 的 `1 => (0, 0)` 改回 `1 => (nums[0], nums[0])` | 三条断言里前两条红 |
| 17 | `a_word_range_with_one_number_is_not_checked` | `qc::check` 里 `let words_ok = if min <= 0 \|\| max <= 0 { true }` → `false`（区间未设定也算不合格） | **`words_ok` 那条**（另两条备注断言在这个变异下**不会红**） |
| 18 | `the_report_of_a_saved_draft_uses_the_word_range_of_the_version_that_made_the_article` | `save_draft_inner` 里 `quality_report(&c, &profile, article.prompt_id, …)` → `quality_report(&c, &profile, None, …)` | 备注里写的是默认区间，不是「5-10 字」 |
| 19 | `the_report_of_a_rewritten_section_uses_the_word_range_of_the_version_that_made_the_article` | `rewrite_section` 里 `quality_report(&c, &profile, article.prompt_id, …)` → `quality_report(&c, &profile, None, …)` | 同上 |

> **第 18、19 条为什么值得单独看**：它们只红在**备注那条断言**上——
> `words_ok` 那条**不红**（正文在 1200-2000 之下，本来就是 `false`，
> 换成默认区间还是 `false`）。
> **两条断言一起写才抓得住「区间被换成默认」这种变异**——只写 `words_ok` 那条，用例就是**假绿**。

### 门禁

```bash
cargo test -j 1 --all-targets      # 退出码 0；用例 839 → 843 条
cargo clippy --all-targets -j 1 -- -D warnings    # 退出码 0
```

### 实测结果（**控制者亲跑**）

> **这一轮的实现者中途被 API 配额打断**（429），代码改动与规格逐字一致，
> 但**门禁与变异验证是控制者接手跑的**——记录如下。

| # | 变异 | 变红的用例 | 还原 |
|---|---|---|---|
| 16 | `1 => (0, 0)` 改回 `1 => (nums[0], nums[0])` | **3 条**：`a_single_number_is_not_a_word_range`（目标）、`a_word_range_with_one_number_is_not_checked`、**既有的** `word_range_is_parsed_from_the_prompt_spec` | `cp` + `cmp` 逐字节一致；`domain::qc::tests` 28 条全绿 |
| 17 | `words_ok` 的 `true` → `false` | **1 条**：`a_word_range_with_one_number_is_not_checked`（目标） | `cp` + `cmp` 一致；28 条全绿 |
| 18 | `save_draft_inner` 的 `article.prompt_id` → `None` | **1 条**：`the_report_of_a_saved_draft_uses_the_word_range_of_the_version_that_made_the_article`（目标） | `cp` + `cmp` 一致；`commands::article::tests` 37 条全绿 |
| 19 | `rewrite_section` 的 `article.prompt_id` → `None` | **1 条**：`the_report_of_a_rewritten_section_uses_the_word_range_of_the_version_that_made_the_article`（目标） | `cp` + `cmp` 一致；全仓 843 条全绿 |

> **第 16 条红三条不是「变异改宽了」**：
> 它把生产行为改回「猜区间」，于是**既有那条用例**（断言已被改成 `(0, 0)`）也跟着红——
> **那正是它该红的**（那条断言钉的就是「只给一个数字不算区间」）。
>
> **第 17 条只红一条，而且红在 `words_ok` 那句断言上**——
> 另两句备注断言（「有『未做字数检查』」「没有『1500-1500』」）在这个变异下**不会红**。
> **这正是规格里要求补 `assert!(r.words_ok, …)` 的原因**：不补就是假绿。
>
> **每次变异都确认了 cargo 输出里有 `Compiling ip-desk v0.1.0`**，
> 还原一律用 `cp`（当前 mtime，**不是** `cp -p`），还原后 `cmp` 逐字节比对 + 重跑确认全绿。

## Task 5 第四轮整改：「每一篇都判成高于上限」是句假话；存草稿的用例要钉住「重算了」

> Task 5 第三轮整改（`c5d9c90`）**规格审查 ✅，代码质量复审 ❌**：
> 1 条必须修 + 4 条建议改 + 2 条可选。
> 本轮做那 1 条必须修 + **3 条**建议改，**2 条可选都不做**。
> **不碰前端**（`src/**` 一行都不动）。
>
> **落地提交**：`eec8b95`
> `fix(qc): 「每一篇都判成高于上限」是句假话；存草稿的用例要钉住「重算了」`
> （3 个文件；用例 **843 → 843** 条（本轮不加新用例，只改已有用例的断言）；clippy 退出码 0）

**Files:**
- Modify: `src-tauri/src/domain/qc.rs`
- Modify: `src-tauri/src/commands/article.rs`
- Modify: `src-tauri/src/models.rs`

### 必须修的 1 条

**① `domain/qc.rs` 两处注释说假话：「每一篇都被判成「高于上限」」。**

判「高于上限」还是「低于下限」的是这一行：

```rust
let side = if words < min { "低于下限" } else { "高于上限" };
```

所以正文**短于**那个数字时（绝大多数情况——提示词默认区间是 1200-2000，
用户填的「1500 字」配上 1200 字的稿子就在这一侧）报告写的是「**低于下限**」，
**不是**「高于上限」。

这两句注释把「**怎么写都不合格**」这个**对**的结论，
收窄成了一个**错**的具体标签——后来人照着它去理解旧行为会找错那一侧。
**规则「注释必须说真话」被违反**——本仓库的一票否决项。

**改法**：两处都改成「**除了正好 1500 字以外每一篇都不合格**（正文短于它报「低于下限」，长于它报「高于上限」）」。

### 采纳的 3 条建议

| # | 建议 | 落地 |
|---|---|---|
| ② | 存草稿那条用例只断言「区间是 5-10 字」，**是假绿**——生成时落库的备注里本来就含这句话，「压根没重算质检」这个变异抓不住 | **加**一条断言，用 `qc::count_words` **现场算**字数，把「重算了」也钉住 |
| ③ | 同一条提交里改了兄弟用例的 task id，**却漏掉 `article.rs:2879` 那一处字面量 `1`** | 一并换成 `next_test_task_id()` |
| ④ | 备注文案「字数区间未设定」在本轮之后**不再是真话**——用户明明填了「1500 字」，报告却说「未设定」 | 改成「字数区间没写清，未做字数检查」 |

#### ① `domain/qc.rs`：两处注释改成真话

```rust
/// **只给一个数字也返回 (0, 0)**：`1500 字` / `1500 字以上` 说的**不是**「正好 1500 字」，
/// 猜不出上下限。当成 `(1500, 1500)` 的话，**除了正好 1500 字以外每一篇都不合格**
/// （正文短于它报「低于下限」，长于它报「高于上限」），
/// 而报告里还会写出一句自相矛盾的「区间是 1500-1500 字」。
/// 与其猜错，不如不查（报告里会明写「未做字数检查」）。
```

```rust
    /// **除了正好 1500 字以外每一篇都不合格**（正文短于它报「低于下限」，长于它报「高于上限」）——
    /// 而报告里还写着一句自相矛盾的「区间是 1500-1500 字」。
```

#### ② `domain/qc.rs`：备注文案改成真话

```rust
    if min <= 0 || max <= 0 {
        // **区间没写清就说没写清**：不写「在区间 0-0 字内」这种自相矛盾的话。
        notes.push(format!("字数 {words}，字数区间没写清，未做字数检查"));
    } else if !words_ok {
```

> **「未做字数检查」这个子串必须留着**——`domain/qc.rs` 的用例与 `models.rs` 的文档都提到它。
>
> **核对过**：`src/**`（前端）与 `src-tauri/**`（后端）里
> **没有任何地方**匹配「字数区间未设定」这句字面量——
> 前端只用 `wordsOk` 与整段 `notes`。

#### ③ `models.rs`：`words_ok` 的文档跟着改

```rust
    /// **区间未设定时按「合格」算**：那时**根本没做字数检查**
    /// （报告的 `notes` 里会写「字数区间没写清，未做字数检查」）。
```

#### ④ `commands/article.rs`：存草稿那条用例要钉住「重算了」

**为什么原来的断言是假绿**：这篇文章是 `store_new_article` 用**同一版本**（区间也是 5-10）落的库，
生成时写进 `quality_note` 的备注里**本来就含「区间是 5-10 字」**。
于是「存草稿时根本不重算质检、直接沿用生成时的备注」这一变异，**那条用例照样绿**。

**改法**：**加**一条断言，把「字数」也钉住——
生成时落库的正文是 `split_title_content` 切出来的**正文部分**（不含标题），
存草稿时存的是「标题 + 空行 + 正文」，**字数不一样**，
所以报告里那个字数就能区分「重算了」与「沿用了」。

```rust
        // **存一份与生成时不同的正文**：
        // 生成时落库的是 `split_title_content` 切出来的**正文部分**（不含标题），
        // 这里存的是「标题 + 空行 + 正文」——**字数不一样**。
        // 报告里那个字数就能区分「存草稿时重算了一遍」与「沿用了生成时那份备注」。
        let content = format!("标题\n\n{}", good_body());
        let saved = save_draft_inner(
            &pool,
            ready.article.id,
            "标题".to_string(),
            content.clone(),
        )
        .await
        .expect("存草稿");
        let note = saved.quality_note.unwrap_or_default();
        assert!(
            note.contains("区间是 5-10 字"),
            "存草稿的质检报告要按文章那一版的区间判，实际: {note}"
        );
        // **报告里的字数要跟着刚存的正文走**：
        // 沿用生成时那份备注的话，这里会是生成时的字数（正文部分，不含标题）。
        let words = qc::count_words(&content);
        assert!(
            note.contains(&format!("字数 {words} 高于上限，区间是 5-10 字")),
            "存草稿时要重算一遍质检：报告里的字数要跟着刚存的正文走（{words} 字），实际: {note}"
        );
```

> **不要把字数写死成 `55`**——那是 `good_body()` 现在的字数，
> 哪天正文例子改了，写死的数字就变成**假绿**。用 `qc::count_words` 现场算。
>
> **`qc::count_words` 是领域层的公开函数**，`commands/article.rs` 顶层已经
> `use crate::domain::{… qc, …}`，测试里直接 `qc::count_words(...)` 就行，不用加 import。

#### ⑤ `commands/article.rs`：兄弟用例里漏着的那个字面量任务 id

```rust
        let ready = store_new_article(&pool, &p, None, Some(v.id), raw, next_test_task_id())
```

**为什么**：**取消标记 `cancelled_tasks` 是进程全局的、按 task id 索引**，
每个测试的临时库都从 1 开始编号，撞号就 flaky。
第三轮整改改了**一处**却漏了**同类的另一处**。

### 明确**不做**的事

1. **可选 #5（连接池被克隆了两次）不做**——那是**本文件的惯例**
   （340 / 497 / 616 / 706 / 718 行都是 `state.db().clone()` 那个写法）。
2. **可选 #6（`save_draft_inner` 用 `tauri::async_runtime::spawn_blocking`）不做**——
   **仓库规矩原文**：「任务体（`run_*_job`）不许出现 `tauri::` 符号——
   要用 `tokio::task::spawn_blocking`（**命令层才用** `tauri::async_runtime::spawn_blocking`）」。
   `save_draft_inner` 在 `commands/article.rs`，**是命令层**，用 `tauri::` 那套是对的。
3. **不许加 `words_checked` 字段**（改契约，登记为推迟项）。
4. **不许在 `domain::prompt_version::create` 里校验字数区间的写法**（推迟项）。
5. **不许碰前端**（`src/**` 一行都不动）。
6. **不许改 `001_init.sql`、不许加迁移**。
7. **不许 `#[allow]`**（仓库里一条都没有）。
8. **不许跑 `cargo fmt`**（仓库当前不是 rustfmt 干净的，跑了会改花一堆无关文件）。
9. **不许改 `parse_word_range` 的逻辑**（本轮只改它的**注释**）——
   `1 => (0, 0)` 保持不变，`digit_runs` 一个字都不许动。

### 变异验证（**硬门禁**）

本轮改了两条**已有用例**的断言（不是新增用例），所以要各做一次变异，
**证明新断言真的钉得住**。

流程与前几轮相同（`cp` 备份 → 改坏 → **确认 `Compiling ip-desk v0.1.0`** →
确认那一条红 → `cp` 还原（**当前 mtime**，不许 `cp -p` / `shutil.copy2`）→
`cmp` 逐字节比对 → 重跑确认全绿）。**不许删断言让测试变绿**。

| # | 目标用例 | 变异（改坏生产代码） | 实测红在哪 |
|---|------|----------------------|-----------|
| 20 | `a_word_range_with_one_number_is_not_checked` | `domain/qc.rs` 那条备注文案改回 `format!("字数 {words}，字数区间未设定，未做字数检查")` | **新加的那条**「没写清」断言红（同一条用例里另两条**不会红**——「未做字数检查」还在） |
| 21 | `the_report_of_a_saved_draft_uses_the_word_range_of_the_version_that_made_the_article` | `save_draft_inner` 里 `quality_report(…, &content_md, …)` → `&article.content_md`（**用生成时落库的旧正文去算**） | **新加的那条**「字数 {words} 高于上限」断言红；**旧的「区间是 5-10 字」那条照样绿** |

> **第 21 条是「旧断言假绿」的直接证据**：
> 报告里照样有「区间是 5-10 字」（区间没变），只有字数从 **53**（生成时的正文部分）
> 变成期望的 **55**（含标题的刚存正文）。
> **只看旧断言的话，这个变异抓不住。**

### 门禁

```bash
cargo test -j 1 --all-targets      # 退出码 0；用例 **843** 条（本轮不加新用例）
cargo clippy --all-targets -j 1 -- -D warnings    # 退出码 0
```

## Task 6：IPC 契约测试

**Files:**
- Create: `src-tauri/tests/prompt_commands.rs`

> **落地提交**：
> - `16f2bc1` `test(ipc): 提示词版本与复盘的命令契约`（1 个文件；用例 **843 → 854** 条；clippy 退出码 0）
> - `e66b085` `test(ipc): 补上 Option 键的漂移守卫与列表过滤的断言`（1 个文件；用例仍是 **854** 条——本轮只改已有用例，不加新的；clippy 退出码 0）
> - `31b5edf` `test(ipc): 补上另外四个命令的 Option 键守卫`（1 个文件；用例 **854 → 855** 条——本轮加了 1 条新用例；clippy 退出码 0）
> - `5d1c5c2` `test(ipc): 订正文档注释里的三处说法，并把预览命令的守卫拆细`（1 个文件；用例仍是 **855** 条——本轮只改文档注释与变异表，不加新用例；clippy 退出码 0）
>
> **第二轮整改的门禁与 17 处变异是控制者亲跑的**：
> 实现者改完代码后**被 429 打断**（`已达到 Token Plan 用量上限`），
> 门禁、变异、还原、提交由控制者接手做完。
> 变异日志在 `src-tauri/.mut/t6r2_mutations.log`。
>
> **第三轮整改（复审后）也是控制者亲跑的**：
> 本轮把第 14 处变异拆成两处（`version` 与 `directives` 各一处），
> 变异处数 **17 → 18**。日志在 `src-tauri/.mut/t6r3_mutations.log`。
>
> **订正一处（计划书自己也不能说假话）**：
> 提交 `94ebbf4` 的说明里写了「同步 Create: 块」——
> **那次同步其实被静默跳过了**：`sync_plan_code.py` 只在
> 「代码块首行 == 仓库文件首行」时才替换或比对，首行对不上就 `continue`，
> `--check` 照样打印「全部一致」、退出码 0，**块其实还是旧的**。
> 第三轮把块首行对齐后重新同步，并用 `src-tauri/.mut/verify_create_block.py`
> **逐字比对**确认过。
>
> **实现时与增补规格有出入的两处**，已在下面 Step 3 的说明里记下：
> 1. 第 11 条用例查的是**参数键表**（`tauri::command_metadata!`）而不是发真的 invoke——
>    因为 `AppHandle<Wry>` 没有实现 `CommandArg<'_, MockRuntime>`；
> 2. 增补规格给的第 11 个变异（`prompt_id` → `prompt_id_`）**是空变异**
>    （尾部下划线被 heck 丢掉，键名不变），真漂移换成了 `prompt_version_id`。

**这一步钉的是「命令名与参数键不得漂移」**：
前端传 snake_case 会得到 "missing required key"，而那是**运行期**才炸，编译期看不出来。

- [ ] **Step 1：写 `src-tauri/tests/prompt_commands.rs`**

创建 `src-tauri/tests/prompt_commands.rs`：

```rust
//! 提示词版本、复盘、提示词预览与文章生成命令的 IPC 契约：**命令名与参数键不得漂移**。
//!
//! 后端 Rust 侧写的是 `ip_id`，但 tauri-macros 默认
//! `argument_case = ArgumentCase::Camel`——前端必须发 `ipId`。
//!
//! **必填参数**传 snake_case 会得到 "missing required key"，
//! 而那是**运行期**才炸，编译期看不出来。
//!
//! **`Option` 形参不一样**：键名漂移**不会报错**，只会静默当成「没传」
//! （本文件的 `spec` / `version` / `directives` / `period` / `limit` /
//! `materialId` / `promptId` 都是这种）。最后两条用例查的就是这一类。
//!
//! **写法参照 `src-tauri/tests/comment_commands.rs`**：用 Tauri 的 mock runtime
//! **真的把命令调起来**，看它收不收这个键。
//! （最后两条用例是例外：它们只查**参数键表**、不真调——一条因为命令带
//! `AppHandle` 进不了 mock 的 handler，一条因为查键表比真调更省事也更精确。）
//!
//! **不许在本文件里写裸 SQL**：造数走 `domain::test_support` 的函数
//! （`src-tauri/tests/no_raw_sql.rs` 会扫这个文件）。

use ip_desk_lib::commands::{article, feedback, ip, prompt};
use ip_desk_lib::domain::test_support;
use ip_desk_lib::infra::config::SettingsStore;
use ip_desk_lib::infra::db;
use ip_desk_lib::state::AppState;
use serde_json::{Value, json};
use std::path::Path;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindowBuilder};

/// 造一个带真实 SQLite 的 mock 应用，返回**人设 id**。
fn mock_app(dir: &Path) -> (tauri::App<MockRuntime>, i64) {
    let pool = db::open(&dir.join("prompt.db")).expect("打开数据库");
    let store = SettingsStore::new(dir.join("settings.json"));

    // **先建一个人设**（走造数函数，**不写裸 SQL**）。
    let conn = db::conn(&pool).expect("取连接");
    let ip_id = test_support::insert_ip_profile(&conn).expect("插人设");
    drop(conn);

    let app = mock_builder()
        .manage(AppState::new(pool, store))
        .invoke_handler(tauri::generate_handler![
            ip::preview_prompt,
            prompt::list_prompt_versions,
            prompt::create_prompt_version,
            prompt::activate_prompt,
            feedback::build_digest,
            feedback::list_digests,
        ])
        .build(mock_context(noop_assets()))
        .expect("构建 mock 应用");
    // mock_context 里没有默认窗口，invoke 需要一个 webview 来收 IPC 消息
    WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("创建主窗口");
    (app, ip_id)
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

/// 一个能用的 `IpProfile` 请求体（键名是 camelCase）。
///
/// **内容是随意的**：`preview_prompt` 是纯函数、**不查库**（见 `commands/ip.rs`），
/// 所以这里只需要一个能反序列化的形状。
/// **要钉的只是 `profile` 这个参数键**（漂移了会报 missing required key）；
/// **里面那些字段名并没有被钉住**：`IpProfile` 没有 `deny_unknown_fields`，
/// 字段名写错会被 serde 静默丢掉，这条用例照样绿。
fn profile_json(ip_id: i64) -> Value {
    json!({
        "id": ip_id,
        "name": "老王",
        "domain": "后端架构",
        "persona": "写了十年后端",
        "tone": null,
        "audience": null,
        "fixedViews": null,
        "catchphrases": null,
        "endingTpl": null,
        "bannedTopics": null,
        "bannedWords": null,
        "endingMarkers": null,
        "bannedWholeWord": false,
        "createdAt": null,
        "updatedAt": null
    })
}

/// 错误文案里有没有「missing required key」。
fn is_missing_key(err: &Value) -> bool {
    err.to_string().contains("missing required key")
}

#[test]
fn creating_a_version_takes_the_ip_id_key() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let v = invoke(
        &app,
        "create_prompt_version",
        json!({ "ipId": ip_id, "body": "开头直接给结论", "spec": null }),
    )
    .expect("建版本");

    assert_eq!(v["ipId"].as_i64(), Some(ip_id), "返回的版本要属于这个人设");
    assert_eq!(v["body"].as_str(), Some("开头直接给结论"));
    assert_eq!(v["isActive"].as_bool(), Some(false), "新建的版本默认不生效");
}

#[test]
fn a_snake_case_key_is_refused_with_a_missing_key_error() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let err = invoke(
        &app,
        "create_prompt_version",
        json!({ "ip_id": ip_id, "body": "开头直接给结论" }),
    )
    .expect_err("snake_case 的键不该被收下");

    assert!(is_missing_key(&err), "实际错误：{err}");
}

/// **启用命令的键是 `id`**——它本来就是 camelCase，
/// 这条钉的是「形参没被改名」，不是 camelCase 转换本身。
#[test]
fn activating_a_version_takes_the_id_key() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let v = invoke(
        &app,
        "create_prompt_version",
        json!({ "ipId": ip_id, "body": "第一版", "spec": null }),
    )
    .expect("建版本");
    let id = v["id"].as_i64().expect("版本 id");

    let active = invoke(&app, "activate_prompt", json!({ "id": id })).expect("启用");
    assert_eq!(active["isActive"].as_bool(), Some(true), "启用后就是生效的");
    assert_eq!(active["id"].as_i64(), Some(id));
}

#[test]
fn listing_the_versions_takes_the_ip_id_key() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    invoke(
        &app,
        "create_prompt_version",
        json!({ "ipId": ip_id, "body": "第一版", "spec": null }),
    )
    .expect("建版本");

    // **再种一个人设**：只有一个人设时，「列表里有一条」断不了 `ip_id` 真进了 `WHERE`。
    let conn = db::conn(app.state::<AppState>().db()).expect("取连接");
    let other = test_support::insert_ip_profile_with(&conn, "别人", "生活", "普通人").expect("插人设");
    invoke(
        &app,
        "create_prompt_version",
        json!({ "ipId": other, "body": "别人家的版本", "spec": null }),
    )
    .expect("建版本");
    drop(conn);

    let list = invoke(&app, "list_prompt_versions", json!({ "ipId": ip_id })).expect("列版本");
    let arr = list.as_array().expect("应是数组");
    assert_eq!(arr.len(), 1, "列表里不该有别人人设的版本");
    assert_eq!(arr[0]["ipId"].as_i64(), Some(ip_id), "回来的版本要属于问的那个人设");
}

#[test]
fn the_preview_takes_a_version_and_puts_it_into_the_prompt() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let v = invoke(
        &app,
        "create_prompt_version",
        json!({ "ipId": ip_id, "body": "开头直接给结论", "spec": null }),
    )
    .expect("建版本");

    let r = invoke(
        &app,
        "preview_prompt",
        json!({ "profile": profile_json(ip_id), "directives": null, "version": v }),
    )
    .expect("预览");

    let history = r["history"].as_str().expect("历史段是字符串");
    assert!(
        history.contains("生效版本指令：开头直接给结论"),
        "版本指令要进历史段，实际：{history}"
    );
}

#[test]
fn the_preview_works_without_a_version() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    // **不传 `version` 这个键**：`Option` 型的参数缺了就是 `None`。
    let r = invoke(
        &app,
        "preview_prompt",
        json!({ "profile": profile_json(ip_id) }),
    )
    .expect("预览");

    let history = r["history"].as_str().expect("历史段是字符串");
    assert!(
        history.contains("还没有启用提示词版本"),
        "没有版本时要说清楚，实际：{history}"
    );
}

#[test]
fn a_version_with_a_broken_spec_is_refused() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let v = invoke(
        &app,
        "create_prompt_version",
        json!({ "ipId": ip_id, "body": "开头直接给结论", "spec": "{不是JSON" }),
    )
    // **建版本时就会拒绝坏 spec**。
    .expect_err("坏 spec 不该被收下");
    assert!(
        v.as_str().unwrap_or_default().contains("提示词版本的参数格式不对"),
        "实际错误：{v}"
    );
}

#[test]
fn a_digest_without_publish_records_says_so_in_chinese() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    // **库里没有发布记录** → 查库就知道没数据 → **不调模型**直接报错。
    let err = invoke(&app, "build_digest", json!({ "ipId": ip_id, "period": null }))
        .expect_err("没有数据不该成功");

    let msg = err.as_str().unwrap_or_default();
    assert!(
        msg.contains("没有发布记录"),
        "报错的应该是「没有发布记录」，不是参数键的问题，实际错误：{msg}"
    );
}

#[test]
fn a_digest_with_a_malformed_period_says_so_in_chinese() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let err = invoke(
        &app,
        "build_digest",
        json!({ "ipId": ip_id, "period": "2026-12-18" }),
    )
    .expect_err("格式不对不该成功");

    let msg = err.as_str().unwrap_or_default();
    assert!(msg.contains("复盘周期的格式不对"), "实际错误：{msg}");
}

#[test]
fn listing_the_digests_takes_the_ip_id_key() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let conn = db::conn(app.state::<AppState>().db()).expect("取连接");
    test_support::insert_feedback_digest(&conn, ip_id, "2026-12-18~2026-12-24", "整体还行", "多用反例")
        .expect("插复盘摘要");
    drop(conn);

    let list = invoke(&app, "list_digests", json!({ "ipId": ip_id, "limit": null }))
        .expect("列复盘");
    let arr = list.as_array().expect("应是数组");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["period"].as_str(), Some("2026-12-18~2026-12-24"));
    assert_eq!(arr[0]["directives"].as_str(), Some("多用反例"));
}

/// **`generate_article` 的 `promptId` 与 `materialId` 键名不许漂移**。
///
/// **为什么这条特别**：**必填**键漂移会报 "missing required key"，
/// 而 `prompt_id` 与 `material_id` 都是 `Option<i64>`——
/// **缺失的 Option 键就是 `None`**，
/// 键名漂移**不会报错，只会静默变成「没传版本 / 没传素材」**。
/// 前端单测（mock 掉 invoke）与后端单测（直接调函数）都还是绿的，
/// 只有真机上用户「选了版本/素材却没用上」。
///
/// **这条为什么查的是「参数键表」而不是发一条 invoke**：
/// `generate_article` 的第一个参数是 `tauri::AppHandle`，
/// 而 **`AppHandle<Wry>` 没有实现 `CommandArg<'_, MockRuntime>`**
/// （`tests/article_commands.rs` 的开头写着同一件事）——
/// 它注册进 mock 的 `generate_handler!` 会**编译不过**。
/// 所以这条用例查 tauri 自己从**生产函数签名**里算出来的那张参数键表
/// （`tauri::command_metadata!`）：键名一漂移，这张表就变，本用例立刻变红。
#[test]
fn the_optional_keys_of_generate_article_do_not_drift() {
    let meta = tauri::command_metadata!(article::generate_article);
    let keys = meta.arguments;

    // `prompt_id` 与 `material_id` 都是 `Option`：漂移是静默的，详见上面的文档注释。
    for (camel, snake) in [("promptId", "prompt_id"), ("materialId", "material_id")] {
        assert!(
            keys.contains(&camel),
            "前端发的 {camel} 必须在参数键表里，实际：{keys:?}"
        );
        assert!(
            !keys.contains(&snake),
            "参数键表里不该出现 snake_case 的 {snake}，实际：{keys:?}"
        );
    }
}

/// **另外四个命令的 `Option` 键也不许漂移**。
///
/// **为什么它们同样要紧**：键名漂移**不会报错**，只会静默当成「没传」——
/// 前端单测（mock 掉 invoke）与后端单测（直接调函数）都还是绿的，
/// 只有真机上用户「填了却没用上」。
///
/// **这四个命令本来就能进 mock 的 `generate_handler!`**（没有 `AppHandle`
/// 那种限制），查键表只是**更省事、更精确**——手法与上面那条一样。
///
/// **下面每一组断言钉的是「键名不许被改名」**：这几个键都是**单个单词**，
/// camelCase 与 snake_case **长得一模一样**——
/// 所以只断「键表里必须有这么一个键」；
/// 「不该出现 snake_case」那种断法对单词键是**恒假**的假断言——单词键的
/// snake 与 camel **是同一个字符串**，写上去就跟上面的正断言自相矛盾、
/// 测试永远红——所以不写。
#[test]
fn the_optional_keys_of_the_prompt_and_feedback_commands_do_not_drift() {
    // **`preview_prompt` 的版本与指令**。
    let preview = tauri::command_metadata!(ip::preview_prompt).arguments;
    for key in ["version", "directives"] {
        assert!(
            preview.contains(&key),
            "前端发的 {key} 必须在 preview_prompt 的参数键表里，实际：{preview:?}"
        );
    }

    // **`create_prompt_version` 的版本参数**。
    let create = tauri::command_metadata!(prompt::create_prompt_version).arguments;
    assert!(
        create.contains(&"spec"),
        "前端发的 spec 必须在 create_prompt_version 的参数键表里，实际：{create:?}"
    );

    // **`build_digest` 的复盘周期**。
    let digest = tauri::command_metadata!(feedback::build_digest).arguments;
    assert!(
        digest.contains(&"period"),
        "前端发的 period 必须在 build_digest 的参数键表里，实际：{digest:?}"
    );

    // **`list_digests` 的条数上限**。
    let list = tauri::command_metadata!(feedback::list_digests).arguments;
    assert!(
        list.contains(&"limit"),
        "前端发的 limit 必须在 list_digests 的参数键表里，实际：{list:?}"
    );
}
```

- [ ] **Step 2：跑测试**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1 --test prompt_commands
```

期望：12 条用例全绿。

- [ ] **Step 3：变异验证（一条用例一处，共 18 处）**

流程固定：把生产文件 `cp` 到 `src-tauri/.mut/`（**`cp`，不许 `cp -p`**）→ 改坏 → 跑 `cargo test -j 1 --test prompt_commands` → **确认 cargo 输出里出现 `Compiling ip-desk v0.1.0`** → 确认**指定的那条用例变红** → 用 `cp` 还原（**当前 mtime**）→ `cmp` 逐字节比对 → 重跑确认全绿。

**不许删断言让测试变绿**，**不许改测试**。

| # | 目标用例 | 变异 |
|---|---|---|
| 1 | `creating_a_version_takes_the_ip_id_key` | `commands/prompt.rs` 里 `create_prompt_version` 的参数 `ip_id` 改名成 `profile_id`（**函数体里的用处一起改**，否则编译不过） |
| 2 | `a_snake_case_key_is_refused_with_a_missing_key_error` | `commands/prompt.rs` 里 `create_prompt_version` 的 `#[tauri::command]` → `#[tauri::command(rename_all = "snake_case")]` |
| 3 | `activating_a_version_takes_the_id_key` | `domain/prompt_version.rs` 里 `activate` 的**第二条** UPDATE（`SET is_active = 1`）删掉 |
| 4 | `listing_the_versions_takes_the_ip_id_key` | `commands/prompt.rs` 里 `list_prompt_versions` 的 `#[tauri::command]` → `#[tauri::command(rename_all = "snake_case")]` |
| 5 | `the_preview_takes_a_version_and_puts_it_into_the_prompt` | `commands/ip.rs` 里 `version_body: version.as_ref().map(|v| v.body.as_str())` → `version_body: None` |
| 6 | `the_preview_works_without_a_version` | `domain/prompt.rs` 里 `const NO_VERSION_HINT` 的值改成别的说法 |
| 7 | `a_version_with_a_broken_spec_is_refused` | `domain/prompt_version.rs` 里 `create` 的 `let parsed = parse_spec(spec)?;` → `let parsed = PromptSpec::default();` |
| 8 | `a_digest_without_publish_records_says_so_in_chinese` | `commands/feedback.rs` 里「没有发布记录」那句报错文案改掉 |
| 9 | `a_digest_with_a_malformed_period_says_so_in_chinese` | `domain/feedback.rs` 里 `parse_period` 的「复盘周期的格式不对」那句文案改掉 |
| 10 | `listing_the_digests_takes_the_ip_id_key` | `commands/feedback.rs` 里 `list_digests` 的 `#[tauri::command]` → `#[tauri::command(rename_all = "snake_case")]` |
| 11 | `the_optional_keys_of_generate_article_do_not_drift` | `commands/article.rs` 里 `generate_article` 的参数 `prompt_id` 改名成 `prompt_version_id`（**函数体里的用处一起改**，否则编译不过）——键从 `promptId` 变成 `promptVersionId` |
| 12 | `the_optional_keys_of_generate_article_do_not_drift` | `commands/article.rs` 里 `generate_article` 的参数 `material_id` 改名成 `material_ref`（**函数体里的用处一起改**）——键从 `materialId` 变成 `materialRef` |
| 13 | `listing_the_versions_takes_the_ip_id_key` | `domain/prompt_version.rs` 里 `list` 的 SQL 里的 `WHERE ip_id = ?1` 这个条件**删掉**（列表不再按人设过滤；`params![ip_id]` 留着不影响效果——SQL 里已经没有那个占位符了） |
| 14 | `the_optional_keys_of_the_prompt_and_feedback_commands_do_not_drift` | `commands/ip.rs` 里 `preview_prompt` 的参数 `version` 改名成 `version_id`（**函数体里的用处一起改**）——键从 `version` 变成 `versionId` |
| 15 | `the_optional_keys_of_the_prompt_and_feedback_commands_do_not_drift` | `commands/ip.rs` 里 `preview_prompt` 的参数 `directives` 改名成 `extra_directives`（**函数体里的用处一起改**）——键从 `directives` 变成 `extraDirectives` |
| 16 | `the_optional_keys_of_the_prompt_and_feedback_commands_do_not_drift` | `commands/prompt.rs` 里 `create_prompt_version` 的参数 `spec` 改名成 `spec_text`（**函数体里的用处一起改**）——键从 `spec` 变成 `specText` |
| 17 | `the_optional_keys_of_the_prompt_and_feedback_commands_do_not_drift` | `commands/feedback.rs` 里 `build_digest` 的参数 `period` 改名成 `period_text`（**函数体里的用处一起改**）——键从 `period` 变成 `periodText` |
| 18 | `the_optional_keys_of_the_prompt_and_feedback_commands_do_not_drift` | `commands/feedback.rs` 里 `list_digests` 的参数 `limit` 改名成 `max_rows`（**函数体里的用处一起改**）——键从 `limit` 变成 `maxRows` |

**代码质量审查之后为什么多出第 12、13 两条**：

| 新增 | 为什么要有 |
|---|---|
| 12 | `generate_article` 的 **`material_id` 也是 `Option<i64>`**——键名漂移同样**静默**（前端选的素材被丢掉）。原来那条用例只钉了 `promptId`，`materialId` **一个字都没钉** |
| 13 | 「列表里只有一条」这条断言**加强过**：原来只种**一个人设**，把 `WHERE ip_id = ?1` 删掉它**照样绿**——**加强之后**才真的钉得住 `ip_id` 进了 `WHERE`，所以要配一条对应的变异 |

**代码质量复审之后为什么多出第 14～18 条**：

复审指出：文件头点名的 5 个 `Option` 形参（`spec` / `version` / `directives` / `period` / `limit`）
**一个守卫都没有**，而紧接着一句「最后一条用例查的就是这一类」很容易被读成「它们被覆盖了」。
这五个键漂移**全是静默**的，而且**前端 Task 7 发的正是这几个键**——
所以补了一条 `the_optional_keys_of_the_prompt_and_feedback_commands_do_not_drift`，
用 `tauri::command_metadata!` 查这四个命令的参数键表，把它们全钉住，
并为每一个配一条变异（14～18）。

**第 14 处为什么拆成两处**：
原来第 14 处把 `version` 与 `directives` **一起改**，
一处变异只能证明「这两个键**之中至少有一个**漂了就会被抓住」——
**没漂的那一个并没有被单独证明**。
拆成两处（14 只改 `version`、15 只改 `directives`）之后，
**每个键各有一处专属的变异**，这才是「一个键一处」。

**第 11 处为什么不能用增补规格原来写的那个变异**：
增补规格让把 `prompt_id` 改名成 `prompt_id_`——**那个变异根本不会让键名变**。
`heck::to_lower_camel_case` 按非字母数字切词，**尾部下划线产生一个空词、被丢掉**，
所以 `prompt_id_` 仍然是 `promptId`，测试**照样绿**——**那不是变异，是没改坏**。
真漂移得改成 `prompt_version_id`（键变成 `promptVersionId`），用例立刻变红。

> **这本身也是一条「变异验证」要记住的教训**：
> 改坏之后**必须看到目标用例变红**，否则说明这次变异**没生效**，得换一个。

**第 11 条用例查的是「参数键表」而不是发一条 invoke**：
`generate_article` 的第一个参数是 `tauri::AppHandle`，
而 **`AppHandle<Wry>` 没有实现 `CommandArg<'_, MockRuntime>`**——
它注册进 mock 的 `generate_handler!` 会**编译报错**（E0277），
仓库自己在 `src-tauri/tests/article_commands.rs` 的开头就写着同一件事。
所以这条用例改查 tauri 从**生产函数签名**里算出来的那张参数键表
（`tauri::command_metadata!`）：键名一漂移，这张表就变，用例立刻变红。

**第 1 处为什么不能改成「把 `ip_id: i64` 改成 `ip_id: String`」**：那会**编译不过**
（`prompt_version::create` 要的是 `i64`）——编译错误不是变异验证，
它只说明「类型对不上」，钉不住「**参数键**不许漂」这件事本身。
真正要钉的是**键名**，那就改**键名**。

**第 1 处与第 2 处为什么不是同一处**：第 1 条钉「**camelCase 的键要收得下**」，
第 2 条钉「**snake_case 的键要收不下**」——两件事，
一处改名会让 camelCase 失效，一处改 `rename_all` 会让 snake_case 生效。

**第 3 处为什么动 `domain/prompt_version.rs` 而不是命令层**：
命令层只是把结果原样透传，**真正决定「启用后 `isActive` 是不是 true」的是领域层**——
在领域层上做变异，验的才是那条 IPC 断言。

还原都用 `cp`（**不许 `cp -p`**），还原后 `cmp` 逐字节比对，再跑一遍确认全绿。

- [ ] **Step 4：提交**

```bash
git add src-tauri/tests/prompt_commands.rs
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
test(ipc): 提示词版本与复盘的命令契约
```

---

## Task 7：前端 API 与类型

**Files:**
- Create: `src/api/prompt.ts`
- Create: `src/api/feedback.ts`
- Create: `src/api/__tests__/prompt.test.ts`
- Create: `src/api/__tests__/feedback.test.ts`
- Modify: `src/api/ip.ts`
- Modify: `src/api/__tests__/ip.test.ts`
- Modify: `src/types/models.ts`

- [ ] **Step 1：改 `src/types/models.ts` 的 `FeedbackDigest`**

把

```ts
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
```

改成

```ts
export interface FeedbackDigest {
  id: number
  ipId: number
  period: string
  summary: string
  directives: string
  /**
   * 表现好的话题。**是列表，不是 JSON 文本**——
   * 后端 `FeedbackDigest.top_topics` 是 `Option<Vec<String>>`，
   * 库里那一列存 JSON 数组文本，但**接口这一头已经拆开了**。
   */
  topTopics: string[] | null
  /** 表现差的话题。同上。 */
  badTopics: string[] | null
  createdAt: string | null
}
```

- [ ] **Step 2：写 `src/api/prompt.ts`**

创建 `src/api/prompt.ts`：

```ts
import { invokeApi } from './client'
import type { PromptVersion } from '../types/models'

/**
 * 列出这个人设下的所有提示词版本（按 id 升序）。
 */
export const listPromptVersions = (ipId: number) =>
  invokeApi<PromptVersion[]>('list_prompt_versions', { ipId })

/**
 * 新建一个提示词版本。**不自动启用**——
 * 启用是另一件事（`activatePrompt`），由人决定。
 *
 * `spec` 是**版本参数**的 JSON 文本（形如
 * `{"wordRange": "1500 字", "structure": "标题 + 4 个小节"}`）。
 * 传 `null` 表示「这一版不改参数，用默认的」，**不传也行**（等价于 `null`）。
 *
 * **参数名是 camelCase**：后端 Rust 侧写的是 `ip_id`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`。
 */
export const createPromptVersion = (ipId: number, body: string, spec?: string | null) =>
  invokeApi<PromptVersion>('create_prompt_version', { ipId, body, spec: spec ?? null })

/**
 * 启用一个提示词版本（同一个人设下，原来生效的那个自动失效）。
 *
 * **这就是「回滚」**：启用一个旧版本，下一批文章立刻回到那个写法。
 */
export const activatePrompt = (id: number) =>
  invokeApi<PromptVersion>('activate_prompt', { id })
```

- [ ] **Step 3：写 `src/api/feedback.ts`**

创建 `src/api/feedback.ts`：

```ts
import { invokeApi } from './client'
import type { FeedbackDigest } from '../types/models'

/**
 * 跑一次复盘：把周期内的发布数据与评论标签交给模型解读，结果存进库。
 *
 * `period` 不传就是**最近 7 天**（含今天）。
 */
export const buildDigest = (ipId: number, period?: string | null) =>
  invokeApi<FeedbackDigest>('build_digest', { ipId, period: period ?? null })

/**
 * 列出这个人设下的复盘摘要（**按周期倒序**：最近的在前）。
 */
export const listDigests = (ipId: number, limit?: number | null) =>
  invokeApi<FeedbackDigest[]>('list_digests', { ipId, limit: limit ?? null })
```

- [ ] **Step 4：改 `src/api/ip.ts` 的 `previewPrompt`**

把

```ts
/**
 * 预览四段提示词。入参是表单当前状态，可以还没保存。
 *
 * 后端的 `directives` 参数是 `Option<String>`——Tauri v2 对缺失的 `Option` 键
 * 直接给 `None`，所以这里**不传** `directives` 不会报错。
 */
export const previewPrompt = (profile: IpProfile) =>
  invokeApi<PromptPreview>('preview_prompt', { profile })
```

改成

```ts
/**
 * 预览四段提示词。入参是表单当前状态，可以还没保存。
 *
 * 后端的 `directives` 与 `version` 都是 `Option<...>`——Tauri v2 对缺失的
 * `Option` 键直接给 `None`，所以**不传**与**传 `null`**是一回事。
 * 这里统一传 `null`，让参数对象的**键**每次都在。
 *
 * **`version` 传的是整个版本对象**（不是 id）：后端的
 * `domain::prompt::build` 是**纯函数**、不碰数据库，
 * 版本由前端查好了传过去。**后端不认「只给 id」**——
 * 那会让纯函数去查库，把「提示词拼装」与「数据库」绑在一起。
 */
export const previewPrompt = (
  profile: IpProfile,
  directives?: string | null,
  version?: PromptVersion | null,
) =>
  invokeApi<PromptPreview>('preview_prompt', {
    profile,
    directives: directives ?? null,
    version: version ?? null,
  })
```

文件顶部的 `import` 改成：

```ts
import { invokeApi } from './client'
import type { IpProfile, PromptPreview, PromptVersion } from '../types/models'
```

- [ ] **Step 5：改 `src/api/__tests__/ip.test.ts` 的 `preview_prompt` 那条**

把

```ts
  it('preview_prompt 把表单当前状态传过去', async () => {
    invokeMock.mockResolvedValue({ system: 's' })
    await previewPrompt(DRAFT)
    expect(invokeMock).toHaveBeenCalledWith('preview_prompt', { profile: DRAFT })
  })
```

改成

```ts
  it('preview_prompt 把表单当前状态与版本一起传过去', async () => {
    invokeMock.mockResolvedValue({ system: 's' })
    const version: PromptVersion = {
      id: 3,
      ipId: 1,
      version: 'v1',
      body: '开头直接给结论',
      spec: null,
      isActive: true,
      createdAt: null,
    }
    await previewPrompt(DRAFT, '多用反例', version)
    expect(invokeMock).toHaveBeenCalledWith('preview_prompt', {
      profile: DRAFT,
      directives: '多用反例',
      version,
    })
  })

  it('preview_prompt 不传版本与指令时给 null', async () => {
    invokeMock.mockResolvedValue({ system: 's' })
    await previewPrompt(DRAFT)
    expect(invokeMock).toHaveBeenCalledWith('preview_prompt', {
      profile: DRAFT,
      directives: null,
      version: null,
    })
  })
```

并且在 `describe('ip api', …)` 的**第一行**加上

```ts
  beforeEach(() => {
    // **先重置 mock**：否则上一条用例的调用会混进这一条的断言里。
    invokeMock.mockReset()
  })
```

顶部的 import 也补上 `beforeEach`：

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'
```

**为什么要加**：这条文件里有**两条断言打在同一个命令名 `preview_prompt` 上**，
靠载荷差异区分——将来加一条载荷与现有某条相同的用例，
就会被上一条已发生的调用满足（**假绿**）。
`src/api/__tests__/prompt.test.ts` 与 `feedback.test.ts` 已经这么写了，这里对齐。

- [ ] **Step 6：写 `src/api/__tests__/prompt.test.ts`**

创建 `src/api/__tests__/prompt.test.ts`：

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }))

vi.mock('@tauri-apps/api/core', () => ({
  invoke: invokeMock,
}))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 与 settings.test.ts 同样替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { activatePrompt, createPromptVersion, listPromptVersions } from '../prompt'

describe('prompt api', () => {
  beforeEach(() => {
    // **先重置 mock**：否则上一条用例的调用会混进这一条的断言里。
    invokeMock.mockReset()
  })

  it('list_prompt_versions 把 ipId 放进具名参数', async () => {
    invokeMock.mockResolvedValue([])
    await listPromptVersions(7)
    expect(invokeMock).toHaveBeenCalledWith('list_prompt_versions', { ipId: 7 })
  })

  it('create_prompt_version 把 body 与 spec 一起传过去', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    await createPromptVersion(7, '开头直接给结论', '{"wordRange": "1500 字"}')
    expect(invokeMock).toHaveBeenCalledWith('create_prompt_version', {
      ipId: 7,
      body: '开头直接给结论',
      spec: '{"wordRange": "1500 字"}',
    })
  })

  it('create_prompt_version 不给 spec 时传 null', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    await createPromptVersion(7, '开头直接给结论', null)
    expect(invokeMock).toHaveBeenCalledWith('create_prompt_version', {
      ipId: 7,
      body: '开头直接给结论',
      spec: null,
    })
  })

  /**
   * **省略 `spec` 也发 `null`**：参数对象每次都一样，
   * 后端拿到的永远是「有 `spec` 键」，不是「键时有时无」。
   */
  it('create_prompt_version 不传 spec 时也发 null', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    await createPromptVersion(7, '开头直接给结论')
    expect(invokeMock).toHaveBeenCalledWith('create_prompt_version', {
      ipId: 7,
      body: '开头直接给结论',
      spec: null,
    })
  })

  it('activate_prompt 把 id 放进具名参数', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    await activatePrompt(3)
    expect(invokeMock).toHaveBeenCalledWith('activate_prompt', { id: 3 })
  })

  /**
   * **返回值原样透传**：封装不许吞掉后端的结果，
   * 也不许把它换成别的东西。
   */
  it('invoke 的返回值原样透传给调用方', async () => {
    const versions = [
      {
        id: 1,
        ipId: 7,
        version: 'v1',
        body: '开头直接给结论',
        spec: null,
        isActive: true,
        createdAt: null,
      },
    ]
    invokeMock.mockResolvedValue(versions)
    const list = await listPromptVersions(7)
    expect(list).toEqual(versions)
  })
})
```

- [ ] **Step 7：写 `src/api/__tests__/feedback.test.ts`**

创建 `src/api/__tests__/feedback.test.ts`：

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }))

vi.mock('@tauri-apps/api/core', () => ({
  invoke: invokeMock,
}))

vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { buildDigest, listDigests } from '../feedback'

describe('feedback api', () => {
  beforeEach(() => {
    // **先重置 mock**：否则上一条用例的调用会混进这一条的断言里。
    invokeMock.mockReset()
  })

  it('build_digest 把 ipId 放进具名参数', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    await buildDigest(7)
    expect(invokeMock).toHaveBeenCalledWith('build_digest', { ipId: 7, period: null })
  })

  it('build_digest 带周期时把周期传过去', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    await buildDigest(7, '2026-12-18~2026-12-24')
    expect(invokeMock).toHaveBeenCalledWith('build_digest', {
      ipId: 7,
      period: '2026-12-18~2026-12-24',
    })
  })

  it('list_digests 把 ipId 与 limit 一起传过去', async () => {
    invokeMock.mockResolvedValue([])
    await listDigests(7, 20)
    expect(invokeMock).toHaveBeenCalledWith('list_digests', { ipId: 7, limit: 20 })
  })

  it('list_digests 不给 limit 时传 null', async () => {
    invokeMock.mockResolvedValue([])
    await listDigests(7)
    expect(invokeMock).toHaveBeenCalledWith('list_digests', { ipId: 7, limit: null })
  })

  /**
   * **返回值原样透传**：封装不许吞掉后端的结果，
   * 也不许把它换成别的东西。
   */
  it('invoke 的返回值原样透传给调用方', async () => {
    const digest = {
      id: 1,
      ipId: 7,
      period: '2026-12-18~2026-12-24',
      summary: '整体还行',
      directives: '新指令',
      topTopics: ['反例'],
      badTopics: [],
      createdAt: null,
    }
    invokeMock.mockResolvedValue(digest)
    const got = await buildDigest(7)
    expect(got).toEqual(digest)
  })
})
```

- [ ] **Step 8：跑前端测试**

```bash
cd /d/work-ai/0401-lumen-Person-IP && pnpm vitest run src/api
```

期望：新增的 12 条用例（prompt 6 条 + feedback 5 条 + ip 1 条）全绿，
**既有的 ip 用例一条不许红**。

> **整改轮次又加了 3 条**：prompt 的「返回值原样透传」与「省略 `spec` 也发 `null`」、
> feedback 的「返回值原样透传」。

- [ ] **Step 9：跑类型检查**

```bash
cd /d/work-ai/0401-lumen-Person-IP && pnpm exec vue-tsc --noEmit
```

期望：**退出码 0**。

- [ ] **Step 10：变异验证（一条用例一处，共 13 处）**

> **共 13 处**：整改轮次把第 2/3 处的写法跟着改了（`createPromptVersion` 的实现变了），
> 又新增了第 11/12/13 处（新加的三条用例）。

流程固定：把生产文件 `cp` 到 `src-tauri/.mut/`（**`cp`，不许 `cp -p`**）→ 改坏 → 跑 `pnpm exec vitest run src/api` → 确认**指定的那条用例变红** → 用 `cp` 还原（**当前 mtime**）→ `cmp` 逐字节比对 → 重跑确认全绿。

**不许删断言让测试变绿**，**不许改测试**。

| # | 目标用例 | 变异 |
|---|---|---|
| 1 | `list_prompt_versions 把 ipId 放进具名参数` | `src/api/prompt.ts` 里命令名 `'list_prompt_versions'` → `'list_prompt_version'` |
| 2 | `create_prompt_version 把 body 与 spec 一起传过去` | `src/api/prompt.ts` 里 `createPromptVersion` 的参数对象删掉 `spec: spec ?? null` |
| 3 | `create_prompt_version 不给 spec 时传 null` | `src/api/prompt.ts` 里 `createPromptVersion` 的 `spec: spec ?? null` → `spec: spec ?? ''` |
| 4 | `activate_prompt 把 id 放进具名参数` | `src/api/prompt.ts` 里 `activatePrompt` 的 `{ id }` → `{ versionId: id }` |
| 5 | `build_digest 把 ipId 放进具名参数` | `src/api/feedback.ts` 里 `buildDigest` 的 `period ?? null` → `period ?? undefined` |
| 6 | `build_digest 带周期时把周期传过去` | `src/api/feedback.ts` 里 `buildDigest` 的 `period: period ?? null` → `period: null` |
| 7 | `list_digests 把 ipId 与 limit 一起传过去` | `src/api/feedback.ts` 里 `listDigests` 的参数对象删掉 `limit` |
| 8 | `list_digests 不给 limit 时传 null` | `src/api/feedback.ts` 里 `listDigests` 的 `limit ?? null` → `limit ?? undefined` |
| 9 | `preview_prompt 把表单当前状态与版本一起传过去` | `src/api/ip.ts` 里 `previewPrompt` 的 `directives ?? null` → `directives: undefined` |
| 10 | `preview_prompt 不传版本与指令时给 null` | `src/api/ip.ts` 里 `previewPrompt` 的 `version ?? null` → `version: undefined` |
| 11 | `create_prompt_version 不传 spec 时也发 null` | `src/api/prompt.ts` 里 `createPromptVersion` 的 `spec: spec ?? null` → `spec: spec ?? undefined` |
| 12 | `invoke 的返回值原样透传给调用方`（prompt） | `src/api/prompt.ts` 里 `listPromptVersions` 的返回值被吞成空数组：`invokeApi<PromptVersion[]>('list_prompt_versions', { ipId }).then(() => [])` |
| 13 | `invoke 的返回值原样透传给调用方`（feedback） | `src/api/feedback.ts` 里 `buildDigest` 的返回值被吞成 `null`：`invokeApi<FeedbackDigest>('build_digest', { ipId, period: period ?? null }).then(() => null)` |

**第 5 条与第 6 条为什么不是同一处**：第 5 条钉「**不传周期时给 `null` 而不是 `undefined`**」
（`null` 与 `undefined` 在 `toHaveBeenCalledWith` 里**不相等**），
第 6 条钉「**传了周期就原样传过去**」。

**第 9 条与第 10 条为什么盯的是两个键**：一个是 `directives`，
一个是 `version`——**两行都在**，少了哪一行，用户都说不清「预览里少了什么」。

**第 13 条为什么盯 `buildDigest` 而不是 `listDigests`**：feedback 那条护栏用例
**走的就是 `buildDigest`**——变异必须落在**护栏真正走到的函数**上，
目标用例才会红。（第一版写成 `listDigests`，实测**目标用例根本不红**。
这**不是**护栏的缺陷：仓库里同类的护栏**一个文件只盖一个代表性函数**——
`src/api/publish.ts` 有三个导出，`src/api/__tests__/publish.test.ts` 的护栏
也只盖了 `listPublishRecords` 一个。跟仓库惯例对齐即可。）

- [ ] **Step 11：提交**

```bash
git add src/api/prompt.ts src/api/feedback.ts src/api/ip.ts src/api/__tests__/prompt.test.ts src/api/__tests__/feedback.test.ts src/api/__tests__/ip.test.ts src/types/models.ts
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
feat(web): 提示词版本与复盘的前端接口与类型
```

### 落地提交

| 提交 | 内容 |
|---|---|
| `9b55756` | Task 7 实现：4 个 Create 文件 + 2 个 Modify 文件 + `src/types/models.ts` |
| `f446709` | 整改轮次：返回值透传护栏、`spec` 改可选、注释订正、类型标注 |
| `93b3f15` | 第三轮：`ip.test.ts` 补 `beforeEach` + `ip.ts` 注释精确化 |

**门禁**：`src/api` 用例 **52 -> 64** 条；全前端 **263 -> 266** 条，全绿；
`pnpm exec vue-tsc --noEmit` 退出码 **0**。

**变异**：**13 处**，逐处「改坏 -> 目标用例变红 -> `cp` 还原 -> `cmp` 逐字节一致 -> 重跑全绿」。
日志：`src-tauri/.mut/t7_mutations.log`。

> **第三轮（`93b3f15`）没有新用例**——只是给 `ip.test.ts` 加了 `beforeEach`，
> 而第 9/10 处变异的正是 `src/api/ip.ts`（被 `ip.test.ts` 的用例走到），
> 所以**重跑了这两处**：变异时 `Tests 2 failed | 62 passed (64)`，
> 还原后 `Tests 64 passed (64)`，`cmp` 逐字节一致。

> **第 13 处为什么落在 `buildDigest` 而不是 `listDigests`**：
> 变异必须打在**护栏真正走到的函数**上，目标用例才会红。
> feedback 那条护栏走的是 `buildDigest`——照字面改 `listDigests` 时目标用例**根本不红**。
> 这**不是**护栏的缺陷：仓库里同类护栏**一个文件只盖一个代表性函数**
> （`publish.ts` 三个导出，`publish.test.ts` 的护栏只盖 `listPublishRecords`）。

---

## Task 8：前端 store

**Files:**
- Create: `src/stores/prompt.ts`
- Create: `src/stores/feedback.ts`
- Create: `src/stores/__tests__/prompt.test.ts`
- Create: `src/stores/__tests__/feedback.test.ts`
- Modify: `src/stores/ip.ts`
- Modify: `src/stores/__tests__/ip.test.ts`

- [ ] **Step 1：写 `src/stores/prompt.ts`**

创建 `src/stores/prompt.ts`：

```ts
import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { activatePrompt, createPromptVersion, listPromptVersions } from '../api/prompt'
import { withToast } from '../api/client'
import type { PromptVersion } from '../types/models'

export const usePromptStore = defineStore('prompt', () => {
  /** 这个人设下的所有版本（按 id 升序）。 */
  const versions = ref<PromptVersion[]>([])
  /**
   * 「读失败」与「还没有版本」要分开。
   *
   * 读失败时列表可能一条都没读到，界面若还说「还没有版本」，
   * 那是在断言「从来没有过版本」——与 `stores/ip.ts` 的 `failed` 同一口径。
   */
  const failed = ref(false)
  /** 正在读。 */
  const loading = ref(false)
  /**
   * **已经问过了**（成功、失败、被别的请求顶掉都算）。
   *
   * **用来区分「还没读」与「读了是空的」**：
   * 界面在第一次请求回来之前说「还没有版本」，
   * 那是在断言「从来没有过版本」。
   *
   * **它是「store 级」的**：回答的是「**这个 store 问过没有**」，
   * 不是「当前这个人设问过没有」——一旦置真就**再也不复位**，
   * 换人设也不复位（见下面「换人设」那一支）。
   *
   * （先例：`src/stores/publish.ts` 的 `loaded`、
   *   `src/stores/comment.ts` 的 `loaded`。
   *   两个先例都在 `seq` 检查**之后**才置真；
   *   复位口径不一样：`publish.ts` **不复位**（只有 `clear()` 才复位），
   *   `comment.ts` **换记录时复位**（`close()` 时也复位）。
   *   这里跟的是 `publish.ts`：**不复位**。）
   *
   * **界面那套四档顺序**是 `loading` → `failed` → `!loaded` → 空。
   * **设置页那两张卡（复盘摘要、提示词版本）就是这个顺序**，
   * **文案是**：`loading` 那一档「读取中」、
   * `failed` 那一档「读取失败」、
   * `!loaded` 那一档「正在读取…」、
   * 最后一档「还没有版本」（复盘摘要那张卡是「还没有复盘」）。
   *
   * **先例要分清是哪一张卡**：`src/pages/Publish.vue` 的**发布记录**那张卡
   * 是这个顺序；**同一个文件里的评论那张卡**是 `!loaded` 排第一。
   * （那两张卡**只借顺序、文案不是这几句**：
   * 发布记录那张卡是「正在读取发布记录…」/「还没有发布记录」，
   * 评论那张卡是「正在读取…」/「还没有评论」。）
   *
   * **真正吃紧的是 `loading` 排在 `failed` 前面**：
   * 重读在飞的时候上一轮的 `failed` 可能还是真的，
   * 界面这时应该说「读取中」——说「失败」是**过期**的结论。
   *
   * **`!loaded` 排在 `loading` 前面也不会说错话**：
   * 界面发起读之后、`loaded` 还为假的时候确实有读在飞
   * （请求回来才置真），那一档说「正在读取…」是真话；
   * `loaded` 已经为真时那一档直接跳过，
   * 那时两种排法显示的一样。
   *
   * **「还没有版本」是第四档**（轮到它时 `loaded` 已经为真）。
   *
   * **设置页那两张卡的状态行在四档前面还多一档**：
   * 「还没有选中人设」。
   *
   * **那一档是页面才知道的事**：有没有选中人设，store 不知道
   * （人设的选中状态住在 `stores/ip.ts` 里），所以它自己判不了。
   *
   * **为什么必须有那一档**：没有选中人设 ⇒ **一个读都发不出去**
   * （设置页在读之前先看有没有选中人设，没有就不读）
   * ⇒ `loaded` 永远是假
   * ⇒ 第三档的「正在读取…」会**一直**停在屏幕上，
   * 而**什么也没在读**——那句话此时是假的。
   *
   * **四档本身一个字都没改**（顺序与文案都一样），
   * 只是前面多了这一档。
   *
   * **设置页那两张卡的 `!loaded` 档也必须是「正在读取…」——
   * 换成「还没有版本」，`createVersion` 那里的结论当场翻案。
   *
   * （**新建版本把那次读作废时会破例**，见 `createVersion` 那一支。）
   */
  const loaded = ref(false)
  /**
   * **界面上正在看的人设 id。**
   *
   * **版本是每个人设各自的空间**：把甲的版本带到乙上，
   * 界面上就是「乙的名下摆着甲的版本」。
   */
  const viewedIpId = ref<number | null>(null)

  /**
   * **在途请求的序号**。
   *
   * 用途与 `src/stores/material.ts` 的 `materialsSeq` 一样：
   * 只有最后一次请求能写列表、才能收掉 `loading`。
   */
  let versionsSeq = 0

  /**
   * 当前生效的版本。
   *
   * **从列表里找出来的，不是另查一次**：
   * 列表是按 id 升序的，同一个人设下**最多只有一个** `isActive` 为真
   * （后端 `activate` 在事务里保证），所以从列表里找就够。
   */
  const activeVersion = computed<PromptVersion | null>(
    () => versions.value.find((v) => v.isActive) ?? null,
  )

  /**
   * 读这个人设下的所有版本。
   *
   * **返回这个人设的生效版本**（读失败、或被别的请求顶掉时给 `null`）：
   * 返回值的口径是「**我这次要的**」，与共享状态无关——
   * `await` 之后、页面去读 store 上的字段之前，
   * 另一个页面的请求可能刚好落地，那时 store 上的 `activeVersion` 已经是别人的了。
   */
  async function loadVersions(ipId: number): Promise<PromptVersion | null> {
    // **换人设就换版本空间**：版本是每个人设各自的，
    // 把甲的版本带到乙上，界面上就是「乙的名下摆着甲的版本」。
    if (viewedIpId.value !== ipId) {
      viewedIpId.value = ipId
      // **换人设立刻清空列表**：清空要**趁在请求之前**——
      // 请求失败时列表不会更新，旧行会一直赖着，那正是本条要防的错位。
      versions.value = []
      // **`failed` 也一起复位**：上一个人设读失败留下的标记，
      // 不能挂到新人设的界面上——那等于在说「乙读失败了」，
      // 而乙**还没读**。（新请求失败时会自己把它置真。）
      failed.value = false
      // **`loaded` 不复位**（跟 `src/stores/publish.ts` 的 `load` 一样**不复位**）：
      // 紧接着就有一次读在飞，那次读会把它置真。
      // 复位它**也不多给信息**——读还在飞的时候，`loading` 那一档已经在说了。
      //
      // **正因为不复位，`loaded` 是「store 级」的**：
      // 它回答的是「这个 store 问过没有」，不是「这个人设问过没有」。
      //
      // **换人设之后那一次读还在飞**（`loading` 为真），
      // 界面显示的是 `loading` 那一档的文案（**读取中**），
      // **够不着 `!loaded` 那一档**；
      // 「还没有版本」是**第四档**（轮到它时 `loaded` 已经为真），
      // 所以那个窗口**也够不着它**。
      // **如果**界面先判 `loading`（现在的顺序）——
      // **要是有 view 先判 `!loaded`**：
      // `loaded` 还为假时（**还没有任何一次读回来过**）显示的是
      // `!loaded` 那一档自己的文案（「正在读取…」）；
      // **`loaded` 一旦为真就再也不复位**：
      // **只要有任何一次读回来过，它就是为真的**
      // （**哪怕那次读被顶掉了**——`loaded.value = true` 写在 `seq` 检查**之前**），
      // 那一档**直接跳过**，显示的是 `loading` 那一档的「读取中」。
      // **两种排法都不会显示「还没有版本」**。
      // （`src/pages/Publish.vue` 的**评论**那张卡**现在就是** `!loaded` 排第一。）
      // （**新建版本把那次读作废时会破例**，见 `createVersion` 那一支。）
    }
    const seq = ++versionsSeq
    loading.value = true
    try {
      const list = await withToast(listPromptVersions(ipId), '读取提示词版本')
      // **问过了**（成功、失败、被顶掉都算）：
      // 界面据此说「正在读取…」还是「还没有版本」。
      //
      // **为什么「被顶掉」也算**：这一条说的是「**问过了**」，
      // 不是「拿到答案了」——顶掉的那次读**确实问过了**，
      // 只是答案被丢弃了。
      //
      // **这一条的置真时机**与 `src/stores/publish.ts` 的 `loaded` 不同
      // （那边是在 `seq` 检查**之后**才置的，被顶掉就不置）：
      // **不是笔误**，是两边回答的问题不同——
      // 本条回答「**问过没有**」，`seq` 检查回答「**这个答案还有效吗**」。
      loaded.value = true
      // **被顶掉了**：别人发起了更新的请求，我的响应作废——
      // 这时返回 `null`，**不要**把 store 上（此刻是别人的）数据当成自己的。
      if (seq !== versionsSeq) return null
      if (!list) {
        failed.value = true
        return null
      }
      versions.value = list
      failed.value = false
      return activeVersion.value
    } finally {
      // 只有最后一次请求结束时才把 loading 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === versionsSeq) loading.value = false
    }
  }

  /**
   * 新建一个版本。**不自动启用**——
   * 启用是另一件事（`activate`），由人决定。
   *
   * **返回 `true` 只说明「后端建成了」**——
   * **不保证**它出现在当前列表里：列表是**正在看的那个人设**的空间，
   * 给别的人设建版本时不会塞进来（塞进来就是串了）。
   */
  async function createVersion(ipId: number, body: string, spec: string | null): Promise<boolean> {
    const created = await withToast(createPromptVersion(ipId, body, spec), '新建提示词版本')
    if (!created) return false
    // **塞回列表前先核对归属**：列表是**正在看的那个人设**的空间，
    // 把别人空间的版本塞进来，界面上就串了。
    // （`viewedIpId` 为 null = 还没读过任何人设的版本，
    // 这时以**这次请求的 ipId** 为准。）
    if (viewedIpId.value === null) viewedIpId.value = ipId
    if (viewedIpId.value !== ipId || created.ipId !== ipId) return true
    // **把新建的塞回列表**：省掉一次读请求，
    // 用户新建完就能在列表里看到它。
    versions.value = [...versions.value, created]
    // **作废在途的读请求**：那个请求是在**这个版本还不存在**的时候发出去的，
    // 它的响应会把整份列表覆盖掉，刚新建的版本就凭空消失了。
    //
    // **代价**：被作废的那次读**带回来的其它行也一起丢了**——
    // 本地列表会变成「旧列表 + 新建这一条」，
    // 要等下一次读才补得齐（界面上就是**少了几行旧版本**）。
    // **全程没有任何报错**：界面看上去一切正常，只是少了几行。
    //
    // **窗口很窄**：新建版本要先打字，那次首次读通常早完了，
    // 所以这条代价在正常使用下几乎遇不到——
    // 但它**确实存在**（读很慢、用户手快的时候）。
    versionsSeq += 1
    // 被作废的那个请求回来时也不会收 `loading`（它的序号已经落后），
    // 所以这里自己收掉。
    loading.value = false
    // **收掉 `loading` 的这一刻有一个窗口**——
    // **只在「这次读还没回来过」时才有**：
    // `loaded` 还没置真（被作废的那次读要等它自己回来才置），
    // `loading` 已经是 `false`——
    // **`loading` 不再挡着四档顺序**了（`failed` 为真时会先停在 `failed` 那一档）。
    // 落到 `!loaded` 那一档时，**那一档说的是「正在读取…」**
    // （`loading` 那一档是「读取中」，**别混**），
    // 而**确实还有一个读在飞**（被作废的那次），所以不算说错话——
    // 只是那句话不完整：**那个读的结果会被丢弃**，
    // 列表要等下一次读才补齐（上面已经写了这份代价）。
    //
    // **另一种情况（之前已有读回来过）**：
    // `loaded` 早就是真，`!loaded` 那一档就够不着——
    // `failed` 为假时轮到的是**最后一档**，
    // 而刚新建的那一条**已经塞进当前列表**（走到这里说明归属校验过了），
    // ⇒ 设置页那张**提示词版本**卡**标题栏那四个档位一个都不显示**。
    return true
  }

  /**
   * 启用一个版本（同一个人设下，原来生效的那个自动失效）。
   *
   * **这就是「回滚」**：启用一个旧版本，下一批文章立刻回到那个写法。
   */
  async function activate(id: number): Promise<boolean> {
    const activated = await withToast(activatePrompt(id), '启用提示词版本')
    if (!activated) return false
    // **归属校验**：列表是「正在看的那个人设」的空间。
    // 激活了别人人设的版本，却把**当前列表的每一行**都置失效——
    // 界面显示「暂无生效版本」，而库里其实有生效版本。
    //
    // **列表还没归属任何人时**（还没读过任何人设的版本，
    // 界面直接点了「启用」）：就以**这次激活的版本**为准——
    // 那一次激活既然成功了，列表就该落到那个人设名下。
    if (viewedIpId.value === null) viewedIpId.value = activated.ipId
    // **返回 `true` 是对的**：后端**确实**激活了，只是那不属于当前列表。
    if (activated.ipId !== viewedIpId.value) return true
    // **列表里没有那一行就把它补进去**：列表可能还没加载，
    // 只 `map` 的话本地会变成「一个生效的都没有」，
    // 界面显示「暂无生效版本」——**而后端确实有一个生效版本**。
    const known = versions.value.some((v) => v.id === activated.id)
    const rows = known ? versions.value : [...versions.value, activated]
    // **就地改那一行的 `isActive`**：后端已经把旧的那一个置失效了，
    // 但前端手里的旧行还写着「生效」——不改它的话，
    // 界面会同时显示两个「生效中」。
    versions.value = rows.map((v) => ({
      ...v,
      isActive: v.id === activated.id,
    }))
    return true
  }

  return {
    versions, failed, loading, loaded, viewedIpId, activeVersion,
    loadVersions, createVersion, activate,
  }
})
```

- [ ] **Step 2：写 `src/stores/feedback.ts`**

创建 `src/stores/feedback.ts`：

```ts
import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { buildDigest, listDigests } from '../api/feedback'
import { withToast } from '../api/client'
import type { FeedbackDigest } from '../types/models'

export const useFeedbackStore = defineStore('feedback', () => {
  /** 复盘摘要列表（**按周期倒序**：最近的在前）。 */
  const digests = ref<FeedbackDigest[]>([])
  /** 「读失败」与「还没有复盘」要分开。 */
  const failed = ref(false)
  /** 正在读。 */
  const loading = ref(false)
  /**
   * **已经问过了**（成功、失败、被别的请求顶掉都算）。
   *
   * **用来区分「还没读」与「读了是空的」**：
   * 界面在第一次请求回来之前说「还没有复盘」，
   * 那是在断言「从来没有过复盘」。
   *
   * **它是「store 级」的**：回答的是「**这个 store 问过没有**」，
   * 不是「当前这个人设问过没有」——一旦置真就**再也不复位**，
   * 换人设也不复位（见下面「换人设」那一支）。
   *
   * （先例：`src/stores/publish.ts` 的 `loaded`、
   *   `src/stores/comment.ts` 的 `loaded`。
   *   两个先例都在 `seq` 检查**之后**才置真；
   *   复位口径不一样：`publish.ts` **不复位**（只有 `clear()` 才复位），
   *   `comment.ts` **换记录时复位**（`close()` 时也复位）。
   *   这里跟的是 `publish.ts`：**不复位**。）
   *
   * **界面那套四档顺序**是 `loading` → `failed` → `!loaded` → 空。
   * **设置页那两张卡（复盘摘要、提示词版本）就是这个顺序**，
   * **文案是**：`loading` 那一档「读取中」、
   * `failed` 那一档「读取失败」、
   * `!loaded` 那一档「正在读取…」、
   * 最后一档「还没有复盘」（提示词版本那张卡是「还没有版本」）。
   *
   * **先例要分清是哪一张卡**：`src/pages/Publish.vue` 的**发布记录**那张卡
   * 是这个顺序；**同一个文件里的评论那张卡**是 `!loaded` 排第一。
   * （那两张卡**只借顺序、文案不是这几句**：
   * 发布记录那张卡是「正在读取发布记录…」/「还没有发布记录」，
   * 评论那张卡是「正在读取…」/「还没有评论」。）
   *
   * **真正吃紧的是 `loading` 排在 `failed` 前面**：
   * 重读在飞的时候上一轮的 `failed` 可能还是真的，
   * 界面这时应该说「读取中」——说「失败」是**过期**的结论。
   *
   * **`!loaded` 排在 `loading` 前面也不会说错话**：
   * 界面发起读之后、`loaded` 还为假的时候确实有读在飞
   * （请求回来才置真），那一档说「正在读取…」是真话；
   * `loaded` 已经为真时那一档直接跳过，
   * 那时两种排法显示的一样。
   *
   * **「还没有复盘」是第四档**（轮到它时 `loaded` 已经为真）。
   *
   * **设置页那两张卡的状态行在四档前面还多一档**：
   * 「还没有选中人设」。
   *
   * **那一档是页面才知道的事**：有没有选中人设，store 不知道
   * （人设的选中状态住在 `stores/ip.ts` 里），所以它自己判不了。
   *
   * **为什么必须有那一档**：没有选中人设 ⇒ **一个读都发不出去**
   * （设置页在读之前先看有没有选中人设，没有就不读）
   * ⇒ `loaded` 永远是假
   * ⇒ 第三档的「正在读取…」会**一直**停在屏幕上，
   * 而**什么也没在读**——那句话此时是假的。
   *
   * **四档本身一个字都没改**（顺序与文案都一样），
   * 只是前面多了这一档。
   *
   * **设置页那两张卡的 `!loaded` 档也必须是「正在读取…」——
   * 换成「还没有复盘」/「还没有版本」，
   * 下面「换人设」那一支的结论当场翻案。
   *
   * （**这个 store 里没有破例**：只有读自己的 `finally` 会收 `loading`，
   *   不会有人在读还在飞的时候提前收掉它。）
   */
  const loaded = ref(false)
  /** 正在跑一次复盘。 */
  const building = ref(false)
  /**
   * **界面上正在看的人设 id。**
   *
   * **复盘是每个人设各自的空间**：把甲的复盘带到乙上，
   * 界面上就是「乙的名下摆着甲的复盘」。
   */
  const viewedIpId = ref<number | null>(null)

  /**
   * **在途请求的序号**。
   *
   * 用途与 `src/stores/material.ts` 的 `materialsSeq` 一样：
   * 只有最后一次请求能写列表、才能收掉 `loading`。
   */
  let digestsSeq = 0

  /**
   * 最近一条复盘。
   *
   * **列表是按周期倒序的**，第一条就是最近的那个周期。
   */
  const latest = computed<FeedbackDigest | null>(() => digests.value[0] ?? null)

  /**
   * 最近一条复盘的**反馈指令**（给下一轮提示词用）。
   *
   * **`null` = 没有复盘**：那是「第一次生成」的正常状态，不是错误。
   */
  const latestDirectives = computed<string | null>(() => latest.value?.directives ?? null)

  /**
   * 读这个人设下的复盘摘要。
   *
   * **返回这个人设的反馈指令**（读失败、或被别的请求顶掉时给 `null`）：
   * 返回值的口径是「**我这次要的**」，与共享状态无关——
   * `await` 之后、页面去读 store 上的字段之前，
   * 另一个页面的请求可能刚好落地，那时 store 上的指令已经是别人的了。
   */
  async function load(ipId: number): Promise<string | null> {
    // **换人设就换复盘空间**：复盘是每个人设各自的，
    // 把甲的复盘带到乙上，界面上就是「乙的名下摆着甲的复盘」。
    if (viewedIpId.value !== ipId) {
      viewedIpId.value = ipId
      // **换人设立刻清空列表**：清空要**趁在请求之前**——
      // 请求失败时列表不会更新，旧行会一直赖着，那正是本条要防的错位。
      digests.value = []
      // **`failed` 也一起复位**：上一个人设读失败留下的标记，
      // 不能挂到新人设的界面上——那等于在说「乙读失败了」，
      // 而乙**还没读**。（新请求失败时会自己把它置真。）
      failed.value = false
      // **`loaded` 不复位**（跟 `src/stores/publish.ts` 的 `load` 一样**不复位**）：
      // 紧接着就有一次读在飞，那次读会把它置真。
      // 复位它**也不多给信息**——读还在飞的时候，`loading` 那一档已经在说了。
      //
      // **正因为不复位，`loaded` 是「store 级」的**：
      // 它回答的是「这个 store 问过没有」，不是「这个人设问过没有」。
      //
      // **换人设之后那一次读还在飞**（`loading` 为真），
      // 界面显示的是 `loading` 那一档的文案（**读取中**），
      // **够不着 `!loaded` 那一档**；
      // 「还没有复盘」是**第四档**（轮到它时 `loaded` 已经为真），
      // 所以那个窗口**也够不着它**。
      // **如果**界面先判 `loading`（现在的顺序）——
      // **要是有 view 先判 `!loaded`**：
      // `loaded` 还为假时（**还没有任何一次读回来过**）显示的是
      // `!loaded` 那一档自己的文案（「正在读取…」）；
      // **`loaded` 一旦为真就再也不复位**：
      // **只要有任何一次读回来过，它就是为真的**
      // （**哪怕那次读被顶掉了**——`loaded.value = true` 写在 `seq` 检查**之前**），
      // 那一档**直接跳过**，显示的是 `loading` 那一档的「读取中」。
      // **两种排法都不会显示「还没有复盘」**。
      // （`src/pages/Publish.vue` 的**评论**那张卡**现在就是** `!loaded` 排第一。）
      // （**这个 store 里没有破例**，见上面 `loaded` 的说明。）
    }
    const seq = ++digestsSeq
    loading.value = true
    try {
      const list = await withToast(listDigests(ipId), '读取复盘摘要')
      // **问过了**（成功、失败、被顶掉都算）：
      // 界面据此说「正在读取…」还是「还没有复盘」。
      //
      // **为什么「被顶掉」也算**：这一条说的是「**问过了**」，
      // 不是「拿到答案了」——顶掉的那次读**确实问过了**，
      // 只是答案被丢弃了。
      //
      // **这一条的置真时机**与 `src/stores/publish.ts` 的 `loaded` 不同
      // （那边是在 `seq` 检查**之后**才置的，被顶掉就不置）：
      // **不是笔误**，是两边回答的问题不同——
      // 本条回答「**问过没有**」，`seq` 检查回答「**这个答案还有效吗**」。
      loaded.value = true
      // **被顶掉了**：别人发起了更新的请求，我的响应作废——
      // 这时返回 `null`，**不要**把 store 上（此刻是别人的）数据当成自己的。
      if (seq !== digestsSeq) return null
      if (!list) {
        failed.value = true
        return null
      }
      digests.value = list
      failed.value = false
      return latestDirectives.value
    } finally {
      // 只有最后一次请求结束时才把 loading 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === digestsSeq) loading.value = false
    }
  }

  /**
   * 跑一次复盘。
   *
   * **跑完要重新读列表**：同一个周期重跑是**覆盖**，
   * 库里还是那一行，但内容换了——不重读的话界面显示的还是旧结论。
   */
  async function build(ipId: number, period: string | null): Promise<boolean> {
    building.value = true
    try {
      const created = await withToast(buildDigest(ipId, period), '生成复盘摘要')
      if (!created) return false
      // **重读也归在 `building` 里**：重读期间按钮要一直转圈、一直禁用——
      // 不然用户能再点一次，而复盘**每次都要过一次日额度闸门**，
      // 多点一次就是多烧一次额度。
      await load(ipId)
      return true
    } finally {
      building.value = false
    }
  }

  return {
    digests, failed, loading, loaded, building, viewedIpId, latest, latestDirectives,
    load, build,
  }
})
```

- [ ] **Step 3：改 `src/stores/ip.ts`**

**(a) 顶部 import 加一行**：

```ts
import type { IpProfile, PromptPreview, PromptVersion } from '../types/models'
```

（把原来那行 `import type { IpProfile, PromptPreview } from '../types/models'` 改掉。）

**(b) 加两个内部 ref、两个只读出口与一个 setter**：

在 `const preview = ref<PromptPreview | null>(null)` 后面加：

```ts
  /** 页面递过来的生效版本（内部）。 */
  const contextVersion = ref<PromptVersion | null>(null)
  /** 页面递过来的反馈指令（内部）。 */
  const contextDirectives = ref<string | null>(null)
  /**
   * 当前生效的提示词版本。
   *
   * **由页面塞进来**，不由这个 store 去查——
   * 版本状态归 `stores/prompt.ts` 管，`ip.ts` 只保存**快照**：
   * 页面把两个 store 都拿到手、再调 `setPromptContext` 递过来。
   *
   * **为什么不直接 import `stores/prompt.ts`**：版本属于**某一个人设**，
   * 而人设页正在编辑的**草稿**未必是「当前选中的人设」——
   * `stores/ip.ts` 的 `view()` 只改 `currentId`、不动草稿，两者会分叉。
   * 直接 import 会取到 prompt store 里**另一个人设**的版本。
   * 页面递过来，才能保证版本与**正在编辑的那份草稿**是同一个人的。
   *
   * （真要互调，就在 **action 里**调 `usePromptStore()`；
   * **别在 setup 体里读它的 state**——Pinia 是**先注册 store、后跑 setup**，
   * 那一刻对方的 state 还没挂上，读到的是 `undefined`，而且不报错。）
   *
   * **只读**：改它只能走 `setPromptContext()`——所以对外只给读，不给写。
   */
  const activeVersion = computed(() => contextVersion.value)
  /**
   * 最近一条复盘的反馈指令。
   *
   * 同上：由页面塞进来。
   */
  const latestDirectives = computed(() => contextDirectives.value)
```

在 `fieldValue` 之前加：

```ts
  /**
   * 把「生效版本」与「反馈指令」递给这个 store。
   *
   * **预览要用它们**：提示词的四段里有两段是它们给的——
   * `[约束]` 段用版本的字数区间与结构，`[历史]` 段用版本的指令与复盘的指令。
   * 不递给它，预览里就永远看不到版本与反馈的效果。
   *
   * **调用方要自己重排一次预览**（`schedulePreview()`）——
   * 这里只存值，不排预览。
   */
  function setPromptContext(version: PromptVersion | null, directives: string | null): void {
    contextVersion.value = version
    contextDirectives.value = directives
  }
```

**(c) 改 `refreshPreview`**：

把

```ts
  /** 立即刷新预览。 */
  async function refreshPreview(): Promise<void> {
    const p = await withToast(previewPrompt(draft.value), '生成提示词预览')
    if (p) preview.value = p
  }
```

改成

```ts
  /**
   * 立即刷新预览。
   *
   * **带上生效版本与反馈指令**：不带上，预览里就看不到它们的效果——
   * 用户改了版本，界面上的四段提示词却一点没变。
   */
  async function refreshPreview(): Promise<void> {
    const p = await withToast(
      previewPrompt(draft.value, latestDirectives.value, activeVersion.value),
      '生成提示词预览',
    )
    if (p) preview.value = p
  }
```

**(d) `return` 里加上两个 ref 与 setter**：

把

```ts
  return {
    ips, draft, currentId, preview, isDraftingNew, failed,
    loadIps, select, view, ensureSelected, createNew, save,
    schedulePreview, refreshPreview, cancelPreview,
    fieldValue, setField,
  }
```

改成

```ts
  return {
    ips, draft, currentId, preview, isDraftingNew, failed,
    activeVersion, latestDirectives,
    loadIps, select, view, ensureSelected, createNew, save,
    schedulePreview, refreshPreview, cancelPreview,
    fieldValue, setField, setPromptContext,
  }
```

- [ ] **Step 4：写 `src/stores/__tests__/prompt.test.ts`**

创建 `src/stores/__tests__/prompt.test.ts`：

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { setActivePinia, createPinia } from 'pinia'

const { listMock, createMock, activateMock } = vi.hoisted(() => ({
  listMock: vi.fn(),
  createMock: vi.fn(),
  activateMock: vi.fn(),
}))

vi.mock('../../api/prompt', () => ({
  listPromptVersions: listMock,
  createPromptVersion: createMock,
  activatePrompt: activateMock,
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
}))

import { usePromptStore } from '../prompt'

/**
 * 造一个版本。
 *
 * **`ipId` 是参数**：版本属于某一个人设，把 `ipId` 硬编码成 1，
 * 那些「归属校验」的代码在测试里就成了死代码——删掉也不会有任何用例变红。
 */
function version(id: number, active: boolean, ipId = 1) {
  return {
    id,
    ipId,
    version: `v${id}`,
    body: `第 ${id} 版`,
    spec: null,
    isActive: active,
    createdAt: null,
  }
}

describe('prompt store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    listMock.mockReset()
    createMock.mockReset()
    activateMock.mockReset()
  })

  it('读版本成功后 failed 是 false', async () => {
    listMock.mockResolvedValue([version(1, true), version(2, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.failed).toBe(false)
    expect(store.versions).toHaveLength(2)
  })

  it('读版本失败时 failed 是 true', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.failed, '「不知道」不等于「没有」').toBe(true)
    expect(store.versions).toEqual([])
  })

  it('生效版本是从列表里找出来的那个', async () => {
    listMock.mockResolvedValue([version(1, false), version(2, true), version(3, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.activeVersion?.id).toBe(2)
  })

  it('没有生效版本时是 null', async () => {
    listMock.mockResolvedValue([version(1, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.activeVersion).toBeNull()
  })

  it('新建版本后列表里就有它了', async () => {
    listMock.mockResolvedValue([])
    const created = version(1, false)
    createMock.mockResolvedValue(created)
    const store = usePromptStore()
    const ok = await store.createVersion(1, '开头直接给结论', null)
    expect(ok).toBe(true)
    expect(store.versions).toHaveLength(1)
    // **追加进去的「就是」新建的那一条**：只断言长度的话，
    // 追加错对象（别的 id、别的正文）都抓不住。
    expect(store.versions[0], '追加进去的就是新建的那一条').toEqual(created)
    expect(store.activeVersion, '新建的版本不自动生效').toBeNull()
  })

  it('新建失败时返回 false', async () => {
    createMock.mockRejectedValue(new Error('boom'))
    const store = usePromptStore()
    const ok = await store.createVersion(1, '', null)
    expect(ok).toBe(false)
  })

  /**
   * **启用一个版本后，列表里只有它是「生效」的。**
   *
   * 后端在事务里把旧的那个置失效了，但**前端手里的旧行还写着「生效」**——
   * 不就地改的话，界面会同时显示两个「生效中」，
   * 而用户看到两个生效版本时，根本不知道该信哪个。
   */
  it('启用一个版本后只有它是生效的', async () => {
    listMock.mockResolvedValue([version(1, true), version(2, false)])
    activateMock.mockResolvedValue({ ...version(2, true) })
    const store = usePromptStore()
    await store.loadVersions(1)
    await store.activate(2)
    expect(store.activeVersion?.id).toBe(2)
    expect(store.versions.filter((v) => v.isActive)).toHaveLength(1)
  })

  /**
   * **换人设立刻清空版本列表。**
   *
   * 版本是每个人设各自的空间：甲的版本赖在乙的列表里，
   * 界面上就是「乙的名下摆着甲的版本」。
   * 清空必须**趁在请求之前**——请求失败时列表不会更新，
   * 旧行会一直赖着。
   */
  it('换人设立刻清空版本列表', async () => {
    listMock.mockResolvedValue([version(1, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.versions).toHaveLength(1)

    // **第二个请求还没回来**，列表就已经空了。
    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const p = store.loadVersions(2)
    expect(store.versions, '换人设后旧版本的行不该还赖着').toEqual([])

    release([version(2, false, 2)])
    await p
    expect(store.versions).toHaveLength(1)
  })

  /**
   * **慢的旧请求回来不覆盖新请求的结果。**
   *
   * 连点两个人设时两个请求都在飞，先发的可能后到。
   * 不看序号的话，界面上的版本列表会是**上一次那个人设的**。
   */
  it('慢的旧请求回来不覆盖新请求的结果', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
    const store = usePromptStore()
    const p1 = store.loadVersions(1)

    listMock.mockResolvedValue([version(2, false, 2)])
    await store.loadVersions(2)
    expect(store.versions[0].id).toBe(2)

    // 旧请求这时才回来。
    releaseFirst([version(1, false)])
    const r1 = await p1
    expect(store.versions[0].id, '旧请求的结果不该覆盖新的').toBe(2)
    // **被顶掉的请求返回 null**：不要把 store 上（此刻是别人的）数据当成自己的。
    expect(r1, '被顶掉的请求不该返回别人的数据').toBeNull()
  })

  /**
   * **旧请求先回来时，转圈不能停。**
   *
   * 这条防的是**另一个顺序**：旧请求先回来、新的还在飞。
   * 那时若把 `loading` 收掉，界面上的转圈就消失了，
   * 而请求其实还在跑——用户以为读完了，列表却是空的。
   */
  it('旧请求先回来时 loading 仍是 true', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    let releaseSecond: (v: unknown) => void = () => {}
    listMock
      .mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
      .mockImplementationOnce(() => new Promise((r) => { releaseSecond = r }))
    const store = usePromptStore()
    const p1 = store.loadVersions(1)
    const p2 = store.loadVersions(2)

    // **第一个请求先回来**：第二个还在飞，转圈不能停。
    releaseFirst([version(1, false)])
    await p1
    expect(store.loading, '还有一个请求在飞就不该停转圈').toBe(true)

    releaseSecond([version(2, false, 2)])
    await p2
    expect(store.loading, '都回来了才停转圈').toBe(false)
  })

  /**
   * **读失败时列表保持原样。**
   *
   * 读失败时把列表清掉，用户会以为「版本都没了」，
   * 而真相只是这一次刷新失败（与 `src/stores/task.ts` 同一做法）。
   */
  it('读版本失败时列表保持原样', async () => {
    // **列表里带一个生效版本**：读失败时若把「生效版本」当返回值吐出来，
    // 页面就会拿一个**旧人设的**版本去生成文章。
    listMock.mockResolvedValue([version(1, true)])
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.versions).toHaveLength(1)

    listMock.mockRejectedValue(new Error('boom'))
    const r = await store.loadVersions(1)
    expect(store.failed).toBe(true)
    expect(store.versions, '读失败不该把旧列表清掉').toHaveLength(1)
    expect(r, '读失败时返回 null').toBeNull()
  })

  /**
   * **读失败之后再读成功要清掉 failed。**
   *
   * 上一次失败不代表现在还失败——否则界面会一直停在「读取失败」上。
   */
  it('读失败之后再读成功要清掉 failed', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.failed).toBe(true)

    listMock.mockResolvedValue([version(1, false)])
    await store.loadVersions(1)
    expect(store.failed).toBe(false)
    expect(store.versions).toHaveLength(1)
  })

  /**
   * **换人设时 `failed` 要复位。**
   *
   * 上一个人设读失败留下的标记，不能挂到新人设的界面上——
   * 那等于在说「乙读失败了」，而乙**还没读**。
   */
  it('换人设时 failed 复位', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.failed).toBe(true)

    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const p = store.loadVersions(2)
    // **新请求还没回来**：这时就不该再挂着上一个人设的失败。
    expect(store.failed, '换人设后不该还挂着上一个人设的失败').toBe(false)

    release([version(2, false, 2)])
    await p
    expect(store.failed).toBe(false)
  })

  it('读版本时 loading 是 true，读完是 false', async () => {
    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const store = usePromptStore()
    const p = store.loadVersions(1)
    expect(store.loading, '读的时候要转圈').toBe(true)
    release([version(1, false)])
    await p
    expect(store.loading, '读完就不该再转圈').toBe(false)
  })

  /**
   * **读之前不能说「还没有版本」。**
   *
   * 第一次请求回来之前，界面只**知道「还没读」**——
   * 说「还没有版本」是在断言「从来没有过版本」。
   * （先例：`src/stores/publish.ts` 与 `src/stores/comment.ts` 的 `loaded`。）
   */
  it('读之前 loaded 是 false', () => {
    const store = usePromptStore()
    expect(store.loaded, '还没读就不能说「读过了」').toBe(false)
  })

  it('读成功之后 loaded 是 true', async () => {
    listMock.mockResolvedValue([version(1, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.loaded, '问过了就该说「读过了」').toBe(true)
  })

  /**
   * **读失败之后也算问过了。**
   *
   * 问过了，只是没拿到答案——那是 `failed` 负责说的话，
   * 不是「还没有版本」。
   */
  it('读失败之后 loaded 也是 true', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.failed).toBe(true)
    expect(store.loaded, '问过了就是问过了，哪怕没拿到答案').toBe(true)
  })

  /**
   * **被别的请求顶掉之后也算问过了。**
   *
   * 被顶掉的那次读**确实问过了**，只是答案被丢弃了——
   * 「问过了」与「拿到答案了」是两件事。
   */
  it('被别的请求顶掉之后 loaded 也是 true', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    let releaseSecond: (v: unknown) => void = () => {}
    listMock
      .mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
      .mockImplementationOnce(() => new Promise((r) => { releaseSecond = r }))
    const store = usePromptStore()
    const p1 = store.loadVersions(1)
    // 第二个请求把第一个顶掉了。
    const p2 = store.loadVersions(2)

    // **被顶掉的那个先回来**：它的答案被丢弃了，但**问过了**。
    releaseFirst([version(1, false)])
    await p1
    expect(store.loaded, '被顶掉的那次读也是问过了').toBe(true)

    releaseSecond([version(2, false, 2)])
    await p2
    expect(store.loaded).toBe(true)
  })

  it('新建失败时列表不变', async () => {
    listMock.mockResolvedValue([version(1, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    createMock.mockRejectedValue(new Error('boom'))
    const ok = await store.createVersion(1, '开头直接给结论', null)
    expect(ok).toBe(false)
    expect(store.versions, '新建失败不该动列表').toHaveLength(1)
  })

  /**
   * **列表属于甲时，给乙建版本不进列表。**
   *
   * 列表是**正在看的那个人设**的空间：把乙的版本塞进甲的列表，
   * 界面上就是「甲的名下摆着乙的版本」。
   * 但**后端确实建成了**，所以返回的仍然是 `true`。
   */
  it('列表属于甲时给乙建版本不进列表', async () => {
    listMock.mockResolvedValue([version(1, false, 1)])
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.viewedIpId).toBe(1)

    createMock.mockResolvedValue(version(2, false, 2))
    const ok = await store.createVersion(2, '开头直接给结论', null)
    expect(ok, '后端确实建成了').toBe(true)
    expect(store.versions, '别人空间的版本不该塞进来').toHaveLength(1)
    expect(store.versions[0].id).toBe(1)
  })

  /**
   * **新建版本要作废在途的读请求。**
   *
   * 那个读请求是在**这个版本还不存在**的时候发出去的，
   * 它的响应会把整份列表覆盖掉，刚新建的版本就凭空消失了。
   */
  it('新建版本作废在途的读请求', async () => {
    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const store = usePromptStore()
    const p = store.loadVersions(1)

    createMock.mockResolvedValue(version(1, false, 1))
    const ok = await store.createVersion(1, '开头直接给结论', null)
    expect(ok).toBe(true)
    expect(store.versions).toHaveLength(1)
    // **新建完就不该再转圈**：被作废的读不会收 `loading`（序号已落后），
    // 只有 `createVersion` 自己收。
    expect(store.loading, '新建完就不该再转圈').toBe(false)

    // 读请求这时才回来（它发出去的时候，这个版本还不存在）。
    release([])
    await p
    expect(store.versions, '新建的版本不该被在途的读请求覆盖掉').toHaveLength(1)
    expect(store.loading, '被作废的读回来后也不该再转圈').toBe(false)
  })

  /**
   * **新建版本之后，转圈必须停。**
   *
   * `createVersion` 把在途读的序号作废之后，那些被作废的读的 `finally` 里
   * `if (seq === versionsSeq)` **不成立** → 它们**不会**收 `loading`。
   * **只有 `createVersion` 里那一行会收**——
   * 它是「转圈永远停不下来」的**唯一防线**，
   * 而它原先**一次都没被测过**（删掉它，别的用例照样全绿）。
   */
  it('新建版本后 loading 停转圈（哪怕还有被作废的读在飞）', async () => {
    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const store = usePromptStore()
    const p = store.loadVersions(1)
    expect(store.loading, '读还在飞就要转圈').toBe(true)

    createMock.mockResolvedValue(version(1, false, 1))
    await store.createVersion(1, '开头直接给结论', null)
    expect(store.loading, '新建完就不该再转圈').toBe(false)

    // **被作废的读这时才回来**：它的 `finally` 收不了 `loading`
    // （序号已经落后）——所以 `loading` 只能是 `createVersion` 收的那个值。
    release([])
    await p
    expect(store.loading, '被作废的读回来后也不该再转圈').toBe(false)
  })

  it('启用失败时生效状态不变', async () => {
    listMock.mockResolvedValue([version(1, true), version(2, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    activateMock.mockRejectedValue(new Error('boom'))
    const ok = await store.activate(2)
    expect(ok).toBe(false)
    expect(store.activeVersion?.id, '启用失败不该改生效状态').toBe(1)
    expect(store.versions.filter((v) => v.isActive)).toHaveLength(1)
  })

  /**
   * **列表里没有那一行时，启用它也能生效。**
   *
   * 列表可能还没加载、或那一行属于别人设：只 `map` 的话本地会变成
   * 「一个生效的都没有」，界面显示「暂无生效版本」——
   * **而后端确实有一个生效版本**。
   */
  it('列表里没有那一行时启用它也能生效', async () => {
    listMock.mockResolvedValue([version(1, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    activateMock.mockResolvedValue({ ...version(2, true) })
    const ok = await store.activate(2)
    expect(ok).toBe(true)
    expect(store.activeVersion?.id).toBe(2)
    expect(store.versions.filter((v) => v.isActive)).toHaveLength(1)
  })

  /**
   * **激活别人人设的版本，不该动当前列表。**
   *
   * 否则会把**当前列表的每一行**都置成失效——
   * 界面显示「暂无生效版本」，而库里其实有生效版本。
   */
  it('激活别人人设的版本不影响当前列表', async () => {
    listMock.mockResolvedValue([version(1, true, 1)])
    const store = usePromptStore()
    await store.loadVersions(1)

    activateMock.mockResolvedValue({ ...version(2, true, 2) })
    const ok = await store.activate(2)
    expect(ok, '后端确实激活了').toBe(true)
    expect(store.activeVersion?.id, '当前列表的生效状态不该被改').toBe(1)
  })

  /**
   * **loadVersions 返回「这个人设」的生效版本。**
   *
   * 返回值的口径是「我这次要的」，与共享状态无关——
   * `await` 之后、页面去读 store 上的字段之前，
   * 另一个页面的请求可能刚好落地，那时 store 上的 `activeVersion` 已经是别人的了。
   */
  it('loadVersions 返回这个人设的生效版本', async () => {
    listMock.mockResolvedValue([version(1, false), version(2, true)])
    const store = usePromptStore()
    const v = await store.loadVersions(1)
    expect(v?.id).toBe(2)
  })

  it('viewedIpId 记着这份列表属于谁', async () => {
    listMock.mockResolvedValue([version(1, false, 1)])
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.viewedIpId).toBe(1)
  })

  /**
   * **没先读就激活：列表归属落到那个版本的人设上。**
   *
   * 界面可以直接点「启用」——那时**还没读过任何人设的版本**，
   * 列表**还没有归属**。这一支（`viewedIpId` 为 `null` 时
   * 用这次激活的版本）是**活代码**：
   * 少了它，激活会「成功」却什么都不落到界面上。
   */
  it('没先读就 activate：列表归属落到那个版本的人设上', async () => {
    activateMock.mockResolvedValue({ ...version(2, true, 2) })
    const store = usePromptStore()
    const ok = await store.activate(2)
    expect(ok, '后端确实激活了').toBe(true)
    expect(store.viewedIpId, '列表该归属到刚激活的那个版本的人设上').toBe(2)
    expect(store.versions.map((v) => v.id), '那一行该进列表').toEqual([2])
    expect(store.activeVersion?.id, '而且它是生效的').toBe(2)
  })
})
```

- [ ] **Step 5：写 `src/stores/__tests__/feedback.test.ts`**

创建 `src/stores/__tests__/feedback.test.ts`：

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { setActivePinia, createPinia } from 'pinia'

const { listMock, buildMock } = vi.hoisted(() => ({
  listMock: vi.fn(),
  buildMock: vi.fn(),
}))

vi.mock('../../api/feedback', () => ({
  listDigests: listMock,
  buildDigest: buildMock,
}))

vi.mock('../../api/client', () => ({
  withToast: async (p: Promise<unknown>) => {
    try {
      return await p
    } catch {
      return null
    }
  },
}))

import { useFeedbackStore } from '../feedback'

/**
 * 造一条复盘摘要。
 *
 * **`ipId` 是参数**：复盘属于某一个人设，把 `ipId` 硬编码成 1，
 * 那些「归属」相关的代码在测试里就成了死代码。
 */
function digest(id: number, period: string, directives: string, ipId = 1) {
  return {
    id,
    ipId,
    period,
    summary: '整体还行',
    directives,
    topTopics: ['反例'],
    badTopics: [],
    createdAt: null,
  }
}

describe('feedback store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    listMock.mockReset()
    buildMock.mockReset()
  })

  it('读到的第一条就是最近那个周期', async () => {
    listMock.mockResolvedValue([
      digest(2, '2026-12-18~2026-12-24', '新指令'),
      digest(1, '2026-12-01~2026-12-07', '老指令'),
    ])
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.latest?.period).toBe('2026-12-18~2026-12-24')
    expect(store.latestDirectives).toBe('新指令')
  })

  it('没有复盘时反馈指令是 null', async () => {
    listMock.mockResolvedValue([])
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.latest).toBeNull()
    expect(store.latestDirectives, '没有复盘是正常状态，不是错误').toBeNull()
  })

  it('读失败时 failed 是 true', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.failed).toBe(true)
  })

  it('跑完复盘要重读列表', async () => {
    // **重读回来的就是新内容**：库里那一行被覆盖了。
    listMock.mockResolvedValueOnce([digest(1, '2026-12-18~2026-12-24', '新指令')])
    buildMock.mockResolvedValue(digest(1, '2026-12-18~2026-12-24', '新指令'))
    const store = useFeedbackStore()
    const ok = await store.build(1, null)
    expect(ok).toBe(true)
    // **重读**：同一个周期重跑是覆盖，库里还是那一行但内容换了。
    expect(listMock).toHaveBeenCalledTimes(1)
    // **重读用的是同一个人设**：读别人的人设就串了。
    expect(listMock).toHaveBeenCalledWith(1)
    // **重读之后 store 里的数据真的换掉了**。
    expect(store.digests).toHaveLength(1)
    expect(store.latestDirectives).toBe('新指令')
  })

  it('复盘失败时返回 false', async () => {
    buildMock.mockRejectedValue(new Error('boom'))
    const store = useFeedbackStore()
    const ok = await store.build(1, null)
    expect(ok).toBe(false)
  })

  /**
   * **换人设立刻清空复盘列表。**
   *
   * 复盘是每个人设各自的空间：甲的复盘赖在乙的列表里，
   * 界面上就是「乙的名下摆着甲的复盘」。
   * 清空必须**趁在请求之前**——请求失败时列表不会更新，旧行会一直赖着。
   */
  it('换人设立刻清空复盘列表', async () => {
    listMock.mockResolvedValue([digest(1, '2026-12-18~2026-12-24', '新指令')])
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.digests).toHaveLength(1)

    // **第二个请求还没回来**，列表就已经空了。
    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const p = store.load(2)
    expect(store.digests, '换人设后旧复盘的行不该还赖着').toEqual([])

    release([digest(2, '2026-12-18~2026-12-24', '别人的指令', 2)])
    await p
    expect(store.digests).toHaveLength(1)
  })

  /**
   * **慢的旧请求回来不覆盖新请求的结果。**
   *
   * 连点两个人设时两个请求都在飞，先发的可能后到。
   * 不看序号的话，界面上的复盘会是**上一次那个人设的**。
   */
  it('慢的旧请求回来不覆盖新请求的结果', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
    const store = useFeedbackStore()
    const p1 = store.load(1)

    listMock.mockResolvedValue([digest(2, '2026-12-18~2026-12-24', '新指令', 2)])
    await store.load(2)
    expect(store.latestDirectives).toBe('新指令')

    // 旧请求这时才回来。
    releaseFirst([digest(1, '2026-12-01~2026-12-07', '老指令')])
    const r1 = await p1
    expect(store.latestDirectives, '旧请求的结果不该覆盖新的').toBe('新指令')
    // **被顶掉的请求返回 null**：不要把 store 上（此刻是别人的）数据当成自己的。
    expect(r1, '被顶掉的请求不该返回别人的数据').toBeNull()
  })

  /**
   * **旧请求先回来时，转圈不能停。**
   *
   * 这条防的是**另一个顺序**：旧请求先回来、新的还在飞。
   * 那时若把 `loading` 收掉，界面上的转圈就消失了，
   * 而请求其实还在跑——用户以为读完了，列表却是空的。
   */
  it('旧请求先回来时 loading 仍是 true', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    let releaseSecond: (v: unknown) => void = () => {}
    listMock
      .mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
      .mockImplementationOnce(() => new Promise((r) => { releaseSecond = r }))
    const store = useFeedbackStore()
    const p1 = store.load(1)
    const p2 = store.load(2)

    // **第一个请求先回来**：第二个还在飞，转圈不能停。
    releaseFirst([digest(1, '2026-12-01~2026-12-07', '老指令')])
    await p1
    expect(store.loading, '还有一个请求在飞就不该停转圈').toBe(true)

    releaseSecond([digest(2, '2026-12-18~2026-12-24', '新指令', 2)])
    await p2
    expect(store.loading, '都回来了才停转圈').toBe(false)
  })

  it('读复盘时 loading 是 true，读完是 false', async () => {
    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const store = useFeedbackStore()
    const p = store.load(1)
    expect(store.loading, '读的时候要转圈').toBe(true)
    release([digest(1, '2026-12-18~2026-12-24', '新指令')])
    await p
    expect(store.loading, '读完就不该再转圈').toBe(false)
  })

  /**
   * **读之前不能说「还没有复盘」。**
   *
   * 第一次请求回来之前，界面只**知道「还没读」**——
   * 说「还没有复盘」是在断言「从来没有过复盘」。
   * （先例：`src/stores/publish.ts` 与 `src/stores/comment.ts` 的 `loaded`。）
   */
  it('读之前 loaded 是 false', () => {
    const store = useFeedbackStore()
    expect(store.loaded, '还没读就不能说「读过了」').toBe(false)
  })

  it('读成功之后 loaded 是 true', async () => {
    listMock.mockResolvedValue([digest(1, '2026-12-18~2026-12-24', '新指令')])
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.loaded, '问过了就该说「读过了」').toBe(true)
  })

  /**
   * **读失败之后也算问过了。**
   *
   * 问过了，只是没拿到答案——那是 `failed` 负责说的话，
   * 不是「还没有复盘」。
   */
  it('读失败之后 loaded 也是 true', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.failed).toBe(true)
    expect(store.loaded, '问过了就是问过了，哪怕没拿到答案').toBe(true)
  })

  /**
   * **被别的请求顶掉之后也算问过了。**
   *
   * 被顶掉的那次读**确实问过了**，只是答案被丢弃了——
   * 「问过了」与「拿到答案了」是两件事。
   */
  it('被别的请求顶掉之后 loaded 也是 true', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    let releaseSecond: (v: unknown) => void = () => {}
    listMock
      .mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
      .mockImplementationOnce(() => new Promise((r) => { releaseSecond = r }))
    const store = useFeedbackStore()
    const p1 = store.load(1)
    // 第二个请求把第一个顶掉了。
    const p2 = store.load(2)

    // **被顶掉的那个先回来**：它的答案被丢弃了，但**问过了**。
    releaseFirst([digest(1, '2026-12-18~2026-12-24', '老指令')])
    await p1
    expect(store.loaded, '被顶掉的那次读也是问过了').toBe(true)

    releaseSecond([digest(2, '2026-12-18~2026-12-24', '新指令', 2)])
    await p2
    expect(store.loaded).toBe(true)
  })

  it('跑复盘时 building 是 true，跑完是 false', async () => {
    let release: (v: unknown) => void = () => {}
    buildMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    listMock.mockResolvedValue([])
    const store = useFeedbackStore()
    const p = store.build(1, null)
    expect(store.building, '跑复盘的时候要转圈').toBe(true)
    release(digest(1, '2026-12-18~2026-12-24', '新指令'))
    await p
    expect(store.building, '跑完就不该再转圈').toBe(false)
  })

  /**
   * **重读期间 `building` 仍要是 true。**
   *
   * 设置页的模板：「生成复盘」那个按钮是
   * `:loading="feedbackStore.building"`——**转圈期间点不动**
   * （naive-ui 的 `loading` 自己就不派发点击），
   * 它**旁边那个周期输入框**才是 `:disabled="feedbackStore.building"`。
   * 重读期间按钮要一直转圈、一直点不动，
   * 不然用户能再点一次，而复盘**每次都要过一次日额度闸门**，
   * 多点一次就是多烧一次额度。
   */
  it('重读期间 building 仍是 true', async () => {
    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    buildMock.mockResolvedValue(digest(1, '2026-12-18~2026-12-24', '新指令'))
    const store = useFeedbackStore()
    const p = store.build(1, null)
    // 等到重读请求真的发出去了。
    await new Promise((r) => setTimeout(r, 0))
    expect(listMock, '重读请求该发出去了').toHaveBeenCalled()
    expect(store.building, '重读期间按钮要一直转圈、一直禁用').toBe(true)

    release([])
    await p
    expect(store.building, '全跑完才停转圈').toBe(false)
  })

  /**
   * **读失败之后再读成功要清掉 failed。**
   *
   * 上一次失败不代表现在还失败——否则界面会一直停在「读取失败」上。
   */
  it('读失败之后再读成功要清掉 failed', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.failed).toBe(true)

    listMock.mockResolvedValue([digest(1, '2026-12-18~2026-12-24', '新指令')])
    await store.load(1)
    expect(store.failed).toBe(false)
    expect(store.digests).toHaveLength(1)
  })

  /**
   * **换人设时 `failed` 要复位。**
   *
   * 上一个人设读失败留下的标记，不能挂到新人设的界面上——
   * 那等于在说「乙读失败了」，而乙**还没读**。
   */
  it('换人设时 failed 复位', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.failed).toBe(true)

    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const p = store.load(2)
    // **新请求还没回来**：这时就不该再挂着上一个人设的失败。
    expect(store.failed, '换人设后不该还挂着上一个人设的失败').toBe(false)

    release([digest(2, '2026-12-18~2026-12-24', '别人的指令', 2)])
    await p
    expect(store.failed).toBe(false)
  })

  /**
   * **load 返回「这个人设」的反馈指令。**
   *
   * 返回值的口径是「我这次要的」，与共享状态无关——
   * `await` 之后、页面去读 store 上的字段之前，
   * 另一个页面的请求可能刚好落地，那时 store 上的指令已经是别人的了。
   */
  it('load 返回这个人设的反馈指令', async () => {
    listMock.mockResolvedValue([digest(1, '2026-12-18~2026-12-24', '新指令')])
    const store = useFeedbackStore()
    const directives = await store.load(1)
    expect(directives).toBe('新指令')
  })

  it('viewedIpId 记着这份列表属于谁', async () => {
    listMock.mockResolvedValue([digest(1, '2026-12-18~2026-12-24', '新指令')])
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.viewedIpId).toBe(1)
  })
})
```

- [ ] **Step 6：改 `src/stores/__tests__/ip.test.ts`**

**(a)** 顶部 mock 那一段不用改（`../../api/ip` 整个被 mock 掉了，
`previewPrompt` 已经是 mock 函数，参数由断言决定）。

**(b)** 把

```ts
  it('预览用的是草稿当前状态', async () => {
    previewMock.mockResolvedValue({ system: 's', constraint: 'c', history: 'h', current: 'c2', full: 'f' })
    const store = useIpStore()
    store.draft.name = '老王'
    await store.refreshPreview()
    expect(previewMock).toHaveBeenCalledWith(expect.objectContaining({ name: '老王' }))
  })
```

改成

```ts
  it('预览用的是草稿当前状态', async () => {
    previewMock.mockResolvedValue({ system: 's', constraint: 'c', history: 'h', current: 'c2', full: 'f' })
    const store = useIpStore()
    store.draft.name = '老王'
    await store.refreshPreview()
    expect(previewMock).toHaveBeenCalledWith(
      expect.objectContaining({ name: '老王' }),
      null,
      null,
    )
  })
```

**(c)** 在同一个 `describe` 里加一条：

```ts
  /**
   * **预览要带上生效版本与反馈指令。**
   *
   * 不带的话，用户改了提示词版本，界面上的四段提示词却一点没变——
   * 「版本真的起作用」在界面上就无从验证。
   */
  it('预览带上生效版本与反馈指令', async () => {
    previewMock.mockResolvedValue({ system: 's', constraint: 'c', history: 'h', current: 'c2', full: 'f' })
    const store = useIpStore()
    const version = {
      id: 3,
      ipId: 1,
      version: 'v1',
      body: '开头直接给结论',
      spec: null,
      isActive: true,
      createdAt: null,
    }
    store.setPromptContext(version, '多用反例')
    await store.refreshPreview()
    expect(previewMock).toHaveBeenCalledWith(
      expect.anything(),
      '多用反例',
      version,
    )
  })
```

- [ ] **Step 7：跑前端测试**

```bash
cd /d/work-ai/0401-lumen-Person-IP && pnpm vitest run src/stores
```

期望：新增的 13 条用例（prompt 7 条 + feedback 5 条 + ip 1 条）全绿，
**既有的 ip 用例一条不许红**。

> **整改轮次后的实际数**：`src/stores` **9 文件 / 239 条**全绿
> （第一轮 213 → 第二轮 228 → 第三轮 239；prompt 7→16→22、feedback 5→11→15、
> ip 2→3）。全前端 **19 文件 / 305 条**。

- [ ] **Step 8：跑类型检查**

```bash
cd /d/work-ai/0401-lumen-Person-IP && pnpm exec vue-tsc --noEmit
```

期望：**退出码 0**。

- [ ] **Step 9：变异验证（一条用例一处，第一轮 13 处 + 整改 18 处 = 共 31 处）**

流程固定：把生产文件 `cp` 到 `src-tauri/.mut/`（**`cp`，不许 `cp -p`**）→ 改坏 → 跑 `pnpm exec vitest run src/stores` → 确认**指定的那条用例变红** → 用 `cp` 还原（**当前 mtime**）→ `cmp` 逐字节比对 → 重跑确认全绿。

**不许删断言让测试变绿**，**不许改测试**。

| # | 目标用例 | 变异 |
|---|---|---|
| 1 | `读版本成功后 failed 是 false` | `src/stores/prompt.ts` 里 `loadVersions` 成功分支的 `failed.value = false` → `failed.value = true` |
| 2 | `读版本失败时 failed 是 true` | `src/stores/prompt.ts` 里 `loadVersions` 失败分支的 `failed.value = true` → `failed.value = false` |
| 3 | `生效版本是从列表里找出来的那个` | `src/stores/prompt.ts` 里 `versions.value.find((v) => v.isActive)` → `versions.value.find((v) => !v.isActive)` |
| 4 | `没有生效版本时是 null` | `src/stores/prompt.ts` 里 `activeVersion` 的 `versions.value.find((v) => v.isActive) ?? null` → `versions.value[0] ?? null` |
| 5 | `新建版本后列表里就有它了` | `src/stores/prompt.ts` 里 `versions.value = [...versions.value, created]` → `versions.value = [...versions.value]` |
| 6 | `新建失败时返回 false` | `src/stores/prompt.ts` 里 `createVersion` 的 `if (!created) return false` → `if (!created) return true` |
| 7 | `启用一个版本后只有它是生效的` | `src/stores/prompt.ts` 里 `isActive: v.id === activated.id` → `isActive: v.isActive || v.id === activated.id` |
| 8 | `读到的第一条就是最近那个周期` | `src/stores/feedback.ts` 里 `latest` 的 `digests.value[0] ?? null` → `digests.value[digests.value.length - 1] ?? null` |
| 9 | `没有复盘时反馈指令是 null` | `src/stores/feedback.ts` 里 `latestDirectives` 的 `latest.value?.directives ?? null` → `latest.value?.directives ?? '空'` |
| 10 | `读失败时 failed 是 true` | `src/stores/feedback.ts` 里 `load` 失败分支的 `failed.value = true` → `failed.value = false` |
| 11 | `跑完复盘要重读列表` | `src/stores/feedback.ts` 里 `build` 的 `await load(ipId)` 删掉 |
| 12 | `复盘失败时返回 false` | `src/stores/feedback.ts` 里 `build` 的 `if (!created) return false` → `if (!created) return true` |
| 13 | `预览带上生效版本与反馈指令` | `src/stores/ip.ts` 里 `previewPrompt(draft.value, latestDirectives.value, activeVersion.value)` → `previewPrompt(draft.value, null, null)` |

**整改轮次新增的 18 处**（14–31）：第一轮那 13 处**原样重跑**，
外加每条新用例一处。**一条变异打红好几条用例是允许的**
（说明它们依赖同一段代码），但日志里要写清**哪几条一起红了**。

| # | 目标用例 | 变异 |
|---|---|---|
| 14 | `换人设立刻清空版本列表` | `src/stores/prompt.ts` 里 `loadVersions` 的 `viewedIpId.value !== ipId` → `=== ipId` |
| 15 | `慢的旧请求回来不覆盖新请求的结果` | `src/stores/prompt.ts` 里 `loadVersions` 的 `if (seq !== versionsSeq) return null` 删掉 |
| 16 | `读版本失败时列表保持原样` | `src/stores/prompt.ts` 里 `loadVersions` 的失败分支加 `versions.value = []` |
| 17 | `读版本失败时列表保持原样` | `src/stores/prompt.ts` 里 `loadVersions` 的失败分支 `return null` → `return activeVersion.value` |
| 18 | `读失败之后再读成功要清掉 failed` | `src/stores/prompt.ts` 里 `loadVersions` 成功分支的 `failed.value = false` → `failed.value = failed.value` |
| 19 | `读版本时 loading 是 true，读完是 false` | `src/stores/prompt.ts` 里 `loadVersions` 的 `loading.value = true` 删掉 |
| 20 | `新建失败时列表不变` | `src/stores/prompt.ts` 里 `createVersion` 的失败分支加 `versions.value = []` |
| 21 | `启用失败时生效状态不变` | `src/stores/prompt.ts` 里 `activate` 的失败分支把全部 `isActive` 置 false |
| 22 | `列表里没有那一行时启用它也能生效` | `src/stores/prompt.ts` 里 `activate` 的「补进缺失那一行」删掉 |
| 23 | `loadVersions 返回这个人设的生效版本` | `src/stores/prompt.ts` 里 `loadVersions` 的 `return activeVersion.value` → `return null` |
| 24 | `新建版本后列表里就有它了` | `src/stores/prompt.ts` 里 `createVersion` 追加 `{ ...created, body: '别的' }` |
| 25 | `换人设立刻清空复盘列表` | `src/stores/feedback.ts` 里 `load` 的 `viewedIpId.value !== ipId` → `=== ipId` |
| 26 | `慢的旧请求回来不覆盖新请求的结果` | `src/stores/feedback.ts` 里 `load` 的 `if (seq !== digestsSeq) return null` 删掉 |
| 27 | `读复盘时 loading 是 true，读完是 false` | `src/stores/feedback.ts` 里 `load` 的 `loading.value = true` 删掉 |
| 28 | `跑复盘时 building 是 true，跑完是 false` | `src/stores/feedback.ts` 里 `build` 的 `building.value = true` 删掉 |
| 29 | `读失败之后再读成功要清掉 failed` | `src/stores/feedback.ts` 里 `load` 成功分支的 `failed.value = false` → `failed.value = failed.value` |
| 30 | `load 返回这个人设的反馈指令` | `src/stores/feedback.ts` 里 `load` 的 `return latestDirectives.value` → `return null` |
| 31 | `跑完复盘要重读列表` | `src/stores/feedback.ts` 里 `build` 的 `await load(ipId)` → `await load(999)` |

**第三轮新增的 12 处**（32–43）：前 31 处**原样重跑**（三处因代码变动改了匹配上下文）。

| # | 目标用例 | 变异 |
|---|---|---|
| 32 | `旧请求先回来时 loading 仍是 true`（prompt） | `src/stores/prompt.ts` 里 `finally` 的 `if (seq === versionsSeq) loading.value = false` → **无条件** `loading.value = false` |
| 33 | `旧请求先回来时 loading 仍是 true`（feedback） | 同上（`digestsSeq`） |
| 34 | `列表属于甲时给乙建版本不进列表` | `src/stores/prompt.ts` 里 `createVersion` 的 `if (viewedIpId.value !== ipId \|\| created.ipId !== ipId) return true` 删掉 |
| 35 | `列表属于甲时给乙建版本不进列表` | 同上那行的 `return true` → `return false` |
| 36 | `生效版本是只读的，写不进去` | `src/stores/ip.ts` 里 `activeVersion` 由 `computed` 改回 `ref` |
| 37 | `激活别人人设的版本不影响当前列表` | `src/stores/prompt.ts` 里 `activate` 的 `if (activated.ipId !== viewedIpId.value) return true` 删掉 |
| 38 | `换人设时 failed 复位`（prompt） | `src/stores/prompt.ts` 里换人设那一支的 `failed.value = false` 删掉 |
| 39 | `换人设时 failed 复位`（feedback） | 同上 |
| 40 | `重读期间 building 仍是 true` | `src/stores/feedback.ts` 里 `building.value = false` 挪回 `await load(ipId)` **之前** |
| 41 | `viewedIpId 记着这份列表属于谁`（prompt） | `src/stores/prompt.ts` 的 `return` 里删掉 `viewedIpId` |
| 42 | `viewedIpId 记着这份列表属于谁`（feedback） | 同上 |
| 43 | `新建版本作废在途的读请求` | `src/stores/prompt.ts` 里 `createVersion` 的 `versionsSeq += 1` 删掉 |

**第 17 条为什么要有**：失败时「吐出一个旧版本」比「列表没清空」更隐蔽——
界面上的预览还在用**上一个生效版本**，用户以为没生效，其实是读失败了。
那条用例的 fixture 必须**带一个生效版本**（`version(1, true)`），
否则「返回 `activeVersion.value`」与「返回 `null`」的结果一样，变异打不红。

**第 24、31 条为什么要有**：原来那两条用例只断言了**长度**与**调用次数**——
追加错对象、把重读写成另一个人设，都不会被逮住。

**第 3、4 条为什么都动 `activeVersion`**：那两个用例问的是同一个问题的两面——
「**哪个是生效的**」与「**没有生效的时给什么**」。
第 3 条钉「**按 `isActive` 找，不是按别的条件找**」，
第 4 条钉「**找不到就给 `null`，不许拿第一条充数**」。

**第 1、2 条为什么盯的是同一个 `failed` 的两个方向**：
「读失败」与「还没有版本」必须分开——
一边把 `failed` 置真、一边置假，两条用例各盯一头。

- [ ] **Step 10：提交**

```bash
git add src/stores/prompt.ts src/stores/feedback.ts src/stores/ip.ts src/stores/__tests__/prompt.test.ts src/stores/__tests__/feedback.test.ts src/stores/__tests__/ip.test.ts
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
feat(web): 提示词版本与复盘的 store
```

---

## Task 8 整改轮次（代码质量审查的「必须改」）

**规格审查 ✅ 通过**；**代码质量审查 ❌ 有两条「必须改」**：
注释说了假话（Pinia「初始化顺序一变就炸」是假的），
以及两个新 store **既没有在途保护、也不记「这份列表属于谁」**。

整改后又复审一轮，**又有一条「必须改」**（注释里的**新**假话）+ 8 条「建议改」——
见下面的「第三轮」。

### 落地提交

| 轮次 | 提交 | 内容 |
|---|---|---|
| 第一轮 | `e46793c` | `feat(web): 提示词版本与复盘的 store` |
| 第二轮 | `8673147` | `fix(web): 给版本与复盘的 store 补上在途保护与列表归属` |
| 第三轮 | `15022a4` | `fix(web): 版本与复盘的归属校验、额度闸门与只读出口的测试` |

### 第二轮改了什么

**`src/stores/ip.ts`**

- **必须改 1**：注释里的假话换成真话——
  「单向 import 构成环」与「Pinia 初始化顺序一变就会炸」**两条都不成立**
  （Pinia 的 store 是懒创建的，在 **action 里**调 `useOtherStore()` 是官方写法）。
  真正的不 import 理由是：**版本属于某一个人设**，而人设页正在编辑的**草稿**
  未必是「当前选中的人设」——`view()` 只改 `currentId`、不动草稿，两者会分叉。
- **建议改 3**：`activeVersion` / `latestDirectives` 改成**只读出口**
  （内部 `contextVersion` / `contextDirectives` 两个 ref，
  对外只给 `computed`，写入口只有 `setPromptContext`）——
  与同文件 `isDraftingNew` 的形状一致。
- **建议改 4**：`setPromptContext` 的注释补一句「**调用方要自己重排一次预览**」。

**`src/stores/prompt.ts` / `src/stores/feedback.ts`**

- **必须改 2**：照 `src/stores/material.ts` 的 `materialsSeq` + `viewedIpId` 形状，
  两个 store 各加**在途序号**与**列表归属**：
  换人设**趁在请求之前**清空列表；只有最后一次请求能写列表、才能收 `loading`。
- `loadVersions(ipId)` 改返回 **`Promise<PromptVersion | null>`**，
  `load(ipId)` 改返回 **`Promise<string | null>`**——
  返回值的口径是「**我这次要的**」，与共享状态无关。
  三个页面共用同一个 store 单例，而「当前人设」在**人设页**是 `store.draft.id`、
  在**设置页与创作台**是 `ipStore.currentId`，两者会分叉；
  `await` 之后、页面回头读 store 字段之前，别页面的请求可能刚好落地。
- **建议改 5**：`activate()` 在本地列表里没有那一行时把它**插进去**。

### 第三轮改了什么（复审又找出**一条「必须改」**）

**必须改 1 —— `src/stores/ip.ts` 里那句「不能在 setup 体里互相实例化——那会无限递归」**，
**也是假话**。控制者用仓库自己的 pinia 4.1.0 写了探针实测
（`src-tauri/.mut/pinia_probe.mjs`，三个探针）：

| 探针 | 结果 |
|---|---|
| 一个模块里两个 store 互相实例化 | **NO STACK OVERFLOW** |
| 两个模块 + 真·循环 import | **NO STACK OVERFLOW** |
| 互相实例化**并且**在 setup 里读对方 state | 读到 **`undefined`** |

`node_modules/pinia/dist/pinia.js:1202-1203` 是 `pinia._s.set($id, store)` **在前**、
`run(() => setup(...))` **在后**；`useStore` 里 `if (!pinia._s.has(id))`（`:1356`）——
**已注册就直接返回**。所以真正发生的是「拿到**半初始化**的实例」，
**不是**无限递归。

> **这两句假话都是控制者自己先说错的**，第一轮核实不实就写进了注释，
> 第二轮复审才揪出来。教训：**别拿「印象」当事实**——
> 涉及运行时的断言，要么去读源码，要么写个探针跑一遍。

**建议改**（复审提出，控制器逐条判定后全部采纳）：

| # | 改了什么 | 为什么 |
|---|---|---|
| 1 | `createVersion` 的注释写清「**返回 `true` 只说明「后端建成了」**，不保证它出现在当前列表里」 | 否则页面弹「已新建，启用后才会生效」，而列表里没有那一行，用户无从「启用」 |
| 2 | `activate()` 加**归属校验** | 激活别人人设的版本会把**当前列表每一行**置失效 → 界面显示「暂无生效版本」，而库里其实有 |
| 3 | 换人设那一支把 **`failed` 一起复位** | 上一个人设读失败留下的「读取失败」标记，会挂到新人设的界面上——那等于在说「乙读失败了」，而乙还没读 |
| 4 | `building` **盖到重读结束**（`try/finally`） | 重读期间按钮不转圈也不禁用，用户能再点一次——**后端每次复盘都要过一次日额度闸门**，多点一次就是多烧一次额度 |
| 5 | 导出 `viewedIpId` | 与 `src/stores/material.ts` 对齐；外部能判断「当前列表是不是我这个人设的」 |
| 6 | `createVersion` 塞回新行后 **`versionsSeq += 1`** | 否则先发后到的那次 `loadVersions` 响应会把整份列表覆盖掉，刚新建的版本凭空消失 |
| 7(a) | 补「旧请求先回来时 `loading` **仍要是 true**」 | `finally` 里那句 `if (seq === versionsSeq) loading.value = false` **原本没有任何用例看守**——把它改成无条件 `loading.value = false`，228 条用例照样全绿 |
| 7(b) | 补「列表属于甲时给乙建版本 → **不进列表**」；fixture `version()` / `digest()` 加 `ipId` **参数** | 归属判定那两行在测试里是**死代码**：所有 `createVersion` 都传 ipId=1，删掉不会有任何用例变红 |
| 7(c) | 补「生效版本是**只读的**，写不进去」 | 「对外只给读，不给写」这个承诺本轮没有任何用例钉住 |

**第三轮之后的门禁**：`src/stores` **9 文件 / 239 条**（228 → 239）、
全前端 **19 文件 / 305 条**（294 → 305）、`vue-tsc` 退出码 **0**。

**变异**：**43 处**（第一轮 13 + 第二轮 18 + 第三轮 12），
全部：目标用例变红 ✔ / `cmp` 逐字节一致 ✔ / 还原后重跑全绿 ✔。
日志：`src-tauri/.mut/t8_mutations.log`（**追加**，三轮都在里面）。

控制者**独立复跑**了四条关键变异（不采信实现者的报告）：

| 变异 | 目标用例 | 结果 |
|---|---|---|
| `viewedIpId.value !== ipId` → `=== ipId` | `换人设立刻清空版本列表` | 红，且**只红这一条** |
| `if (seq !== digestsSeq) return null` 删掉 | `慢的旧请求回来不覆盖新请求的结果` | 红，且**只红这一条** |
| `if (seq !== digestsSeq) return null` → `===`（**反极性**） | 同上 | 打红 7 条，含目标用例 |
| `if (seq === versionsSeq) loading.value = false` → **无条件** | `旧请求先回来时 loading 仍是 true` | 红，且**只红这一条**（复审点名的漏洞已堵） |
| `building.value = false` 挪到 `await load(ipId)` 之前 | `重读期间 building 仍是 true` | 红，且**只红这一条** |

### 没让改的三条（理由留档，免得又被提出来）

- `build()` 在「构建成功、随后重读失败」时仍返回 `true`——
  `build` 的返回值说的是「复盘**生成**成功没有」；
  重读失败是**读**失败（`failed` 如实置真，`withToast` 也已弹红条）。两者不该合成一个布尔。
- `createVersion` 成功后不清 `failed`——
  `failed` 的口径是「上一次**读**失败」，新建成功不是读（与 `stores/task.ts` 一致）。
- `createVersion(ipId, body, spec: string | null)` 的 `spec` 不改成可选——
  store 层与 api 层的口径可以不同；调用方会显式传。

### 第四轮改了什么（第三轮复审：✅ 通过，0 必须改、4 条建议改）

第三轮复审的结论是**通过**——上一轮的 9 条（1 必须改 + 8 建议改）它逐条核实都修好了，
还顺带把「`activate` 的归属校验到底拦不拦得住别人人设的版本」查清了
（结论：拦得住，后端 `prompt_version::activate` 只清**该版本自己那个人设**的旧版本，
返回的也是**该版本自己**那一行 ⇒ `activated.ipId` 恒等于那个版本的主人）。

它提的 4 条建议改，控制器判定后**全部采纳**：

| # | 改了什么 | 为什么 |
|---|---|---|
| 1 | 给 `createVersion` 里那句 `loading.value = false` **补上用例与变异** | 这行是「转圈永远停不下来」的**唯一防线**——序号 bump 之后，那些被作废的读的 `finally` 都不会收 `loading`（`seq === versionsSeq` 不成立），只有这里收。而它**一次都没被测过**：删掉它，239 条用例照样全绿，界面上「读取中」会永远转下去 |
| 2 | `createVersion` 里 seq bump 的**代价**写进注释 | 现在只说了「不 bump 会怎样」，没说「bump 之后代价是什么」：**被作废的那次读带回来的其它行也一起丢了**（本地列表 = 旧列表 + 新建这一条），要等下一次读才补得齐 |
| 3 | `ip.test.ts` 里那句「严格模式下是 TypeError」**改掉** | 它是**假话**：Vue 3.5 的 getter-only computed 带 `__v_isReadonly = true`（`node_modules/.pnpm/@vue+reactivity@3.5.47/node_modules/@vue/reactivity/dist/reactivity.cjs.js:1759`），写入走 reactive 的 set trap（`:1102-1110`）→ **warn 一条后 `return true`**，**不抛异常**，赋值被静默丢弃 |
| 4 | 补「**没先读就 `activate`**」的用例 | `activate` 里 `if (viewedIpId.value === null) viewedIpId.value = activated.ipId` 那一支在测试里是**死代码**（四条用例都先 `loadVersions(1)`），删掉不会红 |

> 第 3 条控制器**自己写了探针实测**（`src-tauri/.mut/readonly_probe.mjs`）：
> `threw = NO`、`after id = 1`，dev 下只多一条
> `Set operation on key "activeVersion" failed: target is readonly.`。
> **别拿印象当事实**——这条教训第三轮已经吃过一次亏（那句「会无限递归」）。

**另外补一条控制者自己发现的（复审没提，但仓库里有先例）**：

**prompt / feedback 两个 store 缺 `loaded`**。
`src/stores/publish.ts:33-40` 与 `src/stores/comment.ts:32-36` **都有**这个 ref，
注释写得很清楚：

> **用来区分「还没读」与「读了是空的」**：
> 界面在第一次请求回来之前说「还没有发布记录」，
> 那是在断言「从来没有过发布记录」。

Task 9 的设置页要显示「还没有版本」「还没有复盘」——
**第一次读回来之前**就显示这两句，就是**拿「不知道」说成「没有」**。
（`publish.ts` 的空状态文案也是这个顺序：`loading` → `failed` → `!loaded` → 真空。）

所以两个 store 各加一个 `loaded`：

```ts
  /**
   * **已经问过了**（成功、失败、被别的请求顶掉都算）。
   *
   * **用来区分「还没读」与「读了是空的」**：
   * 界面在第一次请求回来之前说「还没有版本」，
   * 那是在断言「从来没有过版本」。
   *
   * （先例：`src/stores/publish.ts` 的 `loaded`、
   *   `src/stores/comment.ts` 的 `loaded`。）
   */
  const loaded = ref(false)
```

`loadVersions` / `load` 里，**紧跟在 `await` 后面**置真：

```ts
      const list = await withToast(listPromptVersions(ipId), '读取提示词版本')
      // **问过了**（成功、失败、被顶掉都算）：
      // 界面据此说「正在读取…」还是「还没有版本」。
      //
      // **为什么「被顶掉」也算**：这一条说的是「**问过了**」，
      // 不是「拿到答案了」——顶掉的那次读**确实问过了**，
      // 只是答案被丢弃了。
      //
      // **这里与 `src/stores/publish.ts` 的 `loaded` 口径不同**
      // （那边是在 `seq` 检查**之后**才置的，被顶掉就不置）：
      // **不是笔误**，是两边回答的问题不同——
      // 本条回答「**问过没有**」，`seq` 检查回答「**这个答案还有效吗**」。
      loaded.value = true
      // **被顶掉了**：别人发起了更新的请求，我的响应作废——
```

（上面代码注释里已经把这层意思写全了：置真的位置在 `seq` 检查**之前**，
所以「被顶掉」的那次读也算「问过了」。）

`src/stores/feedback.ts` 里是**对称的一份**（「还没有版本」换成「还没有复盘」，
序号变量是 `digestsSeq`）。

**换人设时**不复位 `loaded`（与 `publish.ts` 一致）：
那一支紧接着就有一次读在飞，界面此时显示的是「读取中」而不是空状态。

**新增用例**（**每条都要有变异能把它打红**；`loaded` 那四条**两个 store 各写一遍**，
它们是对称的，只写一边就等于另一半没测）：

| 用例 | 在哪个 store | 变异 |
|---|---|---|
| 读之前 `loaded` 是 `false` | prompt + feedback | 把 `const loaded = ref(false)` 改成 `ref(true)` |
| 读成功之后 `loaded` 是 `true` | prompt + feedback | 删掉 `loaded.value = true` |
| 读失败之后 `loaded` **也是** `true` | prompt + feedback | 把 `loaded.value = true` 挪到 `if (!list)` **之后** |
| 被别的请求顶掉之后 `loaded` 也是 `true` | prompt + feedback | 把 `loaded.value = true` 挪到 `if (seq !== versionsSeq) return null` **之后** |
| `createVersion` 之后 `loading` 是 `false`（在途的读被作废，转圈要停） | prompt | 删掉 `createVersion` 里的 `loading.value = false` |
| 没先读就 `activate`：列表归属落到那个版本的人设上，且那一行进列表 | prompt | 删掉 `if (viewedIpId.value === null) viewedIpId.value = activated.ipId` |

**共 10 条新用例**（`loaded` 4 条 × 2 个 store + 2 条）。

**第 3 条的逐字改动**（`src/stores/__tests__/ip.test.ts`）：

```ts
    try {
      ;(store as unknown as { activeVersion: unknown }).activeVersion = { id: 999 }
    } catch {
      // **兜底**：按现在这一层（Vue 3.5 的 getter-only computed 带
      // `__v_isReadonly = true`）**赋值不会抛异常**——
      // 写入走 reactive 的 set trap，dev 下 warn 一条就 `return true`，
      // 赋值被**静默丢弃**（实测：`threw = NO`，值没变）。
      // 这个 catch 只是**防将来哪一层改成抛异常**。
    }
```

**落地结果**（提交 `667db48`，只动了 5 个文件）：

| 项 | 结果 |
|---|---|
| 门禁 | `src/stores` **9 文件 / 249 条**（239 → 249）、全前端 **19 文件 / 315 条**（305 → 315）、`vue-tsc` 退出码 **0** |
| 变异 | 前 43 + 本轮 **10 次**（6 种 × 两个 store，因为改一边打不到对面的用例）= **53 次**，日志 MUT 44–53 |
| 还原 | 全部用 `cp`（当前 mtime），`cmp` 逐字节一致，重跑全绿 |

**实现者提的两条，控制者判定后采纳**：

1. **变异表要写「6 种 × 两个 store = 10 次」**，不能写「6 处」——
   `prompt.ts` 与 `feedback.ts` 是两个文件，改一边**打不到**另一边的用例。
2. **`loaded` 的语义边界要钉一句**：它回答的是「**问过没有**」，
   `seq` 检查回答的是「**这个答案还有效吗**」。仓库自己就不统一
   （`publish.ts` 在 `seq` 检查**之后**才置、`comment.ts` 换记录时**复位**），
   本切片按 `publish.ts` 的 `load` 口径做（不复位），并在代码注释里写明「不是笔误」。

**控制者独立复跑了三条**（不采信实现者的报告）：

| 变异 | 结果 |
|---|---|
| 删掉 `loaded.value = true` | 红 3 条（读成功 / 读失败 / 被顶掉），还原后逐字节一致、重跑全绿 |
| 删掉 `createVersion` 里的 `loading.value = false` | 红 2 条（两条都盯这一行），还原后逐字节一致、重跑全绿 |
| 删掉 `if (viewedIpId.value === null) viewedIpId.value = activated.ipId` | 红 1 条（没先读就 activate），还原后逐字节一致、重跑全绿 |

**实现者额外做的一条对照**（值得记）：把三个测试文件临时换回 HEAD 版本
（用 `git show HEAD:<file>`，**没用** stash/checkout）再施加「删掉 `loading.value = false`」
→ **239 条原有用例照样全绿**——证实「那行原先一次都没被测过」这句注释是真的。

### 第五轮改了什么（第四轮复审：✅ 通过，0 必须改、4 条建议改）

第四轮复审的结论是**通过**——5 项落地（含控制器自己加的那项 `loaded`）它逐条核实都做对了，
还独立复跑了 4 条变异（红色集合与期望**逐条一致**，还原逐字节一致，重跑全绿），
门禁数字（`src/stores` 249 条 / 全前端 315 条 / `vue-tsc` 退出码 0）与控制器**一致**。

它提的 4 条建议改，**全是注释层面**的，控制器判定后**全部采纳**：

| # | 改了什么 | 为什么 |
|---|---|---|
| 1 | 同一个函数里对**同一个参照物**同时说「同一口径」和「口径不同」 | 两句**各自都是真的**（一句讲复位时机、一句讲置真时机），但都拿 `publish.ts` 当参照、又都用「口径」这个词 ⇒ 读者以为注释自相矛盾。改成「跟 `publish.ts` 的 `load` 一样**不复位**」与「**这一条的置真时机**与 `publish.ts` 的 `loaded` 不同」 |
| 2 | docblock 把 `comment.ts` 列为先例，却没提它的 `loaded` 是**换记录时复位**的 | 两个先例在**两个轴上都不一样**（置真时机一样、复位口径不一样）。计划书写明了，代码里没写 |
| 3 | `loaded` 是「**store 级**」而不是「人设级」这个前提没写进注释 | `loaded` 一旦置真就再也不复位 ⇒ 它回答的是「**这个 store 问过没有**」。界面那套四档顺序**靠 `loading` 排第一才说不错话**——将来哪个 view 先判 `!loaded`，那个窗口就会显示「还没有版本」 |
| 4 | 变异日志有**两套编号** | 纯日志卫生（`src-tauri/.mut/t8_mutations.log` 里 97 个块、只有 53 个不同编号，早期那一轮自己从 1 重新编过一次）。计划书里的「MUT 44–53」指的是**后一套**，**与日志实际一致**。日志在 `.mut/`（已 gitignore），**不进仓库**，**不处理** |

**控制器自己复核过的仓库事实**（复审引的，逐条再核了一遍）：

| 事实 | 位置 |
|---|---|
| `publish.ts`：`if (seq !== recordsSeq) return` **在** `loaded.value = true` **之前** ⇒ 在 `seq` 检查**之后**才置真 | `src/stores/publish.ts:89` → `:92` |
| `publish.ts`：**不复位** `loaded`，只有 `clear()` 里复位 | `src/stores/publish.ts:152` |
| `comment.ts`：**换记录时复位** `loaded` | `src/stores/comment.ts:106-108` |
| `comment.ts`：同样在 `seq` 检查**之后**才置真 | `src/stores/comment.ts:116` → `:118` |

**这一轮只改注释**：不改可执行代码、不加测试、不做变异验证。
门禁照跑（`vue-tsc` 退出码 0、`vitest` 19 文件 / 315 条全绿），
另加一条**控制器自己定的检查**：`git diff` 逐行看，**改动必须全在注释里**。

**派活时控制器额外交代的一件事**（怕注释写出一句经不起推敲的断言）：
`createVersion` 把序号 bump 之后，**在途的那次读被作废、`loading` 被收掉，
而 `loaded` 还没置真**——这个窗口里 `loading` 是 `false`、`loaded` 也是 `false`，
界面按四档顺序会落到 `!loaded` 那一档，显示「正在读取…」。
所以「够不着 `!loaded` 那一档」这句**要自己推一遍再写**，写窄一点没关系，
**留一句假话不行**。

**第五轮的落地结果**（提交 `0ba47e8`，只动 `src/stores/prompt.ts` 与 `src/stores/feedback.ts`）：

| 项 | 结果 |
|---|---|
| 改动 | 只改注释：两个文件各 4 处（docblock、`loadVersions`/`load` 的换人设支、置真时机那句、`createVersion` 的窗口说明） |
| diff 复核 | `git show -U0` 过滤掉 `//` / `*` / `/*` 开头的行后**结果为空** ⇒ **没有一行可执行代码被动过** |
| 门禁 | `vue-tsc` 退出码 **0**、`vitest` **19 文件 / 315 条全绿**（控制器自己复跑过） |

**实现者**推翻了我派活时给的文案**（推演对了，控制器复核过）**：
我给的「够不着 `!loaded` 那一档」**在 `createVersion` 那个窗口里不成立**——
`versionsSeq += 1` **在** `loading.value = false` **之前**，
所以那个窗口里 `loading` 已被收掉、`loaded` 还没置真，四档顺序**会落到 `!loaded` 那一档**。

**它没有照抄，而是改成**：完整的窗口说明**放在 `createVersion` 那一支**
（机制在那儿），`loadVersions` 里只留一句指针
「新建版本把那次读作废时会破例，见 `createVersion`」——**同一件事不在两处说两遍**。

**它认为界面并没有说错话**，理由是：那一档的字面文案是「正在读取…」
（照 `src/pages/Publish.vue` 的先例，`Publish.vue:141-144`），
而且**确实还有一个读在飞**（被作废的那次）。

**控制器复核过这个论证的前提**：
- `src/pages/Publish.vue` 的四档顺序确实是 `loading` → `failed` → `!loaded` → 空，
  `!loaded` 那一档的字面文案是「正在读取发布记录…」/「正在读取…」——**不是**「还没有记录」；
- Task 9 要加的两张卡（复盘摘要、提示词版本）**那一档的文案也是「正在读取…」**，
  所以这个结论**对 Task 9 同样成立**；
- `feedback.ts` **没有**这个破例（那个 store 里 `loading.value = false` 只出现在 `load` 的 `finally`），
  所以两个文件的注释**不是照抄**，一个带破例指针、一个明说「这边没有破例」。

**这一轮的教训（值得记）**：控制器派活时给的文案**自己也可能是错的**。
「宁可写窄，不许留假话」这条要求是对的，但**光靠它不够**——
得让实现者**自己推一遍**，它推出来的东西比控制器给的更准。

### 第六轮改了什么（第五轮复审：❌ 不通过，**2 必须改 + 6 建议改**）

第五轮复审**没通过**。3 条建议改**结构上全部落地**（口径矛盾已消、先例差别已点出、
store 级前提已补），**运行时行为也没有任何问题**——两个文件**只改了注释**，
审查者把两版各自剥掉注释后逐行比对，**代码骨架 66 行 ↔ 66 行，完全一致**。

**但新写的注释里引入了 2 处不实断言**。这一轮唯一的交付物就是「把注释改准」，
所以必须改完才能过。

| # | 错在哪 | 为什么 |
|---|---|---|
| **B1** | 换人设那支里写「界面显示的是「正在读取…」」 | 那个窗口 `loading` **为真** ⇒ 界面显示的是**第 1 档的「读取中」**。「正在读取…」是**第 3 档 `!loaded`** 的文案。同一段里既说「正在读取…」又说「够不着 `!loaded` 那一档」——**自相矛盾** |
| **B2** | 写「将来哪个 view 先判 `!loaded`，那个窗口就会显示「还没有版本」」 | 「还没有版本」是**第 4 档**（空），要轮到它必须 `loaded` **已经为真**；而那个窗口里 `loaded` 恰恰是 **false** ⇒ **第 4 档根本够不着**。而且 `Publish.vue:270-276` 的**评论**那张卡**现在就是** `!loaded` 排第一 ⇒ **那句不是假设** |

**四档顺序与文案（Task 9 已定，下面每条都依赖它）**：

| 档 | 条件 | 文案 |
|---|---|---|
| 1 | `loading` | **读取中** |
| 2 | `failed` | 读取失败 |
| 3 | `!loaded` | **正在读取…** |
| 4 | 空（`loaded` 为真且列表为空） | 还没有版本 / 还没有复盘 |

**先例** `src/pages/Publish.vue` 的**发布记录**那张卡（`:130-145`）是这个顺序；
**同一个文件里还有第二张卡，顺序不一样**：`commentEmptyDescription`（`:270-276`）
是 **`!loaded` 排第一** ⇒ 引先例时**必须写清是哪一张卡**（第 5 条建议改）。

**6 条建议改**（控制器逐条复核过，**全部成立**）：

| # | 改什么 | 为什么 |
|---|---|---|
| N1 | 「`comment.ts` **换记录时复位**」补上「（`close()` 时也复位）」 | `comment.ts` 里 `loaded.value = false` 有**两处**（`:108` 换记录、`:254` 的 `close()`）。只写一处，读者会以为它**只在**换记录时复位 |
| N2 | `createVersion` 那个窗口要加前提：「**这次读还没回来过时**才有」 | 之前若已有读完成过，`loaded` 早就是真 ⇒ **那个 `!loaded` 的窗口根本不存在**（控制器当时写的「落的是「空」那一档」**是错的**，见「第六轮的落地结果」第 1 条） |
| N3 | 删掉「何况按 `Publish.vue` 的先例，空状态那套文案只在列表为空时才显示」那三行 | 控制器当时给的理由**后来被推翻**（见「第六轮的落地结果」第 2 条）：**删是对的**（那句话是拿 `Publish.vue` 的整卡空状态去套 Task 9 的四档，**会误导**），但**理由不是「不受列表空不空影响」**——Task 9 第 4 档的条件**就是**看列表空不空 |
| N4 | 破例的指针**也要放进 docblock** | 现在那个指针挂在「换人设」分支末尾；**只读 docblock 与 `loaded.value = true` 那两处的读者看不到它**——那正是大多数人先看的地方 |
| N5 | 引 `Publish.vue` 的先例要写清**哪一张卡** | 同一个文件里两张卡的顺序**不一样** |
| N6 | 写下**前瞻依赖**：「**Task 9 那两张卡的 `!loaded` 档也必须是「正在读取…」**——换成「还没有版本」，`createVersion` 那里的结论当场翻案」 | 注释引了所依赖的那句文案，但没说「**将来要写的那两处也必须用同一句**」 |

**这一轮又验证了同一件事**：控制器**自己**给的文案也会错——
B1 的根子就是控制器派活时写的「界面显示的是「正在读取…」」
（原文其实写的是「读取中」，是实现者改错的方向）。
**所以每一句都得有人自己复核，控制器给的也不能直接抄。**

### 第六轮的落地结果（提交 `6a96e52`）

第六轮实现者**改完了**，交付的是**纯注释**改动：`src/stores/prompt.ts`（+64）
与 `src/stores/feedback.ts`（+49）。控制器独立复核：

| 门禁 | 结果 |
|---|---|
| diff 过滤（只留可执行代码） | **空** ⇒ 纯注释 |
| `pnpm exec vue-tsc --noEmit` | 退出码 **0** |
| `pnpm exec vitest run` | **19 个文件 / 315 个测试全过** |
| `python tools/sync_plan_code.py <plan> --check` | 退出码 **0**（两个 `Create:` 块已重同步） |

**实现者推翻了控制器派活时给的 3 处文案**——都是控制器**自己**写错的：

| # | 控制器写的 | 实现者改成的 | 为什么控制器错了 |
|---|---|---|---|
| 1 | N2 的「窗口里落的是「空」那一档」 | 「那个窗口里轮到的是**最后一档**，而列表里已经有刚新建的那一条 ⇒ Task 9 的**提示词版本**那张卡**什么都不显示**」 | `createVersion` 已经把新版本**塞进 `versions`**（`prompt.ts:179`）⇒ 第 4 档的条件 `!versions.length` **不成立** ⇒ 第 4 档**到不了**，界面是**什么都不显示**，不是「空」那一档 |
| 2 | N3 的理由：「Task 9 那两张卡是**标题栏上的四档**，不受列表空不空影响」 | 那三行**照样删**，但**理由换掉了** | 控制器给的理由**本身不准确**：Task 9 第 4 档的条件就是 `!promptStore.versions.length` / `!feedbackStore.latest` ⇒ **确实要看列表空不空**。删仍然对（那句话是拿 `Publish.vue` 的整卡空状态去套 Task 9 的四档，**会误导**），但**理由不能照抄** |
| 3 | N6 里提到 `createVersion` | `feedback.ts` 改成「换成「还没有复盘」/「还没有版本」，下面「换人设」那一支的结论当场翻案」 | **`feedback.ts` 里没有 `createVersion`** ⇒ 指针指空 |

另外两条实现者自己收的：

- **顺序先例与文案分开**：`Publish.vue` 的**发布记录**那张卡借的只是**顺序**；
  **同一个文件里的评论那张卡**是 `!loaded` 排第一；四档的**文案**
  （读取中 / 读取失败 / 正在读取… / 还没有版本）是 **Task 9 那两张卡**的。
- **删掉 `Publish.vue` 的行号**：中文注释里带半角冒号 + 行号 ⇒ 冒号规矩踩线 + 行号会漂。

**这一轮的教训比上一轮更重一层**：上一轮是「控制器给的**文案**可能是错的」，
这一轮是「控制器给的**理由**也可能是错的」——**理由错比文案错更隐蔽**，
因为它读起来像推理，不像断言，**不容易被人当场识破**。
**所以派活时给的每一条理由，实现者都要自己拿仓库里的代码复核一遍。**

### 第七轮改了什么（第六轮复审：❌ 不通过，**1 必须改 + 3 建议改**）

第六轮复审的结论：**B1、B2 都修好了**（逐字核过，两句各自为真），
**N1–N6 六条全部落地**，三处订正（空那一档 / N3 的理由 / N6 的指针）**核过都为真**，
「前瞻」那条依赖关系**核过也是真的**。运行时行为**零改动**
（复审者把两版各自剥掉注释后逐行比对：`prompt.ts` 骨架 66 行 ↔ 66 行、
`feedback.ts` 54 行 ↔ 54 行，完全一致）。

**但新写的注释里又引进 1 处不实断言**，外加 3 处该补的条件。

| # | 错在哪 | 为什么 |
|---|---|---|
| **M1** | docblock 里写「**它靠 `loading` 排在最前才说不错话**」+「**前提是界面先判 `loading`**」 | **因果挂错了档**。把 `!loaded` 判在 `loading` 前面**不会**说错话——`!loaded` 那一档的文案是「正在读取…」，而**凡是 `loaded` 还为假的时候确实有一个读在飞**（请求回来后 `loaded` 才置真），所以那句话是真的；`loaded` 为真时那一档直接跳过，也轮不到「还没有版本」——**第四档轮到时 `loaded` 已经为真**。**真正吃紧的邻档是 `failed`**：`loading` 必须排在 `failed` 前面，否则重读在飞时会说出**过期**的「读取失败」。而同一文件里新写的另一处（换人设那支）写的是「先判 `!loaded` 不会说错话」——**两条互斥** |
| **S1** | 换人设那支写「将来哪个 view 先判 `!loaded`，那个窗口显示的是 `!loaded` 那一档自己的文案（「正在读取…」）」——**条件没写全** | `loaded` 是 **store 级**的、置真后**再也不复位** ⇒ **换到第二个人设之后 `loaded` 已经为真**，`!loaded` 那一档**直接跳过**，界面显示的是「读取中」。结论（「**不是**「还没有版本」」）本身在任何排法下都成立，错的是中间那半句把话说满了 |
| **S2** | `createVersion` 那支的括号里「**那个窗口**」**指代含混** + 一个角落不成立 | 同一个注释块里「那个窗口」指了两个东西：外层刚说的是「这次读还没回来过」那个，括号里指的却是「已有读完成过」那个。另外「列表里已经有刚新建的那一条」**只在新建的是当前人设的版本时成立**（`createVersion` 有归属校验，别的人设的版本**不塞**进当前列表）——那个角落下第四档**成立**，界面显示「还没有版本」（那句话**不算说错**，但「什么都不显示」**不成立**） |
| **S3** | `feedback.ts` 里「这个 store 里没有破例」那句话**出现两遍**（docblock 一遍、分支里一遍，近乎逐字重复） | 留一处即可：留 docblock 那处，分支里改成指针 |

**M1 这一条最值得记**：它写得像一条**推理**（「靠 X 排在最前才说不错话」），
读起来不像断言 ⇒ **不容易被人当场识破**——这已经是连续两轮栽在
「控制器给的**理由**」上（第五轮栽在文案、第六轮栽在理由）。
**教训升级成一条硬规矩：注释里凡是出现「靠……才……」这种因果断言，
必须自己把两种排法都推一遍**，两种都成立才许写。

复审还提醒了一条：**计划书的行号会漂**——复审期间控制器正在改计划书，
它引用的行号是**当时工作区**的行号。**注释里不要写行号**（这条本来就写进了
实现者的硬规矩里）。

### 第七轮的落地结果（提交 `8fcbd35`）

第七轮实现者**改完了**：纯注释改动（`src/stores/prompt.ts` +37/−…、
`src/stores/feedback.ts` +27/−…）。控制器独立复核：

| 门禁 | 结果 |
|---|---|
| diff 过滤（只留可执行代码） | **空** ⇒ 纯注释 |
| `pnpm exec vue-tsc --noEmit` | 退出码 **0** |
| `pnpm exec vitest run` | **19 个文件 / 315 个测试全过** |
| `python tools/sync_plan_code.py <plan> --check` | 退出码 **0**（两个 `Create:` 块已重同步） |

**实现者又一次推翻了控制器（和复审）给的文案**——**这已经是第三次**：

| # | 控制器/复审说的 | 实现者按仓库事实写的 | 为什么他们错了 |
|---|---|---|---|
| 1 | S2 第 2 点：「『列表里已经有刚新建的那一条』**只在新建的是当前人设的版本时成立**」⇒ 要补「（新建的是当前人设的版本时）」这个前提 | 「刚新建的那一条**已经塞进当前列表**（**走到这里说明归属校验过了**）」⇒ 写成**无条件的事实断言** | **那个角落根本走不到这段注释**：`createVersion` 的归属校验（`if (viewedIpId.value !== ipId \|\| created.ipId !== ipId) return true`）在**塞列表（`versions.value = [...]`）、`versionsSeq += 1`、`loading.value = false` 三者之前**就 `return` 了 ⇒ 建的是别的人设的版本时**提前返回**，`loading` 根本没被收掉，**那个窗口压根不存在**。写成条件句反而是**假**的 |
| 2 | M1 替换文案里的「只是文案从『读取中』变成『正在读取…』」 | 「`loaded` 已经为真时那一档**直接跳过**，**那时两种排法显示的一样**」 | 两种排法的差异**只在 `loading` 为真、而 `loaded` 还为假**这一处；`loaded` 为真时两种排法**完全一样** |
| 3 | M1 里「凡是 `loaded` 还为假的时候，确实有一个读在飞」 | 「**界面发起读之后**、`loaded` 还为假的时候确实有读在飞」 | **例外**：界面**还没发起第一次读**时 `loaded` 也是假，而**没有读在飞**（`loaded.value = true` 在 `await` **之后**）⇒ 原句是**假**的 |

**这一轮又验证了同一件事，而且这次是控制器和复审一起错的**：
**「一个角落不成立」这种判断，本身也要拿控制流去核**——
光看那句话在某个状态下对不对，**不够**；要看**那个状态到不到得了这段代码**。
第 3 条那个例外更狠：**它把整句的适用范围缩了半句**（「界面发起读之后」），
而控制器与复审**都没注意到**。

**教训成型**：注释里凡是有「**凡是 X 就 Y**」这种**全称**句式，
必须逐个把「X 为假时」的状态列一遍——**例外一般就藏在那里**。

### 第七轮复审：✅ 通过（0 必须改 + 2 条建议改）→ 第八、九轮收尾

第七轮复审的结论：**M1、S1、S2、S3 全部落地**，逐句核过，**没有新引入的不实断言**
⇒ **✅ 通过，0 必须改**，只剩 **2 条措辞级**建议改。

**复审还自己认错了一条**：它第六轮 S2 的第 2 点（「那个角落不成立」）**是错的**——
和控制器、第七轮实现者**三处一起错**。复审的原话：
> 「**这个推理漏了控制流**……归属校验的 `return true` **早于**『塞回列表』『`versionsSeq += 1`』『`loading.value = false`』三件事
> ⇒ **那个「窗口」压根不存在** ⇒ **那段注释根本走不到**。
> 所以在**这段注释的可达路径上**，『刚新建的那一条已经塞进当前列表』是**恒真**的。」

**一个任务里被同一条意见驳回三次**（控制器、复审、实现者各一次），
最后是**实现者的那一次**对。**这就是「派活文案也得复核」的第三次实证**。

剩下那 2 条建议改，用**两轮**收掉：

| 轮次 | 提交 | 改了什么 |
|---|---|---|
| 第八轮 | `16b06fc` | 「换到第二个人设之后 `loaded` 已经为真」→ 换成**不变量口径**：「**一旦为真就再也不复位**；**只要有任何一次读回来过**它就是为真的（**哪怕那次读被顶掉了**——`loaded.value = true` 写在 `seq` 检查**之前**）」。「**前提是界面先判 `loading`**」→ 改成「**如果**界面先判 `loading`（现在的顺序）……**要是有 view 先判 `!loaded`**」——不再像一条硬要求 |
| 第九轮 | `362c08c` | 「`loaded` 还为假时（**第一次读**）」→「`loaded` 还为假时（**还没有任何一次读回来过**）」——**第一读**这个说法在**快切**场景下会指错人设，改成与上一行对称的不变量口径 |

两轮都是**纯注释**（第八轮 10 插入 / 6 删除，第九轮 2 插入 / 2 删除），
`vue-tsc` 退出码 **0**、**19 个文件 / 315 个测试全过**、
`sync_plan_code.py --check` 退出码 **0**。

**第九轮那处是实现者自己发现、但被我「只改这两处」的指令挡住没动的**——
它**照规矩只在回报里说**（这正是我要的纪律）。**控制器的指令也会挡住正确的东西**，
所以回报里那一栏不是形式。

**最后确认（复审扫了两个文件的每一句）**：**✅ 可以定稿**——
**0 必须改**；复审把两个文件里**每一条指向外部事实的断言**都回仓库核了一遍
（两个先例的置真时机与复位口径、四档顺序与文案、`Publish.vue` 两张卡的顺序与文案、
后端 `activate` 的事务保证、版本列表升序 / 复盘列表倒序、复盘重跑是覆盖、
额度闸门、`createVersion` 归属校验早于三件事），**没有找到别处的洞**。
只剩 1 条**可选**的建议改（第十轮 `cd200e5` 改掉了）：
「之前已有读**完成过**」→「之前已有读**回来过**」——
「完成过」会被读成「**成功**完成过」，而 `loaded` 为真**不要求那次读成功**。
改完之后三处用同一个词，整段自洽：
「**这次读还没回来过**」/「**还没有任何一次读回来过**」/「**之前已有读回来过**」。

**Task 8 到此定稿**（`src/stores/prompt.ts` + `src/stores/feedback.ts`，
共十轮，**运行时代码从第一轮起一行未动**——十轮全是注释）。

---

## Task 9：三个页面

**Files:**
- Modify: `src/pages/Settings.vue`
- Modify: `src/pages/IpProfile.vue`
- Modify: `src/pages/Studio.vue`

> **本节的代码块是「规格审查通过后的第一轮形态」。**
> 代码质量审查之后又改了 10 处（人设页的请求序号、预览卡五档、
> 设置页的复盘确认与其它周期、「重新读取」连带重读、档位收口、
> 在途保护、创作台的归属校验……）——
> **最终形态逐字见 `## Task 9 第二轮整改：代码质量审查` 一节**，
> 受影响的 Step 下面都有指引。

**这一步是「看得见」的部分**：版本与复盘不是藏在库里，
用户得能在界面上建、启用、看结论。

**Task 8 的 store 契约（三个页面都要按这个用）**：

| 成员 | 形状 | 口径 |
|---|---|---|
| `promptStore.loadVersions(ipId)` | `Promise<PromptVersion \| null>` | 返回**这个人设**的生效版本；读失败、被别的请求顶掉、或压根没有生效版本时给 `null` |
| `feedbackStore.load(ipId)` | `Promise<string \| null>` | 返回**这个人设**最近一条复盘的反馈指令；失败或被顶掉时给 `null` |
| `promptStore.versions` | `PromptVersion[]` | 当前人设的版本列表（**共享状态**，属于 `loadVersions` 最后一次成功读取的那个 `ipId`） |
| `promptStore.activeVersion` | `PromptVersion \| null` | 当前人设的生效版本（**共享状态**） |
| `promptStore.failed` / `feedbackStore.failed` | `boolean` | 上一次**读**失败 |
| `promptStore.loading` / `feedbackStore.loading` | `boolean` | 正在读 |
| `promptStore.loaded` / `feedbackStore.loaded` | `boolean` | **读回来过**（成功、失败、被别的请求顶掉都算——**一旦为真就再也不复位**）。区分「还没读」与「读了是空的」——第一次读回来之前，界面不能说「还没有版本」 |
| `promptStore.viewedIpId` / `feedbackStore.viewedIpId` | `number \| null` | **共享列表归属谁**：它是**最后一次读的那个 id**（`load` 一开始就设上，并**先把旧列表清空**）。**归属的凭据** |
| `feedbackStore.building` | `boolean` | 正在跑复盘 |
| `ipStore.activeVersion` / `ipStore.latestDirectives` | **只读** | 人设页递过来的**快照**，预览真正用的就是这个 |

**为什么 `loadVersions` / `load` 要「返回」数据**：三个页面共用**同一个** store 单例，
而「当前人设」在**人设页**是 `store.draft.id`、在**设置页与创作台**是 `ipStore.currentId`——
`ipStore.view()` 只改 `currentId`、**不动草稿**，两者会**分叉**。
共享字段（`versions` / `activeVersion`）只保证「**最后一次读的那个 ipId**」，
所以**要谁的版本，就用谁那次读的返回值**，别回头读共享字段。

**空状态的档位**（设置页那两张卡的标题栏，与 `src/pages/Publish.vue` 的
`emptyDescription` 一个路数）。**四档的顺序一个字没动**，
但**前面还多一档**——那一档是**页面**才知道的事：

| 条件 | 显示 | 为什么 |
|---|---|---|
| `!ipStore.currentId` | 还没有选中人设 | **一个读都发不出去**（`onMounted` 里 `if (!ipId) return`）⇒ `loaded` 永远是假 ⇒ 第三档的「正在读取…」会**一直**停在屏幕上，而**什么也没在读** |
| `loading` | 读取中 | 正在读 |
| `failed` | 读取失败 | 上一次读失败了（**不是**「没有」） |
| `!loaded` | 正在读取… | **还没读回来过**——这时说「还没有版本」是在断言「从来没有过版本」 |
| 其余 | 还没有版本 / 还没有复盘 | 读回来过了，确实是空的 |

**`loading` 排在 `failed` 前面**：重读在飞的时候，上一轮的 `failed` 可能还是真的，
界面这时应该说「读取中」——那一轮的结果还没回来，说「失败」是**过期**的结论。

**`!loaded` 那一档说「正在读取…」**：只要**有一个读在飞**，那句话就是真话；
`loaded` 一旦为真就再也不复位，那一档直接跳过。

**「还没有选中人设」那一档为什么不能省**：它是 store **判不了**的事
（人设的选中状态住在 `stores/ip.ts` 里），
所以只能由**页面**在四档**前面**先判。
（Task 8 那一轮定的四档，**四档本身一个字没改**。）

- [ ] **Step 1：改 `src/pages/IpProfile.vue`——预览要用生效版本**

**(a)** 顶部 import 加两行：

```ts
import { usePromptStore } from '../stores/prompt'
import { useFeedbackStore } from '../stores/feedback'
```

并在 `const store = useIpStore()` 后面加：

```ts
const promptStore = usePromptStore()
const feedbackStore = useFeedbackStore()
```

**(b)** 加一个「把版本与反馈指令递给 ip store」的函数：

（**代码质量整改轮又改过这一段**：加了页面本地的请求序号 `contextSeq`
与两道写回前的检查——最终形态见 `## Task 9 第二轮整改` 的 ②。）

```ts
/**
 * 把「生效版本」与「最近一条复盘的指令」递给 `ip` store。
 *
 * **预览要用它们**：`[约束]` 段用版本的字数区间与结构，
 * `[历史]` 段用版本的指令与复盘的指令。
 *
 * **用返回值，不要回头读 store 上的字段**：
 * `await` 之后、读字段之前，别的页面的请求可能刚好落地——
 * 那时 store 上的版本已经是**另一个人设**的了。
 * 返回值的口径是「**我这次要的**」，与共享状态无关。
 */
async function loadPromptContext() {
  const ipId = store.draft.id
  if (!ipId) {
    store.setPromptContext(null, null)
    return
  }
  const [version, directives] = await Promise.all([
    promptStore.loadVersions(ipId),
    feedbackStore.load(ipId),
  ])
  store.setPromptContext(version, directives)
  // **重排一次预览**：版本变了，预览的四段也要跟着变。
  store.schedulePreview()
}
```

**(c)** 把 `onMounted` 改成：

```ts
onMounted(async () => {
  await store.loadIps()
  // **不要无条件选默认人设**（理由同 `stores/ip.ts` 的 `ensureSelected` 注释）：
  // 那样会把用户切回最早建的那个人设，并冲掉**没保存的草稿**。
  await store.ensureSelected()
  await loadPromptContext()
})
```

**(d)** 把切换人设的那一行

```ts
function onSelect(value: string | number | null) {
  if (value == null) return
  void store.select(Number(value))
}
```

改成

```ts
function onSelect(value: string | number | null) {
  if (value == null) return
  void store.select(Number(value)).then(loadPromptContext)
}
```

**(e)** 把「切换人设后重新拉预览」那个 watch 改成：

```ts
// 草稿里的关键字段变了就重排预览（表单 onInput 已经调 schedulePreview，
// 这里覆盖「载入草稿」这条路径）
watch(() => store.draft.id, () => store.schedulePreview())
```

（**这一行不用改**——版本与反馈指令的加载由 `loadPromptContext` 负责，
草稿 id 变化时重排预览那条路径照旧。）

**(f)** 在「提示词实时预览」那张卡的标题上写清楚**预览用的是哪个版本**：

（**代码质量整改轮又改过这一段**：这里原来只按 `store.activeVersion` 显示，
后来收成**五档**（读取中 / 读取失败 / 正在读取… / 生效版本：{版本号} / 生效版本：暂无），
由 `versionHeader` 这个 computed 算——最终形态见 `## Task 9 第二轮整改` 的 ②。）

把

```html
    <n-card title="提示词实时预览（四段）" :bordered="false">
```

改成

```html
    <n-card title="提示词实时预览（四段）" :bordered="false">
      <template #header-extra>
        <n-text v-if="store.activeVersion" depth="3" style="font-size: 12px">
          生效版本：{{ store.activeVersion.version }}
        </n-text>
        <n-text v-else depth="3" style="font-size: 12px">生效版本：暂无</n-text>
      </template>
```

**(g)** 把「保存」与「新建」那两个函数改掉——
**上下文（生效版本与反馈指令）会过期**，不重载的话预览会用错的那一份：

把

```ts
async function onSave() {
  await store.save()
}

function onCreate() {
  store.createNew()
}
```

改成

```ts
async function onSave() {
  const ok = await store.save()
  // **存下来之后要重载上下文**：新建的人设是**新 id**，
  // 而上下文里可能还揣着**上一个人设**的版本与指令——
  // 预览会用错的那一份。
  if (ok) await loadPromptContext()
}

function onCreate() {
  store.createNew()
  // **新建时上下文要清空**：草稿的 id 是 0（还没存），
  // 但上下文里还揣着**上一个人设**的版本——
  // 新人设的预览会用错的那一份。
  // （`loadPromptContext` 看到 `draft.id` 为 0，就会递 `(null, null)`。）
  void loadPromptContext()
}
```

- [ ] **Step 2：改 `src/pages/Settings.vue`——加两块**

**(a)** 顶部 import 改一批（**`../api/client` 那行合成一行**——
原来只有 `withToast`，现在还要 `toastError` 与 `toastSuccess`，
**别写成两行同样的模块路径**）：

```ts
import { computed, onMounted, ref } from 'vue'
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
import { toastError, toastSuccess, withToast } from '../api/client'
import { useIpStore } from '../stores/ip'
import { usePromptStore } from '../stores/prompt'
import { useFeedbackStore } from '../stores/feedback'
import type { Settings } from '../types/models'
```

并在 `const failed = ref(false)` 后面加：

```ts
const ipStore = useIpStore()
const promptStore = usePromptStore()
const feedbackStore = useFeedbackStore()
```

**(b)** 加「复盘摘要」那一块的脚本：

（**代码质量整改轮又改过这一段**：复盘跑完补一句确认、
新增「其它周期」列表、新增 `versionSaving` 在途保护、
新增 `ipScopedState` 档位收口与 `loadIpScopedData` / `reloadAll`——
最终形态见 `## Task 9 第二轮整改` 的 ③～⑥。）

```ts
/**
 * 复盘周期。**空 = 最近 7 天**（后端自己算）。
 */
const digestPeriod = ref('')

/** 跑一次复盘。 */
async function onBuildDigest() {
  const ipId = ipStore.currentId
  if (!ipId) {
    toastError('先在「人设配置」里选中一个人设')
    return
  }
  // **转圈状态用 store 上的 `building`**：页面不再自己维护一份。
  // 两份状态迟早会有一份是旧的——按钮还在转圈，而请求早就结束了。
  await feedbackStore.build(ipId, digestPeriod.value.trim() || null)
}

/** 新建一个提示词版本。 */
const versionBody = ref('')
/**
 * 新建版本的参数（字数区间）。空 = 用默认的。
 *
 * **要写成「下限-上限」**：只给一个数字（`1500 字`）后端**猜不出上下限**，
 * 当作「区间没写清」，质检**不做字数检查**。
 */
const versionWordRange = ref('')
/** 新建版本的参数（结构模板）。空 = 用默认的。 */
const versionStructure = ref('')

/** 新建一个提示词版本（**不自动启用**）。 */
async function onCreateVersion() {
  const ipId = ipStore.currentId
  if (!ipId) {
    toastError('先在「人设配置」里选中一个人设')
    return
  }
  // **参数拼成 JSON 文本**：后端认的是一个 JSON 对象，
  // 两个字段都没填就不给 `spec`（后端会当成「用默认的」）。
  const spec: Record<string, string> = {}
  if (versionWordRange.value.trim()) spec.wordRange = versionWordRange.value.trim()
  if (versionStructure.value.trim()) spec.structure = versionStructure.value.trim()
  const ok = await promptStore.createVersion(
    ipId,
    versionBody.value,
    Object.keys(spec).length > 0 ? JSON.stringify(spec) : null,
  )
  if (!ok) return
  versionBody.value = ''
  versionWordRange.value = ''
  versionStructure.value = ''
  toastSuccess('提示词版本已新建，启用后才会生效')
}

/** 启用一个提示词版本。 */
async function onActivateVersion(id: number) {
  const ok = await promptStore.activate(id)
  if (!ok) return
  toastSuccess('已切换生效版本')
}

/**
 * 这一页要显示的那份复盘（**属于当前选中的人设**的那一份）。
 *
 * **共享状态会串**：复盘摘要住在共享的 store 里，
 * 它属于**最后一次读的那个 id**（`viewedIpId`）。
 * 没人被选中时，store 上挂着的可能是**上一个人设**的复盘——
 * 那是别人的东西，不许显示。
 *
 * **`viewedIpId` 就是归属的凭据**：`load()` 一开始就把 `viewedIpId`
 * 设成它要读的那个 id——**换人设时（`viewedIpId` 变了）先把旧列表清空**，
 * **同一个人设重读时列表先留着**（留着的也是这个人设的旧数据，
 * 不存在「摆着别人家的东西」这回事）。
 * 所以「`viewedIpId` 等于当前人设」时，列表里的就是这个人设的。
 */
const digestOfCurrentIp = computed(() =>
  ipStore.currentId != null && feedbackStore.viewedIpId === ipStore.currentId
    ? feedbackStore.latest
    : null,
)

/**
 * 这一页要列的那些版本（**理由同 `digestOfCurrentIp`**）。
 */
const versionsOfCurrentIp = computed(() =>
  ipStore.currentId != null && promptStore.viewedIpId === ipStore.currentId
    ? promptStore.versions
    : [],
)
```

**(c)** `onMounted` 改成：

（**代码质量整改轮又改过这一段**：现在走 `loadIpScopedData()`，
与「重新读取」同一个入口——最终形态见 `## Task 9 第二轮整改` 的 ⑤。）

```ts
onMounted(async () => {
  // **设置与密钥的读互不依赖**：并起来发，别串成两趟。
  await Promise.all([load(), loadKeyState()])
  // **要有人设被选中**：版本与复盘都是**按人设**分的，
  // 没有选中就不知道该列谁的。
  await ipStore.loadIps()
  await ipStore.ensureSelected()
  const ipId = ipStore.currentId
  if (!ipId) return
  await Promise.all([promptStore.loadVersions(ipId), feedbackStore.load(ipId)])
})
```

**(d)** 模板：在「模型密钥」那块之后、`<n-text v-if="health">` 之前，插入两块。

（**代码质量整改轮又改过这一段**：两张卡各补了「当前人设：xxx」、
档位标签与失败时的重试提示，复盘卡下面补了「其它周期」列表——
最终形态见 `## Task 9 第二轮整改` 的 ③、④、⑤、⑥。）

```html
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

**(e)** 把最后的

```html
    <n-text v-if="health" depth="3" style="display: block; margin-top: 12px">健康检查：{{ health }}</n-text>
```

挪到**两块新内容之后**（原来是它在最后，现在它还在最后就行——
上面两块插在它**前面**，所以这一行不用动）。

- [ ] **Step 3：改 `src/pages/Studio.vue`——显示这篇用的是哪个版本**

**(a)** 顶部 import 加：

```ts
import { usePromptStore } from '../stores/prompt'
```

并在其它 `use...Store()` 那一堆旁边加：

```ts
const promptStore = usePromptStore()
```

**(b)** 加一个「版本号」的计算属性：

（**代码质量整改轮又改过这一段**：加了归属校验
（`viewedIpId` 不等于当前人设时按「无」处理）——
最终形态见 `## Task 9 第二轮整改` 的 ⑦。）

```ts
/**
 * 当前这篇文章用的是哪个提示词版本（**只显示版本名**）。
 *
 * **`null` = 当时没有生效版本**：那篇文章是**没有版本**的时候生成的，
 * 显示成「无」比显示成空标签更清楚。
 *
 * **找不到就显示 `#id`**：版本列表没加载出来时（用户直接进了创作台）
 * 至少还能看出是哪一条，而不是一片空白。
 */
const promptVersionLabel = computed(() => {
  const id = art.current?.promptId
  if (!id) return '无'
  return promptStore.versions.find((v) => v.id === id)?.version ?? `#${id}`
})
```

（`art` 是 `useArticleStore()`，`art.current` 是当前那篇 `Article | null`——
`Article.promptId` 就是后端 `article.prompt_id` 那一列。）

**(c)** 加载版本：创作台也得知道版本名，所以**切人设时要把版本读回来**。

在 `Studio.vue` 里那个「换人设」的 watch 附近加：

```ts
/**
 * **版本名要靠列表才拿得到**：直接进创作台时列表是空的，
 * 标签会退化成「#12」——切人设时顺手读一次版本列表。
 */
watch(
  () => ipId.value,
  (id) => {
    if (id) void promptStore.loadVersions(id)
  },
  { immediate: true },
)
```

（`ipId` 是 `Studio.vue` 里现成的那个 computed（`art.current` 旁边那个
`const ipId = computed(() => ip.currentId)`）——**直接用它，不要另造一个**。）

**(d)** 在「质检」那张卡的上方加一行：

```html
        <!--
          **没有文章就不显示这一行**：「无」本来只该说「这篇文章当时没有生效版本」，
          没有打开任何文章时它会被读成另一件事——
          那是**拿一件事说成另一件**。
          （下面那张「质检」卡自己有「还没有质检报告」，够了。）
        -->
        <n-space v-if="art.current" align="center" style="margin-bottom: 8px">
          <n-tag size="small" type="info">提示词版本：{{ promptVersionLabel }}</n-tag>
        </n-space>
```

（**`v-if="art.current"` 不可省**：「正文」那张卡是**常驻**的
（它不挂在 `v-if="art.current"` 下面），所以这一行**没有文章时也会露出来**，
而「无」会被读成「这篇文章当时没有生效版本」——
**那是拿一件事说成另一件**。）

- [ ] **Step 4：跑类型检查与前端测试**

```bash
cd /d/work-ai/0401-lumen-Person-IP && pnpm exec vue-tsc --noEmit
cd /d/work-ai/0401-lumen-Person-IP && pnpm vitest run
```

期望：**退出码 0**，**全部前端用例全绿**。

- [ ] **Step 5：提交**

```bash
git add src/pages/Settings.vue src/pages/IpProfile.vue src/pages/Studio.vue
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
feat(web): 设置页加复盘摘要与提示词版本，人设页与创作台接生效版本
```

### 控制者预跑过类型检查（实现者照抄**不会**撞上类型错误）

控制器把上面三段代码（`Settings.vue` 的脚本 + 模板、`IpProfile.vue` 的脚本 + 模板、
`Studio.vue` 的 `computed` + 模板）**原样抄进三个探针组件**，
在**隔离的 tsconfig** 里跑 `vue-tsc --noEmit`：

```bash
pnpm exec vue-tsc --noEmit -p src-tauri/.mut/probe/tsconfig.json
```

结果：**退出码 0**（`src-tauri/.mut/probe/Probe.vue` / `Probe2.vue` / `Probe3.vue`）。

**第一次跑是红的**，值得记：探针里只写了 `v-if="feedbackStore.latest.topTopics?.length"`
那一段，**没有外层的 `v-if="feedbackStore.latest"`**，于是报
`'feedbackStore.value.latest' is possibly 'null'`（4 处）。

**教训**：`FeedbackDigest.topTopics` / `badTopics` 是 `string[] | null`
（`src/types/models.ts:325/327`，**全模型里唯二的 nullable 数组**），
模板里 `v-for` 遍历它们**要靠外层那个 `v-if` 把对象收窄**——
**那个 `v-if` 不能省**。省了它，`vue-tsc` 会拦下。

（**落地时外层那个 `v-if` 的对象换成了 `digestOfCurrentIp`**
——它才是收窄后的那个值，要求不变：`v-for` 遍历 `topTopics` / `badTopics` 时，
外层必须有 `v-if="digestOfCurrentIp"`。）

（另外记一句：**别拿印象当事实**——控制器原以为 Volar 的槽内容收窄不住，
实测**收得住**：`n-card` 的 `v-if` 能一路传到插槽里的 `v-for`。）

---

## Task 9 第一轮整改：规格漏看了控制流，三处补上

**提交**：`ef5e372`（实现）→ `3d1e36f`（收尾）→ `16d2fba`（`size` 那处）。
**门禁**：`vue-tsc` 退出码 0；**19 个测试文件 / 315 个用例全绿**。

**这一轮改的是规格本身**：下面三条**都是控制器写规格时漏看了控制流**，
由实现者在落地时发现并提出，控制器核过后**全部采纳**。
Task 9 的正文（上面的代码块）**已按落地后的样子改过一遍**，
这一节记的是「为什么与原来不一样」。

### ① 四档前面多一档「还没有选中人设」

**规格原来写的是四档**（`loading` → `failed` → `!loaded` → 空）。
**实现者发现那个前提不成立**：四档的第三档说「正在读取…」，
**只有在确实有一个读在飞的时候才是真话**；
而设置页的读是**按人设**发的，`onMounted` 里 `if (!ipId) return`——
**没有选中人设就一个读都发不出去** ⇒ `loaded` 永远是假
⇒ 第三档那句话会**一直**停在屏幕上，而**什么也没在读**。

**为什么 store 判不了**：有没有选中人设住在 `stores/ip.ts` 里，
`prompt` / `feedback` 两个 store **不知道**这件事，
所以那一档**只能由页面判**——排在四档**前面**。

**落地**：两张卡的状态行前面各加一条
`<n-text v-if="!ipStore.currentId" …>还没有选中人设</n-text>`。
**四档本身（顺序与四句文案）一个字没改。**

**顺带**：`src/stores/prompt.ts` 与 `src/stores/feedback.ts` 的 `loaded`
docblock 里那句「Task 9 要在设置页加的两张卡（复盘摘要、提示词版本）就是这个顺序」
**现在不够准**（少说了一档）⇒ 两个文件各补了一段说明（`3d1e36f`，**纯注释**）。

### ② 两个列表加归属校验：`digestOfCurrentIp` / `versionsOfCurrentIp`

**规格原来直接读共享字段**（`feedbackStore.latest` / `promptStore.versions`）。
**实现者指出那会串**：这两个字段住在**共享的 store** 里，
属于**最后一次读的那个 id**；没人被选中时，store 上挂着的可能是
**上一个人设**的复盘与版本——**那是别人的东西，不许显示**。

**落地**：加两个 computed，**只在 `viewedIpId` 等于当前人设时**才把共享列表交出去：

```ts
const digestOfCurrentIp = computed(() =>
  ipStore.currentId != null && feedbackStore.viewedIpId === ipStore.currentId
    ? feedbackStore.latest
    : null,
)
const versionsOfCurrentIp = computed(() =>
  ipStore.currentId != null && promptStore.viewedIpId === ipStore.currentId
    ? promptStore.versions
    : [],
)
```

**`viewedIpId` 为什么能当归属凭据**：`load()` 一开始就把它设成要读的那个 id，
**换人设时（`viewedIpId` 变了）先把旧列表清空**——所以「`viewedIpId` 等于当前人设」时，
列表里的就**确实是**这个人设的。

（**同一个人设重读时列表先留着**——留着的也是这个人设的旧数据，
不存在「摆着别人家的东西」这回事。**结论在两条路上都成立。**）

### ③ 创作台：没有文章就不显示版本号

**规格原来那行是常驻的**（「正文」那张卡**不**挂在 `v-if="art.current"` 下面）
⇒ 没有打开任何文章时，它也会显示「提示词版本：无」。
而「无」本来**只该**说「这篇文章当时没有生效版本」——
没有文章时它被读成了**另一件事**。

**落地**：给那个 `n-space` 加 `v-if="art.current"`；
**`promptVersionLabel` 本身不动**（文章在、但它当时没有生效版本时，
仍然显示「无」，那才是这一档该说的话）。

### ④ 控制器自己写错的一处：`<n-text size="small">`

`NText` **没有 `size` 这个 prop**（只有 `depth`；`size` 是 `NTag` 的）——
那 8 处 `size="small"` 会被 Vue 当成**普通 HTML 属性**落到根 `<span>` 上，
**什么效果都没有**：字一点没变小，还多了一个没意义的属性。
`vue-tsc` 拦不住，是因为仓库 tsconfig **没开 `strictTemplates`**。

**落地**：8 处全换成仓库现有的写法 `style="font-size: 12px"`；
`<n-tag … size="small">` **一处不动**（`NTag` **有** `size` prop）。

### ⑤ 归属凭据那句注释自己也订正了一处（**控制器查出来的**）

②落地后那段注释里有一句**全称话**：

```
 * 设成它要读的那个 id，并**先把旧列表清空**——
```

**「先把旧列表清空」只在换人设时成立**（`src/stores/prompt.ts:121-125`：
`if (viewedIpId.value !== ipId) { …; versions.value = [] }`），
**同一个人设重读时列表先留着**。
**结论没受影响**（两条路上列表里都是这个人设的），**但理由那句话说得比事实宽**。

**落地**：改成「**换人设时（`viewedIpId` 变了）先把旧列表清空**」，
并补一句「同一个人设重读时列表先留着（留着的也是这个人设的旧数据）」。
**只改注释，一行可执行代码没动**（`5c9ffea`）。

### 这一轮的教训

**规格给的「档位顺序」带着一个没说出口的前提**——
「有一个读在飞**或**已经读过」。
**前提没写出来，例外就藏在里面**：没选中人设时那个前提不成立，
而四档里**每一档**都会说错话。

**通用做法**：给状态机写档位之前，先把「**这个状态机由谁驱动**」写清楚
（这里是：按人设发的读，读不发得出去取决于**有没有选中人设**），
再逐档问一句「**这个前提在这一档成立吗**」。

**另一条**：**共享状态**在单页应用里天然会串——
展示之前必须问一句「**这份数据属于谁**」，
归属凭据要能从 store 里读出来（这里是 `viewedIpId`）。

---

## Task 9 第二轮整改：代码质量审查

**提交**：`5ace9d1`（实现）→ `17e6486`（一处文案订正）。

**这一轮是代码质量审查**（规格审查在上一轮已经 ✅ 通过，零问题）。
审查者给出 **1 条必须改 + 4 条建议改**；
控制器逐条复核后派实现者做了 **10 处**改动——
**不是照抄审查意见**：有几条是控制器复核时发现「审查者说得不准 / 没说全」，补上去的。

**这一轮改的全是「界面上的话怎么说准」，不是「功能对不对」**——
所以下面每一段都只列**最终形态的代码**（逐字来自仓库），
外加**为什么必须这样写**。

### ① 必须改的那一条：读失败与「压根没有」在界面上长成同一件事

**审查者说**：两个 store 的 `loadVersions` / `load` 在**读失败**与**被别的请求顶掉**时
**都返回 `null`**——返回值本身分不清这两种情况；
而人设页**无条件**把它写回 store，于是「读失败」在界面上
和「这个人设压根没有生效版本」长得**一模一样**。

**复核结论：成立**。但**修的位置不是「不写回」**——
写回 `null` 本身**是对的**：旧上下文属于**上一个人设**，留着就是串。
真正缺的是**界面那一档**：它必须按 store 暴露出来的 `failed` 说「读取失败」，
不许说「暂无」（说「暂无」是在断言「从来没有过生效版本」——
用户会以为版本丢了）。

**落地**：见 ②（预览卡头部收成五档）。

### ② 人设页：页面本地请求序号 + 预览卡头部五档

**为什么要有页面本地的序号**：store 里的序号守的是
「**store 内部**的后一次读顶掉前一次读」；
而人设页连着发**两个**请求（版本 + 复盘），用户快速切人设 A → B 时，
**A 那次读若后到**，会把 B 的上下文覆盖成 A 的（或 `(null, null)`）——
界面**不报错**，也不会自愈（预览里的「[约束]」「[历史]」悄悄退回默认）。
**store 的序号挡不住这一种**，所以页面自己再排一次。

```ts
/**
 * **读取上下文时的在途序号**（页面本地）。
 *
 * 只有**最后一次**读取允许把结果写回 `ip` store。
 * 理由见 `loadPromptContext` 的注释——
 * store 里的序号守不住「自己那次晚到」这一种。
 */
let contextSeq = 0
```

```ts
/**
 * 把「生效版本」与「最近一条复盘的指令」递给 `ip` store。
 *
 * **预览要用它们**：`[约束]` 段用版本的字数区间与结构，
 * `[历史]` 段用版本的指令与复盘的指令。
 *
 * **用返回值，不要回头读 store 上的字段**：
 * `await` 之后、读字段之前，别的页面的请求可能刚好落地——
 * 那时 store 上的版本已经是**另一个人设**的了。
 * 返回值的口径是「**我这次要的**」，与共享状态无关。
 *
 * **页面自己的请求序号**（`contextSeq`）：
 * 上面的返回值只挡得住「**store 上别人的字段**」，
 * 挡不住「**我自己那次读晚到了**」——
 * 用户快速切人设 A → B 时，A 那次读若后到，
 * 会把 B 的上下文覆盖成 A 的（或 `(null, null)`），
 * 界面**不报错**，也不会自愈（预览里的「[约束]」「[历史]」
 * 悄悄退回默认）。所以这里还要自己排一次序号。
 */
async function loadPromptContext() {
  const ipId = store.draft.id
  // **序号先取**：哪怕这次没有 id（新建草稿），
  // 也要把**上一次**那次读作废掉——否则它晚到时会把
  // 新草稿的上下文写成旧人设的。
  const seq = ++contextSeq
  if (!ipId) {
    store.setPromptContext(null, null)
    return
  }
  const [version, directives] = await Promise.all([
    promptStore.loadVersions(ipId),
    feedbackStore.load(ipId),
  ])
  // **两道检查，缺一不可**：
  // 1. `seq !== contextSeq`——**页面自己那次读晚到了**：
  //    用户已经切到别的人设，后一次读已经在飞。
  //    **store 里的序号守卫也管着这一种**：它把晚到的那次
  //    判成「被顶掉」，返回 `null`（不把旧数据塞进 store）。
  //    但**返回值分不清**「被顶掉」与「本来就没有」——
  //    页面分不出来，照样会把这个 `null` 写回，
  //    把**新人设**的上下文清空。所以页面要自己再排一次序号。
  if (seq !== contextSeq) return
  // 2. `store.draft.id !== ipId`——**人设已经变了**
  //    （草稿被换掉，而那次换没有带新的读取）。
  if (store.draft.id !== ipId) return
  // **读失败与被顶掉是两回事**：
  // 两个 store 的 `loadVersions` / `load` 在「读失败」与
  // 「被别的请求顶掉」时都返回 `null`——
  // 但**失败**是 store 暴露出来的（`promptStore.failed` /
  // `feedbackStore.failed`），**被顶掉**不是。
  // 所以**返回值本身说不清**是哪一种。
  //
  // **失败时照样清空上下文**（写回的就是 `null`）：
  // 旧上下文属于**上一个人设**，留着就是串。
  // 界面那一档不在这里管——`versionHeader` 按 store 的 `failed`
  // 显示「读取失败」，**不对用户说「暂无」**。
  //
  // **`failed` 为假而返回值是 `null`**：要么这个人设
  // **确实没有生效版本**（正常状态），要么这次读被顶掉了——
  // 两种情况写回 `null` 都是对的。
  store.setPromptContext(version, directives)
  // **重排一次预览**：版本变了，预览的四段也要跟着变。
  store.schedulePreview()
}
```

**预览卡头部的五档**（与设置页那两张卡**同一个口径**）：

```ts
/**
 * 预览卡头部那一行（**五档**）。
 *
 * **档位与文案照设置页那两张卡的口径**
 * （`src/pages/Settings.vue` 的 `ipScopedState`）：
 * 读取中 / 读取失败 / 正在读取… / 生效版本：{版本号} / 生效版本：暂无。
 *
 * **为什么不加「还没有选中人设」那一档**：那一档是**页面级**的
 * （有没有选中人设 store 不知道），而预览卡只出现在
 * 正在编辑的某个人设的表单里——**新建草稿**（`draft.id` 为 0）
 * 另算一档（那时压根没有读可发）。
 */
const versionHeader = computed<{ kind: 'tag' | 'text'; text: string; type?: 'warning' }>(() => {
  const draftId = store.draft.id
  // **新建草稿还没有 id**：没有读可发，也没有生效版本可显示。
  if (!draftId) return { kind: 'text', text: '生效版本：暂无' }
  // **归属校验**：版本是每个人设各自的空间，归属凭据是 `viewedIpId`。
  // store 上的那份状态**不是**这个草稿的，就不许拿它当答案
  // （切人设时那一下，旧人设的版本会挂在新人设的表单上）。
  if (promptStore.viewedIpId !== draftId) return { kind: 'text', text: '生效版本：暂无' }
  if (promptStore.loading) return { kind: 'text', text: '读取中' }
  // **读失败不许说「暂无」**：库里其实可能有版本，
  // 说「暂无」是在断言「从来没有过生效版本」——用户会误以为版本丢了。
  if (promptStore.failed) return { kind: 'tag', text: '读取失败', type: 'warning' }
  if (!promptStore.loaded) return { kind: 'text', text: '正在读取…' }
  if (store.activeVersion) {
    return { kind: 'text', text: `生效版本：${store.activeVersion.version}` }
  }
  return { kind: 'text', text: '生效版本：暂无' }
})
```

```html
    <n-card title="提示词实时预览（四段）" :bordered="false">
      <template #header-extra>
        <!--
          **五档**：读取中 / 读取失败 / 正在读取… / 生效版本：{版本号} / 生效版本：暂无。
          （口径见 `versionHeader` 的注释。）
          「读取失败」那一档**不说「暂无」**——库里其实可能有版本，
          而这一页没有刷新按钮，所以也不许诺一个不存在的按钮。
        -->
        <n-tag
          v-if="versionHeader.kind === 'tag'"
          :type="versionHeader.type ?? 'default'"
          size="small"
        >
          {{ versionHeader.text }}
        </n-tag>
        <n-text v-else depth="3" style="font-size: 12px">{{ versionHeader.text }}</n-text>
      </template>
```

### ③ 设置页：复盘跑完要给一句确认；旧周期也要看得见

**审查者说**：用户填一个**旧周期**跑复盘时，
新跑出来的那条**排在后面**（`latest` = `digests[0]` = 周期最新那条）——
**复盘真跑了、额度也真扣了，而卡片一个字都没变**。
用户只当白扣了一次额度。

**落地**：① 跑完给一句确认；② 把**其它周期**列出来（只列周期文本，不展开摘要）。

```ts
/** 跑一次复盘。 */
async function onBuildDigest() {
  const ipId = ipStore.currentId
  if (!ipId) {
    toastError('先在「人设配置」里选中一个人设')
    return
  }
  // **转圈状态用 store 上的 `building`**：页面不再自己维护一份。
  // 两份状态迟早会有一份是旧的——按钮还在转圈，而请求早就结束了。
  const ok = await feedbackStore.build(ipId, digestPeriod.value.trim() || null)
  // **成功要给一句确认**：复盘**每次都要过一次日额度闸门**，
  // 而界面上**不一定看得出变化**——
  // 卡片显示的是 `latest`（`digests[0]`，
  // 后端按 `period DESC` 排的**周期最新**那条）。
  // 填**旧周期**跑复盘时，新跑出来的那条周期更早，
  // **排在周期更晚的那条后面**：**已经有一条周期更晚的**时候，
  // 卡片一个字都没变（没有的话，那条自己就是最新，
  // 卡片显示的是它的**新内容**）。
  // 走**默认周期**（最近 7 天，含今天）时，那条是**周期最新**的
  // （**除非用户填过更晚的周期**），排在最前面，卡片**会**换成新的摘要。
  // 不说话的话，用户只当白扣了一次额度。
  //
  // **失败不用自己弹**：`withToast` 已经弹过错误了。
  //
  // **这句是中性提示**，不带冒号。
  if (ok) toastSuccess('复盘摘要已生成')
}
```

```ts
/**
 * 当前人设名下的**其它周期**（不含卡片上正展示的那一条）。
 *
 * **为什么要列出来**：卡片上展示的是 `latest`（= `digests[0]`，
 * 后端按 `period DESC` 排的**周期最新**那条）。
 * 用户填一个**旧周期**跑复盘时，新复盘排在后面——
 * 复盘真跑了、额度也真扣了，而**卡片一个字都没变**。
 * 把其它周期列出来，用户才看得见「刚才那条存在哪儿」。
 *
 * **归属校验一个字都不能少**（理由同 `digestOfCurrentIp`）：
 * `viewedIpId` 不是当前人设时，这份列表**不是**他的。
 */
const otherDigests = computed(() =>
  ipStore.currentId != null && feedbackStore.viewedIpId === ipStore.currentId
    ? feedbackStore.digests.slice(1)
    : [],
)
```

```html
      <!--
        **其它周期**：卡片上展示的是**周期最新**的那一条
        （`latest` = `digests[0]`，后端按 `period DESC` 排）。
        用户填一个**旧周期**跑复盘时，新跑出来的那条排在后面——
        复盘真跑了、额度也真扣了，而卡片一个字都没变。
        把其它周期列出来，用户才看得见「刚才那条存在哪儿」。
        （**只列周期文本**，不展开摘要。）
      -->
      <n-space v-if="otherDigests.length" vertical size="small">
        <n-text depth="3" style="font-size: 12px">其它周期</n-text>
        <n-text v-for="d in otherDigests" :key="d.id" depth="3" style="font-size: 12px">
          {{ d.period }}
        </n-text>
      </n-space>
```

### ④ 设置页：「重新读取」要把按人设的那两份也重读；读失败要给重试入口

**审查者说**：设置卡右上角那个「重新读取」原本**只重读后端配置**，
而版本与复盘挂在下面那两张卡上——那两张卡读失败时，
用户**没有别的入口**，只能整个页面刷新。

**落地**：① 「重新读取」连带重读；② 失败那一档旁边补一句重试提示。

```ts
/**
 * 读**按人设分**的那两份数据（提示词版本、复盘摘要）。
 *
 * **没有选中人设就不读**：这两份数据都是**按人设**分的，
 * 没有选中就不知道该读谁的——发了也是读别人家的。
 * （那一档在界面上是「还没有选中人设」，
 * 详见 `src/stores/prompt.ts` 的 `loaded` 注释里「为什么必须有那一档」。）
 *
 * **`onMounted` 与「重新读取」都走这里**。
 */
async function loadIpScopedData() {
  const ipId = ipStore.currentId
  if (!ipId) return
  await Promise.all([promptStore.loadVersions(ipId), feedbackStore.load(ipId)])
}

/**
 * 「重新读取」：**后端配置**与**按人设的那两份**一起重读。
 *
 * **为什么把按人设的那两份也带上**：设置卡右上角这个按钮
 * 原本只重读后端配置，而版本与复盘挂在下面那两张卡上——
 * 那两张卡读失败时，用户**没有别的入口**，只能整个页面刷新。
 */
async function reloadAll() {
  await Promise.all([load(), loadIpScopedData()])
}
```

```html
        <n-button size="small" @click="reloadAll">重新读取</n-button>
```

```ts
  if (failed) {
    return {
      kind: 'tag',
      text: '读取失败',
      type: 'warning',
      // **失败那一档要告诉用户怎么重试**：光挂一个标签，
      // 用户没法重试——那两张卡上都没有刷新按钮，
      // 入口是**页面右上角**那个「重新读取」。
      // （**别把这一句塞进标签里**：标签会被撑成好长一串。）
      hint: '点页面右上角的「重新读取」重试',
    }
  }
```

### ⑤ 设置页：两张卡的状态档收口成**同一个**页面内函数

**审查者说**：两个 store 的档位语义**必须完全一致**，
手抄两份迟早漂（顺序或文案差一个字，界面就开始说错话）。

**落地**：抽成 `ipScopedState`（五档，**顺序与文案一个字没动**），
两张卡各调一次。

```ts
/**
 * 两张卡共用的**状态档**（五档）。
 *
 * **档位顺序一个字都不能改**：
 * 「还没有选中人设」→ 读取中（`loading`）→ 读取失败（`failed`）
 * → 正在读取…（`!loaded`）→ 空。
 * 顺序背后的理由写在 `src/stores/prompt.ts` 与
 * `src/stores/feedback.ts` 的 `loaded` 注释里——**别在这里另讲一套**。
 *
 * **为什么抽成函数**：两个 store 的档位语义**必须完全一致**，
 * 手抄两份迟早漂（顺序或文案差一个字，界面就开始说错话）。
 *
 * **「还没有选中人设」是页面级的那一档**：有没有选中人设
 * store 不知道（人设的选中状态住在 `src/stores/ip.ts` 里）。
 *
 * @param loading    store 正在读
 * @param failed     上一次读失败
 * @param loaded     这个 store 问过了（成功、失败、被顶掉都算）
 * @param hasData    归属校验之后**有没有**数据
 * @param emptyText  没有数据那一档的文案
 */
function ipScopedState(
  loading: boolean,
  failed: boolean,
  loaded: boolean,
  hasData: boolean,
  emptyText: string,
): ScopedState {
  if (!ipStore.currentId) return { kind: 'text', text: '还没有选中人设' }
  if (loading) return { kind: 'text', text: '读取中' }
  if (failed) {
    return {
      kind: 'tag',
      text: '读取失败',
      type: 'warning',
      // **失败那一档要告诉用户怎么重试**：光挂一个标签，
      // 用户没法重试——那两张卡上都没有刷新按钮，
      // 入口是**页面右上角**那个「重新读取」。
      // （**别把这一句塞进标签里**：标签会被撑成好长一串。）
      hint: '点页面右上角的「重新读取」重试',
    }
  }
  if (!loaded) return { kind: 'text', text: '正在读取…' }
  // **有数据就不说话**：最后一档是「还没有…」，
  // 有数据时说它就是**假话**。文本给空串，模板据此不渲染。
  if (hasData) return { kind: 'text', text: '' }
  return { kind: 'text', text: emptyText }
}

/** 两张卡的状态档（形状见 `ipScopedState`）。 */
type ScopedState = {
  /** `tag` 渲染成标签，`text` 渲染成灰色小字。 */
  kind: 'tag' | 'text'
  /** 这一档的文案（空串 = 什么都不说）。 */
  text: string
  /** 标签的颜色（只有 `tag` 那一档用得上）。 */
  type?: 'warning'
  /** 标签旁边的小字（告诉用户怎么重试）。 */
  hint?: string
}

/** 复盘摘要那张卡的状态档。 */
const digestState = computed(() =>
  ipScopedState(
    feedbackStore.loading,
    feedbackStore.failed,
    feedbackStore.loaded,
    digestOfCurrentIp.value != null,
    '还没有复盘',
  ),
)

/** 提示词版本那张卡的状态档。 */
const versionState = computed(() =>
  ipScopedState(
    promptStore.loading,
    promptStore.failed,
    promptStore.loaded,
    versionsOfCurrentIp.value.length > 0,
    '还没有版本',
  ),
)
```

**两张卡还各补了一句「当前人设：xxx」**——
界面上原来**没有任何东西说这两张卡属于谁**：

```ts
/**
 * **当前人设的名字**（界面上指认「这是哪个人设的数据」）。
 *
 * **从 `ipStore.ips` 里找，不动 store 的契约**：那份列表是现成的
 * （`loadIps()` 读回来的），当前人设的名字就在里面。
 * 找不到就当没有——**不拿「未知」当「有名字」**。
 */
const currentIpName = computed(() => {
  const id = ipStore.currentId
  if (id == null) return null
  return ipStore.ips.find((p) => p.id === id)?.name ?? null
})
```

**两张卡的标题栏**（档位标签 + 「当前人设」 + 重试提示）：

```html
      <n-space align="center">
        <n-text strong>复盘摘要</n-text>
        <!--
          **指认一下这是谁的数据**：用户有多个人设时，
          界面上原来没有任何东西说这两张卡属于谁。
        -->
        <n-text v-if="currentIpName" depth="3" style="font-size: 12px">
          当前人设：{{ currentIpName }}
        </n-text>
        <!--
          **五档**（`digestState`）：档位顺序与文案见 `ipScopedState` 的注释。
          「读取失败」那一档**旁边补一句小字**告诉用户怎么重试——
          那两张卡上都没有刷新按钮，入口是**页面右上角**那个「重新读取」。
        -->
        <n-tag
          v-if="digestState.kind === 'tag'"
          :type="digestState.type ?? 'default'"
          size="small"
        >{{ digestState.text }}</n-tag>
        <n-text v-else-if="digestState.text" depth="3" style="font-size: 12px">
          {{ digestState.text }}
        </n-text>
        <n-text v-if="digestState.hint" depth="3" style="font-size: 12px">
          {{ digestState.hint }}
        </n-text>
      </n-space>
```

```html
      <n-space align="center">
        <n-text strong>提示词版本</n-text>
        <!-- **同样指认一下这是谁的数据**（理由同上面那张卡）。 -->
        <n-text v-if="currentIpName" depth="3" style="font-size: 12px">
          当前人设：{{ currentIpName }}
        </n-text>
        <!-- **五档**（`versionState`）：口径与 `digestState` 完全一致。 -->
        <n-tag
          v-if="versionState.kind === 'tag'"
          :type="versionState.type ?? 'default'"
          size="small"
        >{{ versionState.text }}</n-tag>
        <n-text v-else-if="versionState.text" depth="3" style="font-size: 12px">
          {{ versionState.text }}
        </n-text>
        <n-text v-if="versionState.hint" depth="3" style="font-size: 12px">
          {{ versionState.hint }}
        </n-text>
      </n-space>
```

**`onMounted` 也改成走 `loadIpScopedData`**（与「重新读取」同一个入口）：

```ts
onMounted(async () => {
  // **设置与密钥的读互不依赖**：并起来发，别串成两趟。
  await Promise.all([load(), loadKeyState()])
  // **要有人设被选中**：版本与复盘都是**按人设**分的，
  // 没有选中就不知道该列谁的。
  await ipStore.loadIps()
  await ipStore.ensureSelected()
  await loadIpScopedData()
})
```

### ⑥ 设置页：新建版本 / 启用版本要挡连点

**审查者说**：这两个动作**都是写操作**，而它们的请求**不是幂等的**——
版本名是 `v{count+1}` 算出来的（非原子），
连点两下**可能真的建出两条**，而两条还可能撞名。
「生成复盘」有 store 上的 `building` 挡着，这两个没有。

**落地**：页面自己维护一份 `versionSaving`（**不改 store 的对外契约**），
按钮转圈 + 禁用。

```ts
/**
 * **正在新建或启用版本**（在途保护）。
 *
 * **为什么页面自己维护这一份**：这两个动作**都是写操作**，
 * 而它们的请求**不是幂等的**——版本名是 `v{count+1}` 算出来的，
 * 非原子：连点两下**可能真的建出两条**，而两条还可能撞名。
 * 「生成复盘」有 store 上的 `building` 挡着，这两个没有。
 *
 * **不改 store 的对外契约**：这里只是页面上的在途标记，
 * store 那边不用多一个字段。
 */
const versionSaving = ref(false)
```

```html
          <!--
            **在途保护**：`versionSaving` 期间按钮转圈并禁用——
            连点「新建版本」会**真的建出两条**，而版本名是
            `v{count+1}` 算出来的（非原子），两条还可能撞名。
          -->
          <n-button
            type="primary"
            :loading="versionSaving"
            :disabled="versionSaving"
            @click="onCreateVersion"
          >新建版本</n-button>
```

```html
          <!-- **在途保护**：同「新建版本」（`versionSaving`）。 -->
          <n-button
            v-if="!v.isActive"
            size="small"
            :loading="versionSaving"
            :disabled="versionSaving"
            @click="onActivateVersion(v.id)"
          >启用这个版本</n-button>
```

### ⑦ 创作台：版本标签要加归属校验

**审查者说**：版本列表住在**共享的** store 里，它属于**最后一次读的那个人设**
（`viewedIpId`）——别人读过的列表会顶掉当前人设的那份。
拿它当答案就是**串人设**。

```ts
/**
 * 当前这篇文章用的是哪个提示词版本（**只显示版本名**）。
 *
 * **`null` = 当时没有生效版本**：那篇文章是**没有版本**的时候生成的，
 * 显示成「无」比显示成空标签更清楚。
 *
 * **找不到就显示 `#id`**：版本列表没加载出来时（用户直接进了创作台）
 * 至少还能看出是哪一条，而不是一片空白。
 *
 * **归属校验（现在要这一层）**：版本列表住在**共享的** store 里，
 * 它属于**最后一次读的那个人设**（`viewedIpId`）——
 * 别人读过的列表会顶掉当前人设的那份。
 * 归属凭据就是 `viewedIpId`：它不等于当前人设时，
 * 手上那份列表**不是**这篇文章所在人设的，
 * 拿它当答案就是串人设 ⇒ 那一档按「没有生效版本」处理。
 */
const promptVersionLabel = computed(() => {
  const id = art.current?.promptId
  if (!id) return '无'
  if (promptStore.viewedIpId !== ipId.value) return '无'
  return promptStore.versions.find((v) => v.id === id)?.version ?? `#${id}`
})
```

### ⑧ 两个 store 的注释改成现在时（**纯注释，零运行时改动**）

`src/stores/prompt.ts` / `src/stores/feedback.ts` 的注释里
还留着「**Task 9 要在设置页加的两张卡……**」「**Task 9 做出来之后……**」
和「**前瞻**：……」——**Task 9 已经做出来了**，那些句子是**过期的话**。
改成现在时（「设置页那两张卡……」「做完之后……」）。

**这两个文件是 `Create:` 块**，改完注释后跑一次
`python tools/sync_plan_code.py <plan>`（写模式）把计划里的块重同步，
`--check` 必须退出码 **0**。

### 没让改的一条（理由留档，免得又被提出来）

- **创作台进页面时重拉一次版本列表**：审查者把这条列成「可选项」。
  **本轮不做**——创作台已经有 `watch(() => ipId.value, …, { immediate: true })`
  在切人设时读版本列表；**直接进创作台**时列表为空，标签退化成「#12」，
  但**那一档本来就是「读不出来就显示 `#id`」的既定口径**，不是错。
  真要改就是**多发一次请求**，而收益只是把「#12」变成「v2」。

### 这一轮的教训

**「返回值是 `null`」不等于「没有数据」**——
共享 store 的读接口有**三种**都给 `null` 的情形
（失败 / 被顶掉 / 本来就没有），
**返回值本身分不清**，只有 store 暴露出来的 `failed` 能分。
**所以「读失败」那一档只能由 `failed` 驱动**，
而「写回 `null`」这件事**是对的**（旧上下文属于上一个人设）。

**另一条**：**页面自己维护的那一份在途状态是有必要的**——
`building` 挡得住「生成复盘」，因为它幂等；
「新建版本」**不幂等**（`v{count+1}` 非原子），
连点会**真的建出两条**。**幂等与否**决定要不要挡。

### 复审：第二轮代码质量审查（✅ 通过）

上面那一轮改完之后，**又跑了一轮代码质量审查**（**同一个审查者、同一套标准**）。
这一轮**没有必须改的**——**结论是「通过」**。

**审查者给了 3 条建议改**（**全是注释级**，不动运行时行为）：

1. **`src/pages/IpProfile.vue`**：那段注释说「store 里的 `seq` 守卫挡不住这一条……
   而这里前后两次读**打的是同一个人设**，store 那边都算数」——
   **后半句是假的**（store 的序号**照样管着这一种**），
   而且**和它上面那一行自相矛盾**。
   → 改成说准的话：store 的序号把晚到的那次判成「被顶掉」并返回 `null`，
   但**返回值分不清**「被顶掉」与「本来就没有」，页面分不出来，
   所以**页面要自己再排一次序号**。
2. **`src/pages/Settings.vue`**：那段注释说「界面上『卡片一个字都没变』……
   **尤其如此**」——**在默认周期那一种情况下是假的**：
   走默认周期时，新跑出来的那条**就是周期最新**的，
   排在最前面，**卡片是会换的**。
   → 改成说准的话：**已经有一条周期更晚的**时候卡片才一个字没变；
   没有的话，那条自己就是最新，卡片显示的是它的**新内容**。
3. **`src/stores/prompt.ts`**：注释里还留着「**Task 9** 的**提示词版本**那张卡」——
   **计划书的编号漏进了产品代码**。→ 改成「设置页那张**提示词版本**卡」。

**另外实现者自己又找出并改了 1 处过时注释**
（`src/stores/__tests__/feedback.test.ts` 里把 `:disabled` 记在了按钮上，
其实它挂在**旁边那个周期输入框**上）——**它没有自己改这条，而是报了给控制器**，
控制器改的（`b369e10`）。

**两条观察：不改，理由留档**：

- **`IpProfile.vue` 归属不符那一支说「暂无」**——
  那一支要成立得**同时有两个人设**，而当前数据只有一个人设，**够不着**；
  将来有了第二个人设，它的文案是「生效版本：暂无」——
  **「读取失败」那一档另有 `failed` 驱动**，两者不冲突。
- **预览卡头部用的是 ip-store 上的快照**——
  拿真机探针量过：头部**从「卡还没渲染」直接跳到「生效版本：v1」**（t = 39 ms），
  **中间没有画过错的标签**。
  换成 `promptStore.activeVersion` 反而会让**头部与预览里的 `[历史]` 段对不上**
  （那两处读的是**不同的 store**），**那是拿一个不同步换一个同步不上**。

**复审之后门禁重跑了一遍**（见下面「门禁」那张表；Rust 侧仍然零改动）。

### 门禁

| 门禁 | 结果 |
|---|---|
| `pnpm exec vue-tsc --noEmit` | 退出码 **0** |
| `pnpm exec vitest run` | **19 个文件 / 315 条全过** |
| `python tools/sync_plan_code.py <plan> --check` | 退出码 **0** |

**Rust 侧这一轮零改动**（改的全是前端），所以 Rust 门禁沿用 Task 9 之前的结论。

---

## Task 10：验收

**这一任务不改代码**：跑门禁、看真机、登记文档。

- [ ] **Step 1：Rust 门禁**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1
cd src-tauri && cargo clippy --all-targets -j 1 -- -D warnings
```

**一次只跑一个 cargo**（并行会撞 os error 1455：页面文件太小）。
**看退出码，别看 `tail` 的退出码**：

```bash
cd src-tauri && cargo clippy --all-targets -j 1 -- -D warnings > /tmp/clippy.log 2>&1; echo "exit=$?"
```

期望：`exit=0`。

> **会看到一条 manifest 警告**：`warning: unused dependency 'tokio-cron-scheduler'`。
> **那是 cargo 的 manifest lint，不是 rustc 的 lint**——**不走 `-- -D warnings`**，
> 所以**退出码仍是 0**，**不挡门禁**。它是 S4 留下的（S7 没碰 `Cargo.toml`），
> 已登记进 Step 5 的推迟项表。

- [ ] **Step 2：前端门禁**

```bash
cd /d/work-ai/0401-lumen-Person-IP && pnpm exec vue-tsc --noEmit
cd /d/work-ai/0401-lumen-Person-IP && pnpm vitest run
```

期望：**两个都是退出码 0**。

- [ ] **Step 3：计划书与仓库逐字一致**

```bash
cd /d/work-ai/0401-lumen-Person-IP && python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s7-digest-prompt.md --check; echo "exit=$?"
```

期望：`exit=0`。

- [ ] **Step 4：真机跑一遍**

```bash
cd /d/work-ai/0401-lumen-Person-IP && pnpm dev
```

按顺序做这四件事，**每一步都要看见界面真的变了**：

1. **人设页**：切到「人设配置」，看「提示词实时预览」那张卡——
   没有版本时，历史段应显示「暂无（这是第一次生成，还没有复盘反馈）」与
   「暂无（还没有启用提示词版本）」**两行**。
2. **设置页 → 提示词版本**：**先看一眼标题栏那行**——
   应该是「还没有版本」（**不是**「读取失败」）。
   这条验的是「读到了、确实是空的」与「读失败」的区分：
   第一次读回来之前显示的是「正在读取…」，**不是**「还没有版本」。
   然后填一条指令「开头直接给结论」，
   点「新建版本」→ 列表里出现 `v1`；再点「启用这个版本」→
   它变成「生效中」。
3. **回人设页**：历史段的第二行应变成「生效版本指令：开头直接给结论」。
   **这一步是 S7 的验收点**——版本真的接进了提示词。
4. **设置页 → 复盘摘要**：**先看一眼标题栏那行**——应该是「还没有复盘」
   （**不是**「读取失败」）。然后点「生成复盘」。
   - 库里没有发布记录 → 报「这段时间里没有发布记录，先发布几篇再来复盘」，
     **且不扣额度**（任务中心里不该多出一条调用）；
   - 有发布记录 → 跑完后出现一条复盘摘要，`summary` 与 `directives` 有内容。

**再回到人设页**：历史段的第一行应变成「上一周期反馈指令：{directives}」。

- [ ] **Step 5：更新总览计划书**

在 `docs/superpowers/plans/` 里那份总览计划书的**切片地图**里，
把 S7 那一行的状态从「未开始」改成「已完成」，
并把**推迟项**登记进去：

| 推迟项 | 为什么这轮不做 |
| --- | --- |
| `feedback_digest` 加 `updated_at` 列 | 要写迁移 006；`001_init.sql` 已定稿 |
| 提示词版本可删除 | 版本一旦启用过就该留着，否则「回滚」没得回 |
| 老库里 `published_at` 格式不对的记录 | 静默落选（查不到就不算进周期）；补一条迁移清洗是另一件事 |
| `trim` 去重 / 选区改写同类 trim | 与本切片无关，且 `JOB_GENERATE` / `JOB_REWRITE` / `BUDGET_USAGE_LABEL` 的归属本切片只做了记录没动 |
| 提示词版本的 `body` 与 `spec` **没有长度上限** | 两者都会原样进提示词（`body` 进 `[历史]` 段，参数覆盖字数区间与结构），超长会撑爆上下文。`domain/ip_profile.rs` 的 `validate` 已经给所有进提示词的字段定了上限（如 persona 500 字），版本这一处**本切片没做**——加上限要同时改前端表单提示与验收口径，是独立一件事 |
| 质检备注里有**三套说法**（「未设定」/「没写清」/「未做字数检查」） | 第四轮整改把用户可见文案改成了「字数区间没写清，未做字数检查」，但 `domain/qc.rs` 的几处注释与 `models.rs` 的文档里仍用「未设定」，读起来像两套口径。**语义上不冲突**（「没定下来」包含「写反了 / 只给一个数字」），但统一一下更好——等「字数区间写法校验」那条做掉时一起收拾 |
| 质检的**结构判据仍按默认结构**（≥3 小节 + 结尾互动段） | 版本自定义了结构模板时，**质检不跟着判**——自由文本的结构没法机器判定。要跟就得把结构模板改成可判定的格式（如「小节数：4」） |
| `QualityReport.words_ok` **没有配套的 `words_checked`** | 字数区间未设定时 `words_ok` 按「合格」算——**「没查过」与「查过了且合格」在这个字段上分不开**。仓库里 `persona_ok` / `persona_checked` 有三档，字数这里只有两档。加字段是改契约（前端也要跟着改） |
| 用户自填的**字数区间写法没校验** | 只给一个数字（如「1500 字」「1500 字以上」）时 `parse_word_range` 猜不出上下限 → 当作「区间未设定」，质检**不做字数检查**（宁可不做，也不拿猜出来的 `(1500, 1500)` 把好稿子判成残缺、还写出「区间是 1500-1500 字」这种自相矛盾的断言）。要在**建版本时**校验写法并给格式示例，得先定死「哪些写法算合法」——那是产品决定 |
| 版本命名 `v{count+1}` **不是原子的** | 两个人设同时建版本时可能算出同一个序号（先查数量再插入，中间有缝）。本切片没做版本改名，也没有唯一约束 |
| `ip_id` 不存在时**报「没有发布记录」** | 复盘命令查不到这个人设时说的是「这段时间里没有发布记录」——**人设不存在**与**没有发布记录**是两种事，现在混成了一句 |
| `tools/sync_plan_code.py` **在「块首行对不上」时会静默跳过** | 它只在「代码块首行 == 仓库文件首行」时才替换或比对，首行对不上就 `continue`——`--check` 照样打印「全部一致」、退出码 0，**块其实是旧的**。Task 6 第二轮就踩过这个坑（`94ebbf4` 那次提交声称同步过，其实没同步）。本切片只**绕过去了**（把块首行改成仓库的首行再同步，再用 `verify_create_block.py` 逐字比对），**没改脚本本身**——改它要动 `tools/`，不在本切片范围 |
| `generate_article` / `regenerate_section` **没有做成 `R: Runtime` 泛型命令** | 它们的第一个参数是 `tauri::AppHandle`（即 `AppHandle<Wry>`），而 **`AppHandle<Wry>` 没有实现 `CommandArg<'_, MockRuntime>`**——注册进 mock 的 `generate_handler!` 会编译报错（E0277）。所以 Task 6 的 IPC 契约测试**只能查 `tauri::command_metadata!` 算出来的参数键表**，发不出真的 invoke。改成 `pub async fn generate_article<R: Runtime>(app: tauri::AppHandle<R>, …)` 就能发真的 invoke，但那是**生产代码改动**（还要看 `tauri::command` 对泛型参数的支持），本切片不做——登记为独立一件事 |
| `tokio-cron-scheduler` **是个没用的依赖** | S4（`2586815`）加进来的，**全仓库一处都没用**（`src-tauri/src` 与 `src-tauri/tests` 里搜不到 `cron`）。`cargo clippy --all-targets -j 1 -- -D warnings` 会报一条 manifest 警告「unused dependency `tokio-cron-scheduler`」——但那是 **cargo 的 manifest lint，不是 rustc 的 lint**，**不走 `-- -D warnings`**，所以**退出码仍是 0**，**不挡门禁**。删它要动 `Cargo.toml` 与 `Cargo.lock`、触发整仓重编，**不在本切片范围** |
| `stores/ip.ts` 的 `refreshPreview()` **缺请求序号保护** | 同仓的 `stores/prompt.ts`（`versionsSeq`）、`stores/feedback.ts`（`digestsSeq`）、`stores/material.ts`（`materialsSeq`）、`stores/ip.ts` 自己的 `select()`（`selectSeq`）都有，唯独预览这条没有。**后果**：保存或切人设时，`store.save()` 内部排的那次预览（带**旧**上下文）如果**后到**，会覆盖 `loadPromptContext()` 排的那次（带**新**上下文）——界面看上去正常，只是四段预览里的「约束」与「历史」是**旧的**，**没有任何报错**。**窗口**：`schedulePreview()` 是 300ms 防抖，两次读（`loadVersions` + `load`）加起来 **< 300ms** 时甲被乙清掉、没有竞态（常态）；**> 300ms** 才碰得到。修它要给 `refreshPreview` 加一个 `previewSeq`（只有最后一次响应能写 `preview`），要改 `src/stores/ip.ts`——本切片 Task 9 只许改三个 `.vue`，**不在本切片范围** |
| 提示词版本列表**按 id 升序**（最旧在前），新建的排在**最后** | `domain/prompt_version.rs` 的列表是 `ORDER BY id ASC`——版本多了以后，**刚建的那条在页面最下面**（而用户刚做的动作正是「新建」），「生效中」那个标签也可能落在视线之外。**复盘列表反过来**（`period DESC`，最新的在最前），两张列表的顺序口径**不一样**。要么后端改成 `id DESC`，要么前端列表倒着渲染（前端改更省事，也不影响别的调用方）——**S7 未做**：那要改 `domain/prompt_version.rs` 的排序口径并同步前端，属于独立一件事 |
| 复盘列表按周期**文本**排序，不是按**周期的结束日期** | `domain/feedback.rs` 的列表是 `ORDER BY period DESC, id DESC`——`period` 存的是「起~止」一段文本，**字典序排出来的其实是起始日期**。真机上两条并存的复盘就撞上了：`2026-12-05~2026-12-25`（**结束更早**）排在 `2026-12-01~2026-12-29`（**结束更晚**）**前面**，卡片展示的是**结束更早**的那条。要「最新一条」按**结束日期**排，得把周期**结束日单独存一列**再排，或改成按 `created_at DESC`（最新跑的那条在最前）——前者是改表结构、后者是改排序口径，S7 都不做 |

- [ ] **Step 6：写收尾报告**

在 `docs/superpowers/` 下写一份本切片的收尾报告，写清楚：

- 做了什么（S7 的三个交付物：复盘摘要、提示词版本、版本切换）；
- 门禁结果（Rust 用例数、前端用例数、`vue-tsc`、`clippy`、`sync_plan_code --check`）；
- **推迟项**（上面那张表）；
- **下一个切片**：S8。

- [ ] **Step 7：提交**

```bash
git add docs/superpowers/plans/
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
docs: S7 收尾——门禁结果、推迟项登记与切片地图更新
```

---

## 附：本切片的验收清单

跑完整个计划后，**这七条必须同时成立**：

1. **版本真的改变提示词**：`domain::prompt` 的
   `the_active_version_overrides_the_word_range_and_structure` 与
   `the_active_version_body_reaches_the_history_segment` 全绿，
   界面上的历史段第二行能看到「生效版本指令：…」。
2. **生成真的用了生效版本**：`commands::article` 的
   `the_generated_article_records_the_active_prompt_version` 全绿——
   **文章行里记着用的是哪一版**。
3. **复盘真的改变下一批**：`feedback::latest_directives` 的指令
   进了生成提示词的历史段第一行。
4. **回滚可用**：启用一个旧版本后，下一批文章回到那个写法。
5. **额度不被白白扣掉**：没有发布记录时点「生成复盘」，
   **不产生模型调用**，任务中心里不多一条记录。
6. **参数坏了看得见**：`spec` 拼错键名 → **报错**，
   不是静默退回默认值。
7. **版本与复盘按人设隔离**：A 人设的版本不会影响 B 人设。


---

## 收尾报告

- **做了什么**（S7 的三个交付物）：
  1. **复盘摘要**：`domain/llm_json.rs`（剥围栏、容错的 JSON 解析）+
     `domain/feedback.rs`（取周期内的发布数据与评论标签 → 交给模型 → 存摘要与指令）
     + 两条命令（`build_digest` / `list_digests`）
     + 前端 `src/stores/feedback.ts` 与设置页的「复盘摘要」卡。
  2. **提示词版本**：`domain/prompt_version.rs`（建版本 / 列版本 / 启用版本）
     + 三条命令（`list_prompt_versions` / `create_prompt_version` / `activate_prompt`）
     + 前端 `src/stores/prompt.ts` 与设置页的「提示词版本」卡。
  3. **版本切换**：启用即生效——`domain/prompt.rs` 按生效版本覆盖字数区间与结构，
     版本正文进生成提示词 `[历史]` 段的「生效版本指令」；
     复盘的指令进同一段的「上一周期反馈指令」；
     **文章行里记下用的是哪一版**（`prompt_version_id`）。

- **门禁**（都在本切片收尾时跑过，退出码全是 0）：
  - `cargo test -j 1`：**通过 855 条，失败 0 条**（18 个测试目标）；
  - `cargo clippy --all-targets -j 1 -- -D warnings`：退出码 **0**（只有一条 cargo manifest 级别的
    「unused dependency `tokio-cron-scheduler`」警告，**不是 clippy lint**，不影响退出码）；
  - `pnpm exec vue-tsc --noEmit`：退出码 **0**；
  - `pnpm exec vitest run`：**通过 315 条**（19 个测试文件）；
  - `python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s7-digest-prompt.md --check`：退出码 **0**。

- **真机**（`pnpm tauri dev` 起真窗口，用 CDP 连进 WebView 操作；清单第 4 步走了一遍，
  **模型服务用的是本地假 OpenAI 兼容服务**（`127.0.0.1:18080`）——
  真机上的 `http://192.168.18.14:11434` 连不上（S6 已记：curl 8 秒无响应，退出码 28）。
  **验完之后端点已改回 `http://192.168.18.14:11434/v1`，假服务已停。**
  这里照实写结果）：
  1. **人设页「提示词实时预览」**：头部那一行是「**生效版本：v1**」；
     `[历史]` 段里两行都在——「上一周期反馈指令：…」与「生效版本指令：开头直接给结论」。
  2. **设置页**：「复盘摘要」与「提示词版本」两张卡**都带「当前人设：测试人设」**。
  3. **复盘跑旧周期**：周期填 `2026-12-05~2026-12-25` → 跑完卡片换成**那一条**；
     「其它周期」里列着 `2026-12-01~2026-12-29`。
     **顺带撞出一条排序口径的问题**（已登记成推迟项）：卡片上那一条的**结束日期更早**
     （12-25 < 12-29）——`ORDER BY period DESC` 排的是**文本**，排出来的其实是**起始日期**。
  4. **「新建版本」连点**：两次点击间隔 **150 ms**（人手双击的量级）→ **只建出一条**（`v1` → `v1` + `v2`）。
     探针量到的实情是：点击后 **1 ms** 时按钮**就是 disabled 的**（在途保护真的在），
     **3 ms** 时请求**已经落定**（本地库太快）——所以落在窗口外的连点，
     是被后端「**提示词版本不能是空的**」兜住的（第一条成功后正文被清空），
     **照样不多建一条**。两条防线都在，但**在途保护那一条的窗口在本机只有几毫秒**。
  5. **「重新读取」**：点了之后两张卡照旧有数据（复盘摘要 + 版本列表），没报错。

- **推迟项**：登记处新增 **15 条**本切片产生的推迟项（含真机上撞出来的
  「复盘列表按周期文本排序」那条，以及复审提出的「注释里的断言说过头」那几条）。
  **S7 计划书 Task 10 Step 5 那张表**与**总览计划书的推迟项登记表**两边都登记了。

- **未做的**（照实列）：
  - **前端没有组件测试**（全局约定：vitest 是 `environment: 'node'`，jsdom 在本机装不上）——
    按钮的禁用、连点、toast、卡片的那几档空状态，**只能靠读代码 + 真机点**验，
    没有自动化回归。
  - **模型链路没用真模型验过**：真机上的 Ollama 连不上，
    摘要与指令**全部来自假服务**（它按固定 JSON 回）。
    验到的是「提示词 → JSON → 摘要/指令 → 入库 → 进生成提示词」这条链路通，
    **真模型会不会照格式回 JSON 没验**。
  - **真机上没跑一遍「生成文章」**：生成链路接生效版本
    （文章行记下用的是哪一版）**只有 Rust 单测覆盖**
    （`the_generated_article_records_the_active_prompt_version`）。
  - **真机上没点过「启用旧版本」**：数据里只有 `v1`（生效中）与 `v2`，
    没有**第三个**版本可供回滚——**回滚只验了单测**。
  - **真机数据只有一个人设**：版本与复盘「按人设隔离」**只有单测覆盖**；
    `IpProfile.vue` 里「归属不符」那一支在真机上**够不着**（要两个人设才成立）。
  - **「生成复盘」在「没有发布记录」时的那条路径**（报错且不扣额度）在真机上**没点**——
    库里一直有发布记录，那条路径只有单测覆盖。
  - **计划书自己的同步漂移**：「Task 9 第二轮整改」那一节的代码块是**手抄**的
    （没有 `Create:` 标记），**`sync_plan_code.py --check` 查不到它们漂移**——
    复审改完注释之后，那两块就不一致了（是另一个逐字包含的校验脚本查出来的）。
    已按仓库现形换掉，**那两处手抄块以后要单独用脚本验**，`--check` 不算。

- **终审之后又改的**（终审提出 → 已改 → 已过门禁；改完**整体重跑了一遍门禁**，
  上面那组数字就是重跑后的）：
  - **第一轮代码质量审查**：**1 条必须改 + 4 条建议改** → 派实现者改了 **10 处**，
    落在 `5ace9d1`（实现）与 `17e6486`（一处文案订正）。
  - **复审（第二轮代码质量审查）**：**✅ 通过，0 必须改**；**3 条建议改**（全是注释级）
    + 实现者自己额外找出的 **1 处**过时注释 → 落在 `d2e6c46` 与 `b369e10`。
    两条「观察」**决定不改**，理由留档在「Task 9 第二轮整改」一节里。
  - **文档侧**：这一节那两块**手抄**代码块的漂移（上面「未做的」最后一条）已修——
    换法是**从仓库文件里原样切出来**再写进计划书，**不手打**；
    校验办法是 `sync_plan_code.py --check` **之外另跑一遍「逐字包含」**的校验
    （那支脚本放在 `target/`，**不入库**，下一个切片照抄一份即可）。

- **下一个切片**：**S8（数据看板）**——平台对比与趋势图正确。
