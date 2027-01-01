# S8 数据看板 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把一段时间里的发布数据按**平台**、**日期**、**文章**三个维度聚合成一屏看板：平台对比柱状图、每日趋势折线、爆款 Top / 扑街 Bottom 清单、发布与互动的合计。验收：**页面上每一张图与每一行数字都来自库里真实的数据**（发布记录 × 平台侧回填 × 评论），**换人设、换周期、数字就跟着换**。

**Architecture:** 沿用四层单向依赖（渲染层 → 命令层 → 领域层 → 基础层）。领域层新增两个模块：`domain/period.rs`（周期文本的公共件：从 `domain/feedback.rs` 里抽出来）与 `domain/dashboard.rs`（看板聚合，SQL 全在这里）；命令层新增 `commands/dashboard.rs`（1 个命令 `get_dashboard`）。**表结构不动**——`001_init.sql:114-115` 里那句 `CREATE INDEX idx_publish_platform_time ON publish_record(platform, published_at);` 的注释原文就是「看板 S8 需要「按平台 + 时间段」统计」，**索引已经在了，不写迁移**。前端新增 `src/components/ChartCanvas.vue`（ECharts 6.1.0 的薄封装）、`src/charts/theme.ts`（统一色板）、`src/stores/dashboard.ts`、重写 `src/pages/Dashboard.vue`（现在是 9 行占位）。

**Tech Stack:** Rust 2024（rusqlite 0.43 + r2d2 0.8、chrono 0.4）+ Tauri 2.13；Vue 3.5 + TS 6 + Naive UI 2.45 + Pinia 4 + **ECharts 6.1.0（`package.json` 里已有，node_modules 里已装）** + vitest 5.1（`environment: 'node'`，**不写组件测试**）。**本切片不新增任何依赖**（`echarts` 已在 `package.json` 里；**不装 `vue-echarts`**）。

---

## 一、本切片已定的决策（不要再讨论，也不要改）

| 决策 | 结论 |
|---|---|
| 表结构 | **不动**。`001_init.sql:114-115` 已有 `CREATE INDEX idx_publish_platform_time ON publish_record(platform, published_at);`（注释原文：「看板 S8 需要「按平台 + 时间段」统计」）。**不写迁移**，**不改 `infra/db.rs` 的 `MIGRATIONS`** |
| 命令 | `get_dashboard(ip_id, period) -> Dashboard`。名字与参数是设计文档 §6 的 IPC 表定好的，**不许改** |
| 看板的**周期**口径 | **一段日期区间**，写成 `YYYY-MM-DD~YYYY-MM-DD`（例：`2026-12-18~2026-12-24`）。**与 S7 复盘同一套文本、同一套校验** |
| 看板的**默认周期** | **最近 30 天**（含今天）。复盘默认 7 天是「刚发的那批」，看板要看趋势——7 天看不出形状。**不传 `period` 就是 30 天** |
| 周期文本的公共件 | **抽成 `domain/period.rs`**（`parse_period(label, text)` / `format_period` / `recent_period(days)`）。`domain/feedback.rs` 改成调用它——**复盘的六条错误文案一个字都不变**（`label` 传「复盘」）。**为什么不直接复用 `feedback::parse_period`**：那样看板页会弹出「复盘周期的格式不对」，用户在看板页看到「复盘」两个字会以为走错页面了 |
| 周期里算哪些记录 | 按 `publish_record.published_at` 的**日期部分**落在区间内（`substr(published_at,1,10) BETWEEN 起 AND 止`）。**用日期部分而不是整串比较**：整串比较时 `2026-12-24 10:00:00 > '2026-12-24'`，**区间最后一天会被整段漏掉** |
| 没有发布时间的记录 | **不算进任何时间段**（与 S7 一致）：不知道哪天发的，就不能算进任何一段 |
| **「发布数」数的是什么** | **发布记录，不是文章**。同一篇文章发在四个平台上，那是**四次发布**——「发布了多少」是发布记录的事（与 `domain/feedback.rs` 的口径一致） |
| 评论数怎么算 | **单独一条 SQL**。把评论 JOIN 进主查询会**放大浏览量**——一条发布记录挂了几条评论，JOIN 之后它被复制成好几行，浏览量合计跟着翻倍。这个坑 `domain/feedback.rs` 里已经踩过一次，那里的注释就是成例 |
| 平台维度 | **四个平台都返回**（公众号、小红书、知乎、头条），**没有数据的平台也给 0**，**顺序固定**（`Platform::ALL` 的顺序）。柱状图上「知乎这一栏是空的」本身是信息；顺序固定是为了四根柱子每次都在同一个位置，用户不用每次重新找 |
| 趋势的日期桶 | 按 `substr(published_at,1,10)` 分组，**区间里的每一天都要出现**（没有发布记录的天补 0）。折线图上不能有洞——洞会被读成「那天断更了」，而补 0 的那天 `published` 是 0，说明那天**确实没有发布记录** |
| 趋势最多多少天 | **366 天**（一年）。超了**明确报错**，**不静默截断**——截断出来的曲线会让用户以为「这就是全部」。一个季度、一年都盖得住 |
| 爆款 / 扑街 | **按文章聚合**（一篇文章发在四个平台是四条发布记录，要**合计**，不是取最大的一条）。爆款 = 阅读数**降序**取前 5；扑街 = 阅读数**升序**取前 5。**排序键是阅读数**，评论数只展示、不参与排序；同阅读数时按 `article_id` 升序（**确定性**——不然两次读出来的顺序可能不同） |
| 爆款与扑街**可以重叠** | 区间里只有两三篇文章时，两份清单就是同一批文章。**这不是 bug**——总比为了「不重叠」而少给一条强 |
| 漏斗 | **后端不单独存**。漏斗的每一档就是 `totals` 里的一个数（发布 / 阅读 / 点赞 / 评论）——**前端直接用 `totals`**，不另存一份。后端再存一份就是**同一组数字存两遍**，迟早对不上 |
| 漏斗**不画比例条** | 阅读与点赞**差一个数量级**（几千 vs 几十）。按比例画条形，点赞与评论那两条会被压成看不见的一条线——**那图在骗人**。所以合计区是**四个数字格**（`n-statistic`），**标真实数字、千分位**，不画比例条、**不标转化率**（转化率在数据不支持的时候说出来就是谎） |
| 图表库 | **ECharts 6.1.0**（`package.json` 里已有，`node_modules` 里已装，**从来没被用过**）。**不装 `vue-echarts`**——自己写 `src/components/ChartCanvas.vue`（`echarts/core` 按需注册 + `init` + `setOption` + `ResizeObserver` + 卸载时 `dispose`）。**理由**：不新增依赖、包体可控（按需注册只打进柱状与折线）、行为全在自己手里 |
| 图表规范 | 设计文档 §7.2 说「按 `dataviz` skill 规范」，但**本机没装 `dataviz` skill**（`~/.claude/skills` 与插件缓存里都搜不到）→ **规范写进本计划书第二节**，实现者照着做 |
| 路由与菜单 | `/dashboard` 路由与侧边栏「数据看板」**已经存在**（`src/router/index.ts:16`、`src/layouts/AppShell.vue:20`）。**不用改**。`src/pages/Dashboard.vue` 是 9 行占位，**本切片重写它** |
| 前端 store | 新建 `src/stores/dashboard.ts`（设计文档 §7.2 列了 `dashboard` 这个 store）。**口径照 `src/stores/feedback.ts`**：`loaded` 在**序号检查之前**置真、**永不复位**（store 级），换人设立刻清空数据 |
| 五档状态 | 「还没有选中人设」→ 读取中 → 读取失败 → 正在读取… → 空。**从 `src/pages/Settings.vue` 里抽成 `src/utils/scopedState.ts`**——设置页与看板页的档位语义必须一致，手抄两份迟早漂 |
| 前端组件测试 | **不写**（全局约定：vitest 是 `environment: 'node'`，jsdom 在本机装不上）。界面**只能靠真机点** |

---

## 二、图表规范（`dataviz` skill 没装，规则写在这里）

设计文档 §7.2 写的是「图表：ECharts，按 `dataviz` skill 规范（统一色板、零基线、用标注少用网格线）」。**本机没有装那个 skill**（`~/.claude/skills` 与 `~/.claude/plugins/cache` 里都搜不到），所以那三条规矩在这里**展开成能照着做的细则**。

### 2.1 色板

**定性色（用来区分平台与系列）**——四个平台固定占一个颜色，**跨图不变**：

| 平台 | 颜色 | 色值 |
|---|---|---|
| 公众号 | 蓝 | `#4C78A8` |
| 小红书 | 橙 | `#F58518` |
| 知乎 | 绿 | `#54A24B` |
| 头条 | 红 | `#E45756` |

**为什么是这四个**：这是一套**分类色**（category palette），相邻两色在色相上分得开，色盲用户靠明度差也能分辨。**不许用「好看的渐变」或「按平台名取的色」**（比如小红书配粉红）——那样颜色就成了装饰，读图时没有信息。

**中性色**（文字与线）：

| 用途 | 色值 | 对比度 |
|---|---|---|
| 轴标签、次要文字 | `#5B6470` | 白底上约 5.9:1（**过 4.5:1**） |
| 横向网格线 | `#E6E8EB` | 浅灰细线，不抢数据 |
| 坐标轴线、零基线 | `#C8CCD2` | 比网格线深一档 |

**数字格式**：**千分位**（`toLocaleString('zh-CN')`）。阅读数常常上万，`10000` 比 `10,000` 好读一截。

### 2.2 零基线

**柱状图与折线图的 y 轴都从 0 起**（`yAxis.min = 0`）。

**为什么**：y 轴不从 0 起时，一根 100 的柱与一根 110 的柱会画出「差了 10 倍」的视觉差——**图在撒谎**。看板是给用户判断「哪个平台值得继续发」的，基线一截断，判断就错了。

### 2.3 少网格线

- **只留横向的**（y 方向的 `splitLine`），x 方向的网格线**一律关掉**。
- 网格线是 `#E6E8EB`、线宽 1。
- **坐标轴线也用浅色**（`#C8CCD2`），不要深灰——它是背景，不是主角。

### 2.4 用标注，少用网格线

**能直接标在图上的数字，就不要让用户去网格线之间估**。

- **柱状图**：每根柱子上方标数值（`label: { show: true, position: 'top' }`）。
- **单系列就不要图例**：x 轴上的平台名就是图例，图例是多余的。
- **多系列才用图例**，且图例放**顶部**（`top: 0`），不遮数据。
- **折线图不逐点标数**（点太密，标了就是一团糊），改用 **tooltip**。

### 2.5 趋势图的 tooltip 带全量

趋势图**只画一条线：每日阅读数**。

**为什么只画一条**：阅读（几千）与点赞（几十）画在**同一个 y 轴**上，点赞那条线会贴着底走，看不出任何变化——**两个量级不同的东西不能共用一根轴**。要分开就得两张图，本切片不做。

**但 tooltip 里给全量**：鼠标指到某一天时，tooltip 显示那天的**发布 / 阅读 / 点赞**三个数（后端 `TrendPoint` 就这三个）。信息不丢，图也不乱。

**tooltip 里为什么没有「评论」**：后端的每日趋势**没有评论数**（`TrendPoint` 只有 `date` / `published` / `views` / `likes`）——要它就得再加一条按天的评论统计 SQL。**本切片不做**：评论总数在合计区里，那才是它该待的地方。

### 2.6 不许做的

- **不许 3D、不许阴影、不许渐变**——它们让面积看起来比数值大。
- **不许饼图**——四个平台要比较的是**大小**，饼图比较的是**角度**，人眼对角度的判断比长度差得多。
- **不许双 y 轴**——两个轴各自缩放，同一个高度的两条线没有可比性。
- **不许深色底**——仓库没有暗色模式，只做亮色一套。

---

## 三、本切片要消掉的既有技术债

总览计划书「推迟项登记」里**没有**挂在 S8 名下的条目——S8 本身是总览计划书里 S8 那一行要交付的内容。

**但本切片顺手做掉三处**（做完要在总览计划书里把「挂在」那一列改掉）：

| 债 | 挂在 | 处置 | 任务 |
|---|---|---|---|
| 周期文本的解析与格式化**只住在 `domain/feedback.rs` 里**，别的地方要用就得抄一份 | 下一个动复盘或看板的切片 | **本切片做掉**：抽成 `domain/period.rs`，`feedback.rs` 改成调用它。**复盘的错误文案一个字都不变** | Task 1 |
| 「按人设读的数据要显示哪一档状态」的判断**写在 `src/pages/Settings.vue` 里**，下一个按人设分页面的切片只能抄 | 下一个动按人设分页面的切片 | **本切片做掉**：抽成 `src/utils/scopedState.ts`，设置页与看板页都用它 | Task 8 |
| 「这个周期没有发布记录」与「这个周期里的发布记录按平台/日期/文章怎么聚合」**仓库里没有** | S8 自己 | **本切片做掉**：新增 `domain/dashboard.rs` | Task 2、3 |

**本切片新登记的推迟项**登记在 **Task 9 Step 5** 的推迟项表里。

---

## 四、全局约定（本切片所有任务都遵守）

1. **注释与文案里不许出现「IP」二字**（例外：`ip_id` / `ipId` / `ip_profile` / `IPC` / `IpProfile` 等标识符与技术术语，以及产品名「个人IP内容闭环系统」）。**检测「IP」的那条护栏测试里出现「IP」是允许的**。
2. **错误文案用半角冒号「: 」，进度文案用全角「：」**；一条消息里不许两种冒号并存；**进度文案不嵌错误文案**；**中性/成功提示不用半角冒号**。**英文原文只进 `tracing` 日志，不进用户可见文案**。
3. **SQL 只出现在 `domain/<实体>.rs`**（**测试里也不许直接写 SQL**——造数 SQL 归 `domain/test_support.rs`）；`domain/**` **不许** `use tauri::`。
   - 本切片的业务 SQL 归 `domain/dashboard.rs`；
   - **造数**用 `domain::test_support` 的函数。
   - **例外**：`infra/db.rs` 是数据库基建层，它**自己**的测试里用 SQL 是本分。
4. **插 SQL 不写 `created_at` / `updated_at`**（UPDATE 必须显式写 `updated_at`——本切片没有需要 UPDATE 时间戳的表）。
5. **domain 层不许裸插值错误变量**（守卫测试 `infra::db::tests::domain_and_command_layers_do_not_interpolate_bare_error_variables`，名单是 `{e}` / `{err}` / `{error}` / `{cause}`）；**命令层不受这条限制**。本切片的 domain 层一律 `format!("统计看板数据失败: {}", brief_db_error(&e))`。
6. **只用 pnpm**；`vue-tsc` 用 `pnpm exec vue-tsc --noEmit`；vitest 是 `environment: 'node'` → **不许写组件测试**。
7. **`cargo fmt` 不是门禁**（**实现者一律不许跑 `cargo fmt`**——仓库当前不是 `cargo fmt` 干净的）；`cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings` 退出码必须 0。
8. **变异测试是硬门禁**：每条新测试都要做一次变异验证（改坏生产代码 → 那条测试必须红 → **用 `cp` 备份还原**，**不许 `git checkout --`** → 还原后绿）。**不许删断言让测试变绿**。
   - **还原必须用 `cp`，不许用保留 mtime 的写法**（`cp -p` / Python 的 `shutil.copy2`）：那会把备份文件的**旧 mtime** 一起带回来，cargo 认为「文件比上次编译记录还旧 = 没改过」→ **拿变异后的旧二进制跑测试** → 还原后的「绿检」是**假绿**。用 `cp`（当前 mtime）还原，cargo 才会重编。
   - **每次改坏生产代码，都要确认 cargo 输出里有 `Compiling ip-desk v0.1.0`** 再看测试结果——只有 `Finished` 没有 `Compiling`，说明跑的是旧二进制，测试会**假绿**。还原后同样要确认**重新编过**。
   - **备份放 `src-tauri/.mut/`**（已 gitignore，**不许 add**）。
9. Git Bash 里跑任何 cargo 命令前先 `export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"`，并加 `-j 1`（**`-j 1` 必须写在 `--` 前面**）。**一次只跑一个 cargo。**
10. **一个实现者同时只能跑一个**（共享工作区，避免 `git add` → `index.lock` 竞争）；**审查者只读且禁跑 cargo**；**绝不让审查者建 git worktree**。
11. 计划文档的**代码块**必须与仓库文件逐字一致：`python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s8-dashboard.md --check` 退出码 0。**只有 `Create:` 标记的文件参与自动同步**（写模式是**计划 ← 仓库**，仓库是唯一真相）；`Modify:` 文件的代码块**不会**自动同步（需手工保持一致）。
    - **标记的写法有讲究**：同步工具认的是 `- Create: \`路径\`` / `- Modify: \`路径\`` ——**前面那个 `- ` 必须有**。
    - **每个 `Create:` 文件只有**紧跟其后的第一块**参与同步**——那一块必须是**整个文件**（实现 + `mod tests` 一起），且**首行与仓库文件首行一致**。
12. **迁移文件里不许写 `BEGIN` / `COMMIT`**——本切片**不写迁移**。
13. **任务体（`run_*_job`）不许出现 `tauri::` 符号**——本切片**没有任务体**（看板是同步算的，没有模型调用）。
14. **API Key 只进系统钥匙串**，明文永不回前端；**不许把凭证写进命令行**。本切片**不碰钥匙串**。
15. **提交时用显式路径 `git add <file>`**，不许 `git add -A`（`target_review/` 是复审者的草稿目录，**不许 add**；`src-tauri/.mut/` 变异备份目录也不许 add）。**提交信息不许直接用中文命令行参数**——Git Bash 的 cp936 会把它弄坏：写进 UTF-8 文件后用 `git commit -F <file>`。
16. **Rust 测试函数名一律英文 snake_case**；前端 `it('中文描述')` 是惯例，不要改。

---

## 五、文件地图

| 文件 | 动作 | 职责 |
|---|---|---|
| `src-tauri/src/domain/period.rs` | Create | 周期文本的公共件（解析 / 格式化 / 最近 N 天） |
| `src-tauri/src/domain/dashboard.rs` | Create | 看板聚合（总量 / 平台 / 趋势 / 爆款扑街），**SQL 全在这里** |
| `src-tauri/src/domain/feedback.rs` | Modify | `parse_period` / `format_period` / `default_period` 改成调用 `domain::period`（**文案不变**） |
| `src-tauri/src/domain/mod.rs` | Modify | 加 `pub mod period;` 与 `pub mod dashboard;` |
| `src-tauri/src/models.rs` | Modify | 加 `Dashboard` / `DashboardTotals` / `PlatformStat` / `TrendPoint` / `ArticleStat` |
| `src-tauri/src/commands/dashboard.rs` | Create | 1 个命令 `get_dashboard` |
| `src-tauri/src/commands/mod.rs` | Modify | 加 `pub mod dashboard;` |
| `src-tauri/src/lib.rs` | Modify | 注册 `get_dashboard` |
| `src-tauri/tests/dashboard_commands.rs` | Create | `get_dashboard` 的 IPC 契约测试 |
| `src/types/models.ts` | Modify | 加 5 个 interface（`Dashboard` 等） |
| `src/api/dashboard.ts` | Create | `get_dashboard` 的 invoke 封装 |
| `src/api/__tests__/dashboard.test.ts` | Create | 前端 invoke 的载荷形状 |
| `src/stores/dashboard.ts` | Create | 看板的状态（序号守卫 + `loaded` 口径） |
| `src/stores/__tests__/dashboard.test.ts` | Create | 看板 store 的测试 |
| `src/utils/period.ts` | Create | 前端算「最近 N 天」的周期文本 |
| `src/utils/__tests__/period.test.ts` | Create | 「最近 N 天」的测试 |
| `src/utils/scopedState.ts` | Create | 按人设读的数据的五档状态（**从 Settings.vue 抽出来**） |
| `src/utils/__tests__/scopedState.test.ts` | Create | 五档状态的测试 |
| `src/charts/theme.ts` | Create | 统一色板 + 共用图表片段 |
| `src/charts/__tests__/theme.test.ts` | Create | 色板与图表配置的测试 |
| `src/components/ChartCanvas.vue` | Create | ECharts 的薄封装（init / setOption / resize / dispose） |
| `src/pages/Dashboard.vue` | Modify | 重写成真页面 |
| `src/pages/Settings.vue` | Modify | 删掉本地的 `ipScopedState`，改成 import 公共件 |

---

## 六、任务清单

| Task | 内容 | 依赖 |
|---|---|---|
| 1 | `domain/period.rs`：周期文本的公共件（`feedback.rs` 改成调用它） | — |
| 2 | `domain/dashboard.rs`：总量 + 平台对比 | 1 |
| 3 | `domain/dashboard.rs`：趋势 + 爆款 / 扑街 | 2 |
| 4 | `models.rs` 的结构体 + `commands/dashboard.rs` + `lib.rs` 注册 | 3 |
| 5 | IPC 契约测试（Rust） | 4 |
| 6 | 前端类型 + api 层 + api 测试 | 4 |
| 7 | 前端 store + `utils/period.ts` + 测试 | 6 |
| 8 | 图表层（`charts/theme.ts` + `components/ChartCanvas.vue`）+ 看板页 + `utils/scopedState.ts` | 7 |
| 9 | 验收：门禁 + 真机 + 更新总览与推迟项登记 | 1–8 |

**执行顺序就是编号顺序**：1 → 2 → 3 → 4 → 5 → 6 → 7 → 8 → 9。

**为什么 Task 1 排在最前**：`domain/dashboard.rs` 要用周期解析，而周期解析住在 `domain/period.rs` 里。

**为什么 Task 2、3 合成一个文件却分成两个任务**：`domain/dashboard.rs` 的四个聚合（总量 / 平台 / 趋势 / 文章）**共用同一套 JOIN 与同一套时间过滤**，分成两个任务是为了**一个任务只做一件事**、每次审查的范围小。**两个任务改的是同一个文件**——Task 3 的实现者要接着 Task 2 的代码往下写。

---

## Task 1：`domain/period.rs` —— 周期文本的公共件

**Files:**
- Create: `src-tauri/src/domain/period.rs`
- Modify: `src-tauri/src/domain/feedback.rs`
- Modify: `src-tauri/src/domain/mod.rs`

**为什么要抽出来**：复盘（`domain/feedback.rs`）与看板（`domain/dashboard.rs`）都要处理 `起始日~结束日` 这段文本。抄一份会漂——校验规则一改，抄的那份就会**放行坏文本**，两处的报错文案也就对不上了。

**为什么不直接复用 `feedback::parse_period`**：那样看板页会弹出「**复盘**周期的格式不对」。用户在看板页看到「复盘」两个字会以为走错页面了。抽出来之后，**校验只有一份实现**，**文案各说各的**（`label` 传「复盘」/「看板」）。

**这一条不许改任何现有行为**：复盘的六条错误文案、默认周期（最近 7 天）、`feedback::parse_period` 的公开签名**全部原样保留**。Task 1 做完之后，`cargo test` 的**每一条既有用例都必须还是绿的**——那 855 条里有一大半在守复盘的周期口径。

- [ ] **Step 1：写新模块（连测试一起）**

创建 `src-tauri/src/domain/period.rs`：

```rust
//! 周期文本的公共件：**一段日期区间**怎么写、怎么解析。
//!
//! **为什么要抽出来**：复盘（`domain/feedback.rs`）与看板（`domain/dashboard.rs`）
//! 都要处理 `起始日~结束日` 这段文本。抄一份会漂——
//! 校验规则一改，抄的那份就会**放行坏文本**，两处的报错文案也就对不上了。
//!
//! **周期的形状**：`YYYY-MM-DD~YYYY-MM-DD`（例：`2026-12-18~2026-12-24`）。
//!
//! **日期必须定宽**（年份四位、月份与日期各两位）：
//! 周期文本是**排序键**——`feedback::list` 按 `period` 排，
//! 定宽不成立的话字典序就不是时间序。
//!
//! **`label` 是给错误文案用的**：复盘说「复盘周期…」，看板说「看板周期…」。
//! **同一套校验、两处文案**——校验只有一份实现，话各说各的。
//!
//! **按日期部分比较，不按整串比较**：那是**查询**层的口径
//! （`substr(published_at, 1, 10) BETWEEN 起 AND 止`），不在本模块。

use chrono::{Duration, Local, NaiveDate};

/// 最近 N 天的周期文本（**含今天**）。
///
/// **N 是天数，不是「往回退几天」**：`recent_period(7)` 覆盖今天在内的 7 天，
/// 起始日是 `结束日 - 6 天`。
///
/// **N 小于 1 时按 1 天算**：负的天数会让起始日晚于结束日，
/// 周期文本就成了「倒着的一段」。
pub fn recent_period(days: i64) -> String {
    let days = days.max(1);
    let end = Local::now().date_naive();
    let start = end - Duration::days(days - 1);
    format!("{start}~{end}")
}

/// 判断一段日期文本是不是**定宽**的 `YYYY-MM-DD`，且**每一段都是 ASCII 数字**。
///
/// **为什么要自己校验**：chrono 的 `%Y-%m-%d` **照单全收 1~4 位**——
/// `26-12-20` 会被当成公元 26 年，`2026-1-2` 也能过。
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
/// **`label` 是文案里的那两个字**（`复盘` / `看板`）：
/// 同一套校验，两处各说各的话。
///
/// **日期的两种坏法，文案要分开**：
/// - **格式不对**（位宽不对，或某一段不是数字，如 `2026-1-2`、`：6-12-18`）
///   → 说「请写成 2026-12-18 这样的格式」；
/// - **日子不存在**（写法对、但那天不存在，如 `2026-02-30`）→ 说「不存在」。
///
/// **分成两句不是为了啰嗦**：共用一句的话，
/// **把两条路的文案对调，用户就会收到「格式不对」去改一个格式没问题的日期**。
pub fn parse_period(label: &str, period: &str) -> Result<(NaiveDate, NaiveDate), String> {
    // **整体先 trim 一次**——其实**是冗余的**：`~` 两边各 trim 一次已经吃干净了，
    // 删掉它行为不变（等价变异，没有用例会红）。
    // 留着是因为「先去掉整体空白」这件事一眼看得见。
    let trimmed = period.trim();
    let Some((from, to)) = trimmed.split_once('~') else {
        return Err(format!(
            "{label}周期的格式不对: 请用「起始日~结束日」，例如 2026-12-18~2026-12-24"
        ));
    };
    let from = from.trim();
    let to = to.trim();
    if !is_canonical_date(from) {
        return Err(format!(
            "{label}周期的起始日期不对: 请写成 2026-12-18 这样的格式（年份四位，月份与日期各两位，且全是数字）"
        ));
    }
    if !is_canonical_date(to) {
        return Err(format!(
            "{label}周期的结束日期不对: 请写成 2026-12-24 这样的格式（年份四位，月份与日期各两位，且全是数字）"
        ));
    }
    let start = NaiveDate::parse_from_str(from, "%Y-%m-%d")
        .map_err(|_| format!("{label}周期的起始日期不存在: {from} 不是一个存在的日子"))?;
    let end = NaiveDate::parse_from_str(to, "%Y-%m-%d")
        .map_err(|_| format!("{label}周期的结束日期不存在: {to} 不是一个存在的日子"))?;
    if start > end {
        return Err(format!("{label}周期的起始日期不能晚于结束日期"));
    }
    Ok((start, end))
}

/// 把一段周期写成规范文本（`起始日~结束日`，定宽）。
///
/// **为什么要有这个出口**：存进去的周期文本必须是规范文本——
/// 免得同一段日期落成两种写法。
pub fn format_period(start: NaiveDate, end: NaiveDate) -> String {
    format!("{start}~{end}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_canonical_period_is_parsed() {
        let (start, end) = parse_period("看板", "2026-12-18~2026-12-24").expect("应该能解析");
        assert_eq!(start.to_string(), "2026-12-18", "起始日");
        assert_eq!(end.to_string(), "2026-12-24", "结束日");
    }

    #[test]
    fn the_spaces_around_the_tilde_are_ignored() {
        // **周期文本的两边可以有空格**：`~` 两边各 trim 一次。
        let (start, end) = parse_period("看板", " 2026-12-18 ~ 2026-12-24 ").expect("应该能解析");
        assert_eq!(start.to_string(), "2026-12-18", "起始日");
        assert_eq!(end.to_string(), "2026-12-24", "结束日");
    }

    #[test]
    fn the_label_shows_up_in_the_error_message() {
        // **同一套校验、两处文案**：看板这边说的是「看板周期」。
        let err = parse_period("看板", "2026-12-18").expect_err("应该报错");
        assert!(err.contains("看板周期的格式不对"), "实际: {err}");
        assert!(!err.contains("复盘"), "看板的文案里不该出现「复盘」: {err}");
    }

    #[test]
    fn the_six_kinds_of_bad_periods_are_refused() {
        // **六条分支各来一个**：格式、起始日格式、结束日格式、
        // 起始日不存在、结束日不存在、起始日晚于结束日。
        let cases = [
            ("2026-12-18", "格式不对"),
            ("26-12-18~2026-12-24", "起始日期不对"),
            ("2026-12-18~2026-12-4", "结束日期不对"),
            ("2026-02-30~2026-03-05", "起始日期不存在"),
            ("2026-01-01~2026-02-30", "结束日期不存在"),
            ("2026-12-24~2026-12-18", "不能晚于结束日期"),
        ];
        for (text, want) in cases {
            let err = parse_period("看板", text).expect_err("应该报错");
            assert!(
                err.contains(want),
                "周期 {text} 的文案里该有「{want}」，实际: {err}"
            );
        }
    }

    #[test]
    fn a_date_with_non_digit_characters_is_refused() {
        // **位宽对、但不是数字**：一个汉字占 3 个字节，
        // 「：6」正好 4 个字节，能混过位宽检查。
        // **换行**：「1\n」正好 2 个字节，也过得了位宽。
        // **压根不是日期**：四段位宽全对，但一个数字都没有。
        for text in [
            "：6-12-18~2026-12-24",
            "2026-1\n-18~2026-12-24",
            "ABCD-EF-GH~2026-12-24",
        ] {
            let err = parse_period("看板", text).expect_err("应该报错");
            assert!(
                err.contains("起始日期不对"),
                "周期 {text:?} 的文案里该有「起始日期不对」，实际: {err}"
            );
            assert!(!err.contains('：'), "错误消息里不许出现全角冒号: {err}");
            assert!(!err.contains('\n'), "错误消息里不许出现换行: {err}");
        }
    }

    #[test]
    fn the_recent_period_covers_the_given_number_of_days() {
        // **前后各取一次**：只取一次的话，跨过午夜的那一瞬间
        // 「取到的今天」和「算出来的今天」会差一天，测试假红。
        let before = Local::now().date_naive();
        let p = recent_period(7);
        let after = Local::now().date_naive();
        let (start, end) = parse_period("看板", &p).expect("最近 N 天要能解析");
        assert!(
            end == before || end == after,
            "最近 N 天要含今天（取到的今天：{before} 或 {after}，实际：{end}）"
        );
        assert_eq!((end - start).num_days(), 6, "7 天（含今天）是 6 天跨度");
    }

    #[test]
    fn a_non_positive_number_of_days_is_treated_as_one_day() {
        // **0 天（或负数）按 1 天算**：不然起始日晚于结束日，
        // 周期文本成了「倒着的一段」。
        let (start, end) = parse_period("看板", &recent_period(0)).expect("要能解析");
        assert_eq!(start, end, "0 天按 1 天算");
    }

    #[test]
    fn the_period_text_is_canonical() {
        let start = NaiveDate::from_ymd_opt(2026, 12, 18).expect("造起始日");
        let end = NaiveDate::from_ymd_opt(2026, 12, 24).expect("造结束日");
        assert_eq!(format_period(start, end), "2026-12-18~2026-12-24");
    }
}
```

- [ ] **Step 2：在 `domain/mod.rs` 里加模块声明**

`src-tauri/src/domain/mod.rs` 改成：

在它里面**按字母序**插一行（这个文件是字母序的）：

```rust
pub mod period;
```

插在 `pub mod material;` 与 `pub mod platform;` 之间（`period` 排在 `platform` 前面——
`e` 在 `l` 前面）。

- [ ] **Step 3：把 `feedback.rs` 里的周期三件套换成调用公共件**

`src-tauri/src/domain/feedback.rs` 改成三处：

**（1）改 import。** 原来第 25 行是：

```rust
use chrono::{Duration, Local, NaiveDate};
```

改成：

```rust
use chrono::NaiveDate;
```

**并在 `use crate::domain::llm_json;` 那一行下面加一行**：

```rust
use crate::domain::period;
```

**（2）把 `default_period` / `parse_period` / `format_period` 三个函数换掉。**

原来那段（从 `/// 最近 7 天` 的文档注释到 `format_period` 的函数体末尾）整体换成：

```rust
/// 复盘的默认周期：**最近 7 天**（含今天）。
///
/// **含今天**：复盘的是「刚发出去的那批」，不含今天的话，
/// 用户当天发的文章根本不在这次复盘里。
///
/// **天数住在 `domain::period` 里**：看板也用同一套，
/// 两处各算一遍的话，「最近 N 天」会在某一天对不上。
pub fn default_period() -> String {
    period::recent_period(7)
}

/// 解析复盘的周期文本。
///
/// **校验只有一份实现**（`domain::period::parse_period`）：
/// 抄一份会漂——校验规则一改，抄的那份就会放行坏文本。
///
/// **文案里的「复盘」两个字由这里的 `label` 决定**：
/// 看板那边传「看板」，用户看到的就是「看板周期的格式不对」。
pub fn parse_period(period: &str) -> Result<(NaiveDate, NaiveDate), String> {
    period::parse_period("复盘", period)
}

/// 把一段周期写成规范文本（`起始日~结束日`，定宽）。
///
/// **为什么要有这个出口**：存进去的周期文本必须是规范文本——
/// `save` 与 `get_by_period` 都用它把调用方给的文本归一化，
/// 免得同一段日期落成两种写法。
pub fn format_period(start: NaiveDate, end: NaiveDate) -> String {
    period::format_period(start, end)
}
```

**（3）删掉两个搬走的私有函数。**

把 `is_canonical_date` 与 `is_ascii_digits` 这两个函数（连同它们的文档注释）**整段删掉**——它们已经搬进 `domain/period.rs` 了。

**（4）修两处提到旧函数名的注释。**

- 原来 `parse_period` 文档里那句「理由见 [`is_canonical_date`]。」**随函数一起删掉了**（新文档里没有这句）。
- 原来在 `a_period_with_a_nonexistent_date_is_refused` 那条用例的注释里有一句：
  「**`2026-02-30` 的位宽是合法的**（年四位、月两位、日两位），所以 `is_canonical_date` 放它过关——」
  把其中的 `is_canonical_date` 改成 `period` 模块的定宽校验（原文改成：「所以**定宽校验**放它过关——」）。

**（5）测试模块里补一行 import。**

`feedback.rs` 的 `mod tests` 里有 `use super::*;` 与 `use crate::infra::db::DbPool;`。**`Local` 原来是从父模块的 import 里带进来的**，父模块不再 import 它了，所以要在测试模块里**自己写一行**：

```rust
    use chrono::Local;
```

放在 `use crate::infra::db::DbPool;` 下面。

- [ ] **Step 4：跑测试**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
```

**期望**：全部通过（**条数比改之前多了 8 条**——`period.rs` 里的 8 条新用例；**一条既有用例都不许红**）。

**要是既有用例红了**：那是这一条任务的**硬错**——本任务承诺「一个字都不改现有行为」。看红的断言，多半是漏改了某处文案或某个 import。

- [ ] **Step 5：变异验证（每条用例一次，共 8 处）**

**做法**（一次只改一处）：

1. `cp src-tauri/src/domain/period.rs src-tauri/.mut/period.rs.bak`（**`cp`，不许 `cp -p`**）
2. 改坏 `src-tauri/src/domain/period.rs` 里的**生产代码**（下面那张表列了改哪一行）
3. `cargo test --manifest-path src-tauri/Cargo.toml -j 1 domain::period` —— **必须看到 `Compiling ip-desk v0.1.0`**，然后那条用例必须**红**
4. `cp src-tauri/.mut/period.rs.bak src-tauri/src/domain/period.rs`（**当前 mtime 的 `cp`**）
5. `cmp src-tauri/.mut/period.rs.bak src-tauri/src/domain/period.rs` —— **必须逐字节相同**
6. 重跑 `cargo test ... domain::period` —— 必须**重新编译**（输出里又有 `Compiling ip-desk v0.1.0`）且**全绿**

| # | 改坏哪一处 | 该红的用例 |
|---|---|---|
| 1 | `is_canonical_date` 里的 `is_ascii_digits(year, 4)` → `is_ascii_digits(year, 2)` | `the_six_kinds_of_bad_periods_are_refused` |
| 2 | `is_ascii_digits` 里的 `text.bytes().all(...)` → `true` | `a_date_with_non_digit_characters_is_refused` |
| 3 | `parse_period` 里 `if start > end` → `if start < end` | `the_six_kinds_of_bad_periods_are_refused` |
| 4 | `parse_period` 里 `let start = NaiveDate::parse_from_str(from, "%Y-%m-%d")` 的 `.map_err` 改成 `.ok()` 后 `unwrap_or(NaiveDate::MIN)` | `the_six_kinds_of_bad_periods_are_refused` |
| 5 | `parse_period` 里 `format!("{label}周期的格式不对…")` → `format!("周期格式不对")`（去掉 label） | `the_label_shows_up_in_the_error_message` |
| 6 | `recent_period` 里 `Duration::days(days - 1)` → `Duration::days(days)` | `the_recent_period_covers_the_given_number_of_days` |
| 7 | `recent_period` 里 `days.max(1)` → `days` | `a_non_positive_number_of_days_is_treated_as_one_day` |
| 8 | `parse_period` 里 `let from = from.trim();` → 删掉（不 trim） | `the_spaces_around_the_tilde_are_ignored` |

**第 4 处要小心**：`NaiveDate::MIN` 是 `chrono` 的常量，改完之后 `start > end` 那条也可能被影响——**只要那条用例红就行**。

- [ ] **Step 6：提交**

```bash
git add src-tauri/src/domain/period.rs src-tauri/src/domain/feedback.rs src-tauri/src/domain/mod.rs
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
refactor(domain): 把周期文本的公共件抽到 domain/period.rs

复盘与看板都要处理「起始日~结束日」这段文本，抄一份会漂——
校验规则一改，抄的那份就会放行坏文本。

domain/period.rs 新增：parse_period(label, text) / format_period /
recent_period(days)。domain/feedback.rs 的三个函数改成调用它，
复盘的六条错误文案与默认周期（最近 7 天）一个字都没变。
看板那边传 label="看板"，用户看到的是「看板周期的格式不对」。

新增 8 条用例；既有 855 条一条没红。
```

## Task 2：`domain/dashboard.rs` —— 合计与平台对比

**Files:**
- Modify: `src-tauri/src/models.rs`（加 5 个结构体）
- Create: `src-tauri/src/domain/dashboard.rs`
- Modify: `src-tauri/src/domain/mod.rs`（加 `pub mod dashboard;`）

**为什么要先加结构体**：`domain/dashboard.rs` 要**返回**这些结构体，
结构体不在，文件编译不过。**结构体是这一层的输出契约**，
它与「怎么算」分开放在 `models.rs`（那里已经是所有跨层结构体的家）。

**这一层算什么**：这段时间一共发了多少、四个平台各是多少。
**趋势与爆款/扑街是 Task 3 的事**——同一套 SQL 骨架，任务拆开是为了**一次只做一件事**。

- [ ] **Step 1：给 `models.rs` 加 5 个结构体**

在 `src-tauri/src/models.rs` 里，**`Platform` 的 impl 块之后、`PlatformVariant` 之前**插入：

```rust
/// 看板的一屏数据。
///
/// **一屏就是四个维度**：合计、四个平台的对比、每天的趋势、爆款与扑街。
///
/// **`period` 是规范周期文本**（`起始日~结束日`，定宽）——
/// 前端把它显示在标题栏上，用户看到的与库里存的是同一段。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Dashboard {
    /// 人设 id。
    pub ip_id: i64,
    /// 周期文本（`起始日~结束日`）。
    pub period: String,
    /// 起始日（`YYYY-MM-DD`）。
    pub start_date: String,
    /// 结束日（`YYYY-MM-DD`）。
    pub end_date: String,
    /// 这段时间的合计。
    pub totals: DashboardTotals,
    /// 四个平台各自的合计（**顺序固定**，没有数据的平台也给 0）。
    pub platforms: Vec<PlatformStat>,
    /// 每天一行（**区间里的每一天都在**，没有发布记录的天补 0）。
    pub trend: Vec<TrendPoint>,
    /// 阅读数最高的五篇。
    pub top_articles: Vec<ArticleStat>,
    /// 阅读数最低的五篇。
    pub bottom_articles: Vec<ArticleStat>,
}

/// 这段时间的合计。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DashboardTotals {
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
}

/// 一个平台在这段时间里的合计。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlatformStat {
    /// 平台。
    pub platform: Platform,
    /// 发布条数。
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
}

/// 某一天的合计（趋势图上的一个点）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TrendPoint {
    /// 那一天（`YYYY-MM-DD`）。
    pub date: String,
    /// 那天的发布条数。
    pub published: i64,
    /// 那天的阅读合计。
    pub views: i64,
    /// 那天的点赞合计。
    pub likes: i64,
}

/// 一篇文章在这段时间里的合计（爆款与扑街清单上的一行）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ArticleStat {
    /// 文章 id。
    pub article_id: i64,
    /// 文章标题。
    pub title: String,
    /// 阅读合计（这篇发在所有平台上的合计）。
    pub views: i64,
    /// 点赞合计。
    pub likes: i64,
    /// 评论条数。
    pub comments: i64,
}
```

- [ ] **Step 2：写 `src-tauri/src/domain/dashboard.rs`**

创建 `src-tauri/src/domain/dashboard.rs`：
（**这一版只有合计与平台对比**，趋势与爆款/扑街是 Task 3 加进来的）

```rust
//! 看板：把一段时间里的发布数据按**平台**、**日期**、**文章**三个维度聚合成一屏。
//!
//! **口径与复盘一致，但摊得更开**：复盘（`domain/feedback.rs`）只要
//! 「模型看得见的那些数」，看板要的是**每个维度都摊开**：
//! 四个平台各是多少、每天各是多少、哪几篇最好、哪几篇最差。
//!
//! **按日期部分比较，不按整串比较**：`substr(published_at, 1, 10) BETWEEN 起 AND 止`。
//! 整串比较时 `2026-12-24 10:00:00 > '2026-12-24'`——**区间最后一天会被整段漏掉**。
//!
//! **`published` 数的是发布记录，不是文章**：同一篇文章发在四个平台上，
//! 那就是**四次发布**——「发布了多少」是发布记录的事。
//!
//! **没有发布时间的记录不算进任何时间段**：`published_at` 是 `NULL` 的记录
//! 不知道哪天发的，就不能算进任何一段。
//!
//! **评论数单独查**：把评论 JOIN 进主查询会**放大浏览量**——一条发布记录挂了几条评论，
//! JOIN 之后它被复制成好几行，浏览量合计跟着翻倍。
//! 这个坑 `domain/feedback.rs` 里已经踩过一次，那里的注释就是成例。

use crate::infra::db::{brief_db_error, DbConn};
use crate::models::{ArticleStat, Dashboard, DashboardTotals, Platform, PlatformStat, TrendPoint};

/// 看板最多看多少天（一年）。
///
/// **为什么有上限**：趋势图是按天铺开的，区间越长，图越挤、
/// 每一天在图上越窄——一年（366 天）是「一年」这个直觉的宽度。
///
/// **超了明确报错，不静默截断**：截断出来的曲线会让用户以为
/// 「这就是全部」——那比报错更坏。
pub const MAX_TREND_DAYS: i64 = 366;

/// 爆款与扑街各取几条。
pub const ARTICLE_LIST_LEN: i64 = 5;

/// 算一屏看板数据。
///
/// **`start` 与 `end` 是闭区间**（两端都算进来）。
///
/// **区间太长直接报错**（见 [`MAX_TREND_DAYS`]）。
pub fn collect(
    conn: &DbConn,
    ip_id: i64,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> Result<Dashboard, String> {
    let days = (end - start).num_days() + 1;
    if days > MAX_TREND_DAYS {
        return Err(format!(
            "这段时间太长了: 看板最多看 {MAX_TREND_DAYS} 天，这段是 {days} 天"
        ));
    }
    let from = start.format("%Y-%m-%d").to_string();
    let to = end.format("%Y-%m-%d").to_string();

    let totals = collect_totals(conn, ip_id, &from, &to)?;
    let platforms = collect_platforms(conn, ip_id, &from, &to)?;
    let trend = collect_trend(conn, ip_id, &from, &to, start, end)?;
    let top_articles = collect_articles(conn, ip_id, &from, &to, Rank::Top)?;
    let bottom_articles = collect_articles(conn, ip_id, &from, &to, Rank::Bottom)?;

    Ok(Dashboard {
        ip_id,
        period: crate::domain::period::format_period(start, end),
        start_date: from,
        end_date: to,
        totals,
        platforms,
        trend,
        top_articles,
        bottom_articles,
    })
}

/// 查这段时间的合计。
fn collect_totals(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
) -> Result<DashboardTotals, String> {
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
            tracing::error!(error = %e, "准备统计看板合计失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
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
            tracing::error!(error = %e, "统计看板合计失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;

    // **评论条数单独查**：把它 JOIN 进上面那条 SQL 会放大浏览量。
    let comments = count_comments(conn, ip_id, from, to)?;

    Ok(DashboardTotals {
        published: row.0,
        views: row.1,
        likes: row.2,
        saves: row.3,
        shares: row.4,
        fans: row.5,
        comments,
    })
}

/// 查这段时间的评论条数。
///
/// **单独一条 SQL 的理由**（与 `domain/feedback.rs` 一样）：
/// 一条发布记录挂了几条评论，JOIN 之后它就被复制成好几行——
/// 浏览量合计跟着翻倍，评论条数却是对的。
fn count_comments(conn: &DbConn, ip_id: i64, from: &str, to: &str) -> Result<i64, String> {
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
            tracing::error!(error = %e, "准备统计看板评论条数失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    stmt.query_row(rusqlite::params![ip_id, from, to], |r| r.get::<_, i64>(0))
        .map_err(|e| {
            tracing::error!(error = %e, "统计看板评论条数失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })
}

/// 一行平台合计（还没归到 `Platform` 上）。
///
/// **为什么中间要过一道字符串**：`publish_record.platform` 那一列存的是
/// 原始字符串（`"wechat"`），它**不保证**是四个平台里的哪一个
/// （那一列的取值清单以 `001_init.sql` 的 CHECK 为准）。
/// 过一道字符串，**库里出现了第五个平台值时，那一行会被忽略，而不是崩掉**。
struct PlatformRow {
    /// 库里的平台字符串。
    platform: String,
    /// 发布条数。
    published: i64,
    /// 阅读合计。
    views: i64,
    /// 点赞合计。
    likes: i64,
    /// 收藏合计。
    saves: i64,
    /// 转发合计。
    shares: i64,
    /// 涨粉合计。
    fans: i64,
}

/// 查四个平台各自的合计。
///
/// **四个平台都返回**（没有数据的平台也给 0），**顺序固定**
/// （`Platform::ALL` 的顺序：公众号、小红书、知乎、头条）。
///
/// **为什么要固定顺序**：柱状图上「知乎这一栏是空的」本身是信息；
/// 顺序固定是为了四根柱子每次都在同一个位置，用户不用每次重新找。
fn collect_platforms(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
) -> Result<Vec<PlatformStat>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT pr.platform,
                    COUNT(*),
                    COALESCE(SUM(pr.views), 0),
                    COALESCE(SUM(pr.likes), 0),
                    COALESCE(SUM(pr.saves), 0),
                    COALESCE(SUM(pr.shares), 0),
                    COALESCE(SUM(pr.fans), 0)
             FROM publish_record pr
             JOIN article a ON a.id = pr.article_id
             WHERE a.ip_id = ?1
               AND pr.published_at IS NOT NULL
               AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
             GROUP BY pr.platform",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备统计各平台合计失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok(PlatformRow {
                platform: r.get(0)?,
                published: r.get(1)?,
                views: r.get(2)?,
                likes: r.get(3)?,
                saves: r.get(4)?,
                shares: r.get(5)?,
                fans: r.get(6)?,
            })
        })
        .map_err(|e| {
            tracing::error!(error = %e, "统计各平台合计失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let mut found = Vec::new();
    for r in rows {
        found.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取各平台合计的一行失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?);
    }

    // **评论条数按平台单独查**（理由与上面那条一样：JOIN 会放大浏览量）。
    let comment_counts = count_comments_by_platform(conn, ip_id, from, to)?;

    // **按 `Platform::ALL` 的顺序摆齐**：库里没有的平台也给 0。
    let mut out = Vec::new();
    for p in Platform::ALL {
        let row = found.iter().find(|r| r.platform == p.as_str());
        let comments = comment_counts
            .iter()
            .find(|(name, _)| name == p.as_str())
            .map(|(_, n)| *n)
            .unwrap_or(0);
        out.push(PlatformStat {
            platform: p,
            published: row.map(|r| r.published).unwrap_or(0),
            views: row.map(|r| r.views).unwrap_or(0),
            likes: row.map(|r| r.likes).unwrap_or(0),
            saves: row.map(|r| r.saves).unwrap_or(0),
            shares: row.map(|r| r.shares).unwrap_or(0),
            fans: row.map(|r| r.fans).unwrap_or(0),
            comments,
        });
    }
    Ok(out)
}

/// 查各平台的评论条数。
fn count_comments_by_platform(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
) -> Result<Vec<(String, i64)>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT pr.platform, COUNT(*)
             FROM comment c
             JOIN publish_record pr ON pr.id = c.record_id
             JOIN article a ON a.id = pr.article_id
             WHERE a.ip_id = ?1
               AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
             GROUP BY pr.platform",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备统计各平台评论条数失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "统计各平台评论条数失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取各平台评论条数的一行失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?);
    }
    Ok(out)
}

/// 查这段时间每天的合计。
///
/// **区间里的每一天都要出现**：没有发布记录的天补 0。
///
/// **为什么不能有洞**：折线图上的洞会被读成「那天断更了」，
/// 而补 0 的那天 `published` 是 0，说明那天**确实没有发布记录**——
/// 这两件事在图上长得一模一样，但意思完全相反。
fn collect_trend(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> Result<Vec<TrendPoint>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT substr(pr.published_at, 1, 10),
                    COUNT(*),
                    COALESCE(SUM(pr.views), 0),
                    COALESCE(SUM(pr.likes), 0)
             FROM publish_record pr
             JOIN article a ON a.id = pr.article_id
             WHERE a.ip_id = ?1
               AND pr.published_at IS NOT NULL
               AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
             GROUP BY substr(pr.published_at, 1, 10)",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备统计每日趋势失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "统计每日趋势失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    // **按天归档**：`BTreeMap` 是有序的，键是日期文本（定宽，字典序就是时间序）。
    let mut by_day: std::collections::BTreeMap<String, (i64, i64, i64)> =
        std::collections::BTreeMap::new();
    for r in rows {
        let (day, published, views, likes) = r.map_err(|e| {
            tracing::error!(error = %e, "读取每日趋势的一行失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
        by_day.insert(day, (published, views, likes));
    }

    // **区间里的每一天都要出现**：没有发布记录的天补 0。
    let mut out = Vec::new();
    let mut day = start;
    while day <= end {
        let key = day.format("%Y-%m-%d").to_string();
        let (published, views, likes) = by_day.get(&key).copied().unwrap_or((0, 0, 0));
        out.push(TrendPoint {
            date: key,
            published,
            views,
            likes,
        });
        let Some(next) = day.succ_opt() else {
            break;
        };
        day = next;
    }
    Ok(out)
}

/// 要哪一份清单（爆款还是扑街）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rank {
    /// 阅读数从多到少。
    Top,
    /// 阅读数从少到多。
    Bottom,
}

/// 查阅读数最高（或最低）的几篇文章。
///
/// **按文章合计**：同一篇文章发在四个平台是**四条发布记录**——
/// 要合计，不是取最大的一条。
///
/// **排序键是阅读数**，评论数只展示、不参与排序。
/// 同阅读数时按 `article_id` 升序（**确定性**：不然两次读出来的顺序可能不同）。
///
/// **爆款与扑街可以重叠**：区间里只有两三篇文章时，两份清单就是同一批文章。
/// 这不是 bug——总比为了「不重叠」而少给一条强。
fn collect_articles(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
    rank: Rank,
) -> Result<Vec<ArticleStat>, String> {
    let mut stmt = conn
        .prepare(match rank {
            Rank::Top => TOP_ARTICLES_SQL,
            Rank::Bottom => BOTTOM_ARTICLES_SQL,
        })
        .map_err(|e| {
            tracing::error!(error = %e, "准备查文章清单失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to, ARTICLE_LIST_LEN], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "查文章清单失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let mut picked = Vec::new();
    for r in rows {
        picked.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取文章清单的一行失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?);
    }
    if picked.is_empty() {
        return Ok(Vec::new());
    }

    // **每篇文章的评论条数**（单独一条 SQL）。
    // **拆开的原因是浏览量会被 JOIN 放大**：一条发布记录挂了几条评论，
    // JOIN 之后它就被复制成好几行，浏览量合计跟着翻倍。
    let comment_counts = count_comments_by_article(conn, ip_id, from, to)?;

    Ok(picked
        .into_iter()
        .map(|(article_id, title, views, likes)| {
            let comments = comment_counts
                .iter()
                .find(|(aid, _)| *aid == article_id)
                .map(|(_, n)| *n)
                .unwrap_or(0);
            ArticleStat {
                article_id,
                title,
                views,
                likes,
                comments,
            }
        })
        .collect())
}

/// 阅读数最高的几篇。
const TOP_ARTICLES_SQL: &str = "
    SELECT a.id, a.title,
           COALESCE(SUM(pr.views), 0),
           COALESCE(SUM(pr.likes), 0)
    FROM publish_record pr
    JOIN article a ON a.id = pr.article_id
    WHERE a.ip_id = ?1
      AND pr.published_at IS NOT NULL
      AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
    GROUP BY a.id, a.title
    ORDER BY COALESCE(SUM(pr.views), 0) DESC, a.id ASC
    LIMIT ?4";

/// 阅读数最低的几篇。
const BOTTOM_ARTICLES_SQL: &str = "
    SELECT a.id, a.title,
           COALESCE(SUM(pr.views), 0),
           COALESCE(SUM(pr.likes), 0)
    FROM publish_record pr
    JOIN article a ON a.id = pr.article_id
    WHERE a.ip_id = ?1
      AND pr.published_at IS NOT NULL
      AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
    GROUP BY a.id, a.title
    ORDER BY COALESCE(SUM(pr.views), 0) ASC, a.id ASC
    LIMIT ?4";

/// 查各篇文章的评论条数。
fn count_comments_by_article(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
) -> Result<Vec<(i64, i64)>, String> {
    let mut stmt = conn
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
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "统计各文章评论数失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取各文章评论数的一行失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::db::DbPool;

    /// 造一个临时库，返回（临时目录，连接池）。
    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造一个测试人设，返回它的 id。
    fn seed_ip(pool: &DbPool) -> i64 {
        let c = crate::infra::db::conn(pool).expect("取连接");
        crate::domain::test_support::insert_ip_profile(&c).expect("插入人设")
    }

    /// 造一条「某天发布过、有一组平台数据」的发布记录，返回它的 id。
    ///
    /// **造数走 `domain::test_support.rs`**：不写裸 SQL。
    fn seed_publish(
        conn: &rusqlite::Connection,
        ip_id: i64,
        title: &str,
        platform: &str,
        published_at: &str,
        views: i64,
        likes: i64,
    ) -> i64 {
        let aid =
            crate::domain::test_support::insert_article(conn, ip_id, title, "正文").expect("建文章");
        let rid =
            crate::domain::test_support::insert_publish_record(conn, aid, platform).expect("建发布记录");
        crate::domain::test_support::set_publish_record_published_at(conn, rid, published_at)
            .expect("写发布时间");
        crate::domain::test_support::set_publish_record_metrics(conn, rid, views, likes, 0, 0, 0)
            .expect("写平台数据");
        rid
    }

    /// 造一段周期（`起~止`），返回（起始日，结束日）。
    fn period_of(s: &str) -> (chrono::NaiveDate, chrono::NaiveDate) {
        crate::domain::period::parse_period("看板", s).expect("解析周期")
    }

    #[test]
    fn the_totals_add_up_the_publish_records() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);
        seed_publish(&c, ip_id, "乙", "zhihu", "2026-12-19 10:00:00", 50, 5);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        assert_eq!(d.totals.published, 2, "发布条数: {:?}", d.totals);
        assert_eq!(d.totals.views, 150, "阅读合计: {:?}", d.totals);
        assert_eq!(d.totals.likes, 15, "点赞合计: {:?}", d.totals);
        assert_eq!(d.totals.comments, 0, "评论条数: {:?}", d.totals);
        drop(dir);
    }

    #[test]
    fn the_four_platforms_are_always_returned_in_a_fixed_order() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **只造公众号的数据**：另外三个平台也要在清单里（给 0）。
        seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        let names: Vec<&str> = d
            .platforms
            .iter()
            .map(|p| p.platform.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["wechat", "xiaohongshu", "zhihu", "toutiao"],
            "四个平台都要在，且顺序固定: {names:?}"
        );
        assert_eq!(d.platforms[0].views, 100, "公众号的阅读数: {:?}", d.platforms[0]);
        assert_eq!(d.platforms[1].views, 0, "没数据的平台给 0: {:?}", d.platforms[1]);
        assert_eq!(d.platforms[1].published, 0, "没数据的平台给 0: {:?}", d.platforms[1]);
        drop(dir);
    }

    #[test]
    fn the_comments_are_counted_without_inflating_the_views() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rid = seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);
        // **挂两条评论**：JOIN 进主查询的话，浏览量会变成 200。
        crate::domain::test_support::insert_comment(&c, rid, "好", None, None, None).expect("建评论");
        crate::domain::test_support::insert_comment(&c, rid, "不错", None, None, None).expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        assert_eq!(d.totals.comments, 2, "评论条数: {:?}", d.totals);
        assert_eq!(d.totals.views, 100, "浏览量不许被评论放大: {:?}", d.totals);
        assert_eq!(d.platforms[0].comments, 2, "公众号的评论条数: {:?}", d.platforms[0]);
        drop(dir);
    }

    #[test]
    fn a_record_without_a_published_time_is_not_counted() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **不写发布时间**：不知道哪天发的，就不算进任何一段。
        let aid =
            crate::domain::test_support::insert_article(&c, ip_id, "甲", "正文").expect("建文章");
        let rid =
            crate::domain::test_support::insert_publish_record(&c, aid, "wechat").expect("建发布记录");
        crate::domain::test_support::set_publish_record_metrics(&c, rid, 100, 10, 0, 0, 0)
            .expect("写平台数据");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        assert_eq!(d.totals.published, 0, "没有发布时间的记录不算: {:?}", d.totals);
        assert_eq!(d.totals.views, 0, "没有发布时间的记录不算: {:?}", d.totals);
        drop(dir);
    }

    #[test]
    fn a_period_longer_than_the_maximum_is_refused() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");

        // **367 天**：比上限多一天。
        let (start, end) = period_of("2026-01-01~2027-01-03");
        let err = collect(&c, ip_id, start, end).expect_err("太长的周期应被拒");
        assert!(
            err.contains("这段时间太长了"),
            "文案里该有「这段时间太长了」，实际: {err}"
        );
        drop(dir);
    }

    #[test]
    fn the_trend_has_one_point_per_day() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **只在第一天与第三天发**：中间那天要补 0。
        seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);
        seed_publish(&c, ip_id, "乙", "wechat", "2026-12-20 10:00:00", 30, 3);

        let (start, end) = period_of("2026-12-18~2026-12-20");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        assert_eq!(d.trend.len(), 3, "区间里的每一天都要出现: {:?}", d.trend);
        assert_eq!(d.trend[0].date, "2026-12-18", "第一天: {:?}", d.trend);
        assert_eq!(d.trend[0].views, 100, "第一天的阅读数: {:?}", d.trend);
        assert_eq!(d.trend[1].date, "2026-12-19", "第二天: {:?}", d.trend);
        assert_eq!(d.trend[1].published, 0, "没发布的那天补 0: {:?}", d.trend);
        assert_eq!(d.trend[1].views, 0, "没发布的那天补 0: {:?}", d.trend);
        assert_eq!(d.trend[2].date, "2026-12-20", "第三天: {:?}", d.trend);
        assert_eq!(d.trend[2].views, 30, "第三天的阅读数: {:?}", d.trend);
        drop(dir);
    }

    #[test]
    fn the_top_articles_are_ordered_by_views() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);
        seed_publish(&c, ip_id, "乙", "wechat", "2026-12-18 10:00:00", 300, 30);
        seed_publish(&c, ip_id, "丙", "wechat", "2026-12-18 10:00:00", 200, 20);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        let titles: Vec<&str> = d.top_articles.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(
            titles,
            vec!["乙", "丙", "甲"],
            "爆款按阅读数从多到少: {titles:?}"
        );
        drop(dir);
    }

    #[test]
    fn the_bottom_articles_are_ordered_by_views_ascending() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);
        seed_publish(&c, ip_id, "乙", "wechat", "2026-12-18 10:00:00", 300, 30);
        seed_publish(&c, ip_id, "丙", "wechat", "2026-12-18 10:00:00", 200, 20);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        let titles: Vec<&str> = d.bottom_articles.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(
            titles,
            vec!["甲", "丙", "乙"],
            "扑街按阅读数从少到多: {titles:?}"
        );
        drop(dir);
    }

    #[test]
    fn the_article_lists_count_the_comments() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rid = seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);
        crate::domain::test_support::insert_comment(&c, rid, "好", None, None, None).expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        assert_eq!(d.top_articles.len(), 1, "爆款清单: {:?}", d.top_articles);
        assert_eq!(
            d.top_articles[0].comments, 1,
            "文章清单里要有评论数: {:?}",
            d.top_articles
        );
        assert_eq!(d.top_articles[0].views, 100, "浏览量不许被评论放大: {:?}", d.top_articles);
        drop(dir);
    }

    #[test]
    fn the_article_lists_are_capped_at_five() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **造七篇**：清单最多给五条。
        for i in 0..7 {
            seed_publish(
                &c,
                ip_id,
                &format!("文章{i}"),
                "wechat",
                "2026-12-18 10:00:00",
                i,
                0,
            );
        }

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        assert_eq!(d.top_articles.len(), 5, "爆款最多五条: {:?}", d.top_articles);
        assert_eq!(d.bottom_articles.len(), 5, "扑街最多五条: {:?}", d.bottom_articles);
        drop(dir);
    }
}
```

- [ ] **Step 3：在 `domain/mod.rs` 里加模块声明**

`src-tauri/src/domain/mod.rs` 是**字母序**的。在 `pub mod comment_tag;` 之后、`pub mod ending;` 之前插一行：

```rust
pub mod dashboard;
```

- [ ] **Step 4：跑测试**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
```

**期望**：全部通过，**比 Task 1 结束时多 5 条**（本任务的 5 条新用例）。

- [ ] **Step 5：跑 clippy**

```bash
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
```

**期望**：退出码 0。

- [ ] **Step 6：变异验证（每条用例一次，共 5 处）**

**做法**（一次只改一处，改的是 `src-tauri/src/domain/dashboard.rs` 里的**生产代码**）：

1. `cp src-tauri/src/domain/dashboard.rs src-tauri/.mut/dashboard.rs.bak`（**`cp`，不许 `cp -p`**）
2. 改坏下面表格里的那一处
3. `cargo test --manifest-path src-tauri/Cargo.toml -j 1 domain::dashboard` —— **必须看到 `Compiling ip-desk v0.1.0`**，然后该用例必须**红**
4. `cp src-tauri/.mut/dashboard.rs.bak src-tauri/src/domain/dashboard.rs`（**当前 mtime 的 `cp`**）
5. `cmp src-tauri/.mut/dashboard.rs.bak src-tauri/src/domain/dashboard.rs` —— **必须逐字节相同**
6. 重跑 —— 必须**重新编译**且**全绿**

| # | 改坏哪一处 | 该红的用例 |
|---|---|---|
| 1 | `collect_totals` 里 `COUNT(*)` → `COUNT(*) + 1` | `the_totals_add_up_the_publish_records` |
| 2 | `collect_platforms` 里 `COALESCE(SUM(pr.views), 0)` → `COALESCE(SUM(pr.likes), 0)` | `the_four_platforms_are_always_returned_in_a_fixed_order` |
| 3 | `collect_platforms` 里 `found.iter().find(...)` → 恒取第一个（`found.first()`） | `the_four_platforms_are_always_returned_in_a_fixed_order` |
| 4 | `count_comments` 里 `COUNT(*)` → `COUNT(*) - 1` | `the_comments_are_counted_without_inflating_the_views` |
| 5 | `collect` 里 `if days > MAX_TREND_DAYS` → `if days > MAX_TREND_DAYS * 10` | `a_period_longer_than_the_maximum_is_refused` |

**第 4 处要小心**：`COUNT(*) - 1` 会让「没有评论」时变成 `-1`——那条用例正好要红。

**还要验一条「没有发布时间的记录不算」**（用例 4 的变异）：

| # | 改坏哪一处 | 该红的用例 |
|---|---|---|
| 6 | `collect_totals` 的 WHERE 里删掉 `AND pr.published_at IS NOT NULL` | `a_record_without_a_published_time_is_not_counted` |

**第 6 处不一定红**：删掉 `IS NOT NULL` 之后，`substr(NULL, 1, 10)` 是 `NULL`，
`NULL BETWEEN ?2 AND ?3` **不是真**——记录照样被排除。
**所以这条用例打不死这个变异**：它守的是「结果对」，不是「那句 SQL 在不在」。
**照做，把结果记下来**（预期：**用例仍然绿**——因为 SQL 的语义本来就是对的）。
**这不是白做**：它证明了这条用例在**当前实现**下是绿的，
也提醒后来人：**别指望靠删 `IS NOT NULL` 来制造 bug**。

- [ ] **Step 7：提交**

```bash
git add src-tauri/src/models.rs src-tauri/src/domain/dashboard.rs src-tauri/src/domain/mod.rs
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
feat(domain): 看板的合计与平台对比

domain/dashboard.rs 新增 collect：算这段时间的合计与四个平台各自的合计。
四个平台都返回（没有数据的给 0），顺序固定——柱状图上「知乎这一栏是空的」
本身是信息，顺序固定是为了用户不用每次重新找。

评论条数单独查：把它 JOIN 进主查询会放大浏览量（一条发布记录挂了几条评论，
它就被复制成好几行，阅读合计跟着翻倍）。这个坑 feedback.rs 里踩过一次。

区间超过 366 天明确报错，不静默截断——截断出来的曲线会让用户以为
「这就是全部」。

models.rs 加 5 个结构体（Dashboard / DashboardTotals / PlatformStat /
TrendPoint / ArticleStat）。
新增 5 条用例。
```

---

## Task 3：`domain/dashboard.rs` —— 趋势与爆款 / 扑街

**Files:**
- Modify: `src-tauri/src/domain/dashboard.rs`

**这一层算什么**：每天一行（趋势图）与文章清单（爆款 / 扑街）。
**SQL 骨架与 Task 2 相同**（同一套 JOIN、同一套时间过滤），
差别只在 `GROUP BY` 与 `ORDER BY`。

- [ ] **Step 1：加趋势的聚合**

在 `src-tauri/src/domain/dashboard.rs` 里，**`count_comments_by_platform` 之后、`mod tests` 之前**插入：

```rust
/// 查这段时间每天的合计。
///
/// **区间里的每一天都要出现**：没有发布记录的天补 0。
///
/// **为什么不能有洞**：折线图上的洞会被读成「那天断更了」，
/// 而补 0 的那天 `published` 是 0，说明那天**确实没有发布记录**——
/// 这两件事在图上长得一模一样，但意思完全相反。
fn collect_trend(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> Result<Vec<TrendPoint>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT substr(pr.published_at, 1, 10),
                    COUNT(*),
                    COALESCE(SUM(pr.views), 0),
                    COALESCE(SUM(pr.likes), 0)
             FROM publish_record pr
             JOIN article a ON a.id = pr.article_id
             WHERE a.ip_id = ?1
               AND pr.published_at IS NOT NULL
               AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
             GROUP BY substr(pr.published_at, 1, 10)",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备统计每日趋势失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "统计每日趋势失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    // **按天归档**：`BTreeMap` 是有序的，键是日期文本（定宽，字典序就是时间序）。
    let mut by_day: std::collections::BTreeMap<String, (i64, i64, i64)> =
        std::collections::BTreeMap::new();
    for r in rows {
        let (day, published, views, likes) = r.map_err(|e| {
            tracing::error!(error = %e, "读取每日趋势的一行失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
        by_day.insert(day, (published, views, likes));
    }

    // **区间里的每一天都要出现**：没有发布记录的天补 0。
    let mut out = Vec::new();
    let mut day = start;
    while day <= end {
        let key = day.format("%Y-%m-%d").to_string();
        let (published, views, likes) = by_day.get(&key).copied().unwrap_or((0, 0, 0));
        out.push(TrendPoint {
            date: key,
            published,
            views,
            likes,
        });
        let Some(next) = day.succ_opt() else {
            break;
        };
        day = next;
    }
    Ok(out)
}
```

**并把 `collect` 里的两个空字段填上**——`collect` 的 `Ok(Dashboard { ... })` 那一段改成：

```rust
    let totals = collect_totals(conn, ip_id, &from, &to)?;
    let platforms = collect_platforms(conn, ip_id, &from, &to)?;
    let trend = collect_trend(conn, ip_id, &from, &to, start, end)?;

    Ok(Dashboard {
        ip_id,
        period: crate::domain::period::format_period(start, end),
        start_date: from,
        end_date: to,
        totals,
        platforms,
        trend,
        top_articles: Vec::new(),
        bottom_articles: Vec::new(),
    })
```

**并把文件头的 import 补上** `TrendPoint`：

```rust
use crate::models::{Dashboard, DashboardTotals, Platform, PlatformStat, TrendPoint};
```

- [ ] **Step 2：加爆款 / 扑街的聚合**

**紧接在 `collect_trend` 之后**插入：

```rust
/// 要哪一份清单（爆款还是扑街）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rank {
    /// 阅读数从多到少。
    Top,
    /// 阅读数从少到多。
    Bottom,
}

/// 查阅读数最高（或最低）的几篇文章。
///
/// **按文章合计**：同一篇文章发在四个平台是**四条发布记录**——
/// 要合计，不是取最大的一条。
///
/// **排序键是阅读数**，评论数只展示、不参与排序。
/// 同阅读数时按 `article_id` 升序（**确定性**：不然两次读出来的顺序可能不同）。
///
/// **爆款与扑街可以重叠**：区间里只有两三篇文章时，两份清单就是同一批文章。
/// 这不是 bug——总比为了「不重叠」而少给一条强。
fn collect_articles(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
    rank: Rank,
) -> Result<Vec<ArticleStat>, String> {
    let mut stmt = conn
        .prepare(match rank {
            Rank::Top => TOP_ARTICLES_SQL,
            Rank::Bottom => BOTTOM_ARTICLES_SQL,
        })
        .map_err(|e| {
            tracing::error!(error = %e, "准备查文章清单失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to, ARTICLE_LIST_LEN], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "查文章清单失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let mut picked = Vec::new();
    for r in rows {
        picked.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取文章清单的一行失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?);
    }
    if picked.is_empty() {
        return Ok(Vec::new());
    }

    // **每篇文章的评论条数**（单独一条 SQL）。
    // **拆开的原因是浏览量会被 JOIN 放大**：一条发布记录挂了几条评论，
    // JOIN 之后它就被复制成好几行，浏览量合计跟着翻倍。
    let comment_counts = count_comments_by_article(conn, ip_id, from, to)?;

    Ok(picked
        .into_iter()
        .map(|(article_id, title, views, likes)| {
            let comments = comment_counts
                .iter()
                .find(|(aid, _)| *aid == article_id)
                .map(|(_, n)| *n)
                .unwrap_or(0);
            ArticleStat {
                article_id,
                title,
                views,
                likes,
                comments,
            })
        })
        .collect())
}

/// 阅读数最高的几篇。
const TOP_ARTICLES_SQL: &str = "
    SELECT a.id, a.title,
           COALESCE(SUM(pr.views), 0),
           COALESCE(SUM(pr.likes), 0)
    FROM publish_record pr
    JOIN article a ON a.id = pr.article_id
    WHERE a.ip_id = ?1
      AND pr.published_at IS NOT NULL
      AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
    GROUP BY a.id, a.title
    ORDER BY COALESCE(SUM(pr.views), 0) DESC, a.id ASC
    LIMIT ?4";

/// 阅读数最低的几篇。
const BOTTOM_ARTICLES_SQL: &str = "
    SELECT a.id, a.title,
           COALESCE(SUM(pr.views), 0),
           COALESCE(SUM(pr.likes), 0)
    FROM publish_record pr
    JOIN article a ON a.id = pr.article_id
    WHERE a.ip_id = ?1
      AND pr.published_at IS NOT NULL
      AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
    GROUP BY a.id, a.title
    ORDER BY COALESCE(SUM(pr.views), 0) ASC, a.id ASC
    LIMIT ?4";

/// 查各篇文章的评论条数。
fn count_comments_by_article(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
) -> Result<Vec<(i64, i64)>, String> {
    let mut stmt = conn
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
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "统计各文章评论数失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取各文章评论数的一行失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?);
    }
    Ok(out)
}
```

**并把 `collect` 里的两个空字段填上**（`collect` 里 `trend,` 那一行之后）：

```rust
        trend,
        top_articles: collect_articles(conn, ip_id, &from, &to, Rank::Top)?,
        bottom_articles: collect_articles(conn, ip_id, &from, &to, Rank::Bottom)?,
```

**并把 import 补上 `ArticleStat`**：

```rust
use crate::models::{ArticleStat, Dashboard, DashboardTotals, Platform, PlatformStat, TrendPoint};
```

- [ ] **Step 3：加 5 条新用例**

在 `src-tauri/src/domain/dashboard.rs` 的 `mod tests` 里，**追加**这 5 条：

```rust
    #[test]
    fn the_trend_has_one_point_per_day() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **只在第一天与第三天发**：中间那天要补 0。
        seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);
        seed_publish(&c, ip_id, "乙", "wechat", "2026-12-20 10:00:00", 30, 3);

        let (start, end) = period_of("2026-12-18~2026-12-20");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        assert_eq!(d.trend.len(), 3, "区间里的每一天都要出现: {:?}", d.trend);
        assert_eq!(d.trend[0].date, "2026-12-18", "第一天: {:?}", d.trend);
        assert_eq!(d.trend[0].views, 100, "第一天的阅读数: {:?}", d.trend);
        assert_eq!(d.trend[1].date, "2026-12-19", "第二天: {:?}", d.trend);
        assert_eq!(d.trend[1].published, 0, "没发布的那天补 0: {:?}", d.trend);
        assert_eq!(d.trend[1].views, 0, "没发布的那天补 0: {:?}", d.trend);
        assert_eq!(d.trend[2].date, "2026-12-20", "第三天: {:?}", d.trend);
        assert_eq!(d.trend[2].views, 30, "第三天的阅读数: {:?}", d.trend);
        drop(dir);
    }

    #[test]
    fn the_top_articles_are_ordered_by_views() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);
        seed_publish(&c, ip_id, "乙", "wechat", "2026-12-18 10:00:00", 300, 30);
        seed_publish(&c, ip_id, "丙", "wechat", "2026-12-18 10:00:00", 200, 20);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        let titles: Vec<&str> = d.top_articles.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(
            titles,
            vec!["乙", "丙", "甲"],
            "爆款按阅读数从多到少: {titles:?}"
        );
        drop(dir);
    }

    #[test]
    fn the_bottom_articles_are_ordered_by_views_ascending() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);
        seed_publish(&c, ip_id, "乙", "wechat", "2026-12-18 10:00:00", 300, 30);
        seed_publish(&c, ip_id, "丙", "wechat", "2026-12-18 10:00:00", 200, 20);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        let titles: Vec<&str> = d.bottom_articles.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(
            titles,
            vec!["甲", "丙", "乙"],
            "扑街按阅读数从少到多: {titles:?}"
        );
        drop(dir);
    }

    #[test]
    fn the_article_lists_count_the_comments() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rid = seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);
        crate::domain::test_support::insert_comment(&c, rid, "好", None, None, None).expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        assert_eq!(d.top_articles.len(), 1, "爆款清单: {:?}", d.top_articles);
        assert_eq!(
            d.top_articles[0].comments, 1,
            "文章清单里要有评论数: {:?}",
            d.top_articles
        );
        assert_eq!(d.top_articles[0].views, 100, "浏览量不许被评论放大: {:?}", d.top_articles);
        drop(dir);
    }

    #[test]
    fn the_article_lists_are_capped_at_five() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **造七篇**：清单最多给五条。
        for i in 0..7 {
            seed_publish(
                &c,
                ip_id,
                &format!("文章{i}"),
                "wechat",
                "2026-12-18 10:00:00",
                i,
                0,
            );
        }

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        assert_eq!(d.top_articles.len(), 5, "爆款最多五条: {:?}", d.top_articles);
        assert_eq!(d.bottom_articles.len(), 5, "扑街最多五条: {:?}", d.bottom_articles);
        drop(dir);
    }
```

- [ ] **Step 4：跑测试与 clippy**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
```

**期望**：测试全部通过（**比 Task 2 结束时多 5 条**）；clippy 退出码 0。

- [ ] **Step 5：变异验证（每条用例一次，共 5 处）**

改的仍是 `src-tauri/src/domain/dashboard.rs` 里的**生产代码**。
**备份与还原的规矩与 Task 2 一样**（`cp`，不许 `cp -p`；还原后 `cmp` 逐字比对；
**必须看到 `Compiling ip-desk v0.1.0`**）。

| # | 改坏哪一处 | 该红的用例 |
|---|---|---|
| 1 | `collect_trend` 里 `unwrap_or((0, 0, 0))` → `unwrap_or((1, 1, 1))` | `the_trend_has_one_point_per_day` |
| 2 | `collect_trend` 的 `while day <= end` → `while day < end` | `the_trend_has_one_point_per_day` |
| 3 | `TOP_ARTICLES_SQL` 里 `ORDER BY ... DESC` → `ASC` | `the_top_articles_are_ordered_by_views` |
| 4 | `BOTTOM_ARTICLES_SQL` 里 `ORDER BY ... ASC` → `DESC` | `the_bottom_articles_are_ordered_by_views_ascending` |
| 5 | `collect_articles` 里 `LIMIT ?4` 的参数改成 `ARTICLE_LIST_LEN + 1` | `the_article_lists_are_capped_at_five` |

**还要验一条「评论数不许放大浏览量」**（用例 4 的变异）：

| # | 改坏哪一处 | 该红的用例 |
|---|---|---|
| 6 | `count_comments_by_article` 改成**把评论 JOIN 进 `TOP_ARTICLES_SQL`**（即把 `LEFT JOIN comment` 加到主查询里） | `the_article_lists_count_the_comments` |

**第 6 处不好改**：那要重写一条 SQL 常量。**换个更省事的等价变异**：
把 `TOP_ARTICLES_SQL` 里的 `COALESCE(SUM(pr.views), 0)` 改成 `COALESCE(SUM(pr.views), 0) * 2`——
那会让浏览量翻倍，**`the_article_lists_count_the_comments` 里的 `views == 100` 断言就会红**。

| # | 改坏哪一处 | 该红的用例 |
|---|---|---|
| 6 | `TOP_ARTICLES_SQL` 里 `COALESCE(SUM(pr.views), 0)` → `COALESCE(SUM(pr.views), 0) * 2` | `the_article_lists_count_the_comments` |

- [ ] **Step 6：提交**

```bash
git add src-tauri/src/domain/dashboard.rs
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
feat(domain): 看板的趋势与爆款扑街

趋势按天铺开，区间里的每一天都要出现——没有发布记录的天补 0。
折线图上的洞会被读成「那天断更了」，而补 0 的那天确实没有发布记录，
这两件事长得一样但意思相反。

爆款与扑街按文章合计（同一篇发在四个平台是四条发布记录），
排序键是阅读数，同阅读数时按 article_id 升序（确定性）。
评论数单独查，不参与排序，只展示。

爆款与扑街可以重叠：区间里只有两三篇时，两份清单就是同一批文章。
新增 5 条用例。
```

## Task 4：`commands/dashboard.rs` —— 一个命令与它的注册

**Files:**
- Create: `src-tauri/src/commands/dashboard.rs`
- Modify: `src-tauri/src/commands/mod.rs`
- Modify: `src-tauri/src/lib.rs`

**这一层做什么**：**参数校验与编排**，不做业务规则。
**周期在命令层解析**（与 `commands/feedback.rs` 一致）：解析失败的用户输入
**不该进到查库那一步**。

- [ ] **Step 1：写 `src-tauri/src/commands/dashboard.rs`**

创建 `src-tauri/src/commands/dashboard.rs`：

```rust
//! 看板相关的命令层。
//!
//! **一个命令**：读一屏看板数据。
//!
//! **看板不算额度**：它只查库，不调模型——
//! 额度是给模型请求用的，看板一次都不发。

use crate::domain::dashboard;
use crate::models::Dashboard;
use crate::state::AppState;

/// 读一屏看板数据。
///
/// **`period` 可选**：不传（或传空）就是**最近 30 天**。
///
/// **为什么默认 30 天而不是 7 天**：7 天是复盘的默认（看「刚发的那批」），
/// 看板要看趋势——7 天铺不出形状，30 天才看得出「哪几天在掉」。
///
/// **周期在命令层解析**：解析失败的用户输入**不该进到查库那一步**。
#[tauri::command]
pub async fn get_dashboard(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    period: Option<String>,
) -> Result<Dashboard, String> {
    let pool = state.db().clone();

    // **周期先解析**：用户填的周期不对，一个查询都不该发。
    let period_text = match period.as_deref() {
        Some(p) if !p.trim().is_empty() => p.trim().to_string(),
        _ => crate::domain::period::recent_period(30),
    };
    // **校验只有一份实现**（`domain::period::parse_period`）：
    // 抄一份会漂——校验规则一改，抄的那份就会放行坏文本。
    //
    // **文案里的「看板」两个字**：看板页不该弹出「复盘周期的格式不对」。
    let (start, end) = crate::domain::period::parse_period("看板", &period_text)?;

    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        dashboard::collect(&c, ip_id, start, end)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取看板数据", &e))?
}
```

**注意**：形参叫 `period`，而周期模块也叫 `period`——
**所以模块走全路径**（`crate::domain::period::…`），不做 `use` 引入。
两个同名东西在一个作用域里打架，`use` 进来会遮住模块。

- [ ] **Step 2：在 `commands/mod.rs` 里加模块声明**

`src-tauri/src/commands/mod.rs` 改成：

它**是字母序**的。在 `pub mod comment;` 之后、
`pub mod feedback;` 之前插一行：

```rust
pub mod dashboard;
```

- [ ] **Step 3：在 `lib.rs` 里注册命令**

`src-tauri/src/lib.rs` 改成：

在它的 `tauri::generate_handler![...]` 里，
`commands::feedback::list_digests,` 之后插一行：

```rust
            commands::dashboard::get_dashboard,
```

- [ ] **Step 4：跑测试与 clippy**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
```

**期望**：测试全部通过；clippy 退出码 0。

- [ ] **Step 5：提交**

```bash
git add src-tauri/src/commands/dashboard.rs src-tauri/src/commands/mod.rs src-tauri/src/lib.rs
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
feat(commands): get_dashboard 命令

读一屏看板数据。period 可选，不传就是最近 30 天——7 天是复盘的默认
（看「刚发的那批」），看板要看趋势，30 天才看得出「哪几天在掉」。

周期在命令层解析：解析失败的用户输入不该进到查库那一步。
文案里的「看板」两个字与复盘的「复盘」分开——看板页不该弹出
「复盘周期的格式不对」。
```

---

## Task 5：`get_dashboard` 的 IPC 契约测试

**Files:**
- Create: `src-tauri/tests/dashboard_commands.rs`

**为什么要这条测试**：后端 Rust 侧写的是 `ip_id`，但 tauri-macros 默认
`argument_case = ArgumentCase::Camel`——前端必须发 `ipId`。
**传 snake_case 会得到 "missing required key"，而那是运行期才炸**，编译期看不出来。

**只在 Rust 侧钉「函数名」不够**——**参数键对不上时命令根本进不来**。
所以要**用 mock runtime 真的把命令调起来**。

- [ ] **Step 1：写测试文件**

创建 `src-tauri/tests/dashboard_commands.rs`：

```rust
//! 看板命令的 IPC 契约：**命令名与参数键不得漂移**。
//!
//! 后端 Rust 侧写的是 `ip_id` / `period`，但 tauri-macros 默认
//! `argument_case = ArgumentCase::Camel`——前端必须发 `ipId`。
//! 传 snake_case 会得到 "missing required key"，而那是**运行期**才炸，
//! 编译期看不出来。
//!
//! **写法参照 `src-tauri/tests/publish_commands.rs`**——那边是同一套写法：
//! 用 Tauri 的 mock runtime **真的把命令调起来**，看它收不收这个键。
//!
//! **造数走 `domain::test_support`**：集成测试是外部 crate，
//! 只能用公开 API 造数据，**一处裸 SQL 都不许有**。

use chrono::NaiveDate;
use ip_desk_lib::commands::dashboard;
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
///
/// **造数走 `domain::test_support`**（不写裸 SQL）：
/// 那里的函数直接写库、不走业务规则，是测试专用的后门。
fn mock_app(dir: &Path) -> (tauri::App<MockRuntime>, i64) {
    let pool = db::open(&dir.join("dashboard.db")).expect("打开数据库");
    let store = SettingsStore::new(dir.join("settings.json"));

    // **先建人设与发布记录**。
    // **发布时间钉在 2019 年**：那样无论这条测试哪天跑，
    // 「显式周期」与「默认周期」的结果都稳定——默认周期（最近 30 天）
    // 永远不含它。
    let conn = db::conn(&pool).expect("取连接");
    let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
    let article_id =
        test_support::insert_article(&conn, ip_id, "标题", "正文").expect("建文章");
    let record_id =
        test_support::insert_publish_record(&conn, article_id, "wechat").expect("建发布记录");
    test_support::set_publish_record_published_at(&conn, record_id, "2019-01-03 10:00:00")
        .expect("写发布时间");
    test_support::set_publish_record_metrics(&conn, record_id, 100, 10, 0, 0, 0)
        .expect("写平台数据");
    drop(conn);

    let app = mock_builder()
        .manage(AppState::new(pool, store))
        .invoke_handler(tauri::generate_handler![dashboard::get_dashboard])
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

/// 错误文案里有没有「missing required key」。
fn is_missing_key(err: &Value) -> bool {
    err.to_string().contains("missing required key")
}

/// **camelCase 的键必须被收下**。
#[test]
fn camel_case_keys_are_accepted() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let d = invoke(
        &app,
        "get_dashboard",
        json!({ "ipId": ip_id, "period": "2019-01-01~2019-01-07" }),
    )
    .expect("get_dashboard 应成功");
    assert_eq!(
        d.get("totals").and_then(|v| v.get("published")).and_then(|v| v.as_i64()),
        Some(1),
        "周期里的那条发布记录要算数: {d:?}"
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
    let (app, ip_id) = mock_app(dir.path());

    let err = invoke(
        &app,
        "get_dashboard",
        json!({ "ip_id": ip_id, "period": "2019-01-01~2019-01-07" }),
    )
    .expect_err("snake_case 的键应被拒");
    assert!(
        is_missing_key(&err),
        "get_dashboard 收到 snake_case 的键时应报 missing required key，实际: {err}"
    );
}

/// **响应的键名必须是 camelCase**。
///
/// 前端按 camelCase 取（`d.totals` / `d.topArticles`），
/// 后端改回 snake_case 的话前端就全是 `undefined`——**而且不报错**。
#[test]
fn the_response_uses_camel_case_keys() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let d = invoke(
        &app,
        "get_dashboard",
        json!({ "ipId": ip_id, "period": "2019-01-01~2019-01-07" }),
    )
    .expect("get_dashboard 应成功");
    let obj = d.as_object().expect("响应是个对象");
    for key in [
        "ipId",
        "period",
        "startDate",
        "endDate",
        "totals",
        "platforms",
        "trend",
        "topArticles",
        "bottomArticles",
    ] {
        assert!(obj.contains_key(key), "响应里必须有 {key}: {obj:?}");
    }
    for key in ["ip_id", "start_date", "end_date", "top_articles", "bottom_articles"] {
        assert!(!obj.contains_key(key), "响应里不许有 snake_case 的键 {key}: {obj:?}");
    }
}

/// **四个平台都要在响应里**（没有数据的给 0）。
///
/// 前端的柱状图按这个数组画——少一个平台，那根柱子就没了。
#[test]
fn the_four_platforms_are_in_the_response() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let d = invoke(
        &app,
        "get_dashboard",
        json!({ "ipId": ip_id, "period": "2019-01-01~2019-01-07" }),
    )
    .expect("get_dashboard 应成功");
    let platforms = d
        .get("platforms")
        .and_then(|v| v.as_array())
        .expect("platforms 是数组");
    assert_eq!(platforms.len(), 4, "四个平台都要在: {d:?}");
    let names: Vec<&str> = platforms
        .iter()
        .filter_map(|p| p.get("platform").and_then(|v| v.as_str()))
        .collect();
    assert_eq!(
        names,
        vec!["wechat", "xiaohongshu", "zhihu", "toutiao"],
        "顺序要固定: {names:?}"
    );
}

/// **不传周期时用最近 30 天**。
///
/// **断言的是「周期文本长什么样」**：那 30 天里有没有数据
/// 取决于这条测试哪天跑，断言那个就假红。
#[test]
fn the_default_period_covers_thirty_days() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let d = invoke(&app, "get_dashboard", json!({ "ipId": ip_id, "period": null }))
        .expect("get_dashboard 应成功");
    let period = d.get("period").and_then(|v| v.as_str()).expect("要有周期");
    let (from, to) = period.split_once('~').expect("周期是「起~止」");
    let days = (NaiveDate::parse_from_str(to, "%Y-%m-%d").expect("结束日")
        - NaiveDate::parse_from_str(from, "%Y-%m-%d").expect("起始日"))
    .num_days()
        + 1;
    assert_eq!(days, 30, "默认周期是最近 30 天（含今天）: {period}");
}
```

**并在文件头的 import 里补一行**（`chrono::NaiveDate`）：

```rust
use chrono::NaiveDate;
```

放在 `use ip_desk_lib::commands::dashboard;` 上面。

- [ ] **Step 2：跑测试**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1 --test dashboard_commands
```

**期望**：5 条全绿。

**再跑一遍全量**（确认没碰坏别的）：

```bash
cargo test --manifest-path src-tauri/Cargo.toml -j 1
```

**再跑一遍 clippy**（集成测试也在 `--all-targets` 里）：

```bash
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
```

- [ ] **Step 3：变异验证（每条用例一次，共 5 处）**

改的是**生产代码**（`src-tauri/src/commands/dashboard.rs`、
`src-tauri/src/models.rs`、`src-tauri/src/domain/dashboard.rs`）。
**备份与还原的规矩与 Task 2 一样**（`cp`，不许 `cp -p`；还原后 `cmp` 逐字比对；
**必须看到 `Compiling ip-desk v0.1.0`**）。

| # | 改坏哪一处 | 该红的用例 |
|---|---|---|
| 1 | `commands/dashboard.rs` 里形参 `period` 改名成 `period_text` | `camel_case_keys_are_accepted`（前端发的 `period` 收不到了） |
| 2 | `commands/dashboard.rs` 里形参 `ip_id` 改名成 `profile_id` | `camel_case_keys_are_accepted`（**实测**：连带 `the_response_uses_camel_case_keys` / `the_four_platforms_are_in_the_response` / `the_default_period_covers_thirty_days` 也红——它们都先撞上「命令没成功」。**`snake_case_keys_are_rejected` 照样绿**） |
| 3 | `models.rs` 里 `Dashboard` 的 `#[serde(rename_all = "camelCase")]` 删掉 | `the_response_uses_camel_case_keys` |
| 4 | `domain/dashboard.rs` 里 `for p in Platform::ALL` → `for p in [Platform::Wechat, Platform::Zhihu]` | `the_four_platforms_are_in_the_response` |
| 5 | `commands/dashboard.rs` 里 `recent_period(30)` → `recent_period(7)` | `the_default_period_covers_thirty_days` |

**第 2 条为什么红的是 camelCase 那条（订正）**：形参改名改的是**命令要的那个键**
——`ip_id` 改成 `profile_id` 之后，宏要的键从 `ipId` 变成 `profileId`，
前端发的 `ipId` **收不到了**。所以红的是「camelCase 的键必须被收下」那条。
**`snake_case_keys_are_rejected` 照样绿**：它发的 `ip_id` 本来就被拒，
改名之后**更**被拒——那条用例钉的是「snake_case 会被拒」，
它对「键叫什么」不敏感。**一条用例只钉它该钉的那一件事**，
这正是要它存在的理由。

- [ ] **Step 4：提交**

```bash
git add src-tauri/tests/dashboard_commands.rs
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
test: get_dashboard 的 IPC 契约

用 mock runtime 真的把命令调起来：camelCase 的键必须被收下，
snake_case 的键必须被拒，响应的键名必须是 camelCase，
四个平台都要在，不传周期时用最近 30 天。

参数键对不上时命令根本进不来（「missing required key」），
那只在运行期才炸，编译期看不出来——所以要有这条测试。
```

## Task 6：前端类型与 api 层

**Files:**
- Modify: `src/types/models.ts`
- Create: `src/api/dashboard.ts`
- Create: `src/api/__tests__/dashboard.test.ts`

**这一层做什么**：**只把后端的返回搬过来**，不加工、不缓存、不弹提示。
**弹提示在 store 层**（`withToast`），**页面层不再重复 try/catch**。

- [ ] **Step 1：给 `src/types/models.ts` 加 5 个 interface**

`src/types/models.ts` 改成：

**在 `PLATFORM_LABELS` 之后、`PlatformVariant` 之前**插入下面这 5 个 interface：

```ts
/** 看板的一屏数据。 */
export interface Dashboard {
  /** 人设 id。 */
  ipId: number
  /** 周期文本（`起始日~结束日`）。 */
  period: string
  /** 起始日（`YYYY-MM-DD`）。 */
  startDate: string
  /** 结束日（`YYYY-MM-DD`）。 */
  endDate: string
  /** 这段时间的合计。 */
  totals: DashboardTotals
  /** 四个平台各自的合计（顺序固定，没有数据的平台也给 0）。 */
  platforms: PlatformStat[]
  /** 每天一行（区间里的每一天都在，没有发布记录的天补 0）。 */
  trend: TrendPoint[]
  /** 阅读数最高的五篇。 */
  topArticles: ArticleStat[]
  /** 阅读数最低的五篇。 */
  bottomArticles: ArticleStat[]
}

/** 这段时间的合计。 */
export interface DashboardTotals {
  /** 发布条数（数的是发布记录，不是文章）。 */
  published: number
  /** 阅读合计。 */
  views: number
  /** 点赞合计。 */
  likes: number
  /** 收藏合计。 */
  saves: number
  /** 转发合计。 */
  shares: number
  /** 涨粉合计。 */
  fans: number
  /** 评论条数。 */
  comments: number
}

/** 一个平台在这段时间里的合计。 */
export interface PlatformStat {
  /** 四个平台里的哪一个（取值与 `PLATFORM_LABELS` 的键一致）。 */
  platform: Platform
  /** 发布条数（数的是发布记录，不是文章）。 */
  published: number
  /** 阅读合计。 */
  views: number
  /** 点赞合计。 */
  likes: number
  /** 收藏合计。 */
  saves: number
  /** 转发合计。 */
  shares: number
  /** 涨粉合计。 */
  fans: number
  /** 评论条数。 */
  comments: number
}

/** 某一天的合计（趋势图上的一个点）。 */
export interface TrendPoint {
  /** 那一天（`YYYY-MM-DD`）。 */
  date: string
  /** 那天的发布条数。 */
  published: number
  /** 那天的阅读合计。 */
  views: number
  /** 那天的点赞合计。 */
  likes: number
}

/** 一篇文章在这段时间里的合计（爆款与扑街清单上的一行）。 */
export interface ArticleStat {
  /** 文章 id。 */
  articleId: number
  /** 文章标题。 */
  title: string
  /** 阅读合计（这篇发在所有平台上的合计）。 */
  views: number
  /** 点赞合计。 */
  likes: number
  /** 评论条数。 */
  comments: number
}
```

- [ ] **Step 2：写 `src/api/dashboard.ts`**

创建 `src/api/dashboard.ts`：

```ts
import { invokeApi } from './client'
import type { Dashboard } from '../types/models'

/**
 * 读一屏看板数据。
 *
 * `period` 不传就是**最近 30 天**（含今天）。
 *
 * **参数名是 camelCase**：后端 `#[tauri::command]` 的形参是 `ip_id` / `period`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`——
 * 发 snake_case 会得到 "missing required key"，**而且那是运行期才炸**。
 */
export const getDashboard = (ipId: number, period?: string | null) =>
  invokeApi<Dashboard>('get_dashboard', { ipId, period: period ?? null })
```

- [ ] **Step 3：写 api 层的测试**

创建 `src/api/__tests__/dashboard.test.ts`：

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 这里替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { invoke } from '@tauri-apps/api/core'
import { getDashboard } from '../dashboard'

describe('dashboard api', () => {
  beforeEach(() => {
    // **先重置 mock**：否则上一条用例的调用会混进这一条的断言里。
    vi.mocked(invoke).mockReset()
  })

  it('get_dashboard 把 ipId 放进具名参数', async () => {
    vi.mocked(invoke).mockResolvedValue({} as never)
    await getDashboard(7)
    expect(vi.mocked(invoke)).toHaveBeenCalledWith('get_dashboard', { ipId: 7, period: null })
  })

  it('get_dashboard 带周期时把周期传过去', async () => {
    vi.mocked(invoke).mockResolvedValue({} as never)
    await getDashboard(7, '2026-12-18~2026-12-24')
    expect(vi.mocked(invoke)).toHaveBeenCalledWith('get_dashboard', {
      ipId: 7,
      period: '2026-12-18~2026-12-24',
    })
  })

  /**
   * **返回值原样透传**：封装不许吞掉后端的结果，
   * 也不许把它换成别的东西。
   */
  it('invoke 的返回值原样透传给调用方', async () => {
    const dashboard = {
      ipId: 7,
      period: '2026-12-18~2026-12-24',
      startDate: '2026-12-18',
      endDate: '2026-12-24',
      totals: {
        published: 1,
        views: 100,
        likes: 10,
        saves: 0,
        shares: 0,
        fans: 0,
        comments: 0,
      },
      platforms: [],
      trend: [],
      topArticles: [],
      bottomArticles: [],
    }
    vi.mocked(invoke).mockResolvedValue(dashboard as never)
    const got = await getDashboard(7)
    expect(got).toEqual(dashboard)
  })
})
```

- [ ] **Step 4：跑测试与类型检查**

```bash
pnpm exec vitest run src/api/__tests__/dashboard.test.ts
pnpm exec vue-tsc --noEmit
```

**期望**：3 条前端用例全绿；`vue-tsc` 退出码 0。

- [ ] **Step 5：变异验证（一条用例一处，共 4 处）**

**做法**（一次只改一处；改的是**生产代码**）：

1. `cp src/api/dashboard.ts target/.mut/dashboard.ts.bak`（**`cp`，不许 `cp -p`**）
2. 改坏下面表格里的那一处
3. `pnpm exec vitest run src/api/__tests__/dashboard.test.ts` —— 该红的用例必须**红**
4. `cp target/.mut/dashboard.ts.bak src/api/dashboard.ts`（**当前 mtime 的 `cp`**）
5. `cmp target/.mut/dashboard.ts.bak src/api/dashboard.ts` —— **必须逐字节相同**
6. 重跑 —— 必须**全绿**

**不许删断言让测试变绿**，**不许改测试**。

| # | 改坏哪一处 | 该红的用例 |
|---|---|---|
| 1 | `src/api/dashboard.ts` 里命令名 `'get_dashboard'` → `'get_dashboards'` | `get_dashboard 把 ipId 放进具名参数` |
| 2 | `src/api/dashboard.ts` 的参数对象里删掉 `period: period ?? null` | `get_dashboard 带周期时把周期传过去`（连带第 1 条也红） |
| 3 | `src/api/dashboard.ts` 的返回值被吞掉：`invokeApi<Dashboard>(...)` 后面接 `.then(() => null as unknown as Dashboard)` | `invoke 的返回值原样透传给调用方` |
| 4 | `src/api/dashboard.ts` 的形参 `ipId: number` → `ipId: string` | **这一处由 `pnpm exec vue-tsc --noEmit` 报红来验**（vitest 不做类型检查，跑它只会「绿」） |

**第 2 条为什么连带第 1 条也红**：第 1 条断言的是
`toHaveBeenCalledWith('get_dashboard', { ipId: 7, period: null })`——
`period` 这个键本来就在期望里，删掉它那条断言也不成立。**两条钉的是不同的键**：
第 1 条钉「命令名与 `ipId`」，第 2 条钉「`period` 原样传过去」。

**第 4 条为什么不用 vitest 验**：vitest 是 `environment: 'node'`，
**不做类型检查**——`ipId` 从 `number` 变成 `string` 时，
`expect(got).toEqual(dashboard)` 照样绿（两边都是同一个字面量对象）。
**唯一能钉住它的是 `vue-tsc`**：改坏后 `pnpm exec vue-tsc --noEmit` **退出码非 0**，
还原后**退出码 0**。

**`src/types/models.ts` 在这一层没有护栏——这是实话**：
Task 6 结束时那 5 个 interface **还没有任何消费方**（store 在 Task 7、页面在 Task 8），
vitest 与 `vue-tsc` 都碰不到字段名。
那些字段名在两个地方被钉住：**Task 7/Task 8 里读它的代码**（字段名写错，`vue-tsc` 报红），
以及 **Task 5 的 Rust 侧契约测试**（它断言响应里是 `ipId` / `topArticles` 这些 camelCase 键）。
**别指望在本任务里靠变异验出类型字段名错了。**

- [ ] **Step 6：提交**

```bash
git add src/types/models.ts src/api/dashboard.ts src/api/__tests__/dashboard.test.ts
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
feat(web): 看板的前端类型与 api 层

types/models.ts 加 5 个 interface（Dashboard / DashboardTotals / PlatformStat /
TrendPoint / ArticleStat），字段名与后端 models.rs 一一对应。

api/dashboard.ts 是 invoke 的薄封装：参数名 camelCase（发 snake_case 会得到
missing required key，而且那是运行期才炸）。

新增 3 条用例。
```

---

## Task 7：前端 store 与两个公共件

**Files:**
- Create: `src/stores/dashboard.ts`
- Create: `src/utils/period.ts`
- Create: `src/utils/scopedState.ts`
- Create: `src/utils/__tests__/period.test.ts`
- Create: `src/utils/__tests__/scopedState.test.ts`
- Create: `src/stores/__tests__/dashboard.test.ts`

**这一层做什么**：**存状态**（数据、加载中、失败、问过没有）与**两个纯函数**
（算最近 N 天的周期文本、按人设读的数据该显示哪一档状态）。

**为什么把 `ipScopedState` 抽出来**：它现在住在 `src/pages/Settings.vue` 里。
看板页也要用同一套档位——**手抄两份迟早漂**（顺序或文案差一个字，
界面就开始说错话）。抽成公共件，设置页在 Task 8 改成 import 它。

- [ ] **Step 1：写 `src/utils/period.ts`**

创建 `src/utils/period.ts`：

```ts
/**
 * 前端算「最近 N 天」的周期文本。
 *
 * **口径与后端一致**（`src-tauri/src/domain/period.rs`）：
 * `起始日~结束日`，**含今天**，`N` 是天数不是「往回退几天」
 * （`recentPeriod(7)` 覆盖今天在内的 7 天，跨度 6 天）。
 *
 * **为什么前端也要有一份**：周期输入框要显示一个**默认的初值**（实算出来的周期文本），
 * 而后端算出来的周期只有发过去才知道——等它回来再显示，
 * 输入框会先空着再跳一下。
 *
 * **两边必须一致**：不一致的话，用户看到的默认值与后端实际算的会差一天。
 * **同一套算法，两处各写一遍**（Rust 一份、TS 一份）——
 * **改一处要记得改另一处**。
 */
export function recentPeriod(days: number): string {
  // **天数小于 1 一律按 1 天算**（后端 `recent_period` 的口径）：
  // 不然起始日晚于结束日，周期文本成了「倒着的一段」。
  const n = Math.max(1, Math.floor(days))
  const end = new Date()
  // **用 `setDate` 而不是减毫秒**：减毫秒是按「一天恒为 24 小时」算的，
  // 遇上**夏令时**（那一天有 23 小时或 25 小时）就会差一天；
  // `setDate` 走的是**日历算法**（`getDate()` 减 N 天，跨月自动进位，
  // 夏令时切换的那天也对）。
  const start = new Date(end.getTime())
  start.setDate(end.getDate() - (n - 1))
  return `${formatDate(start)}~${formatDate(end)}`
}

/**
 * 把一个 `Date` 格式成 `YYYY-MM-DD`（**本地时区**）。
 *
 * **不用 `toISOString`**：那是 UTC，跨时区会差一天——
 * 用户在东八区看到的「今天」会比后端算的「今天」早一天。
 */
function formatDate(d: Date): string {
  const y = d.getFullYear()
  const m = String(d.getMonth() + 1).padStart(2, '0')
  const day = String(d.getDate()).padStart(2, '0')
  return `${y}-${m}-${day}`
}
```

- [ ] **Step 2：写 `src/utils/scopedState.ts`**

创建 `src/utils/scopedState.ts`：

```ts
/**
 * 按人设读的数据的**五档状态**（页面级）。
 *
 * **档位顺序一个字都不能改**：
 * 「还没有选中人设」→ 读取中（`loading`）→ 读取失败（`failed`）
 * → 正在读取…（`!loaded`）→ 空。
 * 顺序背后的理由写在 `src/stores/prompt.ts` 与
 * `src/stores/feedback.ts` 的 `loaded` 注释里——**别在这里另讲一套**。
 *
 * **为什么抽成文件**：设置页与看板页都要用这套档位，
 * 语义**必须完全一致**，手抄两份迟早漂（顺序或文案差一个字，
 * 界面就开始说错话）。
 *
 * **「还没有选中人设」是页面级的那一档**：有没有选中人设
 * store 不知道（人设的选中状态住在 `src/stores/ip.ts` 里），
 * 所以**由调用方把它传进来**。
 *
 * @param hasIp    有没有选中人设
 * @param loading  store 正在读
 * @param failed   上一次读失败
 * @param loaded   这个 store 问过了（成功、失败、被顶掉都算）
 * @param hasData  归属校验之后**有没有**数据
 * @param emptyText 没有数据那一档的文案
 */
export function ipScopedState(
  hasIp: boolean,
  loading: boolean,
  failed: boolean,
  loaded: boolean,
  hasData: boolean,
  emptyText: string,
): ScopedState {
  if (!hasIp) return { kind: 'text', text: '还没有选中人设' }
  if (loading) return { kind: 'text', text: '读取中' }
  if (failed) {
    return {
      kind: 'tag',
      text: '读取失败',
      type: 'warning',
      // **失败那一档要告诉用户怎么重试**：光挂一个标签，用户没法重试。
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

/** 状态档的形状。 */
export type ScopedState = {
  /** `tag` 渲染成标签，`text` 渲染成灰色小字。 */
  kind: 'tag' | 'text'
  /** 这一档的文案（空串 = 什么都不说）。 */
  text: string
  /** 标签的颜色（只有 `tag` 那一档用得上）。 */
  type?: 'warning'
  /** 标签旁边的小字（告诉用户怎么重试）。 */
  hint?: string
}
```

- [ ] **Step 3：写 `src/stores/dashboard.ts`**

创建 `src/stores/dashboard.ts`：

```ts
import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { getDashboard } from '../api/dashboard'
import { withToast } from '../api/client'
import type { Dashboard } from '../types/models'

export const useDashboardStore = defineStore('dashboard', () => {
  /** 看板数据（**null = 还没有数据**，不是「读到了空」）。 */
  const dashboard = ref<Dashboard | null>(null)
  /** 「读失败」与「还没有数据」要分开。 */
  const failed = ref(false)
  /** 正在读。 */
  const loading = ref(false)
  /**
   * **已经问过了**（成功、失败、被别的请求顶掉都算）。
   *
   * **用来区分「还没读」与「读了是空的」**：
   * 界面在第一次请求回来之前说「这段时间里没有发布记录」，
   * 那是在断言「从来没有过发布记录」。
   *
   * **它是「store 级」的**：回答的是「**这个 store 问过没有**」，
   * 不是「当前这个人设问过没有」——一旦置真就**再也不复位**。
   * （口径与 `src/stores/feedback.ts` 一致，先例在那边。）
   */
  const loaded = ref(false)
  /**
   * **界面上正在看的人设 id。**
   *
   * **看板是每个人设各自的空间**：把甲的数据带到乙上，
   * 界面上就是「乙的名下摆着甲的数」。
   *
   * **它和 `viewedPeriod` 是一对**：看板是「人设 × 周期」两个维度的空间。
   */
  const viewedIpId = ref<number | null>(null)
  /**
   * **界面上正在看的周期文本。**
   *
   * **它和 `viewedIpId` 是一对**：看板是「**人设 × 周期**」两个维度的空间——
   * 换了人设是**换了一个空间**，换了周期是**同一个空间里的另一段时间**，
   * 但两种换法都得**清空旧数据**。
   *
   * **不清空就是在骗人**：读在飞时页面上还摆着上一周期的合计与图表，
   * 而输入框里已经是新周期；读失败时更糟——「读取失败」的标签旁边
   * 还挂着一整屏上一周期的数字。
   *
   * **`null` = 用后端默认**（最近 30 天）。
   */
  const viewedPeriod = ref<string | null>(null)

  /**
   * **在途请求的序号**。
   *
   * 用途与 `src/stores/feedback.ts` 的 `digestsSeq` 一样：
   * 只有最后一次请求能写数据、才能收掉 `loading`。
   */
  let dashSeq = 0

  /** 这段时间的合计（还没读到时是 `null`）。 */
  const totals = computed(() => dashboard.value?.totals ?? null)

  /**
   * 读这个人设的看板数据。
   *
   * **`period` 不传就是最近 30 天**（后端的默认）。
   *
   * **换人设或换周期就换看板空间**：旧数据会**立刻**清空（趁在请求之前）。
   *
   * **返回「读到没有」**：读失败或被别的请求顶掉时给 `false`。
   */
  async function load(ipId: number, period?: string | null): Promise<boolean> {
    // **周期文本就是「用后端默认」的写法**：`undefined` 与 `null` 一视同仁。
    const key = period ?? null
    // **换人设或换周期就换看板空间**：看板是「人设 × 周期」两个维度的空间，
    // 把甲的数据带到乙上，界面上就是「乙的名下摆着甲的数」；
    // 把上一周期的数带到新周期上，界面上就是「新周期里摆着上一周期的数」。
    if (viewedIpId.value !== ipId || viewedPeriod.value !== key) {
      viewedIpId.value = ipId
      viewedPeriod.value = key
      // **换人设或换周期立刻清空数据**：清空要**趁在请求之前**——
      // 请求失败时数据不会更新，旧数据会一直赖着，那正是本条要防的错位。
      dashboard.value = null
      // **`failed` 也一起复位**：上一次读失败留下的标记，
      // 不能挂到新的人设或新周期的界面上——那等于在说「这一屏读失败了」，
      // 而它**还没读**。
      failed.value = false
      // **`loaded` 不复位**（口径与 `src/stores/feedback.ts` 一致）：
      // 紧接着就有一次读在飞，那次读会把它置真。
    }
    const seq = ++dashSeq
    loading.value = true
    try {
      const data = await withToast(getDashboard(ipId, period), '读取看板数据')
      // **问过了**（成功、失败、被顶掉都算）：
      // 界面据此说「正在读取…」还是「这段时间里没有发布记录」。
      //
      // **置真写在序号检查之前**：被顶掉的那次读**确实问过了**，
      // 只是答案被丢弃了——「问过了」与「拿到答案了」是两件事。
      // （先例与理由见 `src/stores/feedback.ts` 里 `loaded` 的那段注释。）
      loaded.value = true
      // **被顶掉了**：别人发起了更新的请求，我的响应作废——
      // 这时返回 `false`，**不要**把 store 上（此刻是别人的）数据当成自己的。
      if (seq !== dashSeq) return false
      if (!data) {
        failed.value = true
        return false
      }
      dashboard.value = data
      failed.value = false
      return true
    } finally {
      // 只有最后一次请求结束时才把 loading 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === dashSeq) loading.value = false
    }
  }

  return {
    dashboard, failed, loading, loaded, viewedIpId, viewedPeriod, totals, load,
  }
})
```

- [ ] **Step 4：写两个公共件的测试**

创建 `src/utils/__tests__/period.test.ts`：

```ts
import { describe, expect, it } from 'vitest'
import { recentPeriod } from '../period'

/** 今天的 `YYYY-MM-DD`（本地时区）。 */
function today(): string {
  const d = new Date()
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
}

/** 把 `YYYY-MM-DD` 变成 UTC 毫秒数（用来算天数差）。 */
function dayNumber(text: string): number {
  const [y, m, d] = text.split('-').map(Number)
  return Date.UTC(y, m - 1, d)
}

describe('period util', () => {
  /**
   * **前后各取一次**：只取一次的话，跨过午夜的那一瞬间
   * 「取到的今天」与「算出来的今天」会差一天，测试假红。
   */
  it('最近 7 天含今天', () => {
    const before = today()
    const p = recentPeriod(7)
    const after = today()
    const [start, end] = p.split('~')
    expect([before, after], '周期要含今天').toContain(end)
    expect(
      (dayNumber(end!) - dayNumber(start!)) / 86400000,
      '7 天（含今天）是 6 天跨度',
    ).toBe(6)
  })

  it('最近 1 天就是今天', () => {
    const before = today()
    const p = recentPeriod(1)
    const after = today()
    const [start, end] = p.split('~')
    expect(start).toBe(end)
    expect([before, after]).toContain(end)
  })

  it('0 天按 1 天算', () => {
    // **不然起始日晚于结束日**，周期文本成了「倒着的一段」。
    const [start, end] = recentPeriod(0).split('~')
    expect(start).toBe(end)
  })

  /**
   * **负数天数也按 1 天算。**
   *
   * 口径与后端 `src-tauri/src/domain/period.rs` 的 `recent_period` 一致：
   * **天数小于 1 一律按 1 天算**——不然起始日晚于结束日，
   * 周期文本成了「倒着的一段」。
   *
   * **顺带钉住 `Math.floor` 的取整口径**：小数天数**向下取整**，
   * 不是四舍五入（7.9 天按 7 天算）；负的小数也一样取整后再按 1 天算。
   */
  it('负数天数按 1 天算', () => {
    const [start, end] = recentPeriod(-3).split('~')
    expect(start, '-3 天按 1 天算').toBe(end)

    const [negStart, negEnd] = recentPeriod(-3.9).split('~')
    expect(negStart, '负的小数天数也按 1 天算').toBe(negEnd)

    const [fracStart, fracEnd] = recentPeriod(7.9).split('~')
    expect(
      (dayNumber(fracEnd!) - dayNumber(fracStart!)) / 86400000,
      '7.9 天向下取整成 7 天（含今天是 6 天跨度）',
    ).toBe(6)
  })

  /**
   * **周期文本是定宽的**（整串断言）。
   *
   * **两半都要定宽**，而且**中间那个 `~` 不能少**：
   * 后端 `parse_period` 对 `~` 两边的格式是硬要求——
   * `2026-1-2`（月份与日期不补零）过不了位宽检查，会被拒掉。
   */
  it('周期文本是定宽的', () => {
    const period = recentPeriod(30)
    expect(period).toMatch(/^\d{4}-\d{2}-\d{2}~\d{4}-\d{2}-\d{2}$/)
  })
})
```

创建 `src/utils/__tests__/scopedState.test.ts`：

```ts
import { describe, expect, it } from 'vitest'
import { ipScopedState } from '../scopedState'

describe('scoped state', () => {
  it('没有选中人设时是那一档', () => {
    expect(ipScopedState(false, false, false, false, false, '还没有数据').text).toBe('还没有选中人设')
  })

  /**
   * **读取中排在读取失败前面**。
   *
   * 重读在飞的时候上一轮的 `failed` 可能还是真的，
   * 界面这时应该说「读取中」——说「失败」是**过期**的结论。
   */
  it('读取中排在读取失败前面', () => {
    expect(ipScopedState(true, true, true, false, false, '还没有数据').text).toBe('读取中')
  })

  it('读取失败那一档是标签并带重试提示', () => {
    const s = ipScopedState(true, false, true, false, false, '还没有数据')
    expect(s.kind).toBe('tag')
    expect(s.text).toBe('读取失败')
    expect(s.hint).toContain('重新读取')
  })

  it('还没问过时是正在读取', () => {
    expect(ipScopedState(true, false, false, false, false, '还没有数据').text).toBe('正在读取…')
  })

  it('有数据时不说话', () => {
    // **最后一档是「还没有…」**：有数据时说它就是假话。
    expect(ipScopedState(true, false, false, true, true, '还没有数据').text).toBe('')
  })

  it('没数据时是那一档的文案', () => {
    expect(ipScopedState(true, false, false, true, false, '还没有复盘').text).toBe('还没有复盘')
  })
})
```

- [ ] **Step 5：写 store 的测试**

**这六条用例的实参是挑过的，不是随手填的**：

- **第 1 条** `hasIp=false` → 走第一档。
- **第 2 条**（读取中排在读取失败前面）**`failed` 故意取 `true`**：
  只有 `loading` 与 `failed` 同时为真，两条分支的先后才测得出来——
  把 `if (loading)` 与 `if (failed)` 对调，这一条立刻红。
  （`failed=false` 时那条分支根本够不着，变异打不红它。）
- **第 3 条** `failed=true` → 走失败那一档（标签 + 重试提示）。
- **第 4 条** `loaded=false` → 走「正在读取…」。
- **第 5、6 条**（有数据时不说话 / 没数据时是那一档的文案）
  **`failed` 故意取 `false`**：`failed=true` 时 `if (failed)` 先命中，
  后面的 `hasData` 与 `emptyText` 两档**根本走不到**——
  断言就会变成在测「读取失败」那一档，测的东西全错了。

创建 `src/stores/__tests__/dashboard.test.ts`：

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { setActivePinia, createPinia } from 'pinia'

const { getDashboardMock } = vi.hoisted(() => ({ getDashboardMock: vi.fn() }))

vi.mock('../../api/dashboard', () => ({
  getDashboard: getDashboardMock,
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

import { useDashboardStore } from '../dashboard'

/**
 * 造一屏看板数据。
 *
 * **`ipId` 是参数**：看板属于某一个人设，把 `ipId` 硬编码成 1，
 * 那些「归属」相关的代码在测试里就成了死代码。
 */
function board(ipId = 1, views = 100) {
  return {
    ipId,
    period: '2026-12-18~2026-12-24',
    startDate: '2026-12-18',
    endDate: '2026-12-24',
    totals: {
      published: 1,
      views,
      likes: 10,
      saves: 0,
      shares: 0,
      fans: 0,
      comments: 0,
    },
    platforms: [],
    trend: [],
    topArticles: [],
    bottomArticles: [],
  }
}

describe('dashboard store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    getDashboardMock.mockReset()
  })

  it('读到的看板就是后端给的那一屏', async () => {
    getDashboardMock.mockResolvedValue(board())
    const store = useDashboardStore()
    await store.load(1)
    expect(store.dashboard?.totals.views).toBe(100)
    expect(store.totals?.published).toBe(1)
  })

  it('读失败时 failed 是 true', async () => {
    getDashboardMock.mockRejectedValue(new Error('boom'))
    const store = useDashboardStore()
    await store.load(1)
    expect(store.failed).toBe(true)
  })

  it('读失败之后 loaded 也是 true', async () => {
    // **问过了，只是没拿到答案**——那是 `failed` 负责说的话。
    getDashboardMock.mockRejectedValue(new Error('boom'))
    const store = useDashboardStore()
    await store.load(1)
    expect(store.loaded).toBe(true)
  })

  it('读成功之后 loaded 是 true', async () => {
    getDashboardMock.mockResolvedValue(board())
    const store = useDashboardStore()
    await store.load(1)
    expect(store.loaded, '问过了就该说「读过了」').toBe(true)
  })

  /**
   * **被别的请求顶掉之后也算问过了。**
   *
   * 被顶掉的那次读**确实问过了**，只是答案被丢弃了——
   * 「问过了」与「拿到答案了」是两件事。
   *
   * **这条钉住 `loaded` 的置真时机**：它写在序号检查**之前**。
   */
  it('被别的请求顶掉之后 loaded 也是 true', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    let releaseSecond: (v: unknown) => void = () => {}
    getDashboardMock
      .mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
      .mockImplementationOnce(() => new Promise((r) => { releaseSecond = r }))
    const store = useDashboardStore()
    const p1 = store.load(1)
    // 第二个请求把第一个顶掉了。
    const p2 = store.load(2)

    // **被顶掉的那个先回来**：它的答案被丢弃了，但**问过了**。
    releaseFirst(board(1))
    await p1
    expect(store.loaded, '被顶掉的那次读也是问过了').toBe(true)

    releaseSecond(board(2))
    await p2
    expect(store.loaded).toBe(true)
  })

  it('读之前 loaded 是 false', () => {
    const store = useDashboardStore()
    expect(store.loaded, '还没读就不能说「读过了」').toBe(false)
  })

  it('读的时候 loading 是 true，读完是 false', async () => {
    let release: (v: unknown) => void = () => {}
    getDashboardMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const store = useDashboardStore()
    const p = store.load(1)
    expect(store.loading, '读的时候要转圈').toBe(true)
    release(board())
    await p
    expect(store.loading, '读完就不该再转圈').toBe(false)
  })

  /**
   * **换人设立刻清空数据。**
   *
   * 看板是每个人设各自的空间：甲的数据赖在乙的界面上，
   * 用户看到的就是「乙的名下摆着甲的数」。
   * 清空必须**趁在请求之前**——请求失败时数据不会更新，旧数据会一直赖着。
   */
  it('换人设立刻清空数据', async () => {
    getDashboardMock.mockResolvedValue(board(1))
    const store = useDashboardStore()
    await store.load(1)
    expect(store.dashboard).not.toBeNull()

    let release: (v: unknown) => void = () => {}
    getDashboardMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const p = store.load(2)
    expect(store.dashboard, '换人设后旧数据不该还赖着').toBeNull()

    release(board(2))
    await p
  })

  /**
   * **换周期立刻清空数据。**
   *
   * 看板是「人设 × 周期」两个维度的空间：
   * 旧周期的数挂在新周期的输入框下面，那是在骗人；
   * 读失败时更糟——「读取失败」的标签旁边还摆着一整屏上一周期的数字。
   *
   * 清空必须**趁在请求之前**——请求失败时数据不会更新，旧数据会一直赖着。
   */
  it('换周期立刻清空数据', async () => {
    getDashboardMock.mockResolvedValue(board(1))
    const store = useDashboardStore()
    await store.load(1, '2026-12-18~2026-12-24')
    expect(store.dashboard).not.toBeNull()
    expect(store.viewedPeriod, '这屏数据属于哪个周期').toBe('2026-12-18~2026-12-24')

    // **同一个人设，换一个周期**。
    let release: (v: unknown) => void = () => {}
    getDashboardMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const p = store.load(1, '2026-12-01~2026-12-07')
    expect(store.dashboard, '换周期后旧周期的数不该还赖着').toBeNull()

    release(board(1))
    await p
    expect(store.viewedPeriod, '这屏数据属于新周期').toBe('2026-12-01~2026-12-07')
  })

  /**
   * **慢的旧请求回来不覆盖新请求的结果。**
   *
   * 连点两个人设时两个请求都在飞，先发的可能后到。
   */
  it('慢的旧请求回来不覆盖新请求的结果', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    getDashboardMock.mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
    const store = useDashboardStore()
    const p1 = store.load(1)

    getDashboardMock.mockResolvedValue(board(2, 200))
    await store.load(2)
    expect(store.dashboard?.totals.views).toBe(200)

    releaseFirst(board(1, 100))
    const r1 = await p1
    expect(store.dashboard?.totals.views, '旧请求的结果不该覆盖新的').toBe(200)
    expect(r1, '被顶掉的请求不该说「读到了」').toBe(false)
  })

  it('旧请求先回来时 loading 仍是 true', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    let releaseSecond: (v: unknown) => void = () => {}
    getDashboardMock
      .mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
      .mockImplementationOnce(() => new Promise((r) => { releaseSecond = r }))
    const store = useDashboardStore()
    const p1 = store.load(1)
    const p2 = store.load(2)

    releaseFirst(board(1))
    await p1
    expect(store.loading, '还有一个请求在飞就不该停转圈').toBe(true)

    releaseSecond(board(2))
    await p2
    expect(store.loading, '都回来了才停转圈').toBe(false)
  })

  it('换人设时 failed 复位', async () => {
    getDashboardMock.mockRejectedValue(new Error('boom'))
    const store = useDashboardStore()
    await store.load(1)
    expect(store.failed).toBe(true)

    let release: (v: unknown) => void = () => {}
    getDashboardMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const p = store.load(2)
    expect(store.failed, '换人设后不该还挂着上一个人设的失败').toBe(false)

    release(board(2))
    await p
    expect(store.failed).toBe(false)
  })

  /**
   * **读失败之后再读成功要清掉 failed。**
   *
   * 上一次失败不代表现在还失败——否则界面会一直停在「读取失败」上。
   */
  it('读失败之后再读成功要清掉 failed', async () => {
    getDashboardMock.mockRejectedValue(new Error('boom'))
    const store = useDashboardStore()
    await store.load(1)
    expect(store.failed).toBe(true)

    getDashboardMock.mockResolvedValue(board())
    await store.load(1)
    expect(store.failed).toBe(false)
    expect(store.dashboard).not.toBeNull()
  })

  /** **load 的返回值说的是「我这次读到没有」。** */
  it('读成功时 load 返回 true', async () => {
    getDashboardMock.mockResolvedValue(board())
    const store = useDashboardStore()
    const ok = await store.load(1)
    expect(ok, '读到了就该说「读到了」').toBe(true)
  })

  it('读失败时 load 返回 false', async () => {
    getDashboardMock.mockRejectedValue(new Error('boom'))
    const store = useDashboardStore()
    const ok = await store.load(1)
    expect(ok, '没读到就不能说「读到了」').toBe(false)
  })

  it('viewedIpId 记着这份看板属于谁', async () => {
    getDashboardMock.mockResolvedValue(board())
    const store = useDashboardStore()
    await store.load(1)
    expect(store.viewedIpId).toBe(1)
  })
})
```

- [ ] **Step 6：跑测试与类型检查**

```bash
pnpm exec vitest run src/utils src/stores/__tests__/dashboard.test.ts
pnpm exec vue-tsc --noEmit
```

**期望**：全部绿；`vue-tsc` 退出码 0。

- [ ] **Step 7：变异验证（一条用例一处，共 20 处）**

**做法**（一次只改一处；改的是**生产代码**）：

1. `cp <被改的文件> target/.mut/<文件名>.bak`（**`cp`，不许 `cp -p`**）
2. 改坏下面表格里的那一处
3. `pnpm exec vitest run src/utils src/stores/__tests__/dashboard.test.ts` —— 该红的用例必须**红**
4. `cp target/.mut/<文件名>.bak <被改的文件>`（**当前 mtime 的 `cp`**）
5. `cmp target/.mut/<文件名>.bak <被改的文件>` —— **必须逐字节相同**
6. 重跑 —— 必须**全绿**

**不许删断言让测试变绿**，**不许改测试**。

| # | 改坏哪一处 | 该红的用例 |
|---|---|---|
| 1 | `src/utils/period.ts` 的 `start.setDate(end.getDate() - (n - 1))` → `start.setDate(end.getDate() - n)` | `最近 7 天含今天`（连带下面两条也红） |
| 2 | `src/utils/period.ts` 的 `const n = Math.max(1, Math.floor(days))` → `const n = Math.max(2, Math.floor(days))` | `最近 1 天就是今天`（连带 `0 天按 1 天算`） |
| 3 | `src/utils/period.ts` 的 `const n = Math.max(1, Math.floor(days))` → `const n = Math.floor(days)` | `0 天按 1 天算` |
| 4 | `src/utils/period.ts` 的 `formatDate` 里 `String(d.getMonth() + 1).padStart(2, '0')` → `.padStart(3, '0')` | `周期文本是定宽的`（连带上面两条也红） |
| 5 | `src/utils/scopedState.ts` 的 `if (!hasIp) return …` → `if (false) return …` | `没有选中人设时是那一档` |
| 6 | `src/utils/scopedState.ts` 里 `if (loading)` 与 `if (failed)` 两个分支**对调** | `读取中排在读取失败前面` |
| 7 | `src/utils/scopedState.ts` 的 `hint: '点页面右上角的「重新读取」重试'` → 删掉这一行 | `读取失败那一档是标签并带重试提示` |
| 8 | `src/utils/scopedState.ts` 的 `if (!loaded) return { kind: 'text', text: '正在读取…' }` → `text: '正在读取'`（去掉省略号） | `还没问过时是正在读取` |
| 9 | `src/utils/scopedState.ts` 的 `if (hasData) return { kind: 'text', text: '' }` → `text: '有数据'` | `有数据时不说话` |
| 10 | `src/utils/scopedState.ts` 的 `return { kind: 'text', text: emptyText }` → `text: '还没有数据'`（写死） | `没数据时是那一档的文案` |
| 11 | `src/stores/dashboard.ts` 的 `dashboard.value = data` → `dashboard.value = null` | `读到的看板就是后端给的那一屏`（实测连带 `换人设立刻清空数据`、`慢的旧请求回来不覆盖新请求的结果` 也红——共 3 条） |
| 12 | `src/stores/dashboard.ts` 的 `if (!data) { failed.value = true; return false }` → `failed.value = false` | `读失败时 failed 是 true` |
| 13 | `src/stores/dashboard.ts` 的 `loaded.value = true` → `loaded.value = false` | `读失败之后 loaded 也是 true` |
| 14 | `src/stores/dashboard.ts` 的 `const loaded = ref(false)` → `const loaded = ref(true)` | `读之前 loaded 是 false` |
| 15 | `src/stores/dashboard.ts` 的 `loading.value = true` → 删掉这一行 | `读的时候 loading 是 true，读完是 false` |
| 16 | `src/stores/dashboard.ts` 换人设那段里的 `dashboard.value = null` → 删掉这一行 | `换人设立刻清空数据` |
| 17 | `src/stores/dashboard.ts` 的 `if (seq !== dashSeq) return false` → 删掉这一行 | `慢的旧请求回来不覆盖新请求的结果` |
| 18 | `src/stores/dashboard.ts` 的 `if (seq === dashSeq) loading.value = false` → `loading.value = false` | `旧请求先回来时 loading 仍是 true` |
| 19 | `src/stores/dashboard.ts` 换人设那段里的 `failed.value = false` → 删掉这一行 | `换人设时 failed 复位` |
| 20 | `src/stores/dashboard.ts` 的 `viewedIpId.value = ipId` → `viewedIpId.value = null` | `viewedIpId 记着这份看板属于谁`（**实测只红这一条**：换人设那段照跑——`viewedIpId` 初值是 `null`，`viewedIpId.value !== ipId` 对每次 `load` 都成立，所以第 16、19 两条不受影响） |

**第 1、2、3、4 条为什么互相连带**：那四条用例盯的是**同一个公式**
（`起始日 = 结束日 - (N - 1)`，`N` 最小是 1）。
它们从四个角度钉它：跨度、1 天、0 天、定宽。
**一处改动会同时打红几条——那说明它们盯的是同一处**，不是用例写重了。

**第 6 条为什么是对调而不是删掉**：这一档的顺序本身就是要守的东西
（重读在飞的时候上一轮的 `failed` 可能还是真的，界面这时要说「读取中」）。
删掉 `if (loading)` 那条用例也会红，但**对调**才说得清「顺序反了会怎样」。

**第 20 条为什么只红那一条**：`viewedIpId` 一旦不更新，
「换人设就换看板空间」那个判断**并不会**永远不成立——
`viewedIpId` 的初值是 `null`，而 `ipId` 是数字，
`viewedIpId.value !== ipId` 恒为真，所以换人设那段**每次 `load` 都照跑**。
第 16、19 条靠的不是 `viewedIpId` 被更新，而是**那段代码确实执行了**。
（实测：第 20 条只红 `viewedIpId 记着这份看板属于谁` 这一条。）

- [ ] **Step 8：提交**

```bash
git add src/stores/dashboard.ts src/utils/period.ts src/utils/scopedState.ts src/utils/__tests__/period.test.ts src/utils/__tests__/scopedState.test.ts src/stores/__tests__/dashboard.test.ts
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
feat(web): 看板的 store 与两个公共件

stores/dashboard.ts：口径照 stores/feedback.ts——序号守卫、loaded 在序号检查
**之前**置真且永不复位、换人设立刻清空数据并复位 failed。

utils/period.ts：算「最近 N 天」的周期文本，含今天，N 是天数不是往回退几天。
口径与后端 domain/period.rs 一致（那边是 Rust 那一份，改一处记得改另一处）。

utils/scopedState.ts：把「按人设读的数据该显示哪一档状态」从 pages/Settings.vue
抽出来——设置页与看板页**都要用同一套档位**，手抄两份迟早漂。

新增 20 条用例（period 4 条 + scopedState 6 条 + store 10 条）。
```

- [ ] **Step 9：M2 的修复——store 也要记周期**

**这是审查提出来的真问题**：看板是**「人设 × 周期」两个维度**的空间，
但 store 只记了人设（`viewedIpId`）。**换周期时旧数据会赖着**——
页面上摆着上一周期的合计与图表，而输入框里已经是新周期；
读失败时更糟——「读取失败」的标签旁边还挂着一整屏上一周期的数字。

**改什么**（`src/stores/dashboard.ts`）：

1. **加 `viewedPeriod`**：与 `viewedIpId` 是一对，记「这屏数据属于哪段周期」。
   `null` = 用后端默认（最近 30 天）。
2. **换人设或换周期都清空数据**：判断从
   `viewedIpId.value !== ipId` 改成
   `viewedIpId.value !== ipId || viewedPeriod.value !== key`，
   **`key = period ?? null`**（`undefined` 与 `null` 一视同仁）。
   清空仍然**趁在请求之前**，`failed` 也一起复位。

**加什么用例**（`src/stores/__tests__/dashboard.test.ts`，共 7 条）：

| 用例 | 钉的是哪一件事 |
|---|---|
| `读成功之后 loaded 是 true` | 读到东西之后 `loaded` 是真 |
| `被别的请求顶掉之后 loaded 也是 true` | **被顶掉的那次读也算「问过了」**（`loaded` 写在序号检查**之前**） |
| `换周期立刻清空数据` | 换周期时旧周期的数**立刻**清掉；`viewedPeriod` 跟着换 |
| `读失败之后再读成功要清掉 failed` | 上一次失败不代表现在还失败 |
| `读成功时 load 返回 true` | `load` 的返回值说的是「我这次读到没有」 |
| `读失败时 load 返回 false` | 同上 |
| （period 那条）`负数天数按 1 天算` | 天数小于 1 一律按 1 天算；小数**向下取整**（7.9 天按 7 天算） |

**再加两处变异**（接在上面那张 20 行的表后面）：

| # | 改坏哪一处 | 该红的用例 |
|---|---|---|
| 21 | `src/stores/dashboard.ts` 的 `if (viewedIpId.value !== ipId \|\| viewedPeriod.value !== key)` → `if (viewedIpId.value !== ipId)` | `换周期立刻清空数据` |
| 22 | `src/stores/dashboard.ts` 换空间那段里的 `viewedPeriod.value = key` → 删掉这一行 | `换周期立刻清空数据` |

**第 21 条与第 22 条为什么都红同一条用例**：那一条用例既断言
「换周期后旧数据立刻清掉」，也断言「`viewedPeriod` 记着新周期」。
第 21 条改的是**判断**（周期变了算不算换空间），第 22 条改的是**记账**
（换空间时没记下新周期）——两处坏了同一条断言就塌。

**还有两处措辞与注释的修正**（同一个提交里）：

- `src/utils/period.ts` 的注释：**夏令时**那天的解释要改
  （减毫秒是按「一天恒为 24 小时」算的，夏令时那天差一天）；
  「占位的默认值」的说法改成「默认的初值（实算出来的周期文本）」。
- `src/utils/__tests__/period.test.ts`：**周期文本是定宽的**那条改成整串断言
  （两半都要定宽，中间那个 `~` 不能少——后端 `parse_period` 对 `~` 两边
  的位宽是硬要求）。

**提交**：

```bash
git add src/stores/dashboard.ts src/utils/period.ts src/utils/__tests__/period.test.ts src/stores/__tests__/dashboard.test.ts
```

提交信息写进 UTF-8 文件后 `git commit -F <file> -- <显式路径>`：

```
fix(web): 看板的 store 记周期，换周期与读失败都要清干净

看板是「人设 × 周期」两个维度的空间：换了人设是换了一个空间，
换了周期是同一个空间里的另一段时间——两种换法都得清空旧数据。
不清空就是在骗人：读在飞时页面上还摆着上一周期的合计与图表，
读失败时更糟——「读取失败」的标签旁边还挂着一整屏上一周期的数字。

store 里加 viewedPeriod，与 viewedIpId 是一对。
换周期立刻清空数据，并补齐 loaded 的置真时机与 load 返回值的断言。

另修三处：负数天数按 1 天算（小数向下取整，口径与后端一致）、
周期文本整串定宽的断言、夏令时那段的解释与「默认值」的措辞。
```

## Task 8：图表层与看板页

**Files:**
- Create: `src/charts/theme.ts`
- Create: `src/charts/__tests__/theme.test.ts`
- Create: `src/components/ChartCanvas.vue`
- Modify: `src/pages/Dashboard.vue`
- Modify: `src/pages/Settings.vue`

**这一层做什么**：**把 store 上的数画出来**。领域层给的是数，图表层给的是形状，
页面层把两者摆在一起。

**为什么自己写 `ChartCanvas.vue` 而不装 `vue-echarts`**：`vue-echarts` 是**新依赖**
（`package.json` 里没有），而 `echarts` 6.1.0 **已经在了**。本切片的硬约定是
**不新增任何依赖**。自己写一个 40 行的薄封装：`init` → `setOption` →
`ResizeObserver` 里 `resize` → 卸载时 `dispose`。**行为全在自己手里**。

**按需注册**：用 `echarts/core` 的 `use()` 逐个注册——柱状图、折线图、网格、
图例、提示框、Canvas 渲染器。饼图、地图那些**不会**进包。

- [ ] **Step 1：写 `src/charts/theme.ts`**

创建 `src/charts/theme.ts`：

```ts
/**
 * 看板图表的**统一色板与共用片段**。
 *
 * **规范写在计划书第二节**（`docs/superpowers/plans/2026-12-10-s8-dashboard.md`
 * 的「二、图表规范」）：分类色四个平台各占一个颜色、**跨图不变**；
 * 中性色给文字与线；y 轴从 0 起；只留横向网格线。
 *
 * **为什么颜色要集中在一个文件里**：散在各页面上，迟早两家图上
 * 「公众号」一个是蓝一个是橙——**颜色一乱，图就在骗人**。
 *
 * **这个文件不许 `import` echarts 的运行时**（只 `import type`）：
 * 它被 vitest 的 node 环境用例直接引进来，
 * 运行时依赖会拖进一整个浏览器库。
 */
import type { EChartsCoreOption } from 'echarts/core'
import { PLATFORM_LABELS } from '../types/models'
import type { Platform, PlatformStat, TrendPoint } from '../types/models'

/**
 * 四个平台的分类色（**定性色**：颜色本身带信息）。
 *
 * **跨图不变**：平台对比图里的公众号是蓝的，
 * 别处的公众号也得是蓝的——颜色是**这一栏的标签**，不是装饰。
 *
 * **为什么是这四个色值**：这是一套分类色，相邻两色在色相上分得开，
 * 色盲用户靠明度差也能分辨。**不许按平台名取色**
 * （比如小红书配粉红）——那样颜色就成了装饰，读图时没有信息。
 */
export const PLATFORM_COLORS: Record<Platform, string> = {
  wechat: '#4C78A8',
  xiaohongshu: '#F58518',
  zhihu: '#54A24B',
  toutiao: '#E45756',
}

/** 中性色（文字与线）。 */
export const NEUTRAL = {
  /** 轴标签、次要文字（白底上约 5.9:1，过 4.5:1）。 */
  text: '#5B6470',
  /** 横向网格线（浅灰细线，不抢数据）。 */
  grid: '#E6E8EB',
  /** 坐标轴线、零基线（比网格线深一档）。 */
  axis: '#C8CCD2',
}

/**
 * 趋势线的颜色。
 *
 * **刻意不用四个平台色里的任何一个**：那四个颜色在别处都表示「某个平台」，
 * 趋势线是**所有平台合计**的一条线——借用平台色会让人以为这条线是某个平台的。
 */
export const TREND_COLOR = '#3A424E'

/**
 * 千分位（`10000` 读作 `10,000`）。
 *
 * **阅读数常常上万**：`10000` 与 `10,000` 是同一个数，
 * 后者一眼就能看出「几万」，前者得数零。
 */
export function formatCount(n: number): string {
  return n.toLocaleString('zh-CN')
}

/** 平台色。 */
export function platformColor(p: Platform): string {
  return PLATFORM_COLORS[p]
}

/**
 * 平台对比柱状图。
 *
 * **单系列**：一根柱子一个平台，**不要图例**——x 轴上的平台名就是图例，
 * 图例是多余的。
 *
 * **每根柱子上方标数值**：能直接标在图上的数字，
 * 就不要让用户去网格线之间估。
 *
 * @param metric 画哪个数：`published`（发布条数）或 `views`（阅读数）
 */
export function platformBarOption(
  rows: PlatformStat[],
  metric: 'published' | 'views',
): EChartsCoreOption {
  const metricName = metric === 'published' ? '发布' : '阅读'
  // **tooltip 里要显示那个数**：ECharts 的 formatter 回调拿到的
  // `axisValue` 是**轴上的标签**（平台名），数要从自己这份数据里找回来。
  const byLabel = new Map<string, number>()
  rows.forEach((r) => byLabel.set(PLATFORM_LABELS[r.platform], r[metric]))
  return {
    grid: { left: 8, right: 24, top: 28, bottom: 8, containLabel: true },
    tooltip: {
      trigger: 'axis',
      axisPointer: { type: 'shadow' },
      // **参数要写明类型**：ECharts 的选项类型是开放索引签名，
      // 不写的话 `params` 是隐式 `any`，`strict` 下直接报错。
      formatter: (params: unknown): string => {
        const list = (Array.isArray(params) ? params : [params]) as Array<{
          axisValue?: string
        }>
        const label = list[0]?.axisValue ?? ''
        const v = byLabel.get(label)
        if (v == null) return label
        return `${label}<br/>${metricName} ${formatCount(v)}`
      },
    },
    xAxis: {
      type: 'category',
      data: rows.map((r) => PLATFORM_LABELS[r.platform]),
      axisLine: { lineStyle: { color: NEUTRAL.axis } },
      axisTick: { show: false },
      axisLabel: { color: NEUTRAL.text },
    },
    yAxis: {
      type: 'value',
      // **零基线**：y 轴不从 0 起，一根 100 的柱与一根 110 的柱
      // 会被画成「差了 10 倍」——**图在撒谎**。
      min: 0,
      axisLabel: { color: NEUTRAL.text },
      // **只留横向的网格线**：x 方向的网格线一律关掉。
      splitLine: { lineStyle: { color: NEUTRAL.grid, width: 1 } },
    },
    series: [
      {
        type: 'bar',
        data: rows.map((r) => ({
          value: r[metric],
          itemStyle: { color: platformColor(r.platform) },
        })),
        // **标注优先**：数值直接标在柱子上方。
        label: { show: true, position: 'top', color: NEUTRAL.text },
      },
    ],
  }
}

/**
 * 每日阅读趋势折线图。
 *
 * **只画一条线**（每日阅读数）：阅读（几千）与点赞（几十）差一个数量级，
 * 画在**同一根轴**上，点赞那条线会贴着底走——
 * **两个量级不同的东西不能共用一根轴**。
 *
 * **tooltip 里给全量**：那天的发布 / 阅读 / 点赞三个数
 * （后端 `TrendPoint` 就这三个）。
 *
 * **不逐点标数**：点太密，标了就是一团糊——用 tooltip。
 */
export function trendLineOption(points: TrendPoint[]): EChartsCoreOption {
  const byDate = new Map<string, TrendPoint>()
  points.forEach((p) => byDate.set(p.date, p))
  return {
    grid: { left: 8, right: 24, top: 28, bottom: 8, containLabel: true },
    tooltip: {
      trigger: 'axis',
      // **参数要写明类型**：理由同 `platformBarOption`。
      formatter: (params: unknown): string => {
        const list = (Array.isArray(params) ? params : [params]) as Array<{
          axisValue?: string
        }>
        const date = list[0]?.axisValue ?? ''
        const p = byDate.get(date)
        if (!p) return date
        return [
          date,
          `发布 ${formatCount(p.published)}`,
          `阅读 ${formatCount(p.views)}`,
          `点赞 ${formatCount(p.likes)}`,
        ].join('<br/>')
      },
    },
    xAxis: {
      type: 'category',
      data: points.map((p) => p.date),
      boundaryGap: false,
      axisLine: { lineStyle: { color: NEUTRAL.axis } },
      axisTick: { show: false },
      // **日期多的时候标签会挤成一团**：`hideOverlap` 让 ECharts
      // 自己挑能放下的那些显示。
      axisLabel: { color: NEUTRAL.text, hideOverlap: true },
    },
    yAxis: {
      type: 'value',
      // **零基线**：理由同 `platformBarOption`。
      min: 0,
      axisLabel: { color: NEUTRAL.text },
      splitLine: { lineStyle: { color: NEUTRAL.grid, width: 1 } },
    },
    series: [
      {
        type: 'line',
        name: '每日阅读',
        // **数据项用 `{ value }` 的形状**（不是裸数字）：
        // 柱状与折线共用同一种数据项形状——`series[0].data[i].value`
        // 是这一列的读法，工具与用例都按它来。
        data: points.map((p) => ({ value: p.views })),
        showSymbol: false,
        lineStyle: { color: TREND_COLOR, width: 2 },
        itemStyle: { color: TREND_COLOR },
      },
    ],
  }
}
```

- [ ] **Step 2：写 `src/charts/__tests__/theme.test.ts`**

创建 `src/charts/__tests__/theme.test.ts`：

```ts
import { describe, expect, it } from 'vitest'
import { PLATFORM_COLORS, formatCount, platformBarOption, trendLineOption } from '../theme'
import type { PlatformStat, TrendPoint } from '../../types/models'

/**
 * 从 option 里读要断言的那几个字段。
 *
 * **为什么要转一次**：`EChartsCoreOption` 的字段类型是开放的
 * （ECharts 用的是索引签名，字段值是 `unknown`），
 * 不转一下就没法读 `series[0].data[0].value`。
 */
function shape(option: unknown) {
  return option as {
    yAxis: { min: number }
    series: Array<{
      type: string
      data: Array<{ value: number; itemStyle: { color: string } }>
      label: { show: boolean; position: string }
    }>
  }
}

/** 造四个平台的合计（数字随便给，测试只关心形状与颜色）。 */
function platformRows(): PlatformStat[] {
  return [
    { platform: 'wechat', published: 3, views: 300, likes: 30, saves: 0, shares: 0, fans: 0, comments: 5 },
    { platform: 'xiaohongshu', published: 2, views: 200, likes: 20, saves: 0, shares: 0, fans: 0, comments: 4 },
    { platform: 'zhihu', published: 1, views: 100, likes: 10, saves: 0, shares: 0, fans: 0, comments: 0 },
    { platform: 'toutiao', published: 0, views: 0, likes: 0, saves: 0, shares: 0, fans: 0, comments: 0 },
  ]
}

describe('chart theme', () => {
  it('大数字给千分位', () => {
    expect(formatCount(12345)).toBe('12,345')
    expect(formatCount(0)).toBe('0')
  })

  it('四个平台四个颜色，且两两不同', () => {
    const colors = Object.values(PLATFORM_COLORS)
    expect(colors).toHaveLength(4)
    // **撞色就分不出是哪个平台了**——四个平台是四个色，不能少。
    expect(new Set(colors).size, '两个平台撞色就分不出是哪个了').toBe(4)
  })

  it('柱状图的四根柱子对得上数据，颜色是各平台的颜色', () => {
    const opt = shape(platformBarOption(platformRows(), 'views'))
    expect(opt.series).toHaveLength(1)
    expect(opt.series[0].type).toBe('bar')
    expect(opt.series[0].data.map((d) => d.value)).toEqual([300, 200, 100, 0])
    expect(opt.series[0].data.map((d) => d.itemStyle.color)).toEqual([
      PLATFORM_COLORS.wechat,
      PLATFORM_COLORS.xiaohongshu,
      PLATFORM_COLORS.zhihu,
      PLATFORM_COLORS.toutiao,
    ])
  })

  it('柱状图从零起，数值标在柱子上方', () => {
    // **y 轴不从 0 起，图就在撒谎**——100 与 110 会被画成差了十倍。
    const opt = shape(platformBarOption(platformRows(), 'published'))
    expect(opt.yAxis.min).toBe(0)
    expect(opt.series[0].label.show).toBe(true)
    expect(opt.series[0].label.position).toBe('top')
  })

  it('趋势图只画一条线，线上是每天的阅读数', () => {
    const points: TrendPoint[] = [
      { date: '2026-12-18', published: 1, views: 100, likes: 10 },
      { date: '2026-12-19', published: 0, views: 0, likes: 0 },
    ]
    const opt = shape(trendLineOption(points))
    // **只画一条**：阅读与点赞差一个数量级，共用一根轴会让点赞那条贴着底走。
    expect(opt.series).toHaveLength(1)
    expect(opt.series[0].type).toBe('line')
    expect(opt.series[0].data.map((d) => d.value)).toEqual([100, 0])
    expect(opt.yAxis.min).toBe(0)
  })
})
```

- [ ] **Step 3：写 `src/components/ChartCanvas.vue`**

创建 `src/components/ChartCanvas.vue`：

```vue
<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, watch } from 'vue'
import * as echarts from 'echarts/core'
import { BarChart, LineChart } from 'echarts/charts'
import { GridComponent, LegendComponent, TooltipComponent } from 'echarts/components'
import { CanvasRenderer } from 'echarts/renderers'
import type { EChartsCoreOption } from 'echarts/core'

/**
 * ECharts 的薄封装。
 *
 * **只注册用得到的**：`echarts/core` 的按需注册让包里只打进柱状图与折线图，
 * 饼图、地图那些统统不进来。
 *
 * **`TooltipComponent` 自带轴指示器**：它的 `install` 里会顺带装上
 * `axisPointer`，所以 `trigger: 'axis'` 不用另外注册组件。
 */
echarts.use([
  BarChart,
  LineChart,
  GridComponent,
  LegendComponent,
  TooltipComponent,
  CanvasRenderer,
])

const props = withDefaults(
  defineProps<{
    /** 图表配置（由 `src/charts/theme.ts` 拼出来）。 */
    option: EChartsCoreOption
    /** 画布高度（像素）。 */
    height?: number
  }>(),
  { height: 260 },
)

/** 画布的容器元素。 */
const el = ref<HTMLDivElement | null>(null)
/** ECharts 实例。 */
let chart: echarts.ECharts | null = null
/** 尺寸变化的观察者（窗口缩放、侧边栏折叠都会改画布宽高）。 */
let observer: ResizeObserver | null = null

onMounted(() => {
  if (!el.value) return
  chart = echarts.init(el.value)
  chart.setOption(props.option)
  observer = new ResizeObserver(() => chart?.resize())
  observer.observe(el.value)
})

watch(
  () => props.option,
  (option) => {
    // **整体替换，不合并**：上一张图的系列（比如换周期后平台数变了）
    // 留在新图里就是**幽灵数据**。
    chart?.setOption(option, true)
  },
)

onBeforeUnmount(() => {
  observer?.disconnect()
  observer = null
  // **必须 dispose**：不销毁的话画布与事件监听会一直留着，
  // 反复进出这个页面会越堆越多。
  chart?.dispose()
  chart = null
})
</script>

<template>
  <!--
    **高度用行内样式**：仓库里没有 `<style>` 块（一条都没有），
    这里跟着仓库的约定走，不新开一个样式文件。
  -->
  <div ref="el" :style="{ height: `${props.height}px`, width: '100%' }" />
</template>
```

- [ ] **Step 4：重写 `src/pages/Dashboard.vue`**

`src/pages/Dashboard.vue` 改成：

它**现在是 9 行占位**，整个替换成：

```vue
<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import {
  NButton,
  NCard,
  NDivider,
  NInput,
  NSelect,
  NStatistic,
  NTag,
  NText,
} from 'naive-ui'
import { useIpStore } from '../stores/ip'
import { useDashboardStore } from '../stores/dashboard'
import { ipScopedState } from '../utils/scopedState'
import { recentPeriod } from '../utils/period'
import { formatCount, platformBarOption, trendLineOption } from '../charts/theme'
import ChartCanvas from '../components/ChartCanvas.vue'
import type { Dashboard } from '../types/models'

const ipStore = useIpStore()
const dashStore = useDashboardStore()

/** 人设下拉项。看板是按人设分的，所以先要有人设。 */
const ipOptions = computed(() =>
  ipStore.ips.map((p) => ({ label: p.name || `未命名 #${p.id}`, value: p.id })),
)

/**
 * 周期输入框的内容。
 *
 * **默认给「最近 30 天」的实算值**（不是空串）：空串是「用后端默认」，
 * 而后端默认也是最近 30 天——两边一致，但输入框里写着一个用户看得懂的周期
 * 比写着一个空框好。**留空就是用后端的默认**。
 */
const periodText = ref(recentPeriod(30))

/**
 * 这一屏看板数据（**属于当前选中的人设**的那一份）。
 *
 * **共享状态会串**：看板住在共享的 store 里，它属于**最后一次读的那个 id**
 * （`viewedIpId`）。没人被选中时，store 上挂着的可能是**上一个人设**的数据——
 * 那是别人的东西，不许显示。
 */
const board = computed<Dashboard | null>(() =>
  ipStore.currentId != null && dashStore.viewedIpId === ipStore.currentId
    ? dashStore.dashboard
    : null,
)

/** 状态档（五档，顺序与文案见 `src/utils/scopedState.ts`）。 */
const state = computed(() =>
  ipScopedState(
    ipStore.currentId != null,
    dashStore.loading,
    dashStore.failed,
    dashStore.loaded,
    board.value != null,
    '这段时间里没有发布记录',
  ),
)

/** 平台对比：发布条数。 */
const publishedOption = computed(() =>
  platformBarOption(board.value?.platforms ?? [], 'published'),
)
/** 平台对比：阅读数。 */
const viewsOption = computed(() => platformBarOption(board.value?.platforms ?? [], 'views'))
/** 每日阅读趋势。 */
const trendOption = computed(() => trendLineOption(board.value?.trend ?? []))

/** 读这一屏。 */
async function reload() {
  const ipId = ipStore.currentId
  if (ipId == null) return
  // **留空就是用后端的默认周期**（最近 30 天）——
  // 空串是坏文本，传过去会被后端拒掉。
  await dashStore.load(ipId, periodText.value.trim() || null)
}

/**
 * 换人设：换完立刻重读这一屏。
 *
 * **不用 `watch` 盯着 `currentId`**：`onMounted` 里 `ensureSelected()` 也会改它，
 * 盯着就会多发一趟请求——两趟请求回来时，界面上可能是旧的那一趟。
 */
async function onIpChange(value: string | number | null) {
  if (value == null) return
  ipStore.view(Number(value))
  await reload()
}

onMounted(async () => {
  await ipStore.loadIps()
  await ipStore.ensureSelected()
  await reload()
})
</script>

<template>
  <n-card title="数据看板" :bordered="false">
    <template #header-extra>
      <!--
        **用普通 `div` 而不是 `n-space`**：naive-ui 的 `n-space` 给每个子元素
        写死 `key="1"`，条件渲染的子元素会把 Vue 的头尾同步打断，
        扫出重复 key 的警告（先例与解释见 `src/pages/Materials.vue` 里那段注释）。
        这里三个子元素里有两个是条件渲染的，所以不用 `n-space`。
      -->
      <div style="display: flex; align-items: center; gap: 8px">
        <n-select
          v-if="ipOptions.length"
          :value="ipStore.currentId"
          :options="ipOptions"
          placeholder="选择人设"
          style="width: 200px"
          @update:value="onIpChange"
        />
        <n-input
          v-model:value="periodText"
          placeholder="周期，例：2026-12-18~2026-12-24（留空 = 最近 30 天）"
          style="width: 320px"
        />
        <n-button type="primary" :loading="dashStore.loading" @click="reload">
          重新读取
        </n-button>
      </div>
    </template>

    <!--
      **状态档（五档）**：档位顺序与文案见 `src/utils/scopedState.ts`。
      「读取失败」那一档**旁边补一句小字**告诉用户怎么重试——
      这一页的入口是**页面右上角**那个「重新读取」。
      （按钮名与设置页那个同名：`ipScopedState` 里那句重试提示
      在两页上都成立，一句文案不许只在一页为真。）
    -->
    <div style="display: flex; align-items: center; gap: 8px">
      <n-tag v-if="state.kind === 'tag'" :type="state.type ?? 'default'" size="small">
        {{ state.text }}
      </n-tag>
      <n-text v-else-if="state.text" depth="3" style="font-size: 12px">
        {{ state.text }}
      </n-text>
      <n-text v-if="state.hint" depth="3" style="font-size: 12px">
        {{ state.hint }}
      </n-text>
    </div>

    <!-- **有数据才画**：空的那一档在上面已经说过了。 -->
    <template v-if="board">
      <!--
        **合计区是四个数字格，不画比例条**：阅读与点赞差一个数量级，
        按比例画条形，点赞与评论那两条会被压成看不见的一条线——**那图在骗人**。
        **也不标转化率**：数据不支持的时候说出来就是谎。
      -->
      <div
        style="display: grid; grid-template-columns: repeat(4, 1fr); gap: 16px; margin-top: 16px"
      >
        <n-statistic label="发布">{{ formatCount(board.totals.published) }}</n-statistic>
        <n-statistic label="阅读">{{ formatCount(board.totals.views) }}</n-statistic>
        <n-statistic label="点赞">{{ formatCount(board.totals.likes) }}</n-statistic>
        <n-statistic label="评论">{{ formatCount(board.totals.comments) }}</n-statistic>
      </div>

      <n-divider style="margin: 16px 0" />

      <div style="display: grid; grid-template-columns: 1fr 1fr; gap: 16px">
        <div>
          <n-text strong>各平台发布条数</n-text>
          <chart-canvas :option="publishedOption" :height="240" />
        </div>
        <div>
          <n-text strong>各平台阅读数</n-text>
          <chart-canvas :option="viewsOption" :height="240" />
        </div>
      </div>

      <n-divider style="margin: 16px 0" />

      <n-text strong>每日阅读趋势</n-text>
      <chart-canvas :option="trendOption" :height="260" />

      <n-divider style="margin: 16px 0" />

      <!--
        **爆款与扑街可以重叠**：区间里只有两三篇文章时，两份清单就是同一批。
        **这不是 bug**——总比为了「不重叠」而少给一条强。
      -->
      <div style="display: grid; grid-template-columns: 1fr 1fr; gap: 16px">
        <div>
          <n-text strong>爆款（阅读最高的五篇）</n-text>
          <div v-if="board.topArticles.length">
            <div
              v-for="a in board.topArticles"
              :key="a.articleId"
              style="display: flex; gap: 12px; padding: 4px 0"
            >
              <span style="flex: 1">{{ a.title }}</span>
              <n-text depth="3" style="font-size: 12px">阅读 {{ formatCount(a.views) }}</n-text>
              <n-text depth="3" style="font-size: 12px">点赞 {{ formatCount(a.likes) }}</n-text>
              <n-text depth="3" style="font-size: 12px">评论 {{ formatCount(a.comments) }}</n-text>
            </div>
          </div>
          <n-text v-else depth="3" style="font-size: 12px">这段时间里没有发布记录</n-text>
        </div>
        <div>
          <n-text strong>扑街（阅读最低的五篇）</n-text>
          <div v-if="board.bottomArticles.length">
            <div
              v-for="a in board.bottomArticles"
              :key="a.articleId"
              style="display: flex; gap: 12px; padding: 4px 0"
            >
              <span style="flex: 1">{{ a.title }}</span>
              <n-text depth="3" style="font-size: 12px">阅读 {{ formatCount(a.views) }}</n-text>
              <n-text depth="3" style="font-size: 12px">点赞 {{ formatCount(a.likes) }}</n-text>
              <n-text depth="3" style="font-size: 12px">评论 {{ formatCount(a.comments) }}</n-text>
            </div>
          </div>
          <n-text v-else depth="3" style="font-size: 12px">这段时间里没有发布记录</n-text>
        </div>
      </div>
    </template>
  </n-card>
</template>
```

- [ ] **Step 5：改 `src/pages/Settings.vue`——删掉本地的档位函数**

**为什么改**：Task 7 把「按人设读的数据该显示哪一档状态」抽到了
`src/utils/scopedState.ts`。设置页里那份**手抄的**必须删掉，
不然就有两份口径——**哪天改了一处，界面就开始说错话**。

`src/pages/Settings.vue` 改成三处：

1. **加 import**——在 `import { useFeedbackStore } from '../stores/feedback'` 那一行**下面**加：

```ts
import { ipScopedState } from '../utils/scopedState'
```

2. **删掉本地的函数与类型**——从

   ```
   /**
    * 两张卡共用的**状态档**（五档）。
   ```

   那一整段注释开始，删到

   ```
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
   ```

   这一整段结束（含 `type ScopedState = { … }` 那个类型）。
   **档位语义一个字都不许改**——改的是**住在哪**，不是**是什么**。

3. **两个调用点多传第一个参数**（`hasIp`）：

```ts
/** 复盘摘要那张卡的状态档。 */
const digestState = computed(() =>
  ipScopedState(
    ipStore.currentId != null,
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
    ipStore.currentId != null,
    promptStore.loading,
    promptStore.failed,
    promptStore.loaded,
    versionsOfCurrentIp.value.length > 0,
    '还没有版本',
  ),
)
```

**顺带把模板里那处注释指准**：模板里「**这五档由 `ipScopedState` 统一算**：两张卡共用同一个函数，
手抄两份迟早漂（理由见那个函数的注释）。」改成：

```
**这五档由 `ipScopedState` 统一算**（`src/utils/scopedState.ts`）：两张卡共用同一个函数，
手抄两份迟早漂（理由见那个文件的注释）。
```

**为什么用 `ipStore.currentId != null` 而不是 `!ipStore.currentId`**：`0` 不是 `null`，
`!= null` 才是「有没有选中」的正确问法。（人设 id 从 1 开始，
但写成 `!= null` 才是这个问题的准确口径。）

- [ ] **Step 6：跑测试与类型检查**

```bash
pnpm exec vitest run src/charts
pnpm exec vue-tsc --noEmit
pnpm exec vitest run
```

**期望**：`src/charts` 那 5 条新用例全绿；`vue-tsc` 退出码 0；
全量前端用例一条没红（既有 345 条 + 本任务 5 条 = 350 条）。

- [ ] **Step 7：变异验证（每条用例一次，共 5 处）**

**做法**（一次只改一处；备份放 `target/.mut/`，那目录被 gitignore）：

1. `mkdir -p target/.mut && cp src/charts/theme.ts target/.mut/theme.ts.bak`（**`cp`，不许 `cp -p`**）
2. 改坏 `src/charts/theme.ts` 里的**生产代码**（下面那张表列了改哪一行）
3. `pnpm exec vitest run src/charts` —— 那条用例必须**红**
4. `cp target/.mut/theme.ts.bak src/charts/theme.ts`（**当前 mtime 的 `cp`**）
5. `cmp target/.mut/theme.ts.bak src/charts/theme.ts` —— **必须逐字节相同**
6. 重跑 `pnpm exec vitest run src/charts` —— 必须**全绿**

| # | 改坏哪一处 | 该红的用例 |
|---|---|---|
| 1 | `formatCount` 里 `n.toLocaleString('zh-CN')` → `String(n)` | `大数字给千分位` |
| 2 | `PLATFORM_COLORS` 里 `zhihu: '#54A24B'` → `zhihu: '#4C78A8'`（与公众号撞色） | `四个平台四个颜色，且两两不同` |
| 3 | `platformBarOption` 里 `value: r[metric]` → `value: r[metric] + 1` | `柱状图的四根柱子对得上数据，颜色是各平台的颜色` |
| 4 | `platformBarOption` 的 `yAxis` 里 `min: 0` → 删掉 | `柱状图从零起，数值标在柱子上方` |
| 5 | `trendLineOption` 里 `data: points.map((p) => p.views)` → `data: points.map((p) => p.likes)` | `趋势图只画一条线，线上是每天的阅读数` |

**第 2 处顺带说明**：撞色那条只测「四个颜色两两不同」，
**不测「撞了之后哪根柱子是哪个平台」**——真撞了的话，
两根柱子的颜色一样，那条用例红就够了。

- [ ] **Step 8：提交**

```bash
git add src/charts/theme.ts src/charts/__tests__/theme.test.ts src/components/ChartCanvas.vue src/pages/Dashboard.vue src/pages/Settings.vue
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
feat(web): 看板的图表层与页面

charts/theme.ts：统一色板（四个平台各一个色，跨图不变）+ 两段共用的图表配置。
规范写在这个文件的头注释里：零基线、只留横向网格线、柱子上标数值、单系列不要图例。
趋势图只画每日阅读一条线（阅读与点赞差一个数量级，共用一根轴会让点赞贴着底走），
tooltip 里给全量（发布／阅读／点赞）。

components/ChartCanvas.vue：echarts/core 的薄封装，按需注册（柱状、折线、网格、
提示框、Canvas 渲染器），ResizeObserver 里 resize，卸载时 dispose。
不装 vue-echarts——那是新依赖，本切片不新增依赖。

pages/Dashboard.vue：9 行占位换成真页面——合计区四个数字格（不画比例条：
阅读与点赞差一个数量级，比例条会把后两格压成看不见的一条线）、
两张平台对比柱状图、一张趋势折线、爆款与扑街两份清单。

pages/Settings.vue：删掉本页手抄的档位函数，改用 utils/scopedState.ts
（Task 7 抽出来的公共件）。

新增 5 条用例。
```

---

## Task 9：验收与收尾

**Files:**
- Modify: `docs/superpowers/plans/2026-12-10-s8-dashboard.md`（本文件：同步代码块 + 收尾报告）
- Modify: `docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md`（S8 那行 + 推迟项登记）

**这一层做什么**：**把整条切片从头验一遍**，然后**把结果写下来**。
门禁全绿不等于做对了——**界面上的每一张图、每一个数字都要用眼睛看过**。

- [ ] **Step 1：同步本计划书里的代码块**

`domain/dashboard.rs` 是 Task 2 建的、Task 3 又改过的。
同步工具**只取 `Create:` 文件的第一块**，
所以 Task 3 改完之后，**计划书里那一块是旧的**——这一步把它刷成仓库的样子。

```bash
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s8-dashboard.md
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s8-dashboard.md --check
```

**期望**：两条命令退出码都是 **0**。
**写模式是「计划 ← 仓库」**——仓库是唯一真相。

**同步完要回头看一眼**：Task 2 的代码块被 Task 3 的内容顶掉了，
Task 2 那一步的实现者读到的仍是**当时的版本**——那是历史，**不用改回去**。

- [ ] **Step 2：Rust 门禁**

Git Bash 里**先改 PATH**，**一次只跑一个 cargo**（并行会撞 os error 1455：页面文件太小）：

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
```

**期望**：`cargo test` 全绿（S7 是 855 条，本切片会更多）；
`clippy` 退出码 **0**。

**不许跑 `cargo fmt`**——仓库当前不是 `cargo fmt` 干净的，跑了会带出一堆无关改动。

- [ ] **Step 3：前端门禁**

```bash
pnpm exec vue-tsc --noEmit
pnpm exec vitest run
```

**期望**：`vue-tsc` 退出码 0；vitest 全绿（**24 个文件 / 350 条**——
S7 是 19 个文件 / 315 条，本切片新增
`src/api/__tests__/dashboard.test.ts` 3 条、
`src/utils/__tests__/period.test.ts` 5 条、
`src/utils/__tests__/scopedState.test.ts` 6 条、
`src/stores/__tests__/dashboard.test.ts` 16 条、
`src/charts/__tests__/theme.test.ts` 5 条）。

- [ ] **Step 4：真机走查**

**用 WebView2 的远程调试端口 9222 + CDP 探针驱动真实界面**
（先例：`docs/superpowers/plans/2026-12-10-s5-publish-record.md` 的「收尾报告」那一节）。
**探针脚本写成 `.cjs`**（Node 内建 WebSocket），**放在仓库外**（例如 `D:/tmp/`），
**不许入库**。

**要看的四件事**：

1. **侧边栏点「数据看板」→ 页面打开**，不是白屏，**0 条 console error/warning**、
   **0 个 HTTP ≥ 400**。
2. **空状态**：库里这段时间没有发布记录时，页面上是
   **「这段时间里没有发布记录」**（不是空白、不是「正在读取…」卡住）。
3. **有数据时**：合计区是**四个数字**（发布／阅读／点赞／评论），
   两张平台柱状图 + 一张趋势折线**画出来了**，
   **y 轴从 0 起**（**不是**从某个非零数起），
   爆款与扑街两份清单**都有行**。
4. **换人设、换周期，数字跟着换**：切到另一个人设，数字变；
   把周期改成一段**没有发布记录**的时间，那一档变成「这段时间里没有发布记录」。

**照实写**：没验到的就写没验到，**不许写「已验」**。

- [ ] **Step 5：更新总览计划书**

改 `docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md` 两处：

1. **切片地图里 S8 那行**（现在写着「未开始」）改成：

   ```
   | S8 | `2026-12-10-s8-dashboard.md` | 数据看板 | 平台对比与趋势图正确 | ✅ 已完成（<Rust 条数> Rust + <前端条数> 前端测试）· 真机：<照实写> |
   ```

   **条数写实际的数字**（别照抄别人的）。

2. **推迟项登记**：本切片**新产生**的推迟项追加到那张表末尾，
   每行四列（项 / 问题 / 挂在 / 处置要点）。
   **处置要点写「实际做了什么」或「为什么没做」**，不要写「以后要做」这种过期说明书。

   **本切片至少要登记的**（能解决的就在本切片解决掉，登记的写清楚理由）：
   - **趋势的每日点赞与每日评论**：`TrendPoint` 只有 `published` / `views` / `likes`，
     **没有每天的评论数**（要它得再加一条按天的评论统计 SQL）。合计区有评论总数。
   - **图上的间隔没有测试覆盖**：vitest 是 node 环境，**不许写组件测试**，
     所以「y 轴从 0 起」这类**渲染出来才看得见的**行为只能靠真机看。
     （本切片已经把「option 里 `min: 0`」这一层用单测钉住了，
     **真正画出来是什么样**仍然只有真机这一条路。）

- [ ] **Step 6：写收尾报告**

在本计划书**末尾**加一节 `## 收尾报告`，照 S5 / S7 的写法，六块：
**门禁**（每条命令的实际结果与退出码）、**真机**（照实写，没验的写没验）、
**推迟项**（登记了几条、分别是什么）、**未做的 / 已知缺口**（照实列）、
**终审之后又改的**（没有就写「无」）、**下一个切片**（S9 备份恢复 + 调度 + 更新器）。

- [ ] **Step 7：提交**

```bash
git add docs/superpowers/plans/2026-12-10-s8-dashboard.md docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md
```

提交信息写进 UTF-8 文件后 `git commit -F <file>`：

```
docs: S8 收尾——门禁结果、推迟项登记与切片地图更新
```

---

## 附：验收清单

**每一项都要能指着说「在哪验的」**。门禁命令的退出码与真机的观察结果都算数。

### 后端

- [ ] `domain/period.rs` 有 `parse_period` / `format_period` / `recent_period`，
      `domain/feedback.rs` 改成调用它，**复盘的六条错误文案一个字没变**
- [ ] `domain/dashboard.rs` 的 SQL **全在这个文件里**，`domain/**` 没有 `use tauri::`
- [ ] 周期里的记录按 `substr(published_at,1,10)` 过滤；**`published_at` 为 NULL 的不算进任何时间段**
- [ ] **发布数数的是发布记录**（不是文章）
- [ ] 评论数**单独一条 SQL**——JOIN 进主查询会放大浏览量
- [ ] 四个平台**都返回**（没有数据的给 0），**顺序固定**
- [ ] 趋势**区间里的每一天都在**（没发布记录的天补 0）
- [ ] 区间**超过 366 天明确报错**，不静默截断
- [ ] 爆款／扑街**按文章聚合**，按阅读数排序，同阅读数按 `article_id` 升序
- [ ] domain 层**没有裸插值错误变量**（`{e}` / `{err}` / `{error}` / `{cause}`）
- [ ] `cargo test -j 1` 全绿；`cargo clippy --all-targets -j 1 -- -D warnings` 退出码 0
- [ ] `src-tauri/tests/dashboard_commands.rs` 覆盖 camelCase 参数、
      **snake_case 被拒**、响应键名是 camelCase、四个平台都在、默认周期是 30 天

### 前端

- [ ] `src/charts/theme.ts` 的四个平台色**跨图不变**、两两不同
- [ ] 柱状图与折线图的 **y 轴从 0 起**；**只留横向网格线**；柱子上方标数值
- [ ] 趋势图**只画一条线**（每日阅读），tooltip 给**发布／阅读／点赞**三个数
- [ ] **不许** 3D／阴影／渐变／饼图／双 y 轴／深色底
- [ ] 合计区是**四个数字格**，**不画比例条**、**不标转化率**
- [ ] 五档状态与 `src/utils/scopedState.ts` 一致：
      「还没有选中人设」→「读取中」→「读取失败」→「正在读取…」→「还没有 X」
- [ ] `loaded` 在序号检查**之前**置真、**永不复位**；换人设立刻清空数据并复位 `failed`
- [ ] `src/pages/Settings.vue` 里**没有**本地手抄的档位函数
- [ ] 仓库里**没有 `<style>` 块**（一条都没有）；`vue-tsc` 退出码 0；vitest 全绿

### 收尾

- [ ] `python tools/sync_plan_code.py … --check` 退出码 **0**
- [ ] 总览计划书的 **S8 那行**已更新（条数写真实数字）
- [ ] 推迟项登记表里**追加了本切片新产生的推迟项**
- [ ] 本计划书末尾有**收尾报告**（六块：门禁／真机／推迟项／未做的／终审后改的／下一个切片）

---

## 收尾报告

- **做了什么**（S8 的三个交付物）：
  1. **周期的公共件**：`domain/period.rs`（`parse_period` / `format_period` /
     `recent_period`）——`domain/feedback.rs` 里原来手抄的三件套改成调用它，
     **复盘那六条错误文案一个字没变**。
  2. **看板数据**：`domain/dashboard.rs`（合计、平台对比、每日趋势、爆款/扑街）
     + `models.rs` 里的五个结构体（`Dashboard` / `DashboardTotals` / `PlatformStat` /
     `TrendPoint` / `ArticleStat`）+ `commands/dashboard.rs` 的 `get_dashboard`
     （周期在**命令层**解析，用户填的坏文本一个查询都发不出去）。
  3. **看板页面**：`src/charts/theme.ts`（ECharts option）+ `src/components/ChartCanvas.vue`
     + `src/pages/Dashboard.vue` + `src/stores/dashboard.ts`；
     设置页里手抄的档位函数换成共享的 `src/utils/scopedState.ts`，
     周期输入框的初值也换成共享的 `src/utils/period.ts`。

- **门禁**（都在本切片收尾时跑过，退出码全是 0）：
  - `cargo test --manifest-path src-tauri/Cargo.toml -j 1`：**通过 878 条，失败 0 条**
    （18 个测试目标；库内单测 780 条，`tests/dashboard_commands.rs` 5 条）；
  - `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings`：
    退出码 **0**（只有一条 cargo manifest 级别的
    「unused dependency `tokio-cron-scheduler`」警告，**不是 clippy lint**，不影响退出码）；
  - `pnpm exec vue-tsc --noEmit`：退出码 **0**；
  - `pnpm exec vitest run`：**通过 350 条**（24 个测试文件）；
  - `python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s8-dashboard.md --check`：
    退出码 **0**（7 个 `Create:` 文件的代码块与仓库逐字一致）。
  - **变异验证**：计划书给每个任务都列了变异处数（Task 1：8 处、Task 2：5 处、
    Task 3：6 处、Task 5：5 处、Task 6：4 处、Task 7：22 处、Task 8：5 处）。
    **子代理配额用尽之后，控制者自己补跑了一部分**：Task 3 的第 6 处、Task 5 的**全部 5 处**、
    Task 7 的第 16／21／22／11 处（那四处正好是 M2 修复动的那几行）。
    日志留在 `target/t3_mut.log` / `target/t5_mut.log` / `target/t7_mut.log`
    （都在 `target/` 下，**不入库**）。规矩是**备份用 `cp`、还原用 `cp`（不带 `-p`）**、
    还原后 `cmp` 逐字节比对、重跑确认全绿；Rust 侧每次都先确认输出里有
    `Compiling ip-desk v0.1.0`（否则跑的是旧二进制，结果不算数）。

- **真机**（`pnpm tauri dev` 起真窗口，用 CDP 连进 WebView 操作；
  探针脚本是 `.cjs`，放在 `D:/tmp/probe/`（**仓库外，未入库**）。
  这里照实写结果）：
  1. **侧边栏点「数据看板」→ 页面打开**，不是白屏；
     **0 条 console error/warning、0 个 HTTP ≥ 400、0 个未捕获异常**。
  2. **有数据时**（周期 `2026-12-03~2027-01-01`，即默认的最近 30 天）：
     合计区是**四个数字格**（发布 1 / 阅读 999 / 点赞 888 / 评论 37）；
     **三张图都画出来了**（两张平台柱状图 + 一张趋势折线，canvas 尺寸
     501×240 / 500×240 / 1017×260）；**y 轴从 0 起**（三张图最下面一格都是 0）；
     爆款与扑街**两份清单都有行**（区间里只有一篇文章，两份清单是同一批——
     这正是计划书里写明的「爆款与扑街可以重叠」）。
  3. **空状态**（周期改成 `2026-12-01~2026-12-19`，这段时间没有发布记录）：
     合计区是**四个 0**，两份清单各写「**这段时间里没有发布记录**」。
     **照实说**：**顶层那行状态区是空的**——状态档的第五档以「看板为 null」为准，
     而后端在空区间**照样返回**一份合计全 0 的看板，那一档**够不着**。
     「这段时间里没有发布记录」这句话**确实出现在页面上**（在两份清单里），
     不是空白、也不是卡在「正在读取…」。这一点已登记成推迟项。
  4. **换人设、换周期，数字跟着换**：
     切到第二个人设「走查用第二人设」→ 四个数字全 0（两份清单都是「这段时间里没有发布记录」）；
     切回「测试人设」→ 1 / 999 / 888 / 37；
     周期换成单日 `2026-12-20~2026-12-20` → 仍是 1 / 999 / 888 / 37
     （那条发布记录就在这天）；周期挪到没有记录的那段 → 四个 0。
  5. **顺带验的坏路径**：周期填 `坏周期` → 状态区变成「**读取失败**」+
     「点页面右上角的「重新读取」重试」，弹一条中文提示
     「读取看板数据失败: 看板周期的格式不对: 请用「起始日~结束日」，例如 2026-12-18~2026-12-24」，
     **没有未捕获异常、没有 HTTP ≥ 400**。控制台里那条 `error:` 是前端 `withToast` 的老规矩
     （每个失败的 invoke 都记一条），**不是看板这一页独有的**。
  6. **真机走查在应用库里留下了东西**：用**界面本身**（「人设配置」页 → 新建 → 保存）
     在 `%APPDATA%\com.lumen.personip\ip.db` 里新建了第二个人设「走查用第二人设」（id 2）。
     应用**没有删除人设的入口**，所以它留在库里了——名字自带说明，不影响别的数据。

- **推迟项**：登记处新增 **3 条**本切片产生的推迟项：
  **趋势没有每天的评论数**（`TrendPoint` 只有 `published` / `views` / `likes`）、
  **图表渲染没有测试覆盖**（vitest 是 node 环境、不许写组件测试，
  「y 轴从 0 起」这类只有真机看得见；本切片把 option 层的 `min: 0` 用单测钉住了）、
  **看板页「空数据」那一档够不着**（详见上面真机第 3 条）。
  **S8 计划书 Task 9 Step 5** 与**总览计划书的推迟项登记表**两边都登记了。

- **未做的**（照实列）：
  - **前端没有组件测试**（全局约定：vitest 是 `environment: 'node'`，jsdom 在本机装不上）——
    图表**画出来是什么样**没有自动化回归，只有真机这一条路；
    本切片把能单测的那一层（option 里的 `min: 0`、平台色、tooltip 的三个数）都钉住了。
  - **没截到「换人设那一瞬」的界面**：要看那一瞬得把探针卡在两个请求之间，
    真机上没做到；「换人设立刻清空数据」「换周期立刻清空数据」**只有 store 层的单测**守着。
  - **趋势的每日点赞与每日评论没做**（要它得先定「评论归到哪一天」，是产品决定）——已登记。
  - **看板没有下钻**：点平台柱子不反应，没有「按平台筛」「按文章排序」这类可选口径。
  - **本切片没有写迁移**：`001_init.sql` 已定稿，看板只读既有表，**没动表结构**。
  - **审查没派出去**：Task 1–8 的规格合规审查与代码质量审查**都没有派子代理**
    （子代理配额在切片的第 3 段用尽，五个后台代理全部 HTTP 429），
    **由控制者自己逐个文件读过**（`domain/period.rs`、`domain/dashboard.rs`、
    `commands/dashboard.rs`、`tests/dashboard_commands.rs`、`src/types/models.ts`、
    `src/api/dashboard.ts`、`src/stores/dashboard.ts`、`src/utils/{period,scopedState}.ts`、
    `src/charts/theme.ts`、`src/components/ChartCanvas.vue`、`src/pages/Dashboard.vue`、
    `src/pages/Settings.vue`），**没发现违例**——但这**不等于**有独立审查者签字。
  - **测试条数与计划书的预告一致**：Task 8 预告的「本任务 5 条」前端测试落在
    `src/charts/__tests__/theme.test.ts`（**5 条**），Task 9 Step 3 预告的
    「24 个文件 / 350 条」与实测**一模一样**。

- **终审之后又改的**（没有派出去终审，所以这一块记的是**审查缺位之后**由控制者自己查出并改掉的）：
  - **Task 5 的计划书表格订正**：原表写「把 `ip_id` 改名成 `profile_id` 会让
    snake_case 那条变红」——**实测反了**：改名后红的是 **camelCase 那条**
    （连带另外三条也红，因为它们也先撞上「命令没成功」），
    snake_case 那条**照样绿**（它发的 `ip_id` 本来就被拒）。
    计划书已按实测改写，并加了一段说明为什么是这条红。
  - **Task 7 的 M2 修复**（换周期时数据没立刻清空，旧周期的数字还挂着）：
    store 加了 `viewedPeriod`，判定条件从「人设变了」改成「**人设变了或周期变了**」，
    两处措辞与注释同步改了。落在 `ed08b76`。
  - **Task 3 中途的一次事故**：变异脚本在还原之前被打断，仓库里一度留下
    `unwrap_or((1, 1, 1))`——用 `cp`（不带 `-p`）从 `src-tauri/.mut/` 的备份还原，
    `cmp` 逐字节比对确认回到 `unwrap_or((0, 0, 0))`，重跑全绿。

- **下一个切片**：**S9（备份恢复 + 调度 + 更新器）**——备份可恢复；定时任务按频率跑。

