# S4 平台改写 + 导出 MD + 剪贴板 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 一稿四版（公众号长文 / 小红书短文案 / 知乎深度 / 头条口语化），**按需生成、缓存复用**；每个平台版本可**复制到剪贴板**、可**导出为 .md 文件**，导出的内容可以直接发布。

**Architecture:** 沿用四层单向依赖（渲染层 → 命令层 → 领域层 → 基础层）。领域层新增 `domain/platform.rs`（平台枚举、四版规格与改写提示词模板）与 `domain/rewrite.rs`（改写提示词组装、模型输出解析、版本存取）；命令层新增 `commands/rewrite.rs`（4 个新命令 + 2 个流式事件）；前端在创作台加「平台版本」卡片，状态放在**新的** `src/stores/variant.ts` 里（**不改** `stores/article.ts`）。改写走**独立事件**（`task://variant` / `task://variant_ready`），不与正文流式共用一条通道——共用会让平台版本的流式片段污染正文编辑框。

**为什么单独开一个 store**：正文流与平台版本流**写的是不同的列**（`article.content_md` vs `article.variants`）、**可以同时在跑**、**用的是不同的事件名**。塞进已有的 `stores/article.ts`（已 930 行）会让两个互不相干的生命周期挤在一个状态里。

**Tech Stack:** Rust 2024（rusqlite 0.43 + r2d2 0.8、reqwest 0.13、tokio 1.54、serde_json、thiserror）+ Tauri 2.13；Vue 3.5 + TS 6 + Naive UI 2.45 + Pinia 4 + vitest 5.1（`environment: 'node'`，**不写组件测试**）；新增依赖 `jieba-rs`（中文分词，整词匹配用）与 `arboard`（Windows 剪贴板）。

---

## 一、本切片已定的决策（不要再讨论，也不要改）

| 决策 | 结论 |
|---|---|
| 四版怎么产出 | **按需生成 + 缓存复用**：用户点哪个平台才调一次模型；生成结果存进 `article.variants`，再点同一平台直接复用，不重复调模型 |
| 版本存哪 | 复用 `article.variants` 这一列（`TEXT`，存 JSON），**版本这一列不新增**（`variants` 列在 `001_init.sql` 里已有；S4 的迁移 003 是给 `ip_profile` 加的两列，与版本存储无关） |
| 改写依据 | 用**库里那篇的正文**（`article.content_md`），不是编辑框里未保存的草稿。改稿保存后旧版本作废（`save_draft` 清掉 `variants`） |
| 「导出 MD」 | 弹**保存对话框**（已装的 `tauri-plugin-dialog`）选位置，Rust 侧用 `std::fs` 写 `.md` 文件 |
| 「复制到剪贴板」 | Rust 命令 `copy_to_clipboard`，用 `arboard` |
| 质检推迟项 | **4 条全做**（结尾标志词可配置 / 禁用词整词匹配 + 通配 / 人设一致性三档 / 词表切分规则） |
| 平台改写是否流式 | **流式**（一整篇要几十秒，转圈用户等不住）。独立事件，不复用正文通道 |
| 改写是否重跑质检 | **不跑**。平台版本是导出物，不落 `article` 表，不参与保存校验；字数按**各平台自己的区间**要求，不走全局字数区间 |

## 二、本切片要消掉的既有技术债（S3 复审登记在 S4 名下）

| 债 | 处置 | 任务 |
|---|---|---|
| 「模型输出 → 事件」中继段无断言 | 把载荷构造抽成**纯函数**（`stream_chunk` / `variant_chunk` / `variant_ready`），Rust 侧钉住形状；再落一份**共享 fixture**（`src-tauri/tests/fixtures/stream_contract.json`），前端测试对着它断言——**两侧对同一份文件**，改 fixture **两边同时红**；改 Rust 实现 **Rust 侧先红**，改完 fixture 前端侧才跟着红 | Task 8 |
| IPC 参数名跨语言无契约 | 用 Tauri **mock runtime** 真调一次命令：camelCase 键**必须通过**，snake_case 键**必须被拒**（"missing required key"）。前端侧另有一条测试断言 `invoke` 发的键名 | Task 11 |
| 全仓没有一条断言守住 `Authorization` 头 | 把 `infra/llm.rs` 的 `req.bearer_auth(key)` 钉住：假服务器把请求头也记下来，断言发出去的是 `Bearer <key>` | Task 11 |
| 结尾互动段只认 6 个硬编码标志词 | 标志词做成 `ip_profile.ending_markers` 列（迁移 003），人设配置页可填；留空回退默认 | Task 1 / 3 |
| 禁用词是子串匹配（「第一」命中「第一步」） | 加 `ip_profile.banned_whole_word` 开关与 `*` 通配；整词匹配用 `jieba-rs` 分词 | Task 1 / 2 |
| 质检报告的 `persona_ok` 只有两档 | 加 `persona_checked` 字段：人设没设固定观点与口头禅时是「**未检查**」而不是「一致」 | Task 4 |
| 禁用词表切分不按空格（「最好 第一个」当成一个词） | 词表切分新规则：中文按标点与顿号切，英文短语按空格保留 | Task 2 |
| `src-tauri/tests/**` 里的裸 SQL | **本切片不做**——S4 只给 `ip_profile` 加了两列（迁移 003），**不动 `publish_record` 那一族实体的写入路径**，仍没有「一并搬」的时机。推迟到 **S5**（S5 要加 `publish_record` 的写入路径）。**推迟项登记表里那一行要改**（Task 13） | — |
| `domain/article.rs` 的 `mod tests` 里有裸 SQL（造「坏 JSON」用） | **本切片不做**——「测试里怎么造坏数据」该有个统一构造方式，与上一行**一起搬到 S5**。**推迟项登记表里要新登记一行**（Task 13） | Task 6 |

## 三、全局约定（本切片所有任务都遵守）

1. **注释与文案里不许出现「IP」二字**（例外：`ip_id` / `ipId` / `ip_profile` / `IPC` 等标识符与技术术语，以及产品名「个人IP内容闭环系统」）。
2. **错误文案用半角冒号「: 」，进度文案用全角「：」**；一条消息里不许两种冒号并存；**中性/成功提示不用半角冒号**（用全角逗号或不用冒号）。
3. **SQL 只出现在 `domain/<实体>.rs`**（测试里也不许直接写 SQL）；`domain/**` **不许** `use tauri::`。**例外**：`infra/db.rs` 是数据库基建层，它**自己**的测试里用 SQL 是本分（Task 5 Step 6 就要在那一层插一条真数据）——这条约定守的是「**业务 SQL 归 domain**」，不是「全仓库不许出现 SQL」。
4. **插 SQL 不写 `created_at` / `updated_at`**（UPDATE 必须显式写 `updated_at`）。
5. **只用 pnpm**；`vue-tsc` 用 `pnpm exec vue-tsc --noEmit`；vitest 是 `environment: 'node'` → **不许写组件测试**。
6. **`cargo fmt` 不是门禁**；`cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings` 退出码必须 0。
7. **变异测试是硬门禁**：每条新测试都要做一次变异验证（改坏生产代码 → 那条测试必须红 → **用 `cp` 备份还原**，**不许 `git checkout --`** → 还原后绿）。**不许删断言让测试变绿**。
8. Git Bash 里跑任何 cargo 命令前先 `export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"`，并加 `-j 1`（**`-j 1` 必须写在 `--` 前面**）。**一次只跑一个 cargo。**
9. **一个实现者同时只能跑一个**（共享工作区，避免 `git add` → `index.lock` 竞争）；**审查者只读**。
10. 计划文档的**代码块**必须与仓库文件逐字一致：`python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s4-platform-rewrite.md --check` 退出码 0。**只有 `Create:` 标记的文件参与同步**（写模式是**计划 ← 仓库**，仓库是唯一真相）；`Modify:` 文件的代码块**不会**自动同步（需手工保持一致）。

## 四、文件地图

| 文件 | 动作 | 职责 |
|---|---|---|
| `src-tauri/migrations/003_qc_options.sql` | Create | 给 `ip_profile` 加 `ending_markers` 与 `banned_whole_word` 两列 |
| `src-tauri/src/models.rs` | Modify | `IpProfile` 加两个字段；`QualityReport` 加 `persona_checked`；新增 `Platform`、`PlatformVariant`、`VariantChunk`、`VariantReady` |
| `src-tauri/src/domain/ip_profile.rs` | Modify | 两列的读写（COLUMNS / INSERT / UPDATE / 行映射） |
| `src-tauri/src/domain/qc.rs` | Modify | 词表切分新规则、整词匹配、通配符、结尾标志词可配置、人设一致性三档 |
| `src-tauri/src/domain/banned.rs` | Create | 禁用词切分、通配匹配、整词匹配（jieba 分词） |
| `src-tauri/src/domain/platform.rs` | Create | 四版规格（显示名、字数区间、风格要求）+ 改写提示词模板 |
| `src-tauri/src/domain/rewrite.rs` | Create | 改写提示词组装、模型输出解析、版本存取 |
| `src-tauri/src/domain/article.rs` | Modify | `save_variant` / `clear_variants` / `get_variants` |
| `src-tauri/src/commands/rewrite.rs` | Create | 4 个新命令 + 2 个流式事件 |
| `src-tauri/src/commands/article.rs` | Modify | 5 个 helper 改成 `pub(crate)`；`save_draft` 里清掉 `variants`；加 `stream_chunk` 纯函数 |
| `src-tauri/src/commands/mod.rs` | Modify | 加 `pub mod rewrite;` |
| `src-tauri/src/lib.rs` | Modify | 注册 4 个新命令 |
| `src-tauri/tests/fixtures/stream_contract.json` | Create | 跨语言流式载荷契约（Rust 与前端共读） |
| `src-tauri/tests/stream_contract.rs` | Create | Rust 侧对着那份 fixture 断言载荷形状 |
| `src-tauri/tests/ipc_contract.rs` | Create | mock runtime 侧钉 camelCase 参数名 |
| `src-tauri/tests/logging_levels.rs` | Create | 日志级别护栏：`src/` 下不许再出现低级别（debug / trace）事件——`Level::INFO` 下它们一行都出不来 |
| `src/types/models.ts` | Modify | `Platform` / `PlatformVariant` / `VariantChunk` / `VariantReady` / `QualityReport.personaChecked` / `IpProfile` 两字段 |
| `src/api/article.ts` | Modify | 4 个新 invoke 封装 + 2 个事件名 + `PLATFORMS` |
| `src/api/client.ts` | Modify | 不改（复用 `toastInfo` / `toastSuccess` / `withToast`） |
| `src/stores/article.ts` | Modify | **不改**（平台版本的状态在新的 `stores/variant.ts` 里） |
| `src/stores/variant.ts` | Create | 平台版本的状态、缓存复用、两条流式事件、复制与导出 |
| `src/stores/__tests__/variant.test.ts` | Create | 平台版本的 8 条前端单测（缓存复用 / 流式 / 失败终态 / 作废） |
| `src/pages/Studio.vue` | Modify | 「平台版本」卡片（四 tab + 复制 + 导出 + 重新生成） |
| `src/pages/IpProfile.vue` | Modify | 结尾标志词输入 + 整词匹配开关 |
| `src/stores/__tests__/article.test.ts` | Modify | **不改**（平台版本的测试在新的 `stores/__tests__/variant.test.ts` 里） |
| `src/api/__tests__/article.test.ts` | Modify | 新命令的参数名与载荷形状 |
| `src/stores/__tests__/ip.test.ts` | Modify | 人设新字段的往返 |

## 五、任务清单

| Task | 内容 | 依赖 |
|---|---|---|
| 1 | 迁移 003 + 人设两列（Rust + 前端 + 人设配置页） | — |
| 2 | 禁用词：切分新规则 + 通配 + 整词匹配（jieba） | 1 |
| 3 | 结尾互动段标志词可配置 | 1 |
| 4 | 人设一致性三档（`persona_checked`） | — |
| 5 | 平台枚举与四版规格 + 改写提示词 | — |
| 6 | 领域层改写：解析、存取、缓存复用 | 5 |
| 7 | 命令层：4 个命令 + 2 个流式事件 | 6 |
| 8 | 流式中继段的可测缝 + 跨语言契约 fixture | 7 |
| 9 | 前端 API 层 + store（平台版本） | 7 |
| 10 | 创作台「平台版本」卡片 | 9 |
| 11 | IPC 参数名契约（mock runtime）+ `Authorization` 头契约 | 7 |
| 12 | 取消保存对话框不算失败（验收前补） | 7, 9 |
| 13 | 验收：门禁 + 真机 + 更新总览与推迟项登记 | 1–12 |

---

## Task 1：迁移 003 + 人设的两个新字段

**Files:**
- Create: `src-tauri/migrations/003_qc_options.sql`
- Modify: `src-tauri/src/models.rs`（`IpProfile`）
- Modify: `src-tauri/src/domain/ip_profile.rs`（COLUMNS / INSERT / UPDATE / `row_to_profile`）
- Modify: `src/types/models.ts`（`IpProfile`）
- Modify: `src/stores/ip.ts`（`emptyProfile` / `OPTIONAL_FIELDS`）
- Modify: `src/pages/IpProfile.vue`（两个控件）
- Test: `src-tauri/src/domain/ip_profile.rs`（`mod tests`）、`src/stores/__tests__/ip.test.ts`

**背景**：质检推迟项里的两条都要「人设上多一个可配的东西」：
结尾互动段的标志词要能自己定（默认那 6 个里有「欢迎」「留言」这种通用词，正文里随便出现一次就算「有互动段」）；
禁用词要能选「整词匹配」（子串匹配会把「第一」匹配到「第一步」）。

- [x] **Step 1：写迁移文件**

`src-tauri/migrations/003_qc_options.sql`：

创建 `src-tauri/migrations/003_qc_options.sql`：

```sql
-- 003_qc_options.sql
-- 给 ip_profile 加两列：质检的两个可配开关。
--
-- 1) ending_markers：结尾互动段的标志词。
--    留空 = 用默认那 6 个（见 domain/ending.rs 的 DEFAULT_MARKERS）；
--    填了 = **只用**用户填的这一份（替换，不是追加）。
--    为什么要有这列：默认标志词里有「欢迎」「留言」这类通用词，
--    文章结尾 120 字里出现一次就算「有互动段」，于是结构完整性误判成「完整」。
--    让用户自己定一份列表，误杀与漏报都由用户自己控制。
--
-- 2) banned_whole_word：禁用词是否按「整词」匹配（0 = 子串，1 = 整词）。
--    子串匹配会把「第一」匹配到「第一步」。中文没有空格，
--    真正的词边界得靠分词器（jieba-rs）切出来，
--    所以「整词」模式是拿分词结果去比对，不是拿子串去比对。
--    默认 0 = 保持既有行为，不给存量用户改语义。
--
-- 本次只加列，不加约束：SQLite 不支持 ALTER TABLE ... ADD CONSTRAINT，
-- 要加约束只能重建表，而 ip_profile 被 material/article 外键引用，重建牵动一大片。
ALTER TABLE ip_profile ADD COLUMN ending_markers TEXT;
ALTER TABLE ip_profile ADD COLUMN banned_whole_word INTEGER NOT NULL DEFAULT 0;
```

- [x] **Step 2：Rust 模型加两个字段**

`src-tauri/src/models.rs` 的 `IpProfile` 里，在 `banned_words` 之后加：

```rust
    /// 结尾互动段的标志词。
    ///
    /// `None` 或空白 = 用 `domain::ending::DEFAULT_MARKERS` 那 6 个默认词；
    /// 非空 = **只用**这一份（替换默认，不是追加）。
    ///
    /// **分隔符**：逗号、顿号、分号、中文逗号/分号，或换行。
    /// 界面上的占位符写的是「逗号分隔」，两边必须对得上。
    ///
    /// **别复用 `domain::banned::split_terms` 来切这一份**：
    /// 那是给禁用词用的规则，它会把相邻的纯 ASCII 片段合并成一个词
    /// （`New York` → 一个词）；标志词是**短语**，不该合并。
    pub ending_markers: Option<String>,
    /// 禁用词是否按「整词」匹配。
    ///
    /// `false` = 子串匹配（默认，既有行为）；`true` = 按分词结果比对。
    pub banned_whole_word: bool,
```

**同步改所有构造 `IpProfile` 的地方**（`models.rs` 里的 `Default` 实现、`domain/ip_profile.rs` 的测试 helper 等），
否则编译不过。搜 `IpProfile {` 就能找全。

- [x] **Step 3：domain 层读写这两列**

`src-tauri/src/domain/ip_profile.rs`：

1. `COLUMNS` 改成：

```rust
const COLUMNS: &str = "id, name, domain, persona, tone, audience, fixed_views, \
                       catchphrases, ending_tpl, banned_topics, banned_words, \
                       ending_markers, banned_whole_word, \
                       created_at, updated_at";
```

2. `save()` 的 UPDATE 分支（SQL 占位符要整体往后挪一位）：

```rust
                "UPDATE ip_profile SET name = ?1, domain = ?2, persona = ?3, tone = ?4,
                 audience = ?5, fixed_views = ?6, catchphrases = ?7, ending_tpl = ?8,
                 banned_topics = ?9, banned_words = ?10, ending_markers = ?11,
                 banned_whole_word = ?12,
                 updated_at = datetime('now','localtime')
                 WHERE id = ?13",
                params![
                    profile.name.trim(),
                    profile.domain.trim(),
                    profile.persona.trim(),
                    opt(profile.tone.as_deref()),
                    opt(profile.audience.as_deref()),
                    opt(profile.fixed_views.as_deref()),
                    opt(profile.catchphrases.as_deref()),
                    opt(profile.ending_tpl.as_deref()),
                    opt(profile.banned_topics.as_deref()),
                    opt(profile.banned_words.as_deref()),
                    opt(profile.ending_markers.as_deref()),
                    profile.banned_whole_word,
                    profile.id,
                ],
```

3. `save()` 的 INSERT 分支：

```rust
            "INSERT INTO ip_profile (name, domain, persona, tone, audience, fixed_views,
             catchphrases, ending_tpl, banned_topics, banned_words, ending_markers,
             banned_whole_word)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                profile.name.trim(),
                profile.domain.trim(),
                profile.persona.trim(),
                opt(profile.tone.as_deref()),
                opt(profile.audience.as_deref()),
                opt(profile.fixed_views.as_deref()),
                opt(profile.catchphrases.as_deref()),
                opt(profile.ending_tpl.as_deref()),
                opt(profile.banned_topics.as_deref()),
                opt(profile.banned_words.as_deref()),
                opt(profile.ending_markers.as_deref()),
                profile.banned_whole_word,
            ],
```

4. `row_to_profile` 里加两行（**按列名取值**，不要按下标）：

```rust
        ending_markers: row.get("ending_markers")?,
        banned_whole_word: row.get::<_, i64>("banned_whole_word")? != 0,
```

- [x] **Step 4：补一条 Rust 测试（往返）**

在 `src-tauri/src/domain/ip_profile.rs` 的 `mod tests` 里加：

```rust
    #[test]
    fn the_two_qc_options_survive_a_round_trip() {
        let (dir, pool) = temp_pool();
        let mut p = profile();
        p.ending_markers = Some("欢迎留言".into());
        p.banned_whole_word = true;
        let saved = save(&pool, &p).expect("保存");
        assert_eq!(saved.ending_markers.as_deref(), Some("欢迎留言"));
        assert!(saved.banned_whole_word, "整词匹配的开关要存得住");
        let read = get(&pool, saved.id).expect("回读");
        assert_eq!(read.ending_markers.as_deref(), Some("欢迎留言"));
        assert!(read.banned_whole_word);
        drop(dir);
    }
```

（`temp_pool` / `profile()` 用该文件里**已有的** helper，名字不一样就照抄那个文件里的。）

- [x] **Step 5：前端类型与 store**

`src/types/models.ts` 的 `IpProfile` 里加：

```ts
  endingMarkers: string | null
  bannedWholeWord: boolean
```

`src/stores/ip.ts`：
- `emptyProfile()` 里加 `endingMarkers: null,` 与 `bannedWholeWord: false,`；
- `OPTIONAL_FIELDS` 里加 `'endingMarkers'`（**`bannedWholeWord` 不加**：它是布尔值，不是可空串）。

- [x] **Step 6：人设配置页的两个控件**

`src/pages/IpProfile.vue`：那组字段是**数组驱动**的（`{ key, label, type, placeholder }`）。
在 `bannedWords` 那一项**之后**加一项：

```ts
  {
    key: 'endingMarkers',
    label: '结尾标志词',
    type: 'input',
    placeholder: '留空用默认（欢迎、留言、评论…）；逗号分隔，例：评论区见, 欢迎留言',
  },
```

（占位符写「逗号分隔」而不是「一行一个」：这一项用的是 `type: 'input'`，
单行输入框打不出换行，用户没法「一行一个」。切分规则见 Task 3。）

`bannedWholeWord` 是**开关**，不是文本框——那一组的渲染是按 `type` 分支的，
所以**不要**往数组里塞它。改成在「禁用词」那一项**下面**单独加一个 `n-switch`：

```html
<n-form-item label="禁用词按整词匹配">
  <n-switch v-model:value="draft.bannedWholeWord" />
  <n-text depth="3" style="margin-left: 8px">
    开启后按词匹配，「第一」不会命中「第一步」；词表里可以写 第一* 这样的通配（单独的 * 不生效）。多个禁用词之间用逗号隔开。
  </n-text>
</n-form-item>
```

（**不加额外的上边距**：这个网格的行间距是 0，naive-ui 的 `.n-form-item` 自己也没有
下边距——表单里每一行都是紧挨着的。给这一格单独加 8px，会让它的标签比同一行左边的
「结尾标志词」低 8px，同一行的两个标签基线就对不齐了。）

（`draft` 在该页面的 script 里已经存在——先读文件确认它叫什么，
若是 `ip.draft` 就写成 `ip.draft.bannedWholeWord`。）

- [x] **Step 7：前端测试**

`src/stores/__tests__/ip.test.ts`：加一条「保存时两个新字段原样发给后端」——
断言 `saveIpProfile` 收到的参数里含 `endingMarkers` 与 `bannedWholeWord`。

- [x] **Step 8：门禁 + 提交**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
pnpm test
pnpm exec vue-tsc --noEmit
```

**变异验证**：把 `row_to_profile` 里的 `banned_whole_word` 改成恒 `false` → Step 4 那条测试必须红 → `cp` 还原 → 绿。

```bash
git add src-tauri/migrations/003_qc_options.sql src-tauri/src/models.rs \
        src-tauri/src/domain/ip_profile.rs src/types/models.ts src/stores/ip.ts \
        src/pages/IpProfile.vue src/stores/__tests__/ip.test.ts
git commit -m "feat(qc): 人设加结尾标志词与整词匹配开关"
```

---

## Task 2：禁用词的切分新规则 + 通配 + 整词匹配

**Files:**
- Create: `src-tauri/src/domain/banned.rs`
- Modify: `src-tauri/src/domain/mod.rs`（加 `pub mod banned;`）
- Modify: `src-tauri/src/domain/qc.rs`（删掉旧的 `split_terms`，`banned_hits` 改用新模块）
- Modify: `src-tauri/Cargo.toml`（加 `jieba-rs`）
- Test: `src-tauri/src/domain/banned.rs`（`mod tests`）、`src-tauri/src/domain/qc.rs`（`mod tests`）

**背景**：推迟项登记表里的两条——「禁用词整词匹配」与「禁用词表切分规则」。
现有 `split_terms` 按 `['\n','\r',',','，','、',';','；']` 切，**空格不是分隔符**，
于是用户写「最好 第一个」会变成**一个词**「最好 第一个」，永远匹配不上任何东西。
现有 `banned_hits` 用 `content.contains(&w)`（子串匹配），于是「第一」会命中「第一步」。

**三条新规则**：

| 规则 | 做法 | 为什么 |
|---|---|---|
| **切分** | 换行 → 中文标点 → 空白，逐级切；相邻的**纯 ASCII 字母数字**片段**合并**成一个词 | `New York` 是一个词（不能被空格撕开）；`AI 时代` 是两个词（`AI` 与 `时代` 分开管）；`最好 第一个` 是两个词 |
| **通配** | 词里可写 `*`，匹配任意长度字符；**在正文里搜索**（不是要求正文整篇匹配这个词） | 用户要禁「第一类」但不想把「第一方案」也误伤时，写 `第一*` |
| **整词** | 开关打开后按**分词结果**比对：词的**词序列**在正文的词序列里**连续出现**才算命中 | 中文没有空格边界，「第一」不是「第一步」；但「GDP增长」仍要能命中禁用的「GDP」 |

**通配与整词的关系**（必须写进代码注释，别让下一个人猜）：
**带 `*` 的词一律按通配子串匹配，整词开关对它不生效**——
`*` 的语义就是「模糊命中」，与「整词」互斥。

**另外三条不能忘的边界**（都是实现这一节时踩出来的，写进代码注释）：

1. **通配是「搜索」，不是「整串匹配」**。通配 DP 天然是「pattern 匹配整篇 text」，
   而用户写 `第一*` 图的是「正文里出现就算」。
   实现上把模式包成 `*pattern*` 再送进 DP——`*p*` 的语言
   = { text : text 里存在一处 p 的匹配 }。
2. **整条都是通配符的词表项（`*`、`**`……）一律忽略**。
   `*` 能匹配任意字符，一条纯 `*` 的禁用词会命中正文的**每一个位置**——
   也就是「任何文章都被拦下」，而且是硬失败（存不进草稿）。
   忽略掉之后要在质检报告的备注里**说出来**，否则用户以为自己写了通配符就该生效。
3. **整词模式不许改大小写**。子串模式（`content.contains`）是大小写敏感的，
   整词模式要是把两边都转小写，就等于「开这个开关顺带把大小写也改了」——
   用户禁了「AI」，结果正文里的「ai 助手」也被拦下。
   开关只该改**词边界**。

**已知取舍（本切片不改，写进注释让下一个人知道它不是忘了）**：
整词模式按分词结果比对，所以「禁用词自身被切碎、正文里是整词」时会漏判
（禁用「增长」、正文「增长势头」——jieba 把「增长势头」当成一个词）。
这是「按分词结果比对」这条规则本身的性质。

- [x] **Step 1：加依赖**

`src-tauri/Cargo.toml` 的 `[dependencies]` 里加：

```toml
jieba-rs = "0.12"
```

（`jieba-rs` 是纯 Rust 实现，默认带内置词典，Windows 上不需要额外运行时。
版本 0.12 的 API：`Jieba::new()`、`jieba.cut(text, hmm) -> Vec<Token>`，
`Token` 里有 `word: &str` 字段。）

- [x] **Step 2：写 `src-tauri/src/domain/banned.rs`**

创建 `src-tauri/src/domain/banned.rs`：

```rust
//! 禁用词：词表切分、通配匹配、整词匹配。
//!
//! **为什么单独一个文件**：禁用词的匹配规则是这套质检里唯一「有算法」的部分。
//! `qc.rs` 只负责编排五项检查，把规则拆出来，规则能单独测，
//! 编排逻辑也不用被算法细节撑大。
//!
//! **三条规则**：
//!
//! 1. **切分**：换行 → 中文标点 → 空白，逐级切；相邻的**纯 ASCII 字母数字**
//!    片段合并成一个词（`New York` 是一个词，`AI 时代` 是两个词）。
//! 2. **通配**：词里可以写 `*`，匹配任意长度的字符（`第一*` 命中「第一方案」）。
//!    **通配是「在正文里搜索」**——模式出现在正文的任何位置都算命中。
//! 3. **整词**：开关打开后按**分词结果**比对，不是按子串比对。
//!    子串匹配会把「第一」匹配到「第一步」，整词匹配不会。
//!
//! **通配与整词互斥**：带 `*` 的词**一律**按通配搜索匹配。
//! `*` 的语义就是「模糊命中」，跟「整词」不是一回事。
//!
//! **退化的通配项（`*`、`**`……）一律忽略**：
//! 一条纯 `*` 的禁用词会命中正文的**每一个位置**——
//! 也就是「任何文章都被拦下」，而且是硬失败（存不进草稿）。
//! 用户手滑打成 `*` 的概率不低，忽略掉比让整篇稿子发不出去强。
//!
//! **拦截发生在词表入口**（`term_hits` 与 `hits` 这两处），
//! `wildcard_search` 这一层**不拦**——它只管「怎么匹配」，
//! 不管「这个词表项合不合法」。要判断一个词表项合不合法，
//! 先问 `is_degenerate_wildcard`。
//!
//! **已知取舍**（不是 bug，是这三条规则本身的性质）：
//!
//! - **整词 · 系统性漏判**：禁用词「增长」vs 正文「增长势头」——jieba 把「增长势头」
//!   切成一个词，整词模式就不命中。规格就是「按分词结果比对」，实现严格照做。
//! - **整词 · 空格被当成词边界**：「第一 步」会命中、「第一步」不命中。
//! - **切分 · ASCII 片段合并**：`AI GPT` 会被合并成一个词（规格明确选定）。
//!   这条与整词模式无关，子串模式下同样生效。
//!
//! 这三条写在这里，是为了让下一个人知道它们**是已知的取舍**，不是忘了做。

use jieba_rs::Jieba;
use std::sync::OnceLock;

/// 切分禁用词表。
///
/// **逐级切**：换行 → 中文标点 → 空白。
///
/// **实际切的分隔符**：换行、`\r`、`，`（全角逗号）、`、`（顿号）、
/// `；`（全角分号）、`;`、`,`、`。`（句号）、`！`、`？`、`：`、`…`、`—`。
///
/// **为什么中文句末标点也要切**：禁用词写「第一。第二个」（同一行、用句号分隔），
/// 不切的话整条会变成**一个**词「第一。第二个」，于是 `content.contains` 恒为 false——
/// 跟「词表里的一个词永远匹配不上」是同一个 bug。
///
/// **为什么不含英文的 `.`**：切了的话小数与缩写会被切碎（`3.14` 会变成 `3` 与 `14`）。
///
/// **相邻的纯 ASCII 字母数字片段合并成一个词**：
/// - `New York` → `["New York"]`（合成一个：拆开就永远匹配不上「New York」）；
/// - `AI 时代` → `["AI", "时代"]`（不合成：`AI` 与 `时代` 是两个要分别管的词）；
/// - `最好 第一个` → `["最好", "第一个"]`（不合成）。
pub fn split_terms(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in raw.split(['\n', '\r']) {
        for piece in line.split(['，', '、', '；', ';', ',', '。', '！', '？', '：', '…', '—']) {
            let mut buf = String::new();
            for part in piece.split_whitespace() {
                // 纯 ASCII 字母数字：并进缓冲区（相邻的会连成 `New York`）。
                let ascii_word = part.chars().all(|c| c.is_ascii_alphanumeric());
                if ascii_word {
                    if !buf.is_empty() {
                        buf.push(' ');
                    }
                    buf.push_str(part);
                } else {
                    // 非 ASCII 片段：先把攒着的 ASCII 段收掉，再单独收它。
                    if !buf.is_empty() {
                        out.push(std::mem::take(&mut buf));
                    }
                    out.push(part.to_string());
                }
            }
            if !buf.is_empty() {
                out.push(buf);
            }
        }
    }
    out
}

/// 通配匹配（**整串**）：`pattern` 必须匹配整个 `text`。
///
/// **两段式 DP**：`prev[j]` = 「pattern 的前 i 个字符能否匹配 text 的前 j 个字符」。
/// 遇到 `*` 时有两种走法：吃掉 0 个字符（`cur[j] = prev[j]`），
/// 或者吃掉 text 的第 j 个字符（`cur[j] = cur[j-1]`）。
///
/// **这是内部函数**：对外的语义是「在正文里搜索」，见 `wildcard_search`。
fn glob_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    if p.is_empty() {
        return false;
    }
    let mut prev = vec![false; t.len() + 1];
    let mut cur = vec![false; t.len() + 1];
    prev[0] = true;
    for i in 1..=p.len() {
        for v in cur.iter_mut() {
            *v = false;
        }
        if p[i - 1] == '*' {
            cur[0] = prev[0];
            for j in 1..=t.len() {
                cur[j] = cur[j - 1] || prev[j];
            }
        } else {
            for j in 1..=t.len() {
                cur[j] = prev[j - 1] && p[i - 1] == t[j - 1];
            }
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[t.len()]
}

/// 在 `text` 里**搜索** `pattern`（不是要求 pattern 匹配整篇 text）。
///
/// **为什么不能直接用整串匹配的 DP**：整串匹配要求正文**以**模式开头——
/// 禁用词 `第一*` 只有正文以「第一」开头时才命中，
/// 而「今天聊聊第一方案」这种正文里明明有它，却永远拦不住。
/// 用户在词表里写通配符，图的是「正文里出现就算」，不是「正文得是这句话」。
///
/// **怎么把「搜索」变成「整串匹配」**：把模式包成 `*pattern*`。
/// `*p*` 的语言 = { text : text 里存在一处 p 的匹配 }——
/// 前缀的 `*` 吸收前缀、后缀的 `*` 吸收后缀，
/// 中间那一段正好是模式在正文里的一处匹配。
pub fn wildcard_search(pattern: &str, text: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }
    glob_matches(&format!("*{pattern}*"), text)
}

/// 词表里「整条都是通配符」的项（`*`、`**`……）。
///
/// **这些项一律忽略**：`*` 能匹配任意字符，
/// 一条纯 `*` 的禁用词会命中正文的**每一个位置**——
/// 也就是「任何文章都被拦下」，而且是硬失败（存不进草稿）。
/// 用户手滑打成 `*` 的概率不低，忽略掉比让整篇稿子发不出去强。
pub fn is_degenerate_wildcard(term: &str) -> bool {
    !term.is_empty() && term.chars().all(|c| c == '*')
}

/// 词表里被忽略的退化项（给质检报告的备注用）。
pub fn ignored_wildcards(words: &[String]) -> Vec<String> {
    words
        .iter()
        .filter(|w| is_degenerate_wildcard(w))
        .cloned()
        .collect()
}

/// 分词器（全局一份）。
///
/// **`Jieba::new()` 要把整本词典读进来**，所以只造一次，全进程复用。
fn jieba() -> &'static Jieba {
    static J: OnceLock<Jieba> = OnceLock::new();
    J.get_or_init(Jieba::new)
}

/// 切成「词序列」：分词 → 去掉空白。
///
/// **不做大小写归一**：子串模式（`content.contains`）是大小写敏感的，
/// 整词模式要是把两边都转小写，就等于「开这个开关顺带把大小写也改了」——
/// 用户禁了「AI」，结果正文里的「ai 助手」也被拦下，
/// 而他想要的只是「不要误伤相邻的词」。
/// 两种模式必须对大小写的态度一致。
fn tokenize(text: &str) -> Vec<String> {
    jieba()
        .cut(text, true)
        .into_iter()
        .map(|t| t.word.trim().to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

/// 整词匹配：词的词序列在正文的词序列里**连续出现**。
///
/// **为什么两边都分词、而不是拿词去和正文比字符串**：
/// 中文没有空格边界，一个多字词在正文里可能被切成几段（`GDP增长` → `GDP` + `增长`）。
/// 只比单个 token 会漏掉这种短语；把两边都切成词序列、再找**连续子序列**，
/// 既能命中短语，又不会把「第一步」误判成「第一」。
pub fn whole_word_hit(term: &str, content: &str) -> bool {
    whole_word_hit_in(&tokenize(term), &tokenize(content))
}

/// 已经切好词的两边做比对（**正文只分词一次**时用这个）。
///
/// **为什么要单独拆一个函数**：整词模式下每个禁用词都要拿正文比对，
/// 逐词分词会把 2000 字的正文分词 N 遍。
pub fn whole_word_hit_in(needle: &[String], hay: &[String]) -> bool {
    if needle.is_empty() {
        return false;
    }
    if hay.len() < needle.len() {
        return false;
    }
    hay.windows(needle.len()).any(|w| w == needle)
}

/// 一个禁用词是否命中正文。
///
/// **带 `*` 的词一律走通配搜索匹配**（`whole_word` 对它不生效）。
///
/// **退化的通配项（纯 `*`）一律不命中**。
pub fn term_hits(term: &str, content: &str, whole_word: bool) -> bool {
    if is_degenerate_wildcard(term) {
        return false;
    }
    if term.contains('*') {
        wildcard_search(term, content)
    } else if whole_word {
        whole_word_hit(term, content)
    } else {
        content.contains(term)
    }
}

/// 词表里哪些词命中了正文（去重、保持词表顺序）。
///
/// **正文只分词一次**：整词模式下每个禁用词都要拿正文比对，
/// 逐词分词等于把整篇正文分词 N 遍（N = 词表条数）。
///
/// **退化的通配项（纯 `*`）直接跳过**，它们不算命中。
pub fn hits(words: &[String], content: &str, whole_word: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // **正文按需分词**：只有真的走进「整词比对」那条分支时才分词。
    // 子串模式与通配模式都只看原文，一次都不用分。
    // 用 `Option` 记住「分过了没有」——词表里第一条非通配词就会触发分词，
    // 后面的词直接复用，不会把整篇正文分词 N 遍。
    let mut hay: Option<Vec<String>> = None;
    for w in words {
        if is_degenerate_wildcard(w) {
            continue;
        }
        let hit = if w.contains('*') {
            wildcard_search(w, content)
        } else if whole_word {
            let hay = hay.get_or_insert_with(|| tokenize(content));
            whole_word_hit_in(&tokenize(w), hay)
        } else {
            content.contains(w)
        };
        if hit && !out.contains(w) {
            out.push(w.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_separate_chinese_terms() {
        assert_eq!(
            split_terms("最好 第一个"),
            vec!["最好".to_string(), "第一个".to_string()]
        );
    }

    #[test]
    fn ascii_runs_merge_but_mixed_runs_do_not() {
        assert_eq!(split_terms("New York"), vec!["New York".to_string()]);
        assert_eq!(
            split_terms("AI 时代"),
            vec!["AI".to_string(), "时代".to_string()]
        );
    }

    #[test]
    fn chinese_punctuation_still_separates() {
        assert_eq!(
            split_terms("最好、第一"),
            vec!["最好".to_string(), "第一".to_string()]
        );
    }

    #[test]
    fn sentence_punctuation_also_separates() {
        // 不切句号的话，「第一。第二个」会变成一个词，永远匹配不上。
        assert_eq!(
            split_terms("第一。第二个"),
            vec!["第一".to_string(), "第二个".to_string()]
        );
    }

    #[test]
    fn a_star_matches_any_run_of_characters() {
        assert!(wildcard_search("第一*", "第一方案很好"));
        assert!(wildcard_search("第一*", "第一"));
        assert!(!wildcard_search("第一*", "第二方案"));
    }

    #[test]
    fn a_star_finds_the_pattern_anywhere_in_the_text() {
        // **通配是「在正文里搜索」**：模式出现在正文中间也要命中。
        // 这条守的是「锚定匹配」那个坑——正文必须以模式开头才算命中。
        assert!(wildcard_search("第一*", "今天聊聊第一方案"));
        assert!(wildcard_search("第一*方案", "这是第一阶段的方案"));
        assert!(!wildcard_search("第一*", "今天聊聊第二方案"));
    }

    #[test]
    fn a_lone_star_matches_nothing() {
        // **一条纯 `*` 的禁用词会命中正文的每一个位置**——
        // 也就是「任何文章都被拦下」，而且是硬失败（存不进草稿）。
        assert!(is_degenerate_wildcard("*"));
        assert!(is_degenerate_wildcard("**"));
        assert!(!is_degenerate_wildcard("第一*"));
        assert!(!is_degenerate_wildcard("*第一"));
        assert!(!term_hits("*", "任意正文", false));
        assert!(!term_hits("*", "任意正文", true));
    }

    #[test]
    fn whole_word_does_not_hit_a_longer_word() {
        // 「第一」不是「第一步」——这正是整词模式存在的理由。
        assert!(!whole_word_hit("第一", "第一步先做"));
        assert!(whole_word_hit("第一", "我拿了第一。"));
    }

    #[test]
    fn whole_word_still_hits_a_mixed_phrase() {
        // 「GDP增长」在正文里被切成 `GDP` + `增长`，
        // 但禁用的「GDP」仍然要能命中——不然整词模式会把人设的用法也一起放过。
        assert!(whole_word_hit("GDP", "今年GDP增长很快"));
    }

    #[test]
    fn whole_word_mode_keeps_the_substring_mode_case_sensitivity() {
        // 开关只该改「词边界」，**不该顺手改大小写**。
        assert!(!term_hits("AI", "今天聊聊 ai 助手", true));
        assert!(!term_hits("AI", "今天聊聊 ai 助手", false));
    }

    #[test]
    fn a_star_ignores_the_whole_word_switch() {
        // 带 `*` 的词一律按通配匹配，整词开关对它不生效。
        assert!(term_hits("第一*", "第一步先做", true));
        assert!(term_hits("第一*", "第一步先做", false));
    }

    #[test]
    fn hits_finds_several_terms_and_skips_degenerate_ones() {
        let words = vec!["第一".to_string(), "*".to_string(), "最好".to_string()];
        assert_eq!(
            hits(&words, "我拿了第一，这是最好的方案", false),
            vec!["第一".to_string(), "最好".to_string()]
        );
    }

    #[test]
    fn whole_word_hits_skip_a_longer_word() {
        let words = vec!["第一".to_string()];
        assert!(hits(&words, "第一步先做", true).is_empty());
        assert_eq!(hits(&words, "我拿了第一。", true), vec!["第一".to_string()]);
    }
}
```

- [x] **Step 3：`src-tauri/src/domain/mod.rs` 加模块**

```rust
pub mod banned;
```

（按字母序插在 `pub mod article;` 之后。）

- [x] **Step 4：`qc.rs` 改用新模块**

1. **删掉** `qc.rs` 里原来的 `split_terms`（第 28–34 行那个函数）。
2. 文件顶部加 import：

```rust
use crate::domain::banned;
```

3. `banned_hits` 改成（**签名不许变**——`commands/article.rs` 在用它）：

```rust
/// 正文里命中的禁用词（去重、保持词表顺序）。
pub fn banned_hits(profile: &IpProfile, content: &str) -> Vec<String> {
    let words = banned::split_terms(profile.banned_words.as_deref().unwrap_or(""));
    banned::hits(&words, content, profile.banned_whole_word)
}

/// 词表里被忽略的退化通配项（`*`、`**`……）。
///
/// 单独拿来做质检报告的备注——`banned_hits` 只返回命中的词。
pub fn ignored_wildcards(profile: &IpProfile) -> Vec<String> {
    let words = banned::split_terms(profile.banned_words.as_deref().unwrap_or(""));
    banned::ignored_wildcards(&words)
}
```

> **为什么把循环挪进 `banned.rs`**：整词模式下每个禁用词都要拿正文比对，
> 逐词分词等于把 2000 字的正文分词 N 遍。循环挪进去之后，
> 正文在循环外分词一次，所有词共用同一份词序列。

4. `qc::check()` 的「1) 禁用词」那一段**后面**加一条备注（用**半角冒号**，
   质检报告里的文案一律半角）：

```rust
    // 被忽略的退化通配项要**说出来**——否则用户以为自己写了通配符就该生效。
    let ignored = ignored_wildcards(input.profile);
    if !ignored.is_empty() {
        notes.push(format!("已忽略的通配符项: {}", ignored.join("、")));
    }
```

- [x] **Step 5：`qc.rs` 里补两条测试**

在 `qc.rs` 的 `mod tests` 里加：

```rust
    #[test]
    fn whole_word_mode_does_not_flag_a_longer_word() {
        let mut p = profile();
        p.banned_words = Some("第一".into());
        p.banned_whole_word = true;
        assert!(
            banned_hits(&p, "第一步先做，二步再走").is_empty(),
            "整词模式下「第一」不该命中「第一步」"
        );
        assert_eq!(banned_hits(&p, "我拿了第一。"), vec!["第一".to_string()]);
    }

    #[test]
    fn substring_mode_still_flags_a_longer_word() {
        // 子串模式是默认行为，不能因为加了整词模式就被改掉。
        let mut p = profile();
        p.banned_words = Some("第一".into());
        p.banned_whole_word = false;
        assert_eq!(banned_hits(&p, "第一步先做"), vec!["第一".to_string()]);
    }
```

（`profile()` 是该文件里已有的 helper，名字照抄那个文件里的。）

- [x] **Step 6：门禁 + 提交**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
```

**变异验证**（四条都要做，每条都要 `cp` 备份还原，不许 `git checkout --`）：

1. 把 `split_terms` 里的 `part.split_whitespace()` 改成按整段收（不切空白）→
   `spaces_separate_chinese_terms` 必须红 → `cp` 备份还原 → 绿。
2. 把 `whole_word_hit` 改成 `content.contains(term)` →
   `whole_word_does_not_hit_a_longer_word` 必须红 → 还原 → 绿。
3. 把 `term_hits` 里的 `if term.contains('*')` 分支删掉 →
   `a_star_ignores_the_whole_word_switch` 必须红 → 还原 → 绿。
4. **把 `wildcard_search` 里的 `*pattern*` 改回「只包后缀」或直接用整串匹配** →
   `a_star_finds_the_pattern_anywhere_in_the_text` 必须红 → 还原 → 绿。
   （这条堵的是「通配变成锚定匹配」那个洞：正文必须以模式开头才算命中。）
5. 把 `is_degenerate_wildcard` 改成恒 `false` →
   `a_lone_star_matches_nothing` 必须红 → 还原 → 绿。
6. 把 `tokenize` 里的 `.to_lowercase()` 加回去 →
   `whole_word_mode_keeps_the_substring_mode_case_sensitivity` 必须红 → 还原 → 绿。

```bash
git add src-tauri/src/domain/banned.rs src-tauri/src/domain/mod.rs \
        src-tauri/src/domain/qc.rs src-tauri/Cargo.toml src-tauri/Cargo.lock
git commit -m "feat(qc): 禁用词支持整词匹配、通配与新的切分规则"
```

---

## Task 3：结尾互动段的标志词可配置

**Files:**
- Create: `src-tauri/src/domain/ending.rs`
- Modify: `src-tauri/src/domain/mod.rs`（加 `pub mod ending;`）
- Modify: `src-tauri/src/domain/qc.rs`（删掉常量与函数，改用 `ending::markers`）
- Modify: `src-tauri/src/domain/prompt.rs`（把自定义标志词告诉模型）
- Modify: `src-tauri/src/models.rs`（doc 指向新位置）
- Test: `src-tauri/src/domain/ending.rs`、`src-tauri/src/domain/qc.rs`、`src-tauri/src/domain/prompt.rs`

**背景**：默认的 6 个标志词里有「欢迎」「留言」「评论」这种通用词——
正文里随便出现一次就算「有互动段」，于是结构完整性会误判成「完整」
（准确说：只在**文章末尾 120 字里**找）。
让用户自己定一份列表，误杀与漏报都由用户自己控制。

**语义**：填了 = **只用**用户填的这一份（**替换**默认，不是追加）。
留空 = 用默认那 6 个。

**两个层都要用这一份词表**：提示词要告诉模型「结尾用这些词」，
质检要按同一份词表判「有没有互动段」。
**两边不共用一份真相就会错开**——模型照旧写默认那几个词，
而质检只认用户自己定的那一份 → **每一篇都被判成「结构不完整：缺少结尾互动段」**。
用户想「关掉误杀的默认词」，实际换来了 100% 漏报。

**所以它单独成一个叶子模块 `domain/ending.rs`**：
放进 `prompt.rs` 或 `qc.rs` 里都会形成循环依赖
（`qc.rs` 已经依赖 `prompt.rs` 取默认字数区间）。
这与 Task 2 建 `domain/banned.rs` 是同一个理由。

- [x] **Step 1：写 `src-tauri/src/domain/ending.rs`**

创建 `src-tauri/src/domain/ending.rs`：

```rust
//! 结尾互动段的标志词：从哪来、怎么生效。
//!
//! **为什么单独一个文件**：`domain/prompt.rs`（把人设变成提示词）与
//! `domain/qc.rs`（检查正文）**都要用同一份标志词**——
//! 提示词要告诉模型「结尾用这些词」，质检要按同一份词表判「有没有互动段」。
//! 两边用同一份真相，模型写出来的结尾与质检的判据才不会对不上。
//!
//! **放在 `prompt.rs` 或 `qc.rs` 里都会形成循环依赖**：
//! `qc.rs` 已经依赖 `prompt.rs`（取默认字数区间），
//! `prompt.rs` 若反过来依赖 `qc.rs`，就成了环。
//! 单独一个只依赖 `models` 的叶子模块，两边都往下指。
//!
//! **两条规则**：
//! 1. **用户填了就只用用户填的**（替换，不是追加）——
//!    默认那 6 个词太通用（「欢迎」「留言」在**文章末尾 120 字里**出现一次就算命中），
//!    用户既然自己定了，就说明他要的就是那一份；
//!    追加的话，用户永远也关不掉那些误杀的默认词。
//! 2. **留空（`None` 或只有空白）= 用默认那 6 个。**

use crate::models::IpProfile;

/// **默认**的结尾互动段标志词（用户可在人设里替换，见 `markers()`）。
///
/// **为什么用标志词而不是「必须以问号结尾」**：实测模型的结尾互动段是
/// 「欢迎在评论区留言，一起交流、共同成长！」——以感叹号收尾。
/// 只认问号会把正常的稿子全判成结构残缺。
pub const DEFAULT_MARKERS: [&str; 6] = ["欢迎", "留言", "评论", "一起交流", "你怎么看", "求评论"];

/// 用户自定义的标志词。`None` = **没自定义**，用 `DEFAULT_MARKERS` 那 6 个。
///
/// **分隔符**：换行、逗号（中英文）、顿号、分号（中英文）。
///
/// **空白项不算**：词表里多写的逗号与空格不会变成一个空标志词——
/// 空标志词会命中正文的**每一个位置**（那等于「每一篇都算有互动段」）。
pub fn custom_markers(profile: &IpProfile) -> Option<Vec<String>> {
    let raw = profile.ending_markers.as_deref()?;
    let list: Vec<String> = raw
        .split(['\n', '\r', ',', '，', '、', ';', '；'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if list.is_empty() {
        None
    } else {
        Some(list)
    }
}

/// **生效中**的标志词：用户自定义优先，否则默认那 6 个。
pub fn markers(profile: &IpProfile) -> Vec<String> {
    match custom_markers(profile) {
        Some(list) => list,
        None => DEFAULT_MARKERS.iter().map(|s| s.to_string()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> IpProfile {
        IpProfile {
            ending_markers: None,
            ..Default::default()
        }
    }

    /// **用户填了就替换默认那 6 个**，不是追加。
    ///
    /// 追加的话，用户永远也关不掉那些误杀的默认词——
    /// 那这份设置就等于没用。
    #[test]
    fn a_custom_list_replaces_the_defaults() {
        let mut p = profile();
        p.ending_markers = Some("评论区见".into());
        assert_eq!(markers(&p), vec!["评论区见".to_string()]);
        assert_eq!(custom_markers(&p), Some(vec!["评论区见".to_string()]));
    }

    /// **列表要按分隔符切**——界面上的占位符写的是「逗号分隔」，
    /// 那是主用法（一次写好几个词），不是边角。
    #[test]
    fn a_list_is_split_on_separators() {
        // 界面上占位符写的是「逗号分隔」——这是主路径，必须钉住。
        let mut p = profile();
        p.ending_markers = Some("评论区见, 欢迎留言".into());
        assert_eq!(
            markers(&p),
            vec!["评论区见".to_string(), "欢迎留言".to_string()]
        );
    }

    /// **中文标点也在分隔符集合里**——中文输入法下用户最可能打的就是「，」，
    /// 只测英文逗号的话，把「，」「、」「；」从集合里去掉都不会有人发现。
    #[test]
    fn a_list_is_split_on_chinese_punctuation() {
        let mut p = profile();
        p.ending_markers = Some("评论区见，欢迎留言；求评论".into());
        assert_eq!(
            markers(&p),
            vec![
                "评论区见".to_string(),
                "欢迎留言".to_string(),
                "求评论".to_string()
            ]
        );
    }

    /// **全是分隔符 → 回落到默认**。
    ///
    /// 不回落的话，空列表会让 `any()` 恒为 false——
    /// 于是**每一篇**都被判成「结构不完整：缺少结尾互动段」。
    #[test]
    fn only_separators_fall_back_to_the_defaults() {
        let mut p = profile();
        p.ending_markers = Some(",,,".into());
        assert!(custom_markers(&p).is_none());
        assert_eq!(markers(&p).len(), DEFAULT_MARKERS.len());
    }

    /// **全是空白 → 回落到默认**（与没填一样）。
    #[test]
    fn a_blank_list_falls_back_to_the_defaults() {
        let mut p = profile();
        p.ending_markers = Some("   ".into());
        assert!(custom_markers(&p).is_none());
        assert_eq!(markers(&p).len(), DEFAULT_MARKERS.len());
    }

    /// **没填 → 用默认那 6 个**。
    #[test]
    fn no_custom_list_uses_the_defaults() {
        let p = profile();
        assert!(custom_markers(&p).is_none());
        assert_eq!(markers(&p).len(), DEFAULT_MARKERS.len());
    }
}
```

（下面的代码块由 `tools/sync_plan_code.py` 从仓库同步，**以仓库为准**。）

- [x] **Step 2：`domain/mod.rs` 加模块**

按字母序插在 `pub mod collector;` 之后、`pub mod fingerprint;` 之前：

```rust
pub mod ending;
```

- [x] **Step 3：`qc.rs` 改用新模块**

- 删掉 `qc.rs` 里的 `pub const ENDING_MARKERS`（**整个常量搬走了**，不要留一份在这儿）。
- 删掉 `qc.rs` 里的 `ending_markers()` 函数（搬进 `ending.rs` 了）。
- `use crate::domain::ending;`（按现有 `use` 的字母序插）。
- `has_ending_interaction` 末尾改成：

```rust
    let tail = tail_chars(content, 120);
    ending::markers(profile).iter().any(|m| tail.contains(m))
```

- `mod tests` 里用了 `ENDING_MARKERS.len()` 的那条改成 `ending::DEFAULT_MARKERS.len()`。

- [x] **Step 4：`prompt.rs` 把自定义标志词告诉模型**

`use crate::domain::ending;`（放在 `use crate::models::IpProfile;` 上面——
仓库里 `crate::domain::*` 一律排在 `crate::models::*` 前面）。

在 `build()` 里，`constraint` 渲染出来之后、`let full = format!(...)` **之前**插入：

```rust
    // **用户自定义了结尾标志词时，要把那一份告诉模型。**
    //
    // **为什么必须告诉**：质检只认用户自己定的那一份（`ending::markers`），
    // 而模型不知道用户定了什么 → 模型照旧写「欢迎在评论区留言」，
    // 质检一看「欢迎」「留言」都不在自定义词表里 →
    // **每一篇都被判成「结构不完整：缺少结尾互动段」**。
    // 用户想「关掉误杀的默认词」，实际换来了 100% 漏报。
    //
    // **只在用户自定义时才加这一行**：默认那 6 个词模型自己就会写
    // （提示词里已经有「结尾互动段」这个结构要求），
    // 给所有人加这一行会改变所有人的生成结果——那是另一件事，不在本切片里。
    if let Some(markers) = ending::custom_markers(profile) {
        constraint.push_str(&format!(
            "\n结尾互动段标志词：{}（结尾请用其中之一）",
            markers.join("、")
        ));
    }
```

（`constraint` 要改成 `mut`；`full` 的拼接必须在这段**之后**，否则 `full` 里没有这一行。
提示词里的冒号用**全角**，与 `SYSTEM_TEMPLATE` / `CONSTRAINT_TEMPLATE` 里现成的写法一致。）

- [x] **Step 5：补测试**

`ending.rs` 的 `mod tests`（**每条都要能杀掉对应的变异**）：

- `a_custom_list_replaces_the_defaults`——填了就替换，不是追加；
- `a_list_is_split_on_separators`——**界面上占位符写的是「逗号分隔」，那是主路径**；
- `only_separators_fall_back_to_the_defaults`——全是分隔符 → 空列表 → 回落默认
  （不回落后的坏处：空列表会让 `any()` 恒 false → 每篇都判缺结尾互动段）；
- `a_blank_list_falls_back_to_the_defaults`——全空白等同没填；
- `no_custom_list_uses_the_defaults`——没填用默认那 6 个。

`prompt.rs` 的 `mod tests`（**两条都要**）：

- `custom_ending_markers_reach_the_constraint_segment`——自定义了 → 那一份要进约束段（也在 `full` 里）；
- `no_custom_ending_markers_leaves_the_prompt_untouched`——没自定义 → 提示词一个字都不许多。

`qc.rs` 的 `mod tests` 保留两条：

- `a_custom_marker_list_replaces_the_default_one`——默认词「留言」出现但用户定的是「评论区见」→ 不算有互动段；
- `an_empty_marker_list_falls_back_to_the_defaults`——留空回落默认。

- [x] **Step 6：门禁 + 提交**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
```

**变异验证**（**三条都要做**，每条都要真的红→绿）：

1. 把 `custom_markers` 的返回改成「自定义 + 默认」拼起来 →
   `a_custom_list_replaces_the_defaults` 必须红 → `cp` 备份还原 → 绿。
2. 把 `prompt.rs` 里注入的那段**删掉** →
   `custom_ending_markers_reach_the_constraint_segment` 必须红 → 还原 → 绿。
3. 把 `custom_markers` 的分隔符集合改小（去掉 `,`）→
   `a_list_is_split_on_separators` 必须红 → 还原 → 绿。

```bash
git add src-tauri/src/domain/ending.rs src-tauri/src/domain/mod.rs \
        src-tauri/src/domain/qc.rs src-tauri/src/domain/prompt.rs \
        src-tauri/src/models.rs
git commit -m "feat(qc): 结尾互动段的标志词可配置"
```

---

## Task 4：人设一致性三档（`persona_checked`）

**Files:**
- Modify: `src-tauri/src/models.rs`（`QualityReport`、它的 `Default`、序列化测试）
- Modify: `src-tauri/src/domain/qc.rs`（`check()` 与三条人设相关的测试）
- Modify: `src/types/models.ts`（`QualityReport`）
- Modify: `src/api/article.ts`（`parseQualityReport`）
- Modify: `src/pages/Studio.vue`（质检卡片里的人设一致性那一行）
- Modify: `src/api/__tests__/article.test.ts`（已有 fixture `aReport` 要补字段 + 四条新测试）
- Modify: `src/stores/__tests__/article.test.ts`（`aReport()` 要补字段）
- Modify: `src-tauri/tests/generate_pipeline.rs`（补一条 `note["personaChecked"]` 的断言）
- Test: `src-tauri/src/domain/qc.rs`、`src-tauri/src/models.rs`、`src/api/__tests__/article.test.ts`、`src-tauri/tests/generate_pipeline.rs`

**背景**：现在「人设没设固定观点与口头禅」和「人设一致」都记成 `persona_ok = true`，
**没检查**与**检查通过**分不开。界面上只会显示「人设一致性 ✓」，
让人以为系统真的查过了。加一个 `persona_checked` 字段，三档就分开了：

| `persona_checked` | `persona_ok` | 含义 |
|---|---|---|
| `false` | `true` | **未检查**（人设没设固定观点与口头禅） |
| `true` | `true` | 一致（命中了固定观点或口头禅） |
| `true` | `false` | 不一致（一个都没命中） |

**本任务不做的事**（先说清楚，免得复审时以为是漏了）：
质检面板右上角那个标签（`qcTag`，`src/pages/Studio.vue`）**不动**。
它现在是「有禁用词 → error / 有 warn 行 → warning / 否则 success」，
人设那一行改成 `info` 之后，标签仍会显示「通过」——
**与「相似度」那一行的既有处理一致**（它恒为 `info`，也不影响标签）。
要不要把「没查过」也算成「没通过」，是另一件事（会让没设人设标记的用户永远看不到「通过」），
**记成推迟项**（本任务已写进 Task 13 的推迟项登记一节；
**总览计划的「推迟项登记」表要等 Task 13 Step 6 才落地**）。

- [x] **Step 1：Rust 模型加字段**

`src-tauri/src/models.rs` 的 `QualityReport` 里，在 `persona_ok` 之后加：

```rust
    /// 人设一致性**是否真的检查过**。
    ///
    /// **与 `persona_ok` 一起看才有三档**：
    /// - `false` + `true` = 未检查（人设没设固定观点与口头禅）；
    /// - `true` + `true` = 一致；
    /// - `true` + `false` = 不一致。
    ///
    /// **为什么要单独一列**：只有 `persona_ok: bool` 时，
    /// 「没检查」与「检查通过」都是 `true`，界面上分不开，
    /// 用户会以为系统真按人设查过了。
    pub persona_checked: bool,
```

**三处构造都要跟着改**（搜 `QualityReport {` 与 `impl Default for QualityReport` 找全）：

1. `qc.rs` 的 `check()`——主要的一处（Step 2 改）。
2. `models.rs` 的 `impl Default for QualityReport`——**手写的默认值要补这一列**。
   取 `false`（「没查过」），不是 `true`：
   默认报告是**占位用的干净报告**，它从没真的查过人设，
   说「查过了且一致」是撒谎。

```rust
            persona_ok: true,
            // **默认报告是「没查过」**：它从没真的查过人设，
            // 说「查过了且一致」是撒谎。
            persona_checked: false,
            notes: Vec::new(),
```

3. `models.rs` 的 `quality_report_serializes_camel_case` 那条测试里的字面量——
   它少一个字段就编译不过；顺手在里面加一条断言：

```rust
            persona_ok: false,
            persona_checked: true,
            notes: vec!["命中禁用词: 最".to_string()],
        };
        let text = serde_json::to_string(&r).expect("序列化");
        assert!(text.contains("\"wordsOk\""), "实际: {text}");
        assert!(text.contains("\"bannedHits\""), "实际: {text}");
        assert!(text.contains("\"structureOk\""), "实际: {text}");
        assert!(text.contains("\"simScore\""), "实际: {text}");
        assert!(text.contains("\"personaOk\""), "实际: {text}");
        assert!(text.contains("\"personaChecked\""), "实际: {text}");
```

- [x] **Step 2：`check()` 里分开记两件事**

`qc.rs` 的 `check()` 里，把人设那一段改成：

```rust
    // 5) 人设一致性
    let has_persona_terms = !split_lines(input.profile.catchphrases.as_deref().unwrap_or("")).is_empty()
        || !split_lines(input.profile.fixed_views.as_deref().unwrap_or("")).is_empty();
    let hits_of_persona = persona_hits(input.profile, input.content);
    // **「没检查」与「检查通过」必须分开记**：
    // 只有 persona_ok 一个 bool 时，「人设没设标记」与「完全一致」都是 true，
    // 界面上分不开，用户会以为系统真按人设查过了。
    //
    // **口径是「人设设了标记」**，不是「命中了至少一条」——
    // 设了标记却一条都没命中，那是「不一致」，不是「没查过」。
    //
    // **必须与下面 `persona_ok` 的分支条件同源**：
    // 两者都取 `has_persona_terms`（`persona_hits` 用的也是同两个字段、
    // 同一个 `split_lines`），否则会出现「查过了却说没查过」的错档。
    let persona_checked = has_persona_terms;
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
```

并在 `QualityReport { ... }` 里加 `persona_checked,`（放在 `persona_ok,` 后面）。

- [x] **Step 3：Rust 测试把三档钉住**

`qc.rs` 里已经有两条人设相关的测试，**在它们身上补断言**，别新写一套：

```rust
    /// 人设的固定观点一个都没命中 → 人设一致性不通过。
    #[test]
    fn missing_every_persona_marker_fails_the_persona_check() {
        let p = profile();
        let c = "### 一、换个说法\n### 二、再换个说法\n### 三、还是换个说法\n欢迎留言交流\n";
        let r = check(&input(&p, c, &[]));
        assert!(!r.persona_ok, "没命中人设标记应不通过");
        assert!(r.persona_checked, "设了标记就说明确实查过");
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
            !r.persona_checked,
            "没设标记时不能说查过了——那是「未检查」那一档"
        );
        assert!(
            r.notes.iter().any(|n| n.contains("未做人设一致性检查")),
            "应说明没做这项检查，实际: {:?}",
            r.notes
        );
    }
```

再**新写一条**，把三档一次钉住
（原来那两条测试都只看 `persona_ok`，分不清「没查过」与「查过了」）：

```rust
    /// **三档一次钉住**：未检查 / 一致 / 不一致。
    ///
    /// **为什么要有这条**：只看 `persona_ok` 时，
    /// 「没查过」与「查过了且一致」都是 `true`——分不开。
    #[test]
    fn the_three_persona_states_are_distinguishable() {
        // 1) 没设任何标记 → 未检查
        let mut bare = profile();
        bare.catchphrases = None;
        bare.fixed_views = None;
        let r1 = check(&input(&bare, &good_content(), &[]));
        assert!(!r1.persona_checked, "没设标记时是未检查");
        assert!(r1.persona_ok, "未检查不算跑偏");

        // 2) 设了标记且命中 → 一致
        let hit = profile();
        let r2 = check(&input(&hit, &good_content(), &[]));
        assert!(r2.persona_checked, "设了标记就是查过了");
        assert!(r2.persona_ok, "命中口头禅应算一致");

        // 3) 设了标记但一个都没命中 → 不一致
        let p = profile();
        let c = "### 一、换个说法\n### 二、再换个说法\n### 三、还是换个说法\n欢迎留言交流\n";
        let r3 = check(&input(&p, c, &[]));
        assert!(r3.persona_checked, "设了标记就是查过了");
        assert!(!r3.persona_ok, "一个都没命中应算跑偏");
    }
```

> **三档靠的是 `persona_checked` 与 `persona_ok` 的组合**——
> 单独看任何一个 bool 都分不出三档。

**再补一处端到端的断言**（`src-tauri/tests/generate_pipeline.rs`）：
那里是**唯一钉住「库里那份 JSON 的键」的地方**，
键名拼错（比如写成 `persona_checked`）时前端会把它当「没有这个键」，
人设那一行永远显示「未检查」，而别处的断言**照样全绿**：

```rust
    assert_eq!(note["wordsOk"], false, "55 字低于下限，字数这一项该不通过");
    assert_eq!(note["personaOk"], true, "正文里有口头禅「一起交流」，人设这一项该通过");
    // **`personaChecked` 这个键也要钉住**：
    // 这里是**唯一钉住「库里那份 JSON 的键」的地方**——
    // 键名拼错（比如写成 `persona_checked`）时，
    // 前端解析会把它当「没有这个键」，人设那一行永远显示「未检查」，
    // 而别处的断言**照样全绿**。
    assert_eq!(
        note["personaChecked"],
        true,
        "人设设了标记就说明确实查过了，键名也必须是 personaChecked"
    );
```

- [x] **Step 4：前端类型**

`src/types/models.ts` 的 `QualityReport` 里加：

```ts
  /** 人设一致性是否真的检查过。false = 人设没设标记，未检查。 */
  personaChecked: boolean
```

- [x] **Step 5：前端解析要容错**

`src/api/article.ts` 的 `parseQualityReport()` **收的是一段 JSON 原文**
（`article.qualityNote` 那一列），不是对象。
它现在要求**八个字段齐全**，缺一个就返回 `null`。
`personaChecked` 是**新字段**，旧库里存的报告没有它——所以它必须**可缺省**。

**只加三处，不要重写整个函数**（那个函数还有八个字段的逐个校验，
重写时很容易漏掉一个——漏掉一个，那一个字段就是 `undefined`，
类型上却会被当成 `boolean`，那是**类型撒谎**）：

1. 在**所有 `if (...) return null` 之后**、`return { ... }` **之前**加：

```ts
  // 旧报告没有 personaChecked：按「没查过就一定不是查出来的」推定——
  // personaOk 为 false 说明确实查了而且没过（那 `personaChecked` 必为 true）；
  // personaOk 为 true 时分不清「没查过」与「查过了且一致」，保守地当成没查过。
  const personaChecked =
    typeof v.personaChecked === 'boolean' ? v.personaChecked : !personaOk
```

（`v` 是那个函数里已经有的 `parsed as Record<string, unknown>`——
**沿用那个名字**，别再解构一遍。）

2. 在 `return { ... }` 里，`personaOk,` **后面**加一行 `personaChecked,`。

3. **不要动**那八个字段的校验，也不要动 `if (note == null || note.trim() === '') return null`。

**另外在这个函数的文档注释里加一句**（它现在只说「八个字段每一个都要验」）：

```
 * **`personaChecked` 是唯一的例外**：它是后加的字段，旧报告里没有，
 * 缺省按「未检查」处理（见下面那行推定）。
 * **它的值类型不对时按「缺失」处理，不是返回 `null`**——
 * 它是后加的字段，类型不对的旧数据当「没有这个键」推定即可，
 * 不该因此把整份报告判成「没有报告」。
```

**文档注释里那句「八个字段每一个都要验」也要改准**
（TS 类型里已经是九个必填字段了，`personaChecked` 是唯一可缺省的那个）：

```
 * **必填字段每一个都要验**（`personaChecked` 除外）：
 * 报告的类型有**九个**必填字段
 * （`words` / `wordsOk` / `blocked` / `bannedHits` / `structureOk` /
 * `simScore` / `personaOk` / `personaChecked` / `notes`），
 * 其中 **`personaChecked` 是唯一可缺省的一个**（见下面那段）。
```

- [x] **Step 6：Studio 页把「未检查」显示出来**

`src/pages/Studio.vue` 的质检面板是**一个 `qcRows` 计算属性**，
每一行是 `{ label, state, detail }`，`state` 有三档
（`'ok' | 'warn' | 'info'`，`info` 那一档渲染成灰色标签）。

人设那一行现在只按 `personaOk` 分两档。改成三档：

```ts
    {
      label: '人设',
      state: r.personaChecked ? (r.personaOk ? 'ok' : 'warn') : 'info',
      detail: r.personaChecked ? (r.personaOk ? '一致' : '跑偏') : '未检查',
    },
```

（**替换 `qcRows` 里人设那一行**，其余四行不动。
`info` 这一档模板里已经渲染成灰色标签（`:type="row.state === 'warn' ? 'error' : row.state === 'ok' ? 'success' : 'default'"`），
不用改模板。）

**`qcTag` 的文档注释要与代码对上**（它写的是「全都 `ok` → success」，
代码实际是「**没有 `warn` 行** → success」——现在还有两行恒为 `info`）：

```
 * **按 `qcRows` 算**：
 * - 有禁用词 → `error` / 「有禁用词」；
 * - 别的行有 `warn` → `warning` / 「需确认」；
 * - **没有 `warn` 行** → `success` / 「通过」。
 *
 * **相似度那一行恒为 `info`**，不算 `warn`（它不判对错）；
 * 人设那一行在「未检查」时也是 `info`——
 * **「没查过」不算「没通过」**，所以标签这时仍显示「通过」
 * （**这是已登记的推迟项**，本切片不改 `qcTag` 的行为）。
```

> **`qcTag` 的行为一个字都不许改**——它在人设「未检查」时仍显示「通过」，
> 是**已登记的推迟项**（见 Task 13 里那条「新登记一条推迟项」）。

- [x] **Step 7：前端测试**

**先修已有的 fixture**——这一步不做，后面的测试会莫名其妙地红：

`src/api/__tests__/article.test.ts` 里那个 `aReport`：

```ts
  /** 一份完整的报告（字段与后端 `models::QualityReport` 一一对应）。 */
  const aReport = {
    words: 120,
    wordsOk: true,
    blocked: false,
    bannedHits: [] as string[],
    structureOk: true,
    simScore: null as number | null,
    personaOk: true,
    personaChecked: true,
    notes: ['字数合格'],
  }
```

> **为什么必须改**：有一条现成的测试是
> `expect(parseQualityReport(JSON.stringify(aReport))).toEqual(aReport)`。
> `parseQualityReport` 现在多返回一个 `personaChecked`，
> 而 `aReport` 里没有 → `toEqual` 不相等 → **那条测试会红**。
> 它红的理由与本次改动无关，是 fixture 漏了新字段。

`src/stores/__tests__/article.test.ts` 里那个 `aReport(): QualityReport` 也一样
（它是**有类型的**返回值，少一个必填字段 `vue-tsc` 会直接报错）：

```ts
function aReport(): QualityReport {
  return {
    words: 2,
    wordsOk: true,
    blocked: false,
    bannedHits: [],
    structureOk: true,
    simScore: null,
    personaOk: true,
    personaChecked: true,
    notes: [],
  }
}
```

**再加两条新测试**
（**注意：`parseQualityReport` 收的是 JSON 原文，要 `JSON.stringify`**）：

```ts
  /**
   * **`personaChecked` 是后加的字段**，旧报告里没有它。
   *
   * 它缺省时**不能**当成「查过了」——旧报告里 `personaOk` 为 true 时，
   * 分不清是「没查过」还是「查过了且一致」，保守地当成没查过。
   */
  it('旧报告没有 personaChecked 时按未检查处理', () => {
    const raw = {
      words: 100, wordsOk: true, blocked: false, bannedHits: [],
      structureOk: true, simScore: null, personaOk: true, notes: [],
    }
    const r = parseQualityReport(JSON.stringify(raw))
    expect(r).not.toBeNull()
    expect(r!.personaChecked).toBe(false)
  })

  it('新报告带 personaChecked 时照它走', () => {
    const raw = {
      words: 100, wordsOk: true, blocked: false, bannedHits: [],
      structureOk: true, simScore: null, personaOk: true, personaChecked: true, notes: [],
    }
    const r = parseQualityReport(JSON.stringify(raw))
    expect(r!.personaChecked).toBe(true)
  })

  /**
   * **旧报告 + `personaOk: false` → 反推「查过了」**。
   *
   * 旧报告里 `personaOk` 只有两种来源：
   * - 人设没设标记 → 那时它是 `true`（表达的是「没检查」）；
   * - 人设设了标记但一个都没命中 → 它是 `false`（那必然**查过**了）。
   *
   * 所以 `personaOk` 为 false 时，`personaChecked` **必为 true**。
   * 把它当成「没查过」的话，库里所有旧文章的人设行会从「跑偏」（红）
   * 悄悄变成「未检查」（灰）——正是这次改动要消灭的那种错类。
   */
  it('旧报告里 personaOk 为 false 时反推为查过了', () => {
    const raw = {
      words: 100, wordsOk: true, blocked: false, bannedHits: [],
      structureOk: true, simScore: null, personaOk: false, notes: [],
    }
    const r = parseQualityReport(JSON.stringify(raw))
    expect(r).not.toBeNull()
    expect(r!.personaChecked).toBe(true)
  })

  /**
   * **「不一致」这一档在解析层也要钉住**。
   *
   * `personaOk: false` + `personaChecked: true` = 查过了、没命中。
   */
  it('新报告里 personaOk 为 false 时 personaChecked 照它走为 true', () => {
    const raw = {
      words: 100, wordsOk: true, blocked: false, bannedHits: [],
      structureOk: true, simScore: null, personaOk: false, personaChecked: true, notes: [],
    }
    const r = parseQualityReport(JSON.stringify(raw))
    expect(r).not.toBeNull()
    expect(r!.personaChecked).toBe(true)
  })
```

> **为什么 `personaOk: false` 那一条必须有**：
> 把推定改成「缺省一律当没查过」（`... : false`），
> 原来那两条测试**照样全绿**——而库里所有旧文章的人设行会从「跑偏」（红）
> 悄悄变成「未检查」（灰），正是这次改动要消灭的那种错类。
> （改成 `... : personaOk` 那一侧不用补：原来那条「旧报告没有 personaChecked 时按未检查处理」
> 已经守得住它——`personaOk` 为 true 时推出 `true`，那条期望 `false`，会红。）

- [x] **Step 8：门禁 + 提交**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
pnpm test
pnpm exec vue-tsc --noEmit
```

**变异验证**（三条都要做）：

1. Rust 侧：把 `check()` 里的 `persona_checked = has_persona_terms` 改成恒 `true` →
   `no_persona_markers_means_no_persona_check` 与
   `the_three_persona_states_are_distinguishable` **必须红** →
   `cp` 备份还原 → 绿。
2. 前端：把 `parseQualityReport` 里的 `!personaOk` 改成恒 `true` →
   第一条前端测试必须红 → 还原 → 绿。
3. 前端（**另一侧**）：把 `!personaOk` 改成恒 `false` →
   「旧报告里 `personaOk` 为 false 时反推为查过了」那条必须红 → 还原 → 绿。
   > 只验第 2 条的话，把推定改成「缺省一律当没查过」这一侧**没人守**：
   > 库里所有旧文章的人设行会从「跑偏」（红）悄悄变成「未检查」（灰）。

```bash
git add src-tauri/src/models.rs src-tauri/src/domain/qc.rs src/types/models.ts \
        src/api/article.ts src/pages/Studio.vue src/api/__tests__/article.test.ts \
        src/stores/__tests__/article.test.ts src-tauri/tests/generate_pipeline.rs
git commit -m "feat(qc): 人设一致性区分未检查与一致"
```

---

## Task 5：平台枚举与四版规格 + 改写提示词

**Files:**
- Create: `src-tauri/src/domain/platform.rs`
- Modify: `src-tauri/src/models.rs`（`Platform` / `PlatformVariant` / `VariantChunk` / `VariantReady`）
- Modify: `src-tauri/src/domain/mod.rs`（加 `pub mod platform;`）
- Modify: `src/types/models.ts`（`Platform` / `PLATFORM_LABELS` / `PlatformVariant` / `VariantChunk` / `VariantReady`）
- Modify: `src-tauri/src/infra/db.rs`（`platform` 的 CHECK 与 Rust 侧取值连起来）
- Test: `src-tauri/src/domain/platform.rs`（`mod tests`）、`src-tauri/src/models.rs`（现有测试）、`src-tauri/src/infra/db.rs`（现有测试）

**背景**：四版不是「同一篇换个标题」——四个平台的**长度、结构、语气**都不一样。
公众号要 1200–2000 字的深度长文、小红书要 300–800 字的短文案、
知乎要论证、头条要口语化。这些是**业务规则**，得有一处说了算。

**分层**：`Platform` 枚举放在 `models.rs`（它是跨层的数据类型；
`models.rs` 不能反过来依赖 `domain`），四版规格放在 `domain/platform.rs`。

- [x] **Step 1：`models.rs` 加四个类型**

在 `src-tauri/src/models.rs` 里加：

```rust
/// 四个发布平台。
///
/// **`as_str()` 的取值与 `publish_record.platform` 那一列完全一致**
/// （`wechat` / `xiaohongshu` / `zhihu` / `toutiao`），
/// 这样导出与发布记录能对上，不用再做一张映射表。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Platform {
    Wechat,
    Xiaohongshu,
    Zhihu,
    Toutiao,
}

impl Platform {
    /// 四个平台的全集（界面上的四张卡片）。
    pub const ALL: [Platform; 4] = [
        Platform::Wechat,
        Platform::Xiaohongshu,
        Platform::Zhihu,
        Platform::Toutiao,
    ];

    /// 存进 `publish_record.platform` 的字符串。
    pub fn as_str(&self) -> &'static str {
        match self {
            Platform::Wechat => "wechat",
            Platform::Xiaohongshu => "xiaohongshu",
            Platform::Zhihu => "zhihu",
            Platform::Toutiao => "toutiao",
        }
    }

    /// 从字符串解析（读库里的旧值用）。
    pub fn from_value(s: &str) -> Option<Platform> {
        match s {
            "wechat" => Some(Platform::Wechat),
            "xiaohongshu" => Some(Platform::Xiaohongshu),
            "zhihu" => Some(Platform::Zhihu),
            "toutiao" => Some(Platform::Toutiao),
            _ => None,
        }
    }
}

/// 一个平台的改写版本。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlatformVariant {
    /// 平台。
    pub platform: Platform,
    /// 标题。
    pub title: String,
    /// 正文（Markdown）。
    pub content_md: String,
    /// 字数（按 `qc::count_words` 的口径）。
    pub word_count: i64,
    /// 生成时间（`YYYY-MM-DD HH:MM:SS`）。
    pub created_at: String,
}

/// 平台版本改写的流式分片。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VariantChunk {
    /// 任务记录 id。
    pub task_id: i64,
    /// 被改写的文章 id。
    pub article_id: i64,
    /// 平台。
    pub platform: Platform,
    /// 这一段文本。
    pub delta: String,
    /// 是否是终态分片。
    pub done: bool,
}

/// 平台版本改写完成的回执。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VariantReady {
    /// 任务记录 id。
    pub task_id: i64,
    /// 被改写的文章 id。
    pub article_id: i64,
    /// 平台。
    pub platform: Platform,
    /// 落库的版本。
    pub variant: PlatformVariant,
}
```

**顺带给 `PublishRecord.platform` 补一行注释**（**不改它的类型**）：

后端这个字段仍是**裸 `String`**，而同文件的 `PlatformVariant.platform` 已经是 `Platform`。
前端这次把 `PublishRecord.platform` 收紧成了具名 `Platform`，
但后端这个字段类型上**不承诺任何取值**——前端的 union 因此不是后端类型的忠实投影。

```rust
    /// **刻意用 `String` 而不是 `Platform`**：这一列直接承载库里的原始值，
    /// 发布记录那一列的取值清单以 `001_init.sql` 的 CHECK 为准；
    /// 收紧类型会波及读库那一层（要按 `Platform::from_value` 解析，坏值会报错），
    /// 留给发布那一节一起改。
    pub platform: String,
```

- [x] **Step 2：写 `src-tauri/src/domain/platform.rs`**

创建 `src-tauri/src/domain/platform.rs`：

```rust
//! 四个发布平台的改写规格。
//!
//! **平台枚举在 `models.rs`**（`Platform`）——它是跨层的数据类型，
//! `models.rs` 不能反过来依赖 `domain`。这里放的是**规格**：
//! 每个平台要多少字、什么风格、什么结构、怎么开头结尾。
//!
//! **四个平台不是「同一篇换个标题」**：公众号要深度长文、小红书要短文案、
//! 知乎要论证、头条要口语化。长度、结构、语气都不一样，
//! 所以每个平台一份规格，而不是一份规格加几个形容词。

use crate::models::Platform;

/// 一个平台的改写规格。
#[derive(Debug, Clone, PartialEq)]
pub struct PlatformSpec {
    /// 字数下限。
    pub min_words: i64,
    /// 字数上限。
    pub max_words: i64,
    /// 风格要求（进提示词）。
    pub style: &'static str,
    /// 结构要求（进提示词）。
    pub structure: &'static str,
    /// 开头要求（进提示词）。
    pub opening: &'static str,
    /// 结尾要求（进提示词）。
    pub ending: &'static str,
}

/// 取某个平台的规格。
pub fn spec(platform: Platform) -> PlatformSpec {
    match platform {
        Platform::Wechat => PlatformSpec {
            min_words: 1200,
            max_words: 2000,
            style: "深度长文，逻辑清楚，有自己的判断，不写空话",
            structure: "至少三个小节，每节一个小标题（用 ### 开头）",
            opening: "开头用一句话点明这篇要解决什么问题",
            ending: "结尾有一段引导读者在评论区交流的话",
        },
        Platform::Xiaohongshu => PlatformSpec {
            min_words: 300,
            max_words: 800,
            style: "轻松口语，像跟朋友聊天，短句多，不端着",
            structure: "不分小节，用空行分段，每段不超过三行",
            opening: "开头第一句就要抓住人",
            ending: "结尾留一个具体的问题邀请读者评论",
        },
        Platform::Zhihu => PlatformSpec {
            min_words: 1000,
            max_words: 1800,
            style: "深度论证，先给结论再展开，专业但不堆术语",
            structure: "至少三个小节，每节一个小标题（用 ### 开头），每节都要有论据",
            opening: "开头直接给结论",
            ending: "结尾说明这个结论在什么情况下不适用",
        },
        Platform::Toutiao => PlatformSpec {
            min_words: 600,
            max_words: 1200,
            style: "口语化，信息密度高，不绕弯子",
            structure: "不分小节，用空行分段",
            opening: "开头直入主题，第一句就说清是什么事",
            ending: "结尾一句话把要点收回来",
        },
    }
}

/// 平台的中文显示名。
pub fn display_name(platform: Platform) -> &'static str {
    match platform {
        Platform::Wechat => "公众号",
        Platform::Xiaohongshu => "小红书",
        Platform::Zhihu => "知乎",
        Platform::Toutiao => "头条",
    }
}

/// 平台改写的提示词模板。
///
/// **四段结构**：系统 / 约束 / 原文 / 输出。
///
/// **这里的「系统」是模板里的第一段（人设），不是 LLM 的系统段**——
/// LLM 的系统段是 `domain/rewrite.rs` 的 `PLATFORM_REWRITE_SYSTEM`，
/// 两者**不是一回事**：本模板的四段**全在用户段里**，
/// 系统段只交代「怎么写」（输出形状、不复述人设）。
/// 读这份模板时别把「[系统]」那行当成系统段。
///
/// **两档标记**（与 `domain/prompt.rs` 同一套）：
/// - **段标**用 ASCII 方括号（`[系统]` / `[约束]` / `[输出]`）——
///   标的是「一段话」。
/// - **块标**用尖括号（`<<<原文开始>>>` / `<<<原文结束>>>`）——
///   标的是「一整块原文」。**块里并非纯用户内容**：
///   中间还夹着「标题：」「正文：」两行模板标签。
///
/// **为什么只有两档**：混用两套标记（方括号 + 全角【】）会让模型
/// 分不清「段」与「块」——它可能把块标当成要输出的内容照抄一遍。
///
/// **`{article}` 独占一行**：正文如果与别的文字挤在同一行，
/// 模型分不清哪句是模板、哪句是原文——这是 `domain/prompt.rs` 里
/// `{material}` 独占一行的那条防线，在这里同样成立。
///
/// **必须单遍替换**：插入的值不再参与后续替换。
/// 链式 `.replace()` 会把**用户内容里**的占位符字面量吃掉——
/// 例：人设描述里写「{domain}」，链式渲染的结果是「后端架构」，
/// 用户写的字被静默改掉了。单遍渲染只在**原始模板**上找占位符。
/// （`domain/prompt.rs` 的 `render` 就是单遍的；**本模板由 `domain/rewrite.rs` 的
/// `build_prompt` 交给它渲染**——不自己拼字符串、不自己替换。）
///
/// **如果**改成链式 `.replace()`，**替换顺序就是契约的一部分**——
/// 链式替换只会吃掉「先插入、后被替换」的值，换个顺序结论就变了。
/// （上例里被吃掉的是人设描述里的 `{domain}`：人设先插入、领域后替换；
/// 标题里的 `{domain}` 反而不会被吃掉——领域那一步早就过去了。）
///
/// **但现在不是链式**：`prompt::render` 是**单遍**的——按占位符名在**原始模板**上查找，
/// 插入的值原样带出去、**不再参与替换**。
/// 所以**顺序无关**：`pairs` 的先后**不影响**结果，
/// 上面那个顺序**不是**本模板的契约，**别把它当契约读**。
pub const REWRITE_TEMPLATE: &str = "\
[系统] 你是{persona}，{domain}方向的内容作者。
[约束] 字数 {min_words}-{max_words} 字。风格：{style}。结构：{structure}。开头：{opening}。结尾：{ending}。`<<<原文开始>>>` 与 `<<<原文结束>>>` 只是边界标记，不要出现在输出里。
<<<原文开始>>>
标题：{title}
正文：
{article}
<<<原文结束>>>
[输出] 先输出标题，空一行，再输出正文；纯文本，不要 JSON 包裹。";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_platform_has_its_own_word_range() {
        // 四个平台的字数区间不能重合成一个——那就等于没做四版。
        let ranges: Vec<(i64, i64)> = Platform::ALL
            .iter()
            .map(|p| {
                let s = spec(*p);
                (s.min_words, s.max_words)
            })
            .collect();
        for i in 0..ranges.len() {
            for j in (i + 1)..ranges.len() {
                assert_ne!(
                    ranges[i], ranges[j],
                    "两个平台的字数区间不能一样，否则改写出来的东西没有区别"
                );
                // 上下限也要**各自**不同：只查整段区间的话，
                // 把一个平台的下限挪到另一个平台的下限上（上限仍不同），
                // 上面那条断言照样绿——规格已经开始重合了却没人拦。
                assert_ne!(
                    ranges[i].0, ranges[j].0,
                    "两个平台的字数下限不能一样，否则改写出来的东西没有区别"
                );
                assert_ne!(
                    ranges[i].1, ranges[j].1,
                    "两个平台的字数上限不能一样，否则改写出来的东西没有区别"
                );
            }
        }
    }

    #[test]
    fn every_platform_has_a_display_name() {
        for p in Platform::ALL {
            assert!(!display_name(p).is_empty());
        }
    }

    #[test]
    fn the_article_placeholder_owns_its_line() {
        // `{article}` 必须独占一行——见 REWRITE_TEMPLATE 的注释。
        //
        // 提示语里的花括号要分两处处理：`assert!` 的提示语是**格式串**，
        // 单层花括号会被当成「隐式捕获变量名」，这里没有同名变量可捕获，直接编译不过；
        // 而 `expect` 的提示语**不做格式化**，原样显示，所以那里保持单层花括号。
        let lines: Vec<&str> = REWRITE_TEMPLATE.lines().collect();
        let idx = lines
            .iter()
            .position(|l| l.trim() == "{article}")
            .expect("模板里要有 {article} 占位");
        assert!(idx > 0, "{{article}} 不能是第一行");
    }

    /// 模板里的占位符集合**恰好**是这 10 个。
    ///
    /// **为什么要有这条**：渲染时**按这些占位符逐个替换**
    /// （`domain/rewrite.rs` 的 `build_prompt` 交给 `prompt::render` 做这件事）。
    /// 模板里多一个 `{tone}` 或少一个 `{ending}`，
    /// 字面量 `{tone}` 会**原样进到发给模型的提示词里**，而现在没有任何测试会红。
    #[test]
    fn the_template_has_exactly_the_expected_placeholders() {
        let mut found: Vec<&str> = Vec::new();
        let mut rest = REWRITE_TEMPLATE;
        while let Some(start) = rest.find('{') {
            rest = &rest[start + 1..];
            let Some(end) = rest.find('}') else { break };
            found.push(&rest[..end]);
            rest = &rest[end + 1..];
        }
        found.sort_unstable();
        assert_eq!(
            found,
            vec![
                "article", "domain", "ending", "max_words", "min_words", "opening", "persona",
                "structure", "style", "title",
            ],
            "模板的占位符集合变了，替换逻辑要跟着改: {found:?}"
        );
    }

    /// `{article}` 只能出现一次。
    ///
    /// 出现两次 = 正文被渲染两遍，模型会当成两篇文章。
    #[test]
    fn the_article_placeholder_appears_exactly_once() {
        assert_eq!(
            REWRITE_TEMPLATE.matches("{article}").count(),
            1,
            "{{article}} 只能出现一次: {REWRITE_TEMPLATE}"
        );
    }

    /// 铁律护栏：模板与平台规格里不得出现「IP」二字。
    ///
    /// 实测 `qwen3:14b` 会把「IP」理解成网络协议里的地址，
    /// 产出「IP数据池」类跑偏内容；把「IP」全部替换后才切题。
    ///
    /// **规格文案也要扫**：四个平台的 `style` / `structure` / `opening` / `ending`
    /// 会被拼进**同一份**提示词，只扫模板等于给了一个「已覆盖」的假象——
    /// 在中文规格里写「突出 IP 人设」这类话是很自然会犯的错。
    #[test]
    fn template_constants_never_contain_ip() {
        let mut texts: Vec<(String, &str)> = vec![("REWRITE_TEMPLATE".to_string(), REWRITE_TEMPLATE)];
        for p in Platform::ALL {
            let s = spec(p);
            // **带上平台名**：失败时要一眼看出是哪个平台的哪一段文案。
            let who = p.as_str();
            texts.push((format!("style/{who}"), s.style));
            texts.push((format!("structure/{who}"), s.structure));
            texts.push((format!("opening/{who}"), s.opening));
            texts.push((format!("ending/{who}"), s.ending));
        }
        for (name, tpl) in texts {
            assert!(
                !tpl.to_uppercase().contains("IP"),
                "{name} 里出现了「IP」，实测会把模型带偏到网络协议: {tpl}"
            );
        }
    }
}
```

- [x] **Step 3：`src-tauri/src/domain/mod.rs` 加模块**

```rust
pub mod platform;
```

（按字母序插在 `pub mod material;` 之后。）

- [x] **Step 4：前端类型**

`src/types/models.ts` 里加：

**同时把 `PublishRecord.platform` 的内联 union 改成具名的 `Platform`**——
同一个文件里留两份等价的平台取值定义，改一边另一边不跟着改：

```ts
export interface PublishRecord {
  id: number
  articleId: number
  /** 用具名的 `Platform`，不要在这里再写一份内联 union。 */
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

（TS 的类型别名会提升，声明在后面不影响前面引用。）

```ts
/** 四个发布平台。取值与后端 `publish_record.platform` 一致。 */
export type Platform = 'wechat' | 'xiaohongshu' | 'zhihu' | 'toutiao'

/** 四个平台的中文显示名（界面上的卡片标题）。 */
export const PLATFORM_LABELS: Record<Platform, string> = {
  wechat: '公众号',
  xiaohongshu: '小红书',
  zhihu: '知乎',
  toutiao: '头条',
}

/** 一个平台的改写版本。 */
export interface PlatformVariant {
  platform: Platform
  title: string
  contentMd: string
  wordCount: number
  createdAt: string
}

/** 平台版本改写的流式分片。 */
export interface VariantChunk {
  taskId: number
  articleId: number
  platform: Platform
  delta: string
  done: boolean
}

/** 平台版本改写完成的回执。 */
export interface VariantReady {
  taskId: number
  articleId: number
  platform: Platform
  variant: PlatformVariant
}
```

- [x] **Step 5：`models.rs` 补一条序列化测试**

`src-tauri/src/models.rs` 的 `mod tests` 里加（**按该文件里现成的测试写法改**）：

```rust
    /// 四个平台枚举的取值就是 `publish_record.platform` 那一列的取值。
    ///
    /// 改了会让已发布的记录对不上：库里存的是 `xiaohongshu`，
    /// 界面按 `xhs` 去查就查不出来。
    #[test]
    fn the_platform_enum_serializes_to_the_publish_record_values() {
        // **遍历 `Platform::ALL`**，而不是写死的四元数组：
        // 将来加了第 5 个平台（`Platform::ALL` 变成 5 个）时，
        // 写死的数组**完全不会覆盖它**——新平台的取值没有任何护栏，
        // 而 `001_init.sql` 的 CHECK 只允许 4 个值，插库时会炸。
        for platform in Platform::ALL {
            let expected = platform.as_str();
            assert_eq!(
                serde_json::to_string(&platform).expect("序列化"),
                format!("\"{expected}\""),
                "平台 {expected} 的序列化结果与 as_str 不一致"
            );
            // `as_str()` 与序列化必须给**同一个**字符串。
            // 这两处各写一遍，改了一处忘了另一处，发布记录就写错列了。
            assert_eq!(
                Platform::from_value(expected),
                Some(platform),
                "平台 {expected} 解析不回来"
            );
        }
        // **单独钉住这四个值**就是 `publish_record.platform` 那一列的取值。
        //
        // **两边都用切片**：定长数组对定长数组，将来加了第 5 个平台会变成
        // `[&str; 5]` 对 `[&str; 4]`——直接**编译不过**，
        // 而不是像注释承诺的那样「以可读的方式被这条测试拦住」。
        assert_eq!(
            Platform::ALL.map(|p| p.as_str()).as_slice(),
            ["wechat", "xiaohongshu", "zhihu", "toutiao"].as_slice(),
            "平台取值与 001_init.sql 的 CHECK 必须同步：加平台要同时改迁移、Rust 侧取值与这条断言"
        );
        assert_eq!(Platform::from_value("douyin"), None);
    }
```

- [x] **Step 6：把 Rust 侧的取值和数据库的 CHECK 连起来**

`src-tauri/src/infra/db.rs` 改成：

**真正的权威清单在 `src-tauri/migrations/001_init.sql:100`**：

```sql
  platform     TEXT NOT NULL CHECK (platform IN ('wechat','xiaohongshu','zhihu','toutiao')),
```

Rust 侧那三个映射（serde derive / `as_str()` / `from_value()`）被测试钉在一起、
也对上一份写死的字面量，**但与 SQL 的 CHECK 之间没有任何连接**。
现有那条 `check_constraints_reject_invalid_enum` 只验了**非法值被拒**，
没验四个合法值都能进。

**不许改 schema、不许改迁移**：这里只读现状。

```rust
    /// `Platform::ALL` 的每个 `as_str()` 都必须能**真插进** `publish_record`。
    ///
    /// **为什么要有这条**：Rust 侧的取值与数据库的 CHECK 约束
    /// （`001_init.sql` 里 `platform IN ('wechat','xiaohongshu','zhihu','toutiao')`）
    /// 是**两份各自写下的清单**，中间没有任何连接。
    /// 上一条 `check_constraints_reject_invalid_enum` 只验了**非法值被拒**，
    /// 四个合法值能不能进去没人验——Rust 侧改了取值而迁移没跟着改，
    /// 插库要到运行时才炸。
    ///
    /// **不许改 schema、不许改迁移**：这里只读现状。
    #[test]
    fn every_platform_value_is_accepted_by_the_publish_record_check() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        // 外键父行：ip_profile → article → publish_record。
        conn.execute_batch(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设');
             INSERT INTO article (ip_id, title, content_md) VALUES (1, 't', 'c');",
        )
        .expect("准备外键父行");
        for platform in Platform::ALL {
            let value = platform.as_str();
            conn.execute(
                "INSERT INTO publish_record (article_id, platform) VALUES (1, ?1)",
                [value],
            )
            .unwrap_or_else(|reason| panic!("平台 {value} 应当被 CHECK 接受: {reason}"));
        }
        // 四条都插进去了（唯一索引是 (article_id, platform)，四个平台互不冲突）。
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM publish_record", [], |r| r.get(0))
            .expect("统计发布记录");
        // **用 `Platform::ALL.len()` 而不是手写 4**：加了第 5 个平台时，
        // 这里不用记得跟着改数字（手写的数字会**误报失败**）。
        assert_eq!(
            n,
            Platform::ALL.len() as i64,
            "每个平台各插一条才对，实际: {n}"
        );
    }
```

（`mod tests` 里还要加 `use crate::models::Platform;`。）

**再补上反向方向**（上面那条只连了「Rust → DB」一个方向）：
有人往迁移里多写一个 `'douyin'`，上面那条照样全绿，两份清单仍然是漂移的。
从 `sqlite_master` 读出**实际的**建表 SQL，把 CHECK 里允许的值解析出来，
与 `Platform::ALL` 逐项相等：

```rust
    /// 从 `publish_record` 的建表 SQL 里解析出 `platform` 的 CHECK 允许值。
    ///
    /// **只认 `platform IN ('a','b',...)` 这一种形状**：SQL 的 CHECK 表达式
    /// 有无数种写法，这里只处理迁移里实际用的那一种。
    /// 形状变了就**解析不出值**（下面直接 `expect` 炸掉），
    /// 而不是解析出一个空列表、把断言悄悄放过。
    fn platform_check_values(ddl: &str) -> Vec<&str> {
        const MARKER: &str = "platform IN (";
        let start = ddl
            .find(MARKER)
            .expect("publish_record 的建表 SQL 里应有 platform IN (...)")
            + MARKER.len();
        let rest = &ddl[start..];
        let end = rest.find(')').expect("platform IN (...) 没有闭合的右括号");
        rest[..end]
            .split(',')
            .map(|s| s.trim().trim_matches('\''))
            .filter(|s| !s.is_empty())
            .collect()
    }
```

```rust
    /// `publish_record` 的 CHECK 允许值与 Rust 侧的 `Platform::ALL`
    /// **必须逐项相等**。
    ///
    /// **为什么要有这条**：上一条只连了「Rust → DB」一个方向——
    /// 有人往迁移里多写一个 `'douyin'`，上一条照样全绿，
    /// 两份清单仍然是漂移的。这条从 `sqlite_master` 里读出**实际的**建表 SQL，
    /// 把 CHECK 里允许的值解析出来，与 Rust 侧逐项比对，
    /// 于是「DB 多了一个值」也会红。
    ///
    /// **迁移文件不许改**：这里只读现状。
    #[test]
    fn the_platform_check_values_match_the_rust_side() {
        let (_dir, pool) = temp_db();
        let conn = conn(&pool).expect("取连接");
        let ddl: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='publish_record'",
                [],
                |r| r.get(0),
            )
            .expect("读 publish_record 的建表 SQL");
        assert_eq!(
            platform_check_values(&ddl),
            Platform::ALL.map(|p| p.as_str()).to_vec(),
            "publish_record 的 CHECK 允许值与 Rust 侧的 Platform::ALL 不一致：\
             两份清单要同时改（改迁移 + 改 Platform 枚举 + 改这条断言）"
        );
    }
```

- [x] **Step 7：门禁 + 提交**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
pnpm exec vue-tsc --noEmit
```

**变异验证**（都要做）：

1. 把 `Platform::as_str()` 里 `Xiaohongshu` 的返回值改成 `"xhs"` →
   `the_platform_enum_serializes_to_the_publish_record_values` 必须红 → `cp` 备份还原 → 绿。
2. 把 `spec()` 里 `Zhihu` 的 `min_words` 改成和 `Toutiao` 一样 →
   `every_platform_has_its_own_word_range` 必须红 → 还原 → 绿。
3. 模板里删掉 `{ending}` 占位符（或多写一个 `{tone}`）→
   `the_template_has_exactly_the_expected_placeholders` 必须红 → 还原 → 绿。
4. 模板里把 `{article}` 写成两处 →
   `the_article_placeholder_appears_exactly_once` 必须红 → 还原 → 绿。
5. 把 `Platform::as_str()` 里某个值改掉 →
   `the_platform_enum_serializes_to_the_publish_record_values` 与
   `every_platform_value_is_accepted_by_the_publish_record_check` 必须红 → 还原 → 绿。
6. 把 `spec()` 里**某一个平台**（比如 `Zhihu`）的 `style` 文案里加上「IP」两个字 →
   `template_constants_never_contain_ip` 必须红 → `cp` 备份还原 → 绿。
   （这条验证「规格文案也扫到了」——只扫模板的话，红不了。）
7. 把 `models.rs` 那条断言的右侧改成 `["wechat", "xiaohongshu", "zhihu"]`（少一个）→
   必须红 → 还原 → 绿。
8. 把 `REWRITE_TEMPLATE` 的 `[约束]` 段里那句「只是边界标记」删掉 →
   **本批改动没有测试直接覆盖它**（模板文案不受占位符集合那条护栏管）
   → 记进 Task 13 的「哪些改动没有自动化测试」清单。

```bash
git add src-tauri/src/domain/platform.rs src-tauri/src/domain/mod.rs \
        src-tauri/src/models.rs src/types/models.ts src-tauri/src/infra/db.rs
git commit -m "feat(platform): 四个平台的枚举与改写规格"
```

（复审提出的改进**另起一个 commit**，不要 amend 上面的：
统一模板标记、补「必须单遍替换」的说明与三条模板护栏、
枚举测试改遍历 `Platform::ALL`、前端去掉重复的 `Platform` 定义、
把 Rust 侧取值与数据库 CHECK 连起来。）

（第二轮复审的改进**再另起一个 commit**：
「不许出现 IP」那条护栏扩到**四个平台的规格文案**、
订正「必须单遍替换」那段注释的例子里顺序、
枚举那条断言改成切片对比并补上断言消息、
`PublishRecord.platform` 补一行「刻意用 String」的注释、
数据库那条改成自洽计数并补上**反向**比对（从 `sqlite_master` 读 CHECK 的值）。）

---

## Task 6：领域层改写——提示词组装、输出解析、版本存取

**Files:**
- Create: `src-tauri/src/domain/rewrite.rs`
- Modify: `src-tauri/src/domain/mod.rs`（加 `pub mod rewrite;`）
- Modify: `src-tauri/src/domain/prompt.rs`（`render` 提成 `pub(crate)`，供改写复用）
- Modify: `src-tauri/src/domain/article.rs`（`save_variant` / `clear_variants` / `get_variants`）
- Test: `src-tauri/src/domain/rewrite.rs`（`mod tests`）、`src-tauri/src/domain/article.rs`（`mod tests`）

**背景**：
- **提示词组装**：四段（系统 / 约束 / 原文 / 输出），按平台规格填空。
- **输出解析**：模型回的是「标题 + 空行 + 正文」，要拆成 `PlatformVariant`。
- **版本存取**：版本存在 `article.variants` 这一列（`TEXT`，存 JSON）。
  **版本这一列不新增**——`001_init.sql` 里已经有这一列了。
  （S4 的迁移 003 是给 `ip_profile` 加的两列，与版本存储无关。）

**分层的落点**：`domain/rewrite.rs` 只放**纯逻辑**（不碰数据库、不碰网络）；
SQL 在 `domain/article.rs`（`variants` 是 `article` 表的一列，SQL 只许出现在实体文件里）。

- [x] **Step 1：写 `src-tauri/src/domain/rewrite.rs`**

创建 `src-tauri/src/domain/rewrite.rs`：

```rust
//! 平台改写：提示词组装、模型输出解析、版本的 JSON 编解码。
//!
//! **这里只放纯逻辑**（不碰数据库、不碰网络）：
//! SQL 在 `domain/article.rs`（`variants` 是 `article` 表的一列）。
//!
//! **为什么提示词不放在 `domain/prompt.rs`**：那个文件是「整篇生成」的提示词，
//! 改写是另一回事（没有历史、没有素材，只有原文与平台规格），
//! 混在一起会让两个文件都变难读。

// **协议是共用的**：`domain/prompt.rs`（整篇生成）与
// `domain/platform.rs`（平台改写）两个模板说的是同一套协议——
// 「第一行是标题、其余是正文」。这里借的是 `generate` 的那套拆分函数，
// **改一处协议要同时改两处**（否则一边改了一边没改，解析就会对不上）。
use crate::domain::generate::split_title_content;
use crate::domain::platform;
use crate::domain::prompt;
use crate::domain::qc::count_words;
use crate::infra::llm::LlmRequest;
use crate::models::{IpProfile, Platform, PlatformVariant};

/// **平台改写**用的系统段。
///
/// **只是一句「怎么写」的交代**：人设、领域、平台规格全在用户段的模板里。
/// 系统段**不重复人设**——重复一遍等于白烧 token，
/// 与 `domain/generate.rs` 的 `GENERATE_SYSTEM` 同一口径。
///
/// **输出形状写在这里**：模型读到的第一段话就是它，
/// 而「第一行是标题、其余是正文」这条协议正是 `split_title_content` 依赖的。
///
/// **与 `domain/generate.rs` 的 `REWRITE_SYSTEM`（局部重写）刻意不同名**：
/// 那个是「局部重写」的系统段（只输出一段正文、不带标题、要用 `<<< >>>` 包起来），
/// 这个是「平台改写」的系统段（只输出标题与正文）。
/// **两个调用点都是模块限定的，编译器兜不住**（同名不同义要到真用上才报），
/// 而贴错的**后果不是编译错误，是给模型发错系统段**——
/// 局部改写那段要求「不要标题、用分隔符包起来」，发给平台改写，
/// 模型会把标题包进分隔符，后面的拆分随即把标题当正文，产出直接坏掉。
/// 所以这里的名字带上「平台」二字，与局部重写那个**刻意分开**。
pub const PLATFORM_REWRITE_SYSTEM: &str =
    "你是一名中文内容改写作者。严格按用户给出的改写要求改写，只输出标题与正文（第一行是标题，其余是正文），不要解释。";

/// 组装平台改写的提示词。
///
/// **纯函数**：同样的入参永远得到同样的提示词。
///
/// **必须单遍替换**：`prompt::render` 只在**原始模板**上找占位符，
/// 插入的值原样带出去。链式 `.replace()` 是「替换完的整段文本再被下一轮扫描」，
/// 于是**用户填的内容里若恰好含有占位符，就会被二次替换**——
/// 例：人设描述（`persona`）里写「{domain}」，链式渲染的结果是「后端架构」，
/// 用户写的字被静默改掉了。
///
/// **如果**改成链式 `.replace()`，**替换顺序就是契约的一部分**——
/// 链式替换只会吃掉「先插入、后被替换」的值，换个顺序结论就变了。
/// （本模板的顺序是 persona → domain → … → title → article：
/// 标题里的字面量 `{domain}` 恰好**不会**被吃掉——domain 那一步早就过去了。）
///
/// **但现在不是链式**：`prompt::render` 是**单遍**的——按占位符名在**原始模板**上查找，
/// 插入的值原样带出去、**不再参与替换**。
/// 所以**顺序无关**：`pairs` 的先后**不影响**结果，
/// 上面那个顺序**不是**本函数的契约，**别把它当契约读**。
pub fn build_prompt(
    profile: &IpProfile,
    title: &str,
    body: &str,
    platform: Platform,
) -> String {
    let spec = platform::spec(platform);
    // `render` 的键是**不带花括号**的占位符名（它自己按 `{`/`}` 切）。
    prompt::render(
        platform::REWRITE_TEMPLATE,
        &[
            ("persona", profile.persona.trim()),
            ("domain", profile.domain.trim()),
            ("min_words", &spec.min_words.to_string()),
            ("max_words", &spec.max_words.to_string()),
            ("style", spec.style),
            ("structure", spec.structure),
            ("opening", spec.opening),
            ("ending", spec.ending),
            ("title", title.trim()),
            // **正文也 trim**：其余几个占位符的值都去了首尾空白，
            // 只有正文留着——同一份提示词里两种口径，模型会当成两回事。
            ("article", body.trim()),
        ],
    )
}

/// 组装模型请求。
///
/// **改写不重跑质检**（见计划「一、本切片已定的决策」）：
/// 平台版本是导出物，不落 `article` 表，不参与保存校验。
/// 字数按**各平台自己的区间**要求，不走全局字数区间。
pub fn build_request(
    profile: &IpProfile,
    title: &str,
    body: &str,
    platform: Platform,
    model: &str,
    temperature: f64,
    max_tokens: i64,
) -> LlmRequest {
    LlmRequest {
        // **系统段是常量，不复述人设**：用户段模板的第一行已经写着
        // 「你是{persona}，{domain}方向的内容作者」（见 `platform::REWRITE_TEMPLATE`），
        // 系统段再说一遍就是同一条请求里同一句话出现两次——白烧 token。
        system: PLATFORM_REWRITE_SYSTEM.to_string(),
        user: build_prompt(profile, title, body, platform),
        model: model.to_string(),
        temperature,
        max_tokens,
    }
}

/// 剥掉行首的模板标签（**只剥标签，不吃整行**）。
///
/// **为什么**：平台改写的模板里，原文块带着「标题：」「正文：」两行标签
/// （见 `platform::REWRITE_TEMPLATE`）。模型照着输入的形状输出时，
/// 会把这两个标签也写进结果——不剥的话，导出的 `.md` 里就多两行废话。
///
/// **全角与半角都认**：模型用哪个全看心情。
///
/// **只剥标签、保留整行**：「正文：」独占一行时剥完剩一个空行（不是把整行删掉），
/// 空行由调用方 trim 掉。
///
/// **已知形态：标签独占一行（只对标题有后果）**——模型若输出
/// 「标题：\n真标题」，`split_title_content` 取到的 title 就是「标题：」，
/// 剥完是空串，于是报「平台改写没有产出标题」。
/// **这个形态不处理**：模板已经告诉模型「先输出标题，空一行，再输出正文」，
/// 出现得很少；真要处理，就得让「标签行」与「标题行」分行后重新拼回去，
/// 那会动到「标题 + 空行 + 正文」这条**与 `domain/prompt.rs` 共用的协议**。
/// 正文那侧没有这个问题：正文的标签独占一行时，
/// 剥完剩下的空行会被 trim 掉，标签那行与正文行本来就该分开。
///
/// **有意取舍：用户自己的标题若以「标题：」开头，那一层也会被剥掉**
/// （例：标题就叫「标题：三个技巧」，而模型照着输入的形状把它原样吐了出来，
/// 剥完就只剩「三个技巧」）。
/// 这是**故意**的：留着这一层，导出的 `.md` 里就多一行废话；
/// 而平台改写产出的是**新标题**，模型的输出几乎不会正好以「标题：」开头。
/// 看到标题被削掉一层时，先想到这是这条取舍，不是 bug。
fn strip_label(text: &str, label: &str) -> String {
    let Some((first, rest)) = text.split_once('\n') else {
        return strip_label_from_line(text, label);
    };
    format!("{}\n{}", strip_label_from_line(first, label), rest)
}

/// 剥掉**一行**行首的标签。
fn strip_label_from_line(line: &str, label: &str) -> String {
    let trimmed = line.trim_start();
    for sep in ["：", ":"] {
        let prefix = format!("{label}{sep}");
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            return rest.trim_start().to_string();
        }
    }
    line.to_string()
}

/// 解析模型输出：标题 + 正文。
///
/// **`created_at` 由调用方传进来**：这个函数保持纯函数，
/// 同样的入参永远得到同样的结果（时间戳一变就不纯了）。
///
/// **模板标签要剥掉**：见 [`strip_label`]——模型照着原文块的形状输出时，
/// 会把「标题：」「正文：」一并写出来。
pub fn parse_variant(
    raw: &str,
    platform: Platform,
    created_at: &str,
) -> Result<PlatformVariant, String> {
    let (raw_title, raw_content) = split_title_content(raw);
    let title = strip_label(&raw_title, "标题").trim().to_string();
    let content = strip_label(&raw_content, "正文").trim().to_string();
    if title.is_empty() {
        return Err("平台改写没有产出标题".to_string());
    }
    if content.is_empty() {
        return Err("平台改写没有产出正文".to_string());
    }
    Ok(PlatformVariant {
        platform,
        word_count: count_words(&content),
        title,
        content_md: content,
        created_at: created_at.to_string(),
    })
}

/// 版本列表编码成 JSON（存进 `article.variants` 那一列）。
///
/// **两种含义必须分开**：
/// - **空列表** → `Ok(None)`：那一列本来就允许是 NULL，
///   存 `None` 与「没有版本」是同一件事，读回来就不用特判空串；
/// - **序列化失败** → `Err(中文文案)`：**绝不退化成空串**。
///   空串会被 [`decode_variants`] 当成「没有版本」，
///   于是「保存失败」变成「已存的全部版本被无声抹掉」——谁也看不出发生过什么。
///
/// **今天 `PlatformVariant` 只有 `String`/`i64`/枚举，`to_string` 其实不会失败**——
/// 但这条陷阱会在将来给版本加新字段（自定义序列化、地图键……）的那天
/// 变成真的数据丢失，所以现在就要钉住：**失败必须是 `Err`，不许是空串**。
pub fn encode_variants(variants: &[PlatformVariant]) -> Result<Option<String>, String> {
    if variants.is_empty() {
        return Ok(None);
    }
    encode_json(variants, "序列化平台版本").map(Some)
}

/// 把一个值序列化成 JSON（**失败必须是错误，不许退化成空串**）。
///
/// **`what` 是「被序列化的东西」的名字**（例如「序列化平台版本」），
/// 失败文案由它拼出来——**文案不许写死在这个泛型函数里**：
/// 函数是泛型的，将来被别的东西复用时，写死的文案就会说错
/// （日志与用户看到的都会指向一个不相干的东西）。
///
/// **为什么单独抽出来**：版本里今天只有 `String`/`i64`/枚举，
/// `to_string` 根本不会失败——契约写在 [`encode_variants`] 上却没有测试守得住。
/// 抽成泛型函数之后，就能用一个**必然失败**的值（JSON 的键必须是字符串，
/// 元组键编不出来）直接试那条失败路径。
///
/// **失败时只给中文文案**：英文原文只进 [`tracing`] 日志。
fn encode_json<T: serde::Serialize + ?Sized>(value: &T, what: &str) -> Result<String, String> {
    match serde_json::to_string(value) {
        Ok(s) => Ok(s),
        Err(err) => {
            // **英文原文只进日志**，不进用户可见文案。
            //
            // **用 `error!` 而不是 `debug!`**：序列化失败意味着
            // 「这一列版本**存不进去**」——**丢数据级**的问题，
            // 不是「某个值有点怪」。仓库对同一类事件的先例是
            // `domain/generate.rs` 的「序列化质检报告失败」（`error!`）。
            tracing::error!(error = %err, "{what}失败");
            Err(format!("{what}失败"))
        }
    }
}

/// 解码 `article.variants` 那一列。
///
/// **坏 JSON 不炸**：解析不出来就当没有版本——那一列是人能改的字符串容器，
/// 坏掉的时候界面该显示「没有版本」，而不是整个文章都打不开。
///
/// **但必须留一条日志**：数据坏了没人知道，用户只会看到「没有版本」，
/// 永远查不到那列 JSON 已经烂了。
///
/// **写路径不许用这个**：见 [`decode_variants_strict`]——
/// 那一列是整列覆盖的，写的时候把坏 JSON 当成「空列表」，
/// 别的平台的版本就被无声抹掉了。
pub fn decode_variants(raw: Option<&str>) -> Vec<PlatformVariant> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<PlatformVariant>>(s) {
        Ok(vs) => vs,
        Err(err) => {
            tracing::warn!(error = %err, "平台版本那一列的 JSON 坏了，按没有版本处理");
            Vec::new()
        }
    }
}

/// **严格**解码 `article.variants` 那一列（**写路径用**）。
///
/// **与 [`decode_variants`] 只差一处**：坏 JSON 是**错误**，不是「没有版本」。
///
/// **为什么写路径不容忍**：那一列是**整列覆盖**的——
/// 写路径要读出旧列表、往里加一版、再把整列写回去。
/// 若把坏 JSON 当成「空列表」，这一写就把**别的平台的版本无声抹掉**，
/// 而且**没有任何报错**（界面上那些版本卡片直接消失，用户还以为没生成过）。
/// 读路径容忍是对的（坏数据不该让整篇文章打不开），
/// **写路径必须知道旧列表是不是真的**。
///
/// **`None`（列是 NULL）与空串都算「没有版本」**：那不是「坏数据」，
/// 只是「还没存过版本」——新文章就是这样，写进去不会丢任何东西。
///
/// **失败时只给中文文案**：英文的 serde 原文只进 [`tracing`] 日志。
/// 文案里带**修复办法**（重新保存草稿会清空旧版本），
/// 让用户自己能解开这个局面，而不是只看到一句「数据坏了」。
pub fn decode_variants_strict(raw: Option<&str>) -> Result<Vec<PlatformVariant>, String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Vec::new());
    };
    match serde_json::from_str::<Vec<PlatformVariant>>(s) {
        Ok(vs) => Ok(vs),
        Err(err) => {
            // **英文原文只进日志**，不进用户可见文案。
            tracing::error!(error = %err, "平台版本那一列的 JSON 坏了");
            Err("已有的平台版本数据损坏，请先重新保存草稿以清空旧版本".to_string())
        }
    }
}

/// 把一个平台版本并进列表（**同平台覆盖旧版**，别的平台留着）。
///
/// **覆盖之后新版本排在最后**：旧的那一版被摘掉了，剩下的是别的平台，
/// 新版本追加在末尾。
///
/// **与 `domain/material.rs` 里的 `upsert` 不是一回事**：
/// 那个是「写库（有则更新）」，这个只改**内存里的列表**——
/// 落库是调用方（`domain/article.rs` 的 `save_variant`）的事。
pub fn upsert(variants: &mut Vec<PlatformVariant>, variant: PlatformVariant) {
    variants.retain(|v| v.platform != variant.platform);
    variants.push(variant);
}

/// 导出的 Markdown 正文。
///
/// **带标题**：导出物要能直接发布，发布平台上都得先有标题再贴正文。
pub fn to_markdown(variant: &PlatformVariant) -> String {
    format!("{}\n\n{}", variant.title.trim(), variant.content_md.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> IpProfile {
        IpProfile {
            id: 1,
            name: "老王".into(),
            domain: "职场".into(),
            persona: "十年HR，说人话".into(),
            ..Default::default()
        }
    }

    fn variant(platform: Platform, title: &str) -> PlatformVariant {
        PlatformVariant {
            platform,
            title: title.into(),
            content_md: "正文".into(),
            word_count: 2,
            created_at: "2026-12-14 10:00:00".into(),
        }
    }

    #[test]
    fn the_prompt_carries_the_platform_spec() {
        let p = build_prompt(&profile(), "原题", "原正文", Platform::Xiaohongshu);
        // **断言整句**：只断言「300-800」的话，把上下限对调成「800-300」照样绿。
        assert!(p.contains("字数 300-800 字"), "小红书的字数区间要进提示词: {p}");
        assert!(p.contains("原正文"), "原文要进提示词");
        assert!(p.contains("轻松口语"), "风格要求要进提示词");
    }

    #[test]
    fn the_prompt_does_not_leak_the_other_platforms_ranges() {
        let p = build_prompt(&profile(), "原题", "原正文", Platform::Xiaohongshu);
        assert!(!p.contains("1200-2000"), "公众号的字数区间不该串进小红书: {p}");
    }

    /// 组装出来的改写提示词里也不能有「IP」——前提是用户自己的字段里没有。
    ///
    /// **为什么要扫组装后的整条**：模板常量干净不代表拼出来的提示词干净。
    /// 平台规格（风格、结构、开头、结尾）也是我们自己写死的文案，
    /// 它们会被拼进同一份提示词——漏扫就是漏扫。
    ///
    /// **四个平台都要过**：四个平台的规格文案各不相同，
    /// 只测一个平台的话，另外三个平台里的「IP」照样漏过去。
    ///
    /// **系统段也要扫**：它是一条**独立的常量**，不在组装后的用户段里——
    /// 只扫用户段等于给了一个「已覆盖」的假象。
    #[test]
    fn the_assembled_prompt_has_no_ip_when_the_profile_has_none() {
        assert!(
            !PLATFORM_REWRITE_SYSTEM.to_uppercase().contains("IP"),
            "改写的系统段里出现了「IP」，实测会把模型带偏到网络协议: {PLATFORM_REWRITE_SYSTEM}"
        );
        for p in Platform::ALL {
            let prompt = build_prompt(&profile(), "原题", "原正文", p);
            assert!(
                !prompt.to_uppercase().contains("IP"),
                "改写提示词里出现了「IP」，实测会把模型带偏到网络协议: {prompt}"
            );
        }
    }

    /// 用户内容里恰好写着占位符时，**不能被二次替换**。
    ///
    /// 链式 `.replace()` 会把用户写的字静默改掉：
    /// 人设描述写「{domain}」，链式渲染的结果是「职场」——
    /// 用户写的字被当成了模板变量，他自己都不知道。
    ///
    /// **例子必须挑「先插入、后被替换」的那一个**：
    /// 替换顺序是 persona → domain → … → title → article，
    /// 所以「标题里写 `{domain}`」恰好**不会**被吃掉（domain 那一步早就过去了），
    /// 「正文里写 `{persona}`」也不会（正文是最后插进去的，后面没有替换了）。
    /// 拿它们当例子，链式实现照样全绿——这条护栏就白写了。
    ///
    /// 真正会被吃掉的是：**人设描述里的 `{domain}`**（persona 先、domain 后）
    /// 与**标题里的 `{article}`**（title 先、article 后）。
    #[test]
    fn user_content_containing_placeholders_is_not_resubstituted() {
        let mut prof = profile();
        // 人设描述里写着 `{domain}`：persona 先插入、domain 后替换——
        // 链式渲染会把它吃掉。
        prof.persona = "我的领域其实是 {domain}".into();
        let p = build_prompt(
            &prof,
            "标题里写了 {article}",
            "正文里写了 {persona}",
            Platform::Wechat,
        );
        assert!(
            p.contains("我的领域其实是 {domain}"),
            "用户人设描述里的占位符字面量要原样保留: {p}"
        );
        assert!(
            p.contains("标题里写了 {article}"),
            "用户标题里的占位符字面量要原样保留: {p}"
        );
        assert!(
            p.contains("正文里写了 {persona}"),
            "用户正文里的占位符字面量要原样保留: {p}"
        );
    }

    /// **系统段不许复述人设。**
    ///
    /// 用户段模板的第一行已经写着「你是{persona}，{domain}方向的内容作者」
    /// （见 `platform::REWRITE_TEMPLATE`）——系统段再说一遍，
    /// 同一条请求里同一句话出现两次，白烧 token。
    /// 与 `domain/generate.rs` 的 `GENERATE_SYSTEM` 同一口径。
    #[test]
    fn the_system_segment_does_not_repeat_the_persona() {
        let req = build_request(
            &profile(),
            "原题",
            "原正文",
            Platform::Wechat,
            "qwen3:14b",
            0.7,
            2000,
        );
        assert!(
            !req.system.contains("十年HR"),
            "系统段不该复述人设: {}",
            req.system
        );
        assert!(
            !req.system.contains("职场"),
            "系统段不该复述领域: {}",
            req.system
        );
        // 人设**要**进用户段——那是它该待的地方。
        assert!(req.user.contains("十年HR"), "人设要进用户段: {}", req.user);
    }

    /// **平台改写的请求必须带「平台改写」那一段系统段。**
    ///
    /// **为什么这条要单独钉住**：仓库里有**两段**改写的系统段——
    /// `domain/generate.rs` 的 `REWRITE_SYSTEM`（**局部重写**：只输出一段正文、
    /// 用 `<<< >>>` 包起来）与这里的 `PLATFORM_REWRITE_SYSTEM`
    /// （**平台改写**：只输出标题与正文）。它们**曾经同名**，
    /// 而两个调用点都是模块限定的，**编译器兜不住**（同名要到真用上才报）。
    ///
    /// 贴错的后果**不是编译错误，是给模型发错系统段**：
    /// 局部重写那段要求「不要标题、用分隔符包起来」，
    /// 发给平台改写，模型会把标题包进分隔符，
    /// 后面的拆分随即把标题当正文——**产出直接坏掉，且界面看不出出了什么事**。
    ///
    /// 三条断言各钉一件事：
    /// - **用哪一段**（`build_request` 的接线对不对）；
    /// - **不是哪一段**（不许是局部重写那一段）；
    /// - **内容对不对**（没有分隔符协议，且明确要求标题与正文）。
    #[test]
    fn the_platform_request_carries_the_platform_system_segment() {
        let req = build_request(
            &profile(),
            "原题",
            "原正文",
            Platform::Wechat,
            "qwen3:14b",
            0.7,
            2000,
        );
        assert_eq!(
            req.system, PLATFORM_REWRITE_SYSTEM,
            "平台改写请求的系统段必须是平台改写那一段"
        );
        assert_ne!(
            req.system, crate::domain::generate::REWRITE_SYSTEM,
            "不许把局部重写的系统段发给平台改写（那一段要标题包在分隔符里，产出会坏）"
        );
        assert!(
            !req.system.contains("<<<") && !req.system.contains(">>>"),
            "平台改写的系统段不该带局部重写的分隔符协议: {}",
            req.system
        );
        assert!(
            req.system.contains("标题") && req.system.contains("正文"),
            "平台改写的系统段要明确要求输出标题与正文: {}",
            req.system
        );
    }

    /// **模型参数要原样传下去。**
    ///
    /// 把 `model` 写死、把 `temperature` 固定成 `0.0`，界面上的设置就成了摆设，
    /// 而没有一条测试会红。
    #[test]
    fn the_request_carries_the_model_settings() {
        let req = build_request(
            &profile(),
            "原题",
            "原正文",
            Platform::Xiaohongshu,
            "qwen3:14b",
            0.35,
            4096,
        );
        assert_eq!(req.model, "qwen3:14b", "模型名要原样传下去");
        assert_eq!(req.temperature, 0.35, "温度要原样传下去");
        assert_eq!(req.max_tokens, 4096, "token 上限要原样传下去");
        // 平台规格要进**用户段**（系统段只交代「怎么写」）。
        assert!(
            req.user.contains("字数 300-800 字"),
            "平台规格要进用户段: {}",
            req.user
        );
    }

    #[test]
    fn a_variant_is_parsed_out_of_the_model_output() {
        let v = parse_variant("新标题\n\n第一段\n\n第二段", Platform::Wechat, "2026-12-14 10:00:00")
            .expect("应解析成功");
        assert_eq!(v.title, "新标题");
        assert_eq!(v.content_md, "第一段\n\n第二段");
        // **字数也要断言**：其余四个字段都断了，
        // 把 `word_count` 改成 0 或 `content.len()` 测试照样绿。
        // 口径见 `qc::count_words`（中文标点算 1 个字、ASCII 标点不算、
        // 连续的英文/数字串算 1 个字）：「第一段\n\n第二段」是 **6** 个字。
        assert_eq!(v.word_count, 6, "字数要按 count_words 的口径算");
        assert_eq!(v.platform, Platform::Wechat);
        assert_eq!(v.created_at, "2026-12-14 10:00:00");
    }

    #[test]
    fn a_missing_title_is_an_error() {
        let err = parse_variant("\n\n只有正文", Platform::Wechat, "t").unwrap_err();
        assert!(err.contains("标题"), "错误文案要指明缺了什么: {err}");
    }

    /// **「没有正文」也是一条错误分支**。
    ///
    /// 只测了缺标题那条：模型只吐一个标题就收工时，
    /// 存下去的是一个空正文的版本——导出时是个空文件。
    #[test]
    fn a_missing_body_is_an_error() {
        let err = parse_variant("只有标题", Platform::Wechat, "t").unwrap_err();
        assert!(err.contains("正文"), "错误文案要指明缺了什么: {err}");
    }

    /// **模型照抄模板标签时要把标签剥掉。**
    ///
    /// 平台改写的模板里，原文块带着「标题：」「正文：」两行标签。
    /// 模型照着输入的形状输出，就会把这两个标签也写出来——
    /// 不剥的话，导出的 `.md` 里就多两行废话。
    ///
    /// **全角与半角都认**：模型用哪个全看心情。
    #[test]
    fn the_template_labels_are_stripped_from_the_model_output() {
        let v = parse_variant(
            "标题：真的标题\n\n正文：第一段\n第二段",
            Platform::Wechat,
            "t",
        )
        .expect("应解析成功");
        assert_eq!(v.title, "真的标题", "标题前的模板标签要剥掉");
        assert_eq!(v.content_md, "第一段\n第二段", "正文前的模板标签要剥掉");
    }

    #[test]
    fn variants_survive_a_json_round_trip() {
        let vs = vec![variant(Platform::Wechat, "甲"), variant(Platform::Zhihu, "乙")];
        let raw = encode_variants(&vs)
            .expect("应能编码")
            .expect("非空列表应编出 JSON");
        let back = decode_variants(Some(&raw));
        assert_eq!(back, vs);
    }

    #[test]
    fn an_empty_list_encodes_to_none() {
        assert_eq!(encode_variants(&[]).expect("空列表不该是失败"), None);
        assert!(decode_variants(None).is_empty());
        assert!(decode_variants(Some("")).is_empty());
    }

    #[test]
    fn broken_json_reads_as_no_versions() {
        assert!(decode_variants(Some("{不是 json")).is_empty());
    }

    /// **严格解码：坏 JSON 是错误，不是「没有版本」。**
    ///
    /// **读路径容忍、写路径不容忍**：那一列是**整列覆盖**的——
    /// 写的时候把坏 JSON 当成「空列表」，别的平台的版本就被无声抹掉。
    /// 这条测试钉住严格解码的那一侧。
    ///
    /// **NULL 与空串不算坏数据**：那只是「还没存过版本」，
    /// 新文章就是这样——写进去不会丢任何东西。
    #[test]
    fn the_strict_decoder_rejects_a_broken_json() {
        let err = decode_variants_strict(Some("{不是 json")).expect_err("坏 JSON 要报错");
        assert!(err.contains("数据损坏"), "错误文案要说清是数据坏了: {err}");
        // **提示要给用户指路**：重新保存草稿会清空旧版本。
        assert!(
            err.contains("重新保存草稿"),
            "错误文案要告诉用户怎么自己解开这个局面: {err}"
        );
        // **英文原文不许外泄**：serde 的原文只进日志。
        assert!(
            !err.contains("key must be") && !err.contains("expected"),
            "错误文案不该带英文原文: {err}"
        );

        // **NULL / 空串 / 全是空白**：都算「没有版本」，不是错误。
        assert!(decode_variants_strict(None).expect("NULL 不算坏数据").is_empty());
        assert!(decode_variants_strict(Some("")).expect("空串不算坏数据").is_empty());
        assert!(
            decode_variants_strict(Some("   "))
                .expect("空白不算坏数据")
                .is_empty()
        );

        // **合法的 JSON 照旧解出来**：严格不等于「什么都不许解」。
        let vs = vec![variant(Platform::Wechat, "甲")];
        let raw = serde_json::to_string(&vs).expect("序列化");
        assert_eq!(
            decode_variants_strict(Some(&raw)).expect("合法 JSON 要解得出"),
            vs
        );
    }

    /// **序列化失败必须是错误，不许退化成空串。**
    ///
    /// 空串会被 [`decode_variants`] 当成「没有版本」——
    /// 「保存失败」于是变成「已存的全部版本被无声抹掉」，谁也看不出发生过什么。
    ///
    /// **今天 `PlatformVariant` 序列化不会失败**（只有 `String`/`i64`/枚举），
    /// 所以拿一个**必然失败**的值去试那条路径：
    /// **JSON 的键必须是字符串**，元组键必然编不出来。
    /// （顺带一提：`f64::NAN` 编出来是 `null`——**不报错**，
    ///  所以拿 NaN 当例子是错的。）
    /// **将来给版本加 `f64` 字段时，这条测试就是那天的哨兵。**
    ///
    /// **标签用测试自己的**：泛型函数里的文案不许写死，
    /// 这条断言正是钉住「文案跟着调用方给的标签走」——
    /// 把 `encode_json` 里的文案改回写死的那一句，这里立刻红。
    #[test]
    fn a_serialization_failure_is_an_error_not_an_empty_string() {
        let mut map = std::collections::HashMap::new();
        map.insert((1_i32, 2_i32), "值".to_string());
        let err = encode_json(&map, "序列化测试值").expect_err("元组做键，JSON 编不出来");
        assert_eq!(
            err, "序列化测试值失败",
            "错误文案要跟着调用方给的标签走（泛型函数不许把文案写死）"
        );
        assert!(err.contains("序列化"), "错误文案要说清是序列化失败: {err}");
        // **英文原文不许外泄**：serde 的原文只进日志。
        assert!(
            !err.contains("key must be"),
            "错误文案不该带英文原文: {err}"
        );
    }

    /// **只换掉同平台的那一版**，别的平台原样留着。
    ///
    /// **下标顺序跟着实现走**：`upsert` 是「摘掉旧的那一版、新的追加到末尾」，
    /// 所以微信那一版落在末尾（知乎那一版留在前面）。
    #[test]
    fn upsert_replaces_only_the_same_platform() {
        let mut vs = vec![variant(Platform::Wechat, "旧"), variant(Platform::Zhihu, "乙")];
        upsert(&mut vs, variant(Platform::Wechat, "新"));
        assert_eq!(vs.len(), 2);
        assert_eq!(vs[0].title, "乙");
        assert_eq!(vs[1].title, "新");
    }

    #[test]
    fn the_markdown_starts_with_the_title() {
        let md = to_markdown(&variant(Platform::Wechat, "标题"));
        assert!(md.starts_with("标题\n\n"), "导出的文件要先有标题: {md}");
    }
}
```

**注意**：`IpProfile` 是否实现了 `Default`——**先读 `models.rs` 确认**。
若没有 `Default`，测试里改成**逐字段构造**（照抄 `qc.rs` 里 `profile()` 那个 helper 的写法）。

**订正（实现时发现）**：本节原来给的 `upsert` 实现与它自己那条测试**对不上**——
实现是「摘掉同平台那一版、新的追加到末尾」，而测试断言的是 `vs[0]` 是新版本。
**按实现为准**：测试里两个下标断言对调（`vs[0]` 是「乙」、`vs[1]` 是「新」），
断言的条数与语义一条没少（仍是两版、新标题在、旧标题不在）。
**为什么按实现为准**：变异验证第 1 条（删掉 `variants.retain(...)`）正是冲着这行实现去的，
改实现会让那条变异验证失去意义；改断言只是把下标对上，测试照样能杀掉同一个变异。

**订正（第二轮返工）**：平台改写的系统段**改名** `PLATFORM_REWRITE_SYSTEM`
（原来叫 `REWRITE_SYSTEM`）。
`domain/generate.rs` 里有一个**同名不同义**的 `REWRITE_SYSTEM`
（**局部重写**：只输出一段正文、用 `<<< >>>` 包起来）——
两个调用点都是模块限定的，**编译器兜不住**，
而贴错的**后果不是编译错误，是给模型发错系统段**：
局部改写那段要求「不要标题、用分隔符包起来」，发给平台改写，
模型会把标题包进分隔符，后面的拆分随即把标题当正文，**产出直接坏掉**。
**`domain/generate.rs` 那一侧不许动**：它是 s3 计划书的 `Create:` 文件，
改它会让已完成的 s3 切片的计划书同步检查失败（s3 不属于本切片）。

**顺带把 `domain/prompt.rs` 的 `render` 提成 `pub(crate)`**（只改可见性，不改实现）：

```rust
pub(crate) fn render(tpl: &str, pairs: &[(&str, &str)]) -> String {
```

（它是**单遍**替换的，注释里已经写明了为什么不能链式 `.replace()`。
`prompt.rs` 是叶子模块（只依赖 `models`），`rewrite.rs` 依赖它**不构成环**。
不要把 `render` 复制一份到 `rewrite.rs`——两份实现迟早会漂移。）

- [x] **Step 2：`domain/mod.rs` 加模块**

```rust
pub mod rewrite;
```

- [x] **Step 3：`domain/article.rs` 加三个存取函数**

`src-tauri/src/domain/article.rs` 里加（**SQL 只许出现在这个文件里**）：

```rust
/// 取 `variants` 那一列的原始值。
///
/// **`Ok(None)` 有两种含义**：文章不存在（查不到行）与
/// 那一列是 NULL（文章在，但没存过版本）。
/// 两者在**「取旧列表」**这件事上可以合并，在**「读版本」**这件事上不能——
/// 所以这里把「文章不存在」原样交回给调用方去判。
fn raw_variants(
    conn: &rusqlite::Connection,
    article_id: i64,
) -> Result<Option<String>, rusqlite::Error> {
    conn.query_row(
        "SELECT variants FROM article WHERE id = ?1",
        params![article_id],
        |row| row.get(0),
    )
}

/// 读某篇文章已缓存的平台版本（**私有**：**读路径专用**。
/// `get_variants` 用它；`save_variant` 走的是 [`read_variants_for_update`]——
/// 两条路径对「文章不存在」的答案不同，理由见那里）。
///
/// **读不出来就是「没有版本」**：那一列坏掉了（坏 JSON、空串、NULL）
/// 都不该让整篇文章打不开——界面该显示「没有版本」。
///
/// **文章不存在是错误**：读一篇不存在的文章的版本是个坏请求，
/// 调用方该知道「这篇文章没了」，而不是拿到一个空列表
/// （「没有版本」与「文章没了」在界面上是两回事）。
fn read_variants(
    conn: &rusqlite::Connection,
    article_id: i64,
) -> Result<Vec<PlatformVariant>, String> {
    let raw = raw_variants(conn, article_id)
        .map_err(|e| format!("读取平台版本失败: {}", brief_db_error(&e)))?;
    Ok(crate::domain::rewrite::decode_variants(raw.as_deref()))
}

/// 读「写之前」的那一份旧版本列表（**文章不存在时按空列表处理**，
/// **坏 JSON 时报错**）。
///
/// **为什么要与 `read_variants` 分开**：两条路径对「文章不存在」的答案不同。
/// - `get_variants`（只读）：文章不存在 = **错误**
///   （「读取平台版本失败: 记录不存在」）——理由见 [`read_variants`]。
/// - `save_variant`（写）：文章不存在 = **旧列表为空**，
///   真正的结论交给后面那条 UPDATE 的影响行数来说。
///   若这一步就报错，UPDATE **根本走不到**，
///   「文章不存在，可能已被删除」这句话永远说不出口——
///   用户看到的是「读取平台版本失败: 记录不存在」，
///   与 `update_draft` 的「文章不存在，可能已被删除」**不是同一口径**。
///
/// **坏 JSON 在这里必须报错，不能当成「没有版本」**：那一列是**整列覆盖**的——
/// 旧列表读错成空列表，这一写就把**别的平台的版本无声抹掉**，
/// 而且**没有任何报错**（界面上那些版本卡片直接消失）。
/// 所以这里用**严格解码**（[`crate::domain::rewrite::decode_variants_strict`]），
/// 读路径那个容忍版（[`crate::domain::rewrite::decode_variants`]）留给 `read_variants`。
///
/// **错误文案统一用「保存平台版本失败: 」前缀**：同一个函数里两种前缀，
/// 用户看不出是哪一步挂了（读路径的「读取平台版本失败」是读路径的语义，不动）。
fn read_variants_for_update(
    conn: &rusqlite::Connection,
    article_id: i64,
) -> Result<Vec<PlatformVariant>, String> {
    match raw_variants(conn, article_id) {
        Ok(raw) => crate::domain::rewrite::decode_variants_strict(raw.as_deref())
            .map_err(|msg| format!("保存平台版本失败: {msg}")),
        // **文章不存在**：按「旧列表为空」处理，结论留给 UPDATE 的影响行数。
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(Vec::new()),
        Err(e) => Err(format!("保存平台版本失败: {}", brief_db_error(&e))),
    }
}

/// 读某篇文章已缓存的平台版本。
///
/// **只读，不需要事务**：读不写、拿不到写锁。
pub fn get_variants(conn: &DbConn, article_id: i64) -> Result<Vec<PlatformVariant>, String> {
    read_variants(conn, article_id)
}

/// 把一个平台版本写进某篇文章的 `variants` 列（同平台覆盖旧版）。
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
pub fn save_variant(
    pool: &DbPool,
    article_id: i64,
    variant: &PlatformVariant,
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
    // **文章不存在时按「旧列表为空」处理**（见 `read_variants_for_update`）：
    // 这一步若直接报错，UPDATE 根本走不到，
    // 「文章不存在，可能已被删除」那句话永远说不出口。
    let mut variants = read_variants_for_update(&tx, article_id)?;
    crate::domain::rewrite::upsert(&mut variants, variant.clone());
    // **序列化失败必须是错误，不许退化成空串**：空串会被
    // `decode_variants` 当成「没有版本」——「保存失败」于是变成
    // 「已存的全部版本被无声抹掉」。
    //
    // **补上「保存平台版本」前缀**：内层文案说的是「序列化」这一步，
    // 外层说的是「保存平台版本」这一步——合成一条给用户，
    // 免得用户以为是整个保存流程挂了。
    let raw = crate::domain::rewrite::encode_variants(&variants)
        .map_err(|msg| format!("保存平台版本失败: {msg}"))?;
    let n = tx
        .execute(
            "UPDATE article SET variants = ?1, updated_at = datetime('now','localtime')
             WHERE id = ?2",
            params![raw, article_id],
        )
        .map_err(|e| format!("保存平台版本失败: {}", brief_db_error(&e)))?;
    // **影响 0 行 = 文章不存在**：报「成功」却没存进去，
    // 界面会显示一版，库里什么都没有（与 `update_draft` 同一口径）。
    //
    // **这条分支现在真的可达**：上面读旧列表时，文章不存在是按空列表处理的，
    // UPDATE 于是照常执行一次——影响 0 行，说明这篇文章真的没了。
    if n == 0 {
        return Err("文章不存在，可能已被删除".to_string());
    }
    // **出错时 `Transaction` 析构自动回滚**，不留半截状态。
    tx.commit()
        .map_err(|e| format!("保存平台版本失败: {}", brief_db_error(&e)))?;
    Ok(())
}

/// 清掉某篇文章的平台版本。
///
/// **改稿保存后必须调它**：正文变了，旧的平台版本就是过期稿，
/// 留着会让用户以为那几版还是当前这篇的。
pub fn clear_variants(conn: &DbConn, article_id: i64) -> Result<(), String> {
    conn.execute(
        "UPDATE article SET variants = NULL, updated_at = datetime('now','localtime')
         WHERE id = ?1",
        params![article_id],
    )
    .map_err(|e| format!("清空平台版本失败: {}", brief_db_error(&e)))?;
    Ok(())
}
```

**注意**：
- `conn.execute` / `conn.query_row` 的用法**照抄该文件里现成的写法**（参数用 `params!` 还是 `&[&dyn ToSql]` 以该文件为准）。
- **错误文案也照抄该文件里现成的写法**：`format!("……失败: {}", brief_db_error(&e))`。
  裸的 `e.to_string()` 会把英文的 SQLite 原文透给用户——
  `infra::db` 里有一条护栏（`domain_layer_does_not_use_raw_sqlite_error_text`）守着这条。
- **`updated_at` 必须显式写**（见全局约定第 4 条）。
- `clear_variants` 里 `?2` 的编号要与参数顺序对上——**该文件用的是 `?1` 递增编号，
  而 `clear_variants` 只有一个参数，所以那里写的是 `?1`**（`?2` 会绑定不上，直接报错）。
- 该文件顶上要加 `PlatformVariant` 的 import：
  `use crate::models::{Article, PlatformVariant};`
  （测试里还要 `Platform`——若 `Platform` 只在测试里用，就写进 `mod tests` 的 `use` 里。）

**订正（第二轮返工）**：读旧列表那一步，**文章不存在按「旧列表为空」处理**
（`read_variants_for_update`），真正的结论由 UPDATE 的影响行数给出——
「文章不存在，可能已被删除」这句话因此**真的说得出口**，与 `update_draft` 同一口径。
若这一步就报错，UPDATE **根本走不到**，用户看到的是
「读取平台版本失败: 记录不存在」，**是另一口径**。
`get_variants` 的语义**不变**：读一篇不存在的文章仍然报「记录不存在」。

**订正（第三轮返工）**：**写路径不许用容忍的解码**。
`variants` 那一列是**整列覆盖**的：读旧列表时若把坏 JSON 当成「空列表」，
这一写就把**别的平台的版本无声抹掉**，而且**没有任何报错**——
界面上那几张版本卡片直接消失，用户还以为没生成过。
所以 `read_variants_for_update` 改用**严格解码**
（`domain/rewrite.rs` 的 `decode_variants_strict`）：
空值 / 空串 = 「没有版本」，**非空但坏 JSON = 报错**。
读路径仍然用容忍的 `decode_variants`（坏数据不该让整篇文章打不开）——
**两条路径对「坏数据」的答案不一样，这是故意的**。
写路径的错误文案统一用「保存平台版本失败: 」前缀（**数据库那一侧的错误也用这个前缀**），
读路径的「读取平台版本失败: 记录不存在」**保持原样**。
坏 JSON 的用户可见文案要说清**怎么自己解开**：
「已有的平台版本数据损坏，请先重新保存草稿以清空旧版本」——
（`save_draft` 会调 `clear_variants`，重新保存草稿就是把那一列清空。）


- [x] **Step 4：`domain/article.rs` 补测试**

**该文件现有的 helper 是这四个**（照抄它们的用法，**不要另造 helper**）：

```rust
    fn temp_pool_with_path() -> (tempfile::TempDir, DbPool, std::path::PathBuf) { ... }   // 建临时库，连库文件路径一起给
    fn temp_pool() -> (tempfile::TempDir, DbPool) { ... }                                 // 只要连接池时用这个
    fn seed_ip(conn: &DbConn) -> i64 { ... }                                              // 建人设，返回 id
    fn draft(ip_id: i64, title: &str) -> Article { ... }                                  // 造一篇草稿（不落库）
```

**`temp_pool` 现在复用 `temp_pool_with_path`，不是各写一遍建库代码**：
路径是并发那条测试要的——它要**另开一条连接**当「写锁持有者」，
那条连接必须连的是**同一个库文件**（另造一个临时目录就连到另一个库上，那条测试就测不到「抢写锁」了）。
不并发的那几条用不上路径，就由 `temp_pool` 把路径丢掉。
所以这两个 helper 是**同一个建库动作的两种取法**。

**造一篇落库的文章**是 `insert(&conn, &draft(ip_id, "标题"))`——
`insert` 返回带 id 的 `Article`。**该文件里没有 `insert_test_article` 这个 helper。**
连接是 `conn(&pool)`（`crate::infra::db::conn`），**它返回 `Result`，要 `.expect("取连接")`**。

在 `domain/article.rs` 的 `mod tests` 里加：

```rust
    /// **版本存进去、读出来，必须一模一样。**
    ///
    /// 版本就存在 `article.variants` 这一列里（JSON 字符串），
    /// 中间少一次序列化往返，界面上的版本就会与模型给出的那版对不上。
    #[test]
    fn a_variant_survives_a_round_trip_through_the_database() {
        // 存进去、读出来，必须一模一样。
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");

        let v = PlatformVariant {
            platform: Platform::Wechat,
            title: "公众号版标题".into(),
            content_md: "公众号版正文".into(),
            word_count: 6,
            created_at: "2026-12-14 10:00:00".into(),
        };
        save_variant(&pool, article.id, &v).expect("应存得住");
        let back = get_variants(&c, article.id).expect("应读得出");
        assert_eq!(back, vec![v]);
    }

    /// **同平台只留最新的一版。**
    ///
    /// 旧版留着的话，界面上会有两个公众号版本，
    /// 用户分不清哪个是刚才生成的那一版。
    #[test]
    fn saving_a_new_version_replaces_the_old_one_of_the_same_platform() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");

        for title in ["旧标题", "新标题"] {
            save_variant(
                &pool,
                article.id,
                &PlatformVariant {
                    platform: Platform::Zhihu,
                    title: title.into(),
                    content_md: "正文".into(),
                    word_count: 2,
                    created_at: "2026-12-14 10:00:00".into(),
                },
            )
            .expect("应存得住");
        }
        let back = get_variants(&c, article.id).expect("应读得出");
        assert_eq!(back.len(), 1, "同平台只留最新的一版");
        assert_eq!(back[0].title, "新标题");
    }

    /// **清掉之后一篇版本都不剩。**
    ///
    /// 改稿保存后正文变了，旧的平台版本就是过期稿——
    /// 留着会让用户以为那几版还是当前这篇的。
    #[test]
    fn clearing_removes_every_version() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");

        save_variant(
            &pool,
            article.id,
            &PlatformVariant {
                platform: Platform::Wechat,
                title: "标题".into(),
                content_md: "正文".into(),
                word_count: 2,
                created_at: "2026-12-14 10:00:00".into(),
            },
        )
        .expect("应存得住");
        clear_variants(&c, article.id).expect("应清得掉");
        assert!(get_variants(&c, article.id).expect("应读得出").is_empty());
    }

    /// **写一篇不存在的文章必须报错，且报错要说清「文章不存在」。**
    ///
    /// `UPDATE` 影响 0 行时若照旧返回 `Ok(())`，
    /// 界面会显示「这一版已生成」，库里却什么都没有——
    /// 与 `update_draft` 同一口径（那边早就有这条检查）。
    ///
    /// **断言要能分辨走的是哪条分支**：只断言「含『不存在』」的话，
    /// 「读取平台版本失败: 记录不存在」也满足——那条错误的含义完全不一样
    /// （是「文章没了」，还是「那一列读不出来」），用户看到的文案也就不是同一口径。
    /// 所以这里**两头都断言**：要有「文章不存在」，且**不许**有「记录不存在」。
    #[test]
    fn saving_a_version_for_a_missing_article_fails() {
        let (_dir, pool) = temp_pool();
        let err = save_variant(
            &pool,
            999,
            &PlatformVariant {
                platform: Platform::Wechat,
                title: "标题".into(),
                content_md: "正文".into(),
                word_count: 2,
                created_at: "2026-12-14 10:00:00".into(),
            },
        )
        .expect_err("不存在的文章应报错");
        assert!(
            err.contains("文章不存在，可能已被删除"),
            "错误文案要与 update_draft 同一口径（**整句**断言：换个说法照样绿就等于没守住）: {err}"
        );
        assert!(
            !err.contains("记录不存在"),
            "不该是「读取平台版本失败: 记录不存在」那条分支（口径要与 update_draft 一致）: {err}"
        );
    }

    /// **读一篇不存在的文章仍然是错误**（与 `save_variant` 那条路径**故意不同**）。
    ///
    /// 「文章没了」与「没有版本」在界面上是两回事：
    /// 读的时候若把「文章不存在」当成「空列表」，
    /// 界面会把一篇已经被删掉的文章显示成「这篇没有平台版本」——
    /// 用户以为改稿没生效，其实文章早没了。
    ///
    /// **它与 `saving_a_version_for_a_missing_article_fails` 是一对**：
    /// 那条钉住「写的时候要说『文章不存在，可能已被删除』」，
    /// 这条钉住「读的时候不许说成『没有版本』」。
    #[test]
    fn reading_the_variants_of_a_missing_article_fails() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let err = get_variants(&c, 999).expect_err("不存在的文章应报错");
        assert!(err.contains("读取平台版本失败"), "实际: {err}");
        assert!(
            !err.contains("文章不存在"),
            "读路径不许用写路径那句「文章不存在」（这是『记录不存在』那一条）: {err}"
        );
    }

    /// **写路径不许把坏 JSON 当成「没有版本」。**
    ///
    /// 那一列是**整列覆盖**的：写路径读出旧列表、往里加一版、再整列写回。
    /// 若读旧列表时把坏 JSON 当成「空列表」，
    /// 这一写就把**别的平台的版本无声抹掉**，而且**没有任何报错**——
    /// 界面上那几张版本卡片直接消失，用户还以为没生成过。
    ///
    /// **读路径容忍是对的**（坏数据不该让整篇文章打不开），
    /// **写路径不容忍**——它必须知道旧列表是不是真的。
    ///
    /// **两条断言**：①报错；②**那一列的内容没被改掉**
    /// （不许被整列覆盖成「只有新加的那一版」）。
    #[test]
    fn saving_a_version_over_a_broken_json_fails_and_keeps_the_column() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");

        // **把那一列弄坏**：写一段不是 JSON 的字符串。
        c.execute(
            "UPDATE article SET variants = ?1, updated_at = datetime('now','localtime')
             WHERE id = ?2",
            params!["{这不是 json", article.id],
        )
        .expect("写坏 JSON");

        let err = save_variant(
            &pool,
            article.id,
            &PlatformVariant {
                platform: Platform::Wechat,
                title: "标题".into(),
                content_md: "正文".into(),
                word_count: 2,
                created_at: "2026-12-14 10:00:00".into(),
            },
        )
        .expect_err("坏 JSON 必须报错，不许当成「没有版本」");
        // **前缀统一**：同一个函数里两套前缀，用户看不出是哪一步挂了。
        assert!(
            err.contains("保存平台版本失败"),
            "写路径的错误文案统一用「保存平台版本失败」前缀: {err}"
        );
        assert!(err.contains("数据损坏"), "实际: {err}");
        // **提示要给用户指路**：重新保存草稿会清空旧版本。
        assert!(
            err.contains("重新保存草稿"),
            "错误文案要告诉用户怎么自己解开这个局面: {err}"
        );

        // **那一列不许被改掉**：整列覆盖会把别的平台的版本无声抹掉。
        let raw: Option<String> = c
            .query_row(
                "SELECT variants FROM article WHERE id = ?1",
                params![article.id],
                |r| r.get(0),
            )
            .expect("读回那一列");
        assert_eq!(
            raw.as_deref(),
            Some("{这不是 json"),
            "坏数据不许被整列覆盖（那会抹掉别的平台的版本）: {raw:?}"
        );
    }

    /// **并发改写不许丢版本。**
    ///
    /// `variants` 是**整列覆盖**的：先读旧列表、加一版、再整列写回。
    /// 读与写分成两条连接时，中间有一个窗口——
    /// 同一篇文章的两个平台同时改写，两次都读到同一份旧列表，
    /// 后写的那次把先写的那一版**整列覆盖掉**（丢版本，且**没有任何报错**）。
    ///
    /// **这不是理论上的**：平台改写是**后台任务**（一次模型调用几十秒），
    /// 用户点公众号、再点知乎，两次改写并发跑——
    /// 界面上有一张平台卡片永远是空的，库里也确实只剩一版。
    ///
    /// **怎么造出这个窗口**：另开一条连接**先持住写锁**——
    /// 于是四个线程的 UPDATE 全都排队等着（一个都写不进去），
    /// 而它们的 SELECT **不受写锁影响**（WAL 下读不阻塞写）。
    /// 于是四个线程一定读到**同一份**旧列表 → 事务外的实现只剩最后一版；
    /// 事务内的实现则是一份接一份地串行，每个都读得到上一份。
    #[test]
    fn concurrent_saves_do_not_lose_versions() {
        let (_dir, pool, path) = temp_pool_with_path();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");
        let article_id = article.id;

        // **另开一条连接当「写锁持有者」**：它把写锁攥在手里不放，
        // 四个线程的 UPDATE 全都排队等着。
        let blocker = rusqlite::Connection::open(&path).expect("打开阻塞连接");
        blocker
            .execute_batch("BEGIN IMMEDIATE;")
            .expect("持住写锁");

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(Platform::ALL.len()));
        let handles: Vec<_> = Platform::ALL
            .iter()
            .map(|platform| {
                let pool = pool.clone();
                let barrier = barrier.clone();
                let platform = *platform;
                std::thread::spawn(move || {
                    // **一起出发**：四个线程的 SELECT 尽量落在同一时刻，
                    // 读到的旧列表才真的会是同一份。
                    barrier.wait();
                    let v = PlatformVariant {
                        platform,
                        title: format!("{}版标题", platform.as_str()),
                        content_md: "正文".into(),
                        word_count: 2,
                        created_at: "2026-12-14 10:00:00".into(),
                    };
                    save_variant(&pool, article_id, &v)
                })
            })
            .collect();

        // **给线程一点时间**：让它们的 SELECT 落在写锁持有期间。
        std::thread::sleep(std::time::Duration::from_millis(300));
        blocker.execute_batch("ROLLBACK;").expect("释放写锁");

        for h in handles {
            h.join().expect("线程不该 panic").expect("应存得住");
        }

        let back = get_variants(&c, article_id).expect("应读得出");
        let mut platforms: Vec<&str> = back.iter().map(|v| v.platform.as_str()).collect();
        platforms.sort_unstable();
        // **期望值从 `Platform::ALL` 取**，不手写四个平台名：
        // 手写的话，加了第 5 个平台时这条断言会**误报失败**
        // （仓库在 `infra/db.rs` 里明确写过这个偏好）。
        let mut expected: Vec<&str> = Platform::ALL.iter().map(|p| p.as_str()).collect();
        expected.sort_unstable();
        assert_eq!(
            platforms, expected,
            "每个平台各自的版本都该在（并发改写不许丢版本）: {back:?}"
        );
    }
```

- [x] **Step 5：`save_draft` 里清掉旧版本**

`src-tauri/src/commands/article.rs` 的 `save_draft` 命令里，
**正文保存成功后**加一行：清掉这篇文章的平台版本。
（正文改了，旧的平台版本就是过期稿。）

该命令里 `crate::domain::article` 的别名是 **`article_store`**
（顶上 `use crate::domain::{article as article_store, ...}`），
`update_draft` 那一段**改完之后**是这样（**逐字取自仓库**）：

`update_draft` 原来是这条闭包的**最后一个表达式**（值直接被返回）；
要加「清版本」这一步，就得把它改成有返回值的写法
（`?` 短路、拿到 `article` 才好改它）。

```rust
        let mut article = article_store::update_draft(
            &c,
            id,
            &title,
            &content_md,
            report.words,
            Some(&note),
            report.sim_score,
        )?;
        // 正文改了，旧的平台版本就是过期稿——留着会让用户以为那几版还是当前这篇的。
        //
        // **只有正文真的存成功了才清**：`update_draft` 失败时上面那个 `?`
        // 直接返回，旧版本保持原样——那是当前这篇的版本，还没过期。
        //
        // **清版本失败要说清「草稿已保存」**：草稿这时**已经存进去了**
        // （`update_draft` 已提交），报「保存草稿失败」会让用户以为没保存而重试——
        // 重试一遍只会再存一次，用户白忙一场。
        //
        // **只说一遍**：`msg` 已经是「清空平台版本失败: 数据库操作失败」，
        // 再补一句「清理旧的平台版本失败」就是把同一句话说两遍。
        if let Err(msg) = article_store::clear_variants(&c, id) {
            return Err(format!("草稿已保存，但{msg}"));
        }
        // **返回值里的 `variants` 要与库里一致**：库里的版本刚被清空，
        // 返回值却还带着旧的 JSON——界面拿到的与库里存的不是一回事。
        article.variants = None;
        // **`updated_at` 与库里的值差一截，这里不管**：上面 `clear_variants`
        // 在返回前又写了一次 `updated_at`（版本被清空也是一次改动），
        // 而返回值里的是**草稿保存那一刻**的时间。
        // 差一截（同一秒内通常是同一个值）是可接受的：
        // 界面拿它显示「最近修改于」，差几百毫秒没人看得出来；
        // 为了对齐它而多查一次库，反而多一处可能出错的地方。
        Ok(article)
```

（**只有正文真的存成功了才清**：`update_draft` 失败时直接 `?` 返回，
旧版本保持原样——那是当前这篇的版本，还没过期。）

- [x] **Step 6：门禁 + 提交**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
```

**变异验证**（都要做）：

1. 把 `upsert` 里的 `variants.retain(...)` 删掉 →
   `saving_a_new_version_replaces_the_old_one_of_the_same_platform` 必须红 → `cp` 还原 → 绿。
2. 把 `decode_variants` 的 `unwrap_or_default()` 改成 `unwrap_or_else(|_| panic!("坏 JSON"))` →
   `broken_json_reads_as_no_versions` 必须红 → 还原 → 绿。
3. 把 `save_variant` 里的 `upsert` 换成 `variants.push(variant.clone())` →
   同一条测试必须红 → 还原 → 绿。
4. **把 `save_variant` 的 IMMEDIATE 事务去掉**（读改写退回事务外）→
   `concurrent_saves_do_not_lose_versions` 必须红 → `cp` 还原 → 绿。
5. **把 `encode_json` 的 `Err` 分支退回 `.ok()`**（序列化失败退化成空串）→
   `a_serialization_failure_is_an_error_not_an_empty_string` 必须红 → 还原 → 绿。
6. **把 `build_request` 的系统段改回含人设的 `format!`** →
   `the_system_segment_does_not_repeat_the_persona` 必须红 → 还原 → 绿。
7. 把 `save_draft` 里新加的 `clear_variants` 去掉 → **本切片没有测试直接覆盖它**，
   所以**在报告里明确写出来**（见 Task 13 的「哪些改动没有自动化测试」）。
8. **把 `read_variants_for_update` 的「文章不存在 → 空列表」改回直接报错** →
   `saving_a_version_for_a_missing_article_fails` 必须红 → `cp` 还原 → 绿。
9. **把 `build_request` 的系统段换成 `generate::REWRITE_SYSTEM`**（贴错系统段）→
   `the_platform_request_carries_the_platform_system_segment` 必须红 → `cp` 还原 → 绿。
10. **把 `encode_json` 的文案改回写死的那句**（不看传进来的 `what`）→
    `a_serialization_failure_is_an_error_not_an_empty_string` 必须红 → `cp` 还原 → 绿。
11. **把 `read_variants_for_update` 里的严格解码换回容忍的 `decode_variants`** →
    `saving_a_version_over_a_broken_json_fails_and_keeps_the_column` 必须红 → `cp` 还原 → 绿。
12. **把 `decode_variants_strict` 的报错分支改成 `Ok(Vec::new())`**（严格解码退化成容忍）→
    `the_strict_decoder_rejects_a_broken_json` 必须红 → `cp` 还原 → 绿。
13. **把 `save_variant` 里「文章不存在，可能已被删除」换个说法** →
    `saving_a_version_for_a_missing_article_fails` 必须红 → `cp` 还原 → 绿。
14. **把 `read_variants_for_update` 的前缀改回「读取平台版本失败: 」** →
    `saving_a_version_over_a_broken_json_fails_and_keeps_the_column` 必须红 → `cp` 还原 → 绿。

**第三轮新增的端到端测试里有裸 SQL**（把 `variants` 那一列写成坏 JSON 用）——
它住在 `domain/article.rs` 自己的 `mod tests` 里，**「SQL 只出现在 `domain/<实体>.rs`」这条守得住**；
但「测试里怎么造坏数据」这条约定**推迟到 S5**，与 `src-tauri/tests/**` 里的裸 SQL **一起搬**
（登记见 Task 13 的「推迟项登记」一节）。

```bash
git add src-tauri/src/domain/rewrite.rs src-tauri/src/domain/mod.rs \
        src-tauri/src/domain/article.rs src-tauri/src/commands/article.rs
git commit -m "feat(rewrite): 领域层的改写提示词、解析与版本存取"
```

---

## Task 7：命令层——4 个命令 + 2 条流式事件

**Files:**
- Create: `src-tauri/src/commands/rewrite.rs`
- Modify: `src-tauri/src/commands/mod.rs`（加 `pub mod rewrite;`）
- Modify: `src-tauri/src/commands/article.rs`（把 5 个 helper 改成 `pub(crate)`；加 `stream_chunk` 纯函数）
- Modify: `src-tauri/src/lib.rs`（注册 4 个新命令）
- Modify: `src-tauri/Cargo.toml`（加 `arboard`，**关掉默认 feature**——本项目只用纯文本剪贴板）
- Modify: `src-tauri/Cargo.lock`（关掉 `arboard` 默认 feature 后，`image` 那一串依赖被移除）
- Modify: `src-tauri/src/infra/config.rs`（把 `io_error` 提成 `pub(crate)`，导出文件失败时用它把系统原因映射成中文）
- Modify: `src-tauri/tests/generate_pipeline.rs`（预算 label 的源码扫描护栏扩到 `src/commands/rewrite.rs`）
- Test: `src-tauri/src/commands/rewrite.rs`（`mod tests`）

**四个命令**：

| 命令 | 入参 | 返回 | 干什么 |
|---|---|---|---|
| `rewrite_article` | `article_id`、`platform` | `TaskRun` | 发起改写，后台跑，流式回分片与回执 |
| `get_variants` | `article_id` | `Vec<PlatformVariant>` | 读已缓存的版本（**复用**：有就直接显示，不重复调模型） |
| `export_article` | `article_id`、`platform` | `String`（写成功的路径） | 弹保存对话框，写 `.md` 文件 |
| `copy_to_clipboard` | `text` | `()` | 复制到系统剪贴板 |

**两条事件**（**独立于正文那条通道**）：
`task://variant`（分片）与 `task://variant_ready`（完成回执）。

> **为什么必须独立**：正文通道的分片是往**编辑框**里追加的。
> 平台版本的片段往那儿一跑，用户正在编辑的正文就被平台的稿子冲掉了。

**已经核对过的既有签名**（**别再猜，照抄**）：

| 东西 | 现状签名 | 在哪 |
|---|---|---|
| `JOB_GENERATE` / `BUDGET_USAGE_LABEL` | `pub const`（已是 `pub`，跨模块能直接用，**不必**改可见性） | `commands/article.rs` 顶上 |
| `api_key` | `fn api_key(settings: &Settings) -> Option<String>` | `commands/article.rs` |
| `create_generate_task` | `(pool: &DbPool, job_name: &'static str, ctx: &'static str, max_per_day: i64, label: &str) -> Result<TaskRun, String>` | 同上 |
| `finish_task` | `(pool, task_id: i64, status: &str, task_message: &str, progress_message: &str, sink: &ProgressSink)` **改动前 6 个参数** | 同上 |
| `write_task_result` | `(pool: &DbPool, task_id: i64, status: &str, task_message: &str) -> bool` | 同上 |
| `emit_terminal_progress` | `(sink: &ProgressSink, task_id: i64, progress_message: &str)` **改动前 3 个参数** | 同上 |
| `job::run_guarded` | `(pool: DbPool, job_name: &'static str, task_id: i64, body: impl Future<Output = ()> + Send + 'static, sink: ProgressSink)` | `commands/job.rs` |
| `job::PROGRESS_EVENT` | `pub const PROGRESS_EVENT: &str = "task://progress"` | 同上 |
| `OpenAiCompatClient::new` | `(base_url: impl Into<String>, api_key: Option<String>, timeout_secs: u64) -> Result<Self, String>` | `infra/llm.rs` |
| settings 的类型 | `llm.model: String`、`llm.temperature: f32`、`llm.timeout_secs: u64`、`max_tokens_per_article: u32`、`max_calls_per_day: u32` | `infra/config.rs` |

（`crate::domain::article` 在 `commands/article.rs` 里的别名是 `article_store`；
在 `commands/rewrite.rs` 里直接 `use crate::domain::article;` 就行，两边不冲突。）

> **⚠ 上面这张表是「改动前」的现状，照抄签名的人要看清楚**：
> Task 7 实现之后（见 Step 2b），
> **`finish_task` 变成 7 个参数**（多了 `job_name`，在**第二个**位置），
> **`emit_terminal_progress` 变成 4 个参数**（多了 `job_name`，在**第二个**位置）。
> 照抄签名要抄**改后那一份**——照抄表里那个 6 参/3 参的版本会编译不过。

- [x] **Step 1：加依赖**

`src-tauri/Cargo.toml` 的 `[dependencies]` 里加：

```toml
# 本项目只用**纯文本**剪贴板（`set_text`），
# `image-data` 会白拉 `image` 及其传递依赖——不要把它加回来。
arboard = { version = "3.7", default-features = false }
```

> **为什么关掉默认 feature**：`arboard` 的默认 feature 是 `image-data`，
> 它会拉 `image` 0.25 及其一串传递依赖——**本项目一个字节都用不上**
> （剪贴板只走 `set_text`，纯文本）。
>
> **纯文本路径不受影响**（已核过 `arboard-3.7.0` 的源码）：
> `set_text` 不在任何 `cfg` 里；Windows 上 `windows-sys` 是**非可选依赖**，
> 且已带 `Win32_System_DataExchange`（`set_text` 用的就是它）；
> 关掉的只是图像那条路（GDI 与 `image`）。
> Linux/macOS 上只掉图像能力。
>
> **改完必须跑一次 `cargo build` + clippy**：万一有问题就**回退这一条**
> （改回 `arboard = "3.7"`），并把「关默认 feature」登记成推迟项。

- [x] **Step 2：`commands/article.rs` 把 5 个 helper 改成 `pub(crate)`**

这几个函数在 `commands/article.rs` 里现在是私有的，平台改写要用。
**只加 `pub(crate)`，不改实现**：

- `create_generate_task`（第 245 行那个）
- `finish_task`（第 1047 行那个）
- `write_task_result`（第 1075 行那个）
- `emit_terminal_progress`（第 1156 行那个）
- `api_key`（第 212 行那个）

**每个都加一行注释说明为什么是 `pub(crate)`**，例如：

```rust
/// **平台改写也走这个闸门**（`commands/rewrite.rs`）——闸门数的是
/// 「今天发出去几次模型请求」，改写也是模型请求。
pub(crate) async fn create_generate_task(
```

- [x] **Step 2b：给 `finish_task` 与 `emit_terminal_progress` 加一个 `job_name` 参数**

**为什么必须加**：这两个函数现在把进度事件的 `job` **写死成 `JOB_GENERATE`**。
平台改写也要发终态进度（**失败时全靠它收尾**——失败路径不发完成回执），
而前端要靠 `Progress.job` 把「平台改写」与「整篇生成」分开。

**不加会怎样**：平台改写的终态进度会带着 `job = "generate_article"` 到达前端，
于是它落进**整篇生成**的处理器里。那边会把它当成「不是自己那个任务」的
历史终态丢掉（`pendingGenerates` 此刻是 0，缓冲都不进）→
**平台改写失败时界面永远转圈**，而且没有任何报错。

**改法**（**签名加一个参数，实现只把写死的常量换成参数**）：

```rust
/// 给任务收尾：**失败路径**专用——写任务行 + 发终态进度。
///
/// **任务行**是错误文案（半角「: 」）；**进度文案不嵌错误详情**
/// （原因去任务中心看），所以两句话是分开的两个参数。
///
/// **成功路径不走这里**：成功要先发完成回执再发终态进度，
/// 顺序由 `run_generate_job` 自己排（见那里的说明）。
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

**所有既有调用点都要跟着加一个参数**（传 `JOB_GENERATE`）：
`commands/article.rs` 里现在有 **5 处 `finish_task(...)` 调用**
（第 799 / 816 / 836 / 2278 / 2314 行附近）
与 **2 处 `emit_terminal_progress(...)` 调用**（第 890 行，
以及 `finish_task` 内部第 1066 行那一处）。
**行号以该文件现状为准**，用 `grep -n` 找全。

> **`finish_task` 现在是 6 个参数**（`pool` / `task_id` / `status` /
> `task_message` / `progress_message` / `sink`），
> 加上 `job_name` 之后**正好 7 个**。
> clippy 的 `too_many_arguments` 阈值是 7，**超过 7 才报**——7 个不报。
> （如果实现时改了参数顺序导致超了，就把 `job_name` 与 `task_id` 合成一个
> 小结构体 `TaskScope { job_name, task_id }`——**不要**加 `#[allow]`。）

- [x] **Step 3：`commands/article.rs` 加一个纯函数（Task 8 的可测缝）**

在 `commands/article.rs` 里加：

```rust
/// 构造正文流式分片。**纯函数**：载荷的形状在这里定死。
///
/// **为什么要抽成纯函数**：这个中继段（模型输出 → 事件载荷）原先散在命令里，
/// **没有任何断言**——键名写错、字段漏掉，要等真机上前端才发现。
/// 抽成纯函数后，跨语言契约 fixture 能对着它断言（见 `tests/stream_contract.rs`）。
pub fn stream_chunk(
    task_id: i64,
    article_id: Option<i64>,
    delta: &str,
    done: bool,
) -> StreamChunk {
    StreamChunk {
        task_id,
        article_id,
        delta: delta.to_string(),
        done,
    }
}
```

并把命令里**手写 `StreamChunk { ... }` 的地方**改成调它：
`generate_article` 里的**两处**——`chunk_sink`（分片）与 `ready_sink`（完成回执）。
（**只有这两处**：`regenerate_section` 不发流式分片，
它给的是 `Arc::new(|_: &str| {})` 那个空 sink。）

- [x] **Step 3b：`infra/config.rs` 把 `io_error` 提成 `pub(crate)`**

`src-tauri/src/infra/config.rs` 里已经有一个把系统原因映射成中文的私有函数：

```rust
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

导出 `.md` 文件时**要的就是这个映射**（「写入文件失败: 没有权限」比
把 `std::io::Error` 的英文原文甩给用户强），所以把它提成 `pub(crate)`：

```rust
pub(crate) fn io_error(action: &str, e: &std::io::Error) -> String {
```

**只改可见性，不改函数体**——函数体是「哪几种原因对应哪句中文」的契约，
改了它，设置读写那条路径上的文案也跟着变。

- [x] **Step 4：写 `src-tauri/src/commands/rewrite.rs`**

创建 `src-tauri/src/commands/rewrite.rs`：

```rust
//! 平台改写的命令层。
//!
//! **四个命令**：
//! - `rewrite_article`：发起改写（后台跑，流式回分片与回执）；
//! - `get_variants`：读已缓存的版本（复用时直接读库，不调模型）；
//! - `export_article`：弹保存对话框，把某个平台的版本写成 `.md` 文件；
//! - `copy_to_clipboard`：把文本复制到系统剪贴板。
//!
//! **为什么单独一条流式通道**：平台版本的流式片段**不能**混进正文那条通道。
//! 正文通道的分片是往编辑框里追加的，平台版本的片段往那儿一跑，
//! 用户正在编辑的正文就被平台的稿子冲掉了。

use crate::commands::article::{
    api_key, create_generate_task, emit_terminal_progress, finish_task, write_task_result,
    BUDGET_USAGE_LABEL, JOB_GENERATE,
};
use crate::commands::job::{self, ProgressSink};
use crate::domain::article;
use crate::domain::ip_profile;
use crate::domain::platform;
use crate::domain::rewrite;
use crate::domain::task_run;
use crate::infra::config::io_error;
use crate::infra::db::DbPool;
use crate::infra::llm::{ChunkSink, LlmRequest, OpenAiCompatClient, TextGenerator};
use crate::models::{Platform, PlatformVariant, Progress, TaskRun, VariantChunk, VariantReady};
use crate::state::AppState;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Runtime, State};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

/// 平台版本的流式分片事件。
pub const VARIANT_EVENT: &str = "task://variant";

/// 平台版本完成的回执事件。
pub const VARIANT_READY_EVENT: &str = "task://variant_ready";

/// 平台改写的 **进度事件 job 名**。
///
/// **与任务行里的 job 名不同**：任务行用 `JOB_GENERATE`
/// （与整篇生成、局部重写**共用同一个每日计数桶**——它们都是模型请求，
/// 用户设的那一个「每日次数」是同一个；这也与 `regenerate_section`
/// 的既有做法一致）。
///
/// **进度事件用独立名字**：前端要靠 `Progress.job` 把两条流程分开。
/// 共用一个名字的话，平台改写的终态进度会落进整篇生成的处理器，
/// 被当成「不是自己那个任务」丢掉——**平台改写失败时界面永远转圈**。
///
/// **两条流程可以同时在跑**：平台改写写的是 `article.variants` 那一列，
/// 不碰正文；整篇生成改的是 `article.content_md`。所以它们**不能共用
/// 同一个 task id 槽位**，必须各有各的。
pub const JOB_REWRITE: &str = "rewrite_article";

/// 完成回执的出口。**做成注入的 sink**：这样「先落库、再发回执」的顺序能测。
pub type VariantReadySink = Arc<dyn Fn(&VariantReady) + Send + Sync>;

/// 构造平台版本的流式分片。**纯函数**：载荷的形状在这里定死。
///
/// 跨语言契约 fixture 断言的就是它（见 `tests/stream_contract.rs`）。
pub fn variant_chunk(
    task_id: i64,
    article_id: i64,
    platform: Platform,
    delta: &str,
    done: bool,
) -> VariantChunk {
    VariantChunk {
        task_id,
        article_id,
        platform,
        delta: delta.to_string(),
        done,
    }
}

/// 构造平台版本的完成回执。**纯函数**。
pub fn variant_ready(
    task_id: i64,
    article_id: i64,
    platform: Platform,
    variant: PlatformVariant,
) -> VariantReady {
    VariantReady {
        task_id,
        article_id,
        platform,
        variant,
    }
}

/// 跑平台改写的任务体，**panic 也不丢终态进度**。
///
/// **job 名写死在这里**：改写这条流程的进度事件必须带 `JOB_REWRITE`——
/// 带了 `JOB_GENERATE` 的话，前端按 job 名分流，改写界面**收不到**这条终态，
/// 进度条会永远转圈（而且这条终态会被整篇生成的处理器误收）。
///
/// **为什么单独包一层**：调用点只有一个 job 名可写，写错编译器不管；
/// 包一层之后，**调用点没有 job 名参数可写错**。
async fn run_rewrite_guarded(
    pool: DbPool,
    task_id: i64,
    body: impl std::future::Future<Output = ()> + Send + 'static,
    sink: ProgressSink,
) {
    job::run_guarded(pool, JOB_REWRITE, task_id, body, sink).await;
}

/// 发起一次平台改写。**立刻返回**任务记录，改写在后台跑。
///
/// **改写依据是库里那篇的正文**，不是编辑框里未保存的草稿——
/// 未保存的草稿随时可能被丢掉，拿它去调模型等于白花钱。
///
/// **命令对运行时泛型**（`R: Runtime`）：这样它能进 Tauri 的 mock runtime
/// 做 IPC 契约测试（`tests/ipc_contract.rs`）——
/// `AppHandle<Wry>` 在 mock runtime 下不是 `CommandArg`，进不了测试。
#[tauri::command]
pub async fn rewrite_article<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    article_id: i64,
    platform: Platform,
) -> Result<TaskRun, String> {
    let pool = state.db().clone();
    let settings = state.settings()?;

    // **先读文章**：文章不存在就直接拒绝，别白建任务、白调模型。
    let article = {
        let p = pool.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let c = crate::infra::db::conn(&p)?;
            article::get(&c, article_id)
        })
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取文章", &e))??
    };

    let profile = {
        let p = pool.clone();
        let ip_id = article.ip_id;
        tauri::async_runtime::spawn_blocking(move || {
            // **`ip_profile::get` 收的是连接池**（`fn get(pool: &DbPool, id: i64)`），
            // 不是连接——传连接过去编译不过。
            ip_profile::get(&p, ip_id)
        })
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取人设", &e))??
    };

    let req = rewrite::build_request(
        &profile,
        &article.title,
        &article.content_md,
        platform,
        &settings.llm.model,
        settings.llm.temperature as f64,
        settings.max_tokens_per_article as i64,
    );

    let generator: Arc<dyn TextGenerator> = Arc::new(OpenAiCompatClient::new(
        settings.llm.base_url.clone(),
        api_key(&settings),
        settings.llm.timeout_secs,
    )?);

    // **闸门 + 建任务记录**：与整篇生成**共用同一个计数桶**
    // （闸门数的是「今天发出去几次模型请求」，改写也是模型请求）。
    //
    // **任务行的 job 名用 `JOB_GENERATE`，进度事件的 job 名用 `JOB_REWRITE`**：
    // 前者决定**配额算进哪个桶**（同一个桶），后者决定**前端把进度发给谁**
    // （两条流程同时在跑，不能混）。见 `JOB_REWRITE` 的注释。
    let task = create_generate_task(
        &pool,
        JOB_GENERATE,
        "创建平台改写任务",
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
                VARIANT_EVENT,
                variant_chunk(task_id, article_id, platform, delta, false),
            );
        });
        let emit_app3 = app.clone();
        let ready_sink: VariantReadySink = Arc::new(move |ready: &VariantReady| {
            let _ = emit_app3.emit(
                VARIANT_EVENT,
                variant_chunk(task_id, article_id, platform, "", true),
            );
            let _ = emit_app3.emit(VARIANT_READY_EVENT, ready.clone());
        });
        // 同一个出口克隆一份给守卫用（`ProgressSink` 是 `Arc`，克隆的是指针）。
        let panic_sink = sink.clone();
        let body_pool = work_pool.clone();
        let body_sink = sink.clone();
        run_rewrite_guarded(
            work_pool,
            task_id,
            async move {
                let outcome = run_rewrite_job(
                    RewriteInput {
                        pool: body_pool,
                        generator,
                        req,
                        article_id,
                        platform,
                        task_id,
                    },
                    body_sink,
                    chunk_sink,
                    ready_sink,
                )
                .await;
                if let Err(e) = outcome {
                    tracing::error!(error = %e, "平台改写失败");
                }
            },
            panic_sink,
        )
        .await;
    });

    Ok(task)
}

/// 读某篇文章已缓存的平台版本。
///
/// **按需生成的另一半**：用户点「生成公众号版」时，前端先调它——
/// 有就直接显示（**不重复调模型**），没有才发起改写。
#[tauri::command]
pub async fn get_variants(
    state: State<'_, AppState>,
    article_id: i64,
) -> Result<Vec<PlatformVariant>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        article::get_variants(&c, article_id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取平台版本", &e))?
}

/// 保存对话框的结果 → 要写的路径。
///
/// **取消不是错误**：`None` → `Ok(None)`。
/// 界面据此用一句**中性**提示收场，而不是弹一条红色的「导出失败」。
fn picked_path(picked: Option<tauri_plugin_dialog::FilePath>) -> Result<Option<PathBuf>, String> {
    match picked {
        // **用户取消了保存对话框**：这不是错误。
        None => Ok(None),
        Some(p) => p.into_path().map(Some).map_err(|e| {
            // **英文原文只进日志**：用户看到的是中文，细节留给 `tracing`。
            //
            // **级别是 `warn!` 不是 `debug!`**：`lib.rs` 的 subscriber 钉在
            // `Level::INFO`，`debug!` 的事件**一行都出不来**——
            // 那句「细节留在日志里」就成了一句假话。
            // 这条路径是真正的异常（保存位置解析不了），值得 `warn`。
            tracing::warn!(error = %e, "解析保存位置失败");
            "无法解析保存位置".to_string()
        }),
    }
}

/// 导出某个平台的版本为 `.md` 文件。
///
/// **弹保存对话框让用户选位置**——不弹框直接往固定目录写，
/// 用户找不到文件，也不敢让程序替他们决定往哪儿写。
///
/// **返回写成功的绝对路径**。
///
/// **界面不回显它**：Windows 的路径里有盘符冒号（`D:\…`），
/// 那是路径不是标点，但成功提示的口径是「不用半角冒号」——
/// 弹一句「已导出 Markdown 文件」就够，位置保存对话框已经说过了。
///
/// **`Ok(None)` 是「用户取消了保存对话框」，不是错误**：
/// 取消是正常操作，弹一条红色的「导出失败」会让用户以为出了故障。
#[tauri::command]
pub async fn export_article<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    article_id: i64,
    platform: Platform,
) -> Result<Option<String>, String> {
    let pool = state.db().clone();
    let variant = {
        let p = pool.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let c = crate::infra::db::conn(&p)?;
            let variants = article::get_variants(&c, article_id)?;
            variants
                .into_iter()
                .find(|v| v.platform == platform)
                .ok_or_else(|| "这篇文章还没有这个平台的版本".to_string())
        })
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取平台版本", &e))??
    };

    let default_name = format!("{}.md", platform::display_name(platform));

    // **回调式对话框 + oneshot**：
    // 阻塞式的那版（`blocking_save_file`）在主线程上会 panic，
    // 而且会把异步运行时的一个 worker 堵住直到用户选完文件。
    // 回调式的是非阻塞的，等回调时用 oneshot 交接。
    let (tx, rx) = oneshot::channel::<Option<tauri_plugin_dialog::FilePath>>();
    app.dialog()
        .file()
        .add_filter("Markdown", &["md"])
        .set_file_name(default_name)
        .save_file(move |picked| {
            let _ = tx.send(picked);
        });
    let picked = rx
        .await
        .map_err(|_| "保存对话框没有返回结果".to_string())?;
    // **取消不是错误**：返回 `None`，界面用中性提示收场。
    let Some(path) = picked_path(picked)? else {
        return Ok(None);
    };

    let md = rewrite::to_markdown(&variant);
    // **用 `io_error` 把系统原因映射成中文**：裸的 `std::io::Error`
    // 打印出来是英文（"Access is denied"），用户看不懂。
    //
    // **写文件是阻塞调用**：整体挪进 `spawn_blocking`，
    // 别让它占着异步 worker 的线程。
    let write_path = path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        std::fs::write(&write_path, md.as_bytes()).map_err(|e| io_error("写入文件失败", &e))
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("写入文件", &e))??;
    Ok(Some(path.to_string_lossy().to_string()))
}

/// 把文本复制到系统剪贴板。
///
/// **空文本直接拒绝**：复制一段空白没有任何意义，用户多半是误点了按钮。
#[tauri::command]
pub async fn copy_to_clipboard(text: String) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("要复制的内容不能为空".to_string());
    }
    // **英文原文只进日志**：`arboard` 的错误是英文，
    // 用户看到的是中文，细节留在 `tracing` 里。
    //
    // **级别是 `warn!` 不是 `debug!`**：`lib.rs` 的 subscriber 钉在
    // `Level::INFO`，`debug!` 的事件**一行都出不来**——
    // 那句「细节留在日志里」就成了一句假话。
    // 这条路径是真正的异常（系统剪贴板打不开、写不进去），值得 `warn`。
    //
    // **开剪贴板与写剪贴板都是阻塞调用**：整体挪进 `spawn_blocking`，
    // 别让它占着异步 worker 的线程。
    tauri::async_runtime::spawn_blocking(move || {
        let mut clipboard = arboard::Clipboard::new().map_err(|e| {
            tracing::warn!(error = %e, "打开系统剪贴板失败");
            "打开系统剪贴板失败".to_string()
        })?;
        clipboard.set_text(text).map_err(|e| {
            tracing::warn!(error = %e, "写入系统剪贴板失败");
            "写入系统剪贴板失败".to_string()
        })
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("复制到剪贴板", &e))?
}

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
}

/// 平台改写失败的统一出口：标任务失败 + 发终态进度。
///
/// **所有失败路径都必须走它**：漏掉「发终态进度」的话，界面永远转圈。
///
/// **为什么必须收成一个出口**：失败路径本来有四条（模型报错 / 解析失败 /
/// join 失败 / 落库失败），每条自己写一遍「标失败 + 发终态」的话，
/// 漏一条就有一条路径会让界面**永远转圈**——而那种 bug 只在真出那条
/// 路径时才看得见。收成一个出口之后，**漏发在结构上就不可能发生**。
async fn fail_rewrite(pool: &DbPool, task_id: i64, msg: &str, sink: &ProgressSink) -> String {
    finish_task(
        pool,
        JOB_REWRITE,
        task_id,
        task_run::STATUS_FAILED,
        msg,
        "平台改写失败",
        sink,
    )
    .await;
    msg.to_string()
}

/// 平台改写的任务体。
///
/// **顺序**：落库 → 写任务行 → 发回执 → 发终态进度。
/// 「回执先于终态进度」是前端区分成功与失败的依据。
///
/// **失败路径不许有裸 `?`**：裸 `?` 会绕过 `fail_rewrite`，
/// 于是那条路径**不发终态进度、也不写任务行**——界面永远转圈。
///
/// **因此这里不许出现 `tauri::` 符号**：需要挪到别的线程上跑就用
/// `tokio::task::spawn_blocking`（`commands/job` 里也是这么约定的）。
async fn run_rewrite_job(
    input: RewriteInput,
    sink: ProgressSink,
    chunk_sink: ChunkSink,
    ready_sink: VariantReadySink,
) -> Result<(), String> {
    let RewriteInput {
        pool,
        generator,
        req,
        article_id,
        platform,
        task_id,
    } = input;
    // 标记开始执行。**写失败只记日志、不上抛**——
    // 它**不致命**：后面的 `write_task_result` 用的 `task_run::finish`
    // 是无守卫的 UPDATE，任务停在「排队中」也会被写成终态。
    if let Err(e) = job::mark_task_running(pool.clone(), task_id).await {
        tracing::error!(error = %e, "标记平台改写任务开始执行失败");
    }
    sink(Progress {
        job: JOB_REWRITE.to_string(),
        task_id,
        pct: 5,
        msg: "正在改写".to_string(),
        done: false,
    });

    let raw = match generator.generate(req, chunk_sink).await {
        Ok(raw) => raw,
        Err(e) => return Err(fail_rewrite(&pool, task_id, &e, &sink).await),
    };

    let created_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let variant = match rewrite::parse_variant(&raw, platform, &created_at) {
        Ok(v) => v,
        Err(e) => return Err(fail_rewrite(&pool, task_id, &e, &sink).await),
    };

    // **落库**：版本存在 `article.variants` 那一列里。
    // 存不进去就当失败——界面上的「已生成」必须与库里真的有这版对得上。
    //
    // **join 失败也走 `fail_rewrite`**：原来这里是一个裸 `?`，
    // 它会让整条路径**直接返回**——**绕过**下面那段「标失败 + 发终态进度」。
    // 于是 blocking 线程一崩，任务行就停在 running、界面永远转圈。
    //
    // **用 `tokio::task::spawn_blocking`，不碰 `tauri::`**：任务体与
    // `commands/job` 的约定一致——任务主体刻意只用 `tokio::task::spawn_blocking`，
    // `tauri::async_runtime` 只留给**命令层**（那里才有 Tauri 的运行时）。
    let saved = match tokio::task::spawn_blocking({
        let p = pool.clone();
        let v = variant.clone();
        move || {
            // **`save_variant` 收的是连接池**（它自己开事务：
            // 读-改-写必须放进同一条 IMMEDIATE 事务，否则并发改写会丢版本）。
            article::save_variant(&p, article_id, &v)
        }
    })
    .await
    {
        Ok(r) => r,
        Err(e) => {
            let msg = crate::error::blocked_task_failed("保存平台版本", &e);
            return Err(fail_rewrite(&pool, task_id, &msg, &sink).await);
        }
    };
    if let Err(e) = saved {
        return Err(fail_rewrite(&pool, task_id, &e, &sink).await);
    }

    // **先写任务行，再发回执，最后发终态进度**——与整篇生成同一顺序。
    let task_message = format!(
        "平台版本已生成，{} 版共 {} 字",
        platform::display_name(platform),
        variant.word_count
    );
    let written = write_task_result(&pool, task_id, task_run::STATUS_SUCCESS, &task_message).await;
    ready_sink(&variant_ready(task_id, article_id, platform, variant));
    let progress_message = if written {
        "平台版本已生成".to_string()
    } else {
        "平台版本已生成（任务结果未能写入数据库）".to_string()
    };
    emit_terminal_progress(&sink, JOB_REWRITE, task_id, &progress_message);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::models::{Article, IpProfile};
    use std::future::Future;
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::sync::Mutex;

    /// **假模型**：不联网；要么吐一段固定文本，要么直接失败。
    struct FakeGenerator {
        /// 成功时返回的整体输出。
        full: String,
        /// 失败时返回这句话（`None` 表示成功）。
        fail: Option<String>,
    }

    impl FakeGenerator {
        fn ok(full: &str) -> Self {
            Self {
                full: full.to_string(),
                fail: None,
            }
        }

        fn failing(msg: &str) -> Self {
            Self {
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
                on_chunk(&self.full);
                Ok(self.full.clone())
            })
        }
    }

    /// 事件日志：把「回执」与「进度」按**发生顺序**记在一起。
    ///
    /// **顺序本身就是被测的东西**：成功时必须**先回执、后终态进度**。
    /// 前端靠这个顺序区分成功与失败（终态进度不带详情）。
    ///
    /// 条目格式：`ready` / `progress:<文案>` / `progress-done:<job>:<文案>`。
    ///
    /// **终态那一项要记 job 名**：前端靠 `Progress.job` 把「平台改写」的终态
    /// 与「整篇生成」的终态分开——job 名带错了，改写界面**永远转圈**，
    /// 而日志里只看文案**看不出来**。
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
    }

    /// 造一对出口：回执出口与进度出口，**都记进同一份日志**。
    fn sinks(log: &EventLog) -> (VariantReadySink, ProgressSink) {
        let l1 = log.clone();
        let ready: VariantReadySink = Arc::new(move |_r: &VariantReady| l1.push("ready"));
        let l2 = log.clone();
        let progress: ProgressSink = Arc::new(move |p: Progress| {
            if p.done {
                l2.push(&format!("progress-done:{}:{}", p.job, p.msg))
            } else {
                l2.push(&format!("progress:{}", p.msg))
            }
        });
        (ready, progress)
    }

    /// 造一个**记录进度结构体**的出口。
    ///
    /// **`sinks()` 那份日志只记文案**；要断言 `job` 与 `done` 这些**字段**，
    /// 就得把结构体本身留下来。
    fn progress_recorder() -> (Arc<Mutex<Vec<Progress>>>, ProgressSink) {
        let seen = Arc::new(Mutex::new(Vec::<Progress>::new()));
        let s = seen.clone();
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            s.lock().expect("锁进度").push(p);
        });
        (seen, sink)
    }

    /// 造一个**记录分片文本**的出口。
    ///
    /// **为什么要单独记**：分片通道（`task://variant`）与进度通道
    /// （`task://progress`）是**两条独立的通道**——
    /// 记进同一份日志就分不出「这条内容走的是哪条通道」了。
    fn chunk_recorder() -> (Arc<Mutex<Vec<String>>>, ChunkSink) {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let s = seen.clone();
        let sink: ChunkSink = Arc::new(move |delta: &str| {
            s.lock().expect("锁分片").push(delta.to_string());
        });
        (seen, sink)
    }

    /// 造一个临时库。
    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造人设、文章与任务行，返回 `(文章 id, 任务 id)`。
    ///
    /// **`run_rewrite_job` 不会自己建任务行**：没有它的话
    /// `write_task_result` 写不进去，进度文案会变成
    /// 「（任务结果未能写入数据库）」。
    fn seed(pool: &DbPool) -> (i64, i64) {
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
        let task_id = task_run::start_with_id(&c, 9101, JOB_GENERATE)
            .expect("建任务")
            .id;
        (article.id, task_id)
    }

    /// 造一条提示词请求。**内容无所谓**：这条路径不真调模型。
    fn fake_request() -> LlmRequest {
        LlmRequest {
            system: "系统段".into(),
            user: "用户段".into(),
            model: "qwen3:14b".into(),
            temperature: 0.7,
            max_tokens: 4096,
        }
    }

    /// **成功路径**：版本真的落库了，且**回执先于终态进度**。
    ///
    /// 两条断言各守一件会咬人的事：
    /// - 「界面说已生成、库里没有」是最坏的那种不一致；
    /// - 回执晚于终态进度的话，前端会在回执到达前就把这次改写判成失败，
    ///   然后把回执丢掉（终态进度不带详情）。
    #[tokio::test]
    async fn a_successful_rewrite_stores_the_variant_and_receipt_precedes_progress() {
        let (_dir, pool) = temp_pool();
        let (article_id, task_id) = seed(&pool);
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::ok("知乎版标题\n\n知乎版正文"));

        run_rewrite_job(
            RewriteInput {
                pool: pool.clone(),
                generator,
                req: fake_request(),
                article_id,
                platform: Platform::Zhihu,
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect("改写");

        // **版本真的落库了**。
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let variants = article::get_variants(&c, article_id).expect("读版本");
        assert_eq!(variants.len(), 1, "库里应有一版，实际: {:?}", variants);
        assert_eq!(variants[0].platform, Platform::Zhihu, "平台要对得上");
        assert_eq!(variants[0].title, "知乎版标题", "标题要对得上");
        assert_eq!(variants[0].content_md, "知乎版正文", "正文要对得上");
        assert!(variants[0].word_count > 0, "字数该算出来");

        // **任务行落成 success**，而且带上说明。
        //
        // **为什么这条也要断言**：任务中心读的是任务行，不是版本表——
        // 任务行停在 running 或 failed，用户看到的是「这次改写没成」，
        // 而界面上版本其实已经生成好了。
        let rows = task_run::list(&c, Some(100)).expect("列任务");
        let Some(row) = rows.iter().find(|t| t.id == task_id) else {
            panic!("应有任务行，实际: {rows:?}");
        };
        assert_eq!(
            row.status,
            task_run::STATUS_SUCCESS,
            "任务行应标成成功，实际: {row:?}"
        );
        let task_message = row.message.as_deref().unwrap_or_default();
        assert!(
            task_message.contains("平台版本已生成"),
            "任务行说明应说版本已生成，实际: {task_message}"
        );

        // **回执先于终态进度**。
        let tags = log.tags();
        let ready_at = tags.iter().position(|t| t == "ready");
        let done_at = tags.iter().position(|t| t.starts_with("progress-done:"));
        assert!(
            matches!((ready_at, done_at), (Some(r), Some(d)) if r < d),
            "回执必须先于终态进度（前端靠这个顺序分成功与失败），实际: {tags:?}"
        );

        // **终态进度的 job 名必须是改写那个**：前端按 `p.job` 分流，
        // 带错了的话改写界面**收不到**这条终态——永远转圈。
        let Some(done_tag) = tags.iter().find(|t| t.starts_with("progress-done:")) else {
            panic!("应有终态进度，实际: {tags:?}");
        };
        assert!(
            done_tag.starts_with(&format!("progress-done:{JOB_REWRITE}:")),
            "终态进度的 job 名必须是改写那个，实际: {done_tag}"
        );
    }

    /// **分片通道**：模型输出的内容**原样**送到分片出口。
    ///
    /// **这条断言守着什么**：平台版本的流式片段走的是**独立通道**
    /// （`task://variant`），前端拿它把内容一段段显示在「平台版本」那一栏。
    /// 通道里传错内容（转成空串、截断、拿别的内容顶替）时，
    /// 界面上的平台版本会**一片空白**或者**串稿**——
    /// 而那种问题只有真机上看原文才能发现。
    ///
    /// **为什么不用 `EventLog` 记**：分片与进度是**两条通道**，
    /// 记进同一份日志就分不出「这条内容走的是哪条通道」了。
    #[tokio::test]
    async fn the_model_output_reaches_the_chunk_sink_verbatim() {
        let (_dir, pool) = temp_pool();
        let (article_id, task_id) = seed(&pool);
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let (chunks, chunk_sink) = chunk_recorder();
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::ok("知乎版标题\n\n知乎版正文"));

        run_rewrite_job(
            RewriteInput {
                pool: pool.clone(),
                generator,
                req: fake_request(),
                article_id,
                platform: Platform::Zhihu,
                task_id,
            },
            sink,
            chunk_sink,
            ready_sink,
        )
        .await
        .expect("改写");

        // **分片里就是模型输出的原文**：拼起来与输出一字不差。
        let chunks = chunks.lock().expect("锁分片").clone();
        assert!(!chunks.is_empty(), "分片通道不该是空的，实际: {chunks:?}");
        assert_eq!(
            chunks.concat(),
            "知乎版标题\n\n知乎版正文",
            "分片通道必须收到模型输出的原文（平台版本是**流式**显示的，内容对不上界面就是空的），实际分片: {chunks:?}"
        );
    }

    /// **失败路径**：**不发回执**，但**必须发终态进度**。
    ///
    /// 少了「必须发终态进度」那条，失败路径漏发时**界面会永远转圈**——
    /// 用户看不到任何报错，只看到进度条一直在走。
    #[tokio::test]
    async fn a_failed_rewrite_emits_no_receipt_but_still_a_terminal_progress() {
        let (_dir, pool) = temp_pool();
        let (article_id, task_id) = seed(&pool);
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::failing("模型服务返回状态码 400"));

        let outcome = run_rewrite_job(
            RewriteInput {
                pool: pool.clone(),
                generator,
                req: fake_request(),
                article_id,
                platform: Platform::Zhihu,
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await;

        assert!(outcome.is_err(), "失败路径该报错");
        let tags = log.tags();
        assert!(
            !tags.iter().any(|t| t == "ready"),
            "失败路径不该发回执（回执只表示成功），实际: {tags:?}"
        );
        assert!(
            tags.iter().any(|t| t.starts_with("progress-done:")),
            "失败路径必须发终态进度，否则界面永远转圈，实际: {tags:?}"
        );

        // **终态进度的 job 名必须是改写那个**：
        // 前端按 `p.job` 分流——带成整篇生成的名字的话，
        // 改写界面**收不到**这条终态（永远转圈），
        // 而整篇生成的处理器反而会收到（污染生成流程）。
        let Some(done_tag) = tags.iter().find(|t| t.starts_with("progress-done:")) else {
            panic!("应有终态进度，实际: {tags:?}");
        };
        assert!(
            done_tag.starts_with(&format!("progress-done:{JOB_REWRITE}:")),
            "终态进度的 job 名必须是改写那个，实际: {done_tag}"
        );

        // **失败不该留下版本**：库里存了一版，界面却说失败，两边对不上。
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let variants = article::get_variants(&c, article_id).expect("读版本");
        assert!(variants.is_empty(), "失败不该留下版本，实际: {:?}", variants);
    }

    /// **panic 路径的终态进度也要带改写的 job 名**。
    ///
    /// **测试输出里会看到一行 panic 打印——那是预期的**：
    /// `run_rewrite_guarded` 把 panic 接成 `JoinError` 吞掉，
    /// 测试本身**不该失败**。那一行是 tokio 打印的崩溃现场。
    ///
    /// **为什么这条要紧**：守卫发的终态进度带着 `job` 名，
    /// 前端按 `p.job` 分流。带成整篇生成的名字的话，改写界面**收不到**
    /// 这条终态——**永远转圈**；而整篇生成的处理器反而会收到，
    /// 把一个外来任务 id 记进缓冲，**污染生成流程**。
    ///
    /// **为什么要有这个封装**：调用点只有一个 job 名可写，写错编译器不管。
    /// 包一层之后，**调用点没有 job 名参数可写错**——
    /// 而这条测试正是那个封装的护栏。
    #[tokio::test]
    async fn a_panicking_rewrite_emits_a_terminal_progress_with_the_rewrite_job_name() {
        let (_dir, pool) = temp_pool();
        let (_article_id, task_id) = seed(&pool);
        let (seen, sink) = progress_recorder();

        run_rewrite_guarded(
            pool.clone(),
            task_id,
            async {
                panic!("测试用的崩溃");
            },
            sink,
        )
        .await;

        // **终态进度**：带改写的 job 名、带 done、文案说明是异常中断。
        let seen = seen.lock().expect("锁进度").clone();
        let Some(terminal) = seen.iter().find(|p| p.done) else {
            panic!("应有终态进度，实际: {seen:?}");
        };
        assert_eq!(
            terminal.job, JOB_REWRITE,
            "panic 的终态进度必须带改写的 job 名（带错了改写界面永远转圈）"
        );
        assert!(terminal.done, "终态进度必须带 done");
        assert_eq!(terminal.msg, "任务异常中断", "文案应说明是异常中断");

        // **任务行也要落到 failed**：panic 之后不能停在 running，
        // 否则任务中心里那条任务永远转圈、也没有报错。
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(100)).expect("列任务");
        let Some(row) = rows.iter().find(|t| t.id == task_id) else {
            panic!("应有任务行，实际: {rows:?}");
        };
        assert_eq!(row.status, task_run::STATUS_FAILED, "任务行应标成失败");
    }

    /// **`fail_rewrite` 的契约**：标任务失败 + 发终态进度。
    ///
    /// 四条失败路径（模型报错 / 解析失败 / join 失败 / 落库失败）**全都走它**，
    /// 所以这条测的就是「所有失败路径的共同出口」。
    ///
    /// **少了「发终态进度」那一半**：界面永远转圈——
    /// 而且那条路径只在真出那条故障时才看得见。
    /// **少了「标任务失败」那一半**：任务行停在 running，任务中心没有报错。
    #[tokio::test]
    async fn fail_rewrite_marks_the_task_failed_and_emits_a_terminal_progress() {
        let (_dir, pool) = temp_pool();
        let (_article_id, task_id) = seed(&pool);
        let (seen, sink) = progress_recorder();

        let msg = fail_rewrite(&pool, task_id, "模型服务返回状态码 400", &sink).await;
        assert_eq!(msg, "模型服务返回状态码 400", "返回的应是错误原文");

        // **发了终态进度**，而且带的是**改写那个** job 名。
        let seen = seen.lock().expect("锁进度").clone();
        let Some(terminal) = seen.iter().find(|p| p.done) else {
            panic!("应有终态进度，实际: {seen:?}");
        };
        assert_eq!(terminal.job, JOB_REWRITE, "终态进度的 job 名要是改写那个");
        assert_eq!(
            terminal.msg, "平台改写失败",
            "进度文案不该嵌错误详情（原因只进任务行）"
        );
        assert!(
            !terminal.msg.contains("400"),
            "错误详情只进任务行，进度文案里不该有，实际: {}",
            terminal.msg
        );

        // **任务行落到 failed**，原因写在任务行里（错误文案，半角口径）。
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(100)).expect("列任务");
        let Some(row) = rows.iter().find(|t| t.id == task_id) else {
            panic!("应有任务行，实际: {rows:?}");
        };
        assert_eq!(row.status, task_run::STATUS_FAILED, "任务行应标成失败");
        let task_message = row.message.as_deref().unwrap_or_default();
        assert!(
            task_message.contains("400"),
            "原因要进任务行，实际: {task_message}"
        );
    }

    #[test]
    fn the_variant_chunk_has_the_expected_shape() {
        // **平台用 `Zhihu`**：下面那条变异要靠它抓——
        // 把平台写死成 `Wechat`（看着像那么回事，实际全错），
        // 用 `Wechat` 当期望值就抓不住了。
        let c = variant_chunk(12, 7, Platform::Zhihu, "片段", false);
        assert_eq!(c.task_id, 12);
        assert_eq!(c.article_id, 7);
        assert_eq!(c.platform, Platform::Zhihu);
        assert_eq!(c.delta, "片段");
        assert!(!c.done);
    }

    #[test]
    fn the_variant_chunk_serializes_with_camel_case_keys() {
        let c = variant_chunk(12, 7, Platform::Wechat, "片段", false);
        let v = serde_json::to_value(&c).expect("应能序列化");
        let obj = v.as_object().expect("应是对象");
        let mut keys: Vec<&str> = obj.keys().map(|k| k.as_str()).collect();
        keys.sort();
        assert_eq!(
            keys,
            vec!["articleId", "delta", "done", "platform", "taskId"]
        );
        assert_eq!(obj.get("platform").unwrap(), "wechat");
    }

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
        let obj = serde_json::to_value(&r).expect("应能序列化");
        assert_eq!(obj.get("platform").unwrap(), "zhihu");
        assert_eq!(
            obj.get("variant").unwrap().get("contentMd").unwrap(),
            "正文"
        );
    }

    /// **用户取消保存对话框不是错误**：返回 `Ok(None)`。
    ///
    /// **为什么这条要钉**：取消被当成错误的话，界面会弹一条红色的
    /// 「导出失败: 没有选择保存位置」——用户以为出了故障。
    #[test]
    fn a_cancelled_save_dialog_is_not_an_error() {
        let out = picked_path(None);
        assert!(
            matches!(out, Ok(None)),
            "取消应返回 Ok(None)，实际: {out:?}"
        );
    }

    /// 选中了路径 → 返回那个路径。
    #[test]
    fn a_picked_path_is_returned() {
        let picked = tauri_plugin_dialog::FilePath::Path(PathBuf::from("D:/导出/公众号版.md"));
        match picked_path(Some(picked)) {
            Ok(Some(p)) => assert_eq!(p.to_string_lossy(), "D:/导出/公众号版.md"),
            other => panic!("应返回选中的那个路径，实际: {other:?}"),
        }
    }

    /// 位置解析不了 → 一句**中文**错误，不许把英文原文透给用户。
    ///
    /// **这一支是可达的**：`FilePath::Url` 的 scheme 不是 `file` 时
    /// （Android 的 `content://` 就是这种），`into_path()` 返回 `Err`。
    #[test]
    fn an_unparsable_picked_path_is_a_chinese_error() {
        // `FilePath` 实现了 `FromStr`：`content://x/y` 的 scheme 长度不为 1
        // → 落到 `Url` 变体 → `into_path()` 解不出来。
        let picked: tauri_plugin_dialog::FilePath = "content://x/y".parse().expect("应能解析成 FilePath");
        match picked_path(Some(picked)) {
            Err(msg) => assert_eq!(msg, "无法解析保存位置"),
            other => panic!("应返回一句中文错误，实际: {other:?}"),
        }
    }
}
```

**注意**：`OpenAiCompatClient::new` 的第二个参数是 `Option<String>`（`api_key` 返回 `Option<String>`）——
**按该文件里现成的调用写法改**。

- [x] **Step 4b：给 `run_rewrite_job` 加一条「顺序」测试**

上面那句注释说「完成回执的出口做成注入的 sink：这样『先落库、再发回执』的顺序能测」——
**不许只留一句注释**：注释里说能测、实际上没有那条测试，下一个人就会以为
「顺序已经有人守着了」。

**在 `commands/rewrite.rs` 的 `mod tests` 里加**（`#[tokio::test]`）：

- 造临时库：`crate::infra::db::open(&dir.path().join("ip.db"))`
  （照抄 `commands/article.rs` 测试里 `temp_pool` 的写法）。
- 造人设：`ip_profile::save(&pool, &profile)`（`IpProfile` 用 `..Default::default()` 补齐）。
- 造任务行：`task_run::start_with_id(&c, id, JOB_GENERATE)`——
  **`run_rewrite_job` 不会自己建任务行**，没有它的话
  `write_task_result` 写不进去，进度文案会变成「（任务结果未能写入数据库）」。
- 造一篇文章：`article::insert(&c, &Article { ip_id, title, content_md, ..Default::default() })`
  ——`article::insert` 是**公开 API**，**不许写 SQL**（SQL 只许出现在 `domain/<实体>.rs`）。
- 造一个假 generator：照抄 `commands/article.rs` 测试里 `FakeGenerator` 的写法
  （`impl TextGenerator`，能返回固定文本、也能返回失败）。

**断言三件事**：

1. **版本真的落库了**：`article::get_variants(&c, article.id)` 读得到那一版
   （平台对得上、正文对得上）——「界面说已生成，库里没有」是最坏的那种不一致。
2. **回执先于终态进度**：把回执与进度记进**同一份日志**（照抄
   `commands/article.rs` 测试里 `EventLog` 的写法），断言
   「回执」的位置在「终态进度」之前——**前端靠这个顺序区分成功与失败**
   （终态进度不带详情）。
3. **失败路径不发回执、但发终态进度**：让假 generator 返回失败 →
   断言**没有**回执、**有**终态进度（`done = true`）。
   少了这条，失败路径漏发终态进度时**界面会永远转圈**。

> **可以照抄 `commands/article.rs` 测试里的写法**（`FakeGenerator` / `EventLog` / `sinks`），
> 但**不要**去改 `commands/article.rs` 的测试模块的可见性——
> 那是另一个模块的私有测试工具，动它会让两个模块的测试互相牵扯。

- [x] **Step 4c：把两条「会丢终态进度」的路径堵上（规格复审补丁）**

复审查出 Task 7 的初版有**两处**会让界面**永远转圈**的偏离。
两条都改在 `commands/rewrite.rs` 里，下面是**为什么这么改**——
代码块的最终形态见上面 Step 4 的整文件块。

**偏离一：panic 路径的终态进度带着错的 job 名**

`rewrite_article` 原来直接调 `job::run_guarded(work_pool, JOB_GENERATE, …)`。
守卫用它接的那一个参数拼终态进度（`Progress { job: job_name, …, done: true }`），
而前端**按 `p.job` 分流**：整篇生成那边（`src/stores/article.ts`）收 `GENERATE_JOB`，
平台改写那边（**新 store `src/stores/variant.ts`**）收 `REWRITE_JOB`。

**后果**：平台改写那条 job 一旦 panic，终态进度带着
`job = "generate_article"` 发出去 →
① 改写侧**收不到** → 改写界面**永远转圈**；
② 整篇生成的处理器**会**收到 → 把一个外来 task id 记进 `earlyFailed` 缓冲
→ **污染生成流程**。

**修法不是「把字面量换掉」，而是「让它写不错」**：抽一层薄封装，
**job 名写死在封装里**，调用点**根本没有 job 名参数可传错**：

```rust
/// 跑平台改写的任务体，**panic 也不丢终态进度**。
///
/// **job 名写死在这里**：改写这条流程的进度事件必须带 `JOB_REWRITE`——
/// 带了 `JOB_GENERATE` 的话，前端按 job 名分流，改写界面**收不到**这条终态，
/// 进度条会永远转圈（而且这条终态会被整篇生成的处理器误收）。
///
/// **为什么单独包一层**：调用点只有一个 job 名可写，写错编译器不管；
/// 包一层之后，**调用点没有 job 名参数可写错**。
async fn run_rewrite_guarded(
    pool: DbPool,
    task_id: i64,
    body: impl std::future::Future<Output = ()> + Send + 'static,
    sink: ProgressSink,
) {
    job::run_guarded(pool, JOB_REWRITE, task_id, body, sink).await;
}
```

> **任务行的 job 名仍然是 `JOB_GENERATE`**（`create_generate_task` 那处不动）——
> 那是**配额桶**（改写与整篇生成共用每日配额），
> 与进度事件的 job 名是两回事。**别把 `create_generate_task` 那处也改了。**

**偏离二：`spawn_blocking` 的 join 失败直接 `?` 早退，不发终态进度**

落库那一步**改前**是：

```rust
let saved = tauri::async_runtime::spawn_blocking({ … })
    .await
    .map_err(|e| crate::error::blocked_task_failed("保存平台版本", &e))?;
```

**改后**（Step 4d 那轮返工）是 `tokio::task::spawn_blocking`——
任务主体刻意只用 `tokio::task::spawn_blocking`，不碰 `tauri::` 符号
（**改前**那一版可以在 `git show 9e7fadc:src-tauri/src/commands/rewrite.rs` 里查到）。

这个 `?` 让 `run_rewrite_job` **立刻 `return Err(...)`**，
**绕过**下面那段 `if let Err(e) = saved { finish_task(...) }`。
外层 `rewrite_article` 只做 `tracing::error!` →
**不发终态进度、也不写任务行**。
结果：blocking 线程 panic 时任务行停在 running、界面永远转圈、任务中心无报错。

**修法**：把失败出口**收成一个函数**，四条失败路径
（模型报错 / 解析失败 / join 失败 / 落库失败）**全都走它**——
这样「漏发终态进度」这件事**在结构上就不可能再发生**：

```rust
/// 平台改写失败的统一出口：标任务失败 + 发终态进度。
///
/// **所有失败路径都必须走它**：漏掉「发终态进度」的话，界面永远转圈。
///
/// **为什么必须收成一个出口**：失败路径本来有四条（模型报错 / 解析失败 /
/// join 失败 / 落库失败），每条自己写一遍「标失败 + 发终态」的话，
/// 漏一条就有一条路径会让界面**永远转圈**——而那种 bug 只在真出那条
/// 路径时才看得见。收成一个出口之后，**漏发在结构上就不可能发生**。
async fn fail_rewrite(pool: &DbPool, task_id: i64, msg: &str, sink: &ProgressSink) -> String {
    finish_task(
        pool,
        JOB_REWRITE,
        task_id,
        task_run::STATUS_FAILED,
        msg,
        "平台改写失败",
        sink,
    )
    .await;
    msg.to_string()
}
```

四条失败路径统一写成 `Err(e) => return Err(fail_rewrite(&pool, task_id, &e, &sink).await),`，
join 失败那条写成：

```rust
let saved = match tokio::task::spawn_blocking({ … }).await {
    Ok(r) => r,
    Err(e) => {
        let msg = crate::error::blocked_task_failed("保存平台版本", &e);
        return Err(fail_rewrite(&pool, task_id, &msg, &sink).await);
    }
};
```

> **`run_rewrite_job` 里不许再有裸 `?` 提前退出**（`fail_rewrite` 之外）——
> 裸 `?` 正是偏离二的成因。

**配套测试**（都在 `commands/rewrite.rs` 的 `mod tests` 里）：

1. **panic 路径的 job 名**：调 `run_rewrite_guarded(pool, task_id, async { panic!(…) }, sink)`，
   断言终态进度的 `job == JOB_REWRITE`、`done == true`、`msg == "任务异常中断"`，
   再断言**任务行被标成 failed**。
   （测试输出里会看到一行 panic 打印——**那是预期的**：
   tokio 捕获了它，测试本身不该失败。）
2. **失败路径的终态进度带对 job 名**：把 `sinks()` 的日志条目改成
   `progress-done:<job>:<文案>`，断言成功与失败两条路径的终态进度
   **job 都是 `JOB_REWRITE`**。
3. **`fail_rewrite` 的契约**：直接调它，断言「任务行变 failed + 发了终态进度」。

**变异验证**（两条都要做）：

1. 把 `run_rewrite_guarded` 里的 `JOB_REWRITE` 改回 `JOB_GENERATE`
   → panic 那条测试**必须红**。
2. 让 `fail_rewrite` 不发终态进度（把 `finish_task` 那行去掉）
   → 失败路径那几条测试**必须红**。

- [x] **Step 4d：代码质量复审的修复（本轮返工）**

复审把 Task 7 的初版挑出 **1 项必须改 + 8 项建议**。这一小节记下**做了什么**、
**为什么**——**别让计划变成假话**（比如原来写着「`spawn_blocking` 用的是
`tauri::async_runtime`」，改完之后那句话就不成立了）。

**必须改的那项：注释与代码不一致**

`run_rewrite_job` 里那句「**写失败不能吞**：吞了这条任务会一直停在「排队中」」
与代码矛盾：
① 代码就是吞（只记 `tracing::error!`，不上抛）；
② 「会一直停在『排队中』」**在本仓库不成立**——
`task_run::finish` 是无守卫的 UPDATE（`WHERE id = ?1`，不带 `status IN (...)`），
后面的 `write_task_result` 会把终态写进去。
**改法**：照 `commands/article.rs` 的同口径补一句
「但它**不致命**——后面的 `write_task_result` 会把终态写进去。」
（**这句后来又改了一次**：Step 4e 收口时发现「写失败**不能吞**」本身就是假的
——代码就是吞。终态落定的措辞见 Step 4e。）

**建议项（都做了）**：

| 项 | 做法 |
|---|---|
| 任务体里出现 `tauri::` 符号 | `run_rewrite_job` 里那处落库改用 `tokio::task::spawn_blocking`（任务主体刻意只用 `tokio::task::spawn_blocking`，`tauri::async_runtime` 只留给**命令层**）。**命令层**那几处 `tauri::async_runtime::spawn_blocking` 不动——这是 `commands/job.rs:8-15` 定的约定：**命令层用 Tauri 的异步运行时，任务主体才用 `tokio::task::spawn_blocking`**（**以源码现状为准**，不写死处数） |
| 分片通道整条没有测试 | 新增 `the_model_output_reaches_the_chunk_sink_verbatim`：假生成器吐出的内容必须**原样**到达分片出口（以前三条 job 级测试的 `chunk_sink` 都传空实现，这段一个断言都没有） |
| 成功路径没断言任务行 | 补断言：任务行 `status == task_run::STATUS_SUCCESS`，且 `message` 含「平台版本已生成」 |
| 阻塞调用跑在 async worker 上 | `export_article` 的 `std::fs::write` 与 `copy_to_clipboard` 的 `arboard` 各自整体挪进 `spawn_blocking`（**命令层**用 `tauri::async_runtime::spawn_blocking`）。两条剪贴板错误文案**一字未改**，英文原文仍只进 `tracing::debug!` |
| `arboard` 白拉图像依赖 | 改成 `arboard = { version = "3.7", default-features = false }`（见 Step 1） |
| 预算 label 的源码扫描护栏没覆盖新调用点 | `src-tauri/tests/generate_pipeline.rs` 的 `assert_all_budget_call_sites_use_the_same_label()` 现在**扫整个 `src/commands/` 目录**、**只算生产代码**（测试模块整块排除），并逐文件记点数（确认「要扫的文件真的被扫到了」）——**这一条在 Step 4e 又收紧过**，见那一节 |
| `expect` 不带实际值 | 「应有终态进度」这类 `expect` 全换成带实际值的 `assert!` / `let ... else { panic!(...) }`（`Progress` 与 `TaskRun` 都 derive 了 `Debug`，打得出来） |

**这一轮的变异验证**（三条）：

1. 把 `run_rewrite_job` 里传给 `chunk_sink` 的内容改成空串
   → `the_model_output_reaches_the_chunk_sink_verbatim` **必须红**。
2. 把成功路径的 `write_task_result` 的 `status` 改成 `STATUS_FAILED`
   → `a_successful_rewrite_stores_the_variant_and_receipt_precedes_progress`
   **必须红**。
3. 把 `rewrite.rs` 里 `create_generate_task` 的 `BUDGET_USAGE_LABEL` 换成字面量
   → 预算 label 护栏**必须红**（证明它真的扫到了第三个调用点）。

> **不许把这些推迟项顺手改掉**：改稿保存与在飞改写的竞态、
> 共享 helper 的归属已登记进 Task 13 的「新登记一条推迟项」段落；
> S2 的尾巴（命令层分片闭包里的 id 传递没有护栏）挂在 Task 11。
>
> **这三条最终一律挂在 S5**（推迟项登记表的「留给谁」列写的是 S5，
> 总览计划的登记表也是 S5）。这里不再逐条标「S6」「S8」——
> 那是当初的**议题**归属，不是**主人**；主人只有一个（S5），
> 免得登记表、这里与总览三处读到三种说法。

- [x] **Step 4e：收口复审的修复（Task 7 收口）**

复审把 Task 7 的收尾又挑出 **1 项必须改 + 5 项建议**。这一小节记下**做了什么**、
**为什么**——**别让计划变成假话**。

**必须改的那项：注释还在说假话**

`commands/rewrite.rs` 与 `commands/article.rs` 里那句注释仍是
「**写失败不能吞**：吞了这条任务会一直停在「排队中」」——
两句话**自相矛盾**，而且**与代码相反**：
① 代码就是吞（`if let Err(e) = … { tracing::error!(…) }`，不上抛）；
② 「会一直停在『排队中』」**在本仓库不成立**——
`task_run::finish` 是**无守卫**的 UPDATE（`WHERE id = ?1`，不带 `status IN (...)`），
任务停在「排队中」也会被写成终态。
**改法**（两个文件同一口径）：

```rust
    // 标记开始执行。**写失败只记日志、不上抛**——
    // 它**不致命**：后面的 `write_task_result` 用的 `task_run::finish`
    // 是无守卫的 UPDATE，任务停在「排队中」也会被写成终态。
```

**建议项**：

| 项 | 做法 |
|---|---|
| 计划里那段历史叙述是假的 | 「落库那一步原来是 `tokio::task::spawn_blocking`」**不成立**——Step 4c 修的时候它还是 `tauri::async_runtime::spawn_blocking`（`git show 9e7fadc:src-tauri/src/commands/rewrite.rs` 里查得到）。改回「**改前** = `tauri::async_runtime::spawn_blocking`、**改后** = `tokio::task::spawn_blocking`」 |
| 计划里数错了一个数 | 「命令层那**三处** `tauri::async_runtime::spawn_blocking`」里的数**是错的**（改写前命令层是 4 处，改写后是 6 处，很快又会漂）→ 改成**不依赖个数**的说法，并引 `commands/job.rs:8-15` 的约定 |
| 预算 label 的护栏太弱 | ① 它把**测试模块里的 3 处调用点**也算进总数——删掉一个**生产**调用点，护栏**照样绿**；② 文件清单**写死**两个文件名，将来新增的命令文件里的调用点没人看。改法：新增 `strip_test_module`（认「`#[cfg(test)]` + 空白 + 可选 `pub ` + `mod tests`」这一形状后**整块排除测试模块**；**不能**简单地截到第一个 `#[cfg(test)]` 为止——`article.rs` 里还有一个挂在 helper 上的 `#[cfg(test)]`），改成**扫整个 `src/commands/` 目录**（`read_dir` + 过滤 `rs` + 排序），断言带上**逐文件计数**（`article.rs` ≥ 1、`rewrite.rs` ≥ 1、总数 ≥ 3） |
| 两条 join 失败文案零覆盖 | **本轮不做**：`写入文件的任务失败` / `复制到剪贴板的任务失败` 只能靠 blocking 线程 panic 走到，Task 13 的「如实汇总」表**已经登记**了这两条命令没有端到端测试——**不为了凑覆盖率写假 panic 测试** |

**这一轮的变异验证**（三条，都是「改了生产代码 → 对应护栏红 → `cp` 备份还原 → 绿」）：

1. 把 `article.rs` 里一个**生产**调用点的 `BUDGET_USAGE_LABEL` 换成字面量
   → 预算 label 护栏**必须红**。
2. 把 `rewrite.rs` 里那个**生产**调用点的 `BUDGET_USAGE_LABEL` 换成字面量
   → 预算 label 护栏**必须红**（证明逐文件断言与总数断言**都在起作用**）。
3. 把 `article.rs` 里一个**生产**调用点**换成别的调用**（不再调 `create_generate_task`）
   → 总数断言**必须红**（排除测试模块之后，生产调用点只剩 2 处 < 3）。

- [x] **Step 5：`commands/mod.rs` 加模块**

```rust
pub mod rewrite;
```

- [x] **Step 6：`lib.rs` 注册 4 个命令**

在 `src-tauri/src/lib.rs` 的 `generate_handler!` 里，`commands::article::save_draft,` 之后加：

```rust
            commands::rewrite::rewrite_article,
            commands::rewrite::get_variants,
            commands::rewrite::export_article,
            commands::rewrite::copy_to_clipboard,
```

- [x] **Step 7：门禁 + 提交**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
```

**变异验证**（三条都要做，每条都是「改了行为 → 对应测试红 → `cp` 备份还原 → 绿」）：

1. 把 `variant_chunk` 里的 `delta: delta.to_string()` 改成 `delta: String::new()` →
   `the_variant_chunk_has_the_expected_shape` 必须红。
2. 把 `variant_chunk` 里的 `task_id` 与 `article_id` **互换** →
   `the_variant_chunk_has_the_expected_shape` 必须红（两个 id 装错位置，
   前端会把分片挂到别的文章上）。
3. 把 `variant_chunk` 里的 `platform: platform` 写成 `platform: Platform::Wechat`
   （**写死**）→ `the_variant_chunk_has_the_expected_shape` 必须红
   （那条测试期望的是 `Zhihu`——写死就抓得住）。

> **不许拿「改字段名」当变异**：改字段名会**编译不过**，
> 那是构建失败，不是「测试变红」——门禁要的是后者。

> **另外还要做 Step 4d 那三条**（分片通道 / 任务行 / 预算 label 护栏）——
> 那三条守的是复审补上的断言。

```bash
git add src-tauri/src/commands/rewrite.rs src-tauri/src/commands/mod.rs \
        src-tauri/src/commands/article.rs src-tauri/src/lib.rs \
        src-tauri/src/infra/config.rs src-tauri/tests/generate_pipeline.rs \
        src-tauri/Cargo.toml src-tauri/Cargo.lock
git commit -m "feat(rewrite): 平台改写的命令层与两条流式事件"
```

---

## Task 8：流式中继段的可测缝 + 跨语言契约 fixture

**Files:**
- Create: `src-tauri/tests/fixtures/stream_contract.json`
- Create: `src-tauri/tests/stream_contract.rs`
- Modify: `src/api/article.ts`（加 3 个常量：两个事件名 + 改写的 job 名）
- Modify: `src/api/__tests__/article.test.ts`
- Modify: `tsconfig.json`（`types` 加上 `"node"`——前端契约测试要读磁盘上的 fixture）
- Modify: `package.json`（加 devDependency `@types/node`——仓库原先没装）
- Test: `src-tauri/tests/stream_contract.rs`、`src/api/__tests__/article.test.ts`

**背景**：S3 复审登记的技术债之一——
「模型输出 → 事件载荷」这个**中继段没有任何断言**。
载荷的键名写错、字段漏掉，前端只会在**真机上**发现。

**做法**：载荷的形状由**纯函数**产出（Task 7 的 `stream_chunk` / `variant_chunk` / `variant_ready`），
再落一份**共享 fixture**——**Rust 与前端读同一个文件**。
改 fixture → **两边同时红**；改 Rust 实现 → **Rust 侧先红**，改完 fixture 前端侧才跟着红。

- [x] **Step 1：写 fixture**

`src-tauri/tests/fixtures/stream_contract.json`：

创建 `src-tauri/tests/fixtures/stream_contract.json`：

```json
{
  "events": {
    "stream": "task://stream",
    "variant": "task://variant",
    "variantReady": "task://variant_ready",
    "rewriteJob": "rewrite_article"
  },
  "platformLabels": {
    "wechat": "公众号",
    "xiaohongshu": "小红书",
    "zhihu": "知乎",
    "toutiao": "头条"
  },
  "platformOrder": ["wechat", "xiaohongshu", "zhihu", "toutiao"],
  "streamChunk": {
    "taskId": 11,
    "articleId": 7,
    "delta": "正文片段",
    "done": false
  },
  "streamChunkNull": {
    "taskId": 11,
    "articleId": null,
    "delta": "正文片段",
    "done": false
  },
  "variantChunk": {
    "taskId": 12,
    "articleId": 7,
    "platform": "wechat",
    "delta": "片段",
    "done": false
  },
  "variantReady": {
    "taskId": 12,
    "articleId": 7,
    "platform": "wechat",
    "variant": {
      "platform": "wechat",
      "title": "标题",
      "contentMd": "正文",
      "wordCount": 2,
      "createdAt": "2026-12-14 10:00:00"
    }
  }
}
```

**注意**：`articleId` 在正文分片里可以是 `null`（生成中还没落库），
但契约里用 `7` 是为了让**键的形状**固定下来——键名与值类型才是契约。

- [x] **Step 2：写 Rust 侧的契约测试**

`src-tauri/tests/stream_contract.rs`：

创建 `src-tauri/tests/stream_contract.rs`：

```rust
//! 跨语言流式载荷契约：**Rust 与前端对着同一份 fixture**。
//!
//! **为什么要有这份 fixture**：「模型输出 → 事件载荷」这个中继段
//! 原先散在命令里，**没有任何断言**——键名写错要等真机上前端才发现。
//! 现在载荷的形状由纯函数产出，这里断言它**逐字**等于 fixture 里的形状；
//! 前端那边（`src/api/__tests__/article.test.ts`）读**同一个文件**。
//!
//! **红的方向**：改 fixture → **两边同时红**；
//! 改 Rust 实现 → **Rust 侧先红**，改完 fixture 前端侧才跟着红。

use ip_desk_lib::commands::article::stream_chunk;
use ip_desk_lib::commands::rewrite::{
    variant_chunk, variant_ready, JOB_REWRITE, VARIANT_EVENT, VARIANT_READY_EVENT,
};
use ip_desk_lib::domain::platform::display_name;
use ip_desk_lib::models::{Platform, PlatformVariant};

const FIXTURE: &str = include_str!("fixtures/stream_contract.json");

fn fixture() -> serde_json::Value {
    serde_json::from_str(FIXTURE).expect("fixture 必须是合法 JSON")
}

/// 取 fixture 里的一个字符串值。**键名写进 panic 消息**。
///
/// 只说「应是字符串」的话，红了也不知道是**缺了哪个键**——
/// 将来加了第五个平台而忘了改 fixture，读者只能自己猜。
fn fixture_str<'a>(obj: &'a serde_json::Value, key: &str) -> &'a str {
    obj.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("fixture 里 {key} 缺失或不是字符串"))
}

#[test]
fn the_stream_chunk_matches_the_fixture() {
    let f = fixture();
    let got = serde_json::to_value(stream_chunk(11, Some(7), "正文片段", false))
        .expect("应能序列化");
    assert_eq!(got, f["streamChunk"], "正文流式载荷与契约不一致");
}

/// **`articleId` 为 `null` 的那条路径也要钉住**。
///
/// 生成过程中正文还没落库，`article_id` 就是 `None`——
/// serde 默认把它序列化成 `"articleId": null`（**键在场，值为 null**）。
///
/// **为什么钉这一档**：将来有人给它加
/// `#[serde(skip_serializing_if = "Option::is_none")]`，前端收到的就是
/// **键缺失**（`undefined`）而不是 `null`——
/// 前端类型写的是 `articleId: number | null`，
/// 判 `chunk.articleId === null` 会是 `false`，于是**走错分支**，
/// 而当时**没有任何测试会红**。
#[test]
fn the_stream_chunk_with_no_article_keeps_the_null_key() {
    let f = fixture();
    let got = serde_json::to_value(stream_chunk(11, None, "正文片段", false))
        .expect("应能序列化");
    // **键必须在场**：值是 `null` 与「键整个没有」是**两回事**。
    assert!(
        got.get("articleId").is_some(),
        "articleId 键必须在场，值才轮得到是 null"
    );
    assert_eq!(
        got["articleId"],
        serde_json::Value::Null,
        "articleId 为 null 时必须序列化成 null 而不是别的值"
    );
    assert_eq!(
        got, f["streamChunkNull"],
        "正文流式载荷（文章未落库）与契约不一致"
    );
}

#[test]
fn the_variant_chunk_matches_the_fixture() {
    let f = fixture();
    let got = serde_json::to_value(variant_chunk(12, 7, Platform::Wechat, "片段", false))
        .expect("应能序列化");
    assert_eq!(got, f["variantChunk"], "平台版本流式载荷与契约不一致");
}

#[test]
fn the_variant_ready_matches_the_fixture() {
    let f = fixture();
    let v = PlatformVariant {
        platform: Platform::Wechat,
        title: "标题".into(),
        content_md: "正文".into(),
        word_count: 2,
        created_at: "2026-12-14 10:00:00".into(),
    };
    let got = serde_json::to_value(variant_ready(12, 7, Platform::Wechat, v))
        .expect("应能序列化");
    assert_eq!(got, f["variantReady"], "平台版本回执与契约不一致");
}

#[test]
fn the_event_names_match_the_fixture() {
    let f = fixture();
    let events = &f["events"];
    assert_eq!(VARIANT_EVENT, fixture_str(events, "variant"));
    assert_eq!(VARIANT_READY_EVENT, fixture_str(events, "variantReady"));
    assert_eq!(
        ip_desk_lib::commands::article::STREAM_EVENT,
        fixture_str(events, "stream")
    );
    assert_eq!(
        JOB_REWRITE,
        fixture_str(events, "rewriteJob"),
        "平台改写的进度 job 名与契约不一致"
    );
}

/// 平台的中文显示名**两端各写了一份**（Rust 的 `display_name` 与
/// 前端的 `PLATFORM_LABELS`），各改一处不会互相报错——这里对着 fixture 钉住。
#[test]
fn the_platform_display_names_match_the_fixture() {
    let f = fixture();
    for p in Platform::ALL {
        let key = p.as_str();
        assert_eq!(
            display_name(p),
            fixture_str(&f["platformLabels"], key),
            "平台 {key} 的显示名与契约不一致"
        );
    }
}

/// **平台的顺序也是契约**：界面上的四个 tab 就是这个顺序。
///
/// **为什么不能靠 `platformLabels` 的键序**：JSON 对象的键序
/// **两侧不一样**——Rust 侧 `serde_json` 的 `Map` 默认是 `BTreeMap`
/// （**字母序**），JS 侧 `JSON.parse` 是**插入序**。
/// 拿对象键序当顺序，两边**根本对不上**，等于没钉。
///
/// 所以顺序单独用**数组**这一份数据来钉。
#[test]
fn the_platform_order_matches_the_fixture() {
    let f = fixture();
    let got: Vec<&str> = Platform::ALL.iter().map(|p| p.as_str()).collect();
    let want: Vec<&str> = f["platformOrder"]
        .as_array()
        .expect("fixture 的 platformOrder 必须是数组")
        .iter()
        .map(|v| {
            v.as_str()
                .unwrap_or_else(|| panic!("fixture 的 platformOrder 里有一项不是字符串"))
        })
        .collect();
    assert_eq!(got, want, "平台的顺序与契约不一致");
}
```

- [x] **Step 3：前端侧加常量（`src/api/article.ts`）**

**契约的前端那一半需要先有这几个常量**，所以它们在本任务就加
（Task 9 直接用，不重复定义）：

```ts
/** 平台版本的流式分片事件名。与后端 `commands::rewrite::VARIANT_EVENT` 一致。 */
export const VARIANT_EVENT = 'task://variant'

/** 平台版本完成的回执事件名。与后端 `commands::rewrite::VARIANT_READY_EVENT` 一致。 */
export const VARIANT_READY_EVENT = 'task://variant_ready'

/**
 * 平台改写的进度事件 job 名。与后端 `commands::rewrite::JOB_REWRITE` 一致。
 *
 * **与 `GENERATE_JOB` 分开**：两条流程**可以同时在跑**
 * （平台改写写的是 `article.variants` 那一列，不碰正文），
 * 前端要靠 job 名把两条流程的进度分开。
 */
export const REWRITE_JOB = 'rewrite_article'
```

- [x] **Step 4：前端侧的契约测试**

`src/api/__tests__/article.test.ts` 里加两处。

**第一处：顶部的 import。** `node:fs` 是**新开的一行**
（放在 `vitest` 那行之前）：

```ts
import { readFileSync } from 'node:fs'
import { describe, expect, it, vi } from 'vitest'
```

> **不要 import `node:path`**：路径改成 cwd 无关的写法之后
> `resolve` 就不用了——留着会触发 `noUnusedLocals`（编译不过）。

`../article` 那个 import 块**把三个新名字加进去**
（`REWRITE_JOB` / `VARIANT_EVENT` / `VARIANT_READY_EVENT`），
`../../types/models` 那一行是**新开的**：

```ts
import {
  cancelGenerate,
  generateArticle,
  GENERATE_JOB,
  getArticle,
  listArticles,
  parseQualityReport,
  READY_EVENT,
  regenerateSection,
  REWRITE_JOB,
  saveDraft,
  STREAM_EVENT,
  VARIANT_EVENT,
  VARIANT_READY_EVENT,
} from '../article'
import {
  PLATFORM_LABELS,
  type Platform,
  type StreamChunk,
  type VariantChunk,
  type VariantReady,
} from '../../types/models'
```

> **`type StreamChunk` / `type VariantChunk` / `type VariantReady` 是契约链的一环**：
> 下面三条期望值要用它们标注类型——
> 不标注的话字面量是**裸对象**，Rust 改了字段名、前端类型没改，
> **没有任何测试会红**（详见下面「期望值必须标注 TS 接口类型」那段注释）。

**第二处：文件末尾追加契约那一段。**

```ts
/**
 * 跨语言流式载荷契约。
 *
 * **这份 fixture 是 Rust 与前端共用的**（`src-tauri/tests/fixtures/stream_contract.json`）：
 * 后端那几个纯函数（`stream_chunk` / `variant_chunk` / `variant_ready`）的输出
 * 逐字等于它，前端这边对着**同一个文件**断言。
 *
 * **红的方向**：改 fixture → **两边同时红**；
 * 改 Rust 实现 → **Rust 侧先红**，改完 fixture 前端侧才跟着红。
 */

/**
 * **路径不依赖 `process.cwd()`**。
 *
 * 用 `process.cwd()` 的话，从别的目录跑测试会**整个文件加载失败**，
 * 报错只说「fixture 不见了」，不会说「你跑错目录了」。
 * `import.meta.url` 是**这个测试文件自己的位置**，与 cwd 无关。
 */
const CONTRACT_PATH = new URL(
  '../../../src-tauri/tests/fixtures/stream_contract.json',
  import.meta.url,
)

const contract = JSON.parse(readFileSync(CONTRACT_PATH, 'utf-8')) as {
  events: { stream: string; variant: string; variantReady: string; rewriteJob: string }
  platformLabels: Record<Platform, string>
  /**
   * 平台的**顺序**（界面上的四个 tab）。
   *
   * **前端那一半留给 Task 9**——Task 9 才有 `PLATFORMS` 这个常量，
   * 由它对着这一份数组断言。这里先把形状写出来，不做断言。
   */
  platformOrder: Platform[]
  streamChunk: StreamChunk
  streamChunkNull: StreamChunk
  variantChunk: VariantChunk
  variantReady: VariantReady
}

/**
 * **期望值必须标注 TS 接口类型**——这是契约链的一环。
 *
 * 标注之后：Rust 改字段名 → fixture 跟着改 → 前端字面量跟着改成新名字 →
 * **编译不过**（新名字不在 `StreamChunk` 里）→ 逼着人去改 `src/types/models.ts`。
 * 不标注的话，字面量是裸对象，改起来毫无阻力——
 * 于是「Rust 改了、前端类型没改」这条断链**没有任何测试是红的**。
 */
const EXPECTED_STREAM_CHUNK: StreamChunk = {
  taskId: 11,
  articleId: 7,
  delta: '正文片段',
  done: false,
}

const EXPECTED_VARIANT_CHUNK: VariantChunk = {
  taskId: 12,
  articleId: 7,
  platform: 'wechat',
  delta: '片段',
  done: false,
}

const EXPECTED_VARIANT_READY: VariantReady = {
  taskId: 12,
  articleId: 7,
  platform: 'wechat',
  variant: {
    platform: 'wechat',
    title: '标题',
    contentMd: '正文',
    wordCount: 2,
    createdAt: '2026-12-14 10:00:00',
  },
}

describe('跨语言流式载荷契约', () => {
  it('前端的事件名与 Rust 侧一致', () => {
    expect(STREAM_EVENT).toBe(contract.events.stream)
    expect(VARIANT_EVENT).toBe(contract.events.variant)
    expect(VARIANT_READY_EVENT).toBe(contract.events.variantReady)
    expect(REWRITE_JOB).toBe(contract.events.rewriteJob)
  })

  it('平台的中文显示名与 Rust 侧一致', () => {
    // 平台显示名**两端各写了一份**（这里的 `PLATFORM_LABELS` 与后端的
    // `domain::platform::display_name`），各改一处不会互相报错——
    // 这里对着同一份 fixture 钉住。
    for (const p of Object.keys(contract.platformLabels) as Platform[]) {
      expect(PLATFORM_LABELS[p]).toBe(contract.platformLabels[p])
    }
  })

  it('正文分片的形状与契约 fixture 一致（Rust 侧对着同一份 fixture 断言）', () => {
    expect(contract.streamChunk).toEqual(EXPECTED_STREAM_CHUNK)
  })

  it('平台版本分片的形状与契约 fixture 一致（Rust 侧对着同一份 fixture 断言）', () => {
    expect(contract.variantChunk).toEqual(EXPECTED_VARIANT_CHUNK)
  })

  it('平台版本回执的形状与契约 fixture 一致（Rust 侧对着同一份 fixture 断言）', () => {
    expect(contract.variantReady).toEqual(EXPECTED_VARIANT_READY)
  })

  /**
   * **`articleId` 为 `null` 的那条路径也要钉住**。
   *
   * 生成过程中正文还没落库，后端发的是 `"articleId": null`
   * （**键在场，值为 null**）。
   *
   * **为什么钉这一档**：将来后端给它加
   * `#[serde(skip_serializing_if = "Option::is_none")]`，前端收到的就是
   * **键缺失**（`undefined`）而不是 `null`——
   * 前端类型写的是 `articleId: number | null`，
   * 判 `chunk.articleId === null` 会是 `false`，于是**走错分支**，
   * 而当时**没有任何测试会红**。
   */
  it('文章未落库时 articleId 是 null（键在场，不是缺键）', () => {
    const expected: StreamChunk = {
      taskId: 11,
      articleId: null,
      delta: '正文片段',
      done: false,
    }
    expect(contract.streamChunkNull).toEqual(expected)
    // **键必须在场**：`toEqual` 分得清「值为 null」与「键缺失」，
    // 但这里再点一次，免得将来有人把断言改成 `toMatchObject` 就丢了这条。
    expect(Object.keys(contract.streamChunkNull)).toContain('articleId')
  })
})
```

（`STREAM_EVENT` 从 `../article` 导入——**该文件里已经 import 了它**，
按那个文件的现成写法改，别重复 import 同一个模块。）

> **合并到已有的 import 块里**：那个文件顶部已经有
> `import { describe, expect, it, vi } from 'vitest'` 与
> `import { …, STREAM_EVENT } from '../article'`——
> **把新名字加进那两行里**，不要另起一行 import 同一个模块
> （同一个模块 import 两次会报「重复标识符」）。
> `PLATFORM_LABELS` 与 `type Platform` 从 `../../types/models` 导入——
> 那个文件是**新开的一行**（该测试文件目前还没 import 过它）。

> **`node:fs` 需要 `@types/node`**：仓库原先**没装**它，
> `pnpm exec vue-tsc --noEmit` 会报
> `TS2591: Cannot find name 'node:fs'`。
> 所以本任务顺带 `pnpm add -D @types/node`，
> 并把 `tsconfig.json` 的 `types` 改成 `["vitest/globals", "node"]`。

- [x] **Step 5：门禁 + 提交**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
pnpm test
pnpm exec vue-tsc --noEmit
```

> **`vue-tsc` 也是本任务的门禁**（复审修订之后）：
> 契约链有一段被挪到了**编译期**（前端期望值标注 TS 接口类型）——
> 那一段的红**是编译错误**，只有 `vue-tsc` 才看得见。

**变异验证**（三条都要做，每条都是「改了行为 → 对应测试红 → `cp` 备份还原 → 绿」）：

1. 把 `variant_chunk` 里的 `platform: platform` 写死成 `platform: Platform::Zhihu` →
   fixture 里期望的是 `"platform": "wechat"` → `the_variant_chunk_matches_the_fixture` 必须红。
2. 把 `stream_chunk` 里的 `done` 写死成 `true` → fixture 里期望的是 `"done": false` →
   `the_stream_chunk_matches_the_fixture` 必须红。
3. 把 `stream_chunk` 里的 `delta` 写成 `String::new()` → fixture 里期望的是
   `"delta": "正文片段"` → `the_stream_chunk_matches_the_fixture` 必须红。

> **不许拿「改字段名」「删字段」当变异**：那会**编译不过**——
> 门禁要的是「测试变红」，不是「构建失败」。

**跨语言那一半的验证**（**必须做**，这是本任务的意义）：
改 fixture 里的 `"delta": "片段"` 成 `"delta": "别的"` →
**Rust 侧那条测试必须红** → 还原 fixture → 绿。

```bash
git add src-tauri/tests/fixtures/stream_contract.json src-tauri/tests/stream_contract.rs \
        src/api/article.ts src/api/__tests__/article.test.ts \
        package.json pnpm-lock.yaml tsconfig.json
git commit -m "test(contract): 流式载荷的跨语言契约 fixture"
```

> **`git add` 要带上 `src/api/article.ts`**：Step 3 改了它
> （加了三个常量），漏了它的话**前端那两个常量就进不了仓库**——
> Task 9 直接用它们，缺了就编译不过。

### Task 8 复审后的修订（1 必须改 + 6 建议 + 1 追加）

复审挑出 1 项必须改与 6 项建议，全部成立。本节逐条记下**做了什么**与**为什么**。

#### 【必须改】M1：契约链断在 TypeScript 接口那一头

**原来的断链**：三方被钉住的是「Rust 函数输出 ≡ fixture ≡ 前端字面量」，
但前端真正消费载荷形状的类型（`src/types/models.ts` 的
`StreamChunk` / `VariantChunk` / `VariantReady`）**在链外**——
三个期望字面量是**无类型标注的裸对象**，`contract.streamChunk` 又被 cast 成
`Record<string, unknown>`。

**这条断链能怎么被利用**（复审实测过）：

1. Rust 把 `StreamChunk.delta` 改名成 `text`；
2. `the_stream_chunk_matches_the_fixture` 红 → 改 fixture → 前端那条红 → 改前端字面量 → **全绿**；
3. 但 `src/types/models.ts` 的 `delta: string` 没改 →
   Task 9 里 `chunk.delta` 编译通过、运行时是 `undefined` →
   前端拼出来的正文是 `undefined`；
4. **没有任何一条测试是红的**——而这正是 S3 复审登记的原始技术债。

**改法**：把三条期望字面量**提成带 TS 接口类型的常量**
（`EXPECTED_STREAM_CHUNK` / `EXPECTED_VARIANT_CHUNK` / `EXPECTED_VARIANT_READY`），
`contract` 的类型也从 `Record<string, unknown>` 换成真正的接口。

**为什么这样就补上了**：标注之后，Rust 改字段名 → fixture 跟着改 →
前端字面量跟着改成新名字 → **编译不过**（新名字不在接口里）→
逼着人去改 `src/types/models.ts`。
链的这一段从**运行期**挪到了**编译期**。

#### 建议 2：fixture 路径不再依赖 `process.cwd()`

复审**实测**过：从别的 cwd 跑 vitest 时，整个测试文件**加载失败**（0 tests），
报错是 `ENOENT: ... stream_contract.json`——
读者只看到「fixture 不见了」，想不到「是不是跑错目录了」。

**改法**：`CONTRACT_PATH` 改成
`new URL('../../../src-tauri/tests/fixtures/stream_contract.json', import.meta.url)`。
`import.meta.url` 是**这个测试文件自己的位置**，与 cwd 无关。
`node:path` 的 import 随之删掉（`resolve` 不再用了，留着触发 `noUnusedLocals`）。

**实测**：换掉之后从另一个 cwd 跑，那 23 条全绿。

#### 建议 3：Rust 侧的 panic 消息带上键名

原来那些 `.expect("应是字符串")`：键不存在时是 `Value::Null` → `as_str()` 返回 `None` →
panic 只有一句「应是字符串」，**没有键名**。
将来加了第五个平台而忘了改 fixture，测试会红，但红在哪要靠猜。

**改法**：抽一个 `fixture_str(obj, key)` 辅助函数，
panic 消息里写进键名（`fixture 里 {key} 缺失或不是字符串`）。
`events` 与 `platformLabels` 两段都改用它。

#### 建议 4：「改一边，另一边就红」这句说得比事实满

**实测的真实行为**：

- **改 fixture** → **两边都红**；
- **改 Rust 生产代码** → **只有 Rust 侧红**（前端看不见 Rust），
  要等 fixture 跟着改，前端才红。

所以那句话严格说是**经由 fixture 中转**才成立。
两个源文件的顶部注释与计划书里的三处叙述都改成一句实话：

> 改 fixture → **两边同时红**；改 Rust 实现 → **Rust 侧先红**，改完 fixture 前端侧才跟着红。

#### 建议 5：三条用例名里的「与 Rust 侧一致」是误导

那三条断言里**没有任何一步跟 Rust 说话**——比的是「fixture == 一段字面量」。
它们**不是自证**（改 fixture 的一个值，前端这条立刻红），
作用是「前端这一侧也钉一份期望值」——
正是这份拷贝让 fixture 的改动在前端可见。**但名字撒谎**。

**改法**：三条用例名改成实话——
「……的形状与契约 fixture 一致（Rust 侧对着同一份 fixture 断言）」。

#### 建议 6：`@types/node` 的 major 与运行时不匹配

本机 Node 是 **v22.13.1**，上一轮装的是 `@types/node@^26.6.12`。
@types/node 26 描述的是 Node 26 的 API 面，会让**运行时不存在的 API 也能通过类型检查**。

**改法**：`pnpm add -D @types/node@^22`，与实际运行的 Node major 对齐。

> 复审已确认：加 `"node"` 到 `tsconfig.json` 的 `types` **没法收窄**
> （`/// <reference types="node" />` 也会把 @types/node 的全局声明铺到整个 program），
> 当前 `src/` 里除新测试读 fixture 外**没有任何 node 全局用法**，
> 仓库也**没有 eslint/prettier 配置**，风险为零。

#### 建议 7：`articleId` 的 `null` 分支没有被契约钉住

fixture 用 `7`（为了固定键的形状），于是 `stream_chunk(task_id, None, ...)` 这条**真实路径**
（生成中还没落库）一条断言都没有。

**风险**：`StreamChunk.article_id` 是 `Option<i64>`，
serde 默认把 `None` 序列化成 `"articleId": null`——
但如果将来有人给它加 `#[serde(skip_serializing_if = "Option::is_none")]`，前端收到的就是**键缺失**
（`undefined`），而 `src/types/models.ts` 的类型写的是 `articleId: number | null`，
Task 9 里 `chunk.articleId === null` 会是 `false` → 走错分支，**没有任何测试会红**。

**改法**（fixture 与两侧测试都加）：

1. fixture 加一个键 `streamChunkNull`（`"articleId": null`，**键在场**）；
2. Rust 侧加一条测试 `the_stream_chunk_with_no_article_keeps_the_null_key`：
   序列化结果必须**逐字**等于 fixture 的 `streamChunkNull`，
   且 `articleId` **键必须在场**；
3. 前端侧加一条测试：`contract.streamChunkNull` 等于
   `{ taskId: 11, articleId: null, delta: '正文片段', done: false }`，
   **同样标注成 `StreamChunk` 类型**（`articleId: null` 在类型里是合法的）。

#### 追加项：平台的**顺序**也要钉住

Task 9 会加前端第三份平台清单 `PLATFORMS: Platform[]`，
而它的**顺序就是界面上的顺序**（创作台的四个 tab）。

**为什么不能靠 `platformLabels` 的键序**：fixture 里 `platformLabels` 是 **JSON 对象**——
**对象键序不能用来钉顺序**：Rust 侧 `serde_json` 的 `Map` 默认是 `BTreeMap`（**字母序**），
JS 侧 `JSON.parse` 是**插入序**——两边根本不一样。

**改法**：

1. fixture 加一个**数组**键 `platformOrder`：
   `["wechat", "xiaohongshu", "zhihu", "toutiao"]`；
2. Rust 侧加一条测试 `the_platform_order_matches_the_fixture`：
   `Platform::ALL` 逐个 `as_str()` 得到的序列**必须**等于 fixture 的 `platformOrder`
   （「加第五个平台而忘了改 fixture」会红）；
3. **前端那一半留给 Task 9**（Task 9 才有 `PLATFORMS` 这个常量）——
   本轮**不**动 `src/api/article.ts` 加 `PLATFORMS`。

#### 本轮的变异验证

| # | 变异 | 期望红在 |
|---|---|---|
| ① | `src/types/models.ts` 里把 `StreamChunk` 的 `delta` 改成 `text` | **`vue-tsc`**（`EXPECTED_STREAM_CHUNK` 缺 `delta`）——**证明 TS 接口入了链** |
| ② | 前端 `EXPECTED_STREAM_CHUNK` 里的 `delta` 改成 `text` | **`vue-tsc`**（`text` 不在 `StreamChunk` 里）——**证明字面量受接口约束** |
| ③ | fixture 里 `variantChunk.delta` 的值改成别的 | **Rust 测试** + **前端测试**——跨语言那一半仍然成立 |
| ④ | fixture 里删掉 `platformOrder` | **Rust 测试**（平台顺序那条） |
| ⑤ | Rust 里给 `StreamChunk` 加 `#[serde(skip_serializing_if = "Option::is_none")]` | **Rust 测试**（`articleId: null` 那条）——证明 null 分支被钉住了 |

> **①② 的红是**编译期**的红**（`vue-tsc` 退出码非 0）——
> 这正是 M1 修复的意义（把契约链的一段挪到编译期），**不是**「变异做得不好」。
> 计划书里那句「不许拿改字段名当变异：那会编译不过」
> 针对的是**运行时断言型**的护栏；M1 新加的是**类型型**的护栏，
> 它的红**本来就该是编译错误**。

---

## Task 9：前端 API 层 + 平台版本的 store

**Files:**
- Modify: `src/api/article.ts`（4 个命令封装 + `PLATFORMS`）
- Create: `src/stores/variant.ts`
- Create: `src/stores/__tests__/variant.test.ts`
- Test: `src/api/__tests__/article.test.ts`

**本任务对计划的三处偏离**（都与仓库现状对齐，不改产品决定）：

1. **`PLATFORMS` 放在 `REWRITE_JOB` 之后**（不是 `GENERATE_JOB` 下面）——
   Task 8 已把三个事件名常量插在 `GENERATE_JOB` 下面，
   插进去会把它们拆开。详见 Step 2。
2. **`src/api/__tests__/article.test.ts` 的 import 合并进已有的块**——
   该文件本来就有**一个** `from '../article'` 的 import 块，
   另起一行 import 同一个模块不符合仓库写法。详见 Step 6。
3. **平台顺序的前端那一半（Task 8 遗留）在本任务 Step 6 做**——
   加一条 `expect(PLATFORMS).toEqual(contract.platformOrder)`。
   详见 Step 6。

**背景**：Task 7 把后端的 4 个命令与 2 条事件做出来了，Task 8 钉住了载荷的形状。
这一任务把**前端那一半**接上：api 封装 + 状态管理。

**为什么单独一个 store，不塞进 `src/stores/article.ts`**：

1. `src/stores/article.ts` 已经有 **930 行**，平台版本那一摊再加进去就 1700 行上下；
2. 平台版本写的是 `article.variants` 那一列，**不碰正文**——
   它与整篇生成**可以同时在跑**（用户可以一边生成正文、一边改写平台版）；
3. 正文那条通道的事件名是 `task://stream`，平台版本是 `task://variant`——
   **两条流程必须分开**，共用一个 store 迟早有人把两个 handler 混在一起。

**两个入口的区别**（产品决定「按需生成 + 缓存复用」）：

| 入口 | 有缓存时 | 没缓存时 |
|---|---|---|
| `openPlatform`（切到那个 tab 时） | **直接复用，不调模型** | 调模型 |
| `regenerate`（点「重新生成」） | **照样调模型** | 调模型 |

> **⚠ 验收条目：「再点同一平台不重复调模型」没有后端保险丝。**
>
> 复用**全靠前端**：切到那个 tab 时先调 `get_variants`，
> 读得到就复用、读不到才调 `rewrite_article`。
> **后端那一侧没有任何「已经有这一版就别再调模型」的兜底**——
> 前端漏掉那一次 `get_variants`（或者状态没刷新），
> `rewrite_article` 就会**再烧一次模型请求、重复消耗一次每日配额**。
>
> **前端这一侧已经补了门禁**（本任务返工时加的）：
> store 里新增 `loadedArticleId`（**只有列表真读到**才置上）与在途请求追踪，
> `openPlatform` 会**等在途的那一次列表**再判缓存；
> 列表没读到就**不调模型**（宁可让用户再点一次，也不白烧一次请求）。
>
> **但后端仍然没有保险丝**——所以验收时**还是要专门看这一条**：
> 连续点同一个平台两次，第二次**不许**发出第二次模型请求。
> 若前端那一步被改漏了，这条会**静默失效**——
> 界面看着「没重复生成」，配额却已经扣了两次。

- [x] **Step 1：`src/api/article.ts` 加类型导入**

把文件顶部的类型导入改成（**加两个类型，其余照旧**）：

```ts
import type {
  Article,
  ArticleReady,
  Platform,
  PlatformVariant,
  QualityReport,
  StreamChunk,
  TaskRun,
} from '../types/models'
```

- [x] **Step 2：`src/api/article.ts` 加 `PLATFORMS`**

**放 `REWRITE_JOB` 之后**（常量块的末尾）。

> **⚠ 偏离原计划**：原计划写的是「在 `GENERATE_JOB` 常量下面加」。
> 但 Task 8 已经在 `GENERATE_JOB` 下面加了
> `VARIANT_EVENT` / `VARIANT_READY_EVENT` / `REWRITE_JOB` 三个**事件名**常量——
> 插到 `GENERATE_JOB` 与 `VARIANT_EVENT` 之间会把那三个事件名常量**拆开**。
> 所以放在 `REWRITE_JOB` 之后（常量块末尾）。

```ts
/**
 * 四个发布平台。
 *
 * **顺序即界面上的顺序**：创作台的「平台版本」卡片按这个顺序排四个 tab。
 * 后端的 `Platform::ALL` 是同一个顺序（`src-tauri/src/models.rs`）。
 *
 * **`as const`**：导出的是**只读**的元组，导出后谁也改不了它。
 * 之前写成 `Platform[]` 的话，拿到这个数组的人 `push` 一下就改了全局状态。
 */
export const PLATFORMS = ['wechat', 'xiaohongshu', 'zhihu', 'toutiao'] as const
```

- [x] **Step 3：`src/api/article.ts` 加 4 个命令封装**

在 `cancelGenerate` 之后加：

```ts
/**
 * 读某篇文章已缓存的平台版本。
 *
 * **参数名是 camelCase**：Rust 侧形参是 `article_id`，
 * tauri-macros 默认 `argument_case = ArgumentCase::Camel`，
 * 所以这里必须传 `articleId`——传 `article_id` 会得到
 * "missing required key"（运行期才炸，编译期看不出来）。
 */
export const listVariants = (articleId: number) =>
  invokeApi<PlatformVariant[]>('get_variants', { articleId })

/**
 * 发起平台改写。**立刻返回**任务记录，改写在后台流式产出。
 *
 * **改写依据是库里那篇的正文**，不是编辑框里未保存的草稿——
 * 未保存的草稿随时可能被丢掉，拿它去调模型等于白花钱。
 */
export const rewriteArticle = (articleId: number, platform: Platform) =>
  invokeApi<TaskRun>('rewrite_article', { articleId, platform })

/**
 * 导出的结果：**写成功了**，还是**用户取消了**。
 *
 * **取消不是错误**：用户点保存对话框的「取消」是正常操作，
 * 弹一条红色的「导出失败」会让用户以为出了故障。
 */
export type ExportOutcome =
  | { kind: 'saved'; path: string }
  | { kind: 'cancelled' }

/**
 * 导出某个平台的版本为 `.md` 文件。
 *
 * **后端在用户取消保存对话框时返回 `null`**——
 * 那是「取消」，不是失败。这里把它翻译成 `{ kind: 'cancelled' }`，
 * 与真正的失败（抛错）分开。
 */
export const exportArticle = async (
  articleId: number,
  platform: Platform,
): Promise<ExportOutcome> => {
  const path = await invokeApi<string | null>('export_article', { articleId, platform })
  // **宽松等号**：后端回 `null`（取消）——但万一 IPC 那层哪天回 `undefined`，
  // 严格等号会**静默**走进 `saved` 分支，界面弹一句「已导出 Markdown 文件」
  // 而文件根本没写出去——那是**撒谎的成功提示**，最坏的失败形态。
  // `== null` 一次兜住 `null` 与 `undefined`，代价为零。
  return path == null ? { kind: 'cancelled' } : { kind: 'saved', path }
}

/**
 * 把文本复制到系统剪贴板。
 *
 * **Rust 侧返回 `()`，序列化成 JSON 就是 `null`**——直接透传的话，
 * 调用方拿到的是 `null`，与「调用失败」撞在一起，分不清
 * 「复制成功了」和「复制失败了」。这里包一层：成功返回 `true`。
 */
export const copyToClipboard = async (text: string): Promise<boolean> => {
  await invokeApi<null>('copy_to_clipboard', { text })
  return true
}
```

- [x] **Step 4：写 `src/stores/variant.ts`**

创建 `src/stores/variant.ts`：

```ts
import { defineStore } from 'pinia'
import { computed, onScopeDispose, ref } from 'vue'
import {
  copyToClipboard,
  exportArticle,
  listVariants,
  REWRITE_JOB,
  rewriteArticle,
  VARIANT_EVENT,
  VARIANT_READY_EVENT,
} from '../api/article'
import { PROGRESS_EVENT } from '../api/material'
import { onEvent } from '../api/events'
import { toastError, toastInfo, toastSuccess, withToast } from '../api/client'
import type {
  Platform,
  PlatformVariant,
  Progress,
  VariantChunk,
  VariantReady,
} from '../types/models'

/**
 * 「早到事件」缓冲的上限。
 *
 * 缓冲只用来应对「终态先于 invoke 返回」那一种竞态，用完即可丢。
 * 应用长时间开着时它会一直涨，所以留个上限。
 */
const EARLY_EVENTS_MAX = 64

/**
 * 平台改写失败时的兜底文案。
 *
 * **错误文案**：冒号用半角「: 」，一条消息里不许两种冒号并存。
 * 这一句**不带原因**（原因在任务行里，去任务中心看），所以它没有冒号。
 */
const REWRITE_FAILED = '平台改写失败，详情见任务中心'

/**
 * 后端在「任务行没写进去」时给终态进度加的后缀。
 *
 * **这个后缀必须留着**：它说明**任务行没写进去** → 任务中心里**没有**详情
 * → **不许**说「详情见任务中心」。
 */
const TASK_RESULT_NOT_SAVED = '任务结果未能写入数据库'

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
 * 把终态进度里的文案变成创作台上的错误文案。
 *
 * **统一口径：后端给的中文原文一律原样保留**（含「（任务结果未能写入数据库）」这类后缀）。
 *
 * **只有一种例外**：不带后缀的「平台改写失败」——那种情况下任务行**写进去了**，
 * 失败详情在任务行里（任务中心看），所以补一句「详情见任务中心」。
 */
function failureText(msg: string): string {
  if (!hasChinese(msg)) return REWRITE_FAILED
  // 带「结果没记上」的后缀 → 任务行**没**写进去 → 任务中心里没有详情 →
  // **不许**说「详情见任务中心」。后端原文原样保留。
  if (msg.includes(TASK_RESULT_NOT_SAVED)) return msg
  // 不带后缀的「平台改写失败」：任务行写进去了 → 详情在任务中心。
  if (msg.includes('平台改写失败')) return REWRITE_FAILED
  return msg
}

export const useVariantStore = defineStore('variant', () => {
  /** 已缓存的平台版本。 */
  const variants = ref<PlatformVariant[]>([])
  /** 这些版本属于哪篇文章。`null` = 还没加载过。 */
  const articleId = ref<number | null>(null)
  /**
   * **列表读到的是哪篇文章**。`null` = 还没读到（或者读失败了）。
   *
   * **为什么不能拿 `articleId` 当「读到了」的凭据**：
   * `articleId` 是在**请求发出之前**就同步写下的，
   * 所以「正在读列表」与「列表已经读到了」在它身上分不开。
   * 分不开的代价是：列表请求还在飞的时候点某个平台，
   * 前端会拿**空列表**去判缓存 → 判成「没有缓存」→ **调模型**——
   * 而库里其实有那一版，用户白白多烧一次模型请求、多耗一次每日配额。
   */
  const loadedArticleId = ref<number | null>(null)
  /** 正在流式产出的正文。 */
  const streaming = ref('')
  /** 正在流式产出的版本属于哪篇文章。 */
  const streamingArticleId = ref<number | null>(null)
  /** 正在流式产出的版本属于哪个平台。 */
  const streamingPlatform = ref<Platform | null>(null)
  /** 正在进行的改写任务 id。`null` = 没在改写。 */
  const taskId = ref<number | null>(null)
  /** 最近一次失败的原因（中文）。 */
  const lastError = ref<string | null>(null)
  /** 已发起但还没拿到任务记录的改写次数。 */
  const pending = ref(0)

  /**
   * 是否正在改写。
   *
   * **两条流程各自一套**：整篇生成看 `article` store 的 `generating`，
   * 平台改写看这个——它们**可以同时在跑**（一个写 `content_md`，一个写 `variants`）。
   */
  const rewriting = computed(() => taskId.value !== null || pending.value > 0)

  /** 各事件的退订函数。 */
  let unlistenVariant: (() => void) | null = null
  let unlistenReady: (() => void) | null = null
  let unlistenProgress: (() => void) | null = null
  /**
   * **在途的订阅动作**。用来防止并发时重复订阅。
   *
   * 守卫「已经订上了没有」只看得到**上一次 await 之后**的状态：
   * 两个调用在同一个 tick 里进来时，两边都看到「还没订上」→ **各订一遍** →
   * 同一条分片被两个 handler 各拼一次（版本正文变成双份），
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
   * 后端 `rewrite_article` 的顺序是「建任务行 → 起后台任务 → 立刻返回任务记录」，
   * 所以回执完全可能**先于** invoke 的响应到达前端。
   * 这时还不知道自己的任务 id，回执只能先存着，等任务记录回来再认领。
   */
  const earlyReady = new Map<number, VariantReady>()
  /**
   * **早到的失败**：invoke 还没回来，终态进度就到了。
   *
   * 后端的失败路径**只发终态进度、不发完成回执**（失败详情在任务行里），
   * 所以这条进度是失败时**唯一**的状态收敛点——丢掉它就永远转圈。
   */
  const earlyFailed = new Map<number, string>()
  /**
   * **早到的流式分片**：invoke 还没回来，分片就到了。
   *
   * invoke 返回之前前端**还不知道任务 id**，
   * 于是 `onChunk` 那三个过滤条件（任务 id / 文章 id / 平台）一个都对不上——
   * 分片被**整段丢掉**，流式预览缺一截开头。
   *
   * 所以在还不知道任务 id 的时候，先按任务 id 把分片存着，
   * 等任务 id 回来再按任务 id 认领。
   */
  const earlyChunks = new Map<number, string>()
  /**
   * **作废的任务 id**：在飞的那次改写一律作废。
   *
   * **两种作废理由**：
   * - **正文改了**（`invalidate()`）：那一版是按**保存前**的正文生成的，
   *   并进列表的话，用户会把它当成「当前正文的那一版」，复制出去就是过期稿；
   * - **文章被关掉了**（`reset()`）：那一版属于一篇用户已经不看的东西。
   *
   * 两种情况下它的回执到了都**静默丢弃**（不并进列表）。
   */
  const voidedTasks = new Map<number, boolean>()
  /**
   * **在途的那次改写已经作废，但任务 id 还没回来**。
   *
   * 任务 id 一到就把它记进 `voidedTasks`。
   */
  let voidedPending = false
  /**
   * **在途的列表请求**。用来防止并发时重复读列表。
   *
   * **只跟一份**：同时只关心当前这一篇的文章。
   * 同一篇文章的并发调用共用这一份 promise，
   * 不然两个调用各读一次列表，还可能各调一次模型。
   */
  let inflight: { id: number; p: Promise<void> } | null = null

  /**
   * 取某个平台已缓存的版本。**没有就是 `undefined`**——
   * 调用方要区分「有那一版」与「没有那一版」，不能用空串顶替。
   */
  function variantOf(platform: Platform): PlatformVariant | undefined {
    return variants.value.find((v) => v.platform === platform)
  }

  /**
   * 把一个版本并进列表（**同平台覆盖旧版**，别的平台留着）。
   */
  function upsert(variant: PlatformVariant): void {
    variants.value = [
      ...variants.value.filter((v) => v.platform !== variant.platform),
      variant,
    ]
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
   * 处理一块流式分片。
   *
   * **只认自己那个任务**：别的事件（别的任务、别的页面）发来的片段不能拼进来。
   *
   * **还不知道任务 id 时先存着**：invoke 还没回来的那段窗口里，
   * 下面那三个过滤条件一个都对不上——直接丢会缺开头一截。
   */
  function onChunk(c: VariantChunk): void {
    // **终态分片不带正文**（`delta` 是空的、`done` 是 true）：
    // 它只说「流结束了」，真正的那一版由 `task://variant_ready` 送来。
    if (c.done) return
    // **还不知道任务 id**（invoke 还没回来）：先按任务 id 存着。
    // 这时候下面那三个过滤条件一个都对不上（任务 id、文章 id、平台都还没设好），
    // 分片会被**整段丢掉**——流式预览就缺了开头那一截。
    if (taskId.value === null) {
      remember(earlyChunks, c.taskId, (earlyChunks.get(c.taskId) ?? '') + c.delta)
      return
    }
    if (c.taskId !== taskId.value) return
    if (c.articleId !== streamingArticleId.value) return
    if (c.platform !== streamingPlatform.value) return
    streaming.value += c.delta
  }

  /**
   * 应用一份完成回执：那一版落进列表，流式正文清掉。
   *
   * **回执属于别的文章时不许落进当前列表**：改写期间用户可能切到另一篇，
   * 或者那一篇已经被关掉了。
   * 这时把版本摆到界面上，用户点「复制」复制到的是**另一篇**的稿子。
   *
   * 那份稿子**已经落库了**（后端写的），切回原文章就能看到。
   */
  function applyReady(ready: VariantReady): void {
    if (articleId.value === null || ready.articleId !== articleId.value) {
      // **这不是错误**：版本已经生成成功了，只是它属于另一篇文章（或那篇已被关掉）。
      // 所以用**中性**提示（不是红色错误条），也不用半角冒号。
      toastInfo('平台版本已在原文章下生成完成，切回原文章就能看到')
      return
    }
    upsert(ready.variant)
    streaming.value = ''
    streamingArticleId.value = null
    streamingPlatform.value = null
    lastError.value = null
  }

  /** 处理「平台版本已生成」回执。 */
  function onReady(ready: VariantReady): void {
    // **作废的那一版不并进列表**：正文已经改了，
    // 它按的是**旧正文**，并进来用户会当成「当前正文的那一版」。
    if (voidedTasks.has(ready.taskId)) {
      voidedTasks.delete(ready.taskId)
      return
    }
    if (ready.taskId !== taskId.value) {
      // **早到**：invoke 还没回来，回执就到了。
      // 只在「正在等任务 id」时才存着——不在等的时候收到的是别的任务的历史回执。
      if (pending.value > 0) {
        remember(earlyReady, ready.taskId, ready)
        return
      }
      // **迟到的回执**（那个任务早就收尾了）：它不会再被任何任务 id 认领。
      // 属于**别的文章**时给一句中性提示——版本确实生成好了，
      // 只是它落在另一篇下面，用户切回去就能看到。
      // **不许静默扔**：用户什么都不知道，只以为「点了没反应」。
      if (articleId.value !== null && ready.articleId !== articleId.value) {
        toastInfo('平台版本已在原文章下生成完成，切回原文章就能看到')
      }
      return
    }
    taskId.value = null
    // **成功回执到了 → 同任务 id 的失败记录作废**：
    // 后端成功时是「先发回执、再发终态进度」，两条事件会先后到。
    earlyFailed.delete(ready.taskId)
    applyReady(ready)
  }

  /**
   * 处理平台改写的进度事件。
   *
   * **只用它收尾**：失败的详情在**任务行**里（任务中心看），
   * 进度文案**本身不带错误详情**。
   *
   * **成功时这条事件会被忽略**：后端**先发完成回执、再发终态进度**，
   * 回执已经把 `taskId` 清成 `null` 了。
   * 于是「终态进度到达时任务 id 还在」= **这次没成**。
   */
  function onProgress(p: Progress): void {
    // **job 名从 api 层 import**（`REWRITE_JOB`），不在这里手抄：
    // 后端一改名，前端就会**静默丢掉所有终态进度**——
    // 永久转圈、没有任何报错，而所有测试照样全绿。
    if (p.job !== REWRITE_JOB) return
    if (!p.done) return
    if (p.taskId !== taskId.value) {
      // **不是自己那个任务**。
      //
      // 同一时刻只有一次改写在飞，于是这条终态进度只有两种来路：
      // - **成功那次的尾巴**：后端**先发完成回执、再发终态进度**，
      //   回执已经把这次收尾了；
      // - **早到的失败**：invoke 还没回来，终态进度就到了。
      if (pending.value > 0) {
        remember(earlyFailed, p.taskId, p.msg)
      }
      return
    }
    // **还没收到回执就收到终态进度 = 这次失败了**。
    taskId.value = null
    lastError.value = failureText(p.msg)
    streaming.value = ''
    streamingArticleId.value = null
    streamingPlatform.value = null
  }

  /**
   * 退订所有事件监听，并**复位状态**。
   *
   * 退订 = 这些任务的终态我永远收不到，所以必须复位：
   * 不清 `taskId` 的话，`rewriting` 会永久为 true——
   * 用户看到的转圈永远不消失，而且没有任何报错。
   */
  function stopListening(): void {
    listenGeneration += 1
    taskId.value = null
    streaming.value = ''
    streamingArticleId.value = null
    streamingPlatform.value = null
    // **缓冲里的回执也作废**：退订之后不会再有新的事件来认领它们。
    earlyReady.clear()
    earlyFailed.clear()
    earlyChunks.clear()
    voidedTasks.clear()
    voidedPending = false
    if (unlistenVariant) {
      unlistenVariant()
      unlistenVariant = null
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

  /**
   * 订阅三个事件。
   *
   * **用 `Promise.allSettled`，不是 `Promise.all`**：
   * `Promise.all` 里只要有一个 reject，另外两个**已经装上的订阅**的退订函数
   * 就被整个丢掉 → 它们继续活着，而退订函数仍是 `null` →
   * 下次再订一遍 → 现场好几个监听器，同一条事件被处理两遍。
   *
   * **订阅失败要抛出去**：调用方用 `withToast` 包着，会弹一句**中文**。
   * 静悄悄返回的话，用户点了「生成」界面毫无动静，像按钮坏了。
   */
  async function ensureListening(): Promise<boolean> {
    if (unlistenVariant && unlistenReady && unlistenProgress) return true
    if (!listening) {
      const gen = listenGeneration
      /**
       * **这一次订阅的身份**：失败时用它判断「缓存里装的还是不是我」。
       */
      let mine: Promise<boolean> | null = null
      mine = (async () => {
        const results = await Promise.allSettled([
          onEvent<VariantChunk>(VARIANT_EVENT, onChunk),
          onEvent<VariantReady>(VARIANT_READY_EVENT, onReady),
          onEvent<Progress>(PROGRESS_EVENT, onProgress),
        ])
        // 已经装上的那几个（`allSettled` 保序，与订阅顺序一致）。
        const unsubs = results.flatMap((r) => (r.status === 'fulfilled' ? [r.value] : []))
        // **先判「作废」**：退订发生在订阅 resolve 之前 → 这次订阅作废。
        if (gen !== listenGeneration) {
          for (const u of unsubs) u()
          if (listening === mine) listening = null
          return false
        }
        // **任一个订阅失败 → 把已经装上的那几个退掉**：
        // 半装着的监听器会把同一条事件处理两遍。
        if (results.some((r) => r.status === 'rejected')) {
          for (const u of unsubs) u()
          if (listening === mine) listening = null
          // **失败抛出去**：由调用方的 `withToast` 弹一句中文。
          throw new Error('无法订阅事件')
        }
        unlistenVariant = unsubs[0]
        unlistenReady = unsubs[1]
        unlistenProgress = unsubs[2]
        return true
      })()
      listening = mine
    }
    return await listening
  }

  /**
   * 读某篇文章已缓存的平台版本。
   *
   * **换文章就换列表空间**（先例见 `stores/material.ts` 的 `loadMaterials()`）：
   * 换文章时把版本列表、流式正文、任务 id **一起清空**。
   *
   * **清空要趁在请求之前**：请求失败时列表不会更新，旧行会一直赖着。
   *
   * **在途请求守卫**：快速切文章时，甲的请求比乙慢、甲的响应后到 →
   * 列表里是**甲**的版本，而界面在看**乙**。不看文章 id 的话，
   * 这个错位**没有任何报错**。
   *
   * **只有「真的读到了」才算缓存已知**：`loadedArticleId` 在读成功之后才置上。
   * 读失败时它保持 `null`——此时**不知道**库里有没有那一版，
   * `openPlatform` 就宁可不去调模型（见那里的守卫）。
   */
  async function loadVariants(id: number): Promise<void> {
    if (articleId.value !== id) {
      articleId.value = id
      // **这一篇的缓存状态是未知的**：还没读到列表。
      // 不置 `null` 的话，`openPlatform` 会拿**空列表**当「没有缓存」→ 白烧一次模型。
      loadedArticleId.value = null
      variants.value = []
      streaming.value = ''
      streamingArticleId.value = null
      streamingPlatform.value = null
      // **这次改写的归属作废**：它属于上一篇，继续转圈只会让用户
      // 以为当前这篇还在生成。迟到的分片也**拼不进**当前的正文
      // （`taskId` 已清空，分片只会进「早到分片」缓冲等着认领）。
      taskId.value = null
      lastError.value = null
    }
    const p = (async () => {
      const list = await withToast(listVariants(id), '平台版本列表')
      if (!list) return
      // **在途请求守卫**：晚到的旧响应会发现自己过期。
      if (articleId.value !== id) return
      // **逐个并进去，不整列覆盖**：请求发出之后才生成好的那一版
      // （从完成回执那条通道落进来的）不能被这一列**旧数据**抹掉。
      mergeVariants(list)
      // **读到了才算数**：从这一刻起，「有没有缓存」才有答案。
      loadedArticleId.value = id
    })()
    // **登记在途请求**：同一篇文章的并发调用共用这一份 promise，
    // 不然它们各读一次列表，还可能各调一次模型。
    inflight = { id, p }
    try {
      await p
    } finally {
      // **只注销自己那一条**：后来的请求不能被前一次误删。
      if (inflight && inflight.p === p) inflight = null
    }
  }

  /**
   * 把读回来的列表**并进**当前列表（**逐个并，不整列覆盖**）。
   *
   * **为什么不能整列覆盖**：列表请求发出之后，另一条通道（完成回执）
   * 可能又生成好了一版。整列覆盖会把那一版**抹掉**——
   * 用户看到的是「这一版没了」，而它明明已经落库了。
   *
   * **本地更新时不让旧数据盖回来**：两边的 `createdAt` 都是后端给的
   * （`%Y-%m-%d %H:%M:%S`，字典序即时间序），
   * 本地那份更新就不该被盖回旧的。
   */
  function mergeVariants(list: PlatformVariant[]): void {
    for (const v of list) {
      const local = variantOf(v.platform)
      if (local && local.createdAt > v.createdAt) continue
      upsert(v)
    }
  }

  /**
   * **正文改了，旧的平台版本就是过期稿**——把它们清掉。
   *
   * **什么时候调**：保存草稿成功后（后端 `save_draft` 也会清库里的那一列）。
   * 不清的话，界面显示的还是旧正文改出来的那几版，
   * 用户一点「复制」复制到的是**已经不对了**的稿子。
   *
   * **与 `reset()` 的区别**：
   * - `invalidate()` = 「正文变了，这一篇还在」→ 列表作废，
   *   在途的那一版按的是**旧正文**，**不要了** → **弹一句中性提示**
   *   （用户刚保存过，得知道那一版没了）；
   * - `reset()` = 「这篇文章被关掉了」→ 列表清空，
   *   在途的那一版**照样作废**（它属于一篇用户已经不看的东西）→
   *   **不弹提示**（正文没保存，只是文章被关掉了，提「那一版作废」是噪音）。
   *
   * **两者的 `articleId` 处理也不同**：
   * `invalidate()` 保持 `articleId` / `loadedArticleId` **不变**
   * （后端已经清空那一列，本地这份空列表是权威的：
   * 再去读一次也是空的，不如信本地这份）；
   * `reset()` 连 `articleId` / `loadedArticleId` 一起清（这篇文章没了）。
   */
  function invalidate(): void {
    variants.value = []
    streaming.value = ''
    streamingArticleId.value = null
    streamingPlatform.value = null
    lastError.value = null
    // **在途的改写也作废**：它按的是**保存前**的正文，
    // 生成出来也是过期稿——并进列表的话，用户会把它
    // 当成「当前正文的那一版」。
    const running = taskId.value
    if (running !== null) {
      // **任务 id 已经回来了**：记下它，回执到了不许并进列表。
      taskId.value = null
      remember(voidedTasks, running, true)
      toastInfo('正文已保存，那一版已作废')
    } else if (pending.value > 0) {
      // **任务 id 还没回来**：记一个「在途的那次已作废」，
      // 任务 id 一到就把它记进 `voidedTasks`。
      voidedPending = true
      toastInfo('正文已保存，那一版已作废')
    }
  }

  /**
   * **文章被关掉时**清空整张卡片。
   *
   * **什么时候调**：换人设、关掉文章——`art.current` 变成 `null` 的时候。
   * 不清的话，卡片继续显示上一篇（另一个人设）的稿子，
   * 用户点「复制」复制到的是**另一个人设那篇**的东西，且全程没有报错。
   *
   * **与 `invalidate()` 的区别**：
   * - `invalidate()` = 「正文变了，这一篇还在」→ 列表作废 +
   *   在途的那一版**不要了**（它按的是旧正文）→ **弹一句中性提示**；
   * - `reset()` = 「这篇文章被关掉了」→ 列表清空 +
   *   在途的那一版**照样作废**（它属于一篇用户已经不看的东西）→
   *   **不弹提示**（正文没保存，提「那一版作废」是噪音）。
   *
   * **为什么也要作废在途的那一版**：不作废的话 `rewriting` 恒为 true →
   * 卡片上的按钮永远禁用、头部一直摆「正在生成…版」，
   * 直到那个任务自己跑完（可能几分钟）。
   * 回执到了之后**静默丢弃**（不并进列表）：
   * invoke 先回来的话走 `voidedTasks` 那条分支被丢掉；
   * invoke 还没回来就到的那份回执停在 `earlyReady` 缓冲里，
   * 等任务 id 一到就被 `voidedPending` 那一支截住，同样不并进去。
   * 用户切回那篇时会从库里读到那一版（它已经落库了）。
   */
  function reset(): void {
    variants.value = []
    streaming.value = ''
    streamingArticleId.value = null
    streamingPlatform.value = null
    lastError.value = null
    articleId.value = null
    loadedArticleId.value = null
    // **在途的改写作废**（与 `invalidate()` 同一套处理，只是**不弹提示**）。
    const running = taskId.value
    if (running !== null) {
      // **任务 id 已经回来了**：记下它，回执到了不许并进列表。
      taskId.value = null
      remember(voidedTasks, running, true)
    } else if (pending.value > 0) {
      // **任务 id 还没回来**：记一个「在途的那次已作废」，
      // 任务 id 一到就把它记进 `voidedTasks`。
      voidedPending = true
    }
  }

  /**
   * 任务记录回来之后，先看有没有**早到**的事件。
   *
   * 有 → 这次改写**已经结束了**：不能再把它算成「正在改写」，
   * 否则转圈永远不消失，而且没有任何报错。
   *
   * @returns 是否已经提前收尾（是的话调用方不要再设 `taskId`）。
   */
  function consumeEarly(id: number): boolean {
    const ready = earlyReady.get(id)
    if (ready) {
      earlyReady.delete(id)
      // 成功回执到了 → 同任务 id 的失败记录作废。
      earlyFailed.delete(id)
      // **这一版已经完整了**：早到的分片用不上（正文由回执带来）。
      earlyChunks.delete(id)
      applyReady(ready)
      return true
    }
    const failedMsg = earlyFailed.get(id)
    if (failedMsg !== undefined) {
      earlyFailed.delete(id)
      lastError.value = failureText(failedMsg)
      return true
    }
    return false
  }

  /**
   * 发起一次平台改写（**内部用**）。
   *
   * **订阅失败就不发起**：没有流式事件就看不到正文，
   * 界面上会是一片空白——比「这次没生成成」更糟。
   */
  async function startRewrite(id: number, platform: Platform): Promise<void> {
    // 记下发起时的订阅代：退订发生在下面 await 的期间时，
    // 终态事件永远收不到，那时不能再把它算成「正在改写」。
    const gen = listenGeneration
    // **进来之前就有人在改写**（另一个平台还在跑）。
    // 自己刚占的那一份不算——所以这里先记下来，订阅之后再判。
    const busyBefore = taskId.value !== null || pending.value > 0
    // **占用标记要同步置位**：`pending += 1` 必须在第一个 await **之前**。
    // 否则「点第二个平台」时 `rewriting` 还是 false →
    // 它会走进下面那个守卫 → 弹**红色**错误「已有平台版本在生成中」，
    // 而用户只是切了个 tab（切 tab 是浏览动作，弹错误会让人以为出错了）。
    //
    // **提前置位的副作用是好的**：`pending > 0` 同时是
    // 「正在等任务 id」的判据（早到事件缓冲靠它），
    // 窗口变大 → 早到的事件本来就不该丢。
    pending.value += 1
    try {
      const subscribed = await withToast(ensureListening(), '订阅平台版本事件')
      if (!subscribed) {
        // **订阅作废 ≠ 订阅失败**：
        // - 订阅失败是真正的故障（`ensureListening()` 把失败**抛出去**，
        //   `withToast` 已经弹过一句中文）；
        // - 订阅作废是「页面在订阅 resolve 之前就离开了」，那**不是错误**。
        //
        // **这是中性提示，不是错误**：页面走了，这次改写本来就没跑起来，
        // 没有谁做错了什么。所以用 `toastInfo`，也不用半角冒号。
        if (gen !== listenGeneration) toastInfo('本次平台改写已取消，页面已离开')
        return
      }
      // **入口守卫在订阅之后**：理由与 `stores/article.ts` 的 `generate()` 一样。
      // 判的是「除了自己之外还有没有别的改写在飞」——
      // 自己占的那一份已经在 `pending` 里，不算。
      if (busyBefore || taskId.value !== null) {
        toastError('已有平台版本在生成中，请等它结束')
        return
      }
      // **错误文案在守卫之后才清**：被拒绝的那次不该把上次的错误文案清掉。
      lastError.value = null
      const task = await withToast(rewriteArticle(id, platform), '发起平台改写')
      if (!task) {
        // **这次没起来**：没什么可作废的，清掉标记（别殃及下一次）。
        voidedPending = false
        return
      }
      // **正文在这期间被改了**：这一版作废（它按的是旧正文）。
      if (voidedPending) {
        voidedPending = false
        remember(voidedTasks, task.id, true)
        return
      }
      // **终态可能比 invoke 返回先到**（后端先起后台任务、再返回任务记录）。
      if (consumeEarly(task.id)) return
      if (gen !== listenGeneration) return
      taskId.value = task.id
      streamingArticleId.value = id
      streamingPlatform.value = platform
      streaming.value = ''
      // **早到的分片**：invoke 还没回来时就到的那几块。
      // 必须在 `streaming.value = ''` **之后**再拼——顺序反了就成了「先清后补」，
      // 开头那一截还是会被清掉。
      const buffered = earlyChunks.get(task.id)
      if (buffered !== undefined) {
        earlyChunks.delete(task.id)
        streaming.value = buffered
      }
    } finally {
      // **所有提前 return 的路径都要把占用标记还回去**：
      // 不还的话 `rewriting` 会永远为 true（转圈永远不消失，且没有报错）。
      pending.value -= 1
    }
  }

  /**
   * 打开某个平台的版本（**有缓存就不调模型**）。
   *
   * **这是「按需生成 + 缓存复用」的前一半**：用户点开小红书这一版就是要它；
   * 已经有了（用户已经付过一次钱了）→ 直接显示，**不再花钱**。
   *
   * **已经在生成时静默跳过**：切 tab 是一个**浏览动作**，不是「发起请求」。
   * 弹一句「已有平台版本在生成中」会让用户以为出错了。
   * （`startRewrite` 一进来就把占用标记同步置上了，
   * 所以这里判 `rewriting` 时，那次改写**已经**算「在生成」——
   * 第二个平台会在这里被静默挡掉，不会走到 `startRewrite` 的守卫去弹红色错误。）
   */
  async function openPlatform(id: number, platform: Platform): Promise<void> {
    if (loadedArticleId.value !== id) {
      // **列表还没读到**：先等在途的那一次（同一个 tick 里点两个 tab
      // 也只读一次列表），没有在途的就自己读一次。
      if (inflight && inflight.id === id) await inflight.p
      else await loadVariants(id)
      // **列表没读到 → 不调模型**：这时候**不知道**库里有没有那一版，
      // 宁可让用户再点一次（列表读到了就会复用），
      // 也不要白烧一次模型请求、再耗一次每日配额。
      if (loadedArticleId.value !== id) return
    }
    // **有缓存 → 直接复用，不调模型**。
    if (variantOf(platform)) return
    // **已经在生成 → 静默跳过**（另一个平台还在跑）。
    if (rewriting.value) return
    await startRewrite(id, platform)
  }

  /**
   * 重新生成某个平台的版本（**总是调模型**）。
   *
   * **与 `openPlatform` 的区别就在这一条**：用户明确点了「重新生成」，
   * 那就是要一版新的——有旧版也要重跑。
   *
   * **已经在生成时要说一句**：点按钮没反应会让人以为按钮坏了。
   */
  async function regenerate(id: number, platform: Platform): Promise<void> {
    if (rewriting.value) {
      toastError('已有平台版本在生成中，请等它结束')
      return
    }
    await startRewrite(id, platform)
  }

  /**
   * 复制某个平台的版本到系统剪贴板。
   *
   * **复制的是「标题 + 空行 + 正文」**：导出的 `.md` 文件也是这个形状，
   * 复制出来的东西可以直接贴到发布平台上。
   */
  async function copyVariant(platform: Platform): Promise<boolean> {
    const v = variantOf(platform)
    if (!v) {
      toastError('这个平台还没有版本')
      return false
    }
    const md = `${v.title}\n\n${v.contentMd}`
    const ok = await withToast(copyToClipboard(md), '复制到剪贴板')
    if (!ok) return false
    // **成功提示不用半角冒号**。
    toastSuccess('已复制到剪贴板')
    return true
  }

  /**
   * 导出某个平台的版本为 `.md` 文件。
   *
   * **后端会弹保存对话框**让用户选位置。
   *
   * **取消不是失败**：用户点「取消」是正常操作——
   * 用中性提示收场，不弹红色。
   */
  async function exportVariant(id: number, platform: Platform): Promise<boolean> {
    // **`withToast` 把「出错」变成 `null`**；
    // 「取消」在后端是**成功返回**（`Ok(None)`），
    // 翻译成 `{ kind: 'cancelled' }` —— 两者**不会撞在一起**。
    const outcome = await withToast(exportArticle(id, platform), '导出 Markdown')
    if (!outcome) return false
    if (outcome.kind === 'cancelled') {
      toastInfo('已取消导出')
      return false
    }
    // **不回显路径**：Windows 的路径里有盘符冒号（`D:\…`），
    // 那是路径不是标点，但成功提示的口径是「不用半角冒号」——
    // 弹一句「已导出 Markdown 文件」就够，位置保存对话框已经说过了。
    toastSuccess('已导出 Markdown 文件')
    return true
  }

  return {
    variants,
    articleId,
    streaming,
    streamingArticleId,
    streamingPlatform,
    taskId,
    lastError,
    pending,
    rewriting,
    variantOf,
    loadVariants,
    invalidate,
    reset,
    openPlatform,
    regenerate,
    copyVariant,
    exportVariant,
    stopListening,
  }
})
```

- [x] **Step 5：写 `src/stores/__tests__/variant.test.ts`**

创建 `src/stores/__tests__/variant.test.ts`：

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

/**
 * **必须用 `vi.hoisted`**：`vi.mock` 的工厂函数会被 vitest 提升到文件顶部，
 * 而 `import` 语句又比模块体先执行。若把 `vi.fn()` 写在普通 `const` 里，
 * 工厂在模块体执行**之前**就跑到了 → 变量还在 TDZ。
 */
const { api, toast, info, ok } = vi.hoisted(() => ({
  api: {
    listVariants: vi.fn(),
    rewriteArticle: vi.fn(),
    exportArticle: vi.fn(),
    copyToClipboard: vi.fn(),
  },
  toast: vi.fn(),
  /**
   * **中性提示的出口，要与 `toastError` 分开**：
   * 复用同一个 mock 就分不清「弹的是哪种提示」。
   */
  info: vi.fn(),
  /** 成功提示的出口。 */
  ok: vi.fn(),
}))

vi.mock('../../api/article', () => ({
  VARIANT_EVENT: 'task://variant',
  VARIANT_READY_EVENT: 'task://variant_ready',
  REWRITE_JOB: 'rewrite_article',
  listVariants: api.listVariants,
  rewriteArticle: api.rewriteArticle,
  exportArticle: api.exportArticle,
  copyToClipboard: api.copyToClipboard,
}))

/**
 * 必须 mock 掉 `../../api/material`。
 *
 * store 从 `../api/material` import `PROGRESS_EVENT`（**不在本地重抄一份**：
 * 抄的那份会漂移，而漂移的后果是「前端去订阅后端永远不发的事件」）。
 */
vi.mock('../../api/material', () => ({
  PROGRESS_EVENT: 'task://progress',
}))

/**
 * 捕获事件订阅的处理器，测试里手动触发。
 *
 * **累积式**（同一个事件被订阅几次就有几个处理器）：
 * 覆盖式会**天然看不见重复订阅**。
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
 * 而且**弹一句中文**。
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
  toastSuccess: ok,
}))

import { useVariantStore } from '../variant'
import type { PlatformVariant } from '../../types/models'

/** 一个够用的版本。 */
function aVariant(platform: PlatformVariant['platform'] = 'wechat'): PlatformVariant {
  return {
    platform,
    title: '标题',
    contentMd: '正文',
    wordCount: 2,
    createdAt: '2026-12-14 10:00:00',
  }
}

describe('平台版本 store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    for (const k of Object.keys(handlers)) delete handlers[k]
    vi.mocked(api.listVariants).mockReset()
    vi.mocked(api.rewriteArticle).mockReset()
    vi.mocked(api.exportArticle).mockReset()
    vi.mocked(api.copyToClipboard).mockReset()
    toast.mockReset()
    info.mockReset()
    ok.mockReset()
  })

  it('有缓存时打开平台不调模型', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([aVariant()])
    await store.loadVariants(7)
    vi.mocked(api.rewriteArticle).mockClear()

    await store.openPlatform(7, 'wechat')

    expect(api.rewriteArticle).not.toHaveBeenCalled()
  })

  it('没有缓存时打开平台会调模型', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 12 } as never)
    await store.loadVariants(7)

    await store.openPlatform(7, 'wechat')

    expect(api.rewriteArticle).toHaveBeenCalledTimes(1)
    expect(api.rewriteArticle).toHaveBeenCalledWith(7, 'wechat')
  })

  it('重新生成总是调模型，即使已经有那一版', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([aVariant()])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 13 } as never)
    await store.loadVariants(7)

    await store.regenerate(7, 'wechat')

    expect(api.rewriteArticle).toHaveBeenCalledTimes(1)
  })

  it('流式分片追加到 streaming', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 12 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')

    emit('task://variant', {
      taskId: 12,
      articleId: 7,
      platform: 'wechat',
      delta: '第一段',
      done: false,
    })
    emit('task://variant', {
      taskId: 12,
      articleId: 7,
      platform: 'wechat',
      delta: '第二段',
      done: false,
    })

    expect(store.streaming).toBe('第一段第二段')
  })

  it('完成回执把版本并进列表并清掉 streaming', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 12 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')
    emit('task://variant', {
      taskId: 12,
      articleId: 7,
      platform: 'wechat',
      delta: '半截',
      done: false,
    })

    emit('task://variant_ready', {
      taskId: 12,
      articleId: 7,
      platform: 'wechat',
      variant: aVariant(),
    })

    expect(store.variants).toHaveLength(1)
    expect(store.variantOf('wechat')?.title).toBe('标题')
    expect(store.streaming).toBe('')
    expect(store.rewriting).toBe(false)
  })

  it('平台改写的终态进度记成失败', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 12 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')

    emit('task://progress', {
      job: 'rewrite_article',
      taskId: 12,
      pct: 100,
      msg: '平台改写失败',
      done: true,
    })

    expect(store.lastError).toBe('平台改写失败，详情见任务中心')
    expect(store.rewriting).toBe(false)
  })

  it('别的 job 的进度一律忽略', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 12 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')

    emit('task://progress', {
      job: 'generate_article',
      taskId: 12,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    expect(store.lastError).toBeNull()
    expect(store.rewriting).toBe(true)
  })

  it('保存正文后旧版本要作废', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([aVariant()])
    await store.loadVariants(7)
    expect(store.variants).toHaveLength(1)

    store.invalidate()

    expect(store.variants).toHaveLength(0)
  })

  it('列表读失败时打开平台不调模型', async () => {
    // **不知道库里有没有缓存时，宁可不去调模型**：
    // 白烧一次模型请求就是白耗一次每日配额。
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockRejectedValue(new Error('读取平台版本失败: 记录不存在'))
    await store.loadVariants(7)

    await store.openPlatform(7, 'wechat')

    expect(api.rewriteArticle).not.toHaveBeenCalled()
  })

  it('列表回来时不会抹掉请求期间生成好的那一版', async () => {
    // **整列覆盖会把那一版抹掉**：它是从完成回执那条通道落进来的，
    // 不在这份列表里。
    const store = useVariantStore()
    let resolveList: (v: PlatformVariant[]) => void = () => {}
    vi.mocked(api.listVariants).mockReturnValue(
      new Promise((res) => {
        resolveList = res
      }) as never,
    )
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 31 } as never)
    // **列表请求在飞**
    const loading = store.loadVariants(7)
    // **另一条通道（完成回执）先落进列表**
    await store.regenerate(7, 'zhihu')
    emit('task://variant_ready', {
      taskId: 31,
      articleId: 7,
      platform: 'zhihu',
      variant: aVariant('zhihu'),
    })
    expect(store.variants).toHaveLength(1)
    // **列表这时才回来**
    resolveList([])
    await loading

    expect(store.variants).toHaveLength(1)
    expect(store.variantOf('zhihu')?.title).toBe('标题')
  })

  it('并发打开两个平台时只订阅一份，也不弹红色错误', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 41 } as never)
    await store.loadVariants(7)

    // **同一个 tick 里点两个平台**（用户连点两下 tab）。
    const p1 = store.openPlatform(7, 'wechat')
    const p2 = store.openPlatform(7, 'zhihu')
    await Promise.all([p1, p2])

    // **只订阅一份**：同一件事只能有一个处理器。
    expect(handlers['task://variant']).toHaveLength(1)
    expect(handlers['task://variant_ready']).toHaveLength(1)
    expect(handlers['task://progress']).toHaveLength(1)
    // **只调一次模型**：第二个平台是**浏览动作**，不该再烧一次配额。
    expect(api.rewriteArticle).toHaveBeenCalledTimes(1)
    // **不弹红色错误**：切 tab 不是「发起请求」，弹错会让人以为出错了。
    expect(toast).not.toHaveBeenCalled()
  })

  it('回执先于 invoke 返回时那一版仍落进列表', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    let resolveTask: (t: { id: number }) => void = () => {}
    vi.mocked(api.rewriteArticle).mockReturnValue(
      new Promise((res) => {
        resolveTask = res
      }) as never,
    )
    await store.loadVariants(7)
    const p = store.openPlatform(7, 'wechat')
    // **回执先到**：invoke 还没回来。
    emit('task://variant_ready', {
      taskId: 55,
      articleId: 7,
      platform: 'wechat',
      variant: aVariant(),
    })
    resolveTask({ id: 55 })
    await p

    expect(store.variants).toHaveLength(1)
    expect(store.variantOf('wechat')?.title).toBe('标题')
    expect(store.rewriting).toBe(false)
  })

  it('invoke 返回前到的流式分片不会丢', async () => {
    // **invoke 还没回来时，任务 id / 文章 id / 平台都还没设好**，
    // 那三个过滤条件一个都对不上——分片会被整段丢掉。
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    let resolveTask: (t: { id: number }) => void = () => {}
    vi.mocked(api.rewriteArticle).mockReturnValue(
      new Promise((res) => {
        resolveTask = res
      }) as never,
    )
    await store.loadVariants(7)
    const p = store.openPlatform(7, 'wechat')
    // **分片先到**
    emit('task://variant', {
      taskId: 66,
      articleId: 7,
      platform: 'wechat',
      delta: '开头',
      done: false,
    })
    resolveTask({ id: 66 })
    await p

    expect(store.streaming).toBe('开头')
  })

  it('迟到的、属于别的文章的回执给中性提示', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 77 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')

    emit('task://variant_ready', {
      taskId: 999,
      articleId: 99,
      platform: 'zhihu',
      variant: aVariant('zhihu'),
    })

    expect(info).toHaveBeenCalledWith('平台版本已在原文章下生成完成，切回原文章就能看到')
    // **不许并进当前列表**：那一版属于别的文章。
    expect(store.variants).toHaveLength(0)
  })

  it('保存正文后在途的那一版作废，不并进列表', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 88 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')

    store.invalidate()

    expect(info).toHaveBeenCalledWith('正文已保存，那一版已作废')
    emit('task://variant_ready', {
      taskId: 88,
      articleId: 7,
      platform: 'wechat',
      variant: aVariant(),
    })
    // **那一版按的是保存前的正文**：并进来就成了过期稿。
    expect(store.variants).toHaveLength(0)
  })

  it('列表读取失败的提示不重复前缀', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockRejectedValue(new Error('读取平台版本失败: 记录不存在'))

    await store.loadVariants(7)

    expect(toast).toHaveBeenCalledTimes(1)
    const msg = toast.mock.calls[0][0] as string
    // **同屏不得出现两段一模一样的前缀**。
    expect(msg).not.toContain('读取平台版本失败: 读取平台版本失败')
    expect(msg.startsWith('平台版本列表失败: ')).toBe(true)
  })

  it('文章被关掉后清空整张卡片', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([aVariant()])
    await store.loadVariants(7)
    expect(store.variants).toHaveLength(1)

    store.reset()

    expect(store.variants).toHaveLength(0)
    expect(store.articleId).toBeNull()
  })

  it('文章被关掉后迟到的回执不并进列表', async () => {
    // **那一篇已经没了**：版本不许再摆回卡片上，
    // 否则用户点「复制」复制到的是**已经关掉那篇**的稿子。
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 99 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')

    store.reset()
    emit('task://variant_ready', {
      taskId: 99,
      articleId: 7,
      platform: 'wechat',
      variant: aVariant(),
    })

    expect(store.variants).toHaveLength(0)
  })

  it('关掉文章时在途的那一版作废，转圈停得下来', async () => {
    // **不作废的话 `rewriting` 恒为 true**：
    // 卡片上的按钮永远禁用、头部一直摆「正在生成…版」，
    // 直到那个任务自己跑完（可能几分钟）。
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 123 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')
    expect(store.rewriting).toBe(true)

    store.reset()

    expect(store.rewriting).toBe(false)
    // **不弹提示**：正文没保存，只是文章被关掉了——提「那一版作废」是噪音。
    expect(info).not.toHaveBeenCalled()
    emit('task://variant_ready', {
      taskId: 123,
      articleId: 7,
      platform: 'wechat',
      variant: aVariant(),
    })
    // **那一版不并进列表**：它属于一篇用户已经不看的东西。
    expect(store.variants).toHaveLength(0)
  })

  it('用户取消保存对话框时用中性提示收场，不弹红色', async () => {
    const store = useVariantStore()
    vi.mocked(api.exportArticle).mockResolvedValue({ kind: 'cancelled' })
    const done = await store.exportVariant(7, 'wechat')
    expect(done).toBe(false)
    expect(info).toHaveBeenCalledWith('已取消导出')
    expect(toast).not.toHaveBeenCalled()
    expect(ok).not.toHaveBeenCalled()
  })

  it('导出成功时弹成功提示', async () => {
    const store = useVariantStore()
    vi.mocked(api.exportArticle).mockResolvedValue({ kind: 'saved', path: 'D:/导出/公众号版.md' })
    const done = await store.exportVariant(7, 'wechat')
    expect(done).toBe(true)
    expect(ok).toHaveBeenCalledWith('已导出 Markdown 文件')
    // **反向断言**：成功路径上**只**该有那一句成功提示。
    // 多弹一句中性或红色提示，界面就会同时说「好了」和「出问题了」。
    expect(info).not.toHaveBeenCalled()
    expect(toast).not.toHaveBeenCalled()
  })

  it('导出真的失败时弹红色提示', async () => {
    const store = useVariantStore()
    vi.mocked(api.exportArticle).mockRejectedValue(new Error('写入文件失败'))
    const done = await store.exportVariant(7, 'wechat')
    expect(done).toBe(false)
    // **带文案**：光断言「弹了」分不清是**经 `withToast`** 弹的
    // （带 label 前缀）还是代码绕开 `withToast` 直接调了 `toastError`。
    // （文案是 `${label}失败: ${原因}`——label 是「导出 Markdown」，
    // **中间没有空格**。）
    expect(toast).toHaveBeenCalledWith('导出 Markdown失败: 写入文件失败')
  })
})
```

- [x] **Step 6：前端契约测试（`src/api/__tests__/article.test.ts`）**

> **Task 8 遗留：平台顺序的前端那一半在本步做**。
> Task 8 的 fixture 里已经有 `platformOrder`
> （`["wechat", "xiaohongshu", "zhihu", "toutiao"]`），
> Rust 侧用 `the_platform_order_matches_the_fixture` 钉住了——
> **前端那一半留给本步**：本步的 Step 2 会加 `PLATFORMS`（`as const` 的只读元组），
> 它的**顺序就是界面上的四个 tab 的顺序**。
>
> **必须在 Step 6 补一条断言**（`PLATFORMS` 逐个取值 === `contract.platformOrder`），
> 否则平台的顺序**只有 Rust 侧钉着**——前端那一份清单的顺序漂了没人拦，
> 界面上的 tab 顺序就与后端对不上。
>
> **为什么不能靠 `platformLabels` 的键序**：JSON 对象的键序**两侧不一样**——
> Rust 侧 `serde_json` 的 `Map` 默认是 `BTreeMap`（**字母序**），
> JS 侧 `JSON.parse` 是**插入序**。所以顺序单独用**数组**这一份数据来钉。

**新增一个 `describe` 块**，不要动上面那个 `callAll()`（它断言的是
「全部命令的顺序」，把新命令塞进去会动到那条断言）。

**import 要合并进已有的块**。

> **⚠ 偏离原计划**：原计划写的是新起一行
> `import { copyToClipboard, … } from '../article'`。
> 但该文件**已经**有一个 `from '../article'` 的 import 块
> （第 12–28 行，第 1 行是 `import { invoke } from '@tauri-apps/api/core'`，
> 紧接着那个块）。**把那 4 个名字加进那个已有块**（保持字母序），
> 不要另起一行 import 同一个模块——这与 Task 8 的做法一致，
> 也与仓库的写法一致。
>
> 顺带把 `PLATFORMS` 也加进那个块（Step 6 的平台顺序断言要用它）。

合并后那个块长这样：

```ts
import {
  cancelGenerate,
  copyToClipboard,
  exportArticle,
  generateArticle,
  GENERATE_JOB,
  getArticle,
  listArticles,
  listVariants,
  parseQualityReport,
  PLATFORMS,
  READY_EVENT,
  regenerateSection,
  REWRITE_JOB,
  rewriteArticle,
  saveDraft,
  STREAM_EVENT,
  VARIANT_EVENT,
  VARIANT_READY_EVENT,
} from '../article'
```

（并把该文件顶部的 `import { describe, expect, it, vi } from 'vitest'`
改成 `import { beforeEach, describe, expect, it, vi } from 'vitest'`。）

**Task 8 遗留的平台顺序断言也放在这一步**——加在「跨语言流式载荷契约」
那个 `describe` 块里（`contract` 的类型里**已经有** `platformOrder` 这个键）：

```ts
  it('前端平台清单的顺序与契约 fixture 一致', () => {
    // **顺序就是界面上的顺序**（创作台四个 tab）——
    // 顺序漂了没人拦，所以对着 Rust 侧钉住的那一份数组断言。
    expect(PLATFORMS).toEqual(contract.platformOrder)
  })
```

然后在文件末尾加：

```ts
/**
 * 平台改写的 IPC 契约：命令名与参数键不得漂移。
 *
 * **与上面那个契约测试分开**，是因为上面的 `callAll()` 断言的是
 * 「全部命令的顺序」——把新命令塞进去会动到那条断言。
 *
 * **参数键必须是 camelCase**：Rust 侧写的是 `article_id`，
 * tauri-macros 默认 `argument_case = ArgumentCase::Camel`——
 * 前端必须发 `articleId`。传 snake_case 会得到 "missing required key"，
 * 而那是**运行期**才炸，编译期看不出来。
 */
describe('api/article 平台改写的命令契约', () => {
  beforeEach(() => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)
  })

  it('命令名不得漂移', async () => {
    await listVariants(7)
    await rewriteArticle(7, 'wechat')
    await exportArticle(7, 'zhihu')
    await copyToClipboard('正文')

    expect(vi.mocked(invoke).mock.calls.map((c) => c[0])).toEqual([
      'get_variants',
      'rewrite_article',
      'export_article',
      'copy_to_clipboard',
    ])
  })

  it('参数键必须是 camelCase', async () => {
    await listVariants(7)
    await rewriteArticle(7, 'wechat')
    await exportArticle(7, 'zhihu')
    await copyToClipboard('正文')

    const calls = vi.mocked(invoke).mock.calls
    expect(calls[0][1]).toEqual({ articleId: 7 })
    expect(calls[1][1]).toEqual({ articleId: 7, platform: 'wechat' })
    expect(calls[2][1]).toEqual({ articleId: 7, platform: 'zhihu' })
    expect(calls[3][1]).toEqual({ text: '正文' })
  })

  it('复制成功返回 true', async () => {
    vi.mocked(invoke).mockResolvedValue(null as never)
    await expect(copyToClipboard('正文')).resolves.toBe(true)
  })
})
```

- [x] **Step 7：门禁 + 提交**

```bash
pnpm test
pnpm exec vue-tsc --noEmit
```

**变异验证**（四条都要做）：

1. 把 `openPlatform` 里的 `if (variantOf(platform)) return` 删掉 →
   `有缓存时打开平台不调模型` 必须红 → `cp` 备份还原 → 绿。
2. 把 `onProgress` 里的 `if (p.job !== REWRITE_JOB) return` 删掉 →
   `别的 job 的进度一律忽略` 必须红 → 还原 → 绿。
3. 把 `applyReady` 里的 `upsert(ready.variant)` 删掉 →
   `完成回执把版本并进列表并清掉 streaming` 必须红 → 还原 → 绿。
4. **平台顺序那条（Task 8 遗留）**：把 `PLATFORMS` 的顺序改成
   `['wechat', 'xiaohongshu', 'toutiao', 'zhihu']` →
   `前端平台清单的顺序与契约 fixture 一致` 必须红 → 还原 → 绿。

```bash
git add src/api/article.ts src/stores/variant.ts src/stores/__tests__/variant.test.ts \
        src/api/__tests__/article.test.ts
git commit -m "feat(rewrite): 前端的平台版本接口与状态"
```

---

---

## Task 10：创作台的「平台版本」卡片

**Files:**
- Modify: `src/pages/Studio.vue`

**背景**：Task 9 把状态做出来了，这一任务把它摆到界面上。

**卡片长什么样**：中间那一栏（正文 / 质检下面）加一张「平台版本」卡片，
四个 tab（公众号 / 小红书 / 知乎 / 头条），每个 tab 里是那一版的
标题、字数、正文，以及三个按钮：**复制**、**导出 MD**、**重新生成**。

**不写组件测试**：本仓 vitest 是 `environment: 'node'`（没有 DOM），
**全局约定第 5 条**明令不许写组件测试。这一任务的验收靠
`vue-tsc --noEmit`（类型）与 Task 13 的真机验证。

- [x] **Step 1：加 import**

`src/pages/Studio.vue` 的 `<script setup>` 里加：

```ts
import { NAlert, NButton, NCard, NEmpty, NInput, NSpace, NTabPane, NTabs, NTag, NText } from 'naive-ui'
import { PLATFORMS } from '../api/article'
import { PLATFORM_LABELS } from '../types/models'
import type { Platform } from '../types/models'
import { useVariantStore } from '../stores/variant'
```

（`naive-ui` 那一行是**在现有一行上补两个**：`NTabPane`、`NTabs`。）

并在 `const art = useArticleStore()` 下面加：

```ts
const varStore = useVariantStore()
```

- [x] **Step 2：加状态与计算属性**

在 `<script setup>` 里加（**放在 `qcTag` 之后、`dirty` 之前**那一段即可）：

```ts
/** 当前选中的平台。 */
const activePlatform = ref<Platform>('wechat')

/**
 * 正在生成的那个平台的显示名（**没有在生成时是空串**）。
 *
 * **为什么在脚本里算**：模板里写
 * `PLATFORM_LABELS[varStore.streamingPlatform]` 要先判空再取下标，
 * 而 `varStore.streamingPlatform` 是 `Platform | null`——
 * 判空与取下标分成两次属性访问，类型收窄不一定认。
 */
const streamingLabel = computed(() =>
  varStore.streamingPlatform ? PLATFORM_LABELS[varStore.streamingPlatform] : '',
)

/**
 * 四个平台各自的展示数据。
 *
 * **为什么预先拼好**：模板里直接写 `varStore.variantOf(p)!.title` 会带
 * 非空断言（`!`），而模板表达式里的 `!` 靠的是 TS 的编译期处理，
 * 不如在脚本里算干净。**模板里只读普通字段。**
 */
const platformCards = computed(() =>
  PLATFORMS.map((p) => {
    const v = varStore.variantOf(p)
    return {
      platform: p,
      label: PLATFORM_LABELS[p],
      /** 这一版已经生成好了。 */
      hasVersion: v !== undefined,
      title: v?.title ?? '',
      contentMd: v?.contentMd ?? '',
      wordCount: v?.wordCount ?? 0,
      /** 这一版正在流式产出。 */
      streaming: varStore.streamingPlatform === p,
      streamingText: varStore.streamingPlatform === p ? varStore.streaming : '',
    }
  }),
)
```

- [x] **Step 3：加动作**

在 `<script setup>` 里加：

```ts
/**
 * 打开某个平台的版本（**有缓存就不调模型**）。
 *
 * **切 tab 就调它**：产品决定是「点哪个平台才调一次模型」——
 * 用户点开小红书这一版就是要它。**有缓存就直接复用**（不再花钱）。
 *
 * **没打开文章就说一句**：这个按钮在没选文章时也摆着，
 * 点了不吭声的话，用户只会当按钮坏了。
 * （与 `onRegenerate` / `onExport` 同一口径。）
 */
async function openFor(p: Platform): Promise<void> {
  const id = art.current?.id
  if (id == null) {
    toastError('先打开一篇文章')
    return
  }
  await varStore.openPlatform(id, p)
}

/**
 * tab 切换。
 *
 * **不用 `v-model:value`**：`n-tabs` 的值类型是 `string | number`，
 * 而平台是四个字面量的联合类型——用 `v-model` 的话，
 * 更新事件给回来的是 `string`，赋给 `Ref<Platform>` 过不了类型检查。
 * 这里改成 `:value` + `@update:value`，并且**只认那四个平台**
 * （别的值直接忽略，不去硬转）。
 */
function onTabChange(v: string): void {
  const p = PLATFORMS.find((x) => x === v)
  if (!p) return
  activePlatform.value = p
  void openFor(p)
}

/** 重新生成某个平台的版本（**总是调模型**）。 */
async function onRegenerate(p: Platform): Promise<void> {
  const id = art.current?.id
  if (id == null) {
    toastError('先打开一篇文章')
    return
  }
  await varStore.regenerate(id, p)
}

/** 复制某个平台的版本。 */
async function onCopy(p: Platform): Promise<void> {
  await varStore.copyVariant(p)
}

/** 导出某个平台的版本为 `.md` 文件。 */
async function onExport(p: Platform): Promise<void> {
  const id = art.current?.id
  if (id == null) {
    toastError('先打开一篇文章')
    return
  }
  await varStore.exportVariant(id, p)
}
```

- [x] **Step 4：加 watch**

在 `<script setup>` 里加：

```ts
/**
 * 打开文章时读它已缓存的平台版本；**文章被关掉时清空整张卡片**。
 *
 * **为什么读缓存**：点某个平台时如果已经有那一版，**直接显示**，
 * 不重复调模型（用户已经付过一次钱了）。
 *
 * **为什么 `id == null` 要清空**：换人设时 `art.current` 会被清成 `null`
 * （`stores/article.ts` 的 `loadArticles`）。不清的话，卡片继续显示
 * 上一篇（**另一个人设**）的稿子，用户点「复制」复制到的是那篇的东西，
 * 且全程没有任何报错。
 */
watch(
  () => art.current?.id,
  (id) => {
    if (id == null) {
      varStore.reset()
      return
    }
    void varStore.loadVariants(id)
  },
  { immediate: true },
)
```

- [x] **Step 5：保存正文后作废旧版本**

`onSave` 改成：

```ts
/** 保存草稿。 */
async function onSave() {
  if (!art.current) {
    toastError('还没有可保存的文章')
    return
  }
  // **记下正在保存的是哪一篇**：保存是异步的，期间用户可能换文章。
  // 保存成功后只有**仍是同一篇**才作废版本 —— 否则会把**另一篇**的版本
  // 从界面上抹掉（库里还在，界面忘了 → 之后会白调一次模型）。
  const savingId = art.current.id
  saving.value = true
  try {
    const ok = await art.save(draftTitle.value, draftBody.value)
    // **保存成功 → 旧的平台版本作废**：
    // 后端 `save_draft` 会清掉 `article.variants` 那一列（正文变了，
    // 旧稿就是过期稿）。前端不清的话，界面显示的还是旧正文改出来的那几版，
    // 用户一点「复制」复制到的是**已经不对了**的稿子。
    if (ok && art.current?.id === savingId) varStore.invalidate()
  } finally {
    saving.value = false
  }
}
```

- [x] **Step 6：加卡片模板**

在 `<n-card title="质检" size="small">` **之后**（同一栏里）加：

```vue
        <n-card title="平台版本" size="small">
          <template #header-extra>
            <n-text v-if="varStore.rewriting" depth="3" style="font-size: 12px">
              {{ streamingLabel ? `正在生成${streamingLabel}版` : '正在生成…' }}
            </n-text>
          </template>

          <n-tabs
            :value="activePlatform"
            type="line"
            size="small"
            @update:value="onTabChange"
          >
            <n-tab-pane
              v-for="c in platformCards"
              :key="c.platform"
              :name="c.platform"
              :tab="c.label"
            >
              <!--
                **这里用普通 div，不用 `n-space`**：与本页「正文」卡片里的三块同一个理由——
                自己控制间距（`gap: 8px`）。
                （`n-space` 的重复 key 警告是全仓既有的开发期噪音，与这里无关。）
              -->
              <div style="display: flex; flex-direction: column; gap: 8px">
                <!--
                  **正在流式产出这一版**（**放在「已经有那一版」前面**）：
                  重新生成时旧稿还在列表里（回执到了才替换），
                  旧稿分支会把流式分支挡住 —— 用户只看到旧稿和卡片头部的
                  「正在生成…」，看不到新稿在写。
                -->
                <template v-if="c.streaming">
                  <n-text depth="3" style="white-space: pre-wrap">{{ c.streamingText }}</n-text>
                  <n-text depth="3">正在生成…</n-text>
                </template>

                <!-- **已经有那一版** -->
                <template v-else-if="c.hasVersion">
                  <div style="display: flex; gap: 8px; align-items: center">
                    <n-text strong>{{ c.title }}</n-text>
                    <n-tag size="small">{{ c.wordCount }} 字</n-tag>
                  </div>
                  <n-text
                    depth="3"
                    style="white-space: pre-wrap; max-height: 320px; overflow: auto"
                  >{{ c.contentMd }}</n-text>
                  <div style="display: flex; gap: 8px">
                    <n-button size="small" @click="onCopy(c.platform)">复制</n-button>
                    <n-button size="small" @click="onExport(c.platform)">导出 MD</n-button>
                    <n-button
                      size="small"
                      :loading="varStore.rewriting && varStore.streamingPlatform === c.platform"
                      @click="onRegenerate(c.platform)"
                    >
                      重新生成
                    </n-button>
                  </div>
                </template>

                <!-- **这一版还没有** -->
                <template v-else>
                  <n-text depth="3">这个平台还没有版本</n-text>
                  <n-button
                    size="small"
                    type="primary"
                    :disabled="varStore.rewriting"
                    @click="openFor(c.platform)"
                  >
                    生成{{ c.label }}版
                  </n-button>
                </template>
              </div>
            </n-tab-pane>
          </n-tabs>

          <n-alert v-if="varStore.lastError" type="error" :show-icon="false">
            {{ varStore.lastError }}
          </n-alert>
        </n-card>
```

- [x] **Step 7：门禁 + 提交**

```bash
pnpm exec vue-tsc --noEmit
pnpm test
pnpm build
```

**变异验证**（两条都要做）：

1. 把 `onTabChange` 里的 `void openFor(p)` 删掉 →
   切 tab 不再生成——**这一条没有自动化测试**（不许写组件测试），
   所以**在报告里明确写出来**（见 Task 13 的「哪些改动没有自动化测试」）。
2. 把 `onSave` 里的 `if (ok) varStore.invalidate()` 删掉 →
   同样**没有自动化测试**，在报告里写出来。

```bash
git add src/pages/Studio.vue
git commit -m "feat(rewrite): 创作台的平台版本卡片"
```

---

---

## Task 11：契约护栏——IPC 参数名（mock runtime）+ `Authorization` 头

**Files:**
- Create: `src-tauri/tests/ipc_contract.rs`
- Modify: `src-tauri/tests/llm_client.rs`（假服务器把请求头也记下来；加一条 `Authorization` 断言）
- Test: `src-tauri/tests/ipc_contract.rs`、`src-tauri/tests/llm_client.rs`

**背景**：S3 复审登记的两条技术债之一——「IPC 参数名跨语言无契约」。
前端发的是 camelCase（`articleId`），Rust 侧认的形参是 snake_case（`article_id`），
tauri-macros 默认 `argument_case = ArgumentCase::Camel` 把它转过去。

**转错了不会编译报错**，而是运行期得到
`command get_variants missing required key articleId`。
之前两端各钉一半：前端单测钉「发出去的键名」，Rust 侧**没有**钉「认的键名」——
中间没人钉。这里补上那一半：**真的把命令调起来**，看它收不收这个键。

**另一条**：`Authorization` 头全仓没有一条断言守着。
把 `infra/llm.rs` 里的 `req.bearer_auth(key)` 删掉，**所有测试照样全绿**——
而真机上就是「401 未授权」，报错还是英文的。

- [x] **Step 1：写 `src-tauri/tests/ipc_contract.rs`**

创建 `src-tauri/tests/ipc_contract.rs`：

```rust
//! IPC 参数名契约：**用 Tauri 的 mock runtime 真调一次命令**。
//!
//! **为什么要有这条**：前端发的是 camelCase（`articleId`），
//! Rust 侧认的形参是 snake_case（`article_id`）——
//! tauri-macros 默认 `argument_case = ArgumentCase::Camel` 把它转过去。
//! **转错了不会编译报错**，而是运行期得到
//! `command get_variants missing required key articleId`。
//!
//! 之前两端各钉一半：前端单测钉「发出去的键名」（`src/api/__tests__/article.test.ts`），
//! Rust 侧**没有**钉「认的键名」——中间没人钉。
//! 这里补上那一半：**真的把命令调起来**，看它收不收这个键。
//!
//! 参照 `src-tauri/tests/ip_commands.rs`——那边是同一套写法。

use ip_desk_lib::commands::rewrite;
use ip_desk_lib::domain::article;
use ip_desk_lib::domain::ip_profile;
use ip_desk_lib::infra::config::SettingsStore;
use ip_desk_lib::infra::db;
use ip_desk_lib::models::{Article, IpProfile};
use ip_desk_lib::state::AppState;
use serde_json::{Value, json};
use std::path::Path;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindowBuilder};

/// 造一个带真实 SQLite 的 mock 应用，外加一篇文章的 id。
///
/// **为什么要真的建一篇文章**：`get_variants` 是**唯一一条能成功返回**的命令
/// （它只读库、不调模型、不碰剪贴板、不弹对话框）。
/// 有它，这条测试才不只是「全都报错」——
/// 能证明整条链路（webview → 命令 → 领域层 → SQLite）**真的跑通了**。
fn mock_app(dir: &Path) -> (tauri::App<MockRuntime>, i64) {
    let pool = db::open(&dir.join("ipc.db")).expect("打开数据库");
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
            rewrite::rewrite_article,
            rewrite::get_variants,
            rewrite::export_article,
            rewrite::copy_to_clipboard,
        ])
        .build(mock_context(noop_assets()))
        .expect("构建 mock 应用");
    // mock_context 里没有默认窗口，invoke 需要一个 webview 来收 IPC 消息
    WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("创建主窗口");
    (app, article.id)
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
///
/// **这是 tauri 运行期拒绝参数时的那句话**
/// （`tauri/src/ipc/command.rs`：`command {name} missing required key {key}`）。
fn is_missing_key(err: &Value) -> bool {
    err.to_string().contains("missing required key")
}

/// camelCase 的键必须被收下。
///
/// **断言的是「没有 missing required key」**，不是「成功」——
/// 这几个命令都会因为业务原因失败（文章不存在、没有版本、文本为空），
/// 但那说明**键名对上了、命令跑起来了**。
#[test]
fn camel_case_keys_are_accepted() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, article_id) = mock_app(dir.path());

    // **唯一一条能成功返回的命令**：这篇还没有任何版本 → 空列表。
    let list = invoke(&app, "get_variants", json!({ "articleId": article_id }))
        .expect("get_variants 应成功");
    assert_eq!(
        list.as_array().expect("应是数组").len(),
        0,
        "刚建的文章还没有平台版本"
    );

    // **改写用一个不存在的文章 id**：它会在**读文章那一步**就拒绝，
    // 于是**不会调模型、不会扣当天的次数闸门、不会起后台任务**。
    // 这条断言要的就是「键名被收下了、命令跑到了业务逻辑里」。
    let err = invoke(
        &app,
        "rewrite_article",
        json!({ "articleId": 999_999, "platform": "wechat" }),
    )
    .expect_err("文章不存在应报错");
    assert!(
        !is_missing_key(&err),
        "camelCase 的 articleId 应被收下，实际错误: {err}"
    );

    // **导出**：这篇没有那个平台的版本 → 报错。
    // **这条特别重要**：版本查找在 `app.dialog()` **之前**，
    // 所以在 mock runtime 里（没装对话框插件）也不会 panic。
    let err = invoke(
        &app,
        "export_article",
        json!({ "articleId": article_id, "platform": "wechat" }),
    )
    .expect_err("没有版本应报错");
    assert!(
        !is_missing_key(&err),
        "camelCase 的 articleId 应被收下，实际错误: {err}"
    );
    assert!(
        err.to_string().contains("没有"),
        "错误文案要说清缺了什么，实际: {err}"
    );

    // **复制**：空文本 → 守卫报错（**在碰剪贴板之前**）。
    let err = invoke(&app, "copy_to_clipboard", json!({ "text": "   " }))
        .expect_err("空文本应报错");
    assert!(
        !is_missing_key(&err),
        "camelCase 的 text 应被收下，实际错误: {err}"
    );
}

/// snake_case 的键必须被拒。
///
/// **这是这条测试存在的另一半**：camelCase 通过还不够——
/// 万一宏的转换坏了、或者哪次重构把形参改名了，
/// snake_case 也可能被收下（那前端与后端就各说各话了）。
#[test]
fn snake_case_keys_are_rejected() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, article_id) = mock_app(dir.path());

    for (cmd, body) in [
        ("get_variants", json!({ "article_id": article_id })),
        (
            "rewrite_article",
            json!({ "article_id": 999_999, "platform": "wechat" }),
        ),
        (
            "export_article",
            json!({ "article_id": article_id, "platform": "wechat" }),
        ),
        ("copy_to_clipboard", json!({ "txet": "内容" })),
    ] {
        let err = invoke(&app, cmd, body).expect_err("snake_case 的键应被拒");
        assert!(
            is_missing_key(&err),
            "{cmd} 收到 snake_case 的键时应报 missing required key，实际: {err}"
        );
    }
}
```

- [x] **Step 2：给假服务器加「记请求头」的能力**

`src-tauri/tests/llm_client.rs` 的 `FakeServer` 结构体里，**加一个字段**：

```rust
    /// 收到的请求头（按到达顺序）。
    heads: Arc<Mutex<Vec<String>>>,
```

并在 `impl FakeServer` 里加一个方法：

```rust
    /// 收到的全部请求头。
    fn heads(&self) -> Vec<String> {
        self.heads.lock().expect("锁请求头").clone()
    }
```

`start_server` 里，**加一个共享的 heads 缓冲**，并把它一起传进工作线程：

```rust
    let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    let heads = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = bodies.clone();
    let recorded_heads = heads.clone();
```

工作线程里那一行，**从「只读 body」改成「读头 + 读 body」**：

```rust
                        // **先读完请求（含 body），再写响应**。
                        let (head, body) = read_request(&mut stream);
                        recorded_heads.lock().expect("锁请求头").push(head);
                        recorded.lock().expect("锁请求体").push(body);
```

`FakeServer` 的构造处，**多带一个字段**：

```rust
    FakeServer {
        addr,
        heads,
        bodies,
        handle,
    }
```

- [x] **Step 3：把 `read_request_body` 改成同时返回请求头**

**把现有的 `read_request_body` 整个换成下面这个**（**函数名也改了**，
因为它现在返回的不只是 body）：

```rust
/// 读完一次请求，返回它的**请求头**与 **body**。
///
/// **为什么连请求头一起返回**：模型服务的 API Key 走
/// `Authorization: Bearer <key>` 头（`infra/llm.rs` 的 `req.bearer_auth(key)`），
/// 而这条头**只在请求头里**——不把头读出来，就没有任何办法断言它。
///
/// **早先这条护栏整个仓库都缺**：把 `bearer_auth` 那行删掉，
/// 所有测试照样全绿，而真机上就是「401 未授权」。
fn read_request(stream: &mut TcpStream) -> (String, String) {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        match stream.read(&mut chunk) {
            Ok(0) => return (String::new(), String::new()),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
            }
            Err(_) => return (String::new(), String::new()),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut body = buf[head_end..].to_vec();
    if let Some(want) = content_length_of(&head) {
        while body.len() < want {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&chunk[..n]),
                Err(_) => break,
            }
        }
    }
    (
        head,
        String::from_utf8_lossy(&body).into_owned(),
    )
}
```

再在 `content_length_of` **下面**加一个取任意请求头的 helper：

```rust
/// 从请求头里取某个头的值（**大小写不敏感**）。
fn header_of(head: &str, name: &str) -> Option<String> {
    // 跳过请求行（它里面也可能带冒号）。
    head.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.trim().eq_ignore_ascii_case(name) {
            Some(v.trim().to_string())
        } else {
            None
        }
    })
}
```

- [x] **Step 4：加 `Authorization` 头的断言**

在 `src-tauri/tests/llm_client.rs` 的**末尾**加：

```rust
/// **API Key 必须走 `Authorization: Bearer <key>` 头**。
///
/// 这条护栏全仓都缺过：把 `infra/llm.rs` 里的 `req.bearer_auth(key)` 删掉，
/// **所有测试照样全绿**——而真机上就是「401 未授权」，
/// 而且报错是英文的「Incorrect API key」，用户完全看不懂。
///
/// **键用 ASCII**：请求头的值必须是可见 ASCII，
/// 拿中文当 key 会在 reqwest 那边直接构造不出头值。
#[tokio::test]
async fn the_api_key_is_sent_as_a_bearer_token() {
    let server = start_server(
        Arc::new(|_| sse_response(&[(&content_line("正文"), Duration::ZERO)])),
        1,
    );
    let client = OpenAiCompatClient::new(
        server.base_url(),
        Some("sk-test-123456".to_string()),
        TIMEOUT_SECS,
    )
    .expect("建客户端");

    let (_seen, cb) = sink();
    let _text = client.stream(&request(), cb).await.expect("流式生成应成功");
    let heads = server.heads();
    server.join();

    assert_eq!(heads.len(), 1, "服务端应收到一次请求，实际: {heads:?}");
    let auth = header_of(&heads[0], "authorization").expect("请求里应带 Authorization 头");
    assert_eq!(
        auth, "Bearer sk-test-123456",
        "API Key 必须以 Bearer 形式发出去"
    );
}
```

- [x] **Step 5：门禁 + 提交**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
```

**变异验证**（三条都要做）：

1. 把 `infra/llm.rs` 里 `req = req.bearer_auth(key);` 那一行删掉 →
   `the_api_key_is_sent_as_a_bearer_token` 必须红 → `cp` 备份还原 → 绿。
2. 把 `commands/rewrite.rs` 里 `get_variants` 的形参 `article_id` 改成 `aid` →
   `camel_case_keys_are_accepted` 必须红（变成 "missing required key articleId"）→ 还原 → 绿。
3. 把 `commands/rewrite.rs` 里 `get_variants` 的形参改成
   `#[tauri::command(rename_all = "snake_case")] article_id`（**显式覆盖宏的默认值**）→
   `snake_case_keys_are_rejected` 必须红 → 还原 → 绿。

```bash
git add src-tauri/tests/ipc_contract.rs src-tauri/tests/llm_client.rs
git commit -m "test(contract): IPC 参数名与 Authorization 头的契约护栏"
```

---

---

## Task 12：取消保存对话框不算失败（验收前补）

**Files:**
- Modify: `src-tauri/src/commands/rewrite.rs`（`export_article` 的返回类型 + 取消分支；新增纯函数 `picked_path`）
- Modify: `src/api/article.ts`（`exportArticle` 返回判别联合）
- Modify: `src/stores/variant.ts`（`exportVariant` 区分取消与失败）
- Modify: `src/api/__tests__/article.test.ts`
- Modify: `src/stores/__tests__/variant.test.ts`
- Test: `src-tauri/src/commands/rewrite.rs`（`mod tests`）、`src/api/__tests__/article.test.ts`、`src/stores/__tests__/variant.test.ts`

**背景**：Task 10 的代码质量复审发现——用户点「导出 MD」后在保存对话框里
按「取消」，界面弹的是一条**红色**的「导出 Markdown 失败: 没有选择保存位置」。

**取消不是失败**。`src/api/client.ts` 自己的约定就是这么写的：
「事情**没有出错**，但也不能静默——『已请求取消』这类」用 `toastInfo`（中性），
不用 `toastError`（红色）。这条命令现在把取消当成了错误，**与全仓约定相反**。

**为什么不能在前端判断**：前端拿到的只是一个错误字符串
（「没有选择保存位置」），它**分不清**「用户取消了」与「写文件失败了」——
两者都是 `Err`。要分开，**后端必须自己说清楚**。

**后端的说法**：`export_article` 的返回类型从 `Result<String, String>`
改成 `Result<Option<String>, String>`——
`Ok(Some(路径))` 是写成功了，`Ok(None)` 是**用户取消了**，
`Err(原因)` 才是真出错。

**为什么要抽一个纯函数 `picked_path`**：命令本身要 `AppHandle` 与
真实的保存对话框，测不到「取消」这一支。把「对话框的结果 → 返回值」
这一步抽成纯函数，那一支就能被单元测试钉住（Task 8 的「可测缝」思路）。

- [x] **Step 1：后端把「取消」变成 `Ok(None)`**

`src-tauri/src/commands/rewrite.rs`：

1. 顶部加一条 import：`use std::path::PathBuf;`
2. 新增纯函数（放在 `export_article` **上面**）：

```rust
/// 保存对话框的结果 → 要写的路径。
///
/// **取消不是错误**：`None` → `Ok(None)`。
/// 界面据此用一句**中性**提示收场，而不是弹一条红色的「导出失败」。
fn picked_path(picked: Option<tauri_plugin_dialog::FilePath>) -> Result<Option<PathBuf>, String> {
    match picked {
        // **用户取消了保存对话框**：这不是错误。
        None => Ok(None),
        Some(p) => p.into_path().map(Some).map_err(|e| {
            // **英文原文只进日志**：用户看到的是中文，细节留给 `tracing`。
            //
            // **级别是 `warn!` 不是 `debug!`**：`lib.rs` 的 subscriber 钉在
            // `Level::INFO`，`debug!` 的事件**一行都出不来**——
            // 那句「细节留在日志里」就成了一句假话。
            // 这条路径是真正的异常（保存位置解析不了），值得 `warn`。
            tracing::warn!(error = %e, "解析保存位置失败");
            "无法解析保存位置".to_string()
        }),
    }
}
```

3. `export_article` 的返回类型改成 `Result<Option<String>, String>`，
   文档注释补上「取消」这一支：

```rust
/// 导出某个平台的版本为 `.md` 文件。
///
/// **弹保存对话框让用户选位置**——不弹框直接往固定目录写，
/// 用户找不到文件，也不敢让程序替他们决定往哪儿写。
///
/// **返回写成功的绝对路径**。
///
/// **界面不回显它**：Windows 的路径里有盘符冒号（`D:\…`），
/// 那是路径不是标点，但成功提示的口径是「不用半角冒号」——
/// 弹一句「已导出 Markdown 文件」就够，位置保存对话框已经说过了。
///
/// **`Ok(None)` 是「用户取消了保存对话框」，不是错误**：
/// 取消是正常操作，弹一条红色的「导出失败」会让用户以为出了故障。
#[tauri::command]
pub async fn export_article<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    article_id: i64,
    platform: Platform,
) -> Result<Option<String>, String> {
```

4. 原来那一行取路径的地方：

```rust
    let picked = rx
        .await
        .map_err(|_| "保存对话框没有返回结果".to_string())?;
```

   改成（**取消与出错在这里就分开了**）：

```rust
    let picked = rx
        .await
        .map_err(|_| "保存对话框没有返回结果".to_string())?;
    // **取消不是错误**：返回 `None`，界面用中性提示收场。
    let Some(path) = picked_path(picked)? else {
        return Ok(None);
    };
```

5. 原来解析路径那一段（`.ok_or_else(|| "没有选择保存位置".to_string())?`）
   **整段删掉**——解析已经挪进 `picked_path` 了。
6. 函数末尾 `Ok(path.to_string_lossy().to_string())` 改成
   `Ok(Some(path.to_string_lossy().to_string()))`。

- [x] **Step 2：给后端补三条单元测试**（取消 / 正常 / 解析不了）

`src-tauri/src/commands/rewrite.rs` 的 `mod tests` 里加：

```rust
    /// **用户取消保存对话框不是错误**：返回 `Ok(None)`。
    ///
    /// **为什么这条要钉**：取消被当成错误的话，界面会弹一条红色的
    /// 「导出失败: 没有选择保存位置」——用户以为出了故障。
    #[test]
    fn a_cancelled_save_dialog_is_not_an_error() {
        let out = picked_path(None);
        assert!(
            matches!(out, Ok(None)),
            "取消应返回 Ok(None)，实际: {out:?}"
        );
    }

    /// 选中了路径 → 返回那个路径。
    #[test]
    fn a_picked_path_is_returned() {
        let picked = tauri_plugin_dialog::FilePath::Path(PathBuf::from("D:/导出/公众号版.md"));
        match picked_path(Some(picked)) {
            Ok(Some(p)) => assert_eq!(p.to_string_lossy(), "D:/导出/公众号版.md"),
            other => panic!("应返回选中的那个路径，实际: {other:?}"),
        }
    }

    /// 位置解析不了 → 一句**中文**错误，不许把英文原文透给用户。
    ///
    /// **这一支是可达的**：`FilePath::Url` 的 scheme 不是 `file` 时
    /// （Android 的 `content://` 就是这种），`into_path()` 返回 `Err`。
    #[test]
    fn an_unparsable_picked_path_is_a_chinese_error() {
        // `FilePath` 实现了 `FromStr`：`content://x/y` 的 scheme 长度不为 1
        // → 落到 `Url` 变体 → `into_path()` 解不出来。
        let picked: tauri_plugin_dialog::FilePath = "content://x/y".parse().expect("应能解析成 FilePath");
        match picked_path(Some(picked)) {
            Err(msg) => assert_eq!(msg, "无法解析保存位置"),
            other => panic!("应返回一句中文错误，实际: {other:?}"),
        }
    }
```

- [x] **Step 3：前端 API 层把「取消」与「失败」分开**

`src/api/article.ts`（把原来的 `exportArticle` 换掉）：

```ts
/**
 * 导出的结果：**写成功了**，还是**用户取消了**。
 *
 * **取消不是错误**：用户点保存对话框的「取消」是正常操作，
 * 弹一条红色的「导出失败」会让用户以为出了故障。
 */
export type ExportOutcome =
  | { kind: 'saved'; path: string }
  | { kind: 'cancelled' }

/**
 * 导出某个平台的版本为 `.md` 文件。
 *
 * **后端在用户取消保存对话框时返回 `null`**——
 * 那是「取消」，不是失败。这里把它翻译成 `{ kind: 'cancelled' }`，
 * 与真正的失败（抛错）分开。
 */
export const exportArticle = async (
  articleId: number,
  platform: Platform,
): Promise<ExportOutcome> => {
  const path = await invokeApi<string | null>('export_article', { articleId, platform })
  // **宽松等号**：后端回 `null`（取消）——但万一 IPC 那层哪天回 `undefined`，
  // 严格等号会**静默**走进 `saved` 分支，界面弹一句「已导出 Markdown 文件」
  // 而文件根本没写出去——那是**撒谎的成功提示**，最坏的失败形态。
  // `== null` 一次兜住 `null` 与 `undefined`，代价为零。
  return path == null ? { kind: 'cancelled' } : { kind: 'saved', path }
}
```

- [x] **Step 4：store 用中性提示收场**

`src/stores/variant.ts` 的 `exportVariant` 改成：

```ts
  /**
   * 导出某个平台的版本为 `.md` 文件。
   *
   * **后端会弹保存对话框**让用户选位置。
   *
   * **取消不是失败**：用户点「取消」是正常操作——
   * 用中性提示收场，不弹红色。
   */
  async function exportVariant(id: number, platform: Platform): Promise<boolean> {
    // **`withToast` 把「出错」变成 `null`**；
    // 「取消」在后端是**成功返回**（`Ok(None)`），
    // 翻译成 `{ kind: 'cancelled' }` —— 两者**不会撞在一起**。
    const outcome = await withToast(exportArticle(id, platform), '导出 Markdown')
    if (!outcome) return false
    if (outcome.kind === 'cancelled') {
      toastInfo('已取消导出')
      return false
    }
    // **不回显路径**：Windows 的路径里有盘符冒号（`D:\…`），
    // 那是路径不是标点，但成功提示的口径是「不用半角冒号」——
    // 弹一句「已导出 Markdown 文件」就够，位置保存对话框已经说过了。
    toastSuccess('已导出 Markdown 文件')
    return true
  }
```

- [x] **Step 5：给前端补测试**

`src/api/__tests__/article.test.ts`（`describe('api/article 平台改写的命令契约')` 那一节里）加两条：

```ts
  it('导出成功返回 saved', async () => {
    vi.mocked(invoke).mockResolvedValue('D:/导出/知乎版.md' as never)
    await expect(exportArticle(7, 'zhihu')).resolves.toEqual({
      kind: 'saved',
      path: 'D:/导出/知乎版.md',
    })
  })

  it('用户取消保存对话框返回 cancelled（不是失败）', async () => {
    vi.mocked(invoke).mockResolvedValue(null as never)
    await expect(exportArticle(7, 'zhihu')).resolves.toEqual({ kind: 'cancelled' })
  })
```

`src/stores/__tests__/variant.test.ts` 加三条。
**注意两点**：该文件的 `vi.hoisted` 里，成功提示的 mock 叫 `ok`，
而测试里常写 `const ok = await ...` —— **撞名**，所以返回值用 `done`；
另外 `api` 是 `vi.hoisted` 里的对象，**要带 `vi.mocked(...)`** 才能设返回值：

```ts
  it('用户取消保存对话框时用中性提示收场，不弹红色', async () => {
    const store = useVariantStore()
    vi.mocked(api.exportArticle).mockResolvedValue({ kind: 'cancelled' })
    const done = await store.exportVariant(7, 'wechat')
    expect(done).toBe(false)
    expect(info).toHaveBeenCalledWith('已取消导出')
    expect(toast).not.toHaveBeenCalled()
    expect(ok).not.toHaveBeenCalled()
  })

  it('导出成功时弹成功提示', async () => {
    const store = useVariantStore()
    vi.mocked(api.exportArticle).mockResolvedValue({ kind: 'saved', path: 'D:/导出/公众号版.md' })
    const done = await store.exportVariant(7, 'wechat')
    expect(done).toBe(true)
    expect(ok).toHaveBeenCalledWith('已导出 Markdown 文件')
    // **反向断言**：成功路径上**只**该有那一句成功提示。
    // 多弹一句中性或红色提示，界面就会同时说「好了」和「出问题了」。
    expect(info).not.toHaveBeenCalled()
    expect(toast).not.toHaveBeenCalled()
  })

  it('导出真的失败时弹红色提示', async () => {
    const store = useVariantStore()
    vi.mocked(api.exportArticle).mockRejectedValue(new Error('写入文件失败'))
    const done = await store.exportVariant(7, 'wechat')
    expect(done).toBe(false)
    // **带文案**：光断言「弹了」分不清是**经 `withToast`** 弹的
    // （带 label 前缀）还是代码绕开 `withToast` 直接调了 `toastError`。
    // （文案是 `${label}失败: ${原因}`——label 是「导出 Markdown」，
    // **中间没有空格**。）
    expect(toast).toHaveBeenCalledWith('导出 Markdown失败: 写入文件失败')
  })
```

（`store` 是该测试文件里取 store 的方式，实现者按文件里**实际的写法**来；
`api.exportArticle` 已经被 `vi.hoisted` 的 mock 接管，`mockResolvedValue` /
`mockRejectedValue` 直接用。）

- [x] **Step 6：门禁 + 提交**

前端：

```bash
pnpm exec vue-tsc --noEmit
pnpm test
pnpm build
```

Rust（**Git Bash 里先改 PATH**，`-j 1` 写在 `--` 前面，**一次只跑一个 cargo**）：

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
```

**变异验证**（两条都要做，**用 `cp` 备份还原，不许 `git checkout --`**）：

1. 把 `picked_path` 里的 `None => Ok(None)` 改成 `None => Err("没有选择保存位置".to_string())` →
   `a_cancelled_save_dialog_is_not_an_error` **必须红**。
2. 把 store 里 `if (outcome.kind === 'cancelled')` 那一支删掉 →
   store 的「用户取消保存对话框时用中性提示收场」那条**必须红**。

```bash
git add src-tauri/src/commands/rewrite.rs src/api/article.ts src/stores/variant.ts src/api/__tests__/article.test.ts src/stores/__tests__/variant.test.ts
git commit -m "fix(rewrite): 取消保存对话框不算失败"
```

**不许 `git add -A`。**

---

## Task 13：验收

**Files:**
- Modify: `docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md`（切片表里 S4 那一行）
- Modify: `docs/superpowers/plans/2026-12-10-s3-generate-qc.md`（推迟项登记：「补丁包 R」表里挂在 S4 的 8 条**逐条**处置——**P2-13 标成「S4 已处置」**、**裸 SQL 那条改挂 S5**、**另外 6 条重新指派主人**；P2-17 的理由要订正）
- Modify: `docs/superpowers/plans/2026-12-10-s4-platform-rewrite.md`（本文件：把本任务与前 12 个任务的清单勾上）

- [x] **Step 1：跑全量 Rust 测试**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo test --manifest-path src-tauri/Cargo.toml -j 1
```

Expected: 全绿，退出码 0。

**记下 Rust 测试的总数**（Step 6 要写进总览计划）。

> `cargo test` 的输出里若有 `ignored`，要确认那不是本切片新增的。
> 本切片**不允许**有被忽略的测试——每条测试都是护栏，忽略掉等于拆护栏。

- [x] **Step 2：跑 Rust 门禁**

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -j 1 -- -D warnings
```

Expected: 退出码 0（**一条 warning 都不许有**）。

- [x] **Step 3：跑前端门禁**

```bash
pnpm test
pnpm exec vue-tsc --noEmit
pnpm build
```

Expected: 三条命令全部退出码 0。

> **不要写组件测试**——本机 vitest 是 `environment: 'node'`（没有 DOM），
> 全局约定第 5 条明令不许写组件测试。前端测试只覆盖 store 与 API 封装。

**记下前端测试的总数**（Step 6 要写进总览计划）。

- [x] **Step 4：计划与仓库对得上**

```bash
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s4-platform-rewrite.md --check
```

Expected: 退出码 0。

> **如果这一步报「块的首行与仓库文件首行不一致」**：
> 说明 `Create:` 文件在实现时首行被改动过（多半是加了/删了一行文件头注释）。
> **不要改仓库去迁就计划**——计划里的代码块才是这次实现的**契约**。
> 把仓库那个文件改成与计划一致（或者反过来把计划改成与仓库一致，但要逐字对）。

- [ ] **Step 5：真机验证（**人工**）**

> **部分执行（2026-12-19）——模型链路那一段仍未执行，这个勾**不**能打。**
>
> **已验证**（自动化代理在真机上做的，证据在最终汇报里）：
> - 下面清单的**第 1 条**：应用能启动，窗口打开、**全程无 panic**；
> - **第 3 条的前半**：「创作台」里 S4 的「平台版本」卡片在，**四个 tab 都在**
>   （公众号 / 小红书 / 知乎 / 头条），当前 tab 显示「生成公众号版」按钮；
> - **第 12 条的前半**：「人设配置」页里 S4 的两个新设置项（**结尾标志词**、
>   **禁用词整词匹配**）都在；
> - 另外还验了：其余页面（素材库 / 任务中心 / 发布管理 / 数据看板 / 设置）
>   **都能渲染，控制台无任何报错**；**IPC 真的通**——人设与 12 条素材从真实库里读了出来。
>
> **仍未执行**（**不许**算成通过）：清单里的**第 2、4、5、6、7、8、9、10、11 条**，
> 以及第 3、12 条的后半——也就是「生成 → 流式改写 → 复制 / 导出 MD → 重新生成 →
> 改文保存后作废」这条**模型链路**，一条都没点过。原因有两条，**都是环境原因，不是代码问题**：
> - 钥匙串里**没有配置模型密钥**（设置页显示「未配置」）；
> - 设置里配的模型端点 `http://192.168.18.14:11434/v1` **连不上**（请求超时，HTTP status 000）。
>
> 人要补做的话：先把密钥配上、确认端点通，再按下面 12 条清单走一遍。

> **白屏的坑（先看这条，它会让人误以为是应用坏了）**：
> 窗口**一片白**、控制台只有资源加载失败时，先跑
> `curl -s -D - -o /dev/null http://localhost:1420/@vite/client | head -6` 看 `Content-Type`：
> 正常是 `text/javascript`；若是 `text/html`，说明**那个 vite dev server 太久没重启**，
> 把这个路径当成 SPA 兜底返回了 index.html，于是 `App.vue` 变换后那行
> `import { createHotContext } from "/@vite/client"` 加载失败 →
> 整条模块图不执行 → **Vue 根本不挂载** → 白屏。
> 杀掉旧 dev server、重新 `pnpm dev` 即可。
> **这不是应用代码的问题**——单测、类型检查、构建全绿也照样会白屏。

> **这一步剩下的部分必须由人在真机上做**——它要启 GUI、点按钮、看剪贴板、选保存位置。
> 自动化代理**做不了**这一步，也不许把它算成「已通过」。
> 代理应该把它标成**待人工验收**，并在最终报告里如实写明
> 「Step 5 未执行，需人工在真机上确认」，而不是谎称通过。

```bash
pnpm tauri dev
```

按顺序走一遍：

1. 应用能启动，**全程无 panic**；
2. 打开「创作台」→ 打开一篇已有正文的文章；
3. 中间那一栏的「平台版本」卡片里，**四个 tab 都在**（公众号 / 小红书 / 知乎 / 头条），
   点开一个还没生成过的 tab → 出现「生成 XX 版」按钮；
4. 点「生成公众号版」→ **流式**逐字出现（不是转圈等半天）；
5. 生成完 → 这一版显示标题、字数、正文，三个按钮（复制 / 导出 MD / 重新生成）；
6. **再点另一个 tab** → 它也各自生成一版（**四版互不干扰**）；
7. **切回第一个 tab** → 内容**还在**，**没有重新调模型**（这就是「缓存复用」）；
8. 点「复制」→ 到记事本里 `Ctrl+V` → **粘出来的就是这一版的正文**；
9. 点「导出 MD」→ 弹**保存对话框** → 选位置 → 得到一个 `.md` 文件，
   **打开看内容**：正文完整、可以直接发布；
   **再点一次「导出 MD」→ 在对话框上点「取消」** → 界面弹的是一句**中性**的
   「已取消导出」，**不是红色的「导出失败」**（Task 12 修的那条）；
10. 点「重新生成」→ **重新调一次模型**（流式再走一遍），内容会变；
11. 把正文改一个字 → 点「保存」→ **回到「平台版本」卡片，各 tab 回到「还没有版本」**
    （旧版本作废了——正文变了，旧稿就是过期稿）；
12. 打开「人设配置」页 → **结尾标志词**与**禁用词整词匹配**两个新设置项都在，
    改一下 → 回创作台 → 质检结果按新设置走。

第 7 条与第 11 条是本切片的**核心验收点**；
第 8 条与第 9 条是「导出可直接发布」这条验收标准的落点。

**外加这几条「复审时挂起来、只能靠眼睛看」的项**（Task 1 与 Task 2 的质量审查里记下的）：

- [ ] 人设配置页里，「禁用词按整词匹配」开关旁边那句说明——
  「开启后按词匹配，「第一」不会命中「第一步」；词表里可以写 第一* 这样的通配。」
  ——**在 Task 2 落地之后**它才是真的。界面上写的每一句都要能对上真实行为，
  对不上就是「界面在说谎」，比功能缺失更难让人信任。
- [ ] 开关与同一行左边的「结尾标志词」两个标签**基线是否齐平**
  （这一格刻意没有额外的上边距：网格行间距是 0，单独加 8px 会让两个标签错开）。
- [ ] 结尾标志词的占位符写的是「逗号分隔，例：评论区见, 欢迎留言」——
  真填一个逗号分隔的词表，质检的「结构完整性」要按**这份**词表走（Task 3）。
- [ ] **改完结尾标志词之后，旧稿子会报「结构不完整：缺少结尾互动段」**——
  因为「填了就替换」是**白名单语义**，老稿子的结尾里本来就没有新词。
  这**不会挡住保存**（结构项只写进报告的 note，硬拦只有禁用词），
  但用户会看到**报告变红**——真机上确认这条可接受。
- [ ] 禁用词按整词匹配打开后，「第一」不命中「第一步」，但「我拿了第一」仍然命中；
  词表里写 `第一*` 时按通配命中（Task 2）。
- [ ] **禁用词切分规则变更（对老用户是行为变化）**：S4 的新切分规则把**空白**也当分隔符，
  所以词表里写的「AI 时代」（**带空格**）现在会被切成**两个词**（`AI` 与 `时代`），
  两个都进黑名单；旧规则里空格不是分隔符，它是一个词。
  这是 S4 明确要的规则（`New York` 要是一个词、`AI 时代` 要是两个词），
  但**老用户词表里带空格的多词短语会变得更严格**——
  真机上拿一份真实的词表试一遍，确认这个变化可接受；若不可接受，
  整词开关**救不了**它（整词模式下 `AI` 仍然是正文里的一个完整词），
  只能让用户改写成 `AI*时代`。

**Task 2 质量审查里**明确不改**的五条**（本切片已知取舍，最后的汇报里要如实写出来）：

| 取舍 | 表现 |
|---|---|
| 整词模式按分词结果比对，禁用词自身被切碎时会漏判 | 禁用「增长」、正文「增长势头」→ jieba 切成一个词 → **不命中** |
| 整词模式把空格当词边界 | 「第一 步」（带空格）命中、「第一步」不命中 |
| ASCII 合并规则把相邻的纯英文片段合成一个词 | 词表写 `AI GPT` → 合成一个词 → 两个词都不再单独生效 |
| 保存路径把禁用词校验跑了两遍 | `commands/article.rs` 的保存前校验 + `qc::check()` 内部那一次 → 一次保存算两遍 |
| `split_terms` 把词表里的多空格归一成单空格 | 词表 `New  York`（双空格）→ `New York` → 与正文的双空格写法对不上 |

- [x] **Step 6：更新总览计划的 S4 行**

`docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md` 的切片表里，
把 S4 那一行的状态从「未开始」改成「✅ 已验收（NN Rust + NN 前端测试）」：

```
| S4 | `2026-12-10-s4-platform-rewrite.md` | 平台改写 + 导出 MD + 剪贴板 | 一稿四版，导出可直接发布 | ✅ 已验收（NN Rust + NN 前端测试） |
```

> NN 填 Step 1 与 Step 3 的**实际**数字，不要抄计划里的预估。

**并在总览计划的「推迟项登记」里处置本切片相关的行**：

- 有一条是「终审 P2-13：全仓没有一条断言守住 `Authorization` 头」——
  它原先挂在 S3 的补充登记里（`2026-12-10-s3-generate-qc.md` 的「补丁包 R 复审里剩下的推迟项」表），
  **本切片做掉了**（Task 11）。在 S3 计划那张表里把它那行的「留给谁」从
  「S4」改成「**S4 已处置**（`tests/llm_client.rs` 的 `the_api_key_is_sent_as_a_bearer_token`）」。

- 「`src-tauri/tests/**` 里仍有裸 SQL」那一行（同样在 S3 计划的「补丁包 R」表里）：
  它的「留给谁」原本写的是「S4：S4 要加迁移与更多表，那时一并搬」。
  **本切片不做**——S4 只给 `ip_profile` 加了两列（迁移 003），**不动 `publish_record` 那一族实体的写入路径**，仍没有「一并搬」的时机。
  把那一行改成：

```
| `src-tauri/tests/**` 里仍有裸 SQL，跨三个文件 | 那是 S0/S2 遗留，不是 S3 引入的；搬它们要跨 5 个实体的 domain 层一起动，是一次独立的搬迁 | **S5**：S5 要加 `publish_record` 的写入路径（`domain/publish_record.rs` 到那时才存在），那时一并搬 |
```

  > **不许在本切片顺手搬**。搬它要动 5 个实体的 domain 层，
  > 而 S4 验收标准里没有这一条——中途加进来会让本切片的验收失去意义。

- 「补丁包 R 复审里剩下的推迟项」表里挂在 S4 的**另外 6 条**——
  **本切片一件都没做**（S4 的计划书从头到尾没有这 6 项）。
  **照原样挂在 S4 上，S4 一关它们就没有主人了**：
  逐条核对过当前仓库，**症状一条都没消失**。
  处理办法：**把主人改掉**，不许标「已处置」。

  | 推迟项 | 现在的样子（已逐条核对） | 改挂到 |
  |---|---|---|
  | 终审 P2-15：模型服务报错只给状态码 | `src-tauri/src/infra/llm.rs:156` 仍是 `format!("模型服务返回状态码 {}", status.as_u16())`——界面分不清「该查密钥」还是「该查模型名」 | **S5** |
  | 终审 P2-16：错误响应体原样进日志 | `src-tauri/src/infra/llm.rs:155` 仍把整段响应体（可能含系统提示词、人设、素材原文）写进 `tracing::warn!` | **S5** |
  | 终审 P2-17：`listening === mine` 守卫是死代码 + 用例名不副实 | `src/stores/article.ts:518` 的那行**恒为 false**（代码自己的注释就写着「这行恒为 false，是纵深检查」）；`src/stores/__tests__/article.test.ts:1074` 那条用例名叫「早先那次订阅**失败**时…」，实际走的是**作废**分支（`stopListening()` 先跑，失败分支根本没进） | **S5** |
  | 终审 P2-19：人设字段与素材正文里的「IP」没人拦 | `src-tauri/src/domain/prompt.rs` 的护栏仍以「用户自己的字段里没有」为前提 | **规则主人** |
  | 终审 P2-20：`hasChinese` 抄多份 | 现在是**三份**：`src/api/client.ts:31`、`src/stores/article.ts:86`、`src/stores/variant.ts:53`（S4 新建的 store 又抄了一份） | **S5** |
  | 终审 P2-21：任务中心不自动刷新 | `src/pages/Tasks.vue` 只在 `onMounted` 拉一次 + 一个「刷新」按钮，全前端无轮询 | **S5** |

  - 在 **S3 计划**那张「补丁包 R」表里，把这 6 行的「留给谁」列**逐条**改掉：
    P2-15 / P2-16 / P2-17 / P2-20 / P2-21 改成 **S5**，P2-19 改成 **规则主人**。
  - **P2-17 那行的理由要订正**：原文写「（失败分支永远走不到）」是**错的**——
    失败分支**走得到**，而且 `src/stores/__tests__/article.test.ts:837` 那条
    （「三个事件里有一个订阅失败时，已经装上的那两个要退掉」）正在守它。
    真正的问题是**作废**分支里那行恒假的守卫（`:518`），
    以及 `:1074` 那条用例**名字说的是「失败」、跑的却是「作废」**。
    把括号里那句改成「（**作废**分支里那行恒假的守卫）」。

  - 把这 6 条**逐条**写进总览计划的「推迟项登记」表——
    原来它们**只在 S3 计划那张表里**，总览的登记表里没有，
    而**总览才是主人表**（总览那一节写着「开工对应切片时先看这一节」）。
    「项」「问题」「挂在」「处置要点」四列按上表填；
    「处置要点」写清楚要做什么，例如 P2-20 写
    「把 `hasChinese` 收进一处（`src/api/client.ts` 是最自然的家），三处都从那里取」。

  > **不许在本切片顺手修这 6 条**：P2-19 要动「IP」这个词的判定口径（那是规则主人的事），
  > P2-21 要定轮询策略（产品决策），P2-15/16/17/20 是错误文案、日志卫生与前端测试口径——
  > **都不在本切片的验收范围里**，中途改会让本切片的验收失去意义。

- **新登记一条推迟项**（Task 6 第三轮返工留下的）：
  「**`domain/article.rs` 的 `mod tests` 里有裸 SQL**——
  `saving_a_version_over_a_broken_json_fails_and_keeps_the_column`
  要先把 `variants` 那一列写成坏 JSON，才触发得了写路径的严格解码」→
  **推迟到 S5**，与上一条 `src-tauri/tests/**` 里的裸 SQL **一起搬**。
  理由：**「制造坏数据」该有个统一的构造方式**，那是测试基建，
  不是 S4 该顺手做的事（S4 的验收范围里没有「测试基建」这一项）。
  把这一条登记进总览计划的「推迟项登记」表：
  「项」写「`domain/<实体>.rs` 的测试里有裸 SQL（造坏数据用）」，
  「问题」写上面那一整句，
  「挂在」写 **S5**（与 `src-tauri/tests/**` 的裸 SQL 一起搬），
  「处置要点」写「给「造坏数据」配一个测试专用的构造方式，把裸 SQL 收进 domain 层里」。

  > **不许在本切片顺手搬**：这条测试**必须**先把那一列写成坏的，
  > 而「怎么写坏」正是要搬的那件事。

- 「质检审查里剩下的推迟项」那张表里的 4 条（结尾标志词可配置 / 禁用词整词匹配 + 通配 /
  人设一致性三档 / 词表切分规则）——**本切片做掉了**（Task 2 / 3 / 4）。
  把这 4 行的「什么时候处置」列都改成「**S4 已处置**」，并在「为什么本切片不改」那一列
  后面补一句本切片的做法（**不要删掉原来那一列**——那是这段历史的记录）：

| 原行 | 补一句 |
|---|---|
| 结尾互动段只认 6 个硬编码标志词 | **S4 已处置**：标志词做成了 `ip_profile.ending_markers` 列（迁移 003），可配置、可留空回退默认；人设配置页有输入框 |
| 禁用词是子串匹配 | **S4 已处置**：加了 `ip_profile.banned_whole_word` 开关与 `*` 通配；整词匹配用 `jieba-rs` 分词 |
| `persona_ok` 只有两档 | **S4 已处置**：质检报告加了 `persona_checked` 字段，人设没设固定观点与口头禅时是「未检查」而不是「一致」 |
| 禁用词表切分不按空格 | **S4 已处置**：词表切分新规则（中文按标点与顿号切，英文短语按空格保留） |

- **新登记一条推迟项**（Task 4 留下的，**本切片不改**）：
  「**质检面板右上角的标签在人设「未检查」时仍显示「通过」**——
  要不要把「没查过」也算成「没通过」」→ **推迟**，
  理由是**与「相似度」那一行的既有处理一致**（它恒为 `info`，也不影响标签）。
  把这一条登记进总览计划的「推迟项登记」表：
  「项」写「质检面板右上角的标签不区分『未检查』」，
  「问题」写上面那一整句，
  「挂在」写 **下一个动质检面板的切片**（S5 是发布回填、S6 是评论，都不碰质检面板），
  「处置要点」写「改 `qcTag`：给『未检查』单独一档文案，或把它算成不通过」。

  > **不许在本切片顺手改**：没设人设标记的用户会永远看不到「通过」，
  > 那是产品决策，不是缺陷。

- 「Task 18 复审里剩下的推迟项」表里的「流式的中继段没有断言」那行——
  **本切片做掉了**（Task 8）。把它的「什么时候处置」列改成
  「**S4 已处置**（`tests/stream_contract.rs` + `tests/fixtures/stream_contract.json`，
  两端对着同一份 fixture 断言）」。

- 「Task 19 复审里剩下的推迟项」表里的「`generate_article` 的参数名没有断言」那行——
  **本切片做掉了**（Task 11）。把它的「什么时候处置」列改成
  「**S4 已处置**（`tests/ipc_contract.rs`：camelCase 键必须通过、snake_case 键必须被拒）」。

- **新登记一条推迟项**（**Task 7 代码质量复审留下的，本切片不改**）：
  「**改稿保存与在飞改写的竞态**——用户在平台改写跑完前保存草稿，
  改写仍会把**基于旧正文**的版本写回这篇文章（`save_variant` 不检查正文是否变过）
  → 留下一版**过期稿**」→ **推迟到 S5**。
  仓库对同类问题已有现成范式：`rewrite_section` 的「选区陈旧比对」
  （重读文章比对文本、不一致就拒绝）；平台改写这条路没有等价守卫。
  把这一条登记进总览计划的「推迟项登记」表：
  「项」写「平台改写写回时没有「文章已修改」的守卫（改稿保存与在飞改写的竞态）」，
  「问题」写上面那一整段（用户保存草稿后，在飞的改写仍会把基于旧正文的版本写回来），
  「挂在」写 **S5**，
  「处置要点」写「参照 `rewrite_section` 的选区陈旧比对：重读文章比对正文/`updated_at`，
  不一致就拒绝写回并提示「文章已修改，请重新发起改写」」。

  > **为什么挂在 S5**：S5 是下一个动「文章落库 + 状态流转」的切片
  > （它要加 `publish_record` 的写入路径，也正要把 `src-tauri/tests/**` 里的裸 SQL
  > 搬进 domain 层）——那一次必然要把「写文章」这条路径的并发语义重新过一遍。
  > 在 S4 里顺手加这个守卫，等于在**还没有**「文章版本/并发编辑」设计的现状下
  > 先发明一套语义，那套语义多半要返工。

- **新登记一条推迟项**（**Task 7 代码质量复审留下的，本切片不改**）：
  「**命令层的公共 helper 住错了模块**——`commands/rewrite.rs` 从
  `commands/article.rs` 导入 5 个 helper（`finish_task` / `write_task_result` /
  `emit_terminal_progress` / `create_generate_task` / `api_key`），
  使 `article.rs` 事实上成了「命令层公共工具模块」」→ **推迟到 S5**。
  把这一条登记进总览计划的「推迟项登记」表：
  「项」写「命令层公共 helper 的归属（`commands/article.rs` 事实上成了公共工具模块）」，
  「问题」写上面那一整段，
  「挂在」写 **S5**，
  「处置要点」写「把 5 个 helper 搬进更合适的模块：前四个进 `commands/job.rs`
  （它已经是「采集与生成共用的任务状态机」），`api_key` 进 `commands/settings.rs`；
  `commands/article.rs` 与 `commands/rewrite.rs` 都从那里取」。

  > **不许在本切片顺手搬**：搬它要动 `article.rs` 的可见性与全部调用点，
  > 而 S4 的验收范围里没有「模块归属」这一项。

- **新登记一条推迟项**（**Task 7 代码质量复审留下的，本切片不改**）：
  「**命令层分片闭包里的 id 传递没有护栏**——`commands/rewrite.rs` 里那个发分片事件的
  闭包把 `task_id`/`article_id`/`platform` 传给 `variant_chunk`。
  载荷**形状**由 Task 8 的 fixture 钉住了，但「命令传对了 id」这件事**没有任何断言**——
  传错了要等真机上前端才发现」→ **挂在 S5**。
  **注意**：这一条原先写的是「挂在 S4 的 Task 11」，但 **Task 11 实际没做它**——
  Task 11 建的 `src-tauri/tests/ipc_contract.rs` 只钉了**参数名**
  （camelCase 键必须通过、snake_case 键必须被拒），
  `rewrite_article` 那次调用用的是**不存在的文章 id**，
  在读文章那一步就被拒了，**根本没起任务、没发过任何分片事件**。
  「命令传对了 id」这件事**至今没有任何断言**。**别按原文标「S4 已处置」。**
  把这一条登记进总览计划的「推迟项登记」表：
  「项」写「命令层分片闭包里的 id 传递没有护栏」，
  「问题」写上面那一整段，
  「挂在」写 **S5**，
  「处置要点」写「在 IPC 契约测试里带上：用 mock runtime 跑一次**真能跑起来**的
  `rewrite_article`（需要一个假模型服务），断言发出的分片事件里的
  `taskId`/`articleId`/`platform` 与命令入参一致」。

  > **为什么不在本切片做**：那一层要 `AppHandle` 与一个**能回话的假模型服务**，
  > 本切片没有为它备好这两样；硬塞进来会让 Task 11 的 IPC 契约测试
  > 从「钉参数名」膨胀成「钉整条改写链路」。


- **登记一条说明**（**Task 7 代码质量复审发现的，不是缺陷，别当 bug 修**）：
  「**任务中心里平台改写与整篇生成的 job 名相同**」——
  改写的任务行用 `JOB_GENERATE`，这是**计划书明确决定的配额桶共用**
  （改写与整篇生成都是模型请求，共用同一个每日次数桶）。
  **规格如此，不改代码**；只是**在任务中心里两者靠任务行的 message 区分**
  （改写那条写的是「平台版本已生成，… 版共 N 字」）。
  把这一条登记进总览计划的「推迟项登记」表：
  「项」写「任务中心里平台改写与整篇生成的 job 名相同（靠任务行的 message 区分）」，
  「问题」写上面那一整段，
  「挂在」写 **不改（规格如此）**，
  「处置要点」写「若将来要让任务中心按 job 名分开统计，再把改写的任务行 job 名
  拆成独立的名字——但那要先决定配额桶怎么分」。

  > **不许在本切片改**：配额桶共用是计划书明确决定的（`JOB_GENERATE`），
  > 改它等于改规格。

- [x] **Step 7：如实汇总「哪些改动没有自动化测试」**

在最终报告里**逐条列出**本切片里**没有自动化测试**的改动，并说明为什么。
本切片至少有以下几条（Task 10 明确交代过）：

| 改动 | 为什么没有自动化测试 |
|---|---|
| `src/pages/Studio.vue` 的 tab 切换触发生成（`onTabChange` → `openFor`） | 组件测试被全局约定第 5 条禁掉（本机 vitest 是 `environment: 'node'`，没有 DOM） |
| `src/pages/Studio.vue` 的保存后作废旧版本（`onSave` → `varStore.invalidate()`） | 同上。**它的语义在 `stores/__tests__/variant.test.ts` 的「保存正文后旧版本要作废」那条里有覆盖**，但那测的是 store 层，不是页面层 |
| `src/pages/Studio.vue` 的「复制」「导出 MD」按钮的点击绑定 | 同上。命令本身在 `tests/ipc_contract.rs` 里有契约护栏 |
| `src/pages/IpProfile.vue` 的两个新设置项的输入 | 同上。字段的往返在 `src/stores/__tests__/ip.test.ts` 里有覆盖 |
| `commands/rewrite.rs` 的 `export_article`（写文件）与 `copy_to_clipboard`（写剪贴板） | 这两条要**真实的文件系统**与**系统剪贴板**，命令层还隔着 `tauri::AppHandle`（保存对话框）——端到端测试驱动不到。Task 7 这一轮把它们挪进 `spawn_blocking`，**只保证「不占着异步 worker 的线程」**，写文件与复制的逻辑本身逐字未改 |
| Task 7 这一轮的 `arboard` 关默认 feature | 依赖少掉的是图像那条路（GDI 与 `image`），本项目只用 `set_text`——**没有图像路径可测**。纯文本路径与改动前逐字相同 |
| Task 10 返工的 5 处（`openFor` 没文章时的提示 / `watch` 里 `varStore.reset()` / `onSave` 的 `savingId` 归属守卫 / 头部「正在生成…」兜底 / 流式分支前移） | 组件测试被全局约定第 5 条禁掉。**变异验证的结果如实记着**：删掉其中 4 处，`pnpm test` **照样全绿**（197 条），只有 `savingId` 那一处因为 `tsconfig` 的 `noUnusedLocals` 才被**编译期**拦下——**那不是行为测试** |
| Task 12 的「保存对话框真的弹出来 → 用户点取消 → 界面弹中性提示」这条**端到端**链路 | 后端那一支由 `picked_path` 的单元测试钉住（`a_cancelled_save_dialog_is_not_an_error`），界面那句「已取消导出」由 store 层测试钉住；**中间那一段**（真的弹对话框、真的被取消）要**真实的桌面环境**，测不到 |
| Step 5 的真机点击 | GUI 交互，只能人工做 |

**不许把「没写自动化测试」这件事藏起来。**

- [x] **Step 8：提交**

```bash
git add docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md \
        docs/superpowers/plans/2026-12-10-s3-generate-qc.md \
        docs/superpowers/plans/2026-12-10-s4-platform-rewrite.md
git commit -m "docs: S4 切片验收完成"
```

---

## Task 14：终审规格符合性修复

**Files:**
- Modify: `src-tauri/src/commands/rewrite.rs`、`src-tauri/src/infra/config.rs`、`src-tauri/src/lib.rs`（日志级别 + 注释）
- Modify: 其余 10 个含低级别日志的源文件（`commands/article.rs` / `commands/settings.rs` / `domain/collector.rs` / `error.rs` / `infra/config.rs` / `infra/db.rs` / `infra/http.rs` / `infra/keyring.rs` / `infra/llm.rs` / `infra/robots.rs`）
- Modify: `src/pages/IpProfile.vue`（禁用词说明文案 + 「禁用词」输入框的 placeholder）
- Modify: 本文件、`2026-12-10-person-ip-content-closed-loop.md`、`2026-12-10-s3-generate-qc.md`
- Create: `src-tauri/tests/logging_levels.rs`（日志级别护栏）

```rust
//! 日志级别护栏：`src/` 下不许再出现**低级别**（`debug` / `trace`）的事件。
//!
//! **为什么要有这条**：`lib.rs` 里那个 tracing subscriber 钉在
//! `Level::INFO`——低级别的事件**一行都出不来**。
//! 于是「英文原文只进日志」「细节留在 `tracing` 里」这类说法
//! **全是假话**：那些英文错误原文在 release 版里**无处可查**。
//!
//! **这个仓库反复栽在这上面**：先是导出 `.md` 那条路径上的
//! 剪贴板错误、写入文件错误、subscriber 初始化提示，
//! 接着是钥匙串、数据库、HTTP、模型客户端、订阅源解析……
//! 每一处的注释都写着「只进日志」，每一处都用了低级别。
//!
//! **为什么扫目录而不是写死文件清单**：新增的文件自动被扫到。
//! **为什么先排序**：目录遍历顺序**不保证稳定** → 报错信息才可复现。
//!
//! **扫的是哪几种写法**（写法不止一种；**这里列的是目前认得的那些**，
//! 已知边界见下面那一节）：
//! - **直接调用**：`tracing::` + `debug!` / `trace!`；
//! - **显式写出级别**：`tracing::event!` 里手工写低级别的 `Level::` 常量
//!   ——绕开了宏名，扫宏名**扫不到它**，而它在 `Level::INFO` 下同样**一行都出不来**；
//! - **级别过滤器**：低级别的 `LevelFilter::` 常量（放到低级别为止 → 同样出不来）；
//! - **导入低级别宏**：直接导入、成组导入、带别名导入、glob 导入、跨行导入、
//!   `pub use` / `pub(crate) use`、前导 `::`、`use` 与路径之间换行。
//!
//! **注释与字符串不算违规**：`src/` 里有十来处注释写着
//! 「低级别的事件一行都出不来」——那是**说明**，不是代码。
//! 扫之前先把注释与字符串**遮蔽掉**（内容换成**空格**，行数与字节偏移不变），
//! 否则一条解释性注释就会让护栏报红，维护者只好把规则改松。
//!
//! **已知边界（说真话，不许吹）**：
//! - **crate 名硬编码成 `tracing`**：本护栏只认 `tracing` 这一个 crate 名。
//!   将来若 Cargo.toml 里把依赖改名（`tracing2 = { package = "tracing", … }`），
//!   `use tracing2::debug;` 再配上正文里裸写的低级别宏，
//!   会**同时绕过两条规则**（导入规则只认 `tracing`、字面量规则只认 `tracing::` 前缀）
//!   → **护栏静默失明**：门禁全绿，而实际上已经拦不住人了。
//!   **改依赖名的时候必须同时改这条护栏**
//!   （这条边界登记在总览计划书的推迟项表里，编号 P2-24，主人 S5）。
//! - **只管「出不来」，不管「该不该报」**：`info!` / `warn!` / `error!`
//!   一律放行——那是另一条规则（错误路径用 `warn!`、例行事件用 `info!`），
//!   由注释与评审管着，**不在本护栏的范围内**。
//! - **不声称能抓住所有低级别写法**：它是**按写法枚举**的，
//!   将来 Rust 出了新的写法，这里就得跟着加——
//!   忘了加的后果是「静默失明」，不是「报红」。
//!
//! **级别怎么选**（这条护栏只管「出不来」，不管「该不该报」）：
//! - **错误路径**（数据库失败、写盘失败、请求失败、钥匙串读不到）→ `warn!`：
//!   值得报警，用户在界面上看到的是中文，英文原因在日志里；
//! - **例行事件**（跳过一个解析不了的 SSE 分片、robots.txt 重定向按允许处理）
//!   → `info!`：记事实，不报警。
//! - **低级别**（`debug!` / `trace!`）→ **不许用**：在 `Level::INFO` 下是死代码。

use std::path::{Path, PathBuf};

/// **要禁掉的字面量**，连同它在报错里用的名字。
///
/// **为什么用拼接构造**：本文件自己不能出现那些**字面量**——
/// marker 是拼出来的；后面自测用例里出现的那些**原始写法**是**被测输入**
/// （不是 marker）。**扫描范围必须停在 `src/`**：这个文件在 `tests/` 下，
/// 扫到它就会把自测输入当成违规。
fn forbidden_literals() -> Vec<(String, String)> {
    vec![
        (
            "直接调用低级别事件".to_string(),
            format!("tracing::{}", "debug!"),
        ),
        (
            "直接调用更低级别事件".to_string(),
            format!("tracing::{}", "trace!"),
        ),
        (
            "显式写出低级别".to_string(),
            format!("Level::{}", "DEBUG"),
        ),
        (
            "显式写出更低级别".to_string(),
            format!("Level::{}", "TRACE"),
        ),
        (
            "级别过滤器写成低级别".to_string(),
            format!("{}::{}", "LevelFilter", "DEBUG"),
        ),
        (
            "级别过滤器写成更低级别".to_string(),
            format!("{}::{}", "LevelFilter", "TRACE"),
        ),
    ]
}

/// **字节是不是标识符的一部分**（字母、数字、下划线）。
fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// **把一段内容换成空格**（**换行字节保留**）。
///
/// **为什么要保留换行**：行数变了 → 报错指的行号就全错了。
fn blank_out(slice: &mut [u8]) {
    for b in slice.iter_mut() {
        if *b != b'\n' {
            *b = b' ';
        }
    }
}

/// **块注释到哪儿结束**（`/* … */`，**支持嵌套**）。
fn block_comment_end(bytes: &[u8], start: usize) -> usize {
    let mut depth = 0usize;
    let mut j = start;
    while j < bytes.len() {
        if bytes[j] == b'/' && bytes.get(j + 1) == Some(&b'*') {
            depth += 1;
            j += 2;
            continue;
        }
        if bytes[j] == b'*' && bytes.get(j + 1) == Some(&b'/') {
            depth = depth.saturating_sub(1);
            j += 2;
            if depth == 0 {
                return j;
            }
            continue;
        }
        j += 1;
    }
    bytes.len()
}

/// **在 `i` 处是不是原始字符串**（`r"…"` / `r#"…"#`）——返回 `#` 的个数。
///
/// **不带「前一个字节不是标识符」的检查**：调用方自己判断
/// （`br"…"` 的前一个字节是 `b`，那不是词首）。
fn raw_string_hashes(bytes: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    let mut hashes = 0usize;
    while bytes.get(j) == Some(&b'#') {
        hashes += 1;
        j += 1;
    }
    if bytes.get(j) == Some(&b'"') {
        Some(hashes)
    } else {
        None
    }
}

/// **原始字符串到哪儿结束**（含结尾的引号与 `#`）。
fn raw_string_end(bytes: &[u8], start: usize) -> usize {
    let Some(hashes) = raw_string_hashes(bytes, start) else {
        return start + 1;
    };
    let mut j = start + 1 + hashes + 1; // 跳过 r / # / 开头的引号
    while j < bytes.len() {
        if bytes[j] == b'"' {
            let mut k = j + 1;
            let mut cnt = 0usize;
            while cnt < hashes && bytes.get(k) == Some(&b'#') {
                cnt += 1;
                k += 1;
            }
            if cnt == hashes {
                return k;
            }
        }
        j += 1;
    }
    bytes.len()
}

/// **普通字符串（含字节串）到哪儿结束**——**转义**要跳过去。
fn normal_string_end(bytes: &[u8], start: usize) -> usize {
    let mut j = start + 1;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => j += 2,
            b'"' => return j + 1,
            _ => j += 1,
        }
    }
    bytes.len()
}

/// **字符字面量到哪儿结束**；不是字符字面量（**生命周期**、标签）就返回 `None`。
///
/// **为什么要分清生命周期与字符字面量**：`<'a>` 里的 `'a` 不是字符字面量。
/// 认错了会把后面一大段代码当成字符字面量遮蔽掉 → **规则静默失效**。
fn char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut j = start + 1;
    if j >= bytes.len() {
        return None;
    }
    if bytes[j] == b'\\' {
        // **转义**：`'\n'` / `'\''` / `'\u{1F600}'`
        j += 1;
        if bytes.get(j) == Some(&b'u') {
            // `\u{…}`
            if bytes.get(j + 1) != Some(&b'{') {
                return None;
            }
            let mut k = j + 2;
            while k < bytes.len() && bytes[k] != b'}' {
                k += 1;
            }
            if bytes.get(k) == Some(&b'}') && bytes.get(k + 1) == Some(&b'\'') {
                return Some(k + 2);
            }
            return None;
        }
        if bytes.get(j + 1) == Some(&b'\'') {
            return Some(j + 2);
        }
        return None;
    }
    // **普通字符**：找到下一个引号，内容必须**恰好是一个字符**。
    let mut k = j;
    while k < bytes.len() && bytes[k] != b'\'' {
        k += 1;
    }
    if k >= bytes.len() {
        return None;
    }
    let one_char = std::str::from_utf8(&bytes[j..k])
        .ok()
        .is_some_and(|s| s.chars().count() == 1);
    if one_char {
        Some(k + 1)
    } else {
        None
    }
}

/// **遮蔽**源码里的注释与字符串字面量：内容换成**空格**，
/// **行数与字节偏移都不变**。
///
/// **为什么必须遮蔽**：`src/` 里有十来处注释解释「低级别的事件一行都出不来」——
/// 那是**说明性文字**，不是代码。护栏在一条注释上报红，维护者就只剩两条路：
/// 删掉解释，或把规则改松——而这条护栏存在的目的**正是**保护那些解释。
///
/// **为什么要保留行数与字节偏移**：报错要指**行号**。
/// 只把字节换成空格（换行字节保留）→ 行数不变、偏移不变，
/// `line_of` 仍然算得出正确的行。
///
/// **遮蔽哪些**：行注释、块注释（含嵌套）、普通字符串、字节字符串、
/// 原始字符串（`r"…"` / `r#"…"#`）、字符字面量。
/// **代码一个字都不动**——那正是要扫的东西。
fn mask_comments_and_strings(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            // **行注释**：到行尾为止。
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            blank_out(&mut out[start..i]);
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let start = i;
            i = block_comment_end(bytes, i);
            blank_out(&mut out[start..i]);
        } else if b == b'r'
            && (i == 0 || !is_ident_byte(bytes[i - 1]))
            && raw_string_hashes(bytes, i).is_some()
        {
            let start = i;
            i = raw_string_end(bytes, i);
            blank_out(&mut out[start..i]);
        } else if b == b'b'
            && bytes.get(i + 1) == Some(&b'r')
            && raw_string_hashes(bytes, i + 1).is_some()
        {
            let start = i;
            i = raw_string_end(bytes, i + 1);
            blank_out(&mut out[start..i]);
        } else if b == b'b' && bytes.get(i + 1) == Some(&b'"') {
            let start = i;
            i = normal_string_end(bytes, i + 1);
            blank_out(&mut out[start..i]);
        } else if b == b'"' {
            let start = i;
            i = normal_string_end(bytes, i);
            blank_out(&mut out[start..i]);
        } else if b == b'\'' {
            match char_literal_end(bytes, i) {
                Some(end) => {
                    blank_out(&mut out[i..end]);
                    i = end;
                }
                // **生命周期 / 标签**：不是字符串，原样留着。
                None => i += 1,
            }
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).expect("遮蔽只把字节换成空格，UTF-8 结构不变")
}

/// **换行之后还能不能继续扫这条 `use` 语句**。
///
/// **规则**：跳过空白，看下一个非空白字符——
/// **标识符首字符**（字母、下划线）、`{`、`:` → **继续**（路径在下一行）；
/// 别的（`)`、运算符、结束……）→ **放弃**。
///
/// **为什么要这条**：`use` 与路径之间换行是**合法 Rust**（词法上换行无意义），
/// 而本仓库 **`cargo fmt` 不是门禁**（S4 计划书 §三第 6 条明写）——
/// 「`src/` 一定是格式化过的」这个前提**没有门禁保证**。
/// 一见换行就放弃 = 留了个真漏网。
///
/// **为什么不会扫飞**：放弃的条件是「下一个非空白字符**不是路径的开始**」——
/// 而一条真正的 use 语句，路径要么是标识符、要么是 `{…}`、要么是 `::…`。
/// 放弃时只跳过 `use` 这三个字，**后面的代码照常被扫**（见
/// `规则自测_假的_use_词不许把后面的代码吞掉`）。
fn use_continues_after_newline(bytes: &[u8], from: usize) -> bool {
    let mut j = from;
    while j < bytes.len() {
        match bytes[j] {
            b' ' | b'\t' | b'\r' | b'\n' => j += 1,
            b'{' | b':' => return true,
            b if b.is_ascii_alphabetic() || b == b'_' => return true,
            _ => return false,
        }
    }
    false
}

/// **一条 `use` 语句到哪儿结束**（返回分号的下标）。
///
/// **为什么要按花括号深度找**：use 语句的花括号可能**跨行**、可能**嵌套**
/// （`use tracing::{a::{b, c}, d};`）。
///
/// **换行不等于放弃**：见 [`use_continues_after_newline`]——
/// 「`use` 与路径之间换行」是合法 Rust，放弃它就等于漏网。
fn use_statement_end(bytes: &[u8], from: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut j = from;
    while j < bytes.len() {
        match bytes[j] {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            b';' if depth == 0 => return Some(j),
            b'\n' if depth == 0 && !use_continues_after_newline(bytes, j + 1) => {
                return None;
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// **在 `s` 里找第一个**顶层**的 `::`**（花括号里的不算）。
fn find_top_level_double_colon(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            b':' if depth == 0 && bytes.get(i + 1) == Some(&b':') => return Some(i),
            _ => {}
        }
    }
    None
}

/// **把一条列表拆成顶层条目**（`{a::{b, c}, d}` → `["a::{b, c}", "d"]`）。
fn split_top_level_items(s: &str) -> Vec<String> {
    let s = s.trim();
    let inner = s
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or(s);
    let mut items = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for ch in inner.chars() {
        match ch {
            '{' => {
                depth += 1;
                cur.push(ch);
            }
            '}' => {
                depth = depth.saturating_sub(1);
                cur.push(ch);
            }
            ',' if depth == 0 => {
                items.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        items.push(cur.trim().to_string());
    }
    items
}

/// **去掉别名**（`debug as d` → `debug`）。
fn strip_alias(item: &str) -> &str {
    let bytes = item.as_bytes();
    let mut depth = 0i32;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            b' ' if depth == 0 && item[i..].starts_with(" as ") => return item[..i].trim(),
            _ => {}
        }
    }
    item.trim()
}

/// **一个条目（已去掉别名）判不判违规**。
fn low_level_item(item: &str) -> Option<String> {
    let item = strip_alias(item);
    let item = item.trim();
    if item.is_empty() {
        return None;
    }
    // **更深的路径**（`tracing::field::debug`）：那是**字段格式化宏**
    // （`info!(x = debug(&v))` 用的那个），**不是**低级别事件 → 不算违规。
    // 更深的 glob（`tracing::field::*`）同理：它带进来的是字段助手，不是事件宏。
    if item.contains("::") {
        return None;
    }
    // **glob**：`use tracing::*;` 把低级别的事件宏也带进来了。
    if item.contains('*') {
        return Some("用 glob 导入了低级别宏".to_string());
    }
    match item {
        "debug" => Some("导入了低级别宏 debug".to_string()),
        "trace" => Some("导入了低级别宏 trace".to_string()),
        _ => None,
    }
}

/// **这条 use 语句有没有把低级别宏引进来了**。
fn low_level_in_use(stmt: &str) -> Option<String> {
    let s = stmt.trim();
    // **前导 `::`**（`use ::tracing::debug;`）
    let s = s.strip_prefix("::").unwrap_or(s).trim();
    if s.is_empty() {
        return None;
    }
    // **顶层列表**（`use {tracing::debug, x};`）：逐项再判一次。
    if s.starts_with('{') {
        for item in split_top_level_items(s) {
            if let Some(reason) = low_level_in_use(&item) {
                return Some(reason);
            }
        }
        return None;
    }
    let (base, rest) = match find_top_level_double_colon(s) {
        Some(i) => (s[..i].trim(), s[i + 2..].trim()),
        None => (s, ""),
    };
    // **只认 `tracing`**：`tracing_subscriber::…` 是**另一个 crate**。
    if base != "tracing" {
        return None;
    }
    // `use tracing;` 引进的是 crate 本身，不是低级别宏。
    if rest.is_empty() {
        return None;
    }
    if rest.starts_with('{') {
        for item in split_top_level_items(rest) {
            if let Some(reason) = low_level_item(&item) {
                return Some(reason);
            }
        }
        return None;
    }
    low_level_item(rest)
}

/// **找出所有 `use` 语句**，逐条判断有没有把低级别宏引进来了。
///
/// **为什么是语句级而不是行级**：行级匹配漏四种写法——
/// **跨行**（rustfmt 在列表超长时就会折行）、`pub use`、`pub(crate) use`、
/// `use ::tracing::…`，以及 **glob**（`use tracing::*;` 之后正文里裸写
/// `debug!(…)`——那是**唯一一条两条规则同时漏**的写法）。
///
/// **可见性前缀**（`pub` / `pub(crate)` / `pub(super)`）在 `use` **之前**，
/// 所以从 `use` 词开始拼就自动把它们排除了。
fn scan_use_statements(src: &str) -> Vec<(usize, String)> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let is_use = bytes[i] == b'u'
            && bytes[i..].starts_with(b"use")
            && (i == 0 || !is_ident_byte(bytes[i - 1]))
            && !bytes.get(i + 3).is_some_and(|c| is_ident_byte(*c));
        if !is_use {
            i += 1;
            continue;
        }
        let stmt_start = i + 3;
        let Some(end) = use_statement_end(bytes, stmt_start) else {
            i = stmt_start;
            continue;
        };
        if let Some(reason) = low_level_in_use(&src[stmt_start..end]) {
            out.push((i, reason));
        }
        i = end;
    }
    out
}

/// **在一段源码里找出所有低级别违规**（字节偏移 + 原因）。
///
/// **注释与字符串先遮蔽**：说明性文字不算违规。
fn find_violations(src: &str) -> Vec<(usize, String)> {
    let masked = mask_comments_and_strings(src);
    let mut out = Vec::new();
    for (label, literal) in forbidden_literals() {
        let mut from = 0usize;
        while let Some(rel) = masked[from..].find(literal.as_str()) {
            let at = from + rel;
            out.push((at, label.clone()));
            from = at + literal.len();
        }
    }
    for (at, reason) in scan_use_statements(&masked) {
        out.push((at, reason));
    }
    out.sort();
    out
}

/// **递归收集** `dir` 下的所有 `.rs` 文件。
fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir).expect("读源码目录");
    for entry in entries {
        let path = entry.expect("读目录项").path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// **算出**某个字符下标在文本里是第几行（1 起）。
fn line_of(src: &str, at: usize) -> usize {
    src[..at].matches('\n').count() + 1
}

#[test]
fn src_下不许有低级别事件() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let src_dir = root.join("src");

    // **扫整个目录，不写死文件名**：新增的源码文件自动被扫到。
    let mut files: Vec<PathBuf> = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    // 目录遍历顺序**不保证稳定** → 先**排序**，报错信息才可复现。
    files.sort();

    // **先确认「要扫的文件真的被扫到了」**：
    // 一个文件都没扫到的话，下面的断言会**空过**——
    // 那这道护栏就是假的（路径写错了也一样绿）。
    assert!(
        files.len() >= 10,
        "src/ 下应该扫到十几个 Rust 源文件，实际只扫到 {} 个，扫描路径八成是错的",
        files.len()
    );
    assert!(
        files.iter().any(|p| p.file_name().is_some_and(|n| n == "lib.rs")),
        "src/lib.rs 必须被扫到（subscriber 的级别就钉在它身上），实际扫到的文件: {files:?}"
    );

    let mut violations: Vec<String> = Vec::new();
    for path in &files {
        let raw = std::fs::read_to_string(path).expect("读 Rust 源文件");
        let rel_path = path
            .strip_prefix(root)
            .unwrap_or(path.as_path())
            .to_string_lossy()
            .into_owned();
        for (at, reason) in find_violations(&raw) {
            violations.push(format!(
                "{rel_path}:{} ({reason})",
                line_of(&raw, at)
            ));
        }
    }
    // **先排序**：扫描顺序不保证稳定 → 报错信息必须可复现。
    violations.sort();
    violations.dedup();

    assert!(
        violations.is_empty(),
        "src/ 下不许再出现低级别（debug / trace）事件：\
         lib.rs 的 subscriber 钉在 `Level::INFO`，低级别的事件**一行都出不来**——\
         注释里那句「英文原文只进日志」就成了一句假话（错误原因在 release 版里无处可查）。\
         改用 `warn!`（错误路径）或 `info!`（例行事件）。\
         违规位置: {violations:?}"
    );
}

/// **规则自测：这些写法必须被护栏命中。**
///
/// **为什么要有**：哪天有人把 marker 拼错（少个叹号），规则会**静默匹配不到
/// 任何东西** → 护栏全绿而实际已失效。上面那条自证断言只证明「扫到文件了」，
/// 证明不了「规则还在工作」。
///
/// **这些用例不读仓库文件**：只把**假字符串**喂给检测函数。
#[test]
fn 规则自测_这些写法必须命中() {
    let cases: &[(&str, &str)] = &[
        ("use tracing::debug;", "直接导入"),
        ("use tracing::{debug, warn};", "成组导入"),
        ("use tracing::{debug as d};", "带别名的成组导入"),
        ("use tracing::*;", "glob 导入"),
        (
            "use tracing::{\n    debug,\n    warn,\n};",
            "跨行导入（rustfmt 折行）",
        ),
        ("pub use tracing::debug;", "pub 导入"),
        ("pub(crate) use tracing::debug;", "pub(crate) 导入"),
        ("use ::tracing::debug;", "前导 :: 的导入"),
        ("use tracing::{self, debug};", "带 self 的成组导入"),
        ("use\n    tracing::debug;", "use 与路径之间换行"),
        (
            "tracing::event!(tracing::Level::DEBUG, \"x\")",
            "显式写出级别",
        ),
        (
            "tracing::level_filters::LevelFilter::DEBUG",
            "级别过滤器",
        ),
    ];
    for (src, why) in cases {
        assert!(
            !find_violations(src).is_empty(),
            "这条写法必须被护栏命中：{why} —— 源码：{src}"
        );
    }
}

/// **规则自测：这些写法**不该**被护栏命中。**
///
/// **为什么要钉住「不命中」**：护栏一旦开始误伤，维护者的第一反应是
/// **把规则改松**——那时比没有护栏更糟（它还在，只是已经不拦人了）。
#[test]
fn 规则自测_这些写法不该命中() {
    let cases: &[(&str, &str)] = &[
        ("use tracing::info;", "info 不是低级别"),
        ("use tracing::debugger;", "debugger 不是 debug"),
        ("let use_count = 1;", "use_count 里的 use 不是 use 语句"),
        ("use tracing_subscriber::fmt;", "另一个 crate"),
        (
            "use tracing::field::debug;",
            "字段格式化宏，不是低级别事件",
        ),
        (
            "// use tracing::debug;\nfn f() {}",
            "注释里的导入不是导入",
        ),
        (
            "let s = \"tracing::debug!\";",
            "字符串里的写法不是代码",
        ),
        (
            "// tracing::debug! 的事件一行都出不来\nfn f() {}",
            "注释里的写法是说明，不是代码",
        ),
        (
            "// 在 Level::DEBUG 下它一行都出不来\nfn f() {}",
            "注释里的级别常量是说明，不是代码",
        ),
    ];
    for (src, why) in cases {
        assert!(
            find_violations(src).is_empty(),
            "这条写法不该被护栏命中：{why} —— 源码：{src}"
        );
    }
}

/// **规则自测：假的 `use` 词不许把后面的代码吞掉。**
///
/// **为什么要有**：为了让 `use` 与路径之间换行也能被扫到，
/// 扫描器在换行处会**往前看**：下一个非空白字符是标识符首字符、
/// `{` 或 `:` 就**继续**扫这条 `use` 语句。
/// 看得太远就会出事——万一**放弃**判断没做对，扫描器可能一路扫到文件末尾，
/// 把后面**别的**代码当成这条 `use` 的一部分（或者反过来，
/// 把后面真正的违规**吞掉**、护栏就漏网了）。
///
/// **要钉住的是**：
/// - 假的 `use` 词（`use_count`）**本身不构成违规**；
/// - 后面**真的** `use tracing::debug;` **照样被命中**，而且
///   **位置要正确**（在它自己那一行，不是第一行）。
#[test]
fn 规则自测_假的_use_词不许把后面的代码吞掉() {
    // 假词 + 真违规：只该命中后面那条，且在第 2 行。
    let src = "let use_count = 1;\nuse tracing::debug;";
    let hits = find_violations(src);
    assert_eq!(
        hits.len(),
        1,
        "只该命中后面那条真的 use 语句 —— 源码：{src} —— 命中：{hits:?}"
    );
    assert_eq!(
        line_of(src, hits[0].0),
        2,
        "命中位置必须在真的那一条上（第 2 行）—— 源码：{src}"
    );

    // 换行处「放弃」的情形：`use` 后面不是路径的开始 → 放弃这条，
    // 但**后面的代码照常被扫**。
    let src2 = "some_macro!(use\n);\nuse tracing::debug;";
    let hits2 = find_violations(src2);
    assert_eq!(
        hits2.len(),
        1,
        "放弃那条假的 use 之后，后面的真违规仍要命中 —— 源码：{src2} —— 命中：{hits2:?}"
    );
    assert_eq!(
        line_of(src2, hits2[0].0),
        3,
        "命中位置必须在真的那一条上（第 3 行）—— 源码：{src2}"
    );
}
```

**这一轮修的是什么**：规格符合性终审提了 **6 条「该改」+ 5 条「建议」**，
**全部是注释与文档层面的表述问题**（只有一处是代码里的日志级别）——
**没有功能缺陷**。这一轮**不加功能、不改行为、不重构**。

### 1. 日志级别：低级别事件在 `Level::INFO` 下是**死代码**

`lib.rs` 的 subscriber 钉在 `.with_max_level(tracing::Level::INFO)`——
`debug!` 的事件**一行都出不来**。于是注释里那句
「英文原文只进日志」「细节留在 `tracing` 里」**全是假话**：
那些英文错误原文在 release 版里**无处可查**
（`lib.rs` 那条注释还写着「日志只在 dev 模式可见」，落盘日志要等 S9）。

**改法**（两个口径，一处一档）：

| 场景 | 级别 |
|---|---|
| 错误路径（剪贴板、写盘、钥匙串、数据库、HTTP、模型客户端、订阅源解析、序列化设置） | `warn!`——值得报警 |
| 例行事件（跳过一个解析不了的 SSE 分片、robots.txt 重定向按允许处理） | `info!`——记事实，不报警 |
| 低级别（`debug!` / `trace!`） | **不许用**——在 `Level::INFO` 下是死代码 |

> **为什么是 `warn!` 不是 `debug!`**：`lib.rs` 的 subscriber 钉在 `Level::INFO`，
> `debug!` 的事件**一行都出不来**——那句「细节留在日志里」就成了一句假话。
> （`picked_path` 早就因为同样的理由选了 `warn!`，这一轮把口径统一了。）

**新增护栏**：`src-tauri/tests/logging_levels.rs`——递归扫 `src/` 下所有 `.rs`
（**不写死文件名**，新增文件自动被扫到；**先排序**，报错信息才可复现），
断言源码里不出现低级别事件。它**自己也在扫描范围外**（在 `tests/` 下），
且断言用的字面量是**拼接**出来的。

**变异验证**：在 `src/infra/keyring.rs` 里插一行低级别事件 →
护栏**必须红**（报错指着文件与行号）→ **`cp` 备份还原**（**不许 `git checkout --`**）→ 绿。

### 2. 界面说明文案

`src/pages/IpProfile.vue` 的禁用词说明写着「多个禁用词之间用逗号隔开」，
而 S4 的新切分规则**空白也算分隔符**——老用户词表里的「AI 时代」会被切成两个词
（S4 计划书已把它登记成待人工确认项）。补一句「空格也会分隔」，界面不说谎。

**同一句假话还写在输入框的 placeholder 里**（第 33 行「禁用词」）：
placeholder 写的是「逗号分隔」，而它走的是 `domain/banned.rs` 的 `split_terms`
——**空白确实是分隔符**。改成「逗号或空格分隔，例：最, 第一」。

**另外两处 placeholder 不许动**（它们说的**不是**切分规则）：

| 行 | 字段 | 为什么那里的「逗号分隔」是准的 |
|---|---|---|
| 32 | 禁用话题 | **不走** `split_terms`——它是自由文本，原样进提示词（`domain/prompt.rs` 的 `list_text`）。那里的「逗号分隔」是**书写约定**，不是切分规则 |
| 38 | 结尾标志词 | 走 `ending::custom_markers`，切分符是**换行与逗号 / 顿号 / 分号**，**不含空白** |

### 3. 文档口径

| 项 | 改了什么 |
|---|---|
| 本文件 §一「版本存哪」与 Task 6 的「版本存取」 | 「不新增表、不新增迁移列」**与仓库事实相反**（S4 有迁移 003，给 `ip_profile` 加了两列）→ 改成「**版本这一列不新增**（`001_init.sql` 里已有）；S4 的迁移 003 与版本存储无关」 |
| 本文件 §二「`src-tauri/tests/**` 里的裸 SQL」 | 同上 → 改成「S4 只给 `ip_profile` 加了两列（迁移 003），**不动 `publish_record` 那一族实体的写入路径**」 |
| 本文件 Task 13 Step 3 的话术 | 同上——那段是**要抄进 S3 计划书登记表**的，抄过去的话也得跟着改对 |
| 本文件 §三第 3 条 | 「SQL 只出现在 `domain/<实体>.rs`」与 Task 5 Step 6 打架（那条测试就在 `infra/db.rs` 里插真数据）→ 加**例外**：`infra/db.rs` 是数据库基建层，它**自己**的测试里用 SQL 是本分。**那条测试不许动，也不许挪进 `domain/`** |
| 本文件 Task 9 的 `exportArticle` 代码块 | 那是 Task 12 之前的旧版（`invokeApi<string>`）→ 改成仓库 `src/api/article.ts` 的现状（`Promise<ExportOutcome>` 判别联合 + 宽松等号），**逐字**抄（`Modify:` 的代码块同步工具不管，得手工维护） |
| 本文件 Task 7 Step 4e 的推迟项归属 | 「S6 / S8 / S2 的尾巴挂在 Task 11」与最终登记不一致 → 改成**一律挂在 S5** |
| S3 计划书「补丁包 R」表 P2-17 行 | 假话删干净了，但丢了指向病灶的指针 → 补回「（**作废**分支里那行恒假的守卫）」，与总览同一行口径一致 |
| S3 计划书「补丁包 R」表 P2-20 行 | 把 S4 才有的第三个文件写成了 S3 当时就有的 → 保留 S3 当时的历史叙述（两个文件），补一句「S4 又新建了 `src/stores/variant.ts`，抄了第三份」 |
| 总览计划的主人表 | 漏了 P1-7 / P1-9 两条 → 补两行，「挂在」写 S5 |
| 总览计划的切片表 S4 那一行 | 「已验收」说得太满（真机验证那一步**未执行**）→ 改成「✅ 已验收（576 Rust + 202 前端测试）· 真机：启动与界面已验，**模型链路**待人工」。**不许**把本文件 Step 5 那个勾打上 |

> **Rust 测试的条数从 572 变成 576**：多出来的是新加的那条日志级别护栏，
> 以及三轮复审给它加的 3 条规则自测。

### 4. 终审复查（第二轮）：护栏的覆盖面与 doc 措辞

终审复查的结论是「可合并、必须改 = 无」，但对**护栏这一处**又提了 2 条「该改」
+ 3 条建议，外加 1 处 doc 措辞。这一轮把它们逐条修掉。

#### 4.1 字面量扫描**误伤注释与字符串**（该改 1）

`src/` 里有 **9 处**注释解释「低级别的事件一行都出不来」
（`lib.rs:40-41`、`error.rs:17-18`、`infra/config.rs:230-231`、`infra/db.rs:229-230`、
`infra/keyring.rs:14-15`、`domain/collector.rs:46-47`、`commands/rewrite.rs:267-268`
与 `:360-361`）。今天写的是**裸的宏名**（不含 `tracing::` 前缀）所以不触发；
**一字之差**改成更精确的写法，护栏就会在**一条注释**上报红——
维护者只剩两条路：删掉解释注释，或把规则改松。而这条护栏存在的目的
**正是**保护这些解释。

改法：**扫之前先把注释与字符串遮蔽掉**——内容换成**空格**，换行字节保留 →
**行数与字节偏移都不变** → 报错指的行号仍然对得上。
遮蔽覆盖：行注释、块注释（含嵌套）、普通字符串、字节字符串、
原始字符串（`r"…"` / `r#"…"#`）、字符字面量。
**字符字面量与生命周期要分清**：`<'a>` 里的 `'a` 不是字符字面量，
认错了会把后面一大段代码遮蔽掉 → 规则**静默失效**。
**导入扫描也用遮蔽后的文本**——否则注释里写一句 `use tracing::debug;`
也会被当成真导入。

#### 4.2 导入扫描漏掉 glob / 跨行 / `pub use` / `use ::`（该改 2）

行级匹配漏四种**完整逃逸**：

| 漏掉的写法 | 为什么行级抓不到 |
|---|---|
| `use tracing::*;` + 正文裸写低级别宏 | **唯一一条两条规则同时漏的**：导入行按标识符切分只剩 `*`；裸写的宏名不含 `tracing::` 前缀 |
| 跨行 `use tracing::{` / `debug,` / `};` | 第 1 行去掉前缀只剩 `{`，第 2 行不以 `use tracing::` 开头。**这不是理论形态**：rustfmt 在列表超长时就会折行 |
| `pub use tracing::debug;` / `pub(crate) use tracing::debug;` | 行首不是 `use tracing::` |
| `use ::tracing::debug;` | 同上 |

改法：导入扫描改成**语句级**——在遮蔽后的文本里找所有 `use` **词**，
从那里**按花括号深度一直拼到 `;`**；剥掉前导 `::`；
再判这条 use 的路径是不是 `tracing::…`：
路径**正好**是 `tracing::debug` / `tracing::trace` → 违规；
路径**含 glob `*`** → 违规（glob 把低级别的事件宏也带进来了）；
路径**更深**的（如 `tracing::field::debug`）→ **不**违规。

#### 4.3 `tracing::field::debug` 是误伤（建议 1，该修）

`tracing::field::debug` 是**字段格式化宏**（`info!(x = debug(&v))` 用的那个），
**不是**低级别事件。上面「路径更深的不违规」天然解决它，
并由自测用例「规则自测_这些写法不该命中」钉住。

#### 4.4 `LevelFilter::DEBUG` 漏网（建议 2，该修）

`Level::DEBUG` **不是** `LevelFilter::DEBUG` 的子串（「Level」后面跟的是「Filter」）
→ 放行；但它同样是低级别（放到 `DEBUG` 为止，比 `Level::INFO` 低 →
一样一行都出不来）。marker 名单补上这一形式（`TRACE` 一并补，
同样用 `format!` 拼出来，那个字面量不许出现在护栏文件里）。

#### 4.5 给护栏加**规则自测**（建议 3，该修）

三条规则全靠**手工变异**验证——哪天有人把 marker 拼错（少个叹号），
规则会**静默匹配不到任何东西** → 护栏全绿而实际已失效。
自证断言只证明「扫到文件了」，证明不了「规则还在工作」。

在同一个文件里加两条 `#[test]`（**不读仓库文件**，只把**假字符串**喂给检测函数）：

- 「规则自测_这些写法必须命中」（11 条）：直接导入、成组导入、带别名的成组导入、
  glob 导入、跨行导入、`pub use`、`pub(crate) use`、前导 `::`、
  带 `self` 的成组导入、显式写出级别、级别过滤器；
- 「规则自测_这些写法不该命中」（8 条）：`info`、`debugger`、
  另一个 crate（`tracing_subscriber`）、字段格式化宏（`tracing::field::debug`）、
  注释里的导入、字符串里的写法、注释里的宏名、注释里的级别常量。

#### 4.6 doc 措辞（终审判定「要改」）

`src-tauri/src/domain/platform.rs:106` 那句「（`domain/prompt.rs` 的 `render`
就是单遍的；Task 6 会复用它。）」**时态是假的**：Task 6 早已完成、
而且**确实在复用**。改成：

> （`domain/prompt.rs` 的 `render` 就是单遍的；**本模板由 `domain/rewrite.rs` 的
> `build_prompt` 交给它渲染**——不自己拼字符串、不自己替换。）

同文件 `:186` 那句「**为什么要有这条**：Task 6 **要**按这些占位符逐个替换。」
同口径改成「渲染时**按这些占位符逐个替换**（`domain/rewrite.rs` 的 `build_prompt`
交给 `prompt::render` 做这件事）」。

#### 4.7 变异验证（11 条，逐条来）

全部插在 `src/infra/config.rs` 里（插的都是**能编译**的真代码），
每次都用 `cp` 备份还原（**不许** `git checkout --`），
还原后 `diff` 与备份**逐字一致**。

| # | 插进去的东西 | 期望 | 实际 |
|---|---|---|---|
| 1 | glob 导入 + 正文裸写低级别宏 | 变红 | 红：`src\infra\config.rs:704 (用 glob 导入了低级别宏)` |
| 2 | 跨行 `use tracing::{` / `debug,` / `};` | 变红 | 红：`…:704 (导入了低级别宏 debug)` |
| 3 | `pub use tracing::debug;` | 变红 | 红：`…:702 (导入了低级别宏 debug)` |
| 4 | `use ::tracing::debug;` | 变红 | 红：`…:704 (导入了低级别宏 debug)` |
| 5 | `tracing::event!(tracing::Level::DEBUG, "x");` | 变红 | 红：`…:704 (显式写出低级别)` |
| 6 | `tracing::level_filters::LevelFilter::DEBUG` | 变红 | 红：`…:704 (级别过滤器写成低级别)` |
| 7 | 注释里写「`tracing::debug!` 的事件一行都出不来」 | **保持绿** | 绿（3 passed） |
| 8 | 注释里写「在 `Level::DEBUG` 下它一行都出不来」 | **保持绿** | 绿（3 passed） |
| 9 | 注释里写「`use tracing::debug;`」 | **保持绿** | 绿（3 passed） |
| 10 | 字符串里含 `tracing::debug!` | **保持绿** | 绿（3 passed） |
| 11 | `use tracing::field::debug;`（真被用上） | **保持绿** | 绿（3 passed） |

#### 4.8 门禁

`cargo test -j 1` → 退出码 0，**576 passed / 0 failed**（护栏自己的规则自测到这一轮
一共 3 条：第二轮加 2 条、第三轮加 1 条）；`cargo clippy --all-targets -j 1 -- -D warnings` → 退出码 0；
`pnpm exec vue-tsc --noEmit` → 退出码 0；`pnpm exec vitest run` → 退出码 0，202 passed；
`sync_plan_code.py --check` → 退出码 0。

### 5. 终审复查（第三轮）：`use` 与路径之间换行、以及护栏的已知边界

第三轮复查的结论仍是「可合并、必须改 = 无」，只剩两条低风险残留：
一条是**真漏网**（护栏扫不到 `use` 与路径之间换行的写法），
一条是**措辞不诚实**（护栏把 crate 名硬编码成 `tracing`，文件头却写得像它能抓住所有写法）。

#### 5.1 `use` 与路径之间换行是合法 Rust，护栏却一见换行就放弃（该改 1）

`use_statement_end` 原来在**深度 0 的换行**处直接放弃这条 `use` 语句。
但 `use` 与路径之间换行是**合法 Rust**（词法上换行没有意义），
而本仓库**`cargo fmt` 不是门禁**（本文件 §三第 6 条明写）——
「`src/` 一定是格式化过的」这个前提**没有门禁保证**。
于是 `use` 换行之后再写 `tracing::debug;` 就是一条**真漏网**。

改法：在换行处**往前看**——跳过空白，看下一个非空白字符：

| 下一个非空白字符 | 判断 |
|---|---|
| 标识符首字符（字母、下划线） | **继续**扫这条 `use`（路径在下一行） |
| `{` | **继续**（成组导入的列表在下一行） |
| `:` | **继续**（前导 `::`） |
| 别的（`)`、运算符、到文件末尾……） | **放弃**这条 `use` |

**为什么不会扫飞**：放弃的条件是「下一个非空白字符**不是路径的开始**」——
而一条真的 use 语句，路径要么是标识符、要么是 `{…}`、要么是 `::…`。
**放弃时只跳过 `use` 这三个字，后面的代码照常被扫**（见 §5.3 的新自测）。

#### 5.2 护栏文件头补一节「已知边界」（该改 2）

原文件头第一句写的是「写法不止一种，**漏一种就等于没护栏**」——
这话**说大了**：本护栏是**按写法枚举**的，忘了加新写法时后果是
「静默失明」，不是「报红」。第三轮把它改成实话，并在文件头加一节「已知边界」：

- **crate 名硬编码成 `tracing`**：若 Cargo.toml 把依赖改名
  （`tracing2 = { package = "tracing", … }`），
  `use tracing2::debug;` 再配上正文里裸写的低级别宏，
  会**同时绕过两条规则**（导入规则只认 `tracing`、字面量规则只认 `tracing::` 前缀）
  → **护栏静默失明**：门禁全绿，而实际上已经拦不住人了。
  **改依赖名的时候必须同时改这条护栏**（已登记为总览计划的推迟项
  **终审 P2-24**，主人 **S5**）。
- **只管「出不来」，不管「该不该报」**：`info!` / `warn!` / `error!` 一律放行——
  那是另一条规则（错误路径用 `warn!`、例行事件用 `info!`），由注释与评审管着。
- **不声称能抓住所有低级别写法**：将来 Rust 出了新的写法，这里就得跟着加——
  忘了加的后果是「静默失明」，不是「报红」。

#### 5.3 规则自测（+1 条）

- 「规则自测_这些写法必须命中」+1 条：`use` 与路径之间换行；
- 「规则自测_这些写法不该命中」+1 条：`let use_count = 1;`
  （`use_count` 里的 `use` 不是 use 语句）；
- **新的一条** `规则自测_假的_use_词不许把后面的代码吞掉`：
  假词 + 真违规（`let use_count = 1;` 后面跟一条真的 `use tracing::debug;`）
  → **只命中 1 条**，且**位置在真的那一行**；另一例是
  `some_macro!(use` 换行 `);` 后面跟一条真的 `use tracing::debug;`
  → 命中 1 条、位置也在真的那一行。

#### 5.4 推迟项登记

总览计划的推迟项表新增一行 **终审 P2-24**（crate 名硬编码成 `tracing`），主人 **S5**。

#### 5.5 变异验证（5 条 + 1 条加测）

全部插在 `src/infra/config.rs` 里，每次都用 `cp` 备份还原（**不许** `git checkout --`），
还原后 `diff` 与备份**逐字一致**。

| # | 插进去的东西 | 期望 | 实际 |
|---|---|---|---|
| 1 | `use` 与路径之间换行 | 变红 | 红：`src\infra\config.rs:701 (导入了低级别宏 debug)` |
| 2 | `use tracing::*;` | 变红 | 红：`src\infra\config.rs:701 (用 glob 导入了低级别宏)` |
| 3 | 成组导入 `use tracing::{ debug, warn, };` | 变红 | 红：`src\infra\config.rs:701 (导入了低级别宏 debug)` |
| 4 | 注释里写 `tracing::debug!` | **保持绿** | 绿（4 passed） |
| 5 | `use tracing::field::debug;` | **保持绿** | 绿（4 passed） |
| 加测 | 跨行成组导入（`use tracing::{` / `debug,` / `warn,` / `};`） | 变红 | 红：`src\infra\config.rs:701 (导入了低级别宏 debug)` |

#### 5.6 门禁

`cargo test -j 1` → 退出码 0，**576 passed / 0 failed**（比上一轮多 1 条：护栏自己的
第三条规则自测）；`cargo clippy --all-targets -j 1 -- -D warnings` → 退出码 0；
`pnpm exec vue-tsc --noEmit` → 退出码 0；`pnpm exec vitest run` → 退出码 0，202 passed；
`sync_plan_code.py --check` → 退出码 0。
