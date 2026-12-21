# S5 发布回填 + 状态流转 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 一篇文章从 `draft` 走到 `published`：先「批准」，再把每个平台的发布链接与阅读/点赞/收藏/转发/涨粉**回填**进 `publish_record`；回填是**更新**不是追加（同一篇文章在同一平台永远只有一条记录、数值不重复累加）。发布管理页从占位做成真的。

**Architecture:** 沿用四层单向依赖（渲染层 → 命令层 → 领域层 → 基础层）。领域层新增 `domain/publish_record.rs`（回填写入 + 列表读取 + 平台值校验）与 `domain/article.rs` 里的**状态流转**（`draft → approved → published`，只进不退）；命令层新增 `commands/publish.rs`（3 个命令）。**本切片同时把「取消」从「失败」里分出来**（`task_run` 加 `cancelled` 状态）——「用户主动取消」显示成红色「失败」是本切片登记的推迟项，而取消语义必须与状态机一起定。

**Tech Stack:** Rust 2024（rusqlite 0.43 + r2d2 0.8、reqwest 0.13、tokio 1.54、serde_json）+ Tauri 2.13；Vue 3.5 + TS 6 + Naive UI 2.45 + Pinia 4 + vitest 5.1（`environment: 'node'`，**不写组件测试**）。**本切片不新增任何依赖。**

---

## 一、本切片已定的决策（不要再讨论，也不要改）

| 决策 | 结论 |
|---|---|
| 状态机 | `draft → approved → published`。**只进不退**：`approved` 之前不许回填发布；`published` 之后不许退回 `draft`。「已发布」由**回填发布记录**这个动作触发（人已经发出去了，库里的状态要跟上现实） |
| `article.status` 的取值 | **已经是 `String`**（`models.rs:195`），CHECK 约束（`001_init.sql:88`）**本来就包含** `'approved'` 与 `'published'` → **本切片不需要为它写迁移**。全仓库目前**没有任何代码写过这两个值**（只有 `domain/article.rs:581` 的测试写过 `'archived'`）——本切片是第一次 |
| `publish_record.platform` 用什么类型 | **保持 `String`**（`models.rs:451`）。那一列的取值清单以 `001_init.sql:100` 的 CHECK 为准；收紧成 `Platform` 会波及读库那一层（坏值要报错），留给将来扩平台时一起改（推迟项 P2-22 已登记） |
| 回填是插入还是更新 | **更新**。`INSERT ... ON CONFLICT(article_id, platform) DO UPDATE`——同一篇文章在同一平台**永远只有一条记录**，数值不重复累加（总览计划书 §唯一约束与 upsert 约定已写死这条） |
| 回填时把「没填的数值」怎么处理 | **覆盖成 0**。回填的是「这个平台截至此刻的累计数据」——用户把阅读数改小了就是改小了，不是「不填就保留旧值」。这与 `material` 的 last-non-null-wins **不同**，理由写进代码注释 |
| `task_run` 加 `cancelled` | **要迁移**（004）：SQLite 不能 `ALTER` 一个 CHECK 约束，只能重建表。**没有任何表外键引用 `task_run`** → 重建不牵动别处。迁移文件**不能自己写 `BEGIN`/`COMMIT`**——迁移执行器（`infra/db.rs:107`）已经把每个迁移文件包在一把 IMMEDIATE 事务里 |
| 「取消」的结果 | 任务行写 **`cancelled`**，**不是** `failed`。文案「生成已取消」留在任务行里；取消过的任务**不再**被算进失败数 |
| 「已受理的取消」还保不保结果 | **不保**。取消标记在**落库前**再查一次——现在只在拿到整篇之后查一次，落库前那一小段时间窗口里取消会被受理但结果照样留下。（**插库之后、任务行变终态之前**那个窄窗口仍会受理取消——见 §二 表尾那条推迟项） |
| 裸 SQL 往哪搬 | 搬进 `domain/test_support.rs`（新建）：**业务 SQL 归各实体模块，测试造数 SQL 归这一个模块**。`domain/**` 仍然一处 SQL 都不外泄，`commands/**` 与 `src-tauri/tests/**` 一处都不留 |
| 任务中心的轮询 | **任务中心页可见时每 5 秒轮询一次，页面切走就停**（`onUnmounted` 清掉定时器）。这是推迟项 P2-21 定的口径 |
| 前端 `hasChinese` | **收进 `src/api/client.ts`**（三处：`client.ts` / `stores/article.ts` / `stores/variant.ts`）——推迟项 P2-20 |

---

## 二、本切片要消掉的既有技术债（S4 复审登记在 S5 名下的）

总览计划书「推迟项登记（别忘）」里挂在 **S5** 名下的，本切片**全部处理**（除了标着「不改 / 今天不可达」的**五条**，见下表最后一行）。

| 债 | 处置 | 任务 |
|---|---|---|
| `src-tauri/tests/**` 里仍有裸 SQL | 搬进 `domain/test_support.rs`——给「造数据」配一个 domain 层的统一构造方式 | Task 2 / 3 |
| `domain/<实体>.rs` 的测试里有裸 SQL（造坏数据用） | 同上；「造坏数据」（坏 JSON、NULL 的尝试次数、昨天的时间戳）也收进 `test_support` | Task 2 |
| 终审 P1-7：已受理的取消可能仍保住结果 | 取消标记在**落库前**再查一次 | Task 6 |
| 终审 P1-9：用户主动取消的任务在任务中心显示成红色「失败」 | `task_run` 加 `cancelled` 状态（迁移 004）+ 任务行文案与配色分开 | Task 1 / 11 |
| 终审 P2-15：模型服务报错只给状态码 | 按状态码写一组中文文案（401/403 查密钥、402 讲余额、404 查模型名与端点、429 讲额度、5xx 讲稍后再试，其余走兜底分支），**每个状态码一条带独占关键词的文案**——跨分支换文案会被测试挡住；英文原文仍只进 `tracing` | Task 9 |
| 终审 P2-16：错误响应体原样进日志 | 日志只留**前 N 个字符**的摘要，不记整段响应体 | Task 9 |
| 终审 P2-17：`listening === mine` 守卫是死代码，用例名也不副实 | 删掉那行恒假的守卫；把用例改成它实际守的那条路径 | Task 12 |
| 终审 P2-20：`hasChinese` 抄了多份 | 收进 `src/api/client.ts`，三处都从那里取 | Task 10 |
| 终审 P2-21：任务中心不自动刷新 | 页面可见时每 5 秒轮询，切走就停 | Task 11 |
| 终审 P2-23：正文末尾的 Markdown 硬换行会被 trim 掉 | trim 改成**只去首尾换行、保留行尾空格**——**上游的 `split_title_content`（`domain/generate.rs`）与下游的 `parse_variant`（`domain/rewrite.rs`）两处都要改**：上游那处是真凶，只改下游等于什么都没改 | Task 7 |
| 平台改写写回时没有「文章已修改」的守卫 | 参照 `rewrite_section` 的选区陈旧比对：在写回事务里**逐字比对标题与正文**（不比 `updated_at`——它只有秒级精度），不一致就拒绝写回并提示「文章已修改，请重新发起改写」 | Task 7 |
| 命令层公共 helper 的归属 | `finish_task` / `write_task_result` / `write_task_result_with` / `emit_terminal_progress` / `create_generate_task` 搬进 `commands/job.rs`（`write_task_result_with` 是私有的，也一起搬）；`api_key` 搬进 `commands/settings.rs` | Task 8 |
| 命令层分片闭包里的 id 传递没有护栏 | 在 `commands/rewrite.rs` 的单元测试里断言**出口拿到的 `taskId`/`articleId`/`platform` 原样发出** | Task 8 |
| 质检面板右上角的标签不区分「未检查」 | **本切片不改**——S5 不动质检面板（挂在「下一个动质检面板的切片」） | — |
| 终审 P2-22：`Platform` 反序列化没有未知值兜底 | **今天不可达**——现在只写四个平台。S5 不扩平台 → 不改 | — |
| 终审 P2-24：日志护栏把 crate 名硬编码成 `tracing` | **不改依赖名就不必改**——本切片不动 `Cargo.toml` 的依赖名 | — |
| 任务中心里平台改写与整篇生成的 job 名相同 | **规格如此，不是缺陷**（共用配额桶） | — |
| 已受理的取消仍可能保住结果——插库之后、任务行变终态之前，取消仍会被受理，而文章已经落库 | **本切片不改**——要真正作废就得删掉刚落的文章（domain 层现在没有删除路径），代价太大；窗口只有几毫秒，且用户拿到的正是他想要的那篇文章。将来要做「取消即作废」时一起处理（先给 `domain/article.rs` 补删除路径） | — |
| 平台改写那条路（`commands/rewrite.rs`）用 `JOB_GENERATE` 写任务行、失败恒写 `STATUS_FAILED`，**既不消费也不清理取消标记**；而 `cancel_generate` 不按 job 过滤——改写任务被取消时，取消标记会**永久泄漏**在进程级集合里 | **本切片不改**——前端只在生成流程给取消入口，改写被取消暂时不可达；将来给改写加取消入口时要一并处理 | — |

**本切片新登记的两条推迟项**（「只去首尾换行」这条规则该有**一个**定义；
选区改写路径上还有**同类**的 trim 在吃行尾空格）登记在 **Task 13 Step 6**
的推迟项表里——它们是**本切片产生**的，不在 S4 复审的既有技术债里，
所以不列进上表。

---

## 三、全局约定（本切片所有任务都遵守）

1. **注释与文案里不许出现「IP」二字**（例外：`ip_id` / `ipId` / `ip_profile` / `IPC` / `IpProfile` 等标识符与技术术语，以及产品名「个人IP内容闭环系统」）。
2. **错误文案用半角冒号「: 」，进度文案用全角「：」**；一条消息里不许两种冒号并存；**中性/成功提示不用半角冒号**。
3. **SQL 只出现在 `domain/**`**（**测试里也不许直接写 SQL**）；`domain/**` **不许** `use tauri::`。
   - **本切片对这条做一处收窄**：业务 SQL 仍归各实体模块（`domain/article.rs` / `domain/task_run.rs` / …），**测试造数用的 SQL 统一归新建的 `domain/test_support.rs`**。它住在 domain 层，不外泄到 `commands/**`、不留在 `src-tauri/tests/**`——这条约定守的是「**业务 SQL 归 domain**」，不是「一个文件都不许有 SQL」。
   - **例外**：`infra/db.rs` 是数据库基建层，它**自己**的测试里用 SQL 是本分。
4. **插 SQL 不写 `created_at` / `updated_at`**（UPDATE 必须显式写 `updated_at`）。
5. **只用 pnpm**；`vue-tsc` 用 `pnpm exec vue-tsc --noEmit`；vitest 是 `environment: 'node'` → **不许写组件测试**。
6. **`cargo fmt` 不是门禁**；`cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings` 退出码必须 0。
7. **变异测试是硬门禁**：每条新测试都要做一次变异验证（改坏生产代码 → 那条测试必须红 → **用 `cp` 备份还原**，**不许 `git checkout --`** → 还原后绿）。**不许删断言让测试变绿**。
8. Git Bash 里跑任何 cargo 命令前先 `export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"`，并加 `-j 1`（**`-j 1` 必须写在 `--` 前面**）。**一次只跑一个 cargo。**
9. **一个实现者同时只能跑一个**（共享工作区，避免 `git add` → `index.lock` 竞争）；**审查者只读**。
10. 计划文档的**代码块**必须与仓库文件逐字一致：`python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s5-publish-record.md --check` 退出码 0。**只有 `Create:` 标记的文件参与同步**（写模式是**计划 ← 仓库**，仓库是唯一真相）；`Modify:` 文件的代码块**不会**自动同步（需手工保持一致）。
    - **标记的写法有讲究**：同步工具认的是 `- Create: \`路径\`` / `- Modify: \`路径\`` ——**前面那个 `- ` 必须有**。光秃秃一行 `Create: \`路径\``（没有 `- `）**工具认不出来**，代码块会挂到**上一个**标记头上，归属就错了。
    - **每个 `Create:` 文件只有**紧跟其后的第一块**参与同步**——那一块必须是**整个文件**（实现 + `mod tests` 一起），且**首行与仓库文件首行一致**。后面再出现的同路径代码块一律跳过（那是局部片段，整文件替换会把它们抹掉）。
    - **本计划书里凡是 `Create:` 的文件，代码块都已经是整文件**：`004_task_cancelled.sql`、`domain/test_support.rs`、`domain/publish_record.rs`、`tests/no_raw_sql.rs`、`commands/publish.rs`、`tests/publish_commands.rs`、`src/api/publish.ts`、`src/stores/publish.ts`、`src/api/__tests__/publish.test.ts`、`src/stores/__tests__/publish.test.ts`。
11. **迁移文件里不许写 `BEGIN` / `COMMIT`**——迁移执行器（`infra/db.rs:107`）已经把每个迁移文件包在一把 IMMEDIATE 事务里，自己再开事务会撞「不能在事务里开事务」。
12. **任务体（`run_*_job`）不许出现 `tauri::` 符号**——要用 `tokio::task::spawn_blocking`（只有命令层才用 `tauri::async_runtime::spawn_blocking`）。

---

## 四、文件地图

| 文件 | 动作 | 职责 |
|---|---|---|
| `src-tauri/migrations/004_task_cancelled.sql` | Create | 重建 `task_run` 表，把 `cancelled` 加进 `status` 的 CHECK |
| `src-tauri/src/domain/task_run.rs` | Modify | 加 `STATUS_CANCELLED` 与白名单 |
| `src-tauri/src/domain/test_support.rs` | Create | 测试造数的统一入口（SQL 集中在这里） |
| `src-tauri/src/domain/mod.rs` | Modify | 加 `pub mod test_support;` |
| `src-tauri/src/domain/article.rs` | Modify | 状态流转（`approve` / `mark_published`）、`save_variant` 的陈旧比对；`mod tests` 的裸 SQL 搬走 |
| `src-tauri/src/domain/publish_record.rs` | Create | 回填写入（upsert）+ 列表读取 + 平台值校验 |
| `src-tauri/src/domain/rewrite.rs` | Modify | trim 改成只去首尾换行（P2-23） |
| `src-tauri/src/domain/collector.rs` | Modify | `mod tests` 的裸 SQL 搬走 |
| `src-tauri/src/domain/ip_profile.rs` | Modify | `mod tests` 的裸 SQL 搬走 |
| `src-tauri/src/domain/source_config.rs` | Modify | `mod tests` 的裸 SQL 搬走 |
| `src-tauri/src/domain/mod.rs` | Modify | 加 `pub mod publish_record;` |
| `src-tauri/src/commands/publish.rs` | Create | 3 个命令（回填 / 列表 / 批准） |
| `src-tauri/src/commands/article.rs` | Modify | 5 个 helper 搬走；取消语义改成 `cancelled` |
| `src-tauri/src/commands/job.rs` | Modify | 接收 5 个 helper + 3 条测试 |
| `src-tauri/src/commands/settings.rs` | Modify | 接收 `api_key` |
| `src-tauri/src/commands/rewrite.rs` | Modify | import 跟着改；分片闭包的 id 传递 |
| `src-tauri/src/commands/mod.rs` | Modify | 加 `pub mod publish;` |
| `src-tauri/src/lib.rs` | Modify | 注册 3 个新命令 |
| `src-tauri/src/infra/llm.rs` | Modify | 状态码 → 中文文案；日志截断 |
| `src-tauri/src/models.rs` | Modify | `PublishRecord` 的输入形状 |
| `src-tauri/tests/model_defaults.rs` | Modify | 裸 SQL 搬走 |
| `src-tauri/tests/material_commands.rs` | Modify | 裸 SQL 搬走 |
| `src-tauri/tests/collect_pipeline.rs` | Modify | 裸 SQL 搬走 |
| `src-tauri/tests/publish_commands.rs` | Create | 发布命令的 IPC 契约测试 |
| `src-tauri/tests/no_raw_sql.rs` | Create | 裸 SQL 护栏（测试里不许直接写 SQL） |
| `src/types/models.ts` | Modify | `ArticleStatus` / `ARTICLE_STATUS_LABELS` / `PublishRecordInput` / `PublishRecordRow`；`TaskRun.status` 加 `cancelled` |
| `src/api/client.ts` | Modify | `hasChinese` 收进这里（改成 `export`） |
| `src/api/publish.ts` | Create | 发布相关 invoke 封装 |
| `src/stores/article.ts` | Modify | `hasChinese` 从 `client.ts` 取；加 `approveCurrent` |
| `src/stores/variant.ts` | Modify | `hasChinese` 从 `client.ts` 取；删作废分支里恒假的守卫 |
| `src/stores/publish.ts` | Create | 发布记录的状态 |
| `src/stores/task.ts` | Modify | `cancelled` 的显示口径 |
| `src/api/__tests__/publish.test.ts` | Create | 发布命令的 IPC 契约测试 |
| `src/stores/__tests__/publish.test.ts` | Create | 发布 store 的测试 |
| `src/pages/Publish.vue` | Modify | 发布管理页从占位做成真的 |
| `src/pages/Studio.vue` | Modify | 批准 / 已发布的状态流转按钮 |
| `src/pages/Tasks.vue` | Modify | 轮询（每 5 秒，页面可见时） |

---

## 五、任务清单

| Task | 内容 | 依赖 |
|---|---|---|
| 1 | 迁移 004 + `task_run` 的 `cancelled` 状态 | — |
| 2 | `domain/test_support.rs`：造数的统一入口 + domain 层裸 SQL 搬迁 | 1 |
| 3 | `src-tauri/tests/**` 的裸 SQL 搬迁 | 2 |
| 4 | `domain/publish_record.rs`：回填 upsert + 列表 + 平台校验 | 2、**5** |
| 5 | `domain/article.rs`：状态流转 `draft → approved → published` | 2 |
| 6 | `commands/publish.rs`：3 个命令 + 取消语义 | 4、5 |
| 7 | 「文章已修改」守卫（`save_variant` 的陈旧比对）+ trim 只去首尾换行（**上游**的 `split_title_content` 也在内） | 2、5 |
| 8 | 命令层公共 helper 搬家 + 分片闭包的 id 传递护栏 | 6 |
| 9 | 模型服务错误文案 + 日志截断 | — |
| 10 | 前端 API + store + 类型（`publish`）+ `hasChinese` 收一处 | 6 |
| 11 | 发布管理页 + 创作台状态流转 + 任务中心轮询与 `cancelled` 显示 | 10 |
| 12 | 前端小修：死代码与用例名 | 10 |
| 13 | 验收：门禁 + 真机 + 更新总览与推迟项登记 | 1–12 |

**执行顺序：Task 5 排在 Task 4 前面**（本文件里的编号是**文档顺序**，不是执行顺序）。

**为什么**：Task 4 的 `domain/publish_record.rs` 要用 Task 5 才有的
`article::STATUS_APPROVED` / `article::status_label` / `article::mark_published`
——少了它们，Task 4 **编译不过**。
反方向没有依赖：Task 5 只需要 Task 2 的 `domain::test_support`。

**所以实际执行顺序是**：1 → 2 → 3 → **5 → 4** → 6 → 7 → 8 → 9 → 10 → 11 → 12 → 13。

---

## Task 1：迁移 004 + `task_run` 的 `cancelled` 状态

> **本任务已完成**（commit `3ebac93`，复审修复 `7a0ddae`）。
> 下面的代码块是**最终形态**——照着抄不会抄回旧写法。

**Files:**
- Create: `src-tauri/migrations/004_task_cancelled.sql`
- Modify: `src-tauri/src/infra/db.rs`（`MIGRATIONS` 加第 4 条；`mod tests` 加一条测试）
- Modify: `src-tauri/src/domain/task_run.rs`（`STATUS_CANCELLED` + 两张白名单；`mod tests` 加一条测试）
- Test: `src-tauri/src/infra/db.rs`、`src-tauri/src/domain/task_run.rs`

**背景**：用户主动取消的任务现在写的是 `failed`（`commands/article.rs:814-828`），任务中心显示成红色「失败」——用户明明是自己点的取消，看到的却是「失败」。终审 P1-9 把它挂在 S5。

要让「取消」在数据上是个**独立状态**，得改 `status` 的 CHECK 约束——而 **SQLite 改不了 CHECK**，只能重建表。

**为什么重建是安全的**：`task_run` **没有任何表外键引用它**（`article` / `material` / `publish_record` 都不指向它，它是一张没人指向的日志表）→ `DROP` 旧表不牵动任何别的表。

**迁移文件里不许写 `BEGIN` / `COMMIT`**：迁移执行器（`infra/db.rs:107-160`）已经把每个迁移文件包在一把 IMMEDIATE 事务里，自己再开事务会撞「不能在事务里开事务」。

- [ ] **Step 1：先写失败测试（迁移层）**

- Modify: `src-tauri/src/infra/db.rs`

`src-tauri/src/infra/db.rs` 的 `mod tests` 里加（`temp_db()` 已经跑过迁移——`open()` 里调了 `migrate()`）：

```rust
    /// **迁移 004 之后 `cancelled` 必须是合法状态**。
    ///
    /// **为什么要这条**：`status` 的 CHECK 约束写在**迁移文件**里，
    /// 而迁移文件没有测试的话，改坏了没人知道——
    /// 界面上只会看到「取消任务失败」这种看不懂的报错。
    #[test]
    fn the_cancelled_status_is_accepted_after_the_migration() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        let inserted = conn
            .execute(
                "INSERT INTO task_run (job, status) VALUES ('generate_article', 'cancelled')",
                [],
            )
            .expect("cancelled 必须被 CHECK 接受");
        // **断插入的行数**：若 INSERT 将来被改成 0 行的形式，
        // 下面那句 `query_row` 会因「查无此行」而 panic——
        // 失败信息是「读回状态」，而不是「插入没成功」，可读性差。
        assert_eq!(inserted, 1, "插入必须真的写进去一行，实际: {inserted}");
        // **不用硬编码 id = 1**：那依赖「空库首个自增 id 恰是 1」这个隐含前提。
        let id = conn.last_insert_rowid();
        let status: String = conn
            .query_row(
                "SELECT status FROM task_run WHERE id = ?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .expect("读回状态");
        assert_eq!(status, "cancelled", "状态必须原样存着");
    }
```

**跑一遍，确认它红**：

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1 --lib the_cancelled_status_is_accepted_after_the_migration
```

期望：**红**，报 `CHECK constraint failed: task_run`（004 还没写）。

- [ ] **Step 2：写迁移文件**

`src-tauri/migrations/004_task_cancelled.sql`（**整个文件**）：

- Create: `src-tauri/migrations/004_task_cancelled.sql`

```sql
-- 004_task_cancelled.sql
-- 给 task_run 的 status 加一个 'cancelled'。
--
-- 为什么现在才加：用户主动取消的任务原来被写成 failed，
-- 在任务中心显示成红色「失败」——用户明明是自己点的取消，
-- 看到的却是「失败」。终审 P1-9 把它挂到 S5。
--
-- 为什么必须重建表：SQLite 不能 ALTER 一个 CHECK 约束，
-- 只能把表建一遍、把数据搬过去、把旧表删掉。
--
-- 为什么重建是安全的：**没有任何表外键引用 task_run**
-- （它是一张没人指向的日志表），所以 DROP 旧表不牵动任何别的表。
--
-- **老数据不回填**：老库里「用户主动取消」的任务**仍然是 `failed`**
-- （取消路径写的是 `status = 'failed', message = '生成已取消'`），
-- 迁移之后它们在任务中心**仍然显示「失败」**——
-- 也就是说这个特性**对存量用户暂时不生效**。
--
-- **为什么选择不回填**：回填要靠 `message` 的**中文文案**去认
-- （「生成已取消」）——**文案一改规则就失效**，而且失效是**静默**的
-- （没有测试会发现「回填规则与文案对不上」）；
-- 而存量数据量很小，用户自己看一眼任务中心就够了。
-- 换句话说：**宁可让存量数据保持原样，也不要用一条靠文案匹配的
-- 启发式规则去改写用户的历史数据**。
--
-- 注意：不要写 BEGIN / COMMIT —— 迁移执行器（infra/db.rs:107）
-- 已经把每个迁移文件包在一把 IMMEDIATE 事务里了，
-- 自己再开事务会撞「不能在事务里开事务」。
CREATE TABLE task_run_new (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  job        TEXT NOT NULL,
  status     TEXT NOT NULL CHECK (status IN ('queued','running','success','failed','cancelled')),
  message    TEXT,
  attempt    INTEGER DEFAULT 0,
  started_at TEXT DEFAULT (datetime('now','localtime')),
  ended_at   TEXT
);
INSERT INTO task_run_new (id, job, status, message, attempt, started_at, ended_at)
  SELECT id, job, status, message, attempt, started_at, ended_at FROM task_run;
DROP TABLE task_run;
ALTER TABLE task_run_new RENAME TO task_run;
-- `DROP TABLE` 会**连带删掉旧索引**，所以这里必须重建它
-- （名字与定义与 `001_init.sql` 里那份一致，否则索引会静默消失）。
CREATE INDEX idx_taskrun_started ON task_run(started_at DESC);

-- **迁移之后 `sqlite_sequence` 的自增高水位会降到「现存最大 id」**：
-- `DROP TABLE task_run` 删掉了旧行（连同它在 `sqlite_sequence` 里的记录），
-- `ALTER TABLE task_run_new RENAME TO task_run` 又把 `sqlite_sequence` 里
-- 那条**表名**同步改掉（`'task_run_new'` → `'task_run'`），
-- 新表的自增高水位由搬过去的**最大 id** 决定。
--
-- **今天没有实际影响**：还没有「清理旧任务行」的功能，
-- 所以最大 id 就是历史最大值，高水位不会倒退。
-- **将来若加了清理功能**：被删掉的 id 会在迁移后被**复用**
-- （没有外键指向 `task_run`，所以影响有限——但要知道这件事）。
```

- [ ] **Step 3：注册迁移**

- Modify: `src-tauri/src/infra/db.rs`

`src-tauri/src/infra/db.rs` 的 `MIGRATIONS` 加第 4 条：

```rust
const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("../../migrations/001_init.sql")),
    (2, include_str!("../../migrations/002_material_published_at.sql")),
    (3, include_str!("../../migrations/003_qc_options.sql")),
    (4, include_str!("../../migrations/004_task_cancelled.sql")),
];
```

**跑一遍 Step 1 那条测试，确认它绿**。

- [ ] **Step 4：domain 层加 `cancelled`**

- Modify: `src-tauri/src/domain/task_run.rs`

`src-tauri/src/domain/task_run.rs`：

1. 常量区加一条（紧跟 `STATUS_FAILED` 后面）：

```rust
/// 任务状态：已取消。
///
/// **为什么单独一档**：用户主动取消不是「失败」——
/// 把它写成 failed 的话，任务中心显示成红色「失败」，
/// 用户明明是自己点的取消，看到的却是「失败」。
pub const STATUS_CANCELLED: &str = "cancelled";
```

2. 两张白名单改成：

```rust
const ALL_STATUSES: [&str; 5] = [
    STATUS_QUEUED,
    STATUS_RUNNING,
    STATUS_SUCCESS,
    STATUS_FAILED,
    STATUS_CANCELLED,
];

/// 任务的**终态**（跑完了）。
///
/// **这是 `finish_if_not_finished` 允许的终态入参白名单**——
/// 它管的是「**允许把任务写成哪些终态**」，不是「哪些行算已结束」。
/// 后者由那条 UPDATE 自带的 `AND status IN ('queued','running')` 守卫管：
/// 已结束的行**不再被改**。
///
/// **`cancelled` 在这里意味着**：取消是一个终态——
/// `finish_if_not_finished` **接受**它（不会报「未知的任务终态」），
/// 且**已经结束的行不再被改成别的终态**。
///
/// **为什么是 `pub`**：命令层要靠它判断「这个任务还能不能取消」
/// （`commands/article.rs` 的 `is_terminal_status`）。
/// **命令层自己再抄一份的话，domain 那边一加状态，命令层就会漏**——
/// 漏掉的后果是「已取消的任务再点取消时不报『任务已经结束』」，
/// 取消标记插进去后没人清，进程全局集合里的标记**永久泄漏**。
pub const TERMINAL_STATUSES: [&str; 3] = [STATUS_SUCCESS, STATUS_FAILED, STATUS_CANCELLED];
```

**注意**：`TERMINAL_STATUSES` 加了 `cancelled`——**取消是一个终态**，
`finish_if_not_finished` 接受它，且**已经结束的行不再被改成别的终态**
（后者由那条 UPDATE 自带的 `AND status IN ('queued','running')` 守卫管）。
**它管的是「允许把任务写成哪些终态」，不是「哪些行算已结束」**——
这两件事是两份判据，别混成一句。

3. `mod tests` 里加一条：

```rust
    /// **取消是一个独立状态，且是终态**。
    ///
    /// **对着后果断言，不对着实现细节断言**：
    /// `TERMINAL_STATUSES` 是 `finish_if_not_finished` **允许的终态入参白名单**，
    /// 所以「`cancelled` 是不是终态」这件事的**可测形态**是它的**后果**：
    /// 1. `finish_if_not_finished(..., STATUS_CANCELLED, ...)` **被接受**（返回 `true`），
    ///    且行上的 `status` 与 `message` 原样存着；
    /// 2. 之后**再也不能**把这条任务改成别的终态（返回 `false`，行没被改）。
    ///
    /// **为什么第 1 条是「真实效果」**：白名单里没有 `cancelled` 时，
    /// `finish_if_not_finished` 会**直接报错**（「未知的任务终态」）——
    /// 不是「静默不生效」。断言「白名单里含某个值」只能证明
    /// 「有人把那个值写进了那个数组」；断言「调用返回 `Ok(true)` 且行真的变了」
    /// 才证明了**系统行为**。
    ///
    /// **为什么第 2 条也要断**：取消过的任务不该再被改成别的终态
    /// （比如 panic 处理器把它改回 failed）。
    /// 这一条守的是那条 UPDATE 自带的 `AND status IN ('queued','running')` 守卫。
    #[test]
    fn finish_if_not_finished_accepts_cancelled_and_then_keeps_it_terminal() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "generate_article").expect("建任务");

        // 第一次：取消**必须被接受**。
        let changed =
            finish_if_not_finished(&conn, t.id, STATUS_CANCELLED, Some("生成已取消"))
                .expect("取消是终态，不该报「未知的任务终态」");
        assert!(changed, "取消必须被接受并真的改写了这行");
        let after = get(&conn, t.id).expect("读回任务");
        assert_eq!(after.status, STATUS_CANCELLED, "状态必须原样存着");
        assert_eq!(
            after.message.as_deref(),
            Some("生成已取消"),
            "文案必须原样存着"
        );

        // 第二次：**已取消的任务不该再被改成别的终态**。
        let changed_again = finish_if_not_finished(&conn, t.id, STATUS_FAILED, Some("生成失败"))
            .expect("改写不该报错");
        assert!(!changed_again, "已取消的任务不该被改成别的终态");
        let after_again = get(&conn, t.id).expect("读回任务");
        assert_eq!(after_again.status, STATUS_CANCELLED, "状态不该被改");
        assert_eq!(
            after_again.message.as_deref(),
            Some("生成已取消"),
            "文案不该被改"
        );
    }
```

4. `mod tests` 里**再**加一条**对称守卫**（DB 侧的 CHECK 清单 ↔ Rust 侧的 `ALL_STATUSES`）：

```rust
    /// 从 `task_run` 的建表 SQL 里解析出 `status` 的 CHECK 允许值。
    ///
    /// **只认 `status IN ('a','b',...)` 这一种形状**：SQL 的 CHECK 表达式
    /// 有无数种写法，这里只处理迁移里实际用的那一种。
    /// 形状变了就**解析不出值**（下面直接 `expect` 炸掉），
    /// 而不是解析出一个空列表、把断言悄悄放过。
    fn status_check_values(ddl: &str) -> Vec<&str> {
        const MARKER: &str = "status IN (";
        let start = ddl
            .find(MARKER)
            .expect("task_run 的建表 SQL 里应有 status IN (...)")
            + MARKER.len();
        let rest = &ddl[start..];
        let end = rest.find(')').expect("status IN (...) 没有闭合的右括号");
        rest[..end]
            .split(',')
            .map(|s| s.trim().trim_matches('\''))
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// **`task_run` 的 CHECK 允许值与 Rust 侧的 `ALL_STATUSES` 必须逐项相等**。
    ///
    /// **为什么要这条**：DB 侧的 `CHECK (status IN (...))` 与 Rust 侧的
    /// `ALL_STATUSES` 是**两份各自写下的清单**，中间**没有任何连接**——
    /// 往 CHECK 里多加一个值而忘了改 Rust（或反过来），
    /// **没有任何测试会红**，问题要等到运行时才炸：
    /// 往 CHECK 里加了值而 Rust 没加 → 那个值在 Rust 侧写不进去；
    /// Rust 加了值而 CHECK 没加 → 插库时被 SQLite 拒绝，
    /// 用户看到的是一段英文的约束报错。
    ///
    /// **两个方向都要断**：DB 里有而 Rust 里没有的（有人多写了 CHECK 值），
    /// 以及 Rust 里有而 DB 里没有的（有人忘了改迁移），**都要红**。
    ///
    /// **为什么这条测试放在 domain 层**：依赖方向是 **domain → infra**，
    /// `infra/db.rs` 引用不了 domain 的常量；反过来 domain 可以读 infra 的库。
    /// （`infra/db.rs` 里已有同型的 `the_platform_check_values_match_the_rust_side`，
    /// 那里读的是 `models::Platform`，不涉及 domain。）
    ///
    /// **迁移文件不许改**：这里只读现状。
    #[test]
    fn the_task_run_status_check_matches_the_rust_side() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ddl: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='task_run'",
                [],
                |r| r.get(0),
            )
            .expect("读 task_run 的建表 SQL");
        let db_values = status_check_values(&ddl);
        let rust_values = super::ALL_STATUSES.to_vec();

        // **两个方向都要断**：DB 多出来的、Rust 多出来的。
        let db_only: Vec<&&str> = db_values
            .iter()
            .filter(|v| !rust_values.contains(*v))
            .collect();
        let rust_only: Vec<&&str> = rust_values
            .iter()
            .filter(|v| !db_values.contains(*v))
            .collect();
        assert!(
            db_only.is_empty() && rust_only.is_empty(),
            "task_run 的 CHECK 允许值与 Rust 侧的 ALL_STATUSES 不一致：\
             两份清单要同时改（改迁移 + 改 ALL_STATUSES + 改这条断言）。\
             DB 多出来: {db_only:?}；Rust 多出来: {rust_only:?}"
        );
    }
```

**为什么它放在 domain 层**：依赖方向是 **domain → infra**，
`infra/db.rs` 引用不了 domain 的常量（仓库的分层约定；实际上 infra 对 domain 的引用数是 0）。
反过来 domain 可以读 infra 的库。
（`infra/db.rs` 里已有同型的 `the_platform_check_values_match_the_rust_side`，
那里读的是 `models::Platform`，不涉及 domain。）

**它按「集合」比，不按顺序比**：两张清单都是**无序白名单**，顺序无语义。

**`temp_pool()` 这个 helper 在 `domain/task_run.rs` 里可能不叫这个名字**——先读一眼该文件的 `mod tests` 开头，用**它已有的** helper 名（别新造一个同义 helper）。

- [ ] **Step 5：变异验证（硬门禁）**

1. 把 `004_task_cancelled.sql` 里的 `'cancelled'` 从 CHECK 里删掉 → Step 1 那条测试必须**红**；
2. 把 `ALL_STATUSES` 里的 `STATUS_CANCELLED` 删掉 → 对称守卫那条测试必须**红**；
3. 把 `TERMINAL_STATUSES` 里的 `STATUS_CANCELLED` 删掉 → Step 4 那条测试必须**红**；
4. 把 004 的搬运语句漏掉一列（比如 `message`）→ v1 升级那条测试必须**红**；
5. 把 004 的 `CREATE INDEX idx_taskrun_started` 改名 → 索引那条测试必须**红**。

**（本任务实际做完的是第 1–5 条；第 4、5 条要配下面这两条测试：
一条在 `infra/db.rs` 的 v1 fixture 里加一行 `task_run`（`attempt` / `started_at` 显式写 NULL）
并在升级后逐列断言原样；一条断言迁移后 `idx_taskrun_started` 确实存在且列是 `started_at`。）**

每条都用 **`cp` 备份 → 改 → 跑 → `cp` 还原 → `diff` 逐字一致**。**不许 `git checkout --`，不许删断言。**

- [ ] **Step 6：跑门禁**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1
cd src-tauri && cargo clippy --all-targets -j 1 -- -D warnings
```

两条都要退出码 0。

- [ ] **Step 7：提交**

```bash
git add src-tauri/migrations/004_task_cancelled.sql src-tauri/src/infra/db.rs src-tauri/src/domain/task_run.rs
git commit -m "feat(task): task_run 加 cancelled 状态——用户主动取消不再显示成失败"
```

**用显式路径 `git add`，不许 `git add -A`。**

---

## Task 2：`domain/test_support.rs`——造数的统一入口 + domain 层裸 SQL 搬迁

**Files:**
- Create: `src-tauri/src/domain/test_support.rs`
- Modify: `src-tauri/src/domain/mod.rs`（加 `pub mod test_support;`）
- Modify: `src-tauri/src/domain/article.rs`（`mod tests` 的裸 SQL 搬走）
- Modify: `src-tauri/src/domain/task_run.rs`（`mod tests` 的裸 SQL 搬走）
- Modify: `src-tauri/src/domain/material.rs`（`mod tests` 的裸 SQL 搬走）
- Modify: `src-tauri/src/domain/collector.rs`（`mod tests` 的裸 SQL 搬走）
- Modify: `src-tauri/src/domain/ip_profile.rs`（`mod tests` 的裸 SQL 搬走）
- Modify: `src-tauri/src/domain/source_config.rs`（`mod tests` 的裸 SQL 搬走）

**背景**：硬约束是「SQL 只出现在 `domain/**`」，**测试里也不许直接写 SQL**。但测试要造数据——插一行人设、插一篇文章、把 `variants` 那一列写成坏 JSON、把任务的 `attempt` 置空、造一条「昨天开始的任务」。这些 SQL 现在散在 **6 个 domain 文件的 `mod tests`** 与 **3 个集成测试文件**里。

**先数一遍（这是本任务的验收口径）**：domain 层 `mod tests` 里一共 **41 处**真的裸 SQL 语句：

| 文件 | DML/DDL（`INSERT`/`UPDATE`/`SELECT`/`DELETE`/`CREATE`/`ALTER`/`DROP`） | 事务与连接设置（`BEGIN`/`COMMIT`/`ROLLBACK`/`PRAGMA`） |
|---|---|---|
| `article.rs` | 11 | 2（`BEGIN IMMEDIATE;`、`ROLLBACK;`） |
| `material.rs` | 11 | 0 |
| `collector.rs` | 5 | 3（`BEGIN IMMEDIATE;`、`COMMIT;`、`PRAGMA foreign_keys = ON; …`） |
| `task_run.rs` | 4（第 4 处是「读 `sqlite_master` 的建表 SQL」，见下） | 0 |
| `source_config.rs` | 3 | 0 |
| `ip_profile.rs` | 4（**其中 2 处是断言消息**，不是 SQL，见下） | 0 |
| **合计** | **38**（真的 SQL 是 36） | **5** |

集成测试里 16 处（Task 3 处理）。

**为什么事务语句也算**：它们**就是 SQL**——
`execute_batch("BEGIN IMMEDIATE;")` 与裸 INSERT 没有本质区别，
而「SQL 只出现在 domain 层、测试里不许直接写」这条约定**不留例外**。

**为什么新建一个模块而不是每个实体各开一个后门**：造数据经常**跨实体**——插一条评论要先有发布记录，发布记录要先有文章；插一条素材要先有人设与采集源。散在 6 个实体模块里的话，调用点会变成一串跨模块调用；而集中在一个模块里，「造数」这件事只有**一个**入口。

**它住在 domain 层**：`domain/**` 不许 `use tauri::`，这一层也不引入任何 Tauri 依赖。

**它为什么进公开 API**：集成测试（`src-tauri/tests/**`）是**外部 crate**，只能用公开 API 造数据。藏进 `#[cfg(test)]` 的话，集成测试一条都用不上。

**它是后门，不是生产路径**：这里的函数**直接写库、不走业务规则**——不校验、不 upsert、不管时间戳。用它们的只有测试。

- [ ] **Step 1：写 `domain/test_support.rs`**

`src-tauri/src/domain/test_support.rs`（**整个文件**）：

- Create: `src-tauri/src/domain/test_support.rs`

```rust
//! 测试造数的统一入口。
//!
//! **为什么有这一层**：硬约束是「SQL 只出现在 `domain/**`」，
//! 而测试要造数据（插一行人设、插一篇文章、写一列坏 JSON……）——
//! 这些 SQL 原本散在 `domain/<实体>.rs` 的 `mod tests` 与 `src-tauri/tests/**` 里，
//! 等于把「业务 SQL 归 domain」这条约定漏了个窟窿。
//!
//! **它住在 domain 层**：`domain/**` 不许 `use tauri::`，这一层也不引入任何 Tauri 依赖。
//!
//! **为什么进公开 API**：集成测试（`src-tauri/tests/**`）是**外部 crate**，
//! 只能用公开 API 造数据。藏进 `#[cfg(test)]` 的话，集成测试一条都用不上。
//!
//! **它是后门，不是生产路径**：这里的函数**直接写库、不走业务规则**——
//! 不校验、不 upsert、不管时间戳。生产路径一律走各实体模块自己的写入函数。
//! 用它们的只有测试。
//!
//! **插 SQL 不写 `created_at` / `updated_at`**：那两列有 DEFAULT，
//! 显式写空串会覆盖掉 DB 的默认值（见总览计划书 §时间戳插入约定）。

use crate::infra::db::brief_db_error;
use rusqlite::params;

/// **把一条 SQLite 错误翻成中文**，前面拼上「哪一步」。
fn fail(e: &rusqlite::Error, what: &str) -> String {
    format!("{what}: {}", brief_db_error(e))
}

// ---------- 人设 ----------

/// 建一个测试人设，返回它的 id。
///
/// **为什么值是固定的**（'测试' / '技术' / '人设'）：测试断言的是
/// 「有没有这一行」，不是「这一行长什么样」——固定值让失败信息可复现。
pub fn insert_ip_profile(conn: &rusqlite::Connection) -> Result<i64, String> {
    insert_ip_profile_with(conn, "测试", "技术", "人设")
}

/// 建一个**指定名字**的测试人设，返回它的 id。
///
/// **为什么要带参数的那一份**：有些测试要造**两个**人设
/// （「A 人设下有素材、B 人设下没有」），两个都得能区分开。
pub fn insert_ip_profile_with(
    conn: &rusqlite::Connection,
    name: &str,
    domain: &str,
    persona: &str,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO ip_profile (name, domain, persona) VALUES (?1, ?2, ?3)",
        params![name, domain, persona],
    )
    .map_err(|e| fail(&e, "插入测试人设失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 把一个人设的修改时间**钉死**（造「这个人设被改过」的数据）。
pub fn set_ip_updated_at(
    conn: &rusqlite::Connection,
    id: i64,
    updated_at: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE ip_profile SET updated_at = ?1 WHERE id = ?2",
        params![updated_at, id],
    )
    .map_err(|e| fail(&e, "改人设修改时间失败"))?;
    Ok(())
}

// ---------- 采集源 ----------

/// 建一个测试采集源，返回它的 id。
///
/// **`enabled` 要显式传**：有一条测试要验的正是
/// 「实体 `Default` 的 `enabled = true` 能被数据库的 CHECK 接受」——
/// 靠列的默认值蒙混过关就等于没验。
pub fn insert_source_config(
    conn: &rusqlite::Connection,
    kind: &str,
    name: &str,
    url: &str,
    enabled: bool,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO source_config (kind, name, url, enabled) VALUES (?1, ?2, ?3, ?4)",
        params![kind, name, url, enabled],
    )
    .map_err(|e| fail(&e, "插入测试采集源失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 启用 / 停用一个采集源。
pub fn set_source_config_enabled(
    conn: &rusqlite::Connection,
    id: i64,
    enabled: bool,
) -> Result<(), String> {
    conn.execute(
        "UPDATE source_config SET enabled = ?1 WHERE id = ?2",
        params![enabled, id],
    )
    .map_err(|e| fail(&e, "改采集源启用状态失败"))?;
    Ok(())
}

/// 删掉一个采集源（造「用户在采集途中删掉了源」的场景）。
pub fn delete_source_config(conn: &rusqlite::Connection, id: i64) -> Result<(), String> {
    conn.execute(
        "DELETE FROM source_config WHERE id = ?1",
        params![id],
    )
    .map_err(|e| fail(&e, "删除测试采集源失败"))?;
    Ok(())
}

/// 把一个采集源的权重**置空**（造「权重这一列存着 NULL」的数据）。
pub fn set_source_config_weight_null(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE source_config SET weight = NULL WHERE id = ?1",
        params![id],
    )
    .map_err(|e| fail(&e, "把采集源权重置空失败"))?;
    Ok(())
}

// ---------- 素材 ----------

/// 建一条测试素材，返回它的 id。
///
/// **默认**：来源 `rss`、不挂采集源、没有指纹。
pub fn insert_material(
    conn: &rusqlite::Connection,
    ip_id: i64,
    title: &str,
) -> Result<i64, String> {
    insert_material_with(conn, ip_id, "rss", None, title, None)
}

/// 建一条**带来源、采集源与指纹**的测试素材，返回它的 id。
///
/// **为什么单独一个**：有些测试要验「指纹相同的两条素材会被合并」
/// 或「素材挂在某个采集源上」——那两条属性造数时必须能填。
pub fn insert_material_with(
    conn: &rusqlite::Connection,
    ip_id: i64,
    source: &str,
    source_id: Option<i64>,
    title: &str,
    fingerprint: Option<&str>,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO material (ip_id, source, source_id, title, fingerprint)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![ip_id, source, source_id, title, fingerprint],
    )
    .map_err(|e| fail(&e, "插入测试素材失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 改一条素材的使用次数（造「已经用过 N 次」的数据）。
pub fn set_material_used_count(
    conn: &rusqlite::Connection,
    id: i64,
    n: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE material SET used_count = ?1 WHERE id = ?2",
        params![n, id],
    )
    .map_err(|e| fail(&e, "改素材使用次数失败"))?;
    Ok(())
}

/// 改**某个人设下全部素材**的使用次数。
pub fn set_material_used_count_by_ip(
    conn: &rusqlite::Connection,
    ip_id: i64,
    n: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE material SET used_count = ?1 WHERE ip_id = ?2",
        params![n, ip_id],
    )
    .map_err(|e| fail(&e, "改素材使用次数失败"))?;
    Ok(())
}

/// 把一条素材的使用次数**置空**（造「这一列存着 NULL」的数据）。
///
/// **为什么要造这个**：`used_count` 列有 `DEFAULT 0`，
/// 而「列里存着 NULL」与「列里存着 0」读出来**不是一回事**——
/// 领域层必须把 NULL 当成 0。
pub fn set_material_used_count_null(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE material SET used_count = NULL WHERE id = ?1",
        params![id],
    )
    .map_err(|e| fail(&e, "把素材使用次数置空失败"))?;
    Ok(())
}

/// 读回一条素材的使用次数。
///
/// **列里是 NULL 时这次读会失败**（`i64` 装不下 NULL，rusqlite 报
/// `InvalidColumnType`）——这正是「NULL 与 0 不是一回事」的证据：
/// 存着 0 读得出 0，存着 NULL 读不出来。
pub fn material_used_count(conn: &rusqlite::Connection, id: i64) -> Result<i64, String> {
    conn.query_row(
        "SELECT used_count FROM material WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读素材使用次数失败"))
}

/// 读回**某个人设下第一条**素材的使用次数。
///
/// **多行时只返回第一行，不做聚合**：要逐条断言就用按 id 读的
/// [`material_used_count`]。
///
/// **跟 [`set_material_used_count_by_ip`] 是故意配对的**：那条把这个人设下
/// **所有**素材都改成同一个值，所以读第一条就够了。
pub fn material_used_count_by_ip(
    conn: &rusqlite::Connection,
    ip_id: i64,
) -> Result<i64, String> {
    conn.query_row(
        "SELECT used_count FROM material WHERE ip_id = ?1 ORDER BY id LIMIT 1",
        params![ip_id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读素材使用次数失败"))
}

/// 改一条素材的热度（**能造出 NULL，也能造出 0**）。
pub fn set_material_hot_score(
    conn: &rusqlite::Connection,
    id: i64,
    score: Option<f64>,
) -> Result<(), String> {
    conn.execute(
        "UPDATE material SET hot_score = ?1 WHERE id = ?2",
        params![score, id],
    )
    .map_err(|e| fail(&e, "改素材热度失败"))?;
    Ok(())
}

/// 读回一条素材的热度（**分得清 NULL 与 0**）。
pub fn material_hot_score(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<Option<f64>, String> {
    conn.query_row(
        "SELECT hot_score FROM material WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读素材热度失败"))
}

/// 按标题读一条素材的热度。
pub fn material_hot_score_by_title(
    conn: &rusqlite::Connection,
    title: &str,
) -> Result<Option<f64>, String> {
    conn.query_row(
        "SELECT hot_score FROM material WHERE title = ?1",
        params![title],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读素材热度失败"))
}

/// 按指纹读一条素材的热度。
pub fn material_hot_score_by_fingerprint(
    conn: &rusqlite::Connection,
    fingerprint: &str,
) -> Result<Option<f64>, String> {
    conn.query_row(
        "SELECT hot_score FROM material WHERE fingerprint = ?1",
        params![fingerprint],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读素材热度失败"))
}

// ---------- 文章 ----------

/// 建一篇文章，返回它的 id。
pub fn insert_article(
    conn: &rusqlite::Connection,
    ip_id: i64,
    title: &str,
    content_md: &str,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO article (ip_id, title, content_md) VALUES (?1, ?2, ?3)",
        params![ip_id, title, content_md],
    )
    .map_err(|e| fail(&e, "插入测试文章失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 建一篇**指定状态**的文章，返回它的 id。
pub fn insert_article_with_status(
    conn: &rusqlite::Connection,
    ip_id: i64,
    title: &str,
    content_md: &str,
    status: &str,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO article (ip_id, title, content_md, status) VALUES (?1, ?2, ?3, ?4)",
        params![ip_id, title, content_md, status],
    )
    .map_err(|e| fail(&e, "插入测试文章失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 改一篇文章的状态。
pub fn set_article_status(
    conn: &rusqlite::Connection,
    id: i64,
    status: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE article SET status = ?1 WHERE id = ?2",
        params![status, id],
    )
    .map_err(|e| fail(&e, "改文章状态失败"))?;
    Ok(())
}

/// 把一篇文章的修改时间**钉死**（造「这篇文章被改过」的数据）。
pub fn set_article_updated_at(
    conn: &rusqlite::Connection,
    id: i64,
    updated_at: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE article SET updated_at = ?1 WHERE id = ?2",
        params![updated_at, id],
    )
    .map_err(|e| fail(&e, "改文章修改时间失败"))?;
    Ok(())
}

/// **写坏 JSON** 到 `variants` 那一列（造「存量数据损坏」）。
///
/// **为什么要这个后门**：写路径要触发「解码失败」，
/// 就得先把那一列写成**不是合法 JSON** 的东西——
/// 而写入路径自己永远只写合法 JSON，测试没法自己造出这个状态。
pub fn set_article_variants_raw(
    conn: &rusqlite::Connection,
    id: i64,
    raw: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE article SET variants = ?1, updated_at = datetime('now','localtime') WHERE id = ?2",
        params![raw, id],
    )
    .map_err(|e| fail(&e, "写坏版本列失败"))?;
    Ok(())
}

/// 读回 `variants` 那一列的**原始文本**（不解码）。
pub fn article_variants_raw(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT variants FROM article WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读版本列失败"))
}

/// 读回一篇文章的相似度（**分得清 NULL 与 0**）。
pub fn article_sim_score(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<Option<f64>, String> {
    conn.query_row(
        "SELECT sim_score FROM article WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读文章相似度失败"))
}

/// 按标题读一篇文章的相似度（有些测试不关心 id，只关心那一条）。
pub fn article_sim_score_by_title(
    conn: &rusqlite::Connection,
    title: &str,
) -> Result<Option<f64>, String> {
    conn.query_row(
        "SELECT sim_score FROM article WHERE title = ?1",
        params![title],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读文章相似度失败"))
}

/// 读回一篇文章的创建时间（`created_at` 的默认值有没有生效）。
pub fn article_created_at(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT created_at FROM article WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读文章创建时间失败"))
}

// ---------- 发布记录 ----------

/// 建一条发布记录，返回它的 id。
pub fn insert_publish_record(
    conn: &rusqlite::Connection,
    article_id: i64,
    platform: &str,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO publish_record (article_id, platform) VALUES (?1, ?2)",
        params![article_id, platform],
    )
    .map_err(|e| fail(&e, "插入测试发布记录失败"))?;
    Ok(conn.last_insert_rowid())
}

// ---------- 任务 ----------

/// 建一条任务记录，返回它的 id。
pub fn insert_task_run(
    conn: &rusqlite::Connection,
    job: &str,
    status: &str,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO task_run (job, status) VALUES (?1, ?2)",
        params![job, status],
    )
    .map_err(|e| fail(&e, "插入测试任务记录失败"))?;
    Ok(conn.last_insert_rowid())
}

/// 把一条任务记录的尝试次数**置空**（造「读回来是 NULL」的数据）。
///
/// **为什么要造这个**：`attempt` 列有 `DEFAULT 0`，
/// 而「列里存着 NULL」与「列里存着 0」读出来**不是一回事**——
/// 领域层必须把 NULL 当成 0。
pub fn set_task_attempt_null(conn: &rusqlite::Connection, id: i64) -> Result<(), String> {
    conn.execute(
        "UPDATE task_run SET attempt = NULL WHERE id = ?1",
        params![id],
    )
    .map_err(|e| fail(&e, "把任务尝试次数置空失败"))?;
    Ok(())
}

/// 把一条任务记录的开始时间挪到**昨天 23:59:59**（造「昨天开始的任务不算今天的」）。
///
/// **时间在 SQL 里算**：测试要的是「**数据库那边的**昨天」——
/// Rust 侧算出来的时间可能与库里那个跨了时区或跨了午夜。
pub fn set_task_started_yesterday(
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE task_run
         SET started_at = datetime(date('now','localtime','-1 day'), '23:59:59')
         WHERE id = ?1",
        params![id],
    )
    .map_err(|e| fail(&e, "改任务开始时间失败"))?;
    Ok(())
}

// ---------- 评论 ----------

/// 建一条评论，返回它的 id。
///
/// **`sentiment` / `intent` / `topic` 收 `Option<&str>`**：
/// 那三列的默认值是 `None`（走 SQL NULL），
/// 而「有没有传」正是那条测试要验的东西——传 `&str` 就验不到了。
pub fn insert_comment(
    conn: &rusqlite::Connection,
    record_id: i64,
    content: &str,
    sentiment: Option<&str>,
    intent: Option<&str>,
    topic: Option<&str>,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO comment (record_id, content, sentiment, intent, topic)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![record_id, content, sentiment, intent, topic],
    )
    .map_err(|e| fail(&e, "插入测试评论失败"))?;
    Ok(conn.last_insert_rowid())
}

// ---------- 事务与连接 ----------

/// 开一把 IMMEDIATE 事务（造「另一条连接正持着写锁」的场景）。
///
/// **为什么不用 [`hold_write_lock`]**：那条路走的是「守卫对象」——
/// 守卫持有连接的**借用**，而用得着它的那处要把连接**搬进另一个线程**里提交，
/// 借用搬不过去（`WriteLock<'a>` 不是 `'static`）。
pub fn begin_immediate(conn: &rusqlite::Connection) -> Result<(), String> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| fail(&e, "开 IMMEDIATE 事务失败"))
}

/// 提交一把已经开着的 IMMEDIATE 事务。
pub fn commit(conn: &rusqlite::Connection) -> Result<(), String> {
    conn.execute_batch("COMMIT;")
        .map_err(|e| fail(&e, "提交 IMMEDIATE 事务失败"))
}

/// 给一条连接**开外键约束**并设一个较长的忙等超时。
///
/// **错误类型为什么是 `rusqlite::Error` 而不是 `String`**：
/// 它是给 `r2d2_sqlite` 的 `with_init` 用的——
/// 那个闭包的类型是 `Fn(&mut Connection) -> Result<(), rusqlite::Error>`，
/// 换个错误类型就接不上（`with_init` 不接受 `String`）。
pub fn init_connection(conn: &mut rusqlite::Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
}

// ---------- 表结构 ----------

/// 读一张表的**建表 SQL**（从 `sqlite_master` 读**实际**的结构）。
///
/// **为什么要这个后门**：要验「数据库里的 CHECK 清单与 Rust 侧的清单一致」，
/// 就得先读出数据库**实际**长什么样——照着自己写一份字符串去比对，
/// 比的是「我抄的」与「我抄的」，那种断言永远绿。
pub fn table_create_sql(conn: &rusqlite::Connection, name: &str) -> Result<String, String> {
    conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![name],
        |r| r.get(0),
    )
    .map_err(|e| fail(&e, "读建表 SQL 失败"))
}

// ---------- 通用后门 ----------

/// **删掉一张表**（造「表没了」的场景：查询要真的失败一次）。
///
/// **只给测试用**：它不检查表名，也不确认有没有东西要删。
pub fn drop_table(conn: &rusqlite::Connection, name: &str) -> Result<(), String> {
    conn.execute(&format!("DROP TABLE {name}"), [])
        .map_err(|e| fail(&e, "删测试表失败"))?;
    Ok(())
}

/// **持住一把写锁**，用来造「另一个连接正在写」的并发场景。
///
/// **析构时自动回滚**：测试里最怕的是持着锁忘了放——
/// 那会让后面的断言全部超时或报「database is locked」。
///
/// **但有的测试要中途放锁**（`article.rs` 的并发那条：
/// 四个线程的 UPDATE 要排队等着，而 SELECT 不受写锁影响）——
/// 那就调 [`WriteLock::release`]。
pub struct WriteLock<'a> {
    conn: &'a rusqlite::Connection,
    /// **已经放开了吗**：放开了就不能再回滚（那时已经没有事务了）。
    released: bool,
}

impl WriteLock<'_> {
    /// **提前释放写锁**（不等析构）。
    ///
    /// **为什么需要**：并发那条测试要让「持有写锁」与「别的线程在排队」
    /// **同时成立**一段时间，然后放锁让排队的那几个写进去。
    ///
    /// **放锁失败要报错，不许吞掉**：这是显式调用，失败必须被调用方看见——
    /// 否则测试会表现成「后续语句 database is locked / 超时」，
    /// 排查方向会被带偏。（`Drop` 里吞掉是必须的：析构里 panic 会炸进程。）
    ///
    /// **`released` 只在放锁成功后才置位**：失败时事务可能还开着，
    /// 让 `Drop` 再试一次回滚——`Drop` 那次也失败的话，
    /// 事务就留到**连接关闭**时才回滚。
    pub fn release(&mut self) -> Result<(), String> {
        self.conn
            .execute_batch("ROLLBACK;")
            .map_err(|e| fail(&e, "释放写锁失败"))?;
        self.released = true;
        Ok(())
    }
}

impl Drop for WriteLock<'_> {
    fn drop(&mut self) {
        if !self.released {
            let _ = self.conn.execute_batch("ROLLBACK;");
        }
    }
}

/// 开一把 IMMEDIATE 事务，把写锁持住。
pub fn hold_write_lock(conn: &rusqlite::Connection) -> Result<WriteLock<'_>, String> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| fail(&e, "持写锁失败"))?;
    Ok(WriteLock {
        conn,
        released: false,
    })
}
```

- [ ] **Step 2：注册模块**

- Modify: `src-tauri/src/domain/mod.rs`

`src-tauri/src/domain/mod.rs` 加一行（按字母序插在 `pub mod task_run;` 之后）：

```rust
pub mod test_support;
```

- [ ] **Step 3：把 domain 层六个文件的 `mod tests` 里的裸 SQL 搬过来**

- Modify: `src-tauri/src/domain/ip_profile.rs`

**下面这张表是全部 41 处**——按「文件 + 原来在干什么」归并，
同一类的多处在一格里（格子里的行号是那几处的位置）：
`ip_profile.rs` 那两条是**断言消息**不是 SQL，另说：

| 文件 | 原来在干什么 | 换成 |
|---|---|---|
| `article.rs` | 插人设 | `test_support::insert_ip_profile(conn)` |
| `article.rs` | `SELECT sim_score ... WHERE id = ?1`（共 4 处：409/466/543/566） | `test_support::article_sim_score(conn, id)` |
| `article.rs` | `SELECT sim_score ... WHERE title = '没比过'` | `test_support::article_sim_score_by_title(conn, "没比过")` |
| `article.rs` | `INSERT INTO article (ip_id, title, content_md)` | `test_support::insert_article(conn, ip_id, "t", "c")` |
| `article.rs` | `UPDATE article SET updated_at = '2000-01-01 00:00:00'` | `test_support::set_article_updated_at(conn, id, "2000-01-01 00:00:00")` |
| `article.rs` | `UPDATE article SET status = 'archived'` | `test_support::set_article_status(conn, id, "archived")` |
| `article.rs` | `UPDATE article SET variants = ?1, updated_at = ...`（写坏 JSON） | `test_support::set_article_variants_raw(conn, id, "{这不是 json")` |
| `article.rs` | `SELECT variants FROM article WHERE id = ?1` | `test_support::article_variants_raw(conn, id)` |
| `article.rs` | 另一个连接 `BEGIN IMMEDIATE;` / `ROLLBACK;` | `test_support::hold_write_lock(&blocker)`（中途放锁用 `lock.release().expect("释放写锁")`） |
| `task_run.rs` | `UPDATE task_run SET attempt = NULL`（2 处：424/583） | `test_support::set_task_attempt_null(conn, id)` |
| `task_run.rs` | `UPDATE task_run SET started_at = datetime(...'-1 day'...)` | `test_support::set_task_started_yesterday(conn, id)` |
| `task_run.rs` | `SELECT sql FROM sqlite_master WHERE type='table' AND name='task_run'`（对称守卫那条测试要读**实际**建表 SQL） | `test_support::table_create_sql(conn, "task_run")` |
| `material.rs` | `INSERT INTO source_config (kind, name, url)` | `test_support::insert_source_config(conn, "rss", "测试源", "https://a.com/feed", true)` |
| `material.rs` | `INSERT INTO ip_profile ...`（3 处：366/469/642） | `test_support::insert_ip_profile(conn)`；**名字不同的那两处**用 `insert_ip_profile_with(conn, "测试2", "技术", "人设2")` |
| `material.rs` | `UPDATE material SET used_count = 7 WHERE ip_id = ?1` | `test_support::set_material_used_count_by_ip(conn, ip_id, 7)` |
| `material.rs` | `SELECT used_count FROM material WHERE ip_id = ?1` | `test_support::material_used_count_by_ip(conn, ip_id)` |
| `material.rs` | `SELECT hot_score FROM material WHERE title = '未打分'` | `test_support::material_hot_score_by_title(conn, "未打分")` |
| `material.rs` | `SELECT hot_score FROM material WHERE fingerprint = 'fp-null'` | `test_support::material_hot_score_by_fingerprint(conn, "fp-null")` |
| `material.rs` | `UPDATE material SET used_count = NULL WHERE id = ?1`（2 处：939/968） | `test_support::set_material_used_count_null(conn, id)` |
| `material.rs` | `SELECT used_count FROM material WHERE id = ?1` | `test_support::material_used_count(conn, id)` |
| `collector.rs` | `INSERT INTO ip_profile ...` | `test_support::insert_ip_profile(conn)` |
| `collector.rs` | `INSERT INTO source_config (kind, name, url)`（2 处：535/1142） | `test_support::insert_source_config(conn, "rss", 名字, "https://example.com/feed.xml", true)`；**停用那个**（1142）在插完之后补一句 `set_source_config_enabled(conn, id, false)` |
| `collector.rs` | `UPDATE source_config SET enabled = 0 WHERE id = ?1` | `test_support::set_source_config_enabled(conn, id, false)` |
| `collector.rs` | `DELETE FROM source_config WHERE id = ?1` | `test_support::delete_source_config(conn, id)` |
| `collector.rs` | `BEGIN IMMEDIATE;`（另一条连接持住写锁） | `test_support::begin_immediate(&blocker)` |
| `collector.rs` | `COMMIT;`（**在另一个线程里提交**——所以用不了 `hold_write_lock` 那种带析构的守卫：守卫借着连接，借用搬不进线程） | `test_support::commit(&blocker)` |
| `collector.rs` | `PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;`（`tiny_pool` 的 `with_init` 闭包里） | **整个闭包换成 `test_support::init_connection`**（`.with_init(test_support::init_connection)`）——那个闭包的类型是 `Fn(&mut Connection) -> Result<(), rusqlite::Error>`，所以这个后门的错误类型也必须是 `rusqlite::Error` |
| `source_config.rs` | `INSERT INTO ip_profile ...` | `test_support::insert_ip_profile(conn)` |
| `source_config.rs` | `INSERT INTO material (ip_id, source, source_id, title, fingerprint)` | `test_support::insert_material_with(conn, ip_id, "rss", Some(saved.id), "标题", Some("fp1"))`（`ip_id` 取 `insert_ip_profile` 的返回值，**不硬写 1**） |
| `source_config.rs` | `UPDATE source_config SET weight = NULL WHERE id = ?1` | `test_support::set_source_config_weight_null(conn, id)` |
| `ip_profile.rs` | `UPDATE ip_profile SET updated_at = '2000-01-01 00:00:00'` | `test_support::set_ip_updated_at(conn, id, "2000-01-01 00:00:00")` |
| `ip_profile.rs` | `DROP TABLE ip_profile` | `test_support::drop_table(conn, "ip_profile")` |

**三处要特别小心**：

1. **`ip_profile.rs` 的两条断言消息**（487/489 行）——它们是**文案**，不是 SQL：
   ```rust
   assert_eq!(
       updated.ending_markers.as_deref(),
       Some("欢迎留言"),
       "UPDATE 要把结尾标志词写进去"
   );
   assert!(updated.banned_whole_word, "UPDATE 要把整词匹配的开关写进去");
   ```
   **它们必须改**，理由有两条：

   - **自查脚本会判它们是 SQL**：那一句的正则只认「引号后面是 SQL 开头词」，
     而这两条消息开头正好是 `UPDATE ` → 搬完之后自查脚本照样打印出来，
     「一处 SQL 都不剩」就成了一句**假话**。
   - **文案本来就该改**：一句中文断言消息以 `UPDATE ` 开头，
     读着像半句 SQL 漏进了中文里。

   **改成**（意思一个字不少，断言的**形式一个字不改**——
   `assert_eq!` 还是 `assert_eq!`，别把它改成 `assert!`，
   那样会**丢掉「值相等」这一层检查**）：
   ```rust
   assert_eq!(
       updated.ending_markers.as_deref(),
       Some("欢迎留言"),
       "要把结尾标志词写进去"
   );
   assert!(updated.banned_whole_word, "要把整词匹配的开关写进去");
   ```

   **（Task 3 的护栏本身不会再误判它们**——它的判据是
   「头词后面要跟一个 ASCII 标识符字符」，`UPDATE 要…` 后面是汉字，不算。
   **但文案照样要改**：自查脚本与护栏的口径要对齐，
   而且这两句文案读着确实别扭。）

2. **`domain/material.rs` 的 `temp_pool()` 里那句插 `source_config`**（355 行）
   **要留着那句的断言**——它还断言「`source_config` 的首行 id 应为 1」，
   那是那条测试的前提。把它换成 `test_support::insert_source_config(&c, ...)`，
   **断言也留着**。

3. **`article.rs` / `material.rs` / `collector.rs` 里的 `seed_ip()` helper**
   **删掉**（改用 `test_support::insert_ip_profile`）。`collector.rs` 的
   `seed_source()` 也删掉（改用 `test_support::insert_source_config`）。
   **每个被改的文件的 `mod tests` 里要加一行 `use crate::domain::test_support;`**
   ——`use super::*;` 只带进**父模块自己的** `use`，带不进**兄弟模块**的，
   不加这一行，`test_support::insert_ip_profile` 会「找不到名字」。
   **调用点一律写全路径 `test_support::xxx(...)`**（不要 `use` 成短名），
   六个文件里的写法才一致。

**搬完之后自查**（`mod tests` 里应该一处 SQL 都不剩）：

```bash
python - <<'PY'
import io,os,re
d='src-tauri/src/domain'
pat=re.compile(r'"(?:INSERT|UPDATE|SELECT|DELETE|CREATE|ALTER|DROP|BEGIN|COMMIT|ROLLBACK|PRAGMA)(?:\s|;)')
for fn in sorted(os.listdir(d)):
    if not fn.endswith('.rs'): continue
    lines=io.open(os.path.join(d,fn),encoding='utf-8').read().split('\n')
    m=next((i for i,l in enumerate(lines) if l.startswith('mod tests {')), None)
    if m is None: continue
    hits=[(i+1,l.strip()) for i,l in enumerate(lines) if i>m and pat.search(l)]
    for n,l in hits: print(f'{fn}:{n}: {l[:80]}')
PY
```

期望：**无输出**。（`domain/test_support.rs` 没有 `mod tests {` 那一行 → 天然不在扫描范围内。）

**正则为什么带 `BEGIN|COMMIT|ROLLBACK|PRAGMA`**：
只认 DML/DDL 的话，搬完了 domain 的测试模块里**仍然留着**几行
`execute_batch("BEGIN IMMEDIATE;")`——而自查脚本**照样打印「无输出」**。
那就是一句**假话**：它在说「一处 SQL 都不剩」，而实际上还剩着。
`(?:\s|;)` 那个尾巴是因为 `"COMMIT;"` 后面**没有空格**。

- [ ] **Step 4：跑门禁**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1
cd src-tauri && cargo clippy --all-targets -j 1 -- -D warnings
```

**测试条数必须一条都不许少**——搬 SQL 只改「怎么造数据」，不改「断言什么」。
搬之前先记下 `cargo test -j 1` 输出里各包的 `test result: ok. N passed`，
搬之后 `N` 必须一样。

- [ ] **Step 5：变异验证**

把 `test_support::insert_article` 的 `INSERT` 改成**插错表**（比如插进 `material`）
→ 依赖它的测试必须**红**；还原后绿。

**用 `cp` 备份还原，`diff` 逐字一致，不许 `git checkout --`，不许删断言。**

- [ ] **Step 6：提交**

```bash
git add src-tauri/src/domain/test_support.rs src-tauri/src/domain/mod.rs src-tauri/src/domain/article.rs src-tauri/src/domain/task_run.rs src-tauri/src/domain/material.rs src-tauri/src/domain/collector.rs src-tauri/src/domain/ip_profile.rs src-tauri/src/domain/source_config.rs
git commit -m "refactor(test): 造数统一进 domain/test_support.rs——domain 测试里不再有裸 SQL"
```

---
## Task 3：`src-tauri/tests/**` 的裸 SQL 搬迁 + 护栏

**Files:**
- Modify: `src-tauri/tests/model_defaults.rs`
- Modify: `src-tauri/tests/material_commands.rs`
- Modify: `src-tauri/tests/collect_pipeline.rs`
- Create: `src-tauri/tests/no_raw_sql.rs`

**背景**：Task 2 把 domain 层 41 处裸 SQL 搬进了 `domain/test_support.rs`，但**集成测试**里还有 16 处（`model_defaults.rs` 14、`material_commands.rs` 1、`collect_pipeline.rs` 1）。

**为什么这次要连护栏一起做**：搬 SQL 是一次性的；没有护栏，下一个写测试的人会**顺手**在测试里插一行 SQL，半年后约定又漏了。所以搬完必须**钉一条测试**。

**护栏扫哪几处**：
- `src-tauri/tests/**`（整个文件）；
- `src-tauri/src/domain/**`（**从 `mod tests {` 那一行往后**——那之后才是测试模块）；
- `src-tauri/src/commands/**`（整个文件——命令层一处 SQL 都不许有）。

**护栏不扫哪几处（说真话）**：
- `src-tauri/src/infra/db.rs`——它是**迁移层**，测 CHECK 约束**必须**写 SQL（「插一行非法状态看数据库拒不拒绝」这种测试，没有 SQL 写不出来）；
- `src-tauri/src/domain/test_support.rs`——它就是**约定的家**；
- `src-tauri/src/domain/task_run.rs` 的 `start_with_id`——那是一个**受 `#[cfg(test)]` 门控的 domain 函数**，不是测试模块里的造数；它的 SQL 归它自己。

- [ ] **Step 1：搬 `material_commands.rs` 与 `collect_pipeline.rs` 的那一处**

两处都是同一句（插一条测试人设）：

- Modify: `src-tauri/tests/material_commands.rs`

```rust
    conn.execute(
        "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设')",
        [],
    )
    .expect("插入人设");
```

换成：

- Modify: `src-tauri/tests/collect_pipeline.rs`

```rust
    test_support::insert_ip_profile(&conn).expect("插入人设");
```

（`material_commands.rs` 与 `collect_pipeline.rs` 都是集成测试，是**外部 crate**——
所以要在顶部 `use ip_desk_lib::domain::test_support;`，
之后就能用短名 `test_support::xxx(...)` 调用。
**仓库里其它集成测试都是这个写法**，`article_commands.rs` / `ipc_contract.rs` 等都是。）

- [ ] **Step 2：搬 `model_defaults.rs` 的 14 处**

- Modify: `src-tauri/tests/model_defaults.rs`

**这个文件的用途特别，别把它搬坏**：它验的是「**实体的 `Default` 值**能被数据库的 CHECK 接受」。

**所以搬的时候，值必须继续从实体上来**——不能改成 `test_support` 里的固定值：

| 原来 | 换成 |
|---|---|
| `INSERT INTO ip_profile ... ('测试','技术','人设')` | `test_support::insert_ip_profile_with(&conn, "测试", "技术", "人设")` |
| `INSERT INTO ip_profile ... ('t','d','p')` | `test_support::insert_ip_profile_with(&conn, "t", "d", "p")` |
| `INSERT INTO article (ip_id, title, content_md, status) VALUES (?,?,?,?)` | `test_support::insert_article_with_status(&conn, article.ip_id, &article.title, &article.content_md, &article.status)` |
| `INSERT INTO publish_record (article_id, platform) VALUES (?,?)` | `test_support::insert_publish_record(&conn, record.article_id, &record.platform)` |
| `INSERT INTO task_run (job, status) VALUES (?,?)` | `test_support::insert_task_run(&conn, &task.job, &task.status)` |
| `INSERT INTO source_config (kind, name, url, enabled) VALUES (?,?,?,?)` | `test_support::insert_source_config(&conn, &source.kind, &source.name, &source.url, source.enabled)` |
| `INSERT INTO material (ip_id, source, title) VALUES (?,?,?)` | `test_support::insert_material_with(&conn, material.ip_id, &material.source, None, &material.title, None)` |
| `INSERT INTO article (ip_id, title, content_md) VALUES (1, 't', 'c')` | `test_support::insert_article(&conn, 1, "t", "c")` |
| `INSERT INTO publish_record (article_id, platform) VALUES (1, 'wechat')` | `test_support::insert_publish_record(&conn, 1, "wechat")` |
| `INSERT INTO comment (record_id, content, sentiment, intent, topic) VALUES (?,?,?,?,?)` | `test_support::insert_comment(&conn, comment.record_id, &comment.content, comment.sentiment.as_deref(), comment.intent.as_deref(), comment.topic.as_deref())`——**按实体值传**，不传字面量 `None`（理由见下） |
| `SELECT created_at FROM article WHERE id = 1` | `test_support::article_created_at(&conn, 1)` |

**三个签名 Task 2 已经按最终形状写好了**（本任务**不用**再改 `domain/test_support.rs`）：

1. `insert_source_config` 有 **`enabled: bool` 参数**——`SourceConfig::default()` 的 `enabled` 是 `true`，而那正是这条测试要验的 CHECK 值，不能靠列的默认值蒙混过关。
2. `insert_material_with` 的 `source` 收 `&str`——传 `&material.source`（`Material.source` 是 `String`）。
3. `insert_comment` 的 `sentiment` / `intent` / `topic` 收 **`Option<&str>`**——那三列的默认值是 `None`（走 SQL NULL），而这正是这条测试要验的东西。

**第 3 条为什么传 `comment.sentiment.as_deref()` 而不是字面量 `None`**：

运行时两者**完全等价**（`Comment::default()` 的那三列就是 `None`，落库都是 SQL NULL），
但**鉴别力不一样**：

- 传字面量 `None`：将来有人把 `Option<String>` 改成 `String`（derive 默认空串），
  `None` 仍能推断成 `Option<&str>` → **编译通过**、插入的仍是 NULL → **测试照样绿**。
  而那条测试的文档注释明说「将来若有人把 `Option<String>` 改成 `String`，这里会红」——
  注释就成了**假话**。
- 传 `.as_deref()`：字段改成 `String` → **编译不过**（套件红）；
  默认值改成 `Some("")` → 撞 CHECK → **断言红**。

所以传**实体值**（原代码传的就是 `comment.sentiment` 等），
这既符合上面「**值必须继续从实体上来**」那条硬要求，也让注释保持为真。

- [ ] **Step 3：写护栏**

- Create: `src-tauri/tests/no_raw_sql.rs`

```rust
//! 裸 SQL 护栏：**测试里不许直接写 SQL**。
//!
//! **为什么有这条**：「SQL 只出现在 `domain/**`」是本仓库的硬约定，
//! 而**测试里写 SQL 是那条规定最容易被绕过的地方**——
//! 测试文件不算「业务代码」，于是裸 SQL 一点一点堆到了几十处。
//!
//! **它扫哪几处**：
//! - `src-tauri/tests/**`（整个文件）；
//! - `src-tauri/src/domain/**`（**从 `mod tests {` 那一行往后**——那之后才是测试模块；
//!   `mod tests {` **必须顶格**，缩进了护栏会**报错**，而不是静默跳过整个文件）；
//! - `src-tauri/src/commands/**`（整个文件——命令层一处 SQL 都不许有）。
//!
//! **它不扫哪几处（说真话）**：
//! - `src-tauri/src/infra/db.rs`——它是**迁移层**，测 CHECK 约束**必须**写 SQL；
//! - `src-tauri/src/domain/test_support.rs`——它就是**约定的家**，
//!   而且它**没有 `mod tests {`**（下面那条按「测试模块」扫的规则扫不到它）。
//!
//! **怎么判「这是 SQL」**：只看**引号后面**那个词。
//! SQL 一定出现在字符串字面量里（`conn.execute("SELECT ...")`），
//! 而中文注释里提到「SELECT」不该被算成违规。
//!
//! **它扫不到自己**：本文件里写着 SQL 的开头词（那是判据本身），
//! 扫自己会把自己判成违规。所以本文件被显式跳过——
//! **但靠的是文件名**（见 `SELF` 常量的注释）：
//! **本文件名不能改**——改名之后护栏会扫到自己、把自己判成违规。
//!
//! **已知边界（一）：只认十二种语句开头**。`WITH ... SELECT`、
//! `CREATE INDEX`、`REPLACE INTO` 这些写法不会被认出来——
//! 本仓库现在没有这种写法，将来有了这条护栏会漏掉它。
//!
//! **已知边界（二）：还会漏三种写法**：
//! - `r#"…"#` **原始字符串**（`#` 紧跟引号，判据只看引号后面）；
//! - **小写** SQL（`"select …"`）；
//! - **跨行**字符串（引号与头词不在同一行）。
//!
//! **误报**：**中文文案不会误判**；会被误判的是**英文串**
//! （比如 `"COMMIT_FAILED"`、`"SELECT count"`），
//! 以及**以 `(` / `{` 开头**的写法（`"SELECT (count)"`、`"UPDATE {x}"`）——
//! 触发集就是下面那个白名单（ASCII 字母/数字/下划线、引号、反引号、
//! 分号、`{`、`(`），**中文不在其中**。
//!
//! **头词表本身没有自检**：漏了一个头词（比如 `WITH `），
//! 护栏**不会报警**——只能靠 review 盯。
//!
//! **头词后面必须跟着一个「SQL 里的字符」**（ASCII 字母/数字/下划线、
//! 引号、反引号、分号，或者 `format!` 的占位符 `{` / `(`）——
//! 否则中文断言消息（`"UPDATE 要把开关写进去"`）会被**误判成 SQL**。

use std::fs;
use std::path::{Path, PathBuf};

/// SQL 语句的开头词。**末尾的空格是词的一部分**——
/// `UPDATE ` 认的是「UPDATE 后面跟着东西」，不认光秃秃的 `UPDATE`。
///
/// **`BEGIN` / `COMMIT` / `ROLLBACK` 后面不带空格**：
/// 它们后面可能**直接跟分号**（`"COMMIT;"`）。
const SQL_HEADS: [&str; 12] = [
    "INSERT INTO",
    "INSERT OR",
    "UPDATE ",
    "SELECT ",
    "DELETE FROM",
    "CREATE TABLE",
    "ALTER TABLE",
    "DROP TABLE",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "PRAGMA ",
];

/// **本护栏自己**：扫自己会把自己判成违规（判据就写在本文件里）。
///
/// **本文件名不能改**——改名之后护栏会扫到自己、把自己判成违规：
/// 它会命中本文件里的十几行（`SQL_HEADS` 的 12 个字面量，
/// 加上注释里那几处带引号的例子），
/// 报错信息会指向一堆莫名其妙的行号。
const SELF: &str = "no_raw_sql.rs";

/// 仓库根目录。`CARGO_MANIFEST_DIR` 是 `src-tauri` 目录，它的上一级才是根。
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri 目录得有上一级")
        .to_path_buf()
}

/// 引号后面是不是一条 SQL 语句。
///
/// **头词后面必须跟着一个「SQL 里的字符」**：ASCII 字母/数字/下划线、
/// 引号、反引号、分号，或者 `format!` 的占位符 `{` 与 `(`。
///
/// **为什么要有这一条**：中文断言消息也可能以 `UPDATE ` 开头
/// （`"UPDATE 要把开关写进去"`）——只看头词会把它**误判成 SQL**，
/// 而一条误报的护栏比没有护栏更糟：它让人以为约定被守着。
///
/// **`{` 与 `(` 为什么也要算**：仓库自己的主力写法就是
/// `format!("SELECT {COLUMNS} FROM article WHERE id = ?1", COLUMNS)`
/// （`domain/article.rs` 等十几处）——头词后面紧跟的是 `{`。
/// 不认它就等于**照抄 domain 的写法就能绕过护栏**，
/// 而那正是这条护栏要堵的洞。
fn looks_like_sql(after_quote: &str) -> bool {
    for head in SQL_HEADS {
        let Some(rest) = after_quote.strip_prefix(head) else {
            continue;
        };
        let rest = rest.trim_start();
        match rest.chars().next() {
            Some(c)
                if c.is_ascii_alphanumeric()
                    || c == '_'
                    || c == '"'
                    || c == '`'
                    || c == ';'
                    || c == '{'
                    || c == '(' =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// 一行里有没有「字符串字面量里的 SQL」。
///
/// **只看引号后面**：引号后面紧跟着 SQL 开头词才算。
/// 中文注释里提到「SELECT」不算——它前面没有引号。
fn line_has_sql(line: &str) -> bool {
    let mut rest = line;
    while let Some(pos) = rest.find('"') {
        let after = &rest[pos + 1..];
        if looks_like_sql(after) {
            return true;
        }
        rest = after;
    }
    false
}

/// 收集一个目录下的所有 `.rs` 文件（**递归**）。
fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for e in entries.flatten() {
        let p = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            out.extend(rust_files(&p));
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
    out
}

/// 扫一个文件，返回**有 SQL 的行号**（从 1 起）。
///
/// `from_line`：只扫这一行往后（domain 的测试模块边界用它）。
fn scan_file(path: &Path, from_line: usize) -> Vec<usize> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut hits = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if i + 1 < from_line {
            continue;
        }
        if line_has_sql(line) {
            hits.push(i + 1);
        }
    }
    hits
}

/// 是不是本护栏自己。
fn is_self(path: &Path) -> bool {
    path.file_name()
        .map(|n| n.to_string_lossy() == SELF)
        .unwrap_or(false)
}

/// **集成测试里一处 SQL 都不许有。**
///
/// **为什么这条最要紧**：集成测试是**外部 crate**，
/// 它们能用的只有公开 API——而「造数」这件事现在有公开 API 了
/// （`domain::test_support`）。用不上就说明那层没造好。
#[test]
fn integration_tests_have_no_raw_sql() {
    let root = repo_root();
    let dir = root.join("src-tauri").join("tests");
    let mut bad: Vec<String> = Vec::new();
    for f in rust_files(&dir) {
        if is_self(&f) {
            continue;
        }
        for line in scan_file(&f, 1) {
            bad.push(format!("{}:{}", f.display(), line));
        }
    }
    assert!(
        bad.is_empty(),
        "集成测试里不许直接写 SQL，改用 domain::test_support:\n{}",
        bad.join("\n")
    );
}

/// **domain 的测试模块里一处 SQL 都不许有。**
///
/// **边界怎么找**：`mod tests {` 那一行（**顶格**）。
/// 不是 `#[cfg(test)]`——`domain/task_run.rs` 里有一个**受 `#[cfg(test)]`
/// 门控的 domain 函数**（`start_with_id`），它的 SQL 归它自己，
/// 不是测试模块里的造数。
///
/// **边界认不出来时要响**：文件里有 `mod tests` 却没有**顶格**的 `mod tests {`
/// 时，整个文件（**含测试模块里的 SQL**）会被**静默跳过**——
/// 「扫不到」和「没有」是两回事，所以这里要**报错**。
#[test]
fn domain_test_modules_have_no_raw_sql() {
    let root = repo_root();
    let dir = root.join("src-tauri").join("src").join("domain");
    let mut bad: Vec<String> = Vec::new();
    let mut boundary: Vec<String> = Vec::new();
    for f in rust_files(&dir) {
        let Ok(text) = fs::read_to_string(&f) else {
            continue;
        };
        // **测试模块的边界**：`mod tests {` 那一行（从 1 起）。
        let Some(pos) = text
            .lines()
            .position(|l| l.starts_with("mod tests {"))
        else {
            // **边界认不出来**：文件里有 `mod tests` 却没有**顶格**的 `mod tests {`。
            // 这时整个文件（含测试模块里的 SQL）会被**静默跳过**——
            // 「扫不到」和「没有」是两回事，所以这里要**响**。
            //
            // **判据是「行首（去缩进后）出现 `mod tests` 就当声明」**：
            // 所以散文行只要**以** `mod tests` 开头，也会被当成声明——
            // 那种写法（`//! mod tests 原本散在…`）会被误报成「没顶格」，
            // 把散文改成**不以** `mod tests` 开头就行。
            if text
                .lines()
                .any(|l| l.trim_start().starts_with("mod tests"))
            {
                boundary.push(format!("{}", f.display()));
            }
            continue;
        };
        for line in scan_file(&f, pos + 1) {
            bad.push(format!("{}:{}", f.display(), line));
        }
    }
    assert!(
        bad.is_empty(),
        "domain 的测试模块里不许直接写 SQL，改用 domain::test_support:\n{}",
        bad.join("\n")
    );
    assert!(
        boundary.is_empty(),
        "这些文件里的 `mod tests {{` 必须顶格、且写成 `mod tests {{`（缩进了或写法变了就认不出测试模块的边界）:\n{}",
        boundary.join("\n")
    );
}

/// **命令层一处 SQL 都不许有。**
///
/// **为什么也扫命令层**：命令层只做「参数校验与事务编排」，
/// SQL 一旦漏到这一层，查询语句就有了第二个落点——
/// 而分层的价值恰恰是「查询语句有了唯一的落点」。
#[test]
fn command_layer_has_no_raw_sql() {
    let root = repo_root();
    let dir = root.join("src-tauri").join("src").join("commands");
    let mut bad: Vec<String> = Vec::new();
    for f in rust_files(&dir) {
        for line in scan_file(&f, 1) {
            bad.push(format!("{}:{}", f.display(), line));
        }
    }
    assert!(
        bad.is_empty(),
        "命令层不许直接写 SQL，SQL 归 domain:\n{}",
        bad.join("\n")
    );
}
```

- [ ] **Step 4：跑门禁**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1
cd src-tauri && cargo clippy --all-targets -j 1 -- -D warnings
```

**三条护栏都要绿。**

- [ ] **Step 5：变异验证**

在 `src-tauri/tests/material_commands.rs` 里**故意插一行**裸 SQL：

```rust
    conn.execute("SELECT COUNT(*) FROM article", []).expect("数一数");
```

→ `integration_tests_have_no_raw_sql` 必须**红**，且报错里**指得出文件名与行号**。

**用 `cp` 备份还原，`diff` 逐字一致，不许 `git checkout --`，不许改护栏让它变绿。**

- [ ] **Step 6：提交**

```bash
git add src-tauri/tests/model_defaults.rs src-tauri/tests/material_commands.rs src-tauri/tests/collect_pipeline.rs src-tauri/tests/no_raw_sql.rs
git commit -m "test: 集成测试里的裸 SQL 搬进 domain/test_support.rs，并加一条裸 SQL 护栏"
```

---

## Task 4：`domain/publish_record.rs`——回填（upsert）+ 列表 + 平台校验

**Files:**
- Create: `src-tauri/src/domain/publish_record.rs`
- Modify: `src-tauri/src/domain/mod.rs`（加 `pub mod publish_record;`）
- Modify: `src-tauri/src/models.rs`（加 `PublishRecordInput` 与 `PublishRecordRow`）

**⚠ 这个任务要在 Task 5 之后做**：下面的代码要用 Task 5 才有的
`article::STATUS_APPROVED` / `article::status_label` / `article::mark_published`。
Task 5 没做完就写这个，**编译不过**。

**背景**：`publish_record` 表**早就存在**（`001_init.sql:97`），唯一索引
`idx_publish_article_platform(article_id, platform)` 也在——
但**全仓库没有任何代码写过它**。本切片是第一次。

**回填是「更新」不是「插入」**：同一篇文章在同一平台**永远只有一条记录**，
数值**不重复累加**（总览计划书 §唯一约束与 upsert 约定已写死这条）。

**回填是「两个写动作」**：写一条发布记录 + 把文章标成已发布。
两者必须**同时**成功或同时失败——只成功一个的话，库里就有一篇
「状态是已发布却没有发布记录」的文章，或者一条
「文章还是待发布却已经有数据了」的记录。**所以这一层自己开事务。**

- [ ] **Step 1：先写失败测试**

`src-tauri/src/domain/publish_record.rs` 的 `mod tests` 里写（**文件还不存在，
先建文件骨架再写测试**）。

**下面这条测试在 Step 3 的整文件代码块里也有一份**（同一份，两处逐字一致）——
Step 3 要把整个文件写进仓库，那一块必须是**完整文件**，所以这条测试在里面。
先在这里写一遍是为了走 TDD：**先让它红**。

- Modify: `src-tauri/src/domain/publish_record.rs`

```rust
    /// **回填是「更新」不是「插入」**：同一篇文章在同一平台回填两次，
    /// 库里**只有一条**记录，数值是**后者**不是两者之和。
    ///
    /// **为什么要钉这条**：唯一索引只保证「不会插出两条」，
    /// 但如果实现写成 `INSERT OR REPLACE`，第二次回填会把 `id` 换掉——
    /// 而 `comment` 表有外键指向 `publish_record(id)`，
    /// 换 id 等于**把已有的评论变成孤儿**。
    ///
    /// **断言里查了 `id`**：不查的话，「实现写成 `INSERT OR REPLACE`」
    /// 这一种回归**照样会绿**（还是一行、数值还是后者）——
    /// 只有把 id 也钉住，才真的抓得住它。
    #[test]
    fn the_second_backfill_updates_instead_of_inserting() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        // **必须是「已批准」**：草稿不许回填（那条另有测试守着）。
        let article_id = test_support::insert_article_with_status(
            &c,
            ip_id,
            "标题",
            "正文",
            article::STATUS_APPROVED,
        )
        .expect("插一篇已批准的");

        let first = input(article_id, "wechat", 10);
        let first_rec = upsert(&pool, &first).expect("第一次回填");
        let second = input(article_id, "wechat", 35);
        let rec = upsert(&pool, &second).expect("第二次回填");

        assert_eq!(rec.views, 35, "数值要是后者，不是 10 + 35");
        // **id 不许换**：换了等于把已有的评论变成孤儿。
        assert_eq!(
            rec.id, first_rec.id,
            "回填不许换 id（换了等于把评论变成孤儿）"
        );
        let rows = list(&c, ip_id, None).expect("列发布记录");
        assert_eq!(rows.len(), 1, "同一篇文章在同一平台只能有一条记录: {rows:?}");
        assert_eq!(rows[0].id, rec.id, "列表里那一条就是刚回填的那一条: {rows:?}");
        assert_eq!(rows[0].views, 35, "数值要被覆盖: {rows:?}");
    }
```

**跑一遍，确认它红**（`upsert` 还不存在 → 编译不过）：

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1 --lib the_second_backfill_updates_instead_of_inserting
```

- [ ] **Step 2：加两个模型**

`src-tauri/src/models.rs`（加在 `PublishRecord` 之后）：

**顶部的 import 也要改**：`use serde::{Deserialize, Serialize};` →
`use serde::{Deserialize, Deserializer, Serialize};`（`null_as_zero` 的 where 子句要用它）。

- Modify: `src-tauri/src/models.rs`

```rust
/// **`null` 当没填**：某个字段没填时，前端可能发 `null` 而不是省略那个键。
///
/// **为什么要这样**：字段是非 `Option` 的类型（`i64` / `String`），
/// serde 收到 `null` 会让**整条**反序列化失败，
/// 回一句**英文**的 serde 错误——而用户可见文案不许出现英文原文。
/// 字段类型不变，只是把 `null` 当成「没填」
/// （数值当 0，字符串当空串）。
fn null_as_zero<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// 回填发布数据时的**输入形状**。
///
/// **`#[serde(default)]` 是有意的**：**没填的数值就是 0**。
///
/// **`null` 也当没填**：五个计数字段、`article_id`、`platform` 送 `null`
/// 与不送那个键是一回事——否则 serde 会让整条反序列化失败，
/// 回一句英文的报错。
///
/// **为什么是 0 而不是「保留旧值」**：回填的是「这个平台**截至此刻**的
/// 累计数据」——用户把阅读数改小了就是改小了，不是「这次不填阅读数」。
/// 这与 `material` 的 last-non-null-wins **不同**（那里是「没填就留着旧的」）。
///
/// **为什么整个结构体都 default**：缺 `article_id` 或 `platform` 时，
/// 后面那道校验会拦下来并给一句中文——比 serde 的英文「missing field」好。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct PublishRecordInput {
    /// 文章 id。
    #[serde(default, deserialize_with = "null_as_zero")]
    pub article_id: i64,
    /// 平台。取值：`wechat` / `xiaohongshu` / `zhihu` / `toutiao`。
    #[serde(default, deserialize_with = "null_as_zero")]
    pub platform: String,
    /// 平台上的文章链接。
    pub url: Option<String>,
    /// 平台上的发布时间。
    pub published_at: Option<String>,
    /// 阅读数。
    #[serde(default, deserialize_with = "null_as_zero")]
    pub views: i64,
    /// 点赞数。
    #[serde(default, deserialize_with = "null_as_zero")]
    pub likes: i64,
    /// 收藏数。
    #[serde(default, deserialize_with = "null_as_zero")]
    pub saves: i64,
    /// 转发数。
    #[serde(default, deserialize_with = "null_as_zero")]
    pub shares: i64,
    /// 涨粉数。
    #[serde(default, deserialize_with = "null_as_zero")]
    pub fans: i64,
}

/// 发布记录**连着文章**（发布页要显示「是哪一篇」）。
///
/// **为什么不用 `PublishRecord` 自己**：那一列存的是 `article_id`，
/// 而用户看到的是**标题**——光有 id 没人认得出是哪篇。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PublishRecordRow {
    pub id: i64,
    pub article_id: i64,
    /// 文章标题。
    pub article_title: String,
    /// 文章当前状态（`draft` / `approved` / `published` / `archived`）。
    pub article_status: String,
    /// 平台。
    pub platform: String,
    pub url: Option<String>,
    pub published_at: Option<String>,
    pub views: i64,
    pub likes: i64,
    pub saves: i64,
    pub shares: i64,
    pub fans: i64,
    pub fetched_at: Option<String>,
    pub created_at: Option<String>,
}
```

- [ ] **Step 3：写 `domain/publish_record.rs`（**整个文件**：实现 + `mod tests`）**

- Create: `src-tauri/src/domain/publish_record.rs`

```rust
//! 发布记录：回填写入（upsert）与列表读取。
//!
//! **为什么这一层自己开事务**：「回填发布数据」是**两个写动作**——
//! 写一条发布记录 + 把文章标成已发布。两者必须**同时**成功或同时失败：
//! 只成功一个的话，库里就有一篇「状态是已发布却没有发布记录」的文章，
//! 或者一条「文章还是待发布却已经有数据了」的记录。
//!
//! **回填是更新，不是插入**：同一篇文章在同一平台**永远只有一条记录**
//! （`001_init.sql` 的唯一索引 `idx_publish_article_platform`），
//! 数值**不重复累加**——回填的是「这个平台截至此刻的累计数据」。
//!
//! **平台那一列的类型是 `String`**（不是 `Platform` 枚举）：
//! 那一列直接承载库里的原始值，收紧类型会波及读库那一层
//! （推迟项 P2-22 已登记）。**校验**照旧做——用的就是
//! `Platform::from_value`，那四个值一个不多一个不少。

use crate::domain::article;
use crate::infra::db::{brief_db_error, DbConn, DbPool};
use crate::models::{Platform, PublishRecord, PublishRecordInput, PublishRecordRow};
use rusqlite::params;

const COLUMNS: &str = "id, article_id, platform, url, published_at, views, likes, saves, \
                       shares, fans, fetched_at, created_at";

/// 列表默认条数。
pub const DEFAULT_LIMIT: i64 = 100;

/// 列表条数上限。
pub const MAX_LIMIT: i64 = 1000;

/// 把传入的 limit 夹到 `[1, MAX_LIMIT]`；`None` 用默认条数。
fn effective_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// 回填发布数据，**并把文章标成已发布**。
///
/// **两件事必须一起成功**：只成功一个的话，库里就有一篇
/// 「状态是已发布却没有发布记录」的文章，或者一条
/// 「文章还是待发布却已经有数据了」的记录。
///
/// **回填是更新，不是插入**：同一篇文章在同一平台永远只有一条记录。
///
/// **没填的数值覆盖成 0**（不是「不填就保留旧值」）：
/// 回填的是「这个平台截至此刻的累计数据」——用户把阅读数改小了就是改小了。
///
/// **「已批准」与「已发布」的文章都能回填**：状态机是
/// `draft → approved → published`，「已发布」由**这个动作**触发——
/// 而它前面的「已批准」是用户说「可以发」的那一步。跳过它，
/// 「已批准」这个状态就没有意义了。
///
/// **为什么「已发布」也能回填**：回填是**更新**——
/// 第一次回填之后文章就变成「已发布」了，而用户要把阅读数**改小**
/// （上次填错了）时**必须还能再回填一次**。只认「已批准」的话，
/// 回填这个功能一辈子只能用一次——那不叫回填。
pub fn upsert(pool: &DbPool, input: &PublishRecordInput) -> Result<PublishRecord, String> {
    // **平台不能是空串**：前端表单还没选平台时会发空串或 `null`
    // （`null` 已被 serde 归一成空串），那句「「」不是可用平台」读着别扭。
    if input.platform.is_empty() {
        return Err("回填发布数据失败: 平台不能为空".to_string());
    }
    // **平台值先自己拦一道**：那一列有 CHECK 约束，写坏了数据库会拒掉——
    // 但数据库给的是「数据不符合约束要求」，**说清不了能填哪几个**。
    // 先拦一道，给用户一句「可用平台: 公众号 / 小红书 / 知乎 / 头条」。
    //
    // **存的是枚举自己的规范值**（`platform.as_str()`）：解析通过了，
    // 它与用户填的那个字符串**逐字相同**（`from_value` 只认那四个值），
    // 用规范值入库，那一列里就只可能是那四个值之一。
    let Some(platform) = Platform::from_value(&input.platform) else {
        return Err(format!(
            "回填发布数据失败: 「{}」不是可用平台（可用平台: {}）",
            input.platform,
            available_platforms()
        ));
    };
    if input.article_id <= 0 {
        return Err("回填发布数据失败: 文章 id 不对".to_string());
    }

    let mut c = crate::infra::db::conn(pool).map_err(|msg| format!("回填发布数据失败: {msg}"))?;
    let tx = c
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("回填发布数据失败: {}", brief_db_error(&e)))?;

    // **文章必须在，而且必须已经批准或已发布**。
    //
    // **两个都放行**：回填是**更新**——第一次回填之后文章就变成
    // 「已发布」了，用户要改一个填错的数字时**必须还能再回填一次**。
    // 只认「已批准」的话，回填一辈子只能用一次。
    //
    // **状态从 `article::read_status` 读**：article 表的 SQL 只留在
    // `domain/article.rs` 一处——这里自己再写一遍，
    // 迟早会把「查无此行」与「真出错」混成一句。
    let status = article::read_status(&tx, input.article_id)?
        .ok_or_else(|| "文章不存在，可能已被删除".to_string())?;
    if status != article::STATUS_APPROVED && status != article::STATUS_PUBLISHED {
        return Err(format!(
            "回填发布数据失败: 文章当前是「{}」，只有「已批准」或「已发布」的文章才能回填",
            article::status_label(&status)
        ));
    }

    // **插 SQL 不写 `created_at`**：那一列由数据库默认值填充。
    // **冲突时也不改 `created_at`**：它是「这条记录第一次建的时间」，
    // 覆盖成回填时间就丢了「这条记录是什么时候开始有的」。
    //
    // **`fetched_at` 每次都更新**：它是「这批数据是什么时候抓回来的」。
    tx.execute(
        "INSERT INTO publish_record
           (article_id, platform, url, published_at, views, likes, saves, shares, fans, fetched_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, datetime('now','localtime'))
         ON CONFLICT(article_id, platform) DO UPDATE SET
           url = excluded.url,
           published_at = excluded.published_at,
           views = excluded.views,
           likes = excluded.likes,
           saves = excluded.saves,
           shares = excluded.shares,
           fans = excluded.fans,
           fetched_at = excluded.fetched_at",
        params![
            input.article_id,
            platform.as_str(),
            input.url,
            input.published_at,
            input.views,
            input.likes,
            input.saves,
            input.shares,
            input.fans,
        ],
    )
    .map_err(|e| format!("回填发布数据失败: {}", brief_db_error(&e)))?;

    // **把文章标成已发布**（**同一把事务里**）：人已经发出去了，
    // 库里的状态要跟上现实。
    //
    // **已经是「已发布」就别再标一遍**：`mark_published` 只认
    // 「已批准」→「已发布」，对已发布的再调一次会报错——
    // 而这次回填**不该**因为「它本来就是已发布」而失败。
    if status == article::STATUS_APPROVED {
        article::mark_published(&tx, input.article_id)?;
    }

    let id: i64 = tx
        .query_row(
            "SELECT id FROM publish_record WHERE article_id = ?1 AND platform = ?2",
            params![input.article_id, platform.as_str()],
            |r| r.get(0),
        )
        .map_err(|e| format!("回填发布数据失败: {}", brief_db_error(&e)))?;
    let record = get_by_id(&tx, id)?;

    // **出错时 `Transaction` 析构自动回滚**，不留半截状态。
    tx.commit()
        .map_err(|e| format!("回填发布数据失败: {}", brief_db_error(&e)))?;
    Ok(record)
}

/// 列出某人设下的发布记录（**连文章标题与状态一起带出来**）。
///
/// **为什么按人设筛**：发布记录本身没有 `ip_id`——
/// 它挂在文章上，而文章挂在人设上。发布页是「某个人设的发布情况」，
/// 所以从 `article` 那边join 过来筛。
pub fn list(
    conn: &DbConn,
    ip_id: i64,
    limit: Option<i64>,
) -> Result<Vec<PublishRecordRow>, String> {
    let limit = effective_limit(limit);
    let sql = "SELECT r.id, r.article_id, a.title, a.status, r.platform, r.url, r.published_at,
                      r.views, r.likes, r.saves, r.shares, r.fans, r.fetched_at, r.created_at
               FROM publish_record r
               JOIN article a ON a.id = r.article_id
               WHERE a.ip_id = ?1
               ORDER BY r.created_at DESC, r.id DESC
               LIMIT ?2";
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("准备发布记录查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![ip_id, limit], row_to_row)
        .map_err(|e| format!("查询发布记录失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取发布记录出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 读一条发布记录。
fn get_by_id(conn: &rusqlite::Connection, id: i64) -> Result<PublishRecord, String> {
    let sql = format!("SELECT {COLUMNS} FROM publish_record WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备发布记录查询失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_record)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "发布记录不存在".to_string(),
            other => format!("读取发布记录失败: {}", brief_db_error(&other)),
        })?;
    Ok(row)
}

/// 一行 → 一条发布记录。
fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<PublishRecord> {
    Ok(PublishRecord {
        id: row.get("id")?,
        article_id: row.get("article_id")?,
        platform: row.get("platform")?,
        url: row.get("url")?,
        published_at: row.get("published_at")?,
        views: row.get("views")?,
        likes: row.get("likes")?,
        saves: row.get("saves")?,
        shares: row.get("shares")?,
        fans: row.get("fans")?,
        fetched_at: row.get("fetched_at")?,
        created_at: row.get("created_at")?,
    })
}

/// 一行 → 一条「连着文章」的发布记录。
fn row_to_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PublishRecordRow> {
    Ok(PublishRecordRow {
        id: row.get("id")?,
        article_id: row.get("article_id")?,
        article_title: row.get("title")?,
        article_status: row.get("status")?,
        platform: row.get("platform")?,
        url: row.get("url")?,
        published_at: row.get("published_at")?,
        views: row.get("views")?,
        likes: row.get("likes")?,
        saves: row.get("saves")?,
        shares: row.get("shares")?,
        fans: row.get("fans")?,
        fetched_at: row.get("fetched_at")?,
        created_at: row.get("created_at")?,
    })
}

/// **四个平台的中文名**（拼成「公众号 / 小红书 / 知乎 / 头条」）。
///
/// **为什么在这里拼**：错误文案要告诉用户「能填哪几个」，
/// 而那四个中文名已经有一份了（`domain::platform::display_name`）——
/// 再抄一份就会分叉。
fn available_platforms() -> String {
    Platform::ALL
        .iter()
        .map(|p| crate::domain::platform::display_name(*p))
        .collect::<Vec<_>>()
        .join(" / ")
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::domain::test_support;
    use crate::infra::db::conn;

    /// 建一个临时库。
    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造一份回填输入。
    fn input(article_id: i64, platform: &str, views: i64) -> PublishRecordInput {
        PublishRecordInput {
            article_id,
            platform: platform.to_string(),
            url: Some("https://example.com/a".to_string()),
            published_at: Some("2026-12-20 10:00:00".to_string()),
            views,
            likes: 1,
            saves: 2,
            shares: 3,
            fans: 4,
        }
    }

    /// 造一篇**已批准**的文章，返回它的 id。
    fn approved_article(conn: &rusqlite::Connection) -> i64 {
        let ip_id = test_support::insert_ip_profile(conn).expect("插人设");
        test_support::insert_article_with_status(conn, ip_id, "标题", "正文", article::STATUS_APPROVED)
            .expect("插已批准的文章")
    }

    /// **回填是「更新」不是「插入」**：同一篇文章在同一平台回填两次，
    /// 库里**只有一条**记录，数值是**后者**不是两者之和。
    ///
    /// **为什么要钉这条**：唯一索引只保证「不会插出两条」，
    /// 但如果实现写成 `INSERT OR REPLACE`，第二次回填会把 `id` 换掉——
    /// 而 `comment` 表有外键指向 `publish_record(id)`，
    /// 换 id 等于**把已有的评论变成孤儿**。
    ///
    /// **断言里查了 `id`**：不查的话，「实现写成 `INSERT OR REPLACE`」
    /// 这一种回归**照样会绿**（还是一行、数值还是后者）——
    /// 只有把 id 也钉住，才真的抓得住它。
    #[test]
    fn the_second_backfill_updates_instead_of_inserting() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        // **必须是「已批准」**：草稿不许回填（那条另有测试守着）。
        let article_id = test_support::insert_article_with_status(
            &c,
            ip_id,
            "标题",
            "正文",
            article::STATUS_APPROVED,
        )
        .expect("插一篇已批准的");

        let first = input(article_id, "wechat", 10);
        let first_rec = upsert(&pool, &first).expect("第一次回填");
        let second = input(article_id, "wechat", 35);
        let rec = upsert(&pool, &second).expect("第二次回填");

        assert_eq!(rec.views, 35, "数值要是后者，不是 10 + 35");
        // **id 不许换**：换了等于把已有的评论变成孤儿。
        assert_eq!(
            rec.id, first_rec.id,
            "回填不许换 id（换了等于把评论变成孤儿）"
        );
        let rows = list(&c, ip_id, None).expect("列发布记录");
        assert_eq!(rows.len(), 1, "同一篇文章在同一平台只能有一条记录: {rows:?}");
        assert_eq!(rows[0].id, rec.id, "列表里那一条就是刚回填的那一条: {rows:?}");
        assert_eq!(rows[0].views, 35, "数值要被覆盖: {rows:?}");
    }

    /// **草稿不许回填**。
    ///
    /// **为什么要这条**：状态机是 `draft → approved → published`，
    /// 「已发布」由**回填**触发——而它前面的「已批准」是用户说「可以发」的那一步。
    /// 跳过它，「已批准」这个状态就没有意义了。
    #[test]
    fn a_draft_article_cannot_be_backfilled() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article_id =
            test_support::insert_article(&c, ip_id, "草稿", "正文").expect("插草稿");

        let err = upsert(&pool, &input(article_id, "wechat", 10))
            .expect_err("草稿不许回填");
        assert!(
            err.contains("已批准"),
            "错误文案要说清是哪一步不对: {err}"
        );
    }

    /// **文章 id 不对要当场拒掉**。
    ///
    /// **为什么要这条**：id 是 0 或负数时，那不是「这篇文章」，
    /// 而是一个根本没进过数据库的值——放它过去只会拿到一句
    /// 「文章不存在」，说清不了真正的原因。
    #[test]
    fn an_invalid_article_id_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let _ = approved_article(&c); // 插一篇，让库不是空的

        let err = upsert(&pool, &input(0, "wechat", 10)).expect_err("id 不对必须被拒");
        assert!(
            err.contains("文章 id 不对"),
            "错误文案要说清是 id 不对: {err}"
        );
    }

    /// **文章不存在要说「不存在」**。
    ///
    /// **为什么这条要钉**：回填的文章早就被人删掉是常事——
    /// 但「不存在」与「数据库坏了」是两回事，说混了用户会以为数据没了。
    #[test]
    fn a_missing_article_is_refused_with_a_missing_article_message() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let _ = approved_article(&c); // 插一篇，让库不是空的
        let missing = 999_999;

        let err = upsert(&pool, &input(missing, "wechat", 10)).expect_err("文章不存在必须被拒");
        assert!(
            err.contains("可能已被删除"),
            "文章不存在要说「可能已被删除」: {err}"
        );
        assert!(
            !err.contains("读取文章状态失败"),
            "文章不存在不是数据库故障，不许说成故障: {err}"
        );
    }

    /// **平台不能是空串**。
    ///
    /// **为什么**：前端还没选平台时会发空串或 `null`——
    /// 说一句「平台不能为空」比说「「」不是可用平台」清楚。
    #[test]
    fn an_empty_platform_is_refused_with_a_clear_message() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let article_id = approved_article(&c);

        let err = upsert(&pool, &input(article_id, "", 10)).expect_err("空平台必须被拒");
        assert!(
            err.contains("平台不能为空"),
            "空平台要说清是平台没填: {err}"
        );
    }

    /// **平台值不对要拦下来，并说清能填哪几个**。
    #[test]
    fn an_unknown_platform_is_refused_with_a_chinese_message() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let article_id = approved_article(&c);

        let err = upsert(&pool, &input(article_id, "douyin", 10))
            .expect_err("未知平台必须被拒");
        assert!(err.contains("douyin"), "错误文案要带上用户填的值: {err}");
        assert!(err.contains("公众号"), "错误文案要说清能填哪几个: {err}");
    }

    /// **回填完，文章的状态必须是「已发布」**。
    ///
    /// **为什么要这条**：「已发布」由回填这个动作触发——
    /// 人已经发出去了，库里的状态要跟上现实。
    /// 这一步与「写发布记录」在**同一把事务**里，所以要么都成，要么都不成。
    #[test]
    fn backfilling_marks_the_article_as_published() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let article_id = approved_article(&c);

        upsert(&pool, &input(article_id, "wechat", 10)).expect("回填");
        let article = article::get(&c, article_id).expect("读回文章");
        assert_eq!(
            article.status, article::STATUS_PUBLISHED,
            "回填之后文章必须是已发布"
        );
    }

    /// **列表要连着文章标题一起带出来**。
    ///
    /// **为什么**：发布记录自己只有 `article_id`——
    /// 光有 id 没人认得出是哪篇。
    #[test]
    fn the_list_carries_the_article_title() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article_id = test_support::insert_article_with_status(
            &c, ip_id, "认得出的标题", "正文", article::STATUS_APPROVED,
        )
        .expect("插已批准的文章");

        upsert(&pool, &input(article_id, "zhihu", 12)).expect("回填");
        let rows = list(&c, ip_id, None).expect("列发布记录");
        assert_eq!(rows.len(), 1, "应该有且只有一条: {rows:?}");
        assert_eq!(rows[0].article_title, "认得出的标题");
        assert_eq!(rows[0].platform, "zhihu");
        assert_eq!(rows[0].views, 12);
        assert_eq!(rows[0].article_status, article::STATUS_PUBLISHED);
    }

    /// **别人的文章不许出现在列表里**。
    #[test]
    fn the_list_is_scoped_to_one_persona() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_a = test_support::insert_ip_profile(&c).expect("插人设 A");
        let ip_b = test_support::insert_ip_profile_with(&c, "人设B", "技术", "人设")
            .expect("插人设 B");
        let article_id =
            test_support::insert_article_with_status(&c, ip_a, "A 的文章", "正文", article::STATUS_APPROVED)
                .expect("插文章");

        upsert(&pool, &input(article_id, "wechat", 10)).expect("回填");
        let rows = list(&c, ip_b, None).expect("列 B 的发布记录");
        assert!(rows.is_empty(), "B 名下不该看到 A 的记录: {rows:?}");
    }

    /// **limit 要夹到 `[1, MAX_LIMIT]`**。
    ///
    /// **为什么要钉这条**：`LIMIT -1` 在 SQLite 里表示「不限」——
    /// 负数漏过去的话，一次就把该人设的全部记录都拉出来了。
    #[test]
    fn the_limit_is_clamped_into_a_sane_range() {
        assert_eq!(effective_limit(None), DEFAULT_LIMIT, "不填就用默认条数");
        assert_eq!(effective_limit(Some(30)), 30, "正常的条数原样用");
        assert_eq!(effective_limit(Some(0)), 1, "0 不是合法条数，夹到 1");
        assert_eq!(effective_limit(Some(-1)), 1, "负数会变成 SQLite 的「不限」，必须夹住");
        assert_eq!(effective_limit(Some(999_999)), MAX_LIMIT, "超上限要夹住");
    }

    /// **`null` 的数值要当 0**。
    ///
    /// **为什么**：前端可能发 `null` 而不是省略那个键——
    /// serde 收到 `null` 本来会让**整条**反序列化失败，回一句英文的报错。
    #[test]
    fn a_null_counter_is_read_as_zero() {
        use serde_json::json;

        let raw = json!({
            "articleId": null,
            "platform": null,
            "views": null,
            "likes": null,
            "saves": 7
        });
        let input: PublishRecordInput =
            serde_json::from_value(raw).expect("null 的数值要当 0，不许整条失败");
        assert_eq!(input.article_id, 0, "null 的文章 id 当 0");
        assert_eq!(input.platform, "", "null 的平台当空串（后面那道校验会说清「平台不能为空」）");
        assert_eq!(input.views, 0, "null 的数值当 0");
        assert_eq!(input.likes, 0, "null 的数值当 0");
        // **正常的数字要照常解析**：否则 `null_as_zero` 改成永远返回 0，
        // 这条用例照样绿，而所有从 JSON 来的计数都会变成 0。
        assert_eq!(input.saves, 7, "正常的数字要照原样解析: {input:?}");
    }
}
```

- [ ] **Step 4：注册模块**

`src-tauri/src/domain/mod.rs` 加一行（按字母序插在 `pub mod platform;` 之后）：

- Modify: `src-tauri/src/domain/mod.rs`

```rust
pub mod publish_record;
```

- [ ] **Step 5：确认 `mod tests` 已经在文件里**

上面那一块就是 `src-tauri/src/domain/publish_record.rs` 的**完整内容**——
`mod tests` 在文件末尾。**把它整段写进仓库**（一个字都不差），
然后跑下面的门禁。

**为什么必须是整段**：计划同步工具（`tools/sync_plan_code.py`）拿这一块
与仓库文件**逐字对照**——它一漂，验收就得回来看「到底哪边错了」。

- [ ] **Step 6：跑门禁 + 变异验证**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1 --lib publish_record
cd src-tauri && cargo test -j 1 --lib
cd src-tauri && cargo test -j 1
cd src-tauri && cargo clippy --all-targets -j 1 -- -D warnings
```

**变异验证**（每条各一次）：

1. 把 upsert 的 `ON CONFLICT ... DO UPDATE SET` 改成 `DO NOTHING` → `the_second_backfill_updates_instead_of_inserting` 必须**红**（第二次回填的数值还是 10）。
2. 把 `article::mark_published(&tx, ...)` 那一行删掉 → `backfilling_marks_the_article_as_published` 必须**红**。
3. 把「只有已批准/已发布能回填」那道闸门整个删掉
   （`if status != article::STATUS_APPROVED && status != article::STATUS_PUBLISHED`）
   → `a_draft_article_cannot_be_backfilled` 必须**红**。
4. 把 `INSERT ... ON CONFLICT ... DO UPDATE SET` 改成
   `INSERT OR REPLACE INTO publish_record (...)`
   → `the_second_backfill_updates_instead_of_inserting` 必须**红**
   （`id` 被换掉：`rec.id` 2 ≠ `first_rec.id` 1——换 id 等于把已有的评论变成孤儿）。
5. 把 `effective_limit` 里的 `.clamp(1, MAX_LIMIT)` 改成 `.max(0)`
   → `the_limit_is_clamped_into_a_sane_range` 必须**红**
   （`Some(-1)` 被 `.max(0)` 变成 0，而 `LIMIT 0` 一条都不返回；
   真正会「一次拉光全部记录」的是**完全不夹**——`LIMIT -1` 在 SQLite 里表示「不限」）。
6. 把 `if input.article_id <= 0` 那道校验删掉
   → `an_invalid_article_id_is_refused` 必须**红**
   （会退化成一句「文章不存在」，说清不了真正的原因）。
7. 把 `article::read_status` 返回的 `Ok(None)` 改成 `Ok(Some(STATUS_APPROVED))`
   （把「不存在」当「已批准」）
   → `a_missing_article_is_refused_with_a_missing_article_message` 必须**红**
   （错误文案就不再是「可能已被删除」了）。
8. 把 `views` 字段的 `deserialize_with = "null_as_zero"` 去掉
   → `a_null_counter_is_read_as_zero` 必须**红**
   （送 `null` 会让**整条**反序列化失败，回一句英文的
   `invalid type: null, expected i64`——英文原文不许进用户可见文案）。
9. 把 `article_id` 字段的 `deserialize_with = "null_as_zero"` 去掉
   → `a_null_counter_is_read_as_zero` 必须**红**
   （`"articleId": null` 同样会让整条反序列化失败，回一句英文的
   `invalid type: null, expected i64`）。
10. 把 `upsert` 里的 `if input.platform.is_empty()` 那道校验删掉
    → `an_empty_platform_is_refused_with_a_clear_message` 必须**红**
    （文案会退化成「「」不是可用平台」，说清不了真正的原因是「平台没填」）。

**用 `cp` 备份还原，`diff` 逐字一致，不许 `git checkout --`，不许删断言。**

- [ ] **Step 7：提交**

```bash
git add src-tauri/src/domain/publish_record.rs src-tauri/src/domain/mod.rs src-tauri/src/models.rs
git commit -m "feat(publish): 发布记录回填写入（upsert）与列表读取"
```

---

## Task 5：`domain/article.rs`——状态流转 `draft → approved → published`

**Files:**
- Modify: `src-tauri/src/domain/article.rs`
- Modify: `src-tauri/src/domain/generate.rs`（`STATUS_DRAFT` 改成引用 article 的那一份）

**⚠ 这个任务要在 Task 4 之前做**：Task 4 的 `domain/publish_record.rs` 要用本任务
才有的 `article::STATUS_APPROVED` / `article::status_label` / `article::mark_published`。

**背景**：`article.status` 是 `String`，CHECK 约束（`001_init.sql:88`）**本来就含**
`'approved'` 与 `'published'` → **本任务不需要写迁移**。

**状态机：`draft → approved → published`，只进不退。**

- [ ] **Step 1：先写失败测试**

`src-tauri/src/domain/article.rs` 的 `mod tests` 里加：

```rust
    /// **批准是「草稿 → 已批准」，而且再批准一次是幂等的**。
    ///
    /// **为什么要钉「幂等」**：界面上那个按钮可能连点两下，
    /// 第二次报错反而吓人——用户会以为第一次其实没成。
    #[test]
    fn approving_a_draft_moves_it_to_approved_and_is_idempotent() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let a = insert(&c, &draft(ip_id, "标题")).expect("写入");

        let approved = approve(&c, a.id).expect("批准");
        assert_eq!(approved.status, STATUS_APPROVED, "草稿批准后要是已批准");

        // **再批准一次是幂等的**（不是错）：界面上那个按钮可能连点两下。
        let again = approve(&c, a.id).expect("再批准一次不该报错");
        assert_eq!(again.status, STATUS_APPROVED);
    }

    /// **「已发布」的文章不能再批准**——那是倒退。
    #[test]
    fn a_published_article_cannot_be_approved_again() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let a = insert(&c, &draft(ip_id, "标题")).expect("写入");
        approve(&c, a.id).expect("批准");
        mark_published(&c, a.id).expect("标成已发布");

        let err = approve(&c, a.id).expect_err("已发布不许再批准");
        assert!(
            err.contains("已发布"),
            "错误文案要说清为什么不行: {err}"
        );
    }

    /// **不存在的文章不许批准**——而且要说清是「不存在」。
    #[test]
    fn approving_an_article_that_does_not_exist_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");

        let err = approve(&c, 999_999).expect_err("不存在的文章不许批准");
        assert!(
            err.contains("可能已被删除"),
            "错误文案要跟别处说同一句话（文章不存在，可能已被删除）: {err}"
        );
    }

    /// **数据库真出错时要说「出错」，不许说「文章不存在」**。
    ///
    /// **为什么要这条**：这句话是上一个缺陷的**守卫**——
    /// 少了它，把「数据库出错」重新说成「文章不存在」的话，
    /// 其它测试照样全绿，缺陷就悄悄回来了。
    #[test]
    fn a_database_failure_is_not_reported_as_a_missing_article() {
        // **故意开一个没有 `article` 表的库**：查询会失败，
        // 于是走到「数据库真出错」那条分支。
        let c = rusqlite::Connection::open_in_memory().expect("开一个内存库");
        let err = read_status(&c, 1).expect_err("没有表的库必须报错，不许当成文章不存在");
        assert!(
            err.starts_with("读取文章状态失败"),
            "数据库出错要说「读取文章状态失败」: {err}"
        );
        assert!(
            !err.contains("不存在"),
            "数据库出错不许说成「文章不存在」: {err}"
        );
    }

    /// **「已归档」的文章不许批准**——归档是「不再发了」。
    #[test]
    fn an_archived_article_cannot_be_approved() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let mut a = draft(ip_id, "标题");
        a.status = STATUS_ARCHIVED.to_string();
        let a = insert(&c, &a).expect("写入");

        let err = approve(&c, a.id).expect_err("已归档不许批准");
        assert!(
            err.contains("已归档"),
            "错误文案要说清文章当前是什么状态: {err}"
        );
    }

    /// **「草稿」不能直接标成「已发布」**。
    ///
    /// **为什么要这条**：「已发布」是「用户确认发出去了」这个事实，
    /// 而「批准」才是用户说「可以发」的那一步。跳过它，
    /// 「已批准」这个状态就没有意义了。
    #[test]
    fn a_draft_article_cannot_be_marked_as_published() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let a = insert(&c, &draft(ip_id, "标题")).expect("写入");

        let err = mark_published(&c, a.id).expect_err("草稿不许直接标成已发布");
        assert!(
            err.contains("草稿"),
            "错误文案要说清文章当前是什么状态: {err}"
        );
    }

    /// **不存在的文章不许标成已发布**。
    #[test]
    fn marking_a_missing_article_as_published_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");

        let err = mark_published(&c, 999_999).expect_err("不存在的文章不许标成已发布");
        assert!(
            err.contains("可能已被删除"),
            "错误文案要跟别处说同一句话（文章不存在，可能已被删除）: {err}"
        );
    }

    /// **「已发布」的文章再标一次要报错，但文案不许自相矛盾**。
    #[test]
    fn marking_a_published_article_as_published_again_says_so_plainly() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let a = insert(&c, &draft(ip_id, "标题")).expect("写入");
        approve(&c, a.id).expect("批准");
        mark_published(&c, a.id).expect("标成已发布");

        let err = mark_published(&c, a.id).expect_err("已发布不许再标一次");
        assert!(
            err.contains("已经是「已发布」"),
            "文案要一眼看出是「已经是已发布」，而不是「不能标成已发布」: {err}"
        );
        assert!(
            !err.contains("不能标成已发布"),
            "文案不许自相矛盾: {err}"
        );
    }

    /// **状态的中文名**：库里存的是英文机器值，用户看到的是中文。
    #[test]
    fn the_status_labels_are_chinese() {
        assert_eq!(status_label(STATUS_DRAFT), "草稿");
        assert_eq!(status_label(STATUS_APPROVED), "已批准");
        assert_eq!(status_label(STATUS_PUBLISHED), "已发布");
        assert_eq!(status_label(STATUS_ARCHIVED), "已归档");
    }

    /// **对不上的状态要把原值带上**：只回一句「未知状态」，
    /// 用户既不知道出了什么事、也没法把它报给我们——
    /// 那正是 `status_label` 要避免的「以为程序坏了」。
    #[test]
    fn an_unknown_status_is_reported_with_its_raw_value() {
        assert_eq!(status_label("瞎写的"), "未知状态（瞎写的）");
    }
```

**`mod tests` 里的 `use crate::domain::test_support;`（Task 2 已经加好了）不许删**——
`use super::*;` 带不进**兄弟模块**的 `use`，删掉这一行
`test_support::insert_ip_profile` 就「找不到名字」。

**跑一遍，确认它红**（`approve` / `mark_published` / `status_label` 还不存在 → 编译不过）：

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1 --lib approving_a_draft_moves_it_to_approved_and_is_idempotent
```

- [ ] **Step 2：加常量与中文名**

- Modify: `src-tauri/src/domain/article.rs`

`src-tauri/src/domain/article.rs`（加在 `MAX_LIMIT` 后面）：

```rust
/// 文章状态：草稿。
pub const STATUS_DRAFT: &str = "draft";
/// 文章状态：已批准（用户说「可以发了」）。
pub const STATUS_APPROVED: &str = "approved";
/// 文章状态：已发布（人已经发出去了）。
pub const STATUS_PUBLISHED: &str = "published";
/// 文章状态：已归档。
pub const STATUS_ARCHIVED: &str = "archived";

/// 文章状态的**中文名**（用户可见文案用）。
///
/// **为什么状态值是英文的、文案却是中文的**：库里存的是机器值
/// （`draft` / `approved` / `published` / `archived`），
/// 用户看到的是中文。两边对不上时用户会以为程序坏了。
///
/// **兜底把原值带上**（`未知状态（xxx）`）：只回一句「未知状态」的话，
/// 用户既不知道出了什么事、也没法把它报给我们——
/// 那正是这个函数要避免的「以为程序坏了」。
pub fn status_label(status: &str) -> String {
    match status {
        STATUS_DRAFT => "草稿".to_string(),
        STATUS_APPROVED => "已批准".to_string(),
        STATUS_PUBLISHED => "已发布".to_string(),
        STATUS_ARCHIVED => "已归档".to_string(),
        other => format!("未知状态（{other}）"),
    }
}
```

- [ ] **Step 3：写 `approve` 与 `mark_published`**

- Modify: `src-tauri/src/domain/article.rs`

`src-tauri/src/domain/article.rs`（加在 `update_draft` 之后）：

```rust
/// 读一篇文章当前的状态。
///
/// **「查无此行」与「数据库真出错」是两回事**：
/// 前者说明文章不存在，后者是故障。两者报同一句「文章不存在」
/// 是**对用户说假话**——真出错了，用户会以为文章被删了，
/// 而真正的错误被丢掉。
///
/// **`Ok(None)` = 文章不存在**；`Err` = 数据库真出错。
///
/// **`pub(crate)` 是给 `domain::publish_record` 用的**：
/// 回填发布数据时它也要读文章的状态——
/// **article 表的 SQL 留在这一层**，别处不自己写一遍
/// （自己写的那份迟早会把「查无此行」与「真出错」混成一句）。
pub(crate) fn read_status(
    conn: &rusqlite::Connection,
    article_id: i64,
) -> Result<Option<String>, String> {
    match conn.query_row(
        "SELECT status FROM article WHERE id = ?1",
        params![article_id],
        |r| r.get(0),
    ) {
        Ok(s) => Ok(Some(s)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(format!("读取文章状态失败: {}", brief_db_error(&e))),
    }
}

/// **批准**一篇文章（`draft → approved`）。
///
/// **只进不退**：已经是「已批准」的再批准一次是**幂等**的
/// （界面上那个按钮可能连点两下，报错反而吓人）；
/// 已经是「已发布」的**拒绝**——把它退回「已批准」等于让用户
/// 以为这篇还能改，而它已经发出去了。
///
/// **`updated_at` 必须显式写**：状态变了，文章也就变了。
///
/// **「文章不存在」与「数据库出错」报的是两句不同的话**：
/// 前者说「文章不存在，可能已被删除」，后者说「读取文章状态失败: …」。
/// 混成一句就是**对用户说假话**。
pub fn approve(conn: &DbConn, article_id: i64) -> Result<Article, String> {
    let n = conn
        .execute(
            "UPDATE article SET status = 'approved', updated_at = datetime('now','localtime')
             WHERE id = ?1 AND status = 'draft'",
            params![article_id],
        )
        .map_err(|e| format!("批准文章失败: {}", brief_db_error(&e)))?;
    if n == 0 {
        // **没改到行**：要么文章不存在，要么状态不是草稿。
        match read_status(conn, article_id)? {
            // **文章不存在**。
            None => return Err("文章不存在，可能已被删除".to_string()),
            // **已经是「已批准」**：**幂等**——返回那一份，**不报错**
            // （界面上那个按钮可能连点两下，报错反而吓人）。
            Some(s) if s == STATUS_APPROVED => return get(conn, article_id),
            // **「已发布」**：倒退——把它退回「已批准」等于让用户
            // 以为这篇还能改，而它已经发出去了。
            Some(s) if s == STATUS_PUBLISHED => {
                return Err("文章已发布，不能再改状态".to_string())
            }
            // **别的状态**（比如「已归档」）：说清当前是什么。
            Some(s) => {
                return Err(format!("文章当前是「{}」，不能批准", status_label(&s)))
            }
        }
    }
    get(conn, article_id)
}

/// 把一篇文章标成「已发布」（`approved → published`）。
///
/// **只进不退**：`draft` 的文章**不能**直接标成已发布——
/// 「已发布」是「用户确认发出去了」这个事实，
/// 而「批准」才是用户说「可以发」的那一步。跳过它，
/// 「已批准」这个状态就没有意义了。
///
/// **再标一次会报错**（**不像 `approve` 那样幂等**）：
/// 已经是「已发布」的文章再标一次，报「文章已经是「已发布」」。
/// **调用方要先查状态**（Task 4 的 `upsert` 就是这么做的）。
///
/// **收 `&rusqlite::Connection` 而不是 `&DbConn`**：它要能进
/// `domain::publish_record` 的那把事务——「写发布记录」与
/// 「改文章状态」必须**同时**成功或同时失败。
/// 手里是 `&DbConn` 的地方**直接传 `conn`** 即可（解引用一次）。
pub fn mark_published(conn: &rusqlite::Connection, article_id: i64) -> Result<(), String> {
    let n = conn
        .execute(
            "UPDATE article SET status = 'published', updated_at = datetime('now','localtime')
             WHERE id = ?1 AND status = 'approved'",
            params![article_id],
        )
        .map_err(|e| format!("标记文章已发布失败: {}", brief_db_error(&e)))?;
    if n == 0 {
        // **没改到行**：要么文章不存在，要么状态不是「已批准」。
        return Err(match read_status(conn, article_id)? {
            None => "文章不存在，可能已被删除".to_string(),
            // **已经是「已发布」**：说清楚是「已经」——
            // 别写成「不能标成已发布」，那句话读起来像
            // 「已发布的文章不能标成已发布」，自相矛盾。
            Some(s) if s == STATUS_PUBLISHED => "文章已经是「已发布」".to_string(),
            Some(s) => format!("文章当前是「{}」，不能标成已发布", status_label(&s)),
        });
    }
    Ok(())
}
```

- [ ] **Step 4：把 `generate.rs` 里那份重复的 `STATUS_DRAFT` 换掉**

- Modify: `src-tauri/src/domain/generate.rs`

`src-tauri/src/domain/generate.rs` 里有一份自己的 `STATUS_DRAFT`。
**两份同名常量迟早分叉**——把它改成引用 article 的那一份：

```rust
// 删掉 generate.rs 里那份本地常量，改用 article 的：
use crate::domain::article::STATUS_DRAFT;
```

（`generate.rs` 里 `status: STATUS_DRAFT.to_string()` 那处**不用改**。）

- [ ] **Step 5：跑门禁 + 变异验证**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1 --lib domain::article
cd src-tauri && cargo test -j 1
cd src-tauri && cargo clippy --all-targets -j 1 -- -D warnings
```

**变异验证**（三条）：

1. 把 `approve` 的 `WHERE id = ?1 AND status = 'draft'` 里的 `AND status = 'draft'` 删掉 → `a_published_article_cannot_be_approved_again` 必须**红**（已发布的会被改成已批准）。
2. 把 `mark_published` 的 `AND status = 'approved'` 删掉 → `a_draft_article_cannot_be_marked_as_published` 必须**红**。
3. 把 `status_label` 的 `STATUS_APPROVED => "已批准"` 改成 `"approved"` → `the_status_labels_are_chinese` 必须**红**。

**用 `cp` 备份还原，`diff` 逐字一致，不许 `git checkout --`，不许删断言。**

- [ ] **Step 6：提交**

```bash
git add src-tauri/src/domain/article.rs src-tauri/src/domain/generate.rs
git commit -m "feat(article): 文章状态流转 draft → approved → published（只进不退）"
```

---

## Task 6：`commands/publish.rs`——3 个命令 + 取消语义

**Files:**
- Create: `src-tauri/src/commands/publish.rs`
- Modify: `src-tauri/src/commands/mod.rs`（加 `pub mod publish;`）
- Modify: `src-tauri/src/lib.rs`（注册 3 个命令）
- Modify: `src-tauri/src/commands/article.rs`（取消语义：`cancelled` 而不是 `failed`；落库前再查一次取消标记）
- Modify: `src-tauri/src/domain/generate.rs`（`store_generated` 拆出 `build_draft`）
- Modify: `src-tauri/src/domain/task_run.rs`（`TERMINAL_STATUSES` 改成 `pub`）
- Test: `src-tauri/tests/publish_commands.rs`（Create）

**两个主题**：① 发布相关的 3 个命令；② **取消语义**（用户主动取消 → 任务行写 `cancelled`，不是 `failed`；而且取消被受理后**结果不保**）。

- [ ] **Step 1：写 `commands/publish.rs`**

- Create: `src-tauri/src/commands/publish.rs`

```rust
//! 发布相关的命令层。
//!
//! **三个命令**：
//! - `approve_article`：批准一篇文章（`draft → approved`）；
//! - `upsert_publish_record`：回填发布数据（**更新**不是追加），并把文章标成已发布；
//! - `list_publish_records`：列出某人设下的发布记录。
//!
//! **命令层只做编排**：校验在 domain（`domain::publish_record`），
//! 事务也在 domain（回填与改状态必须一起成功）。

use crate::domain::article;
use crate::domain::publish_record;
use crate::models::{Article, PublishRecord, PublishRecordInput, PublishRecordRow};
use crate::state::AppState;

/// 批准一篇文章。
///
/// **返回落库后那一份**：前端要拿新的 `status` 刷新界面——
/// 返回旧的等于界面显示「草稿」而库里已经是「已批准」。
#[tauri::command]
pub async fn approve_article(
    state: tauri::State<'_, AppState>,
    article_id: i64,
) -> Result<Article, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        article::approve(&c, article_id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("批准文章", &e))?
}

/// 回填发布数据。
///
/// **入参是一整个 `input` 对象**：它有 9 个字段，
/// 平铺成 9 个命令参数的话，参数名一改前端就传不对。
#[tauri::command]
pub async fn upsert_publish_record(
    state: tauri::State<'_, AppState>,
    input: PublishRecordInput,
) -> Result<PublishRecord, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || publish_record::upsert(&pool, &input))
        .await
        .map_err(|e| crate::error::blocked_task_failed("回填发布数据", &e))?
}

/// 列出某人设下的发布记录。
#[tauri::command]
pub async fn list_publish_records(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    limit: Option<i64>,
) -> Result<Vec<PublishRecordRow>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        publish_record::list(&c, ip_id, limit)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取发布记录", &e))?
}
```

- [ ] **Step 2：注册命令**

`src-tauri/src/commands/mod.rs` 加一行（按字母序插在 `pub mod material;` 之后）：

- Modify: `src-tauri/src/commands/mod.rs`

```rust
pub mod publish;
```

`src-tauri/src/lib.rs` 的 `generate_handler!` 里加三条（**放在 `commands::rewrite::*` 之后**）：

- Modify: `src-tauri/src/lib.rs`

```rust
            commands::publish::approve_article,
            commands::publish::upsert_publish_record,
            commands::publish::list_publish_records,
```

- [ ] **Step 3：取消语义——`cancelled` 而不是 `failed`**

- Modify: `src-tauri/src/commands/article.rs`

**几处改动，都在 `src-tauri/src/commands/article.rs`**（(a) 是 Task 1 已经改好的）：

**(a) 终态判断改用 domain 的白名单**（**Task 1 已经改好了**——Task 1 把
`TERMINAL_STATUSES` 提成 `pub` 并让命令层改用它，所以**这一处不用再动**。
下面是改好之后的最终形状，留在这儿是为了让你知道它长什么样）：

```rust
/// 这个状态是不是**终态**（跑完了，再取消没有意义）。
///
/// **用 domain 的白名单，不在这里自己抄一份**：
/// 抄一份的话，domain 那边一加状态（比如加过 `cancelled`），
/// 这里就会漏——漏掉的后果是「已取消的任务再点取消时**不报**
/// 『任务已经结束，无需取消』」，于是取消标记被插进去后**没人清**
/// （没有任务体会来消费它），进程全局集合里的标记**永久泄漏**。
fn is_terminal_status(status: &str) -> bool {
    task_run::TERMINAL_STATUSES.contains(&status)
}
```

**`domain/task_run.rs` 里 `TERMINAL_STATUSES` 已经是 `pub`**（Task 1 改的）：

```rust
/// 任务的**终态**（跑完了）。
///
/// **这是 `finish_if_not_finished` 允许的终态入参白名单**——
/// 它管的是「**允许把任务写成哪些终态**」，不是「哪些行算已结束」。
/// 后者由那条 UPDATE 自带的 `AND status IN ('queued','running')` 守卫管：
/// 已结束的行**不再被改**。
///
/// **`cancelled` 在这里意味着**：取消是一个终态——
/// `finish_if_not_finished` **接受**它（不会报「未知的任务终态」），
/// 且**已经结束的行不再被改成别的终态**。
///
/// **为什么是 `pub`**：命令层要靠它判断「这个任务还能不能取消」
/// （`commands/article.rs` 的 `is_terminal_status`）。
/// **命令层自己再抄一份的话，domain 那边一加状态，命令层就会漏**——
/// 漏掉的后果是「已取消的任务再点取消时不报『任务已经结束』」，
/// 取消标记插进去后没人清，进程全局集合里的标记**永久泄漏**。
pub const TERMINAL_STATUSES: [&str; 3] = [STATUS_SUCCESS, STATUS_FAILED, STATUS_CANCELLED];
```

**(b) 生成阶段：取消写 `cancelled`**（模型报错那条路 + 「拿到整篇之后」那道检查）：

**先加一个模块级常量**（取消的**各个出口**都返回它，分类时也拿它比对）：

```rust
/// 取消这条路的**固定文案**（模块级常量）。
///
/// **为什么用常量而不是各写各的**：分类时要认「这次失败是不是取消造成的」，
/// 认法就是比对这句话——**两边共用同一个常量**，
/// 改文案时只改这一处，比对不会失配。
///
/// **注意与另一处的区别**：「用户有没有点过取消」靠**取消标记**认
/// （标记不会变）；这里判断的是「**这次失败是不是取消造成的**」，
/// 是另一件事——所以才看取消出口返回的那句话。
const CANCELLED_MESSAGE: &str = "生成已取消";
```

**模型报错那条路**（`generator.generate` 的 `Err` 分支）：

```rust
    let raw = match generator.generate(req, chunk_sink).await {
        Ok(raw) => raw,
        Err(e) => {
            // **取消标记在场 → 写 `cancelled`，不是 `failed`**（终审 P1-9）：
            // 用户是自己点的取消，模型这一次的错（超时／5xx／断流）**只进日志**——
            // 结果本来就要丢弃，给用户显示红色「失败」是误导。
            //
            // **错误不许凭空消失**：它进 `tracing`（英文原文只进日志），
            // 用户可见的文案只说「生成已取消」。
            if is_cancelled(task_id) {
                tracing::warn!(error = %e, "取消期间模型报错");
                let msg = CANCELLED_MESSAGE.to_string();
                finish_task(
                    &pool,
                    JOB_GENERATE,
                    task_id,
                    task_run::STATUS_CANCELLED,
                    &msg,
                    "生成已取消",
                    &sink,
                )
                .await;
                return Err(msg);
            }
            finish_task(
                &pool,
                JOB_GENERATE,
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
```

**「拿到整篇之后」那道取消检查**（**不许删**——它是「用户取消的任务永远不会
显示成失败」那条**兜底**：用户点了取消 → 任务当场结束为 `cancelled` →
后面「模型没吐标题」「素材不属于该人设」「数据库出错」这些**根本没机会发生**）：

```rust
    // **分界线就落在下面这道检查**：
    // - **生成阶段**（模型调用 → 这道检查）：取消标记在场 → 一律 `cancelled`，
    //   模型的错只进 `tracing`——用户点了取消，后面的落库压根不发生；
    // - **落库阶段**（这道检查之后）：取消出口返回的那句话 → `cancelled`，
    //   别的真实错误 → `failed` + **原错误文案如实进任务行**。
    //
    // **取消在拿到整篇之后才生效**：一次 `await` 中途砍流会漏掉半个响应。
    if is_cancelled(task_id) {
        let msg = CANCELLED_MESSAGE.to_string();
        finish_task(
            &pool,
            JOB_GENERATE,
            task_id,
            task_run::STATUS_CANCELLED,
            &msg,
            "生成已取消",
            &sink,
        )
        .await;
        return Err(msg);
    }
```

**(c) 落库失败那条路：按「这次失败是不是取消造成的」分**：

```rust
    // **落库/回填失败也要把任务标成失败**。
    //
    // 少了这一段，这条任务会永远停在「执行中」——任务中心里看得见，
    // 但它既不是成功也不是失败，用户完全没法判断发生了什么。
    let ready = match store_result(&pool, &profile, &target, &raw, task_id).await {
        Ok(r) => r,
        Err(e) => {
            // **这里是落库阶段**：取消标记可能在「拿到整篇之后」那道检查
            // **之后**才被受理（用户点了取消，而那一刻已经过了那道检查）。
            //
            // **按「这次失败是不是取消造成的」分**：
            // - 取消检查那条路返回的 → `cancelled`（用户自己点的取消）；
            // - 别的错误（数据库出错／素材归属不符／质检失败）→ `failed`，
            //   **原错误文案如实进任务行**——原因不许被「生成已取消」吃掉。
            //
            // **为什么不能只看取消标记**：标记只说明「用户点过取消」，
            // 不说明「这次失败是取消造成的」。用户点了取消、
            // 同一时刻数据库又出了错——那是**一次真实的失败**，
            // 记成「已取消」会让原因彻底消失。
            let cancelled = e == CANCELLED_MESSAGE;
            if !cancelled && is_cancelled(task_id) {
                tracing::warn!(error = %e, "用户取消期间仍发生一次真实失败，按真实原因记");
            }
            let status = if cancelled {
                task_run::STATUS_CANCELLED
            } else {
                task_run::STATUS_FAILED
            };
            let msg = if cancelled { CANCELLED_MESSAGE.to_string() } else { e };
            let progress_message = if cancelled { "生成已取消" } else { "生成失败" };
            finish_task(
                &pool,
                JOB_GENERATE,
                task_id,
                status,
                &msg,
                progress_message,
                &sink,
            )
            .await;
            return Err(msg);
        }
    };
```

**(d) 加一条**测试缝**：把「取消在「拿到整篇之后」那道检查**之后**、落库**之前**被受理」这个场景变成可测的。

**为什么要这个缝**：终审要求「取消被受理后不保结果」，而
「取消在「拿到整篇之后」那道检查**之后**、落库**之前**被受理、
紧接着落库又失败」这个场景在真实时间线上**没法稳定复现**——
得掐准那几十毫秒。
仓库里已有同样的做法（`cancel_task_with` 的可注入 reader）。

**做法**：`run_generate_job` 变成**薄包装**，转调一个带缝的新函数；
生产路径传 `None`（**零改动已有调用点**）：

```rust
/// 跑一次生成（**不带测试缝**）：生产路径与绝大多数测试走这里。
///
/// **薄包装**：真正的活儿在 [`run_generate_job_with`]——
/// 生产路径没有「在落库前插手」的需求，所以这条缝传 `None`。
async fn run_generate_job(
    input: GenerateInput,
    sink: ProgressSink,
    chunk_sink: ChunkSink,
    on_ready: ReadySink,
) -> Result<ArticleReady, String> {
    run_generate_job_with(input, sink, chunk_sink, on_ready, None).await
}

/// 跑一次生成：标记开始 → 调模型 → 质检 → 落库 → 收尾。
///
/// **不依赖 Tauri**：进度出口与流式出口都是注入的 sink，
/// 所以这段编排能被单测直接驱动。
///
/// **因此这里不许出现 `tauri::` 符号**：需要挪到别的线程上跑就用
/// `tokio::task::spawn_blocking`（`commands::job` 里也是这么约定的）。
///
/// **`before_store`**：在「拿到整篇之后」那道取消检查**之后**、
/// 「开始落库」**之前**调用一次（没有就是 `None`）。
///
/// **为什么要有这个缝**：终审要求「取消被受理后不保结果」，
/// 而「取消在「拿到整篇之后」那道检查**之后**、落库**之前**被受理、
/// 紧接着落库又失败」这个场景在真实时间线上**没法稳定复现**——
/// 得掐准那几十毫秒。
/// 仓库里已有同样的做法（`cancel_task_with` 的可注入 reader）。
///
/// **生产路径传 `None`**：没有生产场景需要在这里插手。
async fn run_generate_job_with(
    input: GenerateInput,
    sink: ProgressSink,
    chunk_sink: ChunkSink,
    on_ready: ReadySink,
    before_store: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Result<ArticleReady, String> {
```

**缝在哪里被调用**（在 (b) 那道检查**之后**、落库**之前**）：

```rust
    // **测试缝**：在「拿到整篇之后」那道检查**之后**、落库**之前**插一下。
    // 生产路径是 `None`（见 [`run_generate_job`]）。
    if let Some(f) = &before_store {
        f();
    }
```

- [ ] **Step 4：落库前再查一次取消标记（终审 P1-7）**

- Modify: `src-tauri/src/commands/article.rs`

**现在只查一次**（拿到整篇之后）——从那次查到**真正插库**之间还有
「质检 + 相似度比对 + 插库」这段时间（几十到几百毫秒）。
用户在这窗口里点取消，取消**被受理**了，结果却照样落库。

**做法**：把 domain 的写入**拆成两步**，让「查取消」能插在质检之后、插库之前。

**(a) `domain/generate.rs`：把 `store_generated` 拆成 `build_draft`（只算不写）+ 插入**

```rust
/// 把质检结果拼成一篇**待入库**的文章（**不写库**）。
///
/// **为什么要拆出来**：写库之前要再问一次「用户是不是取消了」——
/// 那个问题必须问在**质检之后、插库之前**。不拆的话，
/// 「问」与「写」之间隔着整个质检过程（几十到几百毫秒），
/// 那个窗口里取消会被受理、结果却照样落库（终审 P1-7）。
///
/// **拆出来的另一个好处**：调用方能自己决定**写不写**——
/// 命令层要在这里插一道「取消了吗」的检查。
///
/// **下面四条落库不变量就挂在里**（**生产路径走的就是它**：
/// `build_draft` + `article_store::insert`）：
///
/// 1. **落库顺序**：先质检再落库——质检报告要写进 `article.quality_note`，
///    所以必须先拿到报告再插。
/// 2. **命中禁用词也照常落库**（状态 `draft`）：拦截的语义是
///    「改干净之前存不进草稿」，不是「不生成」。
///    真正拒绝的是 `save_draft`——见 `domain::qc::blocked_message`。
/// 3. **`sim_score` 显式写**：报告里的 `sim_score` 是 `Option<f64>`，
///    「没比过」时是 `None`——省略这一列会存成 `0.0`（列默认值），
///    「没比过」与「打了 0 分」就混成了一件事。
/// 4. **不写 `created_at` / `updated_at`**：两列由数据库默认值填充。
pub fn build_draft(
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
    Ok((draft, report))
}

/// 质检并落库。**给「不关心取消」的调用方用**。
///
/// **现在只有测试在调它**——生产路径走的是 `build_draft` + `article_store::insert`
/// （命令层要在质检与插库之间插一道取消检查）。
///
/// **那四条落库不变量写在 [`build_draft`] 上**（生产路径走的是它）：
/// 落库顺序／命中禁用词也照常落库／`sim_score` 显式写／不写 `created_at`。
pub fn store_generated(
    conn: &DbConn,
    profile: &IpProfile,
    material_id: Option<i64>,
    title: &str,
    content: &str,
    history: &[String],
) -> Result<(Article, QualityReport), String> {
    let (draft, report) = build_draft(profile, material_id, title, content, history)?;
    let stored = article_store::insert(conn, &draft)?;
    Ok((stored, report))
}
```

**(b) `commands/article.rs` 的 `store_new_article`：改成「先算、再问、最后写」**

```rust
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

        // **先算，不写**：质检与相似度比对要几十到几百毫秒——
        // 那段时间里用户可能点了取消。
        let (draft, report) = generate::build_draft(&profile, material_id, &title, &content, &history)?;

        // **落库前再问一次取消**（终审 P1-7）。
        //
        // **这是整条路上唯一的一道取消检查**：问得太早（比如拿到整篇就问），
        // 问与写之间还隔着质检——那个窗口里取消会被受理、结果却照样落库；
        // 而在这里问，问与写之间**只剩一次 INSERT**。
        //
        // **插库之后还有一个窄窗口**：从插库到任务行变成终态
        // （`write_task_result(SUCCESS)`）之间，任务行还是「执行中」——
        // 那段时间里取消仍会被受理，而文章已经落库了（已登记为推迟项）。
        //
        // **返回的是那个模块级常量**：命令层要靠比对这句话
        // 认出「这次失败是不是取消造成的」（见 `run_generate_job`）。
        if is_cancelled(task_id) {
            return Err(CANCELLED_MESSAGE.to_string());
        }

        // **最后才写**。
        let article = article_store::insert(&c, &draft)?;
        Ok((article, report))
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("落库生成的文章", &e))??;
```

**「问与写之间只剩一次 INSERT」这句话只覆盖「检查 → 插库」**：插库之后到
任务行变成终态（`write_task_result(SUCCESS)`）之前，任务行还是「执行中」——
那段时间里取消**仍会被受理**，而文章已经落库了。
这一轮**只登记、不改行为**（见 §二 表尾那条推迟项）。

**`rewrite_section` 那一路（局部重写）也要加同样的检查**——
它在 `article_store::update_draft` 之前加一句：

```rust
        // **写回前再问一次取消**（终审 P1-7）：与整篇生成同一道理。
        // **返回的是那个模块级常量**：命令层要靠比对这句话
        // 认出「这次失败是不是取消造成的」（见 `run_generate_job`）。
        if is_cancelled(task_id) {
            return Err(CANCELLED_MESSAGE.to_string());
        }
```

- [ ] **Step 5：写七条取消语义的测试**

- Modify: `src-tauri/src/commands/article.rs`

**前三条对着三条变异**（见 Step 7），**后四条对着取消分类的四条新变异**：
- `a_cancelled_generation_with_a_failing_model_is_still_cancelled`（T1）：
  取消期间模型报错 → 任务行写 `cancelled`（不是 `failed`）；
- `a_real_storage_failure_is_not_hidden_by_a_cancellation`（T2）：
  **一次真实的失败**不许被「用户点过取消」吃掉（**用测试缝**把取消
  安排在「拿到整篇之后」那道检查**之后**、落库**之前**被受理）；
- `a_cancelled_generation_with_a_bad_model_output_is_still_cancelled`（T3）：
  取消期间模型输出还不合法 → 任务行写 `cancelled`
  （**钉住「拿到整篇之后」那道检查的存在**）；
- `a_cancellation_accepted_after_the_model_answered_stores_nothing`（T4）：
  取消在模型答完之后被受理 → **什么也不许落库**（用测试缝）。

**少一条，就有一条变异没人挡**。
**放在 `mod tests` 末尾**——测的都是**私有函数**
（`run_generate_job` / `run_generate_job_with` / `store_new_article` /
`cancel_task`），外部的集成测试碰不到。

**本文件顶部的 `use` 已经带进来了** `article_store`（`domain::article` 的别名）、
`task_run`、`generate`、`prompt`、`TextGenerator`——
`mod tests` 里 `use super::*;` 就能用，**不用再写一遍**。

```rust
    /// **取消过的生成，任务行写 `cancelled` 而不是 `failed`**。
    ///
    /// 用户是自己点的取消——任务中心给它显示红色「失败」是误导（终审 P1-9）。
    ///
    /// **怎么造出「取消过」**：先 `mark_cancelled` 再跑作业。
    /// 作业体跑到「拿到整篇之后」那道检查时会看到标记，走取消那条路。
    #[tokio::test]
    async fn a_cancelled_generation_marks_the_task_cancelled_not_failed() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let ip_id = p.id;
        let task_id = seed_task(&pool, next_test_task_id());
        // **先打上取消标记**：模拟用户在模型吐字期间点了取消。
        mark_cancelled(task_id);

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
        .expect_err("取消过的生成该失败");

        assert_eq!(err, CANCELLED_MESSAGE, "错误文案应是取消: {err}");

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(
            row.status,
            task_run::STATUS_CANCELLED,
            "用户自己点的取消，任务行不该写成失败"
        );

        // **取消没有回执**：前端据此判定这次生成没成。
        assert!(
            !log.tags().iter().any(|t| t == "ready"),
            "取消不该有回执，实际: {:?}",
            log.tags()
        );

        // **取消也不该落库**：正文是取消之后才吐出来的。
        let articles = article_store::list(&c, ip_id, None, None).expect("列文章");
        assert!(
            articles.is_empty(),
            "取消过的生成不该留下文章: {articles:?}"
        );
    }

    /// **落库前要再问一次取消**（终审 P1-7）。
    ///
    /// **为什么这道检查不能省**：拿到整篇之后已经查过一次取消，
    /// 但从那次查问到**真正插库**之间还隔着质检与相似度比对
    /// （几十到几百毫秒）。用户在这个窗口里点取消，取消**被受理**了，
    /// 结果却照样落库——用户看到的是一篇凭空出现的文章。
    ///
    /// **为什么直接测 `store_new_article`**：那正是「查取消 → 插库」
    /// 这一段代码所在的地方；它收 `task_id`，标记在就拒绝。
    #[tokio::test]
    async fn a_cancelled_task_does_not_store_the_article() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = next_test_task_id();
        // **先打上取消标记**：模拟用户在质检的那段时间里点了取消。
        mark_cancelled(task_id);

        let raw = format!("幂等设计三问\n\n{}", good_body());
        let err = store_new_article(&pool, &p, None, &raw, task_id)
            .await
            .expect_err("取消过就不该落库");
        assert_eq!(err, CANCELLED_MESSAGE, "错误文案应是取消: {err}");

        let c = conn(&pool).expect("取连接");
        let articles = article_store::list(&c, p.id, None, None).expect("列文章");
        assert!(
            articles.is_empty(),
            "取消过的生成不该留下文章: {articles:?}"
        );

        // **收尾**：取消标记是进程全局的，测完要清掉（别留给别的用例）。
        clear_cancelled(task_id);
    }

    /// **取消过的任务不该被取消第二次**。
    ///
    /// `cancelled` 也是**终态**：取消过的任务再点一次取消，既没意义，
    /// 又会留下一个**永远没人清**的取消标记（没有任务体会来清它）。
    ///
    /// **这条守的是终态清单**：命令层以前自己写了一份 `success` / `failed`，
    /// 漏掉 `cancelled`——domain 那边一加状态，这里就会漏。
    #[test]
    fn cancelling_an_already_cancelled_task_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task_id = seed_task(&pool, next_test_task_id());
        task_run::mark_running(&c, task_id).expect("标记运行");
        task_run::finish(&c, task_id, task_run::STATUS_CANCELLED, Some("生成已取消"))
            .expect("写取消");

        let err = cancel_task(&pool, task_id).expect_err("取消过的任务不该能取消第二次");
        assert!(
            err.contains("任务已经结束"),
            "应说明任务已经结束，实际: {err}"
        );
        assert!(
            !is_cancelled(task_id),
            "拒绝取消时不该留下取消标记（没有任务体会来清它）"
        );
    }

    /// **取消过、而模型又报错 → 任务行写 `cancelled`，不是 `failed`**。
    ///
    /// **失败场景**：生成中用户点了取消 → 取消被受理、标记入库 →
    /// 但模型客户端没有中断能力，请求继续跑 → 随后它超时／5xx／断流。
    /// 那时用户**已经不要这个结果了**，给他显示红色「失败」是误导
    /// （终审 P1-9）——而且同一个用户动作会因为「模型恰好有没有报错」
    /// 而落到 `cancelled` 或 `failed` 两个状态。
    ///
    /// **错误不许凭空消失**：模型那一次的原始报错进 `tracing`，
    /// 用户可见的文案只说「生成已取消」。
    ///
    /// **为什么现有用例抓不住**：它们都走 `FakeGenerator::ok`（成功分支）。
    #[tokio::test]
    async fn a_cancelled_generation_with_a_failing_model_is_still_cancelled() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool, next_test_task_id());
        // **先打上取消标记**：模拟用户在模型请求还在跑的时候点了取消。
        mark_cancelled(task_id);

        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        // **模型又报错**：取消被受理之后，请求并没有真的停掉。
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
        .expect_err("模型报错该失败");

        assert_eq!(
            err, CANCELLED_MESSAGE,
            "取消期间模型报错，错误文案应是取消: {err}"
        );

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(
            row.status,
            task_run::STATUS_CANCELLED,
            "用户自己点的取消，任务行不该写成失败（哪怕模型恰好又报错了）"
        );
        // **模型那一次的报错不许出现在任务行里**：结果本来就要丢弃。
        let msg = row.message.as_deref().expect("取消的任务行应有说明");
        assert!(
            !msg.contains("400"),
            "取消之后不该把模型的原始报错当成失败原因，实际: {msg}"
        );

        // **取消没有回执**：前端据此判定这次生成没成。
        assert!(
            !log.tags().iter().any(|t| t == "ready"),
            "取消不该有回执，实际: {:?}",
            log.tags()
        );

        // **终态进度只说「生成已取消」**（不带模型的原始报错）。
        assert_eq!(
            log.last_terminal_progress(),
            "生成已取消",
            "取消的终态进度该说生成已取消"
        );

        // **收尾**：取消标记是进程全局的，测完要清掉（别留给别的用例）。
        clear_cancelled(task_id);
    }

    /// **一次真实的失败不许被「用户点过取消」吃掉**。
    ///
    /// **失败场景**：用户在「拿到整篇之后」那道检查**之后**点了取消
    /// （标记在场），同一时刻素材归属校验又失败了（数据库出错／
    /// 素材不属于该人设／质检序列化失败……）。那是**一次真实的失败**——
    /// 记成「已取消」的话，原因就彻底消失了，用户只能看到一句
    /// 「生成已取消」，完全不知道出了什么事。
    ///
    /// **所以按「这次失败是不是取消造成的」分**，不按「有没有标记」一刀切：
    /// - 取消检查那条路返回的 → `cancelled`；
    /// - 别的错误 → `failed`，**原错误文案如实进任务行**。
    ///
    /// **怎么造出「取消在那道检查之后被受理」**：真实时间线上掐不准那几十毫秒，
    /// 所以用**测试缝**——它在「拿到整篇之后」那道检查之后、落库之前调用一次，
    /// 缝里把取消标记打上（见 [`run_generate_job_with`]）。
    ///
    /// **怎么造出「这次失败」**：给 A 人设用 B 人设的素材——
    /// `store_new_article` 里的归属兜底会报「素材不属于该人设」。
    /// 那是**系统自己的毛病**，与取消无关。
    ///
    /// **注意归属校验在质检之前**：`store_new_article` 的第一步就是它，
    /// 所以这条失败发生时**质检压根没开始**。
    #[tokio::test]
    async fn a_real_storage_failure_is_not_hidden_by_a_cancellation() {
        let (_dir, pool) = temp_pool();
        let a = seed_profile(&pool);
        let b = seed_profile(&pool);
        // **B 人设的素材**：拿它去生成 A 人设的文章 → 归属兜底会拦住。
        let material = material_store::add_manual(
            &pool,
            b.id,
            "别人的素材",
            Some("素材正文"),
            None,
            None,
        )
        .expect("录入素材");

        let task_id = seed_task(&pool, next_test_task_id());

        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok("标题\n\n正文"));

        // **取消在「拿到整篇之后」那道检查之后被受理**：测试缝在落库前把标记打上。
        let hook: Arc<dyn Fn() + Send + Sync> = Arc::new(move || mark_cancelled(task_id));

        let err = run_generate_job_with(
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
            Some(hook),
        )
        .await
        .expect_err("素材归属不对就该失败");

        assert!(
            err.contains("素材不属于该人设"),
            "真实失败的原因要如实返回，实际: {err}"
        );

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(
            row.status,
            task_run::STATUS_FAILED,
            "真实失败就该写 failed（不是被「用户点过取消」吃掉）"
        );
        let msg = row.message.as_deref().expect("失败的任务行应有说明");
        assert!(
            msg.contains("素材不属于该人设"),
            "真实失败的原因要如实进任务行，实际: {msg}"
        );
        assert!(
            !msg.contains("生成已取消"),
            "真实失败不该被写成取消，实际: {msg}"
        );

        // **收尾**：取消标记是进程全局的，测完要清掉（别留给别的用例）。
        clear_cancelled(task_id);
    }

    /// **取消过、而模型的输出还不合法 → 任务行写 `cancelled`，不是 `failed`**。
    ///
    /// **失败场景**：生成中用户点了取消 → 取消被受理 → 模型吐回来的东西
    /// 还没有标题（`split_title_content` 拿不到标题）→ 那条路会报
    /// 「模型没有输出标题，请重试」。
    ///
    /// **用户点了取消，任务中心就不该显示红色「失败」**（终审 P1-9）——
    /// 这条用例**钉住「拿到整篇之后」那道检查的存在**：
    /// 没有它，模型输出的毛病会在落库阶段冒出来，
    /// 按「按原因分类」写成 `failed`——P1-9 只是换了个地方冒出来。
    #[tokio::test]
    async fn a_cancelled_generation_with_a_bad_model_output_is_still_cancelled() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool, next_test_task_id());
        // **先打上取消标记**：模拟用户在模型吐字期间点了取消。
        mark_cancelled(task_id);

        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        // **模型输出没有标题**：第一行是空行 → 标题拿不到。
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok("\n只有正文没有标题"));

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
        .expect_err("取消过就该失败");

        assert_eq!(
            err, CANCELLED_MESSAGE,
            "取消期间模型输出不合法，错误文案应是取消: {err}"
        );

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(
            row.status,
            task_run::STATUS_CANCELLED,
            "用户自己点的取消，任务行不该写成失败"
        );
        let msg = row.message.as_deref().expect("取消的任务行应有说明");
        assert_eq!(
            msg, CANCELLED_MESSAGE,
            "任务行文案该是取消，不是模型输出的毛病，实际: {msg}"
        );
        assert!(
            !msg.contains("模型没有输出标题"),
            "取消之后不该显示模型的毛病，实际: {msg}"
        );

        // **取消没有回执**：前端据此判定这次生成没成。
        assert!(
            !log.tags().iter().any(|t| t == "ready"),
            "取消不该有回执，实际: {:?}",
            log.tags()
        );

        // **收尾**：取消标记是进程全局的，测完要清掉（别留给别的用例）。
        clear_cancelled(task_id);
    }

    /// **取消在模型答完之后被受理 → 什么也不许落库**。
    ///
    /// **失败场景**：用户点取消 → 取消被受理、标记入库 → 模型照旧把整篇吐完 →
    /// 落库阶段那道取消检查（质检之后、插库之前）把它拦下——
    /// 结果不许出现在库里（终审 P1-7）。
    ///
    /// **取消是在「拿到整篇之后」那道检查之后被受理的**：那道检查已经放行，
    /// 取消是在它之后才被受理的；而它是在**质检之后、插库之前**那道检查
    /// 被拦下的——所以结果不许落库。
    ///
    /// **怎么造出「取消在那道检查之后被受理」**：真实时间线上掐不准那几十毫秒，
    /// 所以用**测试缝**——它在「拿到整篇之后」那道检查之后、落库之前调用一次，
    /// 缝里把取消标记打上（见 [`run_generate_job_with`]）。
    #[tokio::test]
    async fn a_cancellation_accepted_after_the_model_answered_stores_nothing() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let ip_id = p.id;
        let task_id = seed_task(&pool, next_test_task_id());

        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok(&format!(
            "幂等设计三问\n\n{}",
            good_body()
        )));

        // **取消在「拿到整篇之后」那道检查之后被受理**：测试缝在落库前把标记打上。
        let hook: Arc<dyn Fn() + Send + Sync> = Arc::new(move || mark_cancelled(task_id));

        let req = generate::build_request(
            &p,
            &prompt::PromptOptions::default(),
            "qwen3:14b",
            0.7,
            4096,
        );
        let err = run_generate_job_with(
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
            Some(hook),
        )
        .await
        .expect_err("取消过就不该落库");

        assert_eq!(err, CANCELLED_MESSAGE, "错误文案应是取消: {err}");

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(
            row.status,
            task_run::STATUS_CANCELLED,
            "取消的任务行该写 cancelled"
        );

        // **库里没有文章**：取消被受理后不保结果。
        let articles = article_store::list(&c, ip_id, None, None).expect("列文章");
        assert!(
            articles.is_empty(),
            "取消过的生成不该留下文章: {articles:?}"
        );

        // **没有回执**：前端据此判定这次生成没成。
        assert!(
            !log.tags().iter().any(|t| t == "ready"),
            "取消不该有回执，实际: {:?}",
            log.tags()
        );

        // **收尾**：取消标记是进程全局的，测完要清掉（别留给别的用例）。
        clear_cancelled(task_id);
    }
```

- [ ] **Step 6：写 IPC 契约测试**

- Create: `src-tauri/tests/publish_commands.rs`

```rust
//! 发布命令的 IPC 契约：**命令名与参数键不得漂移**。
//!
//! 后端 Rust 侧写的是 `article_id` / `ip_id`，但 tauri-macros 默认
//! `argument_case = ArgumentCase::Camel`——前端必须发 `articleId` / `ipId`。
//! 传 snake_case 会得到 "missing required key"，而那是**运行期**才炸，
//! 编译期看不出来。
//!
//! **写法参照 `src-tauri/tests/ipc_contract.rs`**——那边是同一套写法：
//! 用 Tauri 的 mock runtime **真的把命令调起来**，看它收不收这个键。
//! 只在 Rust 侧钉「函数名」不够——**参数键对不上时命令根本进不来**。

use ip_desk_lib::commands::publish;
use ip_desk_lib::domain::article;
use ip_desk_lib::domain::ip_profile;
use ip_desk_lib::infra::config::SettingsStore;
use ip_desk_lib::infra::db;
use ip_desk_lib::models::{Article, IpProfile, PublishRecordInput};
use ip_desk_lib::state::AppState;
use serde_json::{Value, json};
use std::path::Path;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindowBuilder};

/// 造一个带真实 SQLite 的 mock 应用，返回**人设 id** 与**文章 id**。
fn mock_app(dir: &Path) -> (tauri::App<MockRuntime>, i64, i64) {
    let pool = db::open(&dir.join("publish.db")).expect("打开数据库");
    let store = SettingsStore::new(dir.join("settings.json"));

    // **先建人设与文章**（走领域层的函数，**不写裸 SQL**）。
    let profile = ip_profile::save(
        &pool,
        &IpProfile {
            name: "测试人设".into(),
            domain: "职场".into(),
            persona: "说人话".into(),
            ..Default::default()
        },
    )
    .expect("存人设");
    let conn = db::conn(&pool).expect("取连接");
    let article = article::insert(
        &conn,
        &Article {
            ip_id: profile.id,
            title: "标题".into(),
            content_md: "正文".into(),
            status: "draft".into(),
            ..Default::default()
        },
    )
    .expect("建文章");
    drop(conn);

    let app = mock_builder()
        .manage(AppState::new(pool, store))
        .invoke_handler(tauri::generate_handler![
            publish::approve_article,
            publish::upsert_publish_record,
            publish::list_publish_records,
        ])
        .build(mock_context(noop_assets()))
        .expect("构建 mock 应用");
    // mock_context 里没有默认窗口，invoke 需要一个 webview 来收 IPC 消息
    WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("创建主窗口");
    (app, profile.id, article.id)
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

/// 错误文案里有没有「missing required key」。
fn is_missing_key(err: &Value) -> bool {
    err.to_string().contains("missing required key")
}

/// **camelCase 的键必须被收下**。
///
/// **断言的是「命令真的跑起来了」**——这三个命令都只碰数据库，
/// 在 mock runtime 里能真的跑通（不像改写那条要调模型）。
#[test]
fn camel_case_keys_are_accepted() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, ip_id, article_id) = mock_app(dir.path());

    // **批准**：草稿 → 已批准。
    let approved = invoke(&app, "approve_article", json!({ "articleId": article_id }))
        .expect("approve_article 应成功");
    assert_eq!(
        approved.get("status").and_then(|v| v.as_str()),
        Some("approved"),
        "批准之后状态要是已批准: {approved:?}"
    );

    // **回填**：载荷整个包在 `input` 里。
    let rec = invoke(
        &app,
        "upsert_publish_record",
        json!({ "input": { "articleId": article_id, "platform": "wechat", "views": 10 } }),
    )
    .expect("upsert_publish_record 应成功");
    assert_eq!(
        rec.get("views").and_then(|v| v.as_i64()),
        Some(10),
        "回填的数值要原样存着: {rec:?}"
    );

    // **列表**：连着文章一起带出来。
    let list = invoke(&app, "list_publish_records", json!({ "ipId": ip_id, "limit": null }))
        .expect("list_publish_records 应成功");
    let rows = list.as_array().expect("应是数组");
    assert_eq!(rows.len(), 1, "刚回填过，应该有一条: {list:?}");
    assert_eq!(
        rows[0].get("articleTitle").and_then(|v| v.as_str()),
        Some("标题"),
        "列表要连着文章标题: {list:?}"
    );
}

/// **snake_case 的键必须被拒**。
///
/// 这是这条测试存在的另一半：camelCase 通过还不够——
/// 万一宏的转换坏了、或者哪次重构把形参改名了，
/// snake_case 也可能被收下（那前端与后端就各说各话了）。
#[test]
fn snake_case_keys_are_rejected() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, ip_id, article_id) = mock_app(dir.path());

    for (cmd, body) in [
        ("approve_article", json!({ "article_id": article_id })),
        ("list_publish_records", json!({ "ip_id": ip_id, "limit": null })),
    ] {
        let err = invoke(&app, cmd, body).expect_err("snake_case 的键应被拒");
        assert!(
            is_missing_key(&err),
            "{cmd} 收到 snake_case 的键时应报 missing required key，实际: {err}"
        );
    }
}

/// **回填命令的 snake_case 键名也必须被拒**。
///
/// 补上这条是因为原先只有 `approve_article` 与 `list_publish_records`
/// 两条命令钉住了「snake_case 的键不被收下」——
/// 而 `upsert_publish_record` 的载荷**包在 `input` 里**，
/// 键名一旦漂移（前端发 `article_id`、后端收 `articleId`），
/// 后果是**静默**的：`article_id` 不被认识，文章 id 变成 0，
/// 用户只看到一句「文章 id 不对」，完全不知道是键名写错了。
#[test]
fn snake_case_keys_are_rejected_by_the_backfill_command() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, _ip_id, article_id) = mock_app(dir.path());

    // **外层**：这个命令的键是 `input`——发 snake_case 的 `article_id` 会被拒。
    let err = invoke(&app, "upsert_publish_record", json!({ "article_id": article_id }))
        .expect_err("snake_case 的键应被拒");
    assert!(
        is_missing_key(&err),
        "回填命令收到 snake_case 的键时应报 missing required key，实际: {err}"
    );

    // **内层**：载荷里的键名必须是 camelCase——
    // `article_id` 不被认识，文章 id 落到 0，命令于是拒收
    // （不是静默回填到别的文章上）。
    let err = invoke(
        &app,
        "upsert_publish_record",
        json!({ "input": { "article_id": article_id, "platform": "wechat" } }),
    )
    .expect_err("载荷里的 snake_case 键应被拒");
    assert!(
        err.to_string().contains("文章 id 不对"),
        "载荷里的 snake_case 键应让文章 id 变成 0 并被拒，实际: {err}"
    );
}

/// **回填的载荷必须整个包在 `input` 里**。
///
/// 后端的命令签名是 `upsert_publish_record(input: PublishRecordInput)`——
/// 平铺成 `articleId` / `platform` 会得到 "missing required key `input`"。
#[test]
fn the_backfill_payload_must_be_wrapped_in_input() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, _ip_id, article_id) = mock_app(dir.path());

    let err = invoke(
        &app,
        "upsert_publish_record",
        json!({ "articleId": article_id, "platform": "wechat" }),
    )
    .expect_err("平铺的载荷应被拒");
    assert!(
        is_missing_key(&err),
        "回填的载荷没包在 input 里，实际: {err}"
    );
}

/// 回填输入的**字段名**不许漂移：前端按 camelCase 发，
/// serde 按 camelCase 收（`#[serde(rename_all = "camelCase")]`）。
#[test]
fn the_backfill_input_uses_camel_case_field_names() {
    let raw = serde_json::to_value(PublishRecordInput {
        article_id: 7,
        platform: "wechat".into(),
        url: Some("https://example.com/a".into()),
        published_at: None,
        views: 1,
        likes: 2,
        saves: 3,
        shares: 4,
        fans: 5,
    })
    .expect("序列化");
    let obj = raw.as_object().expect("是个对象");
    for key in [
        "articleId",
        "platform",
        "url",
        "publishedAt",
        "views",
        "likes",
        "saves",
        "shares",
        "fans",
    ] {
        assert!(obj.contains_key(key), "输入里必须有 {key}: {obj:?}");
    }
    assert!(
        !obj.contains_key("article_id"),
        "输入里不许有 snake_case 的键: {obj:?}"
    );
}
```

- [ ] **Step 7：跑门禁 + 变异验证**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1
cd src-tauri && cargo clippy --all-targets -j 1 -- -D warnings
```

**变异验证**（九条，**每条都指名它该打红哪条测试**——
「某处要红」不算验收标准，「某条测试要红」才算）：

1. 把取消路径上那处 `task_run::STATUS_CANCELLED` 改回 `task_run::STATUS_FAILED`
   → `a_cancelled_generation_marks_the_task_cancelled_not_failed` 必须**红**。
2. 把 `store_new_article` 里 `if is_cancelled(task_id)` 那一段删掉
   → `a_cancelled_task_does_not_store_the_article` 必须**红**。
3. 把 `is_terminal_status` 改成 `status == task_run::STATUS_SUCCESS`（漏掉 failed 与 cancelled）
   → `cancelling_an_already_cancelled_task_is_refused` 必须**红**。
4. 把模型报错那条路里的 `if is_cancelled(task_id) { … }` 删掉（恒写 `STATUS_FAILED`）
   → `a_cancelled_generation_with_a_failing_model_is_still_cancelled`（T1）必须**红**。
5. 把落库失败分支里的 `let cancelled = e == CANCELLED_MESSAGE;` 改成
   `let cancelled = is_cancelled(task_id);`（回到旧的一刀切）
   → `a_real_storage_failure_is_not_hidden_by_a_cancellation`（T2）必须**红**。
6. 把落库失败分支改成恒写 `cancelled`（`let cancelled = true;`）
   → `a_real_storage_failure_is_not_hidden_by_a_cancellation`（T2）必须**红**。
7. 把「拿到整篇之后」那道取消检查删掉
   → `a_cancelled_generation_with_a_bad_model_output_is_still_cancelled`（T3）必须**红**
   （会变成 `failed` + 「模型没有输出标题，请重试」——P1-9 换了个地方冒出来）。
8. 把落库失败分支里的 `let cancelled = e == CANCELLED_MESSAGE;` 改成
   `let cancelled = e == CANCELLED_MESSAGE || !is_cancelled(task_id);`
   （**没有**取消标记时反而算取消）
   → `a_material_of_another_persona_is_refused` 必须**红**
   （分类矩阵的另一半：没有取消标记时的落库失败该写 `failed`）。
   **这条同时改了返回的错误文案**，所以它先撞上的是老断言
   `err.contains("素材不属于该人设")`；
   **真正钉住「任务行状态」那一格的是第 9 条那条隔离变异**。
9. **隔离变异**：只把落库失败分支里的 `status` 恒写成
   `task_run::STATUS_CANCELLED`（**错误文案不动**）
   → `a_material_of_another_persona_is_refused` 必须**红**
   （红的正是任务行状态那条断言：`left: "cancelled"` / `right: "failed"`）。

**用 `cp` 备份还原，`diff` 逐字一致，不许 `git checkout --`，不许删断言。**

- [ ] **Step 8：提交**

```bash
git add src-tauri/src/commands/publish.rs src-tauri/src/commands/mod.rs src-tauri/src/lib.rs src-tauri/src/commands/article.rs src-tauri/src/domain/generate.rs src-tauri/src/domain/task_run.rs src-tauri/tests/publish_commands.rs
git commit -m "feat(publish): 发布回填与列表的三个命令；取消写 cancelled 且落库前再查一次"
```

---

## Task 7：「文章已修改」守卫 + trim 只去首尾换行

**Files:**
- Modify: `src-tauri/src/domain/article.rs`（`save_variant` 加陈旧比对 + `ArticleSnapshot`）
- Modify: `src-tauri/src/domain/rewrite.rs`（trim 改成只去首尾换行）
- Modify: `src-tauri/src/domain/generate.rs`（**上游**的 `split_title_content`——硬换行的真凶）
- Modify: `src-tauri/src/commands/rewrite.rs`（把快照传下去）
- Modify: `src-tauri/src/commands/article.rs`（生成路径的正文判空改成 `trim()`）

**两个主题**：

1. **终审登记的「平台改写写回时没有『文章已修改』的守卫」**：
   改写依据的是**发起时**那篇的正文，这十几秒里用户若又保存了草稿，
   写回去的版本就是**旧正文改出来的**——用户看到的是「卡片上有一版」，
   内容却不是他刚改的那篇。
   **参照 `commands/article.rs` 的 `rewrite_section`**（选区陈旧比对）。

2. **终审 P2-23**：`domain/rewrite.rs` 解析模型输出时对 `content` 的一次 trim，
   加上 `to_markdown` 里又一次 trim——正文最后一行若以**两个空格**结尾
   （Markdown 的硬换行），导出文件里那处硬换行**消失**。

   **真凶在上游**：`domain/generate.rs` 的 `split_title_content` 先把模型输出
   拆成标题与正文，它那两处 trim（`raw.trim_end()` 与 `body.join("\n").trim()`）
   **已经**把行尾那两个空格吃掉了——等 `parse_variant` 拿到正文时，
   硬换行早就没了。所以本切片**不止**改 `domain/rewrite.rs`，
   还要改**上游**的 `domain/generate.rs`，并补一条**从模型原始输出一路走到导出**
   的端到端用例（只测最后一步的话，上游那处照样能吃掉它，而测试照样绿）。

- [ ] **Step 1：先写失败测试（守卫）**

- Modify: `src-tauri/src/domain/article.rs`

`src-tauri/src/domain/article.rs` 的 `mod tests` 里加：

```rust
    /// **文章被改过之后，那一版平台稿不许写回去**。
    ///
    /// **为什么要这条**：平台改写依据的是**发起时**那篇的正文，
    /// 改写要跑几十秒。这十几秒里用户若又保存了草稿，
    /// 写回去的版本就是**旧正文改出来的**——界面上看着「有一版」，
    /// 内容却不是用户刚改的那篇。用户会照着**旧稿**发出去。
    #[test]
    fn saving_a_variant_over_a_changed_article_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");

        // **改写发起时的快照**。
        let snapshot = snapshot_of(&c, article.id).expect("取快照");

        // **用户在这十几秒里改了正文**。
        update_draft(&c, article.id, "新标题", "新的正文", 4, None, None)
            .expect("改稿");

        let err = save_variant(
            &pool,
            article.id,
            &PlatformVariant {
                platform: Platform::Wechat,
                title: "标题".into(),
                content_md: "正文".into(),
                word_count: 2,
                created_at: "2026-12-20 10:00:00".into(),
            },
            Some(&snapshot),
        )
        .expect_err("文章改过了，不许写回");
        assert!(
            err.contains("文章已修改"),
            "错误文案要告诉用户发生了什么: {err}"
        );
        // **那一列不许被写进去**。
        let raw = test_support::article_variants_raw(&c, article.id).expect("读回");
        assert_eq!(raw, None, "不许写回: {raw:?}");
    }
```

**另一条**（写回要照常成功的那条）：

```rust
    /// **文章没被改过时，写回照常成功**。
    ///
    /// **为什么要这条**：上面那条守卫很容易写成「永远拒绝」——
    /// 那它就挡住了正常流程，却让上面那条测试照样绿。
    #[test]
    fn saving_a_variant_over_an_unchanged_article_still_works() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");
        let snapshot = snapshot_of(&c, article.id).expect("取快照");

        save_variant(
            &pool,
            article.id,
            &PlatformVariant {
                platform: Platform::Wechat,
                title: "标题".into(),
                content_md: "正文".into(),
                word_count: 2,
                created_at: "2026-12-20 10:00:00".into(),
            },
            Some(&snapshot),
        )
        .expect("没改过就该写得进去");

        let back = get_variants(&c, article.id).expect("读回");
        assert_eq!(back.len(), 1, "应该有一版: {back:?}");
    }
```

- [ ] **Step 2：加 `ArticleSnapshot` 与 `snapshot_of`，改 `save_variant`**

- Modify: `src-tauri/src/domain/article.rs`

`src-tauri/src/domain/article.rs`：

```rust
/// **改写发起时那篇文章的快照**（用于写回前的陈旧比对）。
///
/// **为什么比 `updated_at` 靠得住**：那一列的精度是**秒**
/// （`datetime('now','localtime')`）——用户在**同一秒**里连按两次保存，
/// 两次的 `updated_at` **一模一样**，拿它比对等于没比。
/// 正文是**逐字**比对的，没有这个洞。
#[derive(Debug, Clone, PartialEq)]
pub struct ArticleSnapshot {
    /// 标题。**也要比**：平台稿的标题是从文章标题改出来的。
    pub title: String,
    /// 正文。
    pub content_md: String,
}

/// 取一篇文章的**快照**。
///
/// **两个地方用得上这份快照**：
/// - **改写发起时**（`commands/rewrite.rs`）：从**已经读到的那篇文章**里拼一份
///   （那一步**不发 SQL**——文章刚读过，不必再查一遍）；
/// - **写回之前**（[`save_variant`] 的守卫）：用本函数从**库里**取一份，
///   与发出去的那份比。
///
/// **两边的来源不一样，这是对的**：发出去的那一份是「刚才读到的那一行」，
/// 守卫取的那一份是「事务里此刻的那一行」——
/// 两者不一致，就说明用户在这几十秒里改过稿。
pub fn snapshot_of(
    conn: &rusqlite::Connection,
    article_id: i64,
) -> Result<ArticleSnapshot, String> {
    conn.query_row(
        "SELECT title, content_md FROM article WHERE id = ?1",
        params![article_id],
        |r| {
            Ok(ArticleSnapshot {
                title: r.get("title")?,
                content_md: r.get("content_md")?,
            })
        },
    )
    .map_err(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => "文章不存在，可能已被删除".to_string(),
        other => format!("读取文章快照失败: {}", brief_db_error(&other)),
    })
}
```

`save_variant` 的签名与开头改成：

```rust
/// **存一版平台稿**。
///
/// **`expected` 是「改写发起时那篇文章的快照」**：
/// 不一致就拒绝写回——见 [`ArticleSnapshot`] 的说明。
/// 传 `None` 表示**不做陈旧比对**（直接调用的老路径）。
///
/// **把一个平台版本写进某篇文章的 `variants` 列（同平台覆盖旧版）**。
///
/// **读-改-写必须放进同一条 IMMEDIATE 事务**：
/// 这一列是「整列覆盖」——先读出旧列表、往里加一版、再整列写回去。
/// 读与写分成两条连接时，中间有一个窗口：
/// 同一篇文章的两个平台同时改写，两次都读到同一份旧列表，
/// 后写的那次把先写的那一版**整列覆盖掉**——**丢版本，且没有任何报错**。
///
/// **这不是理论上的**：平台改写是**后台任务**（一次模型调用几十秒），
/// 用户点公众号、再点知乎，两次改写并发跑，
/// 界面上有一张平台卡片永远是空的，库里也确实只剩一版。
///
/// **用 IMMEDIATE**：一上来就拿写锁，避免「先读快照、后升级写锁」
/// 撞上别的写者时冒出 `SQLITE_BUSY_SNAPSHOT`（那种错误 `busy_timeout` 等不来）。
///
/// **为什么收连接池而不是连接**：`transaction_with_behavior` 要 `&mut Connection`，
/// 而 `DbConn`（`PooledConnection`）只能 deref 到 `&Connection`、拿不到 `&mut`。
///
/// **`updated_at` 必须显式写**：版本变了，文章也就变了，
/// 省掉它的话界面上看不出这篇被改过。
///
/// **文章不存在时报「文章不存在，可能已被删除」**：与 `update_draft` 同一口径。
/// 读旧列表那一步把「文章不存在」按空列表处理，
/// 真正的结论由 UPDATE 的影响行数给出（见下面 `n == 0` 那段）。
///
/// **带 `expected` 时是守卫那一步先发现的**：那时文章已经被删了，
/// 快照读不到，于是**原样透传**「文章不存在，可能已被删除」——
/// **不加**「保存平台版本失败: 」前缀（加了就把「文章没了」说成
/// 「保存时挂了」，排查方向会被带偏）。两条路径的用户可见文案因此一致。
pub fn save_variant(
    pool: &DbPool,
    article_id: i64,
    variant: &PlatformVariant,
    expected: Option<&ArticleSnapshot>,
) -> Result<(), String> {
    // **全路径调用**：本文件里很多函数的形参就叫 `conn`，
    // 直接 `use crate::infra::db::conn` 会被形参遮蔽。
    //
    // **取连接失败也要说清是哪一步**：其余几处都带「保存平台版本」前缀，
    // 这里空着的话，用户看到的是「取数据库连接失败」，
    // 猜不出是存平台版本时挂的。
    let mut c = crate::infra::db::conn(pool)
        .map_err(|msg| format!("保存平台版本失败: {msg}"))?;
    let tx = c
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("保存平台版本失败: {}", brief_db_error(&e)))?;

    // **陈旧比对**：改写依据的是**发起时**那篇的正文，
    // 这十几秒里用户若又保存了草稿，写回去的版本就是**旧正文改出来的**——
    // 用户看到的是「卡片上有一版」，内容却不是他刚改的那篇。
    // 参照 `commands/article.rs` 的 `rewrite_section`（选区陈旧比对）。
    //
    // **比对在事务里做**：读文章与写版本要在同一把锁下，
    // 否则比对完到写入之间又有一个窗口。
    if let Some(expected) = expected {
        // **比对失败不是「保存失败」**：这里出错的话，
        // 说的是「文章没了」（快照读不到）、「文章被改过了」（比对不上），
        // 或者「读取文章快照失败: …」（真·数据库出错）——
        // 加上「保存平台版本失败: 」前缀会把「文章没了」说成「保存时挂了」，
        // 排查方向会被带偏。所以**原样透传**（与 `update_draft` 同一口径）。
        let current = snapshot_of(&tx, article_id)?;
        if current != *expected {
            return Err("文章已修改，请重新发起改写".to_string());
        }
    }

    // **文章不存在时按「旧列表为空」处理**（见 `read_variants_for_update`）：
    // 这一步若直接报错，UPDATE 根本走不到，
    // 「文章不存在，可能已被删除」那句话永远说不出口。
    let mut variants = read_variants_for_update(&tx, article_id)?;
    crate::domain::rewrite::upsert(&mut variants, variant.clone());
```

**`save_variant` 的其余部分一字不动**（序列化、UPDATE、影响 0 行的处理、commit）。

**守卫那一步的错误**用 `?` **原样透传**（不加「保存平台版本失败: 」前缀）：
文章没了是**比对失败**，不是「保存时挂了」——加了前缀会把排查方向带偏；
透传之后它与 `update_draft` 那条路径**用户可见文案完全一致**。

**所有调用点跟着改**（**自己 grep 一遍，别漏**）：

```bash
grep -rn "save_variant(" src-tauri/src src-tauri/tests
```

- `src-tauri/src/commands/rewrite.rs` **一处** → 传 `Some(&snapshot)`（见 Step 3）。
- `src-tauri/src/domain/article.rs` 的 `mod tests` 里**六处** → 传 `None`
  （除了上面那两条新测试）。**漏一处就编译不过**——
  少一个参数编译器会指出来，但**别靠编译器替你数**，改完自己再 grep 一遍。

- [ ] **Step 3：把快照从命令层传下去**

- Modify: `src-tauri/src/commands/rewrite.rs`

`src-tauri/src/commands/rewrite.rs`：

**(a) `RewriteInput` 加一个字段**（在它自己的定义处）：

```rust

/// 一次平台改写要用的东西。
///
/// **打包成结构体**：参数一多，函数签名就变成一长串位置参数——
/// 仓库里已有同样的做法（`commands/article.rs` 的 `GenerateInput`）。
/// 这里不打散成位置参数，是为了让**参数个数守在 clippy 的上限之内**
/// （`too_many_arguments` 的阈值是 7）。
struct RewriteInput {
    /// 连接池。
    pool: DbPool,
    /// 文本生成器（生产是模型客户端，单测是假生成器）。
    generator: Arc<dyn TextGenerator>,
    /// 提示词请求（**人设已经在外面组装进提示词了**，这里不再带人设）。
    req: LlmRequest,
    /// 被改写的文章 id。
    article_id: i64,
    /// 改写成哪个平台。
    platform: Platform,
    /// 任务记录 id。
    task_id: i64,
    /// **改写发起时那篇文章的快照**（写回前拿它比）。
    snapshot: article::ArticleSnapshot,
}
```

**(b) `rewrite_article` 命令里取快照**（它**已经**读了文章）：

```rust
    // **快照**：写回前要拿它比——这十几秒里用户若又保存了草稿，
    // 写回去的版本就是**旧正文改出来的**。
    let snapshot = article::ArticleSnapshot {
        title: article.title.clone(),
        content_md: article.content_md.clone(),
    };
```

**(c) `run_rewrite_job` 里把它解构出来**（**漏了这个字段就编译不过**——
Rust 的解构模式必须把字段写全）：

```rust
    let RewriteInput {
        pool,
        generator,
        req,
        article_id,
        platform,
        task_id,
        snapshot,
    } = input;
```

**(d) 传给 `save_variant`**（**闭包要带走它**：`spawn_blocking` 的闭包是
`move` 的，不把它挪进去就编译不过；**按值 move 就行，不必 clone**——
闭包之后 `snapshot` 不再被用，clone 只是多拷一份整篇正文）：

```rust
    let saved = match tokio::task::spawn_blocking({
        let p = pool.clone();
        let v = variant.clone();
        // **快照按值移进闭包**：`move` 闭包按值捕获，
        // 闭包之后 `snapshot` 不再被用——所以直接 move，不 clone
        // （clone 会多拷一份整篇正文）。
        let s = snapshot;
        move || {
            // **`save_variant` 收的是连接池**（它自己开事务：
            // 「比对」与「写入」要在同一把锁下）。
            article::save_variant(&p, article_id, &v, Some(&s))
        }
    })
```

**(e) 四处 `RewriteInput { … }` 的构造都要补 `snapshot`**：

- `rewrite_article` 命令里那一处 → 传 (b) 取的 `snapshot`；
- `mod tests` 里**三处** → 先让 `seed()` 把快照一起带出来。

`mod tests` 里的 `seed` 改成返回**三个值**：

```rust
    /// 造人设、文章与一条任务，**连同那篇文章的快照**一起返回。
    ///
    /// **为什么把快照一起给**：快照**必须与库里那篇一致**——
    /// 手写一份会与 `seed` 里的标题/正文对不上，
    /// 而对不上就等于**每次改写都被守卫挡掉**（守卫会报「文章已修改」）。
    ///
    /// **`run_rewrite_job` 不会自己建任务行**：没有它的话
    /// `write_task_result` 写不进去，进度文案会变成
    /// 「（任务结果未能写入数据库）」。
    fn seed(pool: &DbPool) -> (i64, i64, article::ArticleSnapshot) {
        let c = crate::infra::db::conn(pool).expect("取连接");
        let profile = ip_profile::save(
            pool,
            &IpProfile {
                name: "测试".into(),
                domain: "技术".into(),
                persona: "写技术长文的人".into(),
                ..Default::default()
            },
        )
        .expect("建人设");
        let article = article::insert(
            &c,
            &Article {
                ip_id: profile.id,
                title: "原稿标题".into(),
                content_md: "原稿正文".into(),
                ..Default::default()
            },
        )
        .expect("建文章");
        // **这个 id 不能与 `commands/article.rs` 的 `NEXT_TEST_TASK_ID` 撞号**
        // ——取消标记是进程级全局集合，撞号会让两个用例互相串味。
        let task_id = task_run::start_with_id(&c, 19101, JOB_GENERATE)
            .expect("建任务")
            .id;
        // **快照从库里取**，不手写：手写的会与上面那篇对不上。
        let snapshot = crate::domain::article::snapshot_of(&c, article.id).expect("取快照");
        (article.id, task_id, snapshot)
    }
```

`mod tests` 里三处调用点改成：

```rust
        let (article_id, task_id, snapshot) = seed(&pool);
```

并把 `snapshot,` 加进那一处的 `RewriteInput { … }`。

**另外两处调用点也要改成三个值**（写成 `let (_article_id, task_id, _snapshot) = seed(&pool);`），
否则编译不过——`seed` 的返回值个数变了，每一个解构点都得跟上。

- [ ] **Step 4：先写失败测试（trim）**

- Modify: `src-tauri/src/domain/rewrite.rs`

`src-tauri/src/domain/rewrite.rs` 的 `mod tests` 里加：

```rust
    /// **正文末尾的 Markdown 硬换行不许被 trim 掉**。
    ///
    /// **为什么**：Markdown 的硬换行是「行尾两个空格」。
    /// `trim()` 会把行尾空格也去掉——那两处硬换行就没了，
    /// 贴到平台上变成两段而不是一段。
    ///
    /// **这条护栏钉的是「导出的那一份」**：
    /// `to_markdown` 是**导出**走的那条路
    /// （复制那条在前端 TS 里自己拼，不经过这里）。
    #[test]
    fn the_hard_line_break_at_the_end_survives_the_trim() {
        let variant = PlatformVariant {
            platform: Platform::Wechat,
            title: "标题".into(),
            // **最后一行以两个空格结尾**——那是 Markdown 的硬换行。
            content_md: "第一行\n第二行  \n".to_string(),
            word_count: 2,
            created_at: "2026-12-20 10:00:00".into(),
        };
        let md = to_markdown(&variant);
        assert!(
            md.contains("第二行  "),
            "行尾的两个空格不许被 trim 掉: {md:?}"
        );
    }

    /// **首尾的空行要去掉**（模型多写的那些）。
    #[test]
    fn the_blank_lines_at_both_ends_are_trimmed() {
        assert_eq!(trim_blank_edges("\n\n正文\n\n"), "正文");
    }
```

- [ ] **Step 5：改 trim**

- Modify: `src-tauri/src/domain/rewrite.rs`

`src-tauri/src/domain/rewrite.rs`：

**(a) 加这个函数**（放在 `to_markdown` 旁边）：

```rust
/// **只去首尾的换行**，不去行尾的空格。
///
/// **为什么不能直接用 `trim()`**：`trim()` 会把**行尾的空格**也去掉——
/// 而 Markdown 的**硬换行**就是「行尾两个空格」：
/// ```text
/// 第一行␠␠
/// 第二行
/// ```
/// `trim()` 之后那两处空格没了，贴到平台上就变成两段而不是一段。
///
/// **也不能用 `trim_end()`**：它同样去行尾空格。
///
/// **只去换行**：首尾的空行是「模型多写的」，要去；
/// 行尾的空格是**内容**，要留。
///
/// **首部连行首空白一起去**：模型有时会给正文加缩进，
/// 那不是内容。**尾部只去换行**——那正是硬换行要活下来的地方。
///
/// **已知代价**：首行若是**有意的缩进**（比如 Markdown 的缩进代码块），
/// 那层缩进会被削平——这跟改之前的 `.trim()` 是同一个行为，
/// 本切片没有改变它。
fn trim_blank_edges(s: &str) -> String {
    s.trim_start().trim_end_matches(['\r', '\n']).to_string()
}
```

**(b) `parse` 里那一处**（原来 `let content = strip_label(&raw_content, "正文").trim().to_string();`）改成：

```rust
    // **正文只去首尾的换行**：行尾的两个空格是 Markdown 的硬换行，
    // `trim()` 会把它去掉（终审 P2-23）。
    let content = trim_blank_edges(&strip_label(&raw_content, "正文"));
```

**标题那处保持 `.trim()` 不变**——标题没有硬换行这回事。

**(c) `to_markdown` 改**：

```rust
/// 导出的 Markdown 正文。
///
/// **带标题**：导出物要能直接发布，发布平台上都得先有标题再贴正文。
///
/// **正文只去首尾的换行**：行尾的两个空格是 Markdown 的硬换行，
/// `trim()` 会把它去掉（终审 P2-23）。
pub fn to_markdown(variant: &PlatformVariant) -> String {
    format!(
        "{}\n\n{}",
        variant.title.trim(),
        trim_blank_edges(&variant.content_md)
    )
}
```

- [ ] **Step 6：上游的 `split_title_content` 才是硬换行的真凶**

**为什么这一步不能省**：`parse_variant` 拿到的正文，是 `split_title_content` 的产物。
上游那两处 trim（`raw.trim_end()` 与 `body.join("\n").trim()`）
**已经把行尾那两个空格吃掉了**——等下游拿到正文，硬换行早就没了，
下游再怎么改 trim 都救不回来。
**实测**（**这是修复前的实测**）：五种输入形状下，「`trim_blank_edges`」与
「`.trim()`」的结果**完全一样**——
上游早把它们抹平了。只测下游，等于什么都没测。

- Modify: `src-tauri/src/domain/generate.rs`

**`split_title_content` 改成「只去换行」**（**注释也一起改**——
原来那段注释写的是「只去尾不去头」，改完之后那个前提已经不成立了）：

```rust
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
///
/// **首尾的处理各不相同**：
/// - **原文的首部一律不动**（**标题那一步看的必须是原文**；正文那一份的首部
///   在**标题定下来之后**才由 `trim_start()` 去掉空行）：`trim()` 会把开头的空行也吃掉，于是
///   「第一行是空行」这件事根本不会发生——第一行变成了后面那行非空内容，
///   标题就被「猜」出来了，正是这段注释说不许做的事。
///   原文开头的空行原样留着，让「标题留空」这条规则真的能生效。
/// - **尾部只去换行**：模型输出末尾常带换行，那要去掉；
///   但**行尾的空格不能去**——那两个空格是 Markdown 的**硬换行**，
///   去了就没了（终审 P2-23）。
///
/// **已知取舍**：正文末尾若是「只含空白的行」（例如 `内容\n  \n`），
/// 那个空行会**留着**（结果是 `内容\n  `）。
/// 本仓库的规矩是「**宁可少修，不误伤正文**」——
/// 那两个空格**可能**就是硬换行，删掉它就是误伤正文，所以不删。
pub fn split_title_content(raw: &str) -> (String, String) {
    // **只去尾部的换行，不去尾部的空格**：
    // 行尾那两个空格是 Markdown 的硬换行，去掉就没了（终审 P2-23）。
    let cleaned = raw.trim_end_matches(['\r', '\n']).trim_start_matches('\u{feff}');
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
    (
        title,
        body.join("\n")
            .trim_start()
            .trim_end_matches(['\r', '\n'])
            .to_string(),
    )
}
```

**这条改动会影响生成路径**：`split_title_content` 是**共享**函数
（`commands/article.rs` 的 `store_new_article` 也走它），
所以**生成出来的正文也会开始保留行尾空格**。
这是**同一套存储契约**，可以接受；已核对过消费正文的地方
（质检的字数/结构/相似度、禁用词、选区偏移换算），
**没有一处假设正文首尾无空白**。

- Modify: `src-tauri/src/domain/rewrite.rs`

**两处正文判空都改成 `trim()`**——
trim 改成「只去换行」之后，全空白正文**不再**是空串，
不改这道判断，「模型只吐了空白」就会变成「生成一篇空白文章」而不是报错。
**两处都要改**：漏一处，那条路径上就漏了。

`domain/rewrite.rs` 的 `parse_variant`：

```rust
    // **正文判空用 `trim()`**：判的是「有没有真正的内容」，
    // 不是「字符串长度是不是零」——正文只含空白时也要拒绝。
    if content.trim().is_empty() {
        return Err("平台改写没有产出正文".to_string());
    }
```

`src-tauri/src/commands/article.rs` 的 `store_new_article`：

```rust
    // **正文判空用 `trim()`**：判的是「有没有真正的内容」，
    // 不是「字符串长度是不是零」——正文只含空白时也要拒绝。
    if content.trim().is_empty() {
        return Err("模型没有输出正文，请重试".to_string());
    }
```

**新增四条用例**（分属三个文件）：

**(1) `src-tauri/src/domain/generate.rs`——入库前的第一站**：

```rust
    /// **正文末尾的 Markdown 硬换行不许被切掉**。
    ///
    /// **为什么要这条**：Markdown 的硬换行是「行尾两个空格」。
    /// `trim_end()` 会把**行尾的空格**也去掉——那处硬换行就没了，
    /// 贴到平台上变成两段而不是一段。
    ///
    /// **这条钉的是「入库前的第一站」**：拆标题与正文这一步要是吃了
    /// 行尾空格，后面再怎么改 trim 都救不回来。
    #[test]
    fn the_trailing_hard_line_break_survives_the_split() {
        let (_title, content) =
            split_title_content("幂等设计三问\n\n第一问是什么\n第二问怎么做  \n");
        assert!(
            content.ends_with("第二问怎么做  "),
            "正文末尾行尾的那两个空格不许被切掉: {content:?}"
        );
    }
```

**(2) `src-tauri/src/domain/rewrite.rs`——从模型原始输出一路走到导出**：

```rust
    /// **模型输出末尾的硬换行，从原始输出一路活到导出**。
    ///
    /// **为什么要走全链路**：这条硬换行会被**三处**的 trim 盯上——
    /// `split_title_content`（`domain/generate.rs`）、`parse_variant`
    /// （`domain/rewrite.rs`）与 `to_markdown`（导出那一步）——
    /// 任一处用 `.trim()` 就会把它吃掉。
    /// 只测最后一步（手工造一个 `PlatformVariant`）的话，
    /// 上游那处照样能吃掉它，而测试照样绿。
    ///
    /// **这条钉的是「导出文件里那处硬换行还在」**。
    #[test]
    fn the_hard_line_break_survives_the_whole_way_from_the_model_output() {
        // **模型的原始输出**：最后一行以两个空格结尾。
        let raw = "标题：三个技巧\n\n正文：第一问是什么\n第二问怎么做  \n";
        let variant = parse_variant(raw, Platform::Wechat, "2026-12-20 10:00:00")
            .expect("解析模型输出");
        // **入库的那一份**就得带着硬换行。
        assert!(
            variant.content_md.contains("第二问怎么做  "),
            "入库的正文不许丢掉行尾的两个空格: {:?}",
            variant.content_md
        );
        // **导出的那一份**也得带着。
        let md = to_markdown(&variant);
        assert!(
            md.contains("第二问怎么做  "),
            "导出的正文不许丢掉行尾的两个空格: {md:?}"
        );
    }
```

**(3) `src-tauri/src/domain/rewrite.rs`——只吐空白仍然拒绝**：

```rust
    #[test]
    fn a_whitespace_only_model_output_is_still_refused() {
        let err = parse_variant(
            "标题：三个技巧\n\n正文：   \n",
            Platform::Wechat,
            "2026-12-20 10:00:00",
        )
        .expect_err("只吐空白就该拒绝");
        assert!(err.contains("没有产出正文"), "错误文案要说得清: {err}");
    }
```

**(4) `src-tauri/src/domain/article.rs`——只改标题也要拒绝写回**：

```rust
    /// **只改了标题、正文没动** → 同样要拒绝写回。
    ///
    /// **为什么要这条**：`ArticleSnapshot` 的注释写着「标题也要比——
    /// 平台稿的标题是从文章标题改出来的」。
    /// 但现在那条守卫用例里标题和正文**一起**改了，
    /// 所以「只比正文」的守卫也能让它绿——那句话就成了空话。
    #[test]
    fn saving_a_variant_over_a_retitled_article_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");
        let snapshot = snapshot_of(&c, article.id).expect("取快照");

        // **只改标题，正文一个字不动**（`draft` 的正文是「正文」、两个字）。
        update_draft(&c, article.id, "新标题", "正文", 2, None, None).expect("改稿");

        let err = save_variant(
            &pool,
            article.id,
            &PlatformVariant {
                platform: Platform::Wechat,
                title: "标题".into(),
                content_md: "正文".into(),
                word_count: 2,
                created_at: "2026-12-20 10:00:00".into(),
            },
            Some(&snapshot),
        )
        .expect_err("标题改过了，也不许写回");
        assert!(
            err.contains("文章已修改"),
            "错误文案要告诉用户发生了什么: {err}"
        );
    }
```

- [ ] **Step 7：跑门禁 + 变异验证**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1
cd src-tauri && cargo clippy --all-targets -j 1 -- -D warnings
```

**变异验证**（九条，**实测已跑**）：

1. 把 `save_variant` 里的陈旧比对那一段删掉 → `saving_a_variant_over_a_changed_article_is_refused` **红**（实测：那条 FAILED，另一条仍 ok）。
2. 把 `save_variant` 的比对**改成永远通过**（`if false && current != *expected`）→ 同样是 `saving_a_variant_over_a_changed_article_is_refused` **红**（它该拒绝时没拒绝）。
3. 把 `save_variant` 的比对**改成永远拒绝**（`if true { return Err(...) }`）→ `saving_a_variant_over_an_unchanged_article_still_works` **红**（它该放行时挡掉了；实测报「文章已修改，请重新发起改写」）。
4. 把 `trim_blank_edges` 改成 `s.trim().to_string()` → `the_hard_line_break_at_the_end_survives_the_trim` **红**（实测导出变成「标题\n\n第一行\n第二行」，行尾两个空格没了）；**端到端那条也跟着红**（`parse_variant` 也调它）——实测两条一起红。
5. 把 `to_markdown` 里的 `trim_blank_edges(&variant.content_md)` 改回 `variant.content_md.trim()` → 同一条**红**（导出同上，硬换行消失）。
6. 把 `split_title_content` 的 `raw.trim_end_matches(['\r', '\n'])` 改回 `raw.trim_end()` → `the_hard_line_break_survives_the_whole_way_from_the_model_output` **红**（实测**同时**让 `the_trailing_hard_line_break_survives_the_split` 红——上游那处正是真凶）。
7. 把 `split_title_content` 里正文的 `.trim_start().trim_end_matches(['\r', '\n'])` 改成 `.trim()` → 同一条端到端用例**红**（**同时**让上游那条用例红）。
8. 把 `parse_variant` 里的 `trim_blank_edges(...)` 改成 `.trim().to_string()` → 同一条端到端用例**红**（下游这处也会吃掉硬换行）。
9. 把守卫的比对**改成只比正文**（`current.content_md != expected.content_md`，不比标题）→ `saving_a_variant_over_a_retitled_article_is_refused` **红**（只改标题就写回去，守卫没拦住）。

**用 `cp` 备份还原，`diff` 逐字一致，不许 `git checkout --`，不许删断言。**

**计划书里的代码块要按「区间逐字相等」核对，不许只做子串匹配**：
子串匹配查不出「少了几行」——被截短的块**也是**仓库的连续子串。
（`seed()` 那个块就因此被截短过三行：有签名、没有 return 语句，照抄编译不过。）
核对办法：**块的内容要等于仓库里那一整段**，并确认**块的最后一行是自然的收尾**
（函数末尾的 `}`、下一段文档注释之前……），而不是「停在一行恰好存在的代码上」。

**门禁实测**：`cargo test -j 1` 全绿（`--lib` **556 passed** = 基线 548 + 新增 8：
守卫 3 条（含「只改标题」那条）+ 硬换行 3 条 + 首尾空行 1 条 + 空白输出 1 条）；
`cargo clippy --all-targets -j 1 -- -D warnings` 退出码 **0**；
`python tools/sync_plan_code.py <plan> --check` 退出码 **0**。

- [ ] **Step 8：提交**

**提交次数不写死**——每条路径单独一次提交即可。
本切片的实际历史是**四次**：

| 次序 | 提交信息 | 装了什么 |
|---|---|---|
| 1 | `feat(rewrite): 写回前比快照防「文章已修改」；trim 只去首尾换行保住硬换行` | Step 1–5：守卫 + 下游的 trim |
| 2 | `docs(rewrite): 补回计划书里 seed 块的尾巴；订正 save_variant 的注释口径` | 计划书里 `seed()` 块被截短的三行 + `save_variant` 的注释口径 |
| 3 | `fix(rewrite): 上游的 trim 才是硬换行的真凶；端到端钉住模型输出到导出` | Step 6：**上游**那处 trim + 四条新用例 |
| 4 | `docs(rewrite): 订正 snapshot_of 的调用点说法；登记两条推迟项` | 复审订正的注释 + 两条推迟项登记 |

**每次都用显式路径**（**不许 `git add -A`**，`target_review/` 不许进版本库）：

```bash
git add src-tauri/src/domain/article.rs src-tauri/src/domain/rewrite.rs src-tauri/src/commands/rewrite.rs docs/superpowers/plans/2026-12-10-s5-publish-record.md
git commit -m "feat(rewrite): 写回前比快照防「文章已修改」；trim 只去首尾换行保住硬换行"

git add src-tauri/src/domain/generate.rs src-tauri/src/domain/rewrite.rs src-tauri/src/domain/article.rs src-tauri/src/commands/rewrite.rs src-tauri/src/commands/article.rs docs/superpowers/plans/2026-12-10-s5-publish-record.md
git commit -m "fix(rewrite): 上游的 trim 才是硬换行的真凶；端到端钉住模型输出到导出"

git add src-tauri/src/domain/article.rs src-tauri/src/domain/generate.rs src-tauri/src/domain/rewrite.rs docs/superpowers/plans/2026-12-10-s5-publish-record.md
git commit -m "docs(rewrite): 订正 snapshot_of 的调用点说法；登记两条推迟项"
```

---

## Task 8：命令层公共 helper 搬家 + 分片闭包的 id 传递护栏

**Files:**
- Modify: `src-tauri/src/commands/job.rs`（接收 5 个 helper + 3 条测试）
- Modify: `src-tauri/src/commands/settings.rs`（接收 `api_key`）
- Modify: `src-tauri/src/commands/article.rs`（helper 搬走；改 import）
- Modify: `src-tauri/src/commands/rewrite.rs`（改 import；分片闭包抽成可单测的函数）

**两个主题**：

1. **helper 的归属**：`finish_task` / `write_task_result` / `write_task_result_with` /
   `emit_terminal_progress` / `create_generate_task` 现在住在 `commands/article.rs`，
   可它们**跟文章没关系**——它们管的是**任务**。搬到 `commands/job.rs`。
   `api_key` 住在 `commands/article.rs` 也说不过去——它管的是**设置**，
   搬到 `commands/settings.rs`。

   **为什么现在搬**：`commands/rewrite.rs` 从 `commands/article.rs` import 这 5 个——
   平台改写**凭什么**要去「文章」模块借任务管理的函数？搬完之后
   依赖关系是「改写 → 任务」「改写 → 设置」，
   **「改写 → 文章」只剩两个常量**（`JOB_GENERATE` / `BUDGET_USAGE_LABEL`），
   不再是「改写 → 文章 → 任务」。

2. **分片闭包里的 id 传递没有护栏**：闭包捕获的 `task_id` / `article_id` /
   `platform` **写错了编译器不管**（它们只是被 move 进去的三个数），
   而写错了的后果是「分片事件带着别的文章的 id」——
   前端会把这一版拼到**别的文章**的卡片上。

   **这一轮的做法**（Step 3）：两个出口抽成**可单测的函数**，
   两个 id **各用一种类型**（`TaskId` / `ArticleId`），
   命令里在边界上就转成新类型——于是**把两个 id 对调是编译不过**。

- [ ] **Step 1：搬 `api_key`**

- Modify: `src-tauri/src/commands/settings.rs`

`src-tauri/src/commands/settings.rs`：从 `commands/article.rs` 剪切 `api_key`
（连它的文档注释一起），放在 `clear_api_key` 之后：

```rust
/// 取模型密钥。**取不到不算错**——本地模型往往不需要密钥。
///
/// **服务名用 Rust 侧的常量**，不用 `settings.llm.keyring_service`：
/// 那个字段前端可写，照它取就等于允许 webview 把密钥写进任意凭据条目。
/// 前端只能配**条目名**（`keyring_user`）。
///
/// **`pub(crate)`**：平台改写（`commands/rewrite.rs`）也要调模型，
/// 取密钥的方式必须**只有这一处**——两处各写一遍，早晚会分叉。
pub(crate) fn api_key(settings: &Settings) -> Option<String> {
    match keyring::get_secret(DEFAULT_KEYRING_SERVICE, &settings.llm.keyring_user) {
        Ok(k) if !k.trim().is_empty() => Some(k),
        Ok(_) => None,
        Err(e) => {
            tracing::warn!(error = %e, "读取模型密钥失败，按「没有密钥」处理");
            None
        }
    }
}
```

`commands/article.rs` 里删掉它，**改 import**：

```rust
use crate::commands::settings::api_key;
```

**`settings.rs` 需要的 import**（`Settings` / `keyring` / `DEFAULT_KEYRING_SERVICE`）
**它本来就有**——三样都在文件顶部那行 `use` 里，搬过去**不用改 import**。

**搬过去之后 `commands/article.rs` 少了两个 import**：`DEFAULT_KEYRING_SERVICE`
与 `crate::infra::keyring`（**只有 `api_key` 用它们**）——留着会被 clippy 报 unused。
`Settings` 还要留（`generate_article` 等处仍在用）。

**`api_key` 的 doc 里那句「取密钥的方式必须只有这一处」搬完之后依然成立**
（`commands/rewrite.rs` 现在从 `commands::settings` import 它）。

**API Key 只进系统钥匙串**这条硬约定不动：服务名仍是 Rust 侧常量
`DEFAULT_KEYRING_SERVICE`，明文永不回前端。

- [ ] **Step 2：搬 5 个任务 helper**

- Modify: `src-tauri/src/commands/job.rs`

`src-tauri/src/commands/job.rs`：从 `commands/article.rs` 剪切这五个
（**连文档注释一起**）：

- `create_generate_task`
- `finish_task`
- `write_task_result`
- `write_task_result_with`
- `emit_terminal_progress`

**可见性**：`create_generate_task` / `finish_task` / `write_task_result` /
`emit_terminal_progress` 保持 `pub(crate)`；`write_task_result_with` 保持
**私有**（`async fn`，不加 `pub`）。

**搬过去之后要改的地方**：

1. `create_generate_task` 里那行 `job::start_task(pool, job_name, ctx).await`
   ——`job.rs` **自己**就是 `job`，改成 `start_task(pool, job_name, ctx).await`。**（已改）**
2. `write_task_result_with` 里那两处 `job::write_with_retry(...)`
   ——同样改成 `write_with_retry(...)`。**（已改）**
3. `write_task_result` 里那行 `job::real_task_result_writer()`
   ——改成 `real_task_result_writer()`。**（已改）**
4. `finish_task` 里那行 `emit_terminal_progress(sink, ...)` ——**不用改**
   （搬完是同一个模块）。**（未改）**
5. `write_task_result_with` 用的 `task_run::STATUS_FAILED` ——`job.rs` 已经
   `use crate::domain::task_run;`，**不用改**。**（未改）**
6. `create_generate_task` 用到的 `crate::error::blocked_task_failed` ——**全路径，不用改**。**（未改）**

**搬过去之后的代码**（`src-tauri/src/commands/job.rs`）：

```rust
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
///
/// **平台改写也走这个闸门**（`commands/rewrite.rs`）——闸门数的是
/// 「今天发出去几次模型请求」，改写也是模型请求。
pub(crate) async fn create_generate_task(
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
    start_task(pool, job_name, ctx).await
}
```

```rust
/// 给任务收尾：**非成功路径**专用（失败与取消）——写任务行 + 发终态进度。
///
/// **任务行**是错误文案（半角「: 」）；**进度文案不嵌错误详情**
/// （原因去任务中心看），所以两句话是分开的两个参数。
///
/// **成功路径不走这里**：成功要先发完成回执再发终态进度，
/// 顺序由**两个任务体各自排**（见 `commands/article.rs` 的 `run_generate_job_with`
/// 与 `commands/rewrite.rs` 的 `run_rewrite_job`）。
///
/// **`job_name` 是进度事件的 job 名**：整篇生成传 `JOB_GENERATE`，
/// 平台改写传 `JOB_REWRITE`（见 `commands/rewrite.rs`）。
/// **前端靠它把两条流程的终态分开**——共用一个名字的话，
/// 平台改写的失败进度会被整篇生成的处理器当成「不是自己的」丢掉，
/// 界面就永远转圈。
pub(crate) async fn finish_task(
    pool: &DbPool,
    job_name: &str,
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
    emit_terminal_progress(sink, job_name, task_id, &final_message);
}
```

```rust
/// 只写任务行（**不发终态进度**）。
///
/// 返回 `true` = 写进去了；`false` = 写失败了（已尽力把任务标成失败）。
///
/// **`pub(crate)`**：平台改写（`commands/rewrite.rs`）也要写任务行。
///
/// **本函数只管「写任务行」这一步**：成功路径的「先写任务行、再发回执」
/// 这个顺序由**两个任务体各自排**（`commands/article.rs` 的 `run_generate_job_with`
/// 与 `commands/rewrite.rs` 的 `run_rewrite_job`）——**不是本函数保证的**。
pub(crate) async fn write_task_result(
    pool: &DbPool,
    task_id: i64,
    status: &str,
    task_message: &str,
) -> bool {
    let writer = real_task_result_writer();
    write_task_result_with(pool, task_id, status, task_message, &writer).await
}
```

```rust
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
    let outcome = write_with_retry(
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
            false
        }
    }
}
```

```rust
/// 发终态进度。
///
/// **`job_name` 是进度事件的 job 名**：整篇生成传 `JOB_GENERATE`，
/// 平台改写传 `JOB_REWRITE`（见 `commands/rewrite.rs`）。
/// 前端靠它把「平台改写」的终态与「整篇生成」的终态分开。
pub(crate) fn emit_terminal_progress(
    sink: &ProgressSink,
    job_name: &str,
    task_id: i64,
    progress_message: &str,
) {
    sink(Progress {
        job: job_name.to_string(),
        task_id,
        pct: 100,
        msg: progress_message.to_string(),
        done: true,
    });
}
```

**`write_task_result_with` 是私有的**，它的测试必须跟着搬到 `job.rs`。

**要搬的是三条**（不是两条）——**`job.rs` 本来就有 `mod tests`**
（里面已有 `temp_pool()` / `progress_sink()` / `conn`），
把测试搬进**已有的那个模块**，不要新建：

| 用例 | 用到哪些 helper |
|---|---|
| `a_failed_task_result_write_still_marks_the_task_failed` | `write_task_result_with` |
| `a_successful_task_result_write_keeps_the_status` | `write_task_result_with` |
| `the_task_row_keeps_half_width_colons_and_the_progress_text_does_not` | `write_task_result_with` + `finish_task` |

**第三条的麻烦**：它用了 `article.rs` 测试模块里的 `EventLog` / `sinks(&log)`
（那两个是 **article.rs 的私有测试 helper**），搬不到 `job.rs` 里用。

**怎么办**：`job.rs` 的 `mod tests` 里**已经有 `progress_sink()`**——它收集
`Vec<Progress>`。把那条测试里取进度的那一段改成：

```rust
        // **进度行**：这里整条里一个分句冒号都没有（不嵌错误详情）。
        let (seen, sink) = progress_sink();
        finish_task(
            &pool,
            JOB_GENERATE,
            task.id,
            task_run::STATUS_FAILED,
            "模型服务返回状态码 400",
            "生成失败",
            &sink,
        )
        .await;
        // **按 `done` 找那条终态进度**：不是「最后一条」——
        // 「最后一条」是**假定**终态进度发在最后，将来多发一条就会静默断言错那条。
        let all = seen.lock().expect("锁").clone();
        let terminal = all.iter().find(|p| p.done).expect("应该发过一条终态进度");
        let progress_text = &terminal.msg;
        assert!(
            !progress_text.contains("400"),
            "进度文案不该嵌错误详情（原因只进任务行），实际: {progress_text}"
        );
        assert!(
            !progress_text.contains(": "),
            "这条进度文案里不该有半角分句冒号（没有要分句的内容），实际: {progress_text}"
        );
        assert!(
            !progress_text.contains('：'),
            "这条进度文案里不该有全角分句冒号（没有要分句的内容），实际: {progress_text}"
        );
```

> `progress_sink()` 收的是**全部**进度事件。**终态那条按 `done` 找**，不是按「最后一条」——
> 「最后一条」是**假定**终态进度发在最后，将来多发一条就会静默断言错那条。
> **多了一条断言**：`!progress_text.contains("400")`——
> 「进度文案不嵌错误详情」这句话，光靠「没有半角冒号」是**证明不了**的：
> 错误详情里如果本来就没有冒号，那条错误照样能嵌进去
> （例子里那句「模型服务返回状态码 400」就没有冒号）。
> **两条断言原文照搬**，只把「怎么拿到那条文案」换掉。

**`JOB_GENERATE` 的来路**：`JOB_GENERATE` 定义在 `commands/article.rs`。
搬到 `job.rs` 的测试里，在 `job.rs` 的 `mod tests` **顶部**加：

```rust
    // **只为了测试**：任务行上记的 job 名。
    // **`commands::job` 不依赖 `commands::article`**——这是本任务要立的依赖方向；
    // 这里反向 import 只发生在 `#[cfg(test)]` 里，不进生产依赖图。
    use crate::commands::article::JOB_GENERATE;
```

> Rust 允许模块之间互相引用，**不会有循环依赖编译错误**。生产依赖图仍然是
> 「article → job」单向。

**`the_terminal_progress_suffix_does_not_embed_the_error_details`**（原来在 article.rs）
**只用到 `finish_task`**（`pub(crate)`，搬到 job.rs 之后仍然公开）→
**它留在 `article.rs` 不动**，只把 `finish_task` 的 import 换成从 `commands::job` 来。

**`commands/article.rs` 的 import 改成**：

```rust
use crate::commands::job::{
    self, create_generate_task, emit_terminal_progress, finish_task, write_task_result,
    ProgressSink,
};
```

> **`self` 还要留着**：`job::PROGRESS_EVENT` / `job::run_guarded` /
> `job::mark_task_running` 都还在 article.rs 里用。
> **`TaskResultWriter` 从这里删掉**——它只出现在搬走的那几个函数与搬走的测试里，
> 留着会被 clippy 报 unused。

**`commands/rewrite.rs` 的 import 拆成三段**：

```rust
use crate::commands::article::{BUDGET_USAGE_LABEL, JOB_GENERATE};
use crate::commands::job::{
    self, create_generate_task, emit_terminal_progress, finish_task, write_task_result,
    ProgressSink,
};
use crate::commands::settings::api_key;
```

> `commands/rewrite.rs` 原来那行 `use crate::commands::job::{self, ProgressSink};`
> **别把它删了**（`job::run_guarded` 之类还在用），但**不要**出现两个
> `use crate::commands::job::...`——**合并成一行**最省事。

**自己 grep 一遍**确认没有漏掉的调用点：

```bash
grep -rn "create_generate_task\|finish_task\|write_task_result\|emit_terminal_progress\|api_key" src-tauri/src src-tauri/tests
```

- [ ] **Step 3：抽成分片出口（可单测）**

- Modify: `src-tauri/src/commands/rewrite.rs`

**(a) 两个 id 各用一种类型 + 抽两个出口**（放在 `variant_chunk` 旁边）：

```rust
/// 平台版本事件要带的三个值：**两个 id + 平台**。
///
/// **为什么两个 id 要用两种类型**：它们**都是 `i64`**——
/// 位置参数写反了编译器不管，运行期的单测也管不着
/// （单测能验的是「出口函数收到什么就发什么」，
/// 验不到「命令把哪个变量塞进了哪个字段」）。
/// 写成**两个不同的类型**之后，**在拼这个结构的调用点上**写反，
/// **编译期**就过不去了。
///
/// **注意护栏的边界**：编译期只挡住**调用点**写反；
/// 两个 sink 与 `variant_ready_with` **内部**取裸值时
/// （`ids.task_id.0` / `ids.article_id.0`）
/// 又都是 `i64`——那里写反编译器照样不管，
/// **靠 `the_chunk_sink_carries_the_ids_it_was_given`、
/// `the_ready_sink_carries_the_ids_it_was_given` 与
/// `the_ready_payload_carries_the_ids_it_was_given` 三条单测钉住**。
///
/// **写反的后果**：平台版本的分片事件带着**别的文章的 id** 发出去，
/// 前端按 `article_id` 分流，这一版就**被拼到别的文章的卡片上**——
/// 而界面**不报任何错**（那一版看起来还挺正常）。
/// 这种 bug 只在真机上前端才看得出来。
#[derive(Clone, Copy)]
pub(crate) struct VariantIds {
    /// 任务 id。**类型与文章 id 不同**——写不反。
    pub(crate) task_id: TaskId,
    /// 文章 id。**类型与任务 id 不同**——写不反。
    pub(crate) article_id: ArticleId,
    /// 目标平台。
    pub(crate) platform: Platform,
}
```

```rust
/// 任务 id。**只用于 [`VariantIds`]**。
#[derive(Clone, Copy)]
pub(crate) struct TaskId(pub i64);
```

```rust
/// 文章 id。**只用于 [`VariantIds`]**。
#[derive(Clone, Copy)]
pub(crate) struct ArticleId(pub i64);
```

```rust
/// 构造平台改写的**分片出口**。
///
/// **抽成函数是为了能单测**：闭包捕获的 `task_id` / `article_id` / `platform`
/// **写错了编译器不管**——它们只是被 move 进去的三个数。
/// 而写错了的后果是「分片事件带着别的文章的 id」——
/// 前端会把这一版拼到**别的文章**的卡片上（那一版看起来还挺正常）。
///
/// **没有护栏的时候，这个 bug 只在真机上前端才看得出来。**
///
/// **id 收成 [`VariantIds`]**：位置参数写反了编译器不管（两个都是 `i64`），
/// 收成具名结构体、且两个 id **各用一种类型**之后，
/// **在拼这个结构的调用点上**写反在**编译期**就过不去了。
///
/// **注意护栏的边界**：编译期只挡住**调用点**写反；
/// 本函数**内部**取裸值时（`ids.task_id.0` / `ids.article_id.0`）
/// 又都是 `i64`——那里写反编译器照样不管，
/// **靠 `the_chunk_sink_carries_the_ids_it_was_given` 一条单测钉住**。
pub(crate) fn variant_chunk_sink(
    ids: VariantIds,
    emit: impl Fn(VariantChunk) + Send + Sync + 'static,
) -> ChunkSink {
    Arc::new(move |delta: &str| {
        emit(variant_chunk(
            // **这里拆回裸 `i64`**：载荷的形状是**线上契约**
            // （`variant_chunk` 的形参是 `i64`，`tests/stream_contract.rs`
            // 的 fixture 钉着）。新类型只在**命令层内部**用来防写反，
            // 到了载荷边界就必须还原成裸值。
            ids.task_id.0,
            ids.article_id.0,
            ids.platform,
            delta,
            false,
        ));
    })
}
```

```rust
/// 构造平台改写的**回执出口**（连同那条终态分片）。
///
/// **为什么要抽**：跟 [`variant_chunk_sink`] 同一个理由——
/// 三个值手写进闭包，写错了编译器不管。
///
/// **终态分片与回执一起发**：前端两条通道**都按 `article_id` 分流**——
/// 哪一条带错了 id，那一版都会被丢掉。
pub(crate) fn variant_ready_sink(
    ids: VariantIds,
    emit: impl Fn(VariantChunk, VariantReady) + Send + Sync + 'static,
) -> VariantReadySink {
    Arc::new(move |ready: &VariantReady| {
        emit(
            // **拆回裸 `i64`**：理由同 `variant_chunk_sink`——
            // 载荷的形状是线上契约，新类型只管命令层内部。
            variant_chunk(ids.task_id.0, ids.article_id.0, ids.platform, "", true),
            ready.clone(),
        );
    })
}
```

> **`variant_chunk` / `variant_ready` 的签名不许动**：它们是**跨语言契约**
> （`tests/stream_contract.rs` 的 fixture 钉着，载荷里那两个 id 是裸 `i64`）。
> **新增的 `VariantIds` / `TaskId` / `ArticleId` 与两个 sink 都是 `pub(crate)`**——
> 它们只是命令层的内部接线，不该是 crate 的公开 API。
> **`variant_ready_with` 更收一层（模块私有）**——
> 它只被同模块的 `run_rewrite_job` 与测试用到。
> **为什么两个 id 要用两种类型**：`task_id` 与 `article_id` **都是 `i64`**，
> 位置参数写反了编译器不管、运行期的单测也管不着（单测能验的是
> 「出口函数收到什么就发什么」，验不到「命令把哪个变量塞进了哪个字段」）。
> 写成**两个不同的类型**之后，**在拼这个结构的调用点上**写反在**编译期**就过不去了。
>
> **护栏的边界**：编译期只挡**调用点**；两个 sink 与 `variant_ready_with`
> **内部**取裸值时（`ids.task_id.0` / `ids.article_id.0`）又都是 `i64`，
> 那里写反编译器照样不管——**靠那三条单测钉住**。

**(a2) 回执载荷的 id 也从 `VariantIds` 取**（放在 `variant_ready` 之后）：

> **为什么要有这一层**：回执载荷里的两个 id **原来是在任务体里
> 拆回裸 `i64` 再手写的**——两个位置参数都是 `i64`，
> 写反了编译器不管、单测也管不着，
> 而前端**两条通道都按 `article_id` 分流**：
> 回执里的 id 对不上，这一版会被**丢掉**（卡片上什么都没有），
> 界面**不报任何错**。

```rust
/// 用 [`VariantIds`] 造完成回执。**纯函数**。
///
/// **为什么要有这一层**：回执载荷里的两个 id **原来是在任务体里
/// 拆回裸 `i64` 再手写的**——两个位置参数都是 `i64`，
/// 写反了编译器不管、单测也管不着，
/// 而前端**两条通道都按 `article_id` 分流**：
/// 回执里的 id 对不上，这一版会被**丢掉**（卡片上什么都没有），
/// 界面**不报任何错**。
///
/// **从 `VariantIds` 取**：`VariantIds` 里那两个 id 各自带着自己的类型，
/// 这里只负责把它们**还原成裸值**（载荷的形状是线上契约）——
/// 写反的那一行由 `the_ready_payload_carries_the_ids_it_was_given` 钉住。
fn variant_ready_with(ids: VariantIds, variant: PlatformVariant) -> VariantReady {
    variant_ready(
        // **这里拆回裸 `i64`**：载荷的形状是线上契约，
        // 新类型只管「这两个 id 别写反」，到了载荷边界就得还原。
        ids.task_id.0,
        ids.article_id.0,
        ids.platform,
        variant,
    )
}
```

任务体里那个调用点改成 `ready_sink(&variant_ready_with(ids, variant));`
——**不再从裸 `i64` 手写载荷**。

**(b) 命令里改用它**（原来那段闭包）：

```rust
        // **两个 id 用两种类型**：写反了编译器就报错——
        // 位置参数写反编译器不管，而写反的后果是
        // 「这一版被拼到别的文章的卡片上」，界面不报任何错。
        //
        // **在边界上就转成新类型**（不是等拼 `VariantIds` 时才转）：
        // 转完这两个变量**各自带着自己的类型**，
        // 后面谁想把它们对调——编译器当场就报错。
        // （写成 `TaskId(article_id)` 那种**当场包一层**的写法不行：
        // 包进去的仍然是裸 `i64`，编译器照样放行。）
        let task_id = TaskId(task_id);
        let article_id = ArticleId(article_id);
        let ids = VariantIds {
            task_id,
            article_id,
            platform,
        };
        // **分片出口抽成了函数**：闭包捕获的 id 写错了编译器不管，
        // 抽出来才能单测（见 `variant_chunk_sink` 的注释）。
        let chunk_sink: ChunkSink = variant_chunk_sink(ids, {
            let emit_app2 = app.clone();
            move |chunk: VariantChunk| {
                let _ = emit_app2.emit(VARIANT_EVENT, chunk);
            }
        });
        let ready_sink: VariantReadySink = variant_ready_sink(ids, {
            let emit_app3 = app.clone();
            move |chunk: VariantChunk, ready: VariantReady| {
                let _ = emit_app3.emit(VARIANT_EVENT, chunk);
                let _ = emit_app3.emit(VARIANT_READY_EVENT, ready);
            }
        });
```

> **注意**：`emit_app` **已经被上面那个 `sink` 闭包 move 进去了**——
> 再 move 一次是编译错误。这里用**现成的 `emit_app2` / `emit_app3`**
> （`app.clone()` 克隆的是 `AppHandle`，便宜）。
> **两个 id 要在边界上就转成新类型**（`TaskId(task_id)` / `ArticleId(article_id)`），
> **不是等到拼 `VariantIds` 时才包一层**：当场包进去的仍然是裸 `i64`，
> `TaskId(article_id)` 照样能编译过去，护栏等于没有。
> 转完之后这两个变量**各自带着自己的类型**，
> 后面谁想把它们对调，编译器当场就报错（见 Step 4 的第 4 条变异）。
> **两条出口共用同一份 `ids`**：分片与回执**都按 `article_id` 分流**，
> 哪一条带错了 id，那一版都会被丢掉——所以两个 sink 拿的必须是同一份。
> **行为不许变**：终态分片仍是 `done: true` + 空 delta，回执载荷仍是原来那个。

**(c) 加测试**（放在 `commands/rewrite.rs` 已有的 `mod tests` 里）：

```rust
    /// **出口拿到的 id 原样发出去**。
    ///
    /// **为什么要这条**：闭包捕获的三个数写错了编译器不管，
    /// 而前端**靠 id 分流**——id 错了，那一版会被拼到**别的文章**的卡片上，
    /// 看起来还挺正常，界面不会报任何错。
    ///
    /// **这条守的是哪一段**：出口**拿到什么就发什么**。
    /// 「命令那一步把哪个变量塞进哪个字段」**不在这一条的射程里**——
    /// 那一段由**编译期**（两个 id 各用一种类型）守着
    /// **拼 `VariantIds` 字面量那一步**；
    /// 边界上那次「裸 `i64` → 新类型」的转换**只挡得住两个同时对调**，
    /// 已登记在计划书推迟项表的**缺口 (二)**。
    #[test]
    fn the_chunk_sink_carries_the_ids_it_was_given() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<VariantChunk>::new()));
        let sink = variant_chunk_sink(
            VariantIds {
                task_id: TaskId(11),
                article_id: ArticleId(7),
                platform: Platform::Zhihu,
            },
            {
                let seen = seen.clone();
                move |c: VariantChunk| seen.lock().expect("锁").push(c)
            },
        );

        sink("片段");

        let chunks = seen.lock().expect("锁").clone();
        assert_eq!(chunks.len(), 1, "应该只有一片: {chunks:?}");
        assert_eq!(chunks[0].task_id, 11, "task id 必须是出口拿到的那个");
        assert_eq!(chunks[0].article_id, 7, "文章 id 必须是出口拿到的那个");
        assert_eq!(chunks[0].platform, Platform::Zhihu, "平台必须是出口拿到的那个");
        assert_eq!(chunks[0].delta, "片段");
        assert!(!chunks[0].done, "中间的分片不是最后一片");
    }
```

```rust
    /// **出口拿到的 id 原样发出去**。
    ///
    /// **为什么要这条**：前端**两条通道都按 `article_id` 分流**
    /// ——中途分片对不上就丢弃，回执对不上就把这一版丢掉。
    /// id 写错了，界面**不报任何错**，只是卡片上什么都没有。
    ///
    /// **这条守的是哪一段**：出口**拿到什么就发什么**。
    /// 「命令那一步把哪个变量塞进哪个字段」**不在这一条的射程里**——
    /// 那一段由**编译期**（两个 id 各用一种类型）守着
    /// **拼 `VariantIds` 字面量那一步**；
    /// 边界上那次「裸 `i64` → 新类型」的转换**只挡得住两个同时对调**，
    /// 已登记在计划书推迟项表的**缺口 (二)**。
    #[test]
    fn the_ready_sink_carries_the_ids_it_was_given() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(VariantChunk, VariantReady)>::new()));
        let sink = variant_ready_sink(
            VariantIds {
                task_id: TaskId(11),
                article_id: ArticleId(7),
                platform: Platform::Zhihu,
            },
            {
                let seen = seen.clone();
                move |c: VariantChunk, r: VariantReady| seen.lock().expect("锁").push((c, r))
            },
        );

        // **载荷带的是另一对 id 与另一个平台**——
        // 出口若偷偷按自己的 `ids` 重造载荷，下面那几条断言就会红。
        let v = PlatformVariant {
            platform: Platform::Wechat,
            title: "标题".into(),
            content_md: "正文".into(),
            word_count: 2,
            created_at: "2026-12-14 10:00:00".into(),
        };
        sink(&variant_ready(99, 88, Platform::Wechat, v));

        let all = seen.lock().expect("锁").clone();
        assert_eq!(all.len(), 1, "应该只有一次回执: {all:?}");
        let (chunk, ready) = &all[0];
        assert_eq!(chunk.task_id, 11, "终态分片带的是出口拿到的那个");
        assert_eq!(chunk.article_id, 7, "终态分片带的是出口拿到的那个");
        assert_eq!(chunk.platform, Platform::Zhihu, "终态分片带的是出口拿到的那个");
        assert!(chunk.done, "这条是终态分片");
        assert_eq!(ready.task_id, 99, "载荷要原样透传，不许被出口按自己的 ids 改写");
        assert_eq!(ready.article_id, 88, "载荷要原样透传，不许被出口按自己的 ids 改写");
        assert_eq!(ready.platform, Platform::Wechat, "载荷要原样透传，不许被出口按自己的 ids 改写");
        assert_eq!(ready.variant.content_md, "正文", "载荷内容也要原样透传");
    }
```

**回执载荷里的 id 必须就是出口拿到的那个**（新增一条，钉住
`variant_ready_with` 那一行）：

```rust
    /// **回执载荷里的 id 必须就是出口拿到的那个**。
    ///
    /// **为什么要这条**：回执载荷原来是在任务体里拆成裸 `i64` 手写的，
    /// 写反了编译器不管——而前端**按 `article_id` 分流**，
    /// id 对不上就把这一版丢掉，界面**不报任何错**。
    #[test]
    fn the_ready_payload_carries_the_ids_it_was_given() {
        let ids = VariantIds {
            task_id: TaskId(11),
            article_id: ArticleId(7),
            platform: Platform::Zhihu,
        };
        let v = PlatformVariant {
            platform: Platform::Zhihu,
            title: "标题".into(),
            content_md: "正文".into(),
            word_count: 2,
            created_at: "2026-12-14 10:00:00".into(),
        };

        let r = variant_ready_with(ids, v.clone());

        assert_eq!(r.task_id, 11, "task id 必须是出口拿到的那个");
        assert_eq!(r.article_id, 7, "文章 id 必须是出口拿到的那个");
        assert_eq!(r.platform, Platform::Zhihu, "平台必须是出口拿到的那个");
        assert_eq!(r.variant, v, "版本内容要原样带上");
    }
```

**回执载荷那三个 id 也要如实带上**（`the_ready_payload_carries_the_whole_variant`
补三条断言）：

```rust
    #[test]
    fn the_ready_payload_carries_the_whole_variant() {
        let v = PlatformVariant {
            platform: Platform::Zhihu,
            title: "标题".into(),
            content_md: "正文".into(),
            word_count: 2,
            created_at: "2026-12-14 10:00:00".into(),
        };
        let r = variant_ready(12, 7, Platform::Zhihu, v.clone());
        assert_eq!(r.variant, v);
        assert_eq!(r.task_id, 12, "task id 必须如实带上");
        assert_eq!(r.article_id, 7, "文章 id 必须如实带上");
        assert_eq!(r.platform, Platform::Zhihu, "平台必须如实带上");
        let obj = serde_json::to_value(&r).expect("应能序列化");
        assert_eq!(obj.get("platform").unwrap(), "zhihu");
        assert_eq!(
            obj.get("variant").unwrap().get("contentMd").unwrap(),
            "正文"
        );
    }
```

> `VariantChunk` 整体**不需要** `PartialEq`——上面只逐字段断言，
> `Platform` 有 `PartialEq`（`models.rs` 里的派生）。

**(d) `RewriteInput` 改成带一份 `ids`**

- Modify: `src-tauri/src/commands/rewrite.rs`

**为什么要收成一份**：分片事件与回执载荷**都按 `article_id` 分流**，
两条通道带的 id 必须**是同一对**。原来 `RewriteInput` 单带
`article_id` / `platform` / `task_id` 三个字段，
与命令里拼的那份 `ids` **是两条路**——将来改了一处忘了另一处，
两条通道的 id 就对不上，而界面**不报任何错**，只是卡片上什么都没有。
改成带**一份** `ids` 之后，两条通道**同源**：

```rust
/// 一次平台改写要用的东西。
///
/// **打包成结构体**：参数一多，函数签名就变成一长串位置参数——
/// 仓库里已有同样的做法（`commands/article.rs` 的 `GenerateInput`）。
/// 这里不打散成位置参数，是为了让**参数个数守在 clippy 的上限之内**
/// （`too_many_arguments` 的阈值是 7）。
struct RewriteInput {
    /// 连接池。
    pool: DbPool,
    /// 文本生成器（生产是模型客户端，单测是假生成器）。
    generator: Arc<dyn TextGenerator>,
    /// 提示词请求（**人设已经在外面组装进提示词了**，这里不再带人设）。
    req: LlmRequest,
    /// **平台版本事件的三个 id**（任务 id / 文章 id / 平台）。
    ///
    /// **为什么打包成一份**：分片事件与回执载荷**都按 `article_id` 分流**，
    /// 两条通道带的 id 必须**是同一对**。分开放三个字段，
    /// 将来改了一处忘了另一处，两条通道就对不上了——
    /// 而界面**不报任何错**，只是卡片上什么都没有。
    ids: VariantIds,
    /// **改写发起时那篇文章的快照**（写回前拿它比）。
    snapshot: article::ArticleSnapshot,
}
```

任务体里改成从那一份里取：

```rust
    let RewriteInput {
        pool,
        generator,
        req,
        ids,
        snapshot,
    } = input;
    // **从同一份 `ids` 里取裸值**：分片事件与回执载荷带的 id
    // **必须是同一对**（前端两条通道都按 `article_id` 分流）。
    // 载荷的形参是 `i64`（线上契约），所以到了载荷边界拆回裸值。
    let task_id = ids.task_id.0;
    let article_id = ids.article_id.0;
    let platform = ids.platform;
```

> **`RewriteInput` 从 7 个字段降到 5 个**——参数更少，
> 将来往里加东西时也**不容易看串**。
> 那句「参数个数守在 clippy 的上限之内」的注释**依然成立**，留着。

- [ ] **Step 4：跑门禁 + 变异验证**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1 --lib
cd src-tauri && cargo test -j 1
cd src-tauri && cargo clippy --all-targets -j 1 -- -D warnings
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s5-publish-record.md --check
```

**一次只跑一个 cargo**（并行会撞 `os error 1455`：页面文件太小），
`-j 1` 写在 `--` 前面。

**这一步是纯搬家 + 加护栏，行为不许变**——基线 `cargo test --lib` 是 **556** 条，
搬之后是 **558** 条（多两条：`the_chunk_sink_carries_the_ids_it_was_given`
与 `the_ready_sink_carries_the_ids_it_was_given`；
**搬测试不改变条数**，那三条搬到 `job.rs` 的用例还是那三条）。
复审修正轮再加一条 `the_ready_payload_carries_the_ids_it_was_given`
（回执载荷的 id 也从 `VariantIds` 取）→ **559** 条。
若对不上，说明搬的时候**漏搬或多搬了测试**——回去数。

**变异验证**（每条都要**红**，每条都用 `cp` 备份还原，
**不许 `git checkout --`**，**不许删断言**）：

1. 把 `variant_chunk_sink` 里的 `ids.article_id.0` 换成 `ids.task_id.0`
   → `the_chunk_sink_carries_the_ids_it_was_given` 必须**红**。
   （**实测**：红——断言「文章 id 必须是出口拿到的那个」，left `11` / right `7`。）
2. 把 `variant_chunk_sink` 里的 `ids.platform` 换成 `Platform::Wechat`
   → 同一条必须**红**。
   （**实测**：红——断言「平台必须是出口拿到的那个」，left `Wechat` / right `Zhihu`。）
3. 把 `variant_ready_sink` 里的 `ids.article_id.0` 换成 `ids.task_id.0`
   → `the_ready_sink_carries_the_ids_it_was_given` 必须**红**。
   （**实测**：红——断言「文章 id 必须是出口拿到的那个」，left `11` / right `7`。）
3b. **（复审修正轮加的）** 把 `variant_ready_with` 里的
   `ids.task_id.0` / `ids.article_id.0` **对调**
   → `the_ready_payload_carries_the_ids_it_was_given` 必须**红**。
   （**实测**：红——断言「文章 id 必须是出口拿到的那个」，left `11` / right `7`。）
3c. **（本轮加的）** 把 `variant_ready_sink` 里的 `ready.clone()` 换成
   **按自己的 `ids` 重造载荷**（`variant_ready(ids.task_id.0, ids.article_id.0,
   ids.platform, PlatformVariant { .. })`）
   → `the_ready_sink_carries_the_ids_it_was_given` 必须**红**。
   （**实测**：红——断言「载荷要原样透传，不许被出口按自己的 ids 改写」，
   left `11` / right `99`。
   **这条是那条断言的牙齿**：载荷带的 id 与出口自己的 `ids` **取值不同**
   （载荷 `99` / `88` / `Wechat`，出口 `11` / `7` / `Zhihu`），
   出口若偷偷重造载荷，下面那几条断言立刻就红。
   载荷与出口取值相同的话，「透传」与「重造」分不清——那条断言等于没有。）
4. **「调用点写反」**：把命令里那个 `VariantIds { task_id, article_id, platform }`
   改成 `VariantIds { task_id: TaskId(article_id), article_id: ArticleId(task_id), platform }`
   → **编译不过**（护栏生效）。
   （**实测**：**编译报错**，原文如下——）

   ```text
   error[E0308]: mismatched types
      --> src\commands\rewrite.rs:290:29
       |
   290 |             task_id: TaskId(article_id),
       |                      ------ ^^^^^^^^^^ expected `i64`, found `ArticleId`
       |                      |
       |                      arguments to this struct are incorrect
       |
   note: tuple struct defined here
      --> src\commands\rewrite.rs:103:19
       |
   103 | pub(crate) struct TaskId(pub i64);
       |                   ^^^^^^

   error[E0308]: mismatched types
      --> src\commands\rewrite.rs:291:35
       |
   291 |             article_id: ArticleId(task_id),
       |                         --------- ^^^^^^^ expected `i64`, found `TaskId`
       |                         |
       |                         arguments to this struct are incorrect
       |
   note: tuple struct defined here
      --> src\commands\rewrite.rs:107:19
       |
   107 | pub(crate) struct ArticleId(pub i64);
       |                   ^^^^^^
   ```

   > **前提**：命令里那两个变量**必须已经在边界上转成新类型**
   > （`let task_id = TaskId(task_id); let article_id = ArticleId(article_id);`）。
   > 如果是「拼 `VariantIds` 时才包一层」（`task_id: TaskId(article_id)`），
   > **这一条变异照样能编译过去**——实测过，护栏等于没有。
5. **「回执与分片不同源」**：把命令里塞进 `RewriteInput` 的那份 `ids`
   换成**另一个值**（`TaskId(999)`）→ 至少有一条测试红。
   （**实测**：**没有测试红**——全套 559 条 + 各集成测试**全绿**。
   原因：`rewrite_article` 这条命令**在单测里跑不到那一步**
   （要真文章、真模型、真 Tauri 应用），而 `run_rewrite_job` 的三条用例
   **自己造 `RewriteInput`**，压根不经过命令那一段。
   **这是真缺口**：两条通道的 id 一旦真的对不上，**没有任何一道测试会红**。
   收窄办法见 §「还差的那一步」。）
6. **「搬家没搬错」**：把 `commands/article.rs` 失败路径那个调用点
   （`finish_task(...)`）换成**用错的 helper**（`write_task_result(...)`，
   于是终态进度不再发出）→ 必须有测试红。
   （**实测**：红——`commands::article::tests::a_failed_generation_keeps_the_reason_in_the_task_row_only`。
   说明搬完之后这处接线**仍有覆盖**，没有洞。）

**还差的那一步（第 5 条那个缺口）**：让**两个 sink 由 `run_rewrite_job`
从 `input.ids` 里自己造**，命令只交出「怎么发事件」的闭包——
于是命令里**再也没有第二份 id** 可写，两条通道不同源这件事
**在语法上就不可能发生**。
代价：`run_rewrite_job` 的两个形参从「造好的 sink」变成「发事件的闭包」，
`commands/rewrite.rs` 的 `mod tests` 里两个 helper
（`sinks` / `chunk_recorder`）与三处调用点跟着改。
**本轮没做**——那是改任务体签名的决定，等复审拍板。

- [ ] **Step 5：提交**

```bash
git add src-tauri/src/commands/job.rs src-tauri/src/commands/settings.rs src-tauri/src/commands/article.rs src-tauri/src/commands/rewrite.rs docs/superpowers/plans/2026-12-10-s5-publish-record.md docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md
git commit -m "refactor(commands): 任务与密钥的公共 helper 归位；分片闭包加 id 传递护栏"
```

> **不许 `git add -A`**——`target_review/` 不许进提交。
> `src-tauri/tests/variant_id_wiring.rs` **这条路径不存在**（中间那轮建过、
> 换成新类型之后又删了）——**`git add` 一个工作区里没有的路径会直接报错**
> （`fatal: pathspec ... did not match any files`）。
> 它的删除在**上一个提交里**就带走了，这轮不用管。

---

## Task 9：模型服务的错误文案 + 日志截断

**Files:**
- Modify: `src-tauri/src/infra/llm.rs`
- Modify: `src-tauri/tests/llm_client.rs`（错误文案那条断言**跟着改**）

**两个主题**（终审 P2-15 / P2-16）：

1. **P2-15：模型服务报错只给状态码**。现在用户看到的是「模型服务返回状态码 401」——
   他知道出错了，但**不知道该改什么**。
2. **P2-16：错误响应体原样进日志**。`body = %detail` 把**整段**响应体写进日志——
   响应体可能有几十万字（日志被撑爆），也可能带着服务端返回的敏感内容。

**英文原文只进 `tracing` 日志，不进用户可见文案**（全局约定）。

- [ ] **Step 1：先写失败测试**

`src-tauri/src/infra/llm.rs` 的 `mod tests` 里加（**纯函数**才测得了）：

```rust
    /// **按状态码给一句能照着改的中文文案**。
    ///
    /// **为什么要这条**：用户看到「模型服务返回状态码 401」时
    /// **不知道该改什么**——改密钥？改模型名？改地址？
    /// 一句「状态码」把人挡在门外。
    ///
    /// **关键词要互斥**：每条文案各带一个**只有它自己**有的词——
    /// 不然把 404 的文案换成 403 的，断言照样绿，
    /// 「按状态码分流」就成了一句空话。
    ///
    /// **改文案前先看这里**：关键词是**为断言独占**而挑的。
    /// 给某条文案加上别人的关键词，测试会红，
    /// 而报错信息指向的是「混进去的那条」——容易改错地方。
    #[test]
    fn the_error_message_tells_the_user_what_to_check() {
        /// 每条文案一个**独占**的关键词。
        const CASES: [(u16, &str); 11] = [
            (400, "参数配置"),
            (401, "设置里的密钥"),
            (402, "余额"),
            (403, "权限"),
            (404, "找不到"),
            (408, "等得太久"),
            (413, "太长了"),
            (422, "参数不合法"),
            (429, "额度"),
            (503, "出了故障"),
            (418, "意外的结果"),
        ];
        for (code, keyword) in CASES {
            let msg = error_message(code);
            assert!(
                msg.contains(keyword),
                "{code} 的文案要说清是「{keyword}」的事: {msg}"
            );
            // **别人的关键词不许出现在这条里**：
            // 不然换个分支也照样过，分流就白做了。
            for (other_code, other_keyword) in CASES {
                if other_code == code {
                    continue;
                }
                assert!(
                    !msg.contains(other_keyword),
                    "{code} 的文案里混进了 {other_code} 的关键词「{other_keyword}」: {msg}"
                );
            }
        }
    }
```

```rust
    /// **文案里不许出现英文原文**。
    ///
    /// **为什么要这条**：服务端返回的英文报错**只该进日志**——
    /// 漏到界面上既看不懂也不是我们的问题。
    ///
    /// **不许是空串**：空串里没有英文，断言照样过——
    /// 那等于「报错什么都不说」。
    ///
    /// **兜底那一支也要过**：418 落在 `_` 分支上，
    /// 而那一支最容易被人写成一句英文。
    #[test]
    fn the_error_message_is_chinese_only() {
        for code in [400, 401, 402, 403, 404, 408, 413, 418, 422, 429, 500, 502, 503, 504] {
            let msg = error_message(code);
            assert!(!msg.is_empty(), "{code} 的文案不许是空串");
            assert!(
                !msg.chars().any(|c| c.is_ascii_alphabetic()),
                "{code} 的文案里有英文: {msg}"
            );
        }
    }
```

```rust
    /// **日志只留前 N 个字符**——响应体可能有几十万字。
    ///
    /// **边界也要钉**：正好到上限的**一个字都不许动**，
    /// 超一个字的才截——这两条分支不测，
    /// 有人把 `<=` 写成 `<`，测试照样绿。
    #[test]
    fn the_log_summary_is_truncated() {
        // 正好到上限：原样返回，一个字都不动。
        let exact = "x".repeat(LOG_SUMMARY_CHARS);
        assert_eq!(log_summary(&exact), exact, "正好到上限的正文不该动");
        // 超一个字符：截到上限（上限含省略号本身）。
        let over = "x".repeat(LOG_SUMMARY_CHARS + 1);
        let summary = log_summary(&over);
        assert_eq!(
            summary.chars().count(),
            LOG_SUMMARY_CHARS,
            "超限的正文要截到上限（含省略号）"
        );
        assert!(summary.ends_with('…'), "截断要留个记号: {summary}");
        // 空串：空还是空。
        assert_eq!(log_summary(""), "", "空串别变成省略号");
        // 汉字按**字**算，不是按**字节**算。
        let zh = "字".repeat(300);
        assert_eq!(
            log_summary(&zh).chars().count(),
            LOG_SUMMARY_CHARS,
            "要按字算不是按字节算"
        );
        // 长正文：摘要不许超上限。
        let long = "x".repeat(10_000);
        let summary = log_summary(&long);
        assert!(
            summary.chars().count() <= LOG_SUMMARY_CHARS,
            "摘要不许超过 {} 个字符，实际 {}",
            LOG_SUMMARY_CHARS,
            summary.chars().count()
        );
        assert!(summary.contains("…"), "截断要留个记号: {summary}");
    }
```

- [ ] **Step 2：写实现**

- Modify: `src-tauri/src/infra/llm.rs`

`src-tauri/src/infra/llm.rs`：

**(a) 加两个纯函数**：

```rust
/// **日志里响应体的摘要长度上限**。
///
/// **为什么要截断**：错误响应体可能**几十万字**（服务端把整篇报错页
/// 塞了回来）。原样写进日志，一次失败就能把日志文件撑爆——
/// 而出事时人要看的恰恰是日志。
const LOG_SUMMARY_CHARS: usize = 200;

/// 把响应体截成一段**日志摘要**。
///
/// **上限含省略号本身**：摘要最多 `LOG_SUMMARY_CHARS` 个字符。
/// 先截 `LOG_SUMMARY_CHARS - 1` 个字再补 `…`——
/// 不然「截满 + 省略号」会**多出一个**字，超出自己定的上限，
/// 那条按 `LOG_SUMMARY_CHARS` 卡上限的断言就会**红**。
///
/// **截断要留个记号**（`…`）：不然看日志的人会以为那就是全部。
///
/// **只在本模块里用**：不写 `pub`/`pub(crate)`，
/// crate 里的别的模块也用不到它——免得随手把 crate 的 API 面撑大。
fn log_summary(body: &str) -> String {
    let total = body.chars().count();
    if total <= LOG_SUMMARY_CHARS {
        return body.to_string();
    }
    let mut out: String = body.chars().take(LOG_SUMMARY_CHARS - 1).collect();
    out.push('…');
    out
}

/// **按状态码给一句能照着改的中文文案**。
///
/// **为什么按状态码分**：同一个「模型服务报错」，
/// 用户要改的东西完全不同——401 是密钥、404 是模型名或地址、
/// 429 是额度、5xx 是服务方自己的事。一句「状态码 401」把人挡在门外。
///
/// **402 单列**：one-api/new-api、DeepSeek 这类网关在**余额不足**时
/// 返回 402——它**不是** 5xx；也有网关用 429 报同一件事，
/// 所以 402 与 429 都要单列。
/// 落进兜底分支的话，用户会被引去改模型名和接口地址，
/// 而真实原因是**服务方的账务**——照着改到天荒地老也改不对。
///
/// **英文原文只进日志**，不进这里。
///
/// **只在本模块里用**：不写 `pub`/`pub(crate)`。
fn error_message(status: u16) -> String {
    match status {
        400 => "模型服务拒绝了这次请求，请检查模型名与参数配置".to_string(),
        401 => "模型服务的密钥不对，请检查设置里的密钥".to_string(),
        402 => "模型服务的余额不足，请到模型服务方充值后重试".to_string(),
        403 => "模型服务拒绝了这次访问，请检查密钥的权限".to_string(),
        404 => "模型服务找不到这个模型或地址，请检查模型名与接口地址".to_string(),
        408 => "模型服务等得太久，请稍后再试".to_string(),
        413 => "提交给模型服务的内容太长了，请减少内容后重试".to_string(),
        422 => "模型服务认为参数不合法，请检查请求参数".to_string(),
        429 => "模型服务的调用额度用完了，请稍后再试，或到模型服务方查看额度".to_string(),
        500..=599 => "模型服务出了故障，请稍后再试".to_string(),
        _ => "模型服务返回了意外的结果，请检查模型名与接口地址".to_string(),
    }
}
```

**(b) 改 `stream` 里那一段**：

```rust
        let status = resp.status();
        if !status.is_success() {
            // 原始响应体**只进日志**：它是服务端自己的英文报错，
            // 漏给用户既看不懂也不是我们的问题。
            //
            // **只留摘要**：响应体可能几十万字，原样写进日志
            // 一次失败就能把日志文件撑爆（终审 P2-16）。
            //
            // **内存里仍是完整的响应体**：截断只发生在**写日志那一步**——
            // 读的时候还是整段读进来的。
            let detail = resp.text().await.unwrap_or_default();
            let summary = log_summary(&detail);
            // **两个字段不是一个口径**：`body` 是**摘要**（最多 `LOG_SUMMARY_CHARS` 个字），
            // `body_chars` 是**截之前**原响应体的字数（可能几十万）——
            // 看日志的人别把 `body_chars` 当成 `body` 的长度。
            tracing::warn!(
                status = status.as_u16(),
                body = %summary,
                body_chars = detail.chars().count(),
                "模型服务返回错误"
            );
            // **给用户一句能照着改的中文**，不是光一个状态码（终审 P2-15）。
            return Err(error_message(status.as_u16()));
        }
```

**(c) `src-tauri/tests/llm_client.rs` 里那条断言跟着改**：

**它现在断言的是旧文案**（「模型服务返回状态码 500」）——
文案改了它就会红，而它红的**不是**因为改错了，是**因为它钉的是旧文案**。

改成（**两条都要**——一条钉「出了故障」，一条钉「稍后再试」）：

```rust
    assert!(
        err.contains("模型服务出了故障"),
        "错误文案应说清是模型服务那边出了故障、可以稍后再试，实际: {err}"
    );
    assert!(
        err.contains("稍后"),
        "错误文案要告诉用户可以稍后再试，实际: {err}"
    );
```

**下面那两条断言（不许出现服务端返回体的英文原文）一个字都不改**——
它们守的是「英文原文不进用户文案」，与本次改动无关。

- [ ] **Step 3：跑门禁 + 变异验证**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1
cd src-tauri && cargo clippy --all-targets -j 1 -- -D warnings
```

**变异验证**（十一条）：

1. `error_message` 的 `401` 分支改回 `"模型服务返回状态码 401"` → `the_error_message_tells_the_user_what_to_check` 必须**红**。
2. 把 404 分支的文案换成 403 的（`"模型服务拒绝了这次访问，请检查密钥的权限"`）→ `the_error_message_tells_the_user_what_to_check` 必须**红**（独占关键词守着）。
3. 把 `error_message` 里某个中文词换成英文（比如「密钥」→「key」）→ `the_error_message_is_chinese_only` 必须**红**。
4. 把 `_` 兜底分支改成空串 `""` → `the_error_message_is_chinese_only` 必须**红**（空串不许放过）。
5. 把 `log_summary` 里的 `.take(LOG_SUMMARY_CHARS - 1)` 那个截断去掉 → `the_log_summary_is_truncated` 必须**红**。
6. 把 `log_summary` 里的 `- 1` 去掉（先截满 200 字再补 `…`）→ `the_log_summary_is_truncated` **也必须红**（201 字那个坑）。
7. 把 `log_summary` 里的 `total <= LOG_SUMMARY_CHARS` 改成 `total < LOG_SUMMARY_CHARS` → `the_log_summary_is_truncated` 必须**红**（正好 200 字那条分支）。
8. 把 `log_summary` 改成按**字节**截（`String::from_utf8_lossy(&body.as_bytes()[..LOG_SUMMARY_CHARS - 1])`）→ `the_log_summary_is_truncated` 必须**红**（按字算不是按字节算）。
9. 把 5xx 的文案改成 `"模型服务出了故障"`（去掉「请稍后再试」）→ `src-tauri/tests/llm_client.rs` 里那条集成测试必须**红**。
10. 把 422 分支的文案换成 400 分支的（`"模型服务拒绝了这次请求，请检查模型名与参数配置"`）→ `the_error_message_tells_the_user_what_to_check` 必须**红**（422 少了独占词「参数不合法」）。
11. 把 429 分支的文案换成 402 分支的（`"模型服务的余额不足，请到模型服务方充值后重试"`）→ `the_error_message_tells_the_user_what_to_check` 必须**红**（429 少了独占词「额度」，且混进了「余额」）。

**用 `cp` 备份还原，`diff` 逐字一致，不许 `git checkout --`，不许删断言。**

- [ ] **Step 4：提交**

```bash
git add src-tauri/src/infra/llm.rs src-tauri/tests/llm_client.rs
git commit -m "fix(llm): 模型服务报错给能照着改的中文；日志只留响应体摘要"
```

> **两个文件都要 `add`**——`src-tauri/tests/llm_client.rs` 里那条断言
> 也跟着改了文案，漏了它，**工作区里留着改动**、下次切分支会带出脏 diff。

---
## Task 10：前端 API + store + 类型（发布）+ `hasChinese` 收一处

**Files:**
- Create: `src/api/publish.ts`
- Create: `src/stores/publish.ts`
- Create: `src/api/__tests__/publish.test.ts`
- Create: `src/stores/__tests__/publish.test.ts`
- Modify: `src/types/models.ts`
- Modify: `src/api/client.ts`（`hasChinese` 改成 `export`）
- Modify: `src/stores/article.ts`（`hasChinese` 从 `client.ts` 取）
- Modify: `src/stores/variant.ts`（`hasChinese` 从 `client.ts` 取）
- Modify: `src/stores/__tests__/article.test.ts`（mock 补 `hasChinese`）
- Modify: `src/stores/__tests__/variant.test.ts`（mock 补 `hasChinese`）

**四个主题**：① 发布相关的三个 invoke 封装；② 发布页要用的 store；
③ 类型补齐（`PublishRecordInput` / `PublishRecordRow` / `ArticleStatus` / `cancelled`）；
④ **`hasChinese` 三份收成一份**（终审 P2-20）。

- [ ] **Step 1：先把 `hasChinese` 收成一份**

`src/api/client.ts`：把私有的 `hasChinese` 改成导出（**函数体一个字不改**）：

- Modify: `src/api/client.ts`

```ts
/**
 * 错误文案里有没有中文。
 *
 * 后端 `domain/**` 与 `commands/**` 给用户的都是中文，
 * Tauri 框架自己产生的错误（参数键不对、命令找不到）是英文。
 *
 * **导出**：这一份是**全前端唯一**的一份。
 * 早先 `src/stores/article.ts` 与 `src/stores/variant.ts` 各抄了一份
 * （终审 P2-20）——抄三份就会有一份先漂移，
 * 而漂移的那份会让「英文原文弹给用户」这条护栏**静默失效**。
 */
export function hasChinese(s: string): boolean {
  return /[一-龥]/.test(s)
}
```

`src/stores/article.ts`：删掉本地那份 `hasChinese`，改成 import：

- Modify: `src/stores/article.ts`

**它现在那一行**（**别把原来 import 的东西弄丢**）：

```ts
import { toastError, toastInfo, withToast } from '../api/client'
```

**改成**（**多一个 `hasChinese`，其余原样**）：

```ts
import { hasChinese, toastError, toastInfo, withToast } from '../api/client'
```

**为什么不能照抄「`import { hasChinese, withToast } from '../api/client'`」**：
那个文件里 `toastError` 与 `toastInfo` **都在用**——
照抄那一行等于**删掉两个还在用的 import**，
`vue-tsc` 会报「找不到名称 `toastError`」（或者更糟：运行时才炸）。

**`src/stores/variant.ts` 同样**：

- Modify: `src/stores/variant.ts`

**它现在那一行**：

```ts
import { toastError, toastInfo, toastSuccess, withToast } from '../api/client'
```

**改成**（**多一个 `hasChinese`，其余原样**）：

```ts
import { hasChinese, toastError, toastInfo, toastSuccess, withToast } from '../api/client'
```

（两个文件原来从 `'../api/client'` import 的**不止 `withToast`**——
`toastError` / `toastInfo` / `toastSuccess` 都在用，
**合并成一行 import，别留两行同模块的 import，也别删掉还在用的名字**。）

**两份测试的 mock 必须补上 `hasChinese`**——mock 掉整个模块时，
少导出的名字在运行时是 `undefined`，一调用就抛
「hasChinese is not a function」：

`src/stores/__tests__/article.test.ts`：

- Modify: `src/stores/__tests__/article.test.ts`

```ts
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
  // **`hasChinese` 必须有**：store 从这里取它了，
  // mock 掉整个模块时少导出的名字是 `undefined`，一调用就抛。
  hasChinese: (s: string) => /[一-龥]/.test(s),
}))
```

`src/stores/__tests__/variant.test.ts` 同样加一行：

- Modify: `src/stores/__tests__/variant.test.ts`

```ts
  hasChinese: (s: string) => /[一-龥]/.test(s),
```

- [ ] **Step 2：类型补齐**

- Modify: `src/types/models.ts`

`src/types/models.ts`（加在 `Article` 接口之后、`PublishRecord` 之前）：

```ts
/**
 * 文章状态。
 *
 * **取值来自后端 `domain::article` 的四个常量**（`draft` / `approved` /
 * `published` / `archived`），与 `001_init.sql` 的 CHECK 一致。
 */
export type ArticleStatus = Article['status']

/**
 * 文章状态的中文名。
 *
 * **库里存的是英文机器值，界面上要给人看**——两边对不上时用户会以为程序坏了。
 */
export const ARTICLE_STATUS_LABELS: Record<ArticleStatus, string> = {
  draft: '草稿',
  approved: '已批准',
  published: '已发布',
  archived: '已归档',
}
```

`src/types/models.ts`（加在 `PublishRecord` 之后）：

```ts
/**
 * 回填发布数据时**发给后端**的输入形状。
 *
 * **与 `PublishRecord` 的区别**：`PublishRecord` 是「现在是什么样」——
 * 每个字段都有值，还带着服务端填的时间戳。这个是「要填什么」——
 * **数值字段不传 = 0**（后端侧是 `#[serde(default)]`）。
 *
 * **为什么缺数值等于 0 而不是「保留旧值」**：回填的是
 * 「这个平台**截至此刻**的累计数据」——用户把阅读数改小了就是改小了。
 */
export interface PublishRecordInput {
  /** 要回填哪一篇文章。 */
  articleId: number
  /** 平台。 */
  platform: Platform
  /** 平台上的文章链接。 */
  url?: string | null
  /** 平台上的发布时间。 */
  publishedAt?: string | null
  /** 阅读数。 */
  views?: number
  /** 点赞数。 */
  likes?: number
  /** 收藏数。 */
  saves?: number
  /** 转发数。 */
  shares?: number
  /** 涨粉数。 */
  fans?: number
}

/**
 * 发布记录**连着文章**（发布页要显示「是哪一篇」）。
 *
 * **与 `PublishRecord` 的区别**：那一列只有 `article_id`——
 * 光有 id 没人认得出是哪篇。
 */
export interface PublishRecordRow {
  id: number
  articleId: number
  /** 文章标题。 */
  articleTitle: string
  /** 文章当前状态。 */
  articleStatus: ArticleStatus
  platform: Platform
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
```

`src/types/models.ts` 的 `TaskRun`（**加 `cancelled`**）：

```ts
export interface TaskRun {
  id: number
  job: string
  /**
   * 任务状态。
   *
   * **`cancelled` 是后端加的**（终审 P1-9）：用户主动取消的任务
   * **不是失败**——它在任务中心显示成红色「失败」是误导。
   */
  status: 'queued' | 'running' | 'success' | 'failed' | 'cancelled'
  message: string | null
  attempt: number
  startedAt: string | null
  endedAt: string | null
}
```

- [ ] **Step 3：写 `src/api/publish.ts`**

- Create: `src/api/publish.ts`

```ts
import { invokeApi } from './client'
import type { Article, PublishRecord, PublishRecordInput, PublishRecordRow } from '../types/models'

/**
 * 批准一篇文章（`draft → approved`）。
 *
 * **参数名是 camelCase**：后端 Rust 侧写的是 `article_id`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`，
 * 所以这里必须传 `articleId`——传 `article_id` 会得到
 * "missing required key"（运行期才炸，编译期看不出来）。
 */
export const approveArticle = (articleId: number) =>
  invokeApi<Article>('approve_article', { articleId })

/**
 * 回填发布数据。
 *
 * **入参是一整个 `input` 对象**：后端的命令签名是
 * `upsert_publish_record(input: PublishRecordInput)`，
 * 所以 invoke 的参数键就是 `input`，值是那个对象。
 *
 * **后端返回的是 `PublishRecord`（不是 `PublishRecordRow`）**：
 * 回填这一条命令关心的是「刚写进去的那条」；
 * 要看「连着文章的列表」用 `listPublishRecords`。
 */
export const upsertPublishRecord = (input: PublishRecordInput) =>
  invokeApi<PublishRecord>('upsert_publish_record', { input })

/**
 * 列出某人设下的发布记录（**连文章标题与状态**）。
 */
export const listPublishRecords = (ipId: number, limit?: number | null) =>
  invokeApi<PublishRecordRow[]>('list_publish_records', { ipId, limit: limit ?? null })
```

- [ ] **Step 4：写 `src/stores/publish.ts`**

- Create: `src/stores/publish.ts`

```ts
import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { listArticles } from '../api/article'
import { listPublishRecords, upsertPublishRecord } from '../api/publish'
import { withToast } from '../api/client'
import type { Article, PublishRecordInput, PublishRecordRow } from '../types/models'

export const usePublishStore = defineStore('publish', () => {
  /** 当前人设 id（发布页切人设时改它）。 */
  const ipId = ref<number | null>(null)
  /** 发布记录（连着文章）。 */
  const records = ref<PublishRecordRow[]>([])
  /** 待发布清单：状态是「已批准」的文章。 */
  const pending = ref<Article[]>([])
  /** 正在拉。 */
  const loading = ref(false)
  /**
   * **上一次读取「发布记录」失败**。
   *
   * **「不知道」不等于「没有」**：读失败时列表可能一条都没读到，
   * 界面若还说「还没有发布记录」，就是在断言「从来没有过发布记录」。
   * 做法与 `src/stores/task.ts` 的 `failed` 同一口径。
   */
  const failed = ref(false)
  /**
   * **上一次读取「待发布清单」失败**。
   *
   * **与 `failed` 分开**：两者是两份数据，界面要分别说。
   * 混成一个的话，清单拉失败时界面会说「还没有发布记录」——
   * 那是在断言「从来没有过发布记录」，而真相只是这一次没拉到。
   */
  const pendingFailed = ref(false)
  /**
   * **已经完整跑过一次读取**（成功或失败都算）。
   *
   * **用来区分「还没读」与「读了是空的」**：
   * 界面在第一次请求回来之前说「还没有发布记录」，
   * 那是在断言「从来没有过发布记录」。
   */
  const loaded = ref(false)

  /**
   * **在途请求的序号**。
   *
   * 切人设时连点两次，旧的那次响应后到时会把**上一个人设**的记录写进来——
   * 界面看上去完全正常，只是内容错了。只有最后一次请求能写列表。
   */
  let recordsSeq = 0

  /**
   * 界面上要显示的发布记录。
   *
   * **现在它与 `records` 等价**（还没有筛选条件）。
   * 保留这一层是为了将来在 store 里做筛选（按平台、按时间），
   * 页面只管读——与 `src/stores/task.ts` 的 `visibleTasks` 同一做法。
   */
  const visibleRecords = computed(() => records.value)

  /**
   * 拉发布记录与待发布清单。
   *
   * **两个请求并发发**：它们互不依赖（一个是记录、一个是文章），
   * 串行发会让用户多等一倍时间。
   *
   * **同一个人设刷新失败时保留旧列表**：清空的话，用户会以为「记录都没了」，
   * 而真相只是这一次刷新失败。
   * **换人设时先清空**（见下面那段）——那是「筛选条件变了、内容还是旧的」。
   */
  async function load(id: number): Promise<void> {
    // **换人设就清空列表**：清空要**趁在请求之前**——
    // 请求失败时列表不会更新，旧行会一直赖着（那正是要防的错位）。
    // （先例：`src/stores/article.ts` 的 `loadArticles`、
    //   `src/stores/material.ts` 的 `loadMaterials`）
    // **同一个人设重复加载不清**：那是刷新失败要保留旧列表的那种情况。
    if (ipId.value !== id) {
      records.value = []
      pending.value = []
      failed.value = false
      pendingFailed.value = false
    }
    ipId.value = id
    const seq = ++recordsSeq
    loading.value = true
    try {
      const [recs, arts] = await Promise.all([
        withToast(listPublishRecords(id), '读取发布记录'),
        withToast(listArticles(id, 'approved'), '读取待发布清单'),
      ])
      // **只有最后一次请求能写列表**。
      if (seq !== recordsSeq) return
      // **读过了**（成功或失败都算）：界面据此说「正在读取…」还是「没有」。
      loaded.value = true
      if (recs) {
        records.value = recs
        failed.value = false
      } else {
        failed.value = true
      }
      if (arts) {
        pending.value = arts
        pendingFailed.value = false
      } else {
        // **不许静默跳过**：没拉到就说没拉到，
        // 否则界面会说「没有待发布的文章」——那是断言「真的没有」。
        pendingFailed.value = true
      }
    } finally {
      // 只有最后一次请求结束时才把 `loading` 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === recordsSeq) loading.value = false
    }
  }

  /**
   * 回填发布数据。
   *
   * **成功之后要重拉列表**：回填会把文章标成「已发布」，
   * 待发布清单里那一条要消失；记录列表里的数值也是后端写的
   * （`fetched_at` 之类），前端不该自己拼。
   */
  async function backfill(input: PublishRecordInput): Promise<boolean> {
    const rec = await withToast(upsertPublishRecord(input), '回填发布数据')
    if (!rec) return false
    const id = ipId.value
    if (id != null) await load(id)
    // **待发布清单里去掉那篇**：它已经是「已发布」了。
    //
    // **为什么放在重拉之后**：后端回填是在**一个事务**里改的状态，
    // 重拉回来的那份「已批准」清单本来就不含它——
    // 所以在**重拉成功**时，这一行是冗余的。
    // 它真正的用处是**重拉失败**那条路：`pending` 还是旧的那份。
    // **留着它，用户会以为回填没生效**，还可能再点一次
    // （后端**放行**「已发布」的文章再回填——那是「改填错的数」的路，
    //   不是「重新发一次」；再点一次会把刚填的数覆盖掉、还会刷新 `fetched_at`）。
    pending.value = pending.value.filter((a) => a.id !== input.articleId)
    return true
  }

  /**
   * 清空列表。
   *
   * **没人选中人设时必须清**：否则界面上没有任何筛选条件，
   * 内容却还是上一个人设的记录——用户会以为那是自己的。
   */
  function clear(): void {
    ipId.value = null
    records.value = []
    pending.value = []
    failed.value = false
    pendingFailed.value = false
    // **「读过」也要复位**：清空之后界面回到「还没读」的状态。
    loaded.value = false
    // **让在途的列表请求作废**：它回来时会通过 `seq` 检查，
    // 把上一个人设的记录**写回这个刚清空的列表**——正是本条要防的错位。
    // （先例：`src/stores/material.ts` 的 `clearMaterials()`）
    recordsSeq += 1
    // 序号作废后，在途请求的 `finally` 不会再把 `loading` 收掉
    // → 转圈永远不停。所以这里要自己收掉。
    loading.value = false
  }

  return {
    ipId, records, pending, loading, failed, pendingFailed, loaded, visibleRecords,
    load, backfill, clear,
  }
})
```

- [ ] **Step 5：写 API 契约测试**

- Create: `src/api/__tests__/publish.test.ts`

```ts
import { describe, expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 这里替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { invoke } from '@tauri-apps/api/core'
import { approveArticle, listPublishRecords, upsertPublishRecord } from '../publish'

/**
 * IPC 契约护栏：命令名与参数键不得漂移。
 *
 * 后端 Rust 侧写的是 `article_id` / `ip_id`，但 tauri-macros 默认
 * `argument_case = ArgumentCase::Camel`——前端必须发 `articleId` / `ipId`。
 * 后端侧的对应用例在 `src-tauri/tests/publish_commands.rs`。
 */
describe('api/publish 命令契约', () => {
  /** 依次调用全部命令，返回 invoke 的调用记录。 */
  async function callAll() {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)
    await approveArticle(7)
    await upsertPublishRecord({ articleId: 7, platform: 'wechat', views: 10 })
    await listPublishRecords(3)
    return vi.mocked(invoke).mock.calls
  }

  it('命令名不得漂移', async () => {
    const calls = await callAll()

    expect(calls.map((c) => c[0])).toEqual([
      'approve_article',
      'upsert_publish_record',
      'list_publish_records',
    ])
  })

  /**
   * 参数键必须是 **camelCase**。
   *
   * 传 `article_id` 会得到 "missing required key"——**运行期才炸**，
   * 编译期一点提示都没有。
   */
  it('参数键是 camelCase，不是 snake_case', async () => {
    const calls = await callAll()

    expect(calls[0]?.[1]).toEqual({ articleId: 7 })
    expect(calls[1]?.[1]).toEqual({ input: { articleId: 7, platform: 'wechat', views: 10 } })
    expect(calls[2]?.[1]).toEqual({ ipId: 3, limit: null })
  })

  /**
   * **返回值原样透传**：封装不许吞掉后端的结果，
   * 也不许把它换成别的东西。
   */
  it('invoke 的返回值原样透传给调用方', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([{ id: 1 }] as never)

    const rec = await listPublishRecords(3)

    expect(rec).toEqual([{ id: 1 }])
  })
})
```

- [ ] **Step 6：写 store 测试**

- Create: `src/stores/__tests__/publish.test.ts`

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

/**
 * **必须用 `vi.hoisted`**：`vi.mock` 的工厂函数会被 vitest 提升到文件顶部，
 * 而 `import` 语句又比模块体先执行。若把 `vi.fn()` 写在普通 `const` 里，
 * 工厂在模块体执行**之前**就跑到了 → 变量还在 TDZ。
 */
const { api } = vi.hoisted(() => ({
  api: {
    listPublishRecords: vi.fn(),
    upsertPublishRecord: vi.fn(),
    listArticles: vi.fn(),
  },
}))

vi.mock('../../api/publish', () => ({
  listPublishRecords: api.listPublishRecords,
  upsertPublishRecord: api.upsertPublishRecord,
}))

vi.mock('../../api/article', () => ({
  listArticles: api.listArticles,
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

import { usePublishStore } from '../publish'
import type { Article, PublishRecordRow } from '../../types/models'

/** 一条够用的发布记录。 */
function aRecord(over: Partial<PublishRecordRow> = {}): PublishRecordRow {
  return {
    id: 1,
    articleId: 7,
    articleTitle: '标题',
    articleStatus: 'published',
    platform: 'wechat',
    url: 'https://example.com/a',
    publishedAt: '2026-12-20 10:00:00',
    views: 10,
    likes: 1,
    saves: 2,
    shares: 3,
    fans: 4,
    fetchedAt: '2026-12-20 10:00:01',
    createdAt: '2026-12-20 10:00:00',
    ...over,
  }
}

/** 一篇够用的文章。 */
function anArticle(over: Partial<Article> = {}): Article {
  return {
    id: 7,
    ipId: 3,
    materialId: null,
    promptId: null,
    title: '标题',
    contentMd: '正文',
    variants: null,
    status: 'approved',
    qualityNote: null,
    contentWords: 2,
    simScore: null,
    createdAt: null,
    updatedAt: null,
    ...over,
  }
}

describe('发布 store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.mocked(api.listPublishRecords).mockReset()
    vi.mocked(api.upsertPublishRecord).mockReset()
    vi.mocked(api.listArticles).mockReset()
    api.listPublishRecords.mockResolvedValue([])
    api.listArticles.mockResolvedValue([])
  })

  it('拉到的记录原样进列表', async () => {
    api.listPublishRecords.mockResolvedValue([aRecord(), aRecord({ id: 2 })])
    const store = usePublishStore()

    await store.load(3)

    expect(store.records).toHaveLength(2)
    expect(store.records[0]?.articleTitle).toBe('标题')
  })

  /**
   * **待发布清单只收「已批准」的文章**。
   *
   * **回填接受「已批准」或「已发布」的文章**（后端 `domain/publish_record.rs`）——
   * 清单里混进草稿，用户点回填只会被后端拒掉。
   */
  it('待发布清单只拉已批准的文章', async () => {
    api.listArticles.mockResolvedValue([anArticle()])
    const store = usePublishStore()

    await store.load(3)

    expect(api.listArticles).toHaveBeenCalledWith(3, 'approved')
    expect(store.pending).toHaveLength(1)
  })

  /**
   * **读失败要单独记一笔**：`failed` 为真。
   *
   * **「不知道」不等于「没有」**：界面靠它说「读取失败」，
   * 而不是「还没有发布记录」。
   */
  it('读失败时记下 failed', async () => {
    api.listPublishRecords.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()

    await store.load(3)

    expect(store.failed).toBe(true)
  })

  /**
   * **同一个人设刷新失败时保留旧列表**：清空的话，用户会以为「记录都没了」，
   * 而真相只是这一次刷新失败。
   */
  it('拉失败时保留旧列表', async () => {
    api.listPublishRecords.mockResolvedValue([aRecord()])
    const store = usePublishStore()
    await store.load(3)

    api.listPublishRecords.mockRejectedValue(new Error('boom'))
    await store.load(3)

    expect(store.records).toHaveLength(1)
  })

  /**
   * **回填成功后，那篇要从待发布清单里消失**——
   * 它已经是「已发布」了，还留在清单里会让人以为回填没生效，
   * 还可能再点一次（后端**放行**「已发布」的文章再回填——
   * 那是「改填错的数」的路，不是「重新发一次」）。
   */
  it('回填成功后那篇从待发布清单里消失', async () => {
    api.listArticles.mockResolvedValue([anArticle()])
    api.upsertPublishRecord.mockResolvedValue({
      id: 1,
      articleId: 7,
      platform: 'wechat',
      url: null,
      publishedAt: null,
      views: 0,
      likes: 0,
      saves: 0,
      shares: 0,
      fans: 0,
      fetchedAt: null,
      createdAt: null,
    })
    const store = usePublishStore()
    await store.load(3)

    const ok = await store.backfill({ articleId: 7, platform: 'wechat' })

    expect(ok).toBe(true)
    expect(store.pending.map((a) => a.id)).toEqual([])
  })

  /**
   * **回填失败时不能说成功**：返回 `false`，
   * 界面据此决定弹不弹「已回填」那句提示。
   */
  it('回填失败时返回 false', async () => {
    api.upsertPublishRecord.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()

    const ok = await store.backfill({ articleId: 7, platform: 'wechat' })

    expect(ok).toBe(false)
  })

  /**
   * **清空**：没人选中人设时，界面上不能还留着上一个人设的记录。
   *
   * **先把两样都读进来再清**：空列表清空后还是空列表——
   * 那条断言就恒真了，说不出任何事。
   */
  it('清空之后列表是空的', async () => {
    api.listPublishRecords.mockResolvedValue([aRecord()])
    api.listArticles.mockResolvedValue([anArticle()])
    const store = usePublishStore()
    await store.load(3)
    expect(store.records).toHaveLength(1)
    expect(store.pending).toHaveLength(1)

    store.clear()

    expect(store.records).toEqual([])
    expect(store.pending).toEqual([])
    expect(store.ipId).toBeNull()
  })

  /**
   * **清空也要带走失败提示**：没人选中人设时，界面不该对着一个空列表
   * 挂「读取失败」——那是上一轮读失败留下的。
   *
   * **得先弄出一次失败**：没有失败可清，那两条断言就是恒真的空话。
   */
  it('清空之后失败提示也清掉', async () => {
    api.listPublishRecords.mockRejectedValue(new Error('boom'))
    api.listArticles.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()
    await store.load(3)
    expect(store.failed).toBe(true)
    expect(store.pendingFailed).toBe(true)

    store.clear()

    expect(store.failed).toBe(false)
    expect(store.pendingFailed).toBe(false)
  })

  /**
   * **只有最后一次请求能写列表**。
   *
   * 切人设时连点两次，旧的那次响应后到时会把**上一个人设**的记录写进来——
   * 界面看上去完全正常，只是内容错了。
   */
  it('只有最后一次请求能写列表', async () => {
    let resolveFirst: (v: PublishRecordRow[]) => void = () => {}
    api.listPublishRecords
      .mockImplementationOnce(() => new Promise<PublishRecordRow[]>((r) => { resolveFirst = r }))
      .mockResolvedValue([aRecord({ id: 2 })])
    const store = usePublishStore()

    const first = store.load(3)
    const second = store.load(4)
    await second

    expect(store.records.map((r) => r.id)).toEqual([2])

    resolveFirst([aRecord({ id: 1 })])
    await first

    expect(store.records.map((r) => r.id)).toEqual([2])
    expect(store.loading).toBe(false)
  })

  /**
   * **清空要让在途的请求作废**。
   *
   * 它回来时会把上一个人设的记录**写回刚清空的列表**——
   * 那正是清空要消灭的错位。
   */
  it('清空后在途的请求回来也不会把记录写回来', async () => {
    let resolveFirst: (v: PublishRecordRow[]) => void = () => {}
    api.listPublishRecords.mockImplementationOnce(
      () => new Promise<PublishRecordRow[]>((r) => { resolveFirst = r }),
    )
    const store = usePublishStore()

    const pendingLoad = store.load(3)
    store.clear()

    resolveFirst([aRecord()])
    await pendingLoad

    expect(store.records).toEqual([])
    expect(store.loading).toBe(false)
  })

  /**
   * **换人设后请求失败，也不许留着上一个人设的记录**。
   *
   * 清空要**趁在请求之前**——请求失败时列表不会更新，
   * 旧行会一直赖着（那正是要防的错位）。
   */
  it('换人设后请求失败也不会留着上一个人设的记录', async () => {
    api.listPublishRecords.mockResolvedValue([aRecord()])
    const store = usePublishStore()
    await store.load(3)
    expect(store.records).toHaveLength(1)

    api.listPublishRecords.mockRejectedValue(new Error('boom'))
    await store.load(4)

    expect(store.records).toEqual([])
    expect(store.failed).toBe(true)
  })

  /**
   * **读成功之后 `failed` 要清掉**：上一次失败留下的提示
   * 不能一直挂在那儿，害得用户以为还在失败。
   */
  it('读成功之后 failed 清掉', async () => {
    api.listPublishRecords.mockRejectedValueOnce(new Error('boom'))
    const store = usePublishStore()

    await store.load(3)
    expect(store.failed).toBe(true)

    api.listPublishRecords.mockResolvedValue([aRecord()])
    await store.load(3)

    expect(store.failed).toBe(false)
  })

  /**
   * **回填失败时清单不许动**：回填没成功，那篇就还是「已批准」，
   * 还该留在清单里让人再试一次。
   */
  it('回填失败时待发布清单不动', async () => {
    api.listArticles.mockResolvedValue([anArticle()])
    api.upsertPublishRecord.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()
    await store.load(3)

    const ok = await store.backfill({ articleId: 7, platform: 'wechat' })

    expect(ok).toBe(false)
    expect(store.pending.map((a) => a.id)).toEqual([7])
  })

  /**
   * **重拉失败时，那篇也要从待发布清单里去掉**。
   *
   * 后端回填是在**一个事务**里把文章标成「已发布」的，
   * 重拉成功回来的清单本来就不含它；重拉失败时 `pending` 还是旧的那份——
   * 不滤掉它，用户会以为回填没生效。
   */
  it('重拉失败时待发布清单里那篇仍被去掉', async () => {
    api.listArticles.mockResolvedValue([anArticle()])
    api.upsertPublishRecord.mockResolvedValue({
      id: 1,
      articleId: 7,
      platform: 'wechat',
      url: null,
      publishedAt: null,
      views: 0,
      likes: 0,
      saves: 0,
      shares: 0,
      fans: 0,
      fetchedAt: null,
      createdAt: null,
    })
    const store = usePublishStore()
    await store.load(3)

    // 重拉清单失败：`pending` 还是旧的那份。
    api.listArticles.mockRejectedValue(new Error('boom'))
    const ok = await store.backfill({ articleId: 7, platform: 'wechat' })

    expect(ok).toBe(true)
    expect(store.pending.map((a) => a.id)).toEqual([])
  })

  /**
   * **待发布清单拉失败要说出来**。
   *
   * **「不知道」不等于「没有」**：清单没拉到时，界面若说
   * 「没有待发布的文章」，那是在断言「真的没有」。
   */
  it('待发布清单拉失败时记下 pendingFailed', async () => {
    api.listArticles.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()

    await store.load(3)

    expect(store.pendingFailed).toBe(true)
    // **与发布记录那一份分开**：记录拉成功了，不许把清单的失败也带过去。
    expect(store.failed).toBe(false)
  })

  /**
   * **清单读成功之后 `pendingFailed` 要清掉**。
   */
  it('待发布清单读成功之后 pendingFailed 清掉', async () => {
    api.listArticles.mockRejectedValueOnce(new Error('boom'))
    const store = usePublishStore()

    await store.load(3)
    expect(store.pendingFailed).toBe(true)

    api.listArticles.mockResolvedValue([anArticle()])
    await store.load(3)

    expect(store.pendingFailed).toBe(false)
  })

  /**
   * **换人设时，上一个人设的失败提示要清掉**：
   * 新人设还没读，界面不该挂着旧人设的「读取失败」。
   */
  it('换人设时把上一个人设的失败提示清掉', async () => {
    api.listPublishRecords.mockRejectedValue(new Error('boom'))
    api.listArticles.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()

    await store.load(3)
    expect(store.failed).toBe(true)
    expect(store.pendingFailed).toBe(true)

    // **不 await**：`load` 的函数体在第一个 `await` 之前**同步**执行，
    // 清空标记发生在发请求之前，所以这里直接断言（不用等微任务）。
    const next = store.load(4)
    expect(store.failed).toBe(false)
    expect(store.pendingFailed).toBe(false)

    await next
  })

  /**
   * **读之前 `loaded` 是 `false`**。
   *
   * **「不知道」不等于「没有」**：界面在第一次请求回来之前说
   * 「还没有发布记录」，那是在断言「从来没有过发布记录」。
   * 这个标记就是用来分开那两种情况的。
   */
  it('读之前 loaded 是 false', () => {
    const store = usePublishStore()

    expect(store.loaded).toBe(false)
  })

  /**
   * **读成功之后 `loaded` 是 `true`**：这时界面可以说「还没有发布记录」了——
   * 它确实读完了，读回来的是空的。
   */
  it('读成功之后 loaded 是 true', async () => {
    api.listPublishRecords.mockResolvedValue([])
    api.listArticles.mockResolvedValue([])
    const store = usePublishStore()

    await store.load(3)

    expect(store.loaded).toBe(true)
  })

  /**
   * **读失败之后 `loaded` 也是 `true`**。
   *
   * **失败也算「读过了」**：不置的话，界面会永远说「正在读取…」——
   * 而那一轮早就结束了，只是失败了。
   * 失败时界面该说的是「读取失败，请点「刷新」重试」（`failed` 那一套）。
   */
  it('读失败之后 loaded 也是 true', async () => {
    api.listPublishRecords.mockRejectedValue(new Error('boom'))
    api.listArticles.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()

    await store.load(3)

    expect(store.loaded).toBe(true)
    expect(store.failed).toBe(true)
  })

  /**
   * **`clear()` 之后 `loaded` 回到 `false`**。
   *
   * 清空 = 「没人选中人设」，这时界面回到「还没读」的状态：
   * 说「还没有发布记录」是在断言「从来没有过」——
   * 而真相只是这一次没读。
   */
  it('清空之后 loaded 回到 false', async () => {
    api.listPublishRecords.mockResolvedValue([aRecord()])
    api.listArticles.mockResolvedValue([anArticle()])
    const store = usePublishStore()
    await store.load(3)
    expect(store.loaded).toBe(true)

    store.clear()

    expect(store.loaded).toBe(false)
  })
})
```

- [ ] **Step 7：跑门禁 + 变异验证**

```bash
pnpm exec vue-tsc --noEmit
pnpm test
```

**变异验证**（三条）：

1. 把 `src/api/publish.ts` 里的 `articleId` 改成 `article_id` → `api/publish` 的「参数键是 camelCase」那条必须**红**。
2. 把 `src/stores/publish.ts` 里的 `listArticles(id, 'approved')` 改成 `listArticles(id, null)` → 「待发布清单只拉已批准的文章」那条必须**红**。
3. 把 `src/api/client.ts` 的 `hasChinese` 删掉 `export` → `vue-tsc` 必须**红**（`stores/article.ts` import 不到）。

**用 `cp` 备份还原，`diff` 逐字一致，不许 `git checkout --`，不许删断言。**

- [ ] **Step 8：提交**

```bash
git add src/api/publish.ts src/stores/publish.ts src/api/__tests__/publish.test.ts src/stores/__tests__/publish.test.ts src/types/models.ts src/api/client.ts src/stores/article.ts src/stores/variant.ts src/stores/__tests__/article.test.ts src/stores/__tests__/variant.test.ts
git commit -m "feat(publish): 前端的发布 API、store 与类型；hasChinese 收进 client.ts 一处"
```

---

## Task 11：发布管理页 + 创作台状态流转 + 任务中心轮询与 `cancelled`

**Files:**
- Modify: `src/pages/Publish.vue`
- Modify: `src/pages/Studio.vue`
- Modify: `src/pages/Tasks.vue`
- Modify: `src/stores/task.ts`
- Modify: `src/stores/article.ts`（加 `approveCurrent`）
- Modify: `src/stores/publish.ts`（加 `loaded`）
- Modify: `src/stores/ip.ts`（加 `failed`）
- Modify: `src/types/models.ts`（加 `articleStatusTagType`）
- Modify: `src/stores/__tests__/task.test.ts`
- Modify: `src/stores/__tests__/publish.test.ts`
- Modify: `src/stores/__tests__/ip.test.ts`

**三个主题**：

1. **发布管理页从 9 行占位做成真的**（待发布清单 + 回填表单 + 发布记录）。
2. **创作台加「批准」按钮与状态标签**（`draft → approved` 的入口）。
3. **任务中心每 5 秒轮询一次（页面可见时）+ `cancelled` 的显示口径**
   （终审 P2-21 / P1-9）。

**轮询策略（本切片定的产品决策）**：
- **间隔 5 秒**——任务跑几分钟，5 秒足够跟得上，又不至于把数据库问爆。
- **只在页面可见时拉**——切到别的页面还继续拉是白费；
  切回来时下一次轮询自然就接上了。
- **组件卸载时停掉定时器**——本应用的 pinia 从不被 dispose，
  `onScopeDispose` 那条路走不到，**真正的清理只有页面能做**。

- [ ] **Step 1：`src/stores/task.ts`：加 `cancelled` 的中文名**

- Modify: `src/stores/task.ts`

```ts
/** 任务状态的中文名。 */
export const STATUS_LABELS: Record<string, string> = {
  queued: '排队中',
  running: '执行中',
  success: '成功',
  failed: '失败',
  /**
   * **取消不是失败**（终审 P1-9）。
   *
   * 早先后端把取消写成 `failed` ——用户在任务中心看到一条红色「失败」，
   * 以为出了故障，而那是他自己点的取消。
   */
  cancelled: '已取消',
}
```

- [ ] **Step 2：`src/pages/Tasks.vue`：轮询 + `cancelled` 的颜色**

- Modify: `src/pages/Tasks.vue`

**(a) 状态标签的颜色**（`cancelled` 用 `warning`，不是红色的 `error`）：

```ts
/**
 * 状态标签的颜色。
 *
 * **`cancelled` 用 `warning`（黄）不是 `error`（红）**：
 * 用户是自己点的取消，不是出了故障。
 */
function statusTagType(status: string): 'default' | 'info' | 'success' | 'warning' | 'error' {
  if (status === 'success') return 'success'
  if (status === 'failed') return 'error'
  if (status === 'cancelled') return 'warning'
  if (status === 'running') return 'info'
  return 'default'
}
```

**(b) 轮询**（把 `onMounted` 那段换掉）：

```ts
/**
 * 轮询间隔（毫秒）。
 *
 * **5 秒**：任务跑几分钟，5 秒跟得上；又不至于把数据库问爆。
 * **不用更短**：任务的进度是**事件推**的（`task://progress`，
 * 在素材库与创作台消费），本页拿到的只是**终态记录**——
 * 轮询更快也看不到更多进度。
 */
const POLL_MS = 5000

/** 轮询定时器。`null` = 当前没有定时器。 */
let timer: ReturnType<typeof setTimeout> | null = null

/**
 * 页面已卸载。
 *
 * **卸载可能发生在一次请求飞着的当口**：那次回来之后不能再排下一次——
 * 排了也没人清（`onBeforeUnmount` 已经跑过了）。
 */
let stopped = false

/**
 * 轮一轮。
 *
 * **等这次结束再排下一次**：排下一次的动作放在 `await` 之后，
 * 所以慢的时候不会**请求叠请求**（`setInterval` 就会叠）。
 */
async function tick(): Promise<void> {
  // **页面不可见时不拉**：切到别的页面还继续问数据库是白费。
  if (document.visibilityState === 'visible') {
    await tasks.loadTasks()
  }
  // **卸载可能发生在上面那次 await 期间**：那时排下的定时器没人清 → 泄漏。
  if (!stopped) scheduleNext()
}

/** 排下一次轮询。 */
function scheduleNext(): void {
  timer = setTimeout(() => {
    timer = null
    void tick()
  }, POLL_MS)
}

onMounted(() => {
  stopped = false
  // **第一次拉也走 `tick()`**：它「等这次结束再排下一次」，
  // 于是从一开始就没有叠请求的可能。
  void tick()
})
```

**import 跟着改**：`import { computed, onBeforeUnmount, onMounted } from 'vue'`

**(c) 列表非空时刷新失败，要说出来**

`tasks.failed` 只被用在 `emptyDescription`（**仅当列表为空时才渲染**）。
列表非空、刷新失败时 store 保留旧列表，页面什么都不说——
用户把 30 秒前的旧列表当成现在的。
**这一页每 5 秒轮询一次**，旧数据从「偶发」变成「常态」。

在 `<n-space vertical size="small">` 那个列表**外面**、`<n-empty>` 前面加：

```html
    <!--
      **刷新失败要说出来**：store 在刷新失败时**保留旧列表**，
      所以失败提示不能只挂在空状态上——列表非空时那句「读取失败」
      就看不见了，用户会把过期数据当成现在的。
      **轮询每 5 秒来一次**，失败一次完全不可见就更糟。
    -->
    <n-alert
      v-if="tasks.failed && tasks.visibleTasks.length > 0"
      type="error"
      size="small"
      :show-icon="false"
    >
      任务列表读取失败，下面这份可能不是最新的，请点「刷新」重试
    </n-alert>
```

**`naive-ui` 的 import 加上 `NAlert`**（按字母序放在 `NButton` 前面）。

- [ ] **Step 3：`src/stores/article.ts`：加 `approveCurrent`**

- Modify: `src/stores/article.ts`

**加在 `selectArticle` 之后**：

```ts
  /**
   * **批准当前这篇文章**（`draft → approved`）。
   *
   * **成功后要换掉当前那篇与列表里那一条**：状态变了，
   * 界面上的状态标签与「批准」按钮的显示都靠它——
   * 不换的话按钮还在，用户会再点一次（那是一次没用的点击——
   * 后端对「已批准」的文章是**幂等**的，不报错，但也不会推进状态）。
   *
   * **不改草稿**：批准不改标题与正文，编辑框里的内容**一个字都不该动**。
   */
  async function approveCurrent(): Promise<boolean> {
    const a = current.value
    if (!a) return false
    const updated = await withToast(approveArticle(a.id), '批准文章')
    if (!updated) return false
    current.value = updated
    articles.value = articles.value.map((x) => (x.id === updated.id ? updated : x))
    toastSuccess('已批准')
    return true
  }
```

**import 跟着加**：

```ts
import { approveArticle } from '../api/publish'
```

**`toastSuccess` 现在没被 import**——
把那行**改成**（**`hasChinese` 是 Task 10 加进来的，别把它弄丢**）：

```ts
import { hasChinese, toastError, toastInfo, toastSuccess, withToast } from '../api/client'
```

> **执行顺序上的坑**：Task 10 已经把这一行改成了
> `import { hasChinese, toastError, toastInfo, withToast } from '../api/client'`——
> **Task 11 是接着 Task 10 做的**，所以这里要加的是 `toastSuccess`，
> `hasChinese` **已经在里面了**。照抄一句「`import { toastError, toastInfo, toastSuccess, withToast }`」
> 会把 `hasChinese` 删掉 → `vue-tsc` 报「找不到名称 `hasChinese`」。

**return 里加上**：

```ts
    loadArticles, selectArticle, generate, save, rewriteSection, cancel, approveCurrent,
```

- [ ] **Step 4：`src/pages/Studio.vue`：状态标签 + 「批准」按钮**

- Modify: `src/pages/Studio.vue`

**(a) 在「文章」卡片里，标题旁边显示状态标签**（原来只显示标题）：

把那一段

```html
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
```

改成

```html
            <n-button
              v-for="a in art.articles"
              :key="a.id"
              size="small"
              :type="art.current?.id === a.id ? 'primary' : 'default'"
              :disabled="art.generating || starting"
              style="text-align: left"
              @click="art.selectArticle(a.id)"
            >
              <!--
                **状态标签**：文章在哪一步（草稿 / 已批准 / 已发布），
                用户不点进去是看不到的——而「能不能回填」就取决于它。
              -->
              <n-tag :type="articleStatusTagType(a.status)" size="small" style="margin-right: 6px">
                {{ ARTICLE_STATUS_LABELS[a.status] }}
              </n-tag>
              {{ a.title }}
            </n-button>
```

**(b) 状态标签颜色的函数放到 `src/types/models.ts`（两个页面共用一份）**

- Modify: `src/types/models.ts`

```ts
/**
 * 文章状态标签的颜色。
 *
 * **「已发布」用 `success`**（绿）——那是最该被看见的状态；
 * 「已批准」用 `info`（蓝）——可以发了但还没发。
 *
 * **两个页面共用这一份**：创作台与发布管理页各写一份的话，
 * 迟早有一份先漂——那时「已归档」在一边是黄色、在另一边是绿色。
 */
export function articleStatusTagType(
  status: ArticleStatus,
): 'default' | 'info' | 'success' | 'warning' {
  if (status === 'published') return 'success'
  if (status === 'approved') return 'info'
  if (status === 'archived') return 'warning'
  return 'default'
}
```

**为什么放这里**：那个文件已经有 `PLATFORM_LABELS`、`ARTICLE_STATUS_LABELS`
这类**显示映射**——颜色映射跟它们是一类东西。

**`src/pages/Studio.vue` 的 import 跟着改**（**这个文件已经 import 过 `types/models` 了——
合并进原来那两行，别再开一行同模块的 import**）：

```ts
import { ARTICLE_STATUS_LABELS, articleStatusTagType, PLATFORM_LABELS } from '../types/models'
import type { Platform } from '../types/models'
```

- 原来那行 `import { PLATFORM_LABELS } from '../types/models'`
  → 改成上面那行；
- 原来那行 `import type { Platform } from '../types/models'` **保持不变**——
  `Article` 这个类型**用不上了**（函数搬走之后没人再拿它标注形参），
  留着会被 `noUnusedLocals` 拦下。

**(c) 在「正文」卡片的头部加「批准」按钮**

在「生成」按钮之后、「取消」按钮之前插入：

```html
              <!--
                **只有草稿才能点「批准」**：状态机是
                `draft → approved → published`，一步只走一格。
                「已批准」的文章再点一次批准，后端是**幂等**的
                （`domain/article.rs` 的 `approve()` 对已批准的返回那一份，
                不报错，也**不会推进状态**）——那只是一次没用的点击，
                与其让人以为「批准了但没反应」，不如**把按钮置灰**。
              -->
              <n-button
                size="small"
                :disabled="!art.current || art.current.status !== 'draft' || art.generating || starting"
                @click="art.approveCurrent()"
              >
                批准
              </n-button>
```

- [ ] **Step 5：`src/pages/Publish.vue`：做成真的发布管理页**

- Modify: `src/pages/Publish.vue`

**整个文件替换成**：

```vue
<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import {
  NAlert,
  NButton,
  NCard,
  NEmpty,
  NInput,
  NInputNumber,
  NModal,
  NSelect,
  NSpace,
  NTag,
  NText,
} from 'naive-ui'
import { useIpStore } from '../stores/ip'
import { usePublishStore } from '../stores/publish'
import { PLATFORMS } from '../api/article'
import { ARTICLE_STATUS_LABELS, articleStatusTagType, PLATFORM_LABELS } from '../types/models'
import { toastSuccess } from '../api/client'
import type { Platform, PublishRecordRow } from '../types/models'

const ip = useIpStore()
const pub = usePublishStore()

/** 当前人设 id。 */
const currentIpId = computed(() => ip.currentId)

/** 人设下拉框的选项。 */
const ipOptions = computed(() =>
  ip.ips.map((p) => ({ label: p.name || `未命名 #${p.id}`, value: p.id })),
)

/** 平台下拉框的选项。 */
const platformOptions = PLATFORMS.map((p) => ({ label: PLATFORM_LABELS[p], value: p }))

/**
 * 正在回填的那篇文章（`null` = 弹窗关着）。
 *
 * **`existing` 非 null = 「改数」模式**：改的是**已有那条**记录。
 * 其余字段只要 id 与标题：待发布清单里给的是完整的 `Article`，
 * 发布记录那边只有 `articleId` 与 `articleTitle`——
 * 回填表单要的就是这两样，多存整个 `Article` 只是为了省两个字段。
 */
const editing = ref<{ id: number; title: string; existing: PublishRecordRow | null } | null>(null)
/** 正在提交回填。 */
const submitting = ref(false)
/**
 * 回填表单。
 *
 * **五个数值字段是 `number | null`**：naive-ui 的 `n-input-number`
 * 发的就是 `number | null`（用户清空输入框时发 `null`），
 * 写成 `number` 的话 `vue-tsc` 会报
 * 「Type 'number | null' is not assignable to type 'number'」。
 * **提交时 `?? 0`**——没填就是 0（后端侧也是 `#[serde(default)]`）。
 */
const form = ref({
  platform: 'wechat' as Platform,
  url: '',
  publishedAt: '',
  views: null as number | null,
  likes: null as number | null,
  saves: null as number | null,
  shares: null as number | null,
  fans: null as number | null,
})

/**
 * 平台下拉框换值。
 *
 * **不用 `v-model`**：naive-ui 的 `n-select` 发的是 `string | number`，
 * 而 `form.platform` 的类型是 `Platform`（四个字面量的联合）——
 * 直接 `v-model` 的话 `vue-tsc` 会拦下。
 * 这里**收窄一次**再存（与 `src/pages/Materials.vue` 的 `onCategory` 同一做法）。
 */
function onPlatformChange(value: string | number | null): void {
  if (typeof value !== 'string') return
  const p = PLATFORMS.find((x) => x === value)
  if (p) form.value.platform = p
}

/** 弹窗关闭。 */
function onModalShow(show: boolean): void {
  if (!show) editing.value = null
}

/** 「取消」按钮。 */
function closeBackfill(): void {
  editing.value = null
}

/**
 * 人设列表**已经读过一次**（成功或失败都算）。
 *
 * **用来区分「还没读」与「读了是空的」**：
 * 挂载后第一次渲染时人设列表还没到，
 * 那时界面若说「还没有人设」，那是在断言「真的一个人设都没有」。
 */
const ipsLoaded = ref(false)

/**
 * 空状态的文案。
 *
 * **没人设的时候不能还在教用户「去批准」**——没有人设就没有文章，
 * 而批准文章是人设页与创作台的事。
 *
 * **「不知道」不等于「没有」**：读失败时说「还没有发布记录」
 * 是在断言「从来没有过发布记录」。
 */
const emptyDescription = computed(() => {
  if (!ipsLoaded.value) return '正在读取人设列表…'
  if (ip.failed) return '读取人设列表失败，请点「刷新」重试'
  if (ipOptions.value.length === 0) {
    return '还没有人设。先到「人设配置」建一个，才能回填发布数据。'
  }
  if (currentIpId.value == null) {
    return '先在上方选择人设，才能查看与回填发布数据。'
  }
  if (pub.loading) return '正在读取发布记录…'
  if (pub.failed) return '读取失败，请点「刷新」重试'
  // **还没读完**：这时说「还没有发布记录」是在断言「从来没有过」。
  if (!pub.loaded) return '正在读取发布记录…'
  return '还没有发布记录'
})

/**
 * 待发布清单的空状态文案。
 *
 * **「不知道」不等于「没有」**：清单拉失败时界面若还说
 * 「没有待发布的文章」，那是在断言「真的没有待发布的文章」，
 * 而真相只是这一次没拉到。
 *
 * **没人设的时候不能还在教用户「去批准」**——没有人设就没有文章，
 * 而批准文章是人设页与创作台的事。
 */
const pendingEmptyDescription = computed(() => {
  if (!ipsLoaded.value) return '正在读取人设列表…'
  if (ip.failed) return '读取人设列表失败，请点「刷新」重试'
  if (ipOptions.value.length === 0) {
    return '还没有人设。先到「人设配置」建一个，才能回填发布数据。'
  }
  if (currentIpId.value == null) {
    return '先在上方选择人设，才能查看待发布清单。'
  }
  if (pub.loading) return '正在读取…'
  if (pub.pendingFailed) return '读取失败，请点「刷新」重试'
  if (!pub.loaded) return '正在读取…'
  return '没有待发布的文章。先在创作台把文章批准。'
})

/**
 * 打开回填弹窗。
 *
 * **两种模式**：
 * - **新建回填**（待发布清单来的）：平台让用户选，数值留空。
 * - **改数**（发布记录来的，`existing` 有值）：平台**预填**那条记录的，
 *   数值**预填**那条记录的值。
 *
 * **为什么改数要预填平台**：后端的唯一键是 `(article_id, platform)`，
 * 平台对不上就是**插一条新记录**，原来那条一个字都不动——
 * 用户以为改了数，其实多了一条假数据。
 *
 * **为什么数值也要预填**：后端「没填的数值按 0 存」，
 * 留空提交会把点赞/收藏/转发/涨粉**静默清零**。
 *
 * **「已发布」的文章也能开**：回填是**更新**——
 * 用户把上次填错的数字改回来，靠的就是这条路
 * （后端 `domain/publish_record.rs` 明确放行「已发布」的文章，
 * 它的注释里写着「只认「已批准」的话，回填这个功能一辈子只能用一次」）。
 */
function openBackfill(a: { id: number; title: string }, existing?: PublishRecordRow): void {
  editing.value = { id: a.id, title: a.title, existing: existing ?? null }
  if (existing) {
    form.value = {
      platform: existing.platform,
      url: existing.url ?? '',
      publishedAt: existing.publishedAt ?? '',
      views: existing.views,
      likes: existing.likes,
      saves: existing.saves,
      shares: existing.shares,
      fans: existing.fans,
    }
  } else {
    form.value = {
      platform: 'wechat',
      url: '',
      publishedAt: '',
      views: null,
      likes: null,
      saves: null,
      shares: null,
      fans: null,
    }
  }
}

/** 提交回填。 */
async function submit(): Promise<void> {
  const a = editing.value
  if (!a) return
  submitting.value = true
  try {
    const ok = await pub.backfill({
      articleId: a.id,
      platform: form.value.platform,
      url: form.value.url.trim() === '' ? null : form.value.url.trim(),
      publishedAt: form.value.publishedAt.trim() === '' ? null : form.value.publishedAt.trim(),
      views: form.value.views ?? 0,
      likes: form.value.likes ?? 0,
      saves: form.value.saves ?? 0,
      shares: form.value.shares ?? 0,
      fans: form.value.fans ?? 0,
    })
    // **成功才提示**：失败时 `withToast` 已经弹过一句原因了，
    // 再弹一句「已回填」是撒谎。
    if (ok) {
      toastSuccess('已回填发布数据')
      editing.value = null
    }
  } finally {
    submitting.value = false
  }
}

/** 平台的中文名。 */
function platformName(p: Platform): string {
  return PLATFORM_LABELS[p] ?? p
}

/** 切人设。 */
function onIpChange(value: string | number | null): void {
  if (value == null) return
  // **只改「在看谁」，不动人设配置页的草稿**：
  // 这里换人设是「我要看这个人设的发布记录」，不是「我要编辑它」。
  ip.view(Number(value))
  // **自己拉，不用 watcher**：watcher 在 `ensureSelected()` 改了
  // `currentId` 时也会触发，那就会在挂载时白白发两次请求
  // （store 的序号守卫会让先发的那次作废，结果不会写错，只是白费）。
  // **挂载之后只有这里改 `currentId`**，所以不必 watch。
  void reload()
}

/** 重新拉。 */
async function reload(): Promise<void> {
  if (currentIpId.value == null) {
    // **没人选中就把列表清空**：否则界面上没有任何筛选条件，
    // 内容却还是上一个人设的记录——用户会以为那是自己的。
    pub.clear()
    return
  }
  await pub.load(currentIpId.value)
}

/**
 * 刷新：人设列表与发布数据都重拉。
 *
 * **人设列表也要重拉**：人设列表读失败时，空状态说的是
 * 「读取人设列表失败，请点「刷新」重试」——
 * 那这个「刷新」就必须真的能刷到它。
 */
async function refreshAll(): Promise<void> {
  await ip.loadIps()
  ipsLoaded.value = true
  await reload()
}

onMounted(async () => {
  await ip.loadIps()
  ipsLoaded.value = true
  // **不要无条件选默认人设**：`ips[0]` 是最早建的那个。
  // `ensureSelected()` 只在「一个都没选」或「选中的已不存在」时才挑默认项。
  await ip.ensureSelected()
  await reload()
})
</script>

<template>
  <n-space vertical size="large">
    <n-card title="发布管理" :bordered="false">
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
          <n-button size="small" :loading="pub.loading" @click="refreshAll()">刷新</n-button>
        </n-space>
      </template>

      <n-space vertical size="medium">
        <!--
          **待发布清单**：状态是「已批准」的文章。
          它们是**能回填**的那些——后端接受「已批准」或「已发布」的文章
          （回填是更新，同一篇可以再回填改数），
          草稿回填会被拒（状态机一步只走一格）。
        -->
        <n-card title="待发布" size="small">
          <n-space vertical size="small">
            <n-card
              v-for="a in pub.pending"
              :key="a.id"
              size="small"
              :title="a.title"
            >
              <template #header-extra>
                <n-space align="center">
                  <n-tag type="info" size="small">{{ ARTICLE_STATUS_LABELS[a.status] }}</n-tag>
                  <n-button size="small" type="primary" @click="openBackfill(a)">
                    回填数据
                  </n-button>
                </n-space>
              </template>
            </n-card>
          </n-space>
          <!--
            **刷新失败要说出来**：store 在同一人设刷新失败时会**保留旧列表**，
            所以失败提示不能只挂在空状态上——列表非空时那句「读取失败」
            就看不见了，用户会把过期数据当成最新的。
            **只在列表非空时挂**：列表空的时候，下面那个空状态已经说了
            「读取失败，请点「刷新」重试」，两处都说就重复了。
          -->
          <n-alert
            v-if="pub.pendingFailed && pub.pending.length > 0"
            type="error"
            size="small"
            :show-icon="false"
          >
            待发布清单读取失败，下面这份可能不是最新的，请点「刷新」重试
          </n-alert>
          <n-empty
            v-if="pub.pending.length === 0"
            :description="pendingEmptyDescription"
            size="small"
          />
        </n-card>

        <!--
          **发布记录**：已经回填过的。
          **连着文章标题**——光有 id 没人认得出是哪篇。
        -->
        <n-card title="发布记录" size="small">
          <n-space vertical size="small">
            <n-card
              v-for="r in pub.visibleRecords"
              :key="r.id"
              size="small"
              :title="r.articleTitle"
            >
              <template #header-extra>
                <n-space align="center">
                  <n-tag size="small">{{ platformName(r.platform) }}</n-tag>
                  <n-tag :type="articleStatusTagType(r.articleStatus)" size="small">{{ ARTICLE_STATUS_LABELS[r.articleStatus] }}</n-tag>
                  <!--
                    **「改数」**：填错了要能改。
                    后端 `domain/publish_record.rs` **放行**「已发布」的文章再回填
                    （它自己的注释写着：只认「已批准」的话，
                    回填这个功能一辈子只能用一次）。
                    所以已发布的记录也要能再开一次回填弹窗。
                  -->
                  <n-button
                    size="small"
                    @click="openBackfill({ id: r.articleId, title: r.articleTitle }, r)"
                  >
                    改数
                  </n-button>
                </n-space>
              </template>
              <n-space vertical size="small">
                <n-text depth="3" style="font-size: 12px">
                  发布 {{ r.publishedAt ?? '—' }}　抓回 {{ r.fetchedAt ?? '—' }}
                </n-text>
                <n-text style="font-size: 12px">
                  阅读 {{ r.views }}　点赞 {{ r.likes }}　收藏 {{ r.saves }}
                  转发 {{ r.shares }}　涨粉 {{ r.fans }}
                </n-text>
                <n-text v-if="r.url" style="font-size: 12px">
                  {{ r.url }}
                </n-text>
              </n-space>
            </n-card>
          </n-space>
          <!--
            **刷新失败要说出来**（与上面那条同一口径）：
            store 在同一人设刷新失败时**保留旧列表**，
            列表非空时那句「读取失败」就看不见了。
          -->
          <n-alert
            v-if="pub.failed && pub.visibleRecords.length > 0"
            type="error"
            size="small"
            :show-icon="false"
          >
            发布记录读取失败，下面这份可能不是最新的，请点「刷新」重试
          </n-alert>
          <n-empty v-if="pub.visibleRecords.length === 0" :description="emptyDescription" />
        </n-card>
      </n-space>
    </n-card>

    <!--
      **回填表单**。
      **弹窗而不是内嵌表单**：回填是**低频**动作，
      把 8 个字段常驻在页面上会把「发布记录」这条主线挤没了。
    -->
    <n-modal
      :show="editing !== null"
      preset="card"
      :title="editing ? `回填：${editing.title}` : '回填'"
      style="width: 420px"
      @update:show="onModalShow"
    >
      <n-space vertical size="small">
        <!--
          **改数模式要说清两件事**：
          平台是那条记录的标识（后端唯一键是 `(article_id, platform)`），
          换平台就是**另起一条**；
          以及「数值留空按 0 记」——后端就是这么存的。
        -->
        <n-alert v-if="editing?.existing" type="info" size="small" :show-icon="false">
          改的是这一条记录。平台是它的标识，换成别的平台就是另起一条。
        </n-alert>
        <n-text depth="3" style="font-size: 12px">数值没填的按 0 记。</n-text>
        <n-select
          :value="form.platform"
          :options="platformOptions"
          placeholder="平台"
          @update:value="onPlatformChange"
        />
        <n-input v-model:value="form.url" placeholder="平台上的文章链接" size="small" />
        <n-input v-model:value="form.publishedAt" placeholder="发布时间，如 2026-12-20 10:00:00" size="small" />
        <n-space>
          <n-input-number v-model:value="form.views" placeholder="阅读" size="small" :min="0" />
          <n-input-number v-model:value="form.likes" placeholder="点赞" size="small" :min="0" />
        </n-space>
        <n-space>
          <n-input-number v-model:value="form.saves" placeholder="收藏" size="small" :min="0" />
          <n-input-number v-model:value="form.shares" placeholder="转发" size="small" :min="0" />
        </n-space>
        <n-input-number v-model:value="form.fans" placeholder="涨粉" size="small" :min="0" />
        <n-space justify="end">
          <n-button size="small" @click="closeBackfill()">取消</n-button>
          <n-button size="small" type="primary" :loading="submitting" @click="submit">
            回填
          </n-button>
        </n-space>
      </n-space>
    </n-modal>
  </n-space>
</template>
```

- [ ] **Step 6：两个 store 的失败标记（「不知道」不等于「没有」）**

**为什么有这一步**：页面首帧时 `ip.ips` 还没拉回来、`pub.loading` 还是 `false`
（`load()` 还没被调用）——于是第一次打开这个页面，界面**先显示**
「还没有人设」（明明有人设，只是还没读到）或「还没有发布记录」
（**一次请求都还没发**）。那是拿「不知道」说成「没有」。

**(a) `src/stores/publish.ts`：加 `loaded`**

- Modify: `src/stores/publish.ts`

```ts
  /**
   * **已经完整跑过一次读取**（成功或失败都算）。
   *
   * **用来区分「还没读」与「读了是空的」**：
   * 界面在第一次请求回来之前说「还没有发布记录」，
   * 那是在断言「从来没有过发布记录」。
   */
  const loaded = ref(false)
```

- 在 `load()` 的**序号守卫之后**（`if (seq !== recordsSeq) return` 的下一行）置位：

```ts
      // **只有最后一次请求能写列表**。
      if (seq !== recordsSeq) return
      // **读过了**（成功或失败都算）：界面据此说「正在读取…」还是「没有」。
      loaded.value = true
```

- 在 `clear()` 里一并复位：

```ts
    // **「读过」也要复位**：清空之后界面回到「还没读」的状态。
    loaded.value = false
```

- return 里加上 `loaded`。

**(b) `src/stores/ip.ts`：加 `failed`**

- Modify: `src/stores/ip.ts`

```ts
  /**
   * **上一次读取人设列表失败**。
   *
   * **「不知道」不等于「没有」**：读失败时列表可能一条都没读到，
   * 界面若还说「还没有人设」，那是在断言「从来没有过人设」。
   * 做法与 `src/stores/task.ts` 的 `failed` 同一口径。
   */
  const failed = ref(false)
```

`loadIps()` 改成：

```ts
  /** 拉取人设列表。 */
  async function loadIps(): Promise<void> {
    const list = await withToast(listIps(), '读取人设列表')
    if (list) {
      ips.value = list
      failed.value = false
    } else {
      failed.value = true
    }
  }
```

return 里加上 `failed`。

**(c) 两条新用例**

- Modify: `src/stores/__tests__/publish.test.ts`

```ts
  /**
   * **读之前 `loaded` 是 `false`**。
   *
   * **「不知道」不等于「没有」**：界面在第一次请求回来之前说
   * 「还没有发布记录」，那是在断言「从来没有过发布记录」。
   * 这个标记就是用来分开那两种情况的。
   */
  it('读之前 loaded 是 false', () => {
    const store = usePublishStore()

    expect(store.loaded).toBe(false)
  })

  /**
   * **读成功之后 `loaded` 是 `true`**：这时界面可以说「还没有发布记录」了——
   * 它确实读完了，读回来的是空的。
   */
  it('读成功之后 loaded 是 true', async () => {
    api.listPublishRecords.mockResolvedValue([])
    api.listArticles.mockResolvedValue([])
    const store = usePublishStore()

    await store.load(3)

    expect(store.loaded).toBe(true)
  })

  /**
   * **读失败之后 `loaded` 也是 `true`**。
   *
   * **失败也算「读过了」**：不置的话，界面会永远说「正在读取…」——
   * 而那一轮早就结束了，只是失败了。
   * 失败时界面该说的是「读取失败，请点「刷新」重试」（`failed` 那一套）。
   */
  it('读失败之后 loaded 也是 true', async () => {
    api.listPublishRecords.mockRejectedValue(new Error('boom'))
    api.listArticles.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()

    await store.load(3)

    expect(store.loaded).toBe(true)
    expect(store.failed).toBe(true)
  })

  /**
   * **`clear()` 之后 `loaded` 回到 `false`**。
   *
   * 清空 = 「没人选中人设」，这时界面回到「还没读」的状态：
   * 说「还没有发布记录」是在断言「从来没有过」——
   * 而真相只是这一次没读。
   */
  it('清空之后 loaded 回到 false', async () => {
    api.listPublishRecords.mockResolvedValue([aRecord()])
    api.listArticles.mockResolvedValue([anArticle()])
    const store = usePublishStore()
    await store.load(3)
    expect(store.loaded).toBe(true)

    store.clear()

    expect(store.loaded).toBe(false)
  })
```

- Modify: `src/stores/__tests__/ip.test.ts`

```ts
  /**
   * **读人设列表失败要单独记一笔**：`failed` 为真。
   *
   * **「不知道」不等于「没有」**：读失败时列表可能一条都没读到，
   * 界面若还说「还没有人设」，那是在断言「从来没有过人设」。
   * 做法与 `src/stores/task.ts` 的 `failed` 同一口径。
   */
  it('读人设列表失败时 failed 是 true', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = useIpStore()

    await store.loadIps()

    expect(store.failed).toBe(true)
    expect(store.ips).toEqual([])
  })

  /**
   * **读成功之后 `failed` 要清掉**：上一次失败不代表现在还失败。
   */
  it('读成功之后 failed 清掉', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = useIpStore()
    await store.loadIps()
    expect(store.failed).toBe(true)

    listMock.mockResolvedValue([{ id: 1, name: '甲' }])
    await store.loadIps()

    expect(store.failed).toBe(false)
    expect(store.ips).toHaveLength(1)
  })
```

> **`ip.test.ts` 的 mock 要与真的 `withToast` 同语义**：失败时返回 `null`，
> 而不是让整个 promise 直接 reject——不然「读失败」那条路根本走不到，
> `failed` 无从测起。

- [ ] **Step 7：跑门禁**

```bash
pnpm exec vue-tsc --noEmit
pnpm test
```

- [ ] **Step 8：变异验证**

**前端这一层没有 Rust 那种「改坏生产代码」的活靶子**，
但仍有三条可验的：

1. 把 `src/pages/Tasks.vue` 的 `POLL_MS` 改成 `0`（疯狂轮询）→ **人工检查**：
   `pnpm test` 仍绿（说明前端没有测轮询），
   **但要说明白这一点**：轮询间隔没有被测试覆盖，
   这是一条**已知的覆盖缺口**，在 Task 13 的登记里写上。
   **不许**为了「有测试」而写组件测试（全局约定：不许写组件测试）。
2. 把 `src/stores/task.ts` 的 `cancelled: '已取消'` 删掉 →
   `statusLabel('cancelled')` 会退回机器名 `'cancelled'`，
   **在 `src/stores/__tests__/task.test.ts` 里加一条断言**（见下），
   改坏后那条必须**红**。
3. 把 `src/stores/publish.ts` 的 `loaded.value = true` 删掉 →
   Step 6(c) 那几条 `loaded` 的用例必须**红**。
4. 把 `src/stores/ip.ts` 的 `failed.value = true` 删掉 →
   Step 6(c) 那两条 `failed` 的用例必须**红**。

> **每次变异都用 `cp` 备份还原**（**不许 `git checkout --`**，
> 工作区可能有未提交的其他改动）；**不许删断言**让测试变绿。

**加那条断言**（`src/stores/__tests__/task.test.ts` 的 `describe` 里）：

- Modify: `src/stores/__tests__/task.test.ts`

```ts
  /**
   * **「已取消」的中文名**：用户自己点的取消**不是失败**——
   * 显示成红色「失败」是误导（终审 P1-9）。
   */
  it('取消翻成「已取消」而不是「失败」', () => {
    const store = useTaskStore()

    expect(store.statusLabel('cancelled')).toBe('已取消')
    expect(store.statusLabel('cancelled')).not.toBe('失败')
  })
```

- [ ] **Step 9：提交**

```bash
git add src/pages/Publish.vue src/pages/Studio.vue src/pages/Tasks.vue src/stores/task.ts src/stores/article.ts src/stores/publish.ts src/stores/ip.ts src/types/models.ts src/stores/__tests__/task.test.ts src/stores/__tests__/publish.test.ts src/stores/__tests__/ip.test.ts
git commit -m "feat(publish): 发布管理页做成真的；创作台加批准按钮；任务中心每 5 秒轮询且区分已取消"
```

---

## Task 12：前端小修——死代码与用例名

**Files:**
- Modify: `src/stores/article.ts`
- Modify: `src/stores/variant.ts`
- Modify: `src/stores/__tests__/article.test.ts`

**主题**：终审 P2-17。

**两件事**：

1. **`listening === mine` 守卫是死代码**——代码自己的注释就写着
   「这行恒为 false，是纵深检查」。删掉它（**只删「作废」分支里那一行**）。
2. **用例名不副实**——`article.test.ts` 里那条名叫
   「早先那次订阅**失败**时，不许把后来那次的订阅缓存冲掉」，
   实际走的是**作废**分支（`stopListening()` 先跑，失败分支根本没进）。

- [ ] **Step 1：删掉死守卫**

`src/stores/article.ts` 的 `ensureListening` 里，**作废分支**：

- Modify: `src/stores/article.ts`

```ts
        if (gen !== listenGeneration) {
          for (const u of unsubs) u()
          // **这行恒为 false，是纵深检查**：作废分支只可能在 `stopListening()`
          // 之后到达（`listenGeneration` 只在那里 bump），而 `stopListening()`
          // 末尾已经把 `listening` 清成 null 了。
          // 万一将来别处 bump 了 `listenGeneration` 却没清缓存，这行能兜住。
          if (listening === mine) listening = null
          return false
        }
```

改成（**删掉那行与它的注释**）：

```ts
        if (gen !== listenGeneration) {
          for (const u of unsubs) u()
          // **这里不需要清 `listening`**：作废分支只可能在 `stopListening()`
          // 之后到达（`listenGeneration` 只在那里 bump），而 `stopListening()`
          // 末尾已经把 `listening` 清成 null 了——
          // 此刻它要么是 **null**（清掉之后还没人重订），要么是**后来那次**的
          // promise；两种情况都不是自己那个。
          // 所以原先那行 `listening === mine` 恒为 false，是**恒假的死代码**（终审 P2-17）。
          return false
        }
```

**`src/stores/variant.ts` 里同样那一处**（结构一样）：

- Modify: `src/stores/variant.ts`

```ts
        if (gen !== listenGeneration) {
          for (const u of unsubs) u()
          // **这里不需要清 `listening`**：与 `stores/article.ts` 同一道理——
          // `listenGeneration` 只在 `stopListening()` 里 bump，而那里末尾会把
          // `listening` 清成 null；此刻它要么是 **null**（清掉之后还没人重订），
          // 要么是**后来那次**的 promise，两种情况都不是自己那个。
          // 所以原先那行 `listening === mine` 恒为 false（终审 P2-17）。
          return false
        }
```

**顺带把「bump 必须与清缓存成对」这条约束落到 bump 点上**（复审加的）：

`src/stores/article.ts` 的 `stopListening()`：

- Modify: `src/stores/article.ts`

```ts
  function stopListening(): void {
    // **bump 必须与 `listening = null` 成对**：作废分支不再兜底
    // （终审 P2-17 已把那行恒假的守卫删了）——
    // 只 bump 不清缓存、且**若 bump 时那次订阅还在途**的话，
    // `listening` 里会留着一个已经 resolve(false) 的 promise，
    // 之后每次 `ensureListening()` 都 `await` 它、恒返回 false，
    // 用户再点「生成」／「重写」**什么也不发生、连报错都没有**。
    listenGeneration += 1
```

`src/stores/variant.ts` 的 `stopListening()`：

- Modify: `src/stores/variant.ts`

```ts
  function stopListening(): void {
    // **bump 必须与 `listening = null` 成对**：作废分支不再兜底
    // （终审 P2-17 已把那行恒假的守卫删了）——
    // 只 bump 不清缓存、且**若 bump 时那次订阅还在途**的话，
    // `listening` 里会留着一个已经 resolve(false) 的 promise，
    // 之后每次 `ensureListening()` 都 `await` 它、恒返回 false，
    // 用户再点「改写」**什么也不发生、连报错都没有**。
    listenGeneration += 1
```

**为什么**：删掉那行恒假的守卫之后，「作废分支不再兜底」这件事**只写在作废分支里**——
将来有人新增一处 bump 却忘了清 `listening`，症状是「用户再点「生成」什么也不发生、
连报错都没有」，而那条说明在作废分支里，**读它的人未必会想到自己正要写的那处 bump**。
把约束落到 bump 点上，才是对着「要写新代码的人」说话。

**失败分支里的那一行**（`if (results.some(...))` 那个分支里的
`if (listening === mine) listening = null`）**不许删**——那一行是**活的**：
它防的是「失败分支把后来那次的缓存冲掉」，而
`article.test.ts:837` 那条用例正守着它。

- [ ] **Step 2：把用例改成它实际守的那条路径**

- Modify: `src/stores/__tests__/article.test.ts`

`src/stores/__tests__/article.test.ts` 里那条用例（现在在 1074 行附近）：

**用例名**从

```ts
  it('早先那次订阅失败时，不许把后来那次的订阅缓存冲掉', async () => {
```

改成

```ts
  it('早先那次订阅作废时，不许把后来那次的订阅缓存冲掉', async () => {
```

**文档注释**也要跟着改（**名字与注释要一致**，不然还是「名不副实」）：

```ts
  /**
   * **早先那次订阅作废时，不许把后来那次的订阅缓存冲掉。**
   *
   * `listening` 缓存的是「在途的订阅动作」。**失败分支**原来**无条件**把它置 null
   * （早先是裸的 `listening = null`，后来才加上「只有自己仍是当前那一次」的守卫），
   * 而它并不知道此刻 `listening` 里装的已经不是自己那个 promise 了。
   * 作废分支里那行 `listening === mine` 是从失败分支抄过来的，
   * 在那边是**活的**、在这边是**恒假的**。
   *
   * 后果：后来那次（在途的）订阅被冲掉 → 再点一次「生成」就**又订一遍** →
   * 两套监听器同时活着 → 同一条流式分片被两个 handler 各拼一次 → **正文变成双份**。
   *
   * **这条用例走的是「作废」分支**：第 0 次订阅在途时页面卸载了
   * （`stopListening()` 先跑，`listenGeneration` 被 bump），
   * 它 resolve 时走的是作废分支——**不是**失败分支。
   * 失败分支（订阅真的抛错）由另一条用例
   * 「三个事件里有一个订阅失败时，已经装上的那两个要退掉，并且还能重试」守着。
   *
   * **断言的是 `onEvent` 的调用次数**：订了几遍是这件事唯一能观测到的后果，
   * 只断言「结果对不对」是**杀不掉**这个变异的。
   */
```

**断言一个字不改**——它守的就是「作废分支不许冲掉后来那次的缓存」。

**用例体里那行内联注释要改**（复审加的）：原来写「第 0 次里「ready」那个订阅会失败」，
与上面「走的是作废分支——**不是**失败分支」并列摆着像自相矛盾——
两句都真，但要点明那个失败是**故意的**：

```ts
    // **三次订阅尝试**，各自一道闸门。
    // 第 0 次里「ready」那个订阅**故意**失败——这一路同时踩「失败」与「作废」，
    // 但走的是**作废**分支（作废判定排在失败判定前面）。
```

- [ ] **Step 3：跑门禁 + 变异验证**

```bash
pnpm exec vue-tsc --noEmit
pnpm test
```

**变异验证**（两条）：

1. 把**失败分支**里的 `if (listening === mine) listening = null` 删掉 →
   「三个事件里有一个订阅失败时…」那条必须**红**。
2. 把**作废分支**里的 `if (listening === mine) listening = null` 加回去 →
   **必须全绿**（它是死代码，加回去不改变任何行为）。
   **这一条是「确认它确实是死的」的证据**——
   加回去还绿，就说明那行本来就没起任何作用。

**用 `cp` 备份还原，`diff` 逐字一致，不许 `git checkout --`，不许删断言。**

- [ ] **Step 4：提交**

```bash
git add src/stores/article.ts src/stores/variant.ts src/stores/__tests__/article.test.ts
git commit -m "refactor(frontend): 删掉作废分支里恒假的 listening 守卫；用例名改成它实际守的路径"
```

---

## Task 13：验收——门禁 + 真机 + 更新总览与推迟项登记

**Files:**
- Modify: `docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md`（切片表 + 推迟项登记）
- Modify: `docs/superpowers/plans/2026-12-10-s5-publish-record.md`（本计划书的收尾段）

**主题**：把这一片切**验收**掉——门禁全绿、真机上跑通一遍、
总览计划与推迟项登记**对得上**。

- [ ] **Step 1：后端门禁**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test -j 1
cd src-tauri && cargo clippy --all-targets -j 1 -- -D warnings
```

**退出码必须都是 0。** 记下 `cargo test` 的通过条数（Task 13 的报告里要写）。

- [ ] **Step 2：前端门禁**

```bash
pnpm exec vue-tsc --noEmit
pnpm test
```

**退出码必须都是 0。** 记下 `pnpm test` 的通过条数。

- [ ] **Step 3：计划文档同步检查**

```bash
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s5-publish-record.md --check
```

**退出码必须 0。**

- [ ] **Step 4：真机跑一遍**

```bash
pnpm dev
```

**要真看到的东西**（不是「启动没报错」）：

1. **发布管理页**（`/#/publish`）：
   - 能选人设；
   - 「待发布」区列出**已批准**的文章（没有就说「没有待发布的文章」，
     **不许**显示成一个空白页）；
   - 「发布记录」区在**没有记录时**显示空状态文案，而不是白板。
2. **创作台**（`/#/studio`）：
   - 文章列表里每篇**带状态标签**；
   - 草稿那篇能点「批准」，点完状态标签变成「已批准」。
3. **任务中心**（`/#/tasks`）：
   - 列表**每 5 秒自己刷新一次**（不用点「刷新」）；
   - 切到别的页面再切回来，列表照样在刷新；
   - 取消过的任务显示**黄色「已取消」**，不是红色「失败」。
4. **回填**（发布管理页）：
   - 对一篇「已批准」的文章点「回填数据」，填几个数字，提交；
   - 提示「已回填发布数据」；
   - 那篇从「待发布」消失，出现在「发布记录」里；
   - **回填同一篇第二次**：数值**被覆盖**（不是累加），记录**还是一条**。

**截图留档**（放进 `target_review/` 之外的正式位置，或在报告里描述）。

- [ ] **Step 5：更新总览计划书的切片表**

`docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md` 第 26 行那行：

```
| S5 | `2026-12-10-s5-publish-record.md` | 发布回填 + 状态流转 | draft→approved→published 全链路 | 未开始 |
```

把「未开始」改成「**已完成**」，并把「draft→approved→published 全链路」那一列
改成**实际做到了什么**：

```
| S5 | `2026-12-10-s5-publish-record.md` | 发布回填 + 状态流转 | draft→approved→published 全链路：批准命令、回填 upsert、发布记录列表、取消语义改 `cancelled`、任务中心 5 秒轮询 | 已完成 |
```

- [ ] **Step 6：更新推迟项登记**

同一份总览计划书的「推迟项登记」表里，**下面这几行的「挂在」列要改**：

| 项 | 改成 |
|---|---|
| `src-tauri/tests/**` 里仍有裸 SQL | **S5 已做** |
| `domain/<实体>.rs` 的测试里有裸 SQL（造坏数据用） | **S5 已做** |
| 终审 P1-7：已受理的取消可能仍保住结果 | **S5 已做** |
| 终审 P1-9：用户主动取消的任务在任务中心显示成红色「失败」 | **S5 已做** |
| 终审 P2-15：模型服务报错只给状态码 | **S5 已做** |
| 终审 P2-16：错误响应体原样进日志 | **S5 已做** |
| 终审 P2-17：`listening === mine` 守卫是死代码，用例名也不副实 | **S5 已做** |
| 终审 P2-20：`hasChinese` 抄了多份 | **S5 已做** |
| 终审 P2-21：任务中心不自动刷新 | **S5 已做**（策略：5 秒一次，只在页面可见时拉，组件卸载时停） |
| 终审 P2-23：正文末尾的 Markdown 硬换行会被 trim 掉 | **S5 已做（真凶在上游，所以改了两处）**：上游 `domain/generate.rs` 的 `split_title_content`（`raw.trim_end()` 与 `body.join("\n").trim()` → **只去换行、不动行尾空格**）与下游 `domain/rewrite.rs` 的 `parse_variant` / `to_markdown`（`trim_blank_edges`：只去首尾换行）。**新增端到端用例**：从**模型原始输出**一路走到**导出**，那处硬换行不许消失；另有一条上游用例单独钉住「拆标题与正文」那一步 |
| 平台改写写回时没有「文章已修改」的守卫 | **S5 已做**：写回事务里拿**发起时的快照**逐字比对**标题与正文**（`ArticleSnapshot`），对不上就拒绝写回并提示「文章已修改，请重新发起改写」。**不比 `updated_at`**——它只有秒级精度，同一秒里连按两次保存分不出来 |
| 命令层公共 helper 的归属 | **S5 已做** |
| 命令层分片闭包里的 id 传递没有护栏 | **S5 已做** |

**每一行都要把「处置要点」改成**实际做了什么**——
把原来那句「S5 要……」换掉，**别留着「S5 要」三个字**（那就是一份过期说明书）。

**终审 P2-22**（`Platform` 未知值兜底）**保持原样**——
本切片**没有扩平台**，那条依然挂着 S5，但处置要点要改成
「**S5 没有扩平台**，本切片不涉及；将来扩平台时再做」。

**终审 P2-24**（日志护栏把 crate 名硬编码成 `tracing`）**保持原样**——
本切片**没有改依赖名**。处置要点改成
「**S5 没有改依赖名**，本切片不涉及；改依赖名时必须同时改这条护栏」。

**新登记七条本切片**产生的推迟项**（写进同一张表）：

| 项 | 问题 | 挂在 | 处置要点 |
|---|---|---|---|
| 「只去首尾换行」这条规则**写了两遍**，将来会悄悄漂 | `domain/rewrite.rs` 的 `trim_blank_edges`（`domain/rewrite.rs:329`，`s.trim_start().trim_end_matches(['\r', '\n'])`）与 `domain/generate.rs` 的 `split_title_content` 里那句 `body.join("\n").trim_start().trim_end_matches(['\r', '\n'])`（`domain/generate.rs:289`）**语义完全相同**，而 `domain/rewrite.rs` 本来就 `use` 了 `domain/generate.rs`——将来改一处、另一处悄悄漂，是真会发生的漂 | **下一个动改写/生成路径的切片** | **本切片不许顺手重构**：那会把 `parse_variant` 与 `to_markdown` 两处调用一起牵动，扩围已经扩过一次（P2-23 的真凶在上游）。下个切片把这条规则收成**一个**定义（放在 `domain/generate.rs` 里导出，`domain/rewrite.rs` 直接调它），并让那两条硬换行用例继续守着它 |
| 选区改写路径上还有**同类**的 trim 在吃行尾空格 | `domain/generate.rs` 的 `extract_rewrite_body`（`domain/generate.rs:52`）→ `delimited_body(raw.trim())`，而 `delimited_body` 内部那句 `text[open + 3..close].trim()`（`domain/generate.rs:106`）——模型按 `<<< >>>` 协议输出时，那段正文的**行尾硬换行照样被吃掉**；兜底那条 `strip_leading_headings` 的 `kept.join("\n").trim_end()`（`domain/generate.rs:189`）也一样。**平台版本导出走的是 `split_title_content` + `parse_variant`（本切片已修）**，但**局部改写**回填进正文时，硬换行同样会被切掉——同一个 bug 类的另一条路径 | **下一个动选区改写的切片** | **本切片不许顺手扩**：改它要动局部改写的正文契约，扩围已经扩过一次。下个切片把这两处也改成「只去换行」，并补一条「从 `<<< >>>` 协议输出到回填正文」的端到端用例 |
| 任务中心的轮询间隔没有测试覆盖 | `src/pages/Tasks.vue` 的 `POLL_MS` 是组件里的常量，而全局约定是**不许写组件测试**（vitest 是 `environment: 'node'`，jsdom 在本机装不上）——所以「5 秒」这个数字只能靠人盯 | **下一个动任务中心页面的切片** | 把间隔与「页面可见才拉」这两条**抽成一个纯模块**（比如 `src/api/poll.ts`），那时用 node 环境的单测钉住它。本切片已经把它写成模块级的常量，改的时候顺手抽出去 |
| 发布记录的数值**抓回来**的时间只有一个 | `publish_record.fetched_at` 记的是「这批数据是什么时候写进去的」，没有「平台上的数据截止到什么时候」——用户填的 `published_at` 与它**不是一个意思** | **S6**（评论导入与数据抓取） | S6 做真正去平台抓数据时，加一列「平台侧的数据截止时间」 |
| 回填表单的**发布时间是自由文本** | 现在填的是 `2026-12-20 10:00:00` 这样的字符串，后端原样存——填错格式（`2026/12/20`）不会被拦，列表里会显示成一串怪东西 | **S6** | S6 接真实数据源时，后端改成 `DateTime` 解析 + 格式校验，填错就拒 |
| `JOB_GENERATE` / `JOB_REWRITE` / `BUDGET_USAGE_LABEL` 三个常量的归属 | 它们管的是**任务**（job 名）与**计数桶标签**，却住在 `commands/article.rs`（前两个）与 `commands/rewrite.rs`（`JOB_REWRITE`）——按 Task 8 立的依赖方向，常量该跟 `commands/job.rs` 住在一起 | **下一个动命令层依赖方向的切片** | 本切片**只搬函数、不搬常量**：搬常量要改 `tests/generate_pipeline.rs:321`（扫 `src/commands/**` 找 `create_generate_task(` 调用点、要求参数里有 `BUDGET_USAGE_LABEL`）与 `tests/stream_contract.rs:13`（跨语言 fixture 钉着 `JOB_REWRITE`）——那两处是**契约**，动它们要连前端一起看。下个切片把三个常量搬进 `commands/job.rs` 时，一并改那两处的 import |
| 平台版本的**两条事件通道**（中途分片 / 完成回执）带的 id 还没有「结构上不可能对不上」的保证 | Task 8 把两个 id 改成了**两种类型**（`TaskId` / `ArticleId`），所以**在拼 `VariantIds` 的调用点上**写反已经是编译错误；复审修正轮之后命令里**只构造了一份** `ids`——两个出口与 `RewriteInput` **同源**，回执载荷也由 `variant_ready_with(ids, …)` 从这份 `ids` 取。前端**两条通道都按 `article_id` 分流**（`src/stores/variant.ts:221` 的 `onChunk` 丢弃对不上的分片、`:243` 的 `applyReady` 丢掉对不上的回执），两边一旦真的对不上，界面**不报任何错**，只是卡片上什么都没有。**还剩两个缺口**：**(一)** `RewriteInput` 里那份 `ids` 被换成另一个值，**没有任何测试会红**（**实测**：换成 `TaskId(999)`，全套测试仍然全绿）；**(二)** 命令边界上那次「裸 `i64` → 新类型」的转换（`let task_id = TaskId(task_id); let article_id = ArticleId(article_id);`）**只挡得住两个同时对调**（那样第二个会类型不匹配、编译不过），**只对调其中一个编译器照样放行**（包进去的仍然是裸 `i64`）——这一段目前也没有测试会红 | **下一个动平台改写任务体签名的切片** | 两个出口与回执载荷已经**同源**（命令里只有一份 `ids`），剩下的两个缺口这样补：**(一)** 把命令里「塞进 `RewriteInput` 的那份」与「出口拿到的那份」收成**同一个来源**——要么把两个 sink 改成由 `run_rewrite_job` 从 `input.ids` 里自己造（命令只交出「怎么发事件」的闭包，命令里就**再也没有第二份 id** 可写），代价是 `run_rewrite_job` 的两个形参从「造好的 sink」变成「发事件的闭包」，`commands/rewrite.rs` 的 `mod tests` 里两个 helper（`sinks` / `chunk_recorder`）与三处调用点跟着改；**(二)** 把命令边界上那次「裸 `i64` → 新类型」的转换也收成**一个**有名字的函数 `variant_ids(task_id, article_id, platform) -> VariantIds`，并补一条单测钉住它（断言它返回的 `task_id` / `article_id` 各自对得上），或者让 `TaskId` / `ArticleId` **在命令边界上就用起来**（命令边界上不再有裸 `i64` 中间态）——只对调其中一个时，编译器才拦得住。**这两条都没做**——它们要么改任务体签名，要么改命令边界的类型，不该塞进一个「纯搬家」的切片里混着改

- [ ] **Step 7：写一份收尾报告**

在 `docs/superpowers/plans/2026-12-10-s5-publish-record.md` 末尾追加一段：

```markdown
---

## 收尾报告

- **门禁**：`cargo test` 通过 N 条；`cargo clippy --all-targets -j 1 -- -D warnings` 退出码 0；
  `pnpm exec vue-tsc --noEmit` 退出码 0；`pnpm test` 通过 M 条；
  `python tools/sync_plan_code.py … --check` 退出码 0。
- **真机**：发布管理页 / 创作台 / 任务中心三处都按上面第 4 步的清单走了一遍，
  结果是（照实写，不要写「一切正常」）。
- **推迟项**：登记处更新了 13 行「S5 已做」，新增 7 条本切片的推迟项。
- **未做的**：照实列出（例如覆盖缺口、前端没有组件测试）。
```

**「照实写」是这一段的要求**——写「一切正常」等于什么都没说。

- [ ] **Step 8：提交**

```bash
git add docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md docs/superpowers/plans/2026-12-10-s5-publish-record.md
git commit -m "docs: S5 收尾——更新总览切片表与推迟项登记，附验收报告"
```

- [ ] **Step 9：收尾**

跑 `superpowers:finishing-a-development-branch`：
先跑一遍测试确认全绿，再把选项摆给用户（**合并 / 开 PR / 保留 / 丢弃**）。

**不许自动合并**——那是用户的决定。

---

## 收尾报告

- **门禁**（2026-12-21 复跑）：
  - `cargo test -j 1`：**630 通过 / 0 失败**（16 个测试目标：lib 单测 562 + 集成测试 68；doctest 0）。
  - `cargo clippy --all-targets -j 1 -- -D warnings`：退出码 **0**。
  - `pnpm exec vue-tsc --noEmit`：退出码 **0**。
  - `pnpm test`：**12 个文件 / 229 条通过**。
  - `python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s5-publish-record.md --check`：退出码 **0**。
  - **非阻塞的已知警告**：`cargo` 报 `unused dependency 'tokio-cron-scheduler'`（`src-tauri/Cargo.toml:36`）——
    S2 就有的那条，调度器要到 S9 才用上，本切片没动它。

- **真机**（Tauri 2 桌面端，用 WebView2 的远程调试端口 9222 + CDP 探针驱动**真实界面**；
  模型端是本机临时起的**假 OpenAI 兼容服务** `127.0.0.1:18080`，**不是真实模型**；
  截图落在 `target/`，那目录被 gitignore，没入库）：
  1. **发布管理页**：能选人设；没有待发布文章时显示「没有待发布的文章。先在创作台把文章批准。」——
     **不是空白页**；发布记录区在没有记录时同样有文案。
  2. **创作台**：文章列表里每篇带状态标签（草稿那篇是「草稿」）；点「批准」后标签变成「已批准」，
     批准按钮随即变灰（disabled），提示「已批准」。
  3. **任务中心**：**每 5.02 秒**自动来一次 `list_task_runs`（这是拿 Network 事件量的**实测间隔**，
     不是眼看）；切到别的页面 11 秒内**零请求**，切回来又恢复；取消过的那条任务是
     **黄色「已取消」**（`rgb(240,160,32)`），不是红色「失败」（成功是绿 `rgb(24,160,88)`）。
  4. **回填**：给一篇「已批准」的文章点「回填数据」→ 填链接、发布时间与五个数字 → 提交 →
     提示「已回填发布数据」；那篇从「待发布」消失，出现在「发布记录」里（平台 `公众号`）。
  5. **回填同一篇第二次**（点「改数」）：表单**预填**了上一次的五个数字；改成另一组数字
     （阅读 999 / 点赞 888 / 收藏 777 / 转发 666 / 涨粉 555）提交后，记录里是**新数字**、
     **旧数字（111 等）一个不剩**，**记录仍然只有一条**（页面上只有一个「抓回」）；
     发布时间保持不变，「抓回」时间被刷新成新的。
  - 全程 **0 条 console error/warning、0 个 HTTP ≥ 400**。
  - **一处措辞观察（不算缺陷，但记下来）**：「改数」提交后的提示语与首次回填**共用**一句
    「已回填发布数据」，没有区分「新建」与「修改」。

- **推迟项**：总览计划书的登记表里 **13 行改成「S5 已做」**（处置要点全部重写成**实际做了什么**，
  没有留下「S5 要……」这种过期说明书）；**P2-22 / P2-24 两行按原样保留**（仍挂着 S5），
  只把处置要点改成「S5 没有扩平台」/「S5 没有改依赖名，本切片不涉及」；
  **新增 7 条**本切片产生的推迟项（trim 规则写两遍、选区改写同类 trim、轮询间隔无测试覆盖、
  `fetched_at` 只有一个时间、发布时间是自由文本、三个常量的归属、两条事件通道的 id 还差两个保证）。

- **未做的 / 已知缺口**（照实列）：
  1. **取消的窄窗口**：从文章插库到任务行变成终态之间，任务行还是「执行中」，
     那段时间里取消仍会被受理而文章已经落库。本切片把检查点挪到了「问与写之间只剩一次 INSERT」，
     那个窗口没补。
  2. **trim 规则写了两遍**（`domain/rewrite.rs` 的 `trim_blank_edges` 与 `domain/generate.rs` 的
     `split_title_content`），且**选区改写那条路径**上还有同类 trim 在吃行尾空格——
     同一个 bug 类的另一条路径没修。
  3. **轮询间隔（5 秒）没有测试覆盖**：全局约定不许写组件测试（vitest 是 node 环境），
     这个数字只能靠真机量。
  4. **命令层分片闭包的 id 还差两个保证**：命令里塞进 `RewriteInput` 的那份 id 被换成另一个值，
     没有测试会红；命令边界上「裸 `i64` → 新类型」那次转换只挡得住两个 id **同时**对调。
  5. **三个常量没跟着搬家**（`JOB_GENERATE` / `JOB_REWRITE` / `BUDGET_USAGE_LABEL`）：
     搬它们要动 `tests/generate_pipeline.rs` 与 `tests/stream_contract.rs` 两处契约。
  6. **回填的发布时间是自由文本**：填 `2026/12/20` 不会被拦，列表里会显示成一串怪东西。
  7. **发布记录只有一个时间**（`fetched_at`），没有「平台侧的数据截止时间」。
  8. **真机用的是假模型服务**：真实模型的输出格式没有被本切片验过（S4 遗留的同一件事）。
  9. **前端没有组件测试**：轮询间隔、标签颜色、弹窗预填这些只有真机这一条路。

---
