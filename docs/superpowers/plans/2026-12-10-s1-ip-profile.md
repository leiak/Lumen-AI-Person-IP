# S1 人设配置与提示词实时预览 · 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 交付「人设配置」页——表单编辑人设，**改动即时反映到右侧四段提示词全文预览**。

**Architecture:** 新建 `domain/` 层（Rust 纯业务规则，不依赖 tauri）：`domain/prompt.rs` 做四段提示词拼装（纯函数，无 IO），`domain/ip_profile.rs` 做人设校验与仓储。命令层 `commands/ip.rs` 只做参数校验与事务编排。前端 `stores/ip.ts`（Pinia）持有草稿与预览，`pages/IpProfile.vue` 左表单右预览。

**Tech Stack:** Rust 2024 / rusqlite 0.43 / serde camelCase / Vue 3.5 + Pinia 4 + Naive UI 2.45 / vitest 5（node 环境）

**上一切片：** `docs/superpowers/plans/2026-12-10-s0-foundation.md`
**全局约定：** `docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md`
**设计文档：** `docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md`（第 5.1 节四段提示词、第 6 节 IPC 表）

---

## 开工前必须知道的五条

### 1. 分层：`domain/` 是本切片新建的

全局约定要求 `src-tauri/src/{commands,domain,infra}/`，S0 只建了 `commands` 与 `infra`。本切片建 `domain/`：

| 层 | 职责 | 禁止 |
|---|---|---|
| `domain/` | 业务规则：提示词拼装、人设校验、仓储读写 | **不得 `use tauri::`**（保证可脱离 Tauri 单测） |
| `commands/` | 参数校验与事务编排 | 不写业务规则 |
| `infra/` | 技术设施：连接池、迁移、设置文件、钥匙串 | 不含业务规则 |

`domain/` 可以用 `crate::models` 与 `crate::infra::db`，**只是不能碰 tauri**。

### 2. 插入语句一律不列 `created_at` / `updated_at`

写空串会覆盖 DB 的 `datetime('now','localtime')` 默认值，且没有任何测试会红。

- **INSERT**：不列这两列，让 DB 填。
- **UPDATE**：**要**显式写 `updated_at = datetime('now','localtime')`（这条约定只针对 INSERT）。

### 3. 提示词铁律：模板文本里不得出现「IP」二字

实测 `qwen3:14b` 会把「IP」理解成网络协议里的地址，产出「IP数据池」类跑偏内容；**把「IP」全部替换后才切题**。

因此：
- 我们写的模板常量里**一个「IP」都不许有**，一律用「个人品牌」「人设」「创作者」。
- 设计文档 5.1 里那行 `⚠ 本文档中「IP」指个人品牌/自媒体人设` **不要照抄**——它本身就含「IP」二字，实测证明「显式解释」不如「彻底替换」。
- **用户的输入**（领域/观点里写「个人IP」）我们管不了，但那不是模板的锅。

这条要写成**单测护栏**，不是口头约定。

### 4. 本切片**不需要**新增迁移

`ip_profile` 的表结构在 `001_init.sql` 里已经是 S1 要的形状：

```sql
CREATE TABLE ip_profile (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  name          TEXT NOT NULL,
  domain        TEXT NOT NULL,
  persona       TEXT NOT NULL,
  tone          TEXT, audience TEXT, fixed_views TEXT, catchphrases TEXT,
  ending_tpl    TEXT, banned_topics TEXT, banned_words TEXT,
  created_at    TEXT DEFAULT (datetime('now','localtime')),
  updated_at    TEXT DEFAULT (datetime('now','localtime'))
);
```

**不要改 `001_init.sql`**（已定稿）。S1 的模型改动（时间字段变可空）**只改 Rust 侧**，不动 SQL。

### 5. 环境约定（已实测，勿改）

| 项 | 值 |
|---|---|
| 包管理器 | **pnpm**（本机 npm 损坏，禁止使用） |
| Rust 工具链 | `stable-x86_64-pc-windows-msvc` |
| 前端测试环境 | vitest `environment: 'node'`——本机 Node 22.13 缺 `zlib.createZstdDecompress`，jsdom 31 依赖的 undici 8 **import 阶段就崩**。本切片的测试不需要 DOM。**不要写组件测试**（需要 DOM），写 store / api 层测试。 |

---

## 文件结构

```
src-tauri/src/
├── domain/                      ← 新建
│   ├── mod.rs                   pub mod ip_profile; pub mod prompt;
│   ├── ip_profile.rs            校验 + 仓储（list / get / save）
│   └── prompt.rs                四段提示词拼装（纯函数）
├── commands/
│   └── ip.rs                    ← 新建：list_ips / get_ip_profile / save_ip_profile / preview_prompt
├── lib.rs                       ← 改：加 pub mod domain; 注册 4 个命令
└── models.rs                    ← 改：时间字段 → Option<String>
src-tauri/tests/
└── ip_profile_persistence.rs    ← 新建：真实 DB 的存取往返
src/
├── api/
│   └── ip.ts                    ← 新建
├── stores/
│   └── ip.ts                    ← 新建
├── types/
│   └── models.ts                ← 改：时间字段 → string | null；新增 PromptPreview
└── pages/
    └── IpProfile.vue            ← 改：表单 + 实时预览
```

---

## Task 1: models.rs 时间字段改 `Option<String>`

**Files:**
- Modify: `src-tauri/src/models.rs`
- Modify: `src/types/models.ts`
- Modify: `src-tauri/tests/model_defaults.rs`（若类型变化影响到它）

**背景：** 现在实体的 `created_at: String` 默认是空串。这个类型在说谎——「空串」既可能是「DB 填的」「没填」，也可能是「代码忘了填」。改成 `Option<String>` 后：`None` = 尚未持久化，`Some(s)` = DB 填了真实时间。这条是 S0 复审时明确推迟到 S1 的项。

- [ ] **Step 1: 写失败测试**

`src-tauri/src/models.rs` 的 `#[cfg(test)] mod tests` 里加：

```rust
    /// 时间字段必须是 `Option`：`None` 表示「尚未持久化，交给 DB 默认值」，
    /// `Some(s)` 表示「DB 已经填了真实时间」。
    ///
    /// 用 `String` + 空串默认会让「忘了填」与「DB 没填」不可区分——
    /// 而空串会覆盖掉 DB 的 `datetime('now','localtime')` 默认值。
    #[test]
    fn timestamp_fields_are_optional() {
        assert!(IpProfile::default().created_at.is_none());
        assert!(IpProfile::default().updated_at.is_none());
        assert!(Material::default().created_at.is_none());
        assert!(Article::default().created_at.is_none());
        assert!(Article::default().updated_at.is_none());
        assert!(PublishRecord::default().created_at.is_none());
        assert!(Comment::default().created_at.is_none());
        assert!(FeedbackDigest::default().created_at.is_none());
        assert!(PromptVersion::default().created_at.is_none());
        assert!(SourceConfig::default().created_at.is_none());
        assert!(TaskRun::default().started_at.is_none());
        assert!(TaskRun::default().ended_at.is_none());
    }
```

Run: `cargo test --manifest-path src-tauri/Cargo.toml timestamp_fields_are_optional`
Expected: **编译失败**（`Option<String>` 上没有 `.is_none()` 之外的 `is_none` 存在，但 `String` 没有 `is_none` 方法 → 编译错误）。

- [ ] **Step 2: 改 models.rs**

把下列字段的类型从 `String` 改成 `Option<String>`：

| 结构 | 字段 |
|---|---|
| `IpProfile` | `created_at`、`updated_at` |
| `Material` | `created_at` |
| `Article` | `created_at`、`updated_at` |
| `PublishRecord` | `created_at` |
| `Comment` | `created_at` |
| `FeedbackDigest` | `created_at` |
| `PromptVersion` | `created_at` |
| `SourceConfig` | `created_at` |
| `TaskRun` | `started_at`、`ended_at` |

每个字段的文档注释改成（原来是「由数据库默认值填充…插入时不要显式写这一列」）：

```rust
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
```

所有手写的 `impl Default` 里，这些字段一律改成 `None`：

```rust
            created_at: None,
```

> `ended_at` 原本已经是 `Option<String>`，保持不变（它的语义本来就是「还没结束」）。

- [ ] **Step 3: 改 TS 类型**

`src/types/models.ts` 里对应的字段改成 `string | null`：

```ts
  createdAt: string | null
  updatedAt: string | null
```

（`IpProfile` / `Material` / `Article` / `PublishRecord` / `Comment` / `FeedbackDigest` / `PromptVersion` / `SourceConfig` / `TaskRun` 全部同步；`TaskRun.startedAt` 与 `endedAt` 都是 `string | null`。）

- [ ] **Step 4: 跑测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml
pnpm typecheck
```

Expected: Rust 全绿；`vue-tsc` 零错误。

> `src-tauri/tests/model_defaults.rs` **不需要改**——它用原始 SQL 查 `created_at`，与 Rust 类型无关。

- [ ] **Step 5: 同步计划文档的 models.rs 代码块**

`docs/superpowers/plans/2026-12-10-s0-foundation.md` 的 Task 6 里内嵌了 `models.rs` 的**逐字副本**。改了真实文件就要同步副本。

同步方式（不要手改，用脚本）：
写一个一次性脚本，按 Task 标题定位围栏，把 Task 6 的 rust 代码块与 `src-tauri/src/models.rs` 逐行 diff；不一致就把代码块替换成文件内容。**校验完删掉脚本**。

- [ ] **Step 6: 提交**

```bash
git add src-tauri/src/models.rs src/types/models.ts \
        docs/superpowers/plans/2026-12-10-s0-foundation.md
git commit -m "refactor(models): 时间字段改 Option，区分未持久化与已填充"
```

---

## Task 2: domain/prompt.rs —— 四段提示词拼装

**Files:**
- Create: `src-tauri/src/domain/mod.rs`
- Create: `src-tauri/src/domain/prompt.rs`

**背景：** 设计文档 5.1 规定四段拼接、顺序固定：

```text
[系统] 人设 / 领域 / 语气 / 读者 / 固定观点 / 口头禅 / 结尾模板
[约束] 禁用话题与词表 / 字数区间 / 结构模板 / 禁止编造数据与引用 / 只输出正文
[历史] 上一周期反馈指令
[本次] 选题 + 素材摘要 + 输出格式要求
```

- [ ] **Step 1: 写 domain/mod.rs**

```rust
pub mod ip_profile;
pub mod prompt;
```

（`ip_profile` 模块 Task 3 才建，**先只写 `pub mod prompt;`**，Task 3 再加回来——否则编译不过。）

- [ ] **Step 2: 写失败测试**

`src-tauri/src/domain/prompt.rs` 先只放测试骨架与签名：

```rust
use crate::models::IpProfile;
use serde::{Deserialize, Serialize};

/// 四段提示词。顺序固定，便于定位问题（设计文档 5.1）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PromptPreview {
    /// [系统] 人设、领域、语气、读者、固定观点、口头禅、结尾模板
    pub system: String,
    /// [约束] 禁用话题与词表、字数区间、结构模板、禁止编造
    pub constraint: String,
    /// [历史] 上一周期反馈指令
    pub history: String,
    /// [本次] 选题 + 素材摘要 + 输出格式要求
    pub current: String,
    /// 四段拼好的完整提示词
    pub full: String,
}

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
    /// 本次素材摘要
    pub material_summary: Option<&'a str>,
}

pub fn build(profile: &IpProfile, options: &PromptOptions<'_>) -> PromptPreview {
    unimplemented!("待实现")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> IpProfile {
        IpProfile {
            id: 1,
            name: "老王".into(),
            domain: "后端架构".into(),
            persona: "十年后端，写过 3 个亿用户的后端系统".into(),
            tone: "冷静、克制、爱举反例".into(),
            audience: "工作 3-8 年的后端工程师".into(),
            fixed_views: "不要为了追求新而重写老系统".into(),
            catchphrases: "先说结论".into(),
            ending_tpl: "评论区聊聊你踩过的坑".into(),
            banned_topics: Some("政治, 娱乐八卦".into()),
            banned_words: Some("最, 第一".into()),
            created_at: None,
            updated_at: None,
        }
    }

    /// 铁律护栏：模板常量里不得出现「IP」二字。
    ///
    /// 实测 `qwen3:14b` 会把「IP」理解成网络协议里的地址，
    /// 产出「IP数据池」类跑偏内容；把「IP」全部替换后才切题。
    #[test]
    fn template_constants_never_contain_ip() {
        for (name, tpl) in [
            ("SYSTEM", SYSTEM_TEMPLATE),
            ("CONSTRAINT", CONSTRAINT_TEMPLATE),
            ("HISTORY", HISTORY_TEMPLATE),
            ("CURRENT", CURRENT_TEMPLATE),
        ] {
            assert!(
                !tpl.to_uppercase().contains("IP"),
                "{name} 模板里出现了「IP」，实测会把模型带偏到网络协议：{tpl}"
            );
        }
    }

    /// 组装出来的完整提示词也不能含「IP」——前提是用户自己的字段里没有。
    #[test]
    fn assembled_prompt_has_no_ip_when_profile_has_none() {
        let p = build(&profile(), &PromptOptions::default());
        assert!(
            !p.full.to_uppercase().contains("IP"),
            "完整提示词里出现了「IP」：{}",
            p.full
        );
    }

    /// 系统段必须把七个人设字段都带上。
    #[test]
    fn system_segment_contains_every_profile_field() {
        let p = build(&profile(), &PromptOptions::default());
        for field in [
            "十年后端，写过 3 个亿用户的后端系统",
            "后端架构",
            "冷静、克制、爱举反例",
            "工作 3-8 年的后端工程师",
            "不要为了追求新而重写老系统",
            "先说结论",
            "评论区聊聊你踩过的坑",
        ] {
            assert!(p.system.contains(field), "系统段缺少 {field}：{}", p.system);
        }
    }

    /// 可空字段没填时用占位符，**不能留空、也不能出现 "None"**。
    #[test]
    fn missing_optional_fields_use_placeholder() {
        let mut p = profile();
        p.tone = None;
        p.audience = None;
        let preview = build(&p, &PromptOptions::default());
        assert!(preview.system.contains(UNSET_PLACEHOLDER), "系统段：{}", preview.system);
        assert!(!preview.system.contains("None"), "系统段出现了 None：{}", preview.system);
    }

    /// 约束段必须列出禁用话题与禁用词。
    #[test]
    fn constraint_segment_lists_banned_items() {
        let preview = build(&profile(), &PromptOptions::default());
        assert!(preview.constraint.contains("政治"), "约束段：{}", preview.constraint);
        assert!(preview.constraint.contains("第一"), "约束段：{}", preview.constraint);
    }

    /// 四段顺序固定——顺序变了会让「定位问题」这件事失效。
    #[test]
    fn segments_are_joined_in_fixed_order() {
        let preview = build(&profile(), &PromptOptions::default());
        let i_sys = preview.full.find("[系统]").expect("缺系统段");
        let i_con = preview.full.find("[约束]").expect("缺约束段");
        let i_his = preview.full.find("[历史]").expect("缺历史段");
        let i_cur = preview.full.find("[本次]").expect("缺本次段");
        assert!(i_sys < i_con && i_con < i_his && i_his < i_cur, "顺序错了：{}", preview.full);
        // 四段之间空一行
        assert!(preview.full.contains("\n\n[约束]"));
    }

    /// 没有反馈指令时，历史段要说清楚是「暂无」，不能是空白。
    #[test]
    fn history_segment_explains_when_no_digest_yet() {
        let preview = build(&profile(), &PromptOptions::default());
        assert!(preview.history.contains("[历史]"));
        assert!(preview.history.contains("暂无"), "历史段：{}", preview.history);
    }

    /// 没有选题时，本次段要说清楚是「尚未选题」。
    #[test]
    fn current_segment_explains_when_no_topic_yet() {
        let preview = build(&profile(), &PromptOptions::default());
        assert!(preview.current.contains("[本次]"));
        assert!(preview.current.contains("尚未选题"), "本次段：{}", preview.current);
    }

    /// 输出格式必须用**文字**描述，不能写字面量 `\n`。
    ///
    /// 字面的反斜杠 n 会被模型原样吐进正文（输出里出现 `\n` 两个字符）；
    /// 真实换行又会把这一行撑成三行、预览里读起来莫名其妙。
    #[test]
    fn output_format_is_described_in_words_not_escape_sequences() {
        let preview = build(&profile(), &PromptOptions::default());
        assert!(
            preview.current.contains("空一行"),
            "本次段应说明「标题、空一行、正文」：{}",
            preview.current
        );
        assert!(
            !preview.current.contains("\\n"),
            "本次段里出现了字面的 \\n，模型会原样吐进正文：{}",
            preview.current
        );
    }

    /// 传了反馈指令与选题时，历史段/本次段要用真实值。
    #[test]
    fn provided_values_replace_placeholders() {
        let preview = build(
            &profile(),
            &PromptOptions {
                directives: Some("多用反例，少用口号"),
                topic: Some("为什么我不推荐微服务"),
                material_summary: Some("某公司拆分失败的复盘"),
                ..Default::default()
            },
        );
        assert!(preview.history.contains("多用反例，少用口号"));
        assert!(preview.current.contains("为什么我不推荐微服务"));
        assert!(preview.current.contains("某公司拆分失败的复盘"));
    }
}
```

- [ ] **Step 3: 运行测试确认失败**

```bash
cargo test --manifest-path src-tauri/Cargo.toml domain::prompt
```

Expected: **编译失败**——`SYSTEM_TEMPLATE` 等常量未定义（`cannot find value`），`build` 是 `unimplemented!` 会 panic。

- [ ] **Step 4: 写实现**

在 `prompt.rs` 的 `build` 之前加常量：

```rust
/// 可空字段没填时的占位符。**不能留空、也不能写 "None"**——
/// 空值会让模型以为「这一项作者有意留白」。
pub const UNSET_PLACEHOLDER: &str = "（未设置）";

/// 系统段模板。
///
/// **铁律：模板里不得出现「IP」二字**（见 `template_constants_never_contain_ip`）。
/// 一律用「个人品牌」「人设」「创作者」。
const SYSTEM_TEMPLATE: &str = "\
[系统] 人设：{persona} ｜ 领域：{domain} ｜ 语气：{tone} ｜ 读者：{audience}
固定观点：{fixed_views} ｜ 口头禅：{catchphrases} ｜ 结尾模板：{ending_tpl}
⚠ 全文只谈个人品牌的内容创作，与网络协议、地址、端口等无关。";

/// 约束段模板。
const CONSTRAINT_TEMPLATE: &str = "\
[约束] 禁用话题：{banned_topics}
禁用词：{banned_words}
字数区间：{word_range}
结构：{structure}
禁止编造数据与引用；只输出正文，禁止输出代码块。";

/// 历史段模板。
const HISTORY_TEMPLATE: &str = "[历史] 上一周期反馈指令：{directives}";

/// 本次段模板。
///
/// 输出格式用**文字描述**而不是 `标题\n\n正文` 这种字面记号：
/// 写成字面的反斜杠 n，模型可能原样吐出 `\n` 两个字符；
/// 写成真实换行，又会把这一行撑成三行、预览里读起来莫名其妙。
const CURRENT_TEMPLATE: &str = "\
[本次] 选题：{topic}
素材摘要：{material_summary}
输出格式：先输出标题，空一行，再输出正文；纯文本，不要 JSON 包裹。";

/// 默认字数区间。S7 接提示词版本后由生效版本覆盖。
pub const DEFAULT_WORD_RANGE: &str = "1200-2000 字";

/// 默认结构模板。S7 接提示词版本后由生效版本覆盖。
pub const DEFAULT_STRUCTURE: &str = "标题 + 3-5 个小节 + 结尾互动段";

/// 历史段在没有复盘摘要时的说明。
const NO_DIGEST_HINT: &str = "暂无（这是第一次生成，还没有复盘反馈）";

/// 本次段在没有选题时的说明。
const NO_TOPIC_HINT: &str = "尚未选题（请到创作台点选素材）";

/// 本次段在没有素材摘要时的说明。
const NO_MATERIAL_HINT: &str = "暂无（尚未选择素材）";
```

`build` 的实现：

```rust
/// 拼装四段提示词。
///
/// **纯函数**：不碰数据库、不碰文件，同样的入参永远得到同样的输出——
/// 这样「改人设 → 预览变化」可以直接在测试里断言。
pub fn build(profile: &IpProfile, options: &PromptOptions<'_>) -> PromptPreview {
    let system = SYSTEM_TEMPLATE
        .replace("{persona}", &text(profile.persona.trim()))
            .replace("{domain}", &text(profile.domain.trim()))
            .replace("{tone}", &opt_text(profile.tone.as_deref()))
            .replace("{audience}", &opt_text(profile.audience.as_deref()))
            .replace("{fixed_views}", &opt_text(profile.fixed_views.as_deref()))
            .replace("{catchphrases}", &opt_text(profile.catchphrases.as_deref()))
            .replace("{ending_tpl}", &opt_text(profile.ending_tpl.as_deref()));

    let constraint = CONSTRAINT_TEMPLATE
        .replace("{banned_topics}", &list_text(profile.banned_topics.as_deref(), "无"))
        .replace("{banned_words}", &list_text(profile.banned_words.as_deref(), "无"))
        .replace("{word_range}", DEFAULT_WORD_RANGE)
        .replace("{structure}", DEFAULT_STRUCTURE);

    let history = HISTORY_TEMPLATE.replace(
        "{directives}",
        &fallback_text(options.directives, NO_DIGEST_HINT),
    );

    let current = CURRENT_TEMPLATE
        .replace("{topic}", &fallback_text(options.topic, NO_TOPIC_HINT))
        .replace(
            "{material_summary}",
            &fallback_text(options.material_summary, NO_MATERIAL_HINT),
        );

    let full = format!("{system}\n\n{constraint}\n\n{history}\n\n{current}");

    PromptPreview { system, constraint, history, current, full }
}

/// 必填文本：空就退化成占位符（必填字段在 domain::ip_profile::validate 里拦，
/// 这里只是兜底，避免提示词里出现空白冒号）。
fn text(v: &str) -> String {
    if v.is_empty() { UNSET_PLACEHOLDER.to_string() } else { v.to_string() }
}

/// 可选文本：`None` 或空白串 → 占位符。
fn opt_text(v: Option<&str>) -> String {
    match v.map(str::trim) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => UNSET_PLACEHOLDER.to_string(),
    }
}

/// 可选文本：`None` 或空白串 → **指定的说明文案**（不是通用占位符）。
///
/// 历史段与本次段用这个：通用占位符「（未设置）」在那里语义太弱，
/// 「暂无（这是第一次生成，还没有复盘反馈）」才说清了原因。
fn fallback_text(v: Option<&str>, fallback: &str) -> String {
    match v.map(str::trim) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => fallback.to_string(),
    }
}

/// 逗号分隔的列表：空 → 给定兜底值。
fn list_text(v: Option<&str>, fallback: &str) -> String {
    match v.map(str::trim) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => fallback.to_string(),
    }
}
```

> 历史段/本次段用 `fallback_text`（各自的说明文案），人设里的可空字段用 `opt_text`
> （通用占位符「（未设置）」）。
> **必须保证**：`directives` 为 `None` 时历史段含「暂无」，`topic` 为 `None` 时本次段含「尚未选题」。

- [ ] **Step 5: 运行测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml domain::prompt
```

Expected: 10 个测试全绿。

- [ ] **Step 6: 提交**

```bash
git add src-tauri/src/domain/
git commit -m "feat(domain): 四段提示词拼装与「模板不含 IP」铁律护栏"
```

---

## Task 3: domain/ip_profile.rs —— 校验与仓储

**Files:**
- Create: `src-tauri/src/domain/ip_profile.rs`
- Modify: `src-tauri/src/domain/mod.rs`（加 `pub mod ip_profile;`）

- [ ] **Step 1: 写失败测试**

`src-tauri/src/domain/ip_profile.rs`：

```rust
use crate::infra::db::{conn, DbPool};
use crate::models::IpProfile;
use rusqlite::params;

const COLUMNS: &str = "id, name, domain, persona, tone, audience, fixed_views, \
                       catchphrases, ending_tpl, banned_topics, banned_words, \
                       created_at, updated_at";

/// 必填字段校验。错误文案直接可展示给用户。
pub fn validate(profile: &IpProfile) -> Result<(), String> {
    if profile.name.trim().is_empty() {
        return Err("人设名称不能为空".to_string());
    }
    if profile.domain.trim().is_empty() {
        return Err("领域不能为空".to_string());
    }
    if profile.persona.trim().is_empty() {
        return Err("人设描述不能为空".to_string());
    }
    Ok(())
}

pub fn list(pool: &DbPool) -> Result<Vec<IpProfile>, String> {
    unimplemented!("待实现")
}

pub fn get(pool: &DbPool, id: i64) -> Result<IpProfile, String> {
    unimplemented!("待实现")
}

pub fn save(pool: &DbPool, profile: &IpProfile) -> Result<IpProfile, String> {
    unimplemented!("待实现")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> IpProfile {
        IpProfile {
            id: 0,
            name: "老王".into(),
            domain: "后端架构".into(),
            persona: "十年后端".into(),
            tone: None,
            audience: None,
            fixed_views: None,
            catchphrases: None,
            ending_tpl: None,
            banned_topics: None,
            banned_words: None,
            created_at: None,
            updated_at: None,
        }
    }

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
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

    /// 必填字段为空要拦住，且文案要说清是哪个字段。
    #[test]
    fn validate_rejects_missing_required_fields() {
        let mut p = profile();
        p.name = "  ".into();
        let err = validate(&p).unwrap_err();
        assert!(err.contains("名称"), "实际: {err}");

        let mut p = profile();
        p.domain = String::new();
        assert!(validate(&p).unwrap_err().contains("领域"));

        let mut p = profile();
        p.persona = String::new();
        assert!(validate(&p).unwrap_err().contains("人设描述"));

        assert!(validate(&profile()).is_ok());
    }

    /// 保存后能读回，且**时间戳由数据库填**（插入语句不列时间列）。
    #[test]
    fn save_then_get_round_trips_and_fills_timestamps() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &profile()).expect("保存人设");
        assert!(saved.id > 0, "新建应拿到自增 id");
        assert!(
            is_db_datetime(saved.created_at.as_deref()),
            "created_at 应由数据库默认值填充出真时间，实际: {:?}",
            saved.created_at
        );
        assert!(
            is_db_datetime(saved.updated_at.as_deref()),
            "updated_at 应由数据库默认值填充出真时间，实际: {:?}",
            saved.updated_at
        );

        let got = get(&pool, saved.id).expect("读取人设");
        assert_eq!(got.name, "老王");
        assert_eq!(got.domain, "后端架构");
        assert_eq!(got.persona, "十年后端");
        assert_eq!(got.tone, None, "未填的可空字段应读回 None，而不是空串");
    }

    /// 更新已有记录：字段改了要生效，updated_at 要刷新。
    #[test]
    fn update_changes_fields_and_refreshes_updated_at() {
        let (_dir, pool) = temp_pool();
        let mut saved = save(&pool, &profile()).expect("保存人设");
        // 让 updated_at 与 created_at 不同，才能看出它被刷新了
        let conn = conn(&pool).expect("取连接");
        conn.execute(
            "UPDATE ip_profile SET updated_at = '2000-01-01 00:00:00' WHERE id = ?1",
            params![saved.id],
        )
        .expect("改时间");

        saved.name = "老李".into();
        let updated = save(&pool, &saved).expect("更新人设");
        assert_eq!(updated.name, "老李");
        assert_ne!(
            updated.updated_at.as_deref(),
            Some("2000-01-01 00:00:00"),
            "updated_at 应被刷新"
        );
        assert_eq!(
            list(&pool).expect("列出人设").len(),
            1,
            "更新不应新增行"
        );
    }

    /// 更新不存在的 id 要报错，不能静默成功。
    #[test]
    fn update_of_missing_id_fails() {
        let (_dir, pool) = temp_pool();
        let mut p = profile();
        p.id = 999;
        let err = save(&pool, &p).unwrap_err();
        assert!(err.contains("不存在"), "实际: {err}");
    }

    /// 必填字段为空时不能落库。
    #[test]
    fn save_rejects_invalid_profile() {
        let (_dir, pool) = temp_pool();
        let mut p = profile();
        p.name = String::new();
        assert!(save(&pool, &p).is_err());
        assert!(list(&pool).expect("列出人设").is_empty(), "校验失败不应写库");
    }

    /// 列表按 id 升序。
    #[test]
    fn list_returns_profiles_ordered_by_id() {
        let (_dir, pool) = temp_pool();
        let mut a = profile();
        a.name = "甲".into();
        save(&pool, &a).expect("保存甲");
        let mut b = profile();
        b.name = "乙".into();
        save(&pool, &b).expect("保存乙");
        let names: Vec<String> = list(&pool).expect("列出").into_iter().map(|p| p.name).collect();
        assert_eq!(names, vec!["甲".to_string(), "乙".to_string()]);
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

```bash
cargo test --manifest-path src-tauri/Cargo.toml domain::ip_profile
```

Expected: **panic**——`list`/`get`/`save` 是 `unimplemented!`。

- [ ] **Step 3: 写实现**

把三个 `unimplemented!` 换成真实现：

```rust
/// 列出全部人设，按 id 升序。
pub fn list(pool: &DbPool) -> Result<Vec<IpProfile>, String> {
    let conn = conn(pool)?;
    let sql = format!("SELECT {COLUMNS} FROM ip_profile ORDER BY id");
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("准备人设列表查询失败: {e}"))?;
    let rows = stmt
        .query_map([], row_to_profile)
        .map_err(|e| format!("查询人设列表失败: {e}"))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取人设列表出错: {e}"))?);
    }
    Ok(out)
}

/// 读取单个人设。
pub fn get(pool: &DbPool, id: i64) -> Result<IpProfile, String> {
    let conn = conn(pool)?;
    let sql = format!("SELECT {COLUMNS} FROM ip_profile WHERE id = ?1");
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("准备人设查询失败: {e}"))?;
    let row = stmt
        .query_row(params![id], row_to_profile)
        .map_err(|e| format!("人设不存在或读取失败: {e}"))?;
    Ok(row)
}

/// 新建或更新人设，返回**落库后**的那份（含 id 与数据库填的时间戳）。
///
/// `id == 0` 表示新建；`id > 0` 表示更新。
/// **INSERT 不列 created_at / updated_at**（让 DB 填默认值）；
/// **UPDATE 显式写 updated_at**（否则改了内容看不到更新时间）。
pub fn save(pool: &DbPool, profile: &IpProfile) -> Result<IpProfile, String> {
    validate(profile)?;
    let conn = conn(pool)?;
    let id = if profile.id > 0 {
        let n = conn
            .execute(
                "UPDATE ip_profile SET name = ?1, domain = ?2, persona = ?3, tone = ?4,
                 audience = ?5, fixed_views = ?6, catchphrases = ?7, ending_tpl = ?8,
                 banned_topics = ?9, banned_words = ?10,
                 updated_at = datetime('now','localtime')
                 WHERE id = ?11",
                params![
                    profile.name.trim(),
                    profile.domain.trim(),
                    profile.persona.trim(),
                    profile.tone,
                    profile.audience,
                    profile.fixed_views,
                    profile.catchphrases,
                    profile.ending_tpl,
                    profile.banned_topics,
                    profile.banned_words,
                    profile.id,
                ],
            )
            .map_err(|e| format!("更新人设失败: {e}"))?;
        if n == 0 {
            return Err("人设不存在，可能已被删除".to_string());
        }
        profile.id
    } else {
        conn.execute(
            "INSERT INTO ip_profile (name, domain, persona, tone, audience, fixed_views,
             catchphrases, ending_tpl, banned_topics, banned_words)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                profile.name.trim(),
                profile.domain.trim(),
                profile.persona.trim(),
                profile.tone,
                profile.audience,
                profile.fixed_views,
                profile.catchphrases,
                profile.ending_tpl,
                profile.banned_topics,
                profile.banned_words,
            ],
        )
        .map_err(|e| format!("新建人设失败: {e}"))?;
        conn.last_insert_rowid()
    };
    get(pool, id)
}

/// 行 → 实体。
///
/// 可空列用 `Option<String>` 读：DB 里是 NULL 就是 `None`，
/// **不能读成空串**（空串与「没填」不可区分）。
fn row_to_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<IpProfile> {
    Ok(IpProfile {
        id: row.get(0)?,
        name: row.get(1)?,
        domain: row.get(2)?,
        persona: row.get(3)?,
        tone: row.get(4)?,
        audience: row.get(5)?,
        fixed_views: row.get(6)?,
        catchphrases: row.get(7)?,
        ending_tpl: row.get(8)?,
        banned_topics: row.get(9)?,
        banned_words: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}
```

- [ ] **Step 4: 运行测试确认通过**

```bash
cargo test --manifest-path src-tauri/Cargo.toml domain::ip_profile
```

Expected: 6 个测试全绿。

- [ ] **Step 5: 提交**

```bash
git add src-tauri/src/domain/
git commit -m "feat(domain): 人设必填校验与存取仓储，时间戳交给数据库填"
```

---

## Task 4: 命令层 —— 人设读写与提示词预览

**Files:**
- Create: `src-tauri/src/commands/ip.rs`
- Modify: `src-tauri/src/commands/mod.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: 写命令**

`src-tauri/src/commands/ip.rs`：

```rust
use crate::domain::ip_profile;
use crate::domain::prompt::{self, PromptOptions, PromptPreview};
use crate::models::IpProfile;
use crate::state::AppState;

/// 列出全部人设。
#[tauri::command]
pub async fn list_ips(state: tauri::State<'_, AppState>) -> Result<Vec<IpProfile>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || ip_profile::list(&pool))
        .await
        .map_err(|e| format!("读取人设列表任务失败: {e}"))?
}

/// 读取单个人设。
#[tauri::command]
pub async fn get_ip_profile(
    state: tauri::State<'_, AppState>,
    id: i64,
) -> Result<IpProfile, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || ip_profile::get(&pool, id))
        .await
        .map_err(|e| format!("读取人设任务失败: {e}"))?
}

/// 新建或更新人设。返回**落库后**的那份（含 id 与数据库填的时间戳）。
#[tauri::command]
pub async fn save_ip_profile(
    state: tauri::State<'_, AppState>,
    profile: IpProfile,
) -> Result<IpProfile, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || ip_profile::save(&pool, &profile))
        .await
        .map_err(|e| format!("保存人设任务失败: {e}"))?
}

/// 预览四段提示词。
///
/// 入参是**前端表单当前状态**——可以还没保存。
/// 这样「改一个字，右侧立刻变」不需要先落盘。
///
/// 纯函数（不碰数据库），所以不需要 `spawn_blocking`。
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

`src-tauri/src/commands/mod.rs`：

```rust
pub mod ip;
pub mod settings;
```

`src-tauri/src/lib.rs`：第 1 行附近加 `pub mod domain;`，并在 `invoke_handler` 里注册四个命令：

```rust
        .invoke_handler(tauri::generate_handler![
            commands::settings::get_settings,
            commands::settings::save_settings,
            commands::settings::ping,
            commands::ip::list_ips,
            commands::ip::get_ip_profile,
            commands::ip::save_ip_profile,
            commands::ip::preview_prompt,
        ])
```

- [ ] **Step 2: 编译验证**

```bash
cargo build --manifest-path src-tauri/Cargo.toml
```

Expected: 编译通过，**无警告**。

- [ ] **Step 3: 加一条命令层的集成测试**

新建 `src-tauri/tests/ip_profile_persistence.rs`：

```rust
//! 人设的存取往返（真实数据库）。
//!
//! 命令层只做编排，真正的护栏在 domain 层；
//! 这里验证「领域层 + 真实 schema」能对上——
//! 尤其是「插入不列时间列」这条约定在真实 SQL 下确实生效。

use ip_desk_lib::domain::ip_profile;
use ip_desk_lib::infra::db;
use ip_desk_lib::models::IpProfile;

#[test]
fn profile_round_trips_through_real_database() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let pool = db::open(&dir.path().join("ip.db")).expect("打开数据库");

    let profile = IpProfile {
        id: 0,
        name: "老王".into(),
        domain: "后端架构".into(),
        persona: "十年后端".into(),
        tone: Some("冷静".into()),
        audience: None,
        fixed_views: None,
        catchphrases: None,
        ending_tpl: None,
        banned_topics: None,
        banned_words: None,
        created_at: None,
        updated_at: None,
    };

    let saved = ip_profile::save(&pool, &profile).expect("保存人设");
    assert!(saved.id > 0);
    assert!(is_db_datetime(saved.created_at.as_deref()), "created_at 应由 DB 默认值填出真时间，实际: {:?}", saved.created_at);
    assert!(is_db_datetime(saved.updated_at.as_deref()), "updated_at 应由 DB 默认值填出真时间，实际: {:?}", saved.updated_at);
    assert_eq!(saved.tone.as_deref(), Some("冷静"));
    assert_eq!(saved.audience, None, "未填字段应读回 None 而不是空串");
}

/// 值形如 `2026-12-10 18:22:33`（DB 的 `datetime('now','localtime')`）。
///
/// 断言「非空」不够：代码在 INSERT 里写 `created_at = ''` 会读回 `Some("")`，
/// `is_some()` 照样成立——「插入不列时间列」这条约定就守不住了。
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
```

Run: `cargo test --manifest-path src-tauri/Cargo.toml --test ip_profile_persistence`
Expected: 1 passed。

- [ ] **Step 4: 提交**

```bash
git add src-tauri/src/commands/ src-tauri/src/lib.rs src-tauri/tests/
git commit -m "feat(ip): 人设读写与提示词预览命令"
```

---

## Task 5: 前端 api 层与 store

**Files:**
- Create: `src/api/ip.ts`
- Create: `src/stores/ip.ts`
- Modify: `src/types/models.ts`

- [ ] **Step 1: 加类型**

`src/types/models.ts` 末尾加：

```ts
/** 四段提示词预览（后端 `domain::prompt::build` 的输出）。 */
export interface PromptPreview {
  system: string
  constraint: string
  history: string
  current: string
  full: string
}
```

- [ ] **Step 2: 写 api 层**

`src/api/ip.ts`：

```ts
import { invokeApi } from './client'
import type { IpProfile, PromptPreview } from '../types/models'

export const listIps = () => invokeApi<IpProfile[]>('list_ips')

export const getIpProfile = (id: number) => invokeApi<IpProfile>('get_ip_profile', { id })

/**
 * 新建或更新人设。返回**落库后**的那份（含 id 与数据库填的时间戳），
 * 调用方必须用返回值覆盖草稿——否则界面上的 id 还是 0。
 */
export const saveIpProfile = (profile: IpProfile) =>
  invokeApi<IpProfile>('save_ip_profile', { profile })

/**
 * 预览四段提示词。入参是表单当前状态，可以还没保存。
 *
 * 后端的 `directives` 参数是 `Option<String>`——Tauri v2 对缺失的 `Option` 键
 * 直接给 `None`（`CommandItem::deserialize_option` → `visit_none`），
 * 所以这里**不传** `directives` 不会报错。
 */
export const previewPrompt = (profile: IpProfile) =>
  invokeApi<PromptPreview>('preview_prompt', { profile })
```

- [ ] **Step 3: 写失败测试**

`src/api/__tests__/ip.test.ts`：

```ts
import { describe, expect, it, vi } from 'vitest'

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }))

vi.mock('@tauri-apps/api/core', () => ({
  invoke: invokeMock,
}))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 与 settings.test.ts 同样替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { listIps, saveIpProfile, previewPrompt } from '../ip'

describe('ip api', () => {
  it('list_ips 调用 list_ips 命令且不带参数', async () => {
    invokeMock.mockResolvedValue([])
    await listIps()
    expect(invokeMock).toHaveBeenCalledWith('list_ips', undefined)
  })

  it('save_ip_profile 把 profile 放进 settings 之外的具名参数', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    const profile = { id: 0, name: '老王' } as never
    await saveIpProfile(profile)
    expect(invokeMock).toHaveBeenCalledWith('save_ip_profile', { profile })
  })

  it('preview_prompt 把表单当前状态传过去', async () => {
    invokeMock.mockResolvedValue({ system: 's' })
    const profile = { id: 0, name: '老王' } as never
    await previewPrompt(profile)
    expect(invokeMock).toHaveBeenCalledWith('preview_prompt', { profile })
  })
})
```

> `invokeApi(cmd, args?)` 在 `args` 为 `undefined` 时调的是 `invoke<T>(cmd, undefined)`
> ——与 `src/api/__tests__/settings.test.ts` 里已固化的形态一致（那里断言的是
> `mock.calls[0][1]` 为 `undefined`）。**实现者要核对实际调用形态**：
> `invoke` 的第二参省略与传 `undefined` 在 mock 记录里可能不同。
> 断言按实际形态写，别照抄。

- [ ] **Step 4: 运行测试确认通过**

```bash
pnpm test
```

Expected: S0 基线 3 个 + api 层 3 个 = 6 个通过（store 的 3 个在 Step 7 加）。

- [ ] **Step 5: 写 store**

`src/stores/ip.ts`：

```ts
import { defineStore } from 'pinia'
import { ref } from 'vue'
import { getIpProfile, listIps, saveIpProfile, previewPrompt } from '../api/ip'
import { withToast } from '../api/client'
import type { IpProfile, PromptPreview } from '../types/models'

/** 空白人设草稿。新建时用这个。 */
export function emptyProfile(): IpProfile {
  return {
    id: 0,
    name: '',
    domain: '',
    persona: '',
    tone: null,
    audience: null,
    fixedViews: null,
    catchphrases: null,
    endingTpl: null,
    bannedTopics: null,
    bannedWords: null,
    createdAt: null,
    updatedAt: null,
  }
}

/** 预览的防抖间隔（毫秒）。 */
const PREVIEW_DEBOUNCE_MS = 300

export const useIpStore = defineStore('ip', () => {
  /** 已保存的人设列表 */
  const ips = ref<IpProfile[]>([])
  /** 表单当前草稿（可能未保存） */
  const draft = ref<IpProfile>(emptyProfile())
  /** 当前选中的人设 id */
  const currentId = ref<number | null>(null)
  /** 四段提示词预览 */
  const preview = ref<PromptPreview | null>(null)

  let timer: ReturnType<typeof setTimeout> | null = null

  /** 拉取人设列表。 */
  async function loadIps(): Promise<void> {
    const list = await withToast(listIps(), '读取人设列表')
    if (list) ips.value = list
  }

  /** 选中一个人设并载入草稿。 */
  async function select(id: number): Promise<void> {
    const p = await withToast(getIpProfile(id), '读取人设')
    if (p) {
      currentId.value = p.id
      draft.value = { ...p }
      schedulePreview()
    }
  }

  /** 新建空白草稿。 */
  function createNew(): void {
    currentId.value = null
    draft.value = emptyProfile()
    preview.value = null
  }

  /** 保存草稿。成功后用**落库后**的那份覆盖草稿。 */
  async function save(): Promise<boolean> {
    const saved = await withToast(saveIpProfile(draft.value), '保存人设')
    if (!saved) return false
    draft.value = { ...saved }
    currentId.value = saved.id
    await loadIps()
    schedulePreview()
    return true
  }

  /** 防抖地刷新预览——每次输入都调后端太吵。 */
  function schedulePreview(): void {
    if (timer) clearTimeout(timer)
    timer = setTimeout(() => {
      timer = null
      void refreshPreview()
    }, PREVIEW_DEBOUNCE_MS)
  }

  /** 立即刷新预览。 */
  async function refreshPreview(): Promise<void> {
    const p = await withToast(previewPrompt(draft.value), '生成提示词预览')
    if (p) preview.value = p
  }

  return { ips, draft, currentId, preview, loadIps, select, createNew, save, schedulePreview, refreshPreview }
})
```

- [ ] **Step 6: 写 store 的失败测试**

`src/stores/__tests__/ip.test.ts`：

```ts
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { setActivePinia, createPinia } from 'pinia'

const { previewMock, saveMock, listMock } = vi.hoisted(() => ({
  previewMock: vi.fn(),
  saveMock: vi.fn(),
  listMock: vi.fn(),
}))

vi.mock('../../api/ip', () => ({
  listIps: listMock,
  saveIpProfile: saveMock,
  previewPrompt: previewMock,
  getIpProfile: vi.fn(),
}))

vi.mock('../../api/client', () => ({
  withToast: async (p: Promise<unknown>) => p,
}))

import { useIpStore } from '../ip'

describe('ip store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.useFakeTimers()
    previewMock.mockReset()
    saveMock.mockReset()
    listMock.mockReset()
  })

  it('schedulePreview 会防抖：连续调用只发一次请求', async () => {
    previewMock.mockResolvedValue({ system: 's', constraint: 'c', history: 'h', current: 'c2', full: 'f' })
    const store = useIpStore()
    store.schedulePreview()
    store.schedulePreview()
    store.schedulePreview()
    expect(previewMock).not.toHaveBeenCalled()
    vi.advanceTimersByTime(300)
    // 定时器回调里同步调用 previewPrompt，所以推进时间后立刻能断言。
    // （若这里的 await 让断言跑在微任务之前，改为 await Promise.resolve() 若干次。）
    await Promise.resolve()
    expect(previewMock).toHaveBeenCalledTimes(1)
  })

  it('预览用的是草稿当前状态', async () => {
    previewMock.mockResolvedValue({ system: 's', constraint: 'c', history: 'h', current: 'c2', full: 'f' })
    const store = useIpStore()
    store.draft.name = '老王'
    await store.refreshPreview()
    expect(previewMock).toHaveBeenCalledWith(expect.objectContaining({ name: '老王' }))
  })

  it('保存成功后用落库返回的那份覆盖草稿', async () => {
    saveMock.mockResolvedValue({ id: 7, name: '老王', createdAt: '2026-01-01 00:00:00', updatedAt: '2026-01-01 00:00:00' })
    listMock.mockResolvedValue([])
    const store = useIpStore()
    store.draft.name = '老王'
    const ok = await store.save()
    expect(ok).toBe(true)
    expect(store.draft.id).toBe(7)
    expect(store.currentId).toBe(7)
  })
})
```

> `vi.waitFor` 在 fake timers 下可能不生效。实现者要验证；
> 若不生效，改用 `await Promise.resolve()` 若干次，或 `vi.advanceTimersByTime(300)` 后
> `await vi.runAllTicks()`。

- [ ] **Step 7: 运行测试确认通过**

```bash
pnpm test
```

Expected: 全绿。

- [ ] **Step 8: 提交**

```bash
git add src/api/ src/stores/ src/types/models.ts
git commit -m "feat(web): 人设 api 层与 store，预览防抖刷新"
```

---

## Task 6: 人设配置页（表单 + 实时预览）

**Files:**
- Modify: `src/pages/IpProfile.vue`
- Modify: `src/stores/ip.ts`（加 `cancelPreview`）
- Modify: `src/stores/__tests__/ip.test.ts`（补 select / createNew 两条测试）

- [ ] **Step 1: 写页面**

`src/pages/IpProfile.vue` 整体替换：

```vue
<script setup lang="ts">
import { computed, onMounted, onUnmounted, watch } from 'vue'
import {
  NButton, NCard, NForm, NFormItem,
  NInput, NSelect, NSpace, NSpin, NTag, NText,
} from 'naive-ui'
import { useIpStore } from '../stores/ip'

const store = useIpStore()

/** 人设下拉项。 */
const options = computed(() =>
  store.ips.map((p) => ({ label: p.name || `未命名 #${p.id}`, value: p.id })),
)

/**
 * 表单字段 → 草稿字段的映射。
 *
 * `optional: true` 的字段在 Rust 侧是 `Option<String>`，
 * 空串要存成 `null`（读回来时才能区分「没填」和「填了空」）。
 *
 * **必填三字段（name / domain / persona）在 Rust 侧是 `String` 而不是 `Option<String>`**——
 * 存 `null` 会让后端反序列化直接失败。所以必填字段的空串就是空串，
 * 由后端的 `validate()` 拦下并给出中文错误。
 */
const FIELDS = [
  { key: 'name', label: '人设名称', type: 'input', optional: false, placeholder: '例：老王聊后端' },
  { key: 'domain', label: '领域', type: 'input', optional: false, placeholder: '例：后端架构与工程效率' },
  { key: 'persona', label: '人设描述', type: 'textarea', optional: false, placeholder: '你是谁、做过什么、读者为什么信你' },
  { key: 'tone', label: '语气', type: 'input', optional: true, placeholder: '例：冷静、克制、爱举反例' },
  { key: 'audience', label: '读者', type: 'input', optional: true, placeholder: '例：工作 3-8 年的后端工程师' },
  { key: 'fixedViews', label: '固定观点', type: 'textarea', optional: true, placeholder: '例：不为了追求新而重写老系统' },
  { key: 'catchphrases', label: '口头禅', type: 'input', optional: true, placeholder: '例：先说结论' },
  { key: 'endingTpl', label: '结尾模板', type: 'input', optional: true, placeholder: '例：评论区聊聊你踩过的坑' },
  { key: 'bannedTopics', label: '禁用话题', type: 'input', optional: true, placeholder: '逗号分隔，例：政治, 娱乐八卦' },
  { key: 'bannedWords', label: '禁用词', type: 'input', optional: true, placeholder: '逗号分隔，例：最, 第一' },
] as const

type Field = (typeof FIELDS)[number]
type FieldKey = Field['key']

/**
 * 读草稿里的某个字段值（统一成字符串，空值给空串）。
 *
 * `IpProfile` 是 `interface`，**没有索引签名**，直接 `as Record<string, unknown>`
 * 会被 TS2352 拦下（"Conversion of type 'IpProfile' to type 'Record<string, unknown>'
 * may be a mistake"）。必须经 `unknown` 过渡一次。
 */
function fieldValue(key: FieldKey): string {
  const v = (store.draft as unknown as Record<string, unknown>)[key]
  return typeof v === 'string' ? v : ''
}

function onFieldInput(f: Field, value: string) {
  // 只有可选字段才把空串转成 null；必填字段是 String，存 null 会让后端反序列化失败
  const next = value === '' && f.optional ? null : value
  ;(store.draft as unknown as Record<string, unknown>)[f.key] = next
  store.schedulePreview()
}

/**
 * NSelect 的 `update:value` 回调签名是 `(value: string | number | null, option: SelectOption | null) => void`。
 *
 * 直接写 `@update:value="onSelect"` 且 `onSelect(id: number)` 会被 vue-tsc 拦下
 * （回调参数类型不兼容，strictFunctionTypes 下是逆变检查）。
 * 所以这里让 onSelect 收下**同样宽**的类型，再自己转。
 */
function onSelect(value: string | number | null) {
  if (value == null) return
  void store.select(Number(value))
}

async function onSave() {
  await store.save()
}

function onCreate() {
  store.createNew()
}

// 切换人设后重新拉预览（select 内部已排期，这里兜底初始加载）
onMounted(async () => {
  await store.loadIps()
  if (store.ips.length > 0) {
    await store.select(store.ips[0].id)
  }
})

// 草稿里的关键字段变了就重排预览（表单 onInput 已经调 schedulePreview，
// 这里覆盖「载入草稿」这条路径）
watch(() => store.draft.id, () => store.schedulePreview())

// 组件卸载时清掉待触发的防抖定时器，
// 否则离开页面后还会打一次 preview_prompt 请求
onUnmounted(() => store.cancelPreview())
</script>

<template>
  <n-space vertical size="large">
    <n-card title="人设配置" :bordered="false">
      <template #header-extra>
        <n-space>
          <n-select
            v-if="options.length"
            :value="store.currentId"
            :options="options"
            placeholder="选择人设"
            style="width: 220px"
            @update:value="onSelect"
          />
          <n-button size="small" @click="onCreate">新建</n-button>
          <n-button size="small" type="primary" @click="onSave">保存</n-button>
        </n-space>
      </template>

      <n-form label-placement="top">
        <div style="display: grid; grid-template-columns: 1fr 1fr; gap: 0 24px">
          <n-form-item v-for="f in FIELDS" :key="f.key" :label="f.label">
            <n-input
              v-if="f.type === 'input'"
              :value="fieldValue(f.key)"
              :placeholder="f.placeholder"
              @update:value="(v: string) => onFieldInput(f, v)"
            />
            <n-input
              v-else
              type="textarea"
              :value="fieldValue(f.key)"
              :placeholder="f.placeholder"
              @update:value="(v: string) => onFieldInput(f, v)"
            />
          </n-form-item>
        </div>
      </n-form>

      <n-space v-if="store.draft.id" size="small">
        <n-tag size="small" type="info">#{{ store.draft.id }}</n-tag>
        <n-text depth="3" style="font-size: 12px">
          创建于 {{ store.draft.createdAt ?? '—' }} · 更新于 {{ store.draft.updatedAt ?? '—' }}
        </n-text>
      </n-space>
    </n-card>

    <n-card title="提示词实时预览（四段）" :bordered="false">
      <n-spin :show="!store.preview">
        <n-space v-if="store.preview" vertical size="medium">
          <n-card size="small" title="[系统] 人设与风格" :bordered="true">
            <n-text style="white-space: pre-wrap">{{ store.preview.system }}</n-text>
          </n-card>
          <n-card size="small" title="[约束] 边界与格式" :bordered="true">
            <n-text style="white-space: pre-wrap">{{ store.preview.constraint }}</n-text>
          </n-card>
          <n-card size="small" title="[历史] 上一周期反馈" :bordered="true">
            <n-text style="white-space: pre-wrap">{{ store.preview.history }}</n-text>
          </n-card>
          <n-card size="small" title="[本次] 选题与素材" :bordered="true">
            <n-text style="white-space: pre-wrap">{{ store.preview.current }}</n-text>
          </n-card>
          <n-card size="small" title="完整提示词" :bordered="true">
            <n-text style="white-space: pre-wrap">{{ store.preview.full }}</n-text>
          </n-card>
        </n-space>
        <n-text v-else depth="3">填写左侧表单即可看到提示词变化</n-text>
      </n-spin>
    </n-card>
  </n-space>
</template>
```

> 模板里 `store.draft` 的动态键访问统一走 `fieldValue(key)` 辅助函数——
> `IpProfile` 是 `interface`（无索引签名），直接 `as Record<string, unknown>` 会被 TS2352 拦下，
> 必须经 `unknown` 过渡一次。**不要用 `any`**。

- [ ] **Step 2: store 加防抖定时器清理 + 补两条 store 测试**

`src/stores/ip.ts` 加：

```ts
  /** 取消待触发的防抖预览。组件卸载时调用，避免离开页面后还打一次请求。 */
  function cancelPreview(): void {
    if (timer) {
      clearTimeout(timer)
      timer = null
    }
  }
```

并在 `return { ... }` 里加上 `cancelPreview`。

`src/stores/__tests__/ip.test.ts`：把 mock 里的 `getIpProfile: vi.fn()` 换成可控制的 `getMock`，
`beforeEach` 里 `getMock.mockReset()`，并补两条测试：

```ts
  it('select 会按 id 取回人设并载入草稿', async () => {
    getMock.mockResolvedValue({ id: 5, name: '老李', domain: '前端', persona: '十年前端' })
    const store = useIpStore()
    await store.select(5)
    expect(getMock).toHaveBeenCalledWith(5)
    expect(store.currentId).toBe(5)
    expect(store.draft.name).toBe('老李')
  })

  it('createNew 清空草稿与预览', async () => {
    const store = useIpStore()
    store.draft.name = '老王'
    store.preview = { system: 's', constraint: 'c', history: 'h', current: 'c2', full: 'f' }
    store.createNew()
    expect(store.currentId).toBeNull()
    expect(store.draft.name).toBe('')
    expect(store.preview).toBeNull()
  })
```

> `select` / `createNew` / `loadIps` 三条路径原本无单测覆盖。
> 页面 `onMounted` 正是靠 `loadIps` + `select` 起手，这两条路径必须有护栏。

- [ ] **Step 3: 类型检查与构建**

```bash
pnpm test
pnpm typecheck
pnpm build
```

Expected: `pnpm test` 11 个通过（基线 9 + 新增 2）；typecheck 与 build 零错误。

> **不要**为了过检查而加 `// @ts-ignore`。

- [ ] **Step 4: 提交**

```bash
git add src/pages/IpProfile.vue src/stores/
git commit -m "feat(web): 人设配置页，表单改动实时反映到四段提示词预览"
```

---

## Task 7: S1 验收

- [ ] **Step 1: 全量测试**

```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
pnpm test
pnpm build
```

Expected:
- Rust：**全绿 75**（实测：lib 65 + `ip_commands` 4 + `ip_profile_persistence` 2 + `model_defaults` 4）。
- Clippy：退出码 0（只剩那 4 条 manifest 级 `unused_dependencies`）。
- vitest：全绿（S0 基线 3 + api 3 + store 5 = 11）。
- `pnpm build`：零错误，产出 `dist/`。

- [ ] **Step 2: 桌面端冒烟**

```bash
cargo build --manifest-path src-tauri/Cargo.toml
```

启动 `src-tauri/target/debug/ip-desk.exe`，确认进程存活、无 `panicked at`；
打开 `/ip` 页面：
1. 能看到人设表单与四段提示词预览；
2. **在「语气」里加一个字 → 右侧「[系统]」段立刻变化**（这是 S1 的核心验收点）；
3. 点「保存」→ 提示 `#id` 出现、创建/更新时间有值；
4. 关掉应用重开 → 人设还在、预览还在。

验证完 `taskkill //F //IM ip-desk.exe` 收尾。

> **第 2 条是唯一需要人工在屏幕前点的一步**——它依赖真实 GUI 交互，自动化跑不了。
> 它的语义已由两层测试兜住：store 层「预览用的是草稿当前状态」
> + `ip_commands.rs` 的 `preview_prompt_accepts_unsaved_draft`（未落库的草稿也能出四段）。
> 但**没有人真的点过**，这一条要人工确认。

- [ ] **Step 3: 落库验证**

```bash
python -c "
import sqlite3, os
db = os.path.join(os.environ['APPDATA'], 'com.lumen.personip', 'ip.db')
c = sqlite3.connect(db)
print(list(c.execute('select id, name, domain, created_at, updated_at from ip_profile')))
"
```

Expected: 能看到刚保存的人设，`created_at` / `updated_at` 非空。

> 只跑过程序启动与建表（表结构已核对：`ip_profile` 13 列齐全）；
> 行数据要等人工在 GUI 里存过一次才有。

- [ ] **Step 4: 同步计划文档**

`docs/superpowers/plans/2026-12-10-s0-foundation.md` 的 Task 6 代码块（`models.rs` 逐字副本）在 Task 1 已同步过；
本切片新增的 `domain/`、`commands/ip.rs` **不需要**回写到 S0 计划文档（那是 S0 的计划，不是 S1 的）。
但要在 `docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md` 的切片地图里
把 S1 的状态标上（计划文件路径 + 验收结论）。

- [ ] **Step 5: 提交**

```bash
git add -A
git commit -m "chore(s1): 人设配置与提示词实时预览切片验收通过"
```

---

## 本切片不做

| 项 | 处置 | 理由 |
|---|---|---|
| `prompt_version` 的管理与切换 | 推迟到 S7 | S1 的约束段用默认字数区间与结构模板；有生效版本后由 spec 覆盖 |
| `feedback_digest.directives` 接入历史段 | 推迟到 S7 | S1 没有复盘数据；`preview_prompt` 的 `directives` 参数已留好口子 |
| 选题与素材摘要接入本次段 | 推迟到 S2/S3 | 本切片没有素材表数据；`PromptOptions` 已留 `topic` / `material_summary` |
| 人设的删除 | 不做 | 设计文档的 IPC 表里没有删除人设命令；备份恢复（S9）会覆盖误删场景 |
| 组件测试（需 DOM） | 不做 | 本机 Node 22.13 + jsdom 31 组合加载即崩，等 Node 升级后再补 |
| `created_at`/`updated_at` 的 `Option` 化之外的模型改动 | 不做 | `hot_score` / `sim_score` / `weight` 的可空化属于 S2/S3 的表结构问题，届时走 `002_*.sql` 迁移 |
