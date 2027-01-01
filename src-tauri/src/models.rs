use serde::{Deserialize, Deserializer, Serialize};

/// 所有实体统一 camelCase 出参，前端 `src/types/models.ts` 与之一一对应
/// （前端类型定义在 S0 Task 8 建立）。

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct IpProfile {
    pub id: i64,
    pub name: String,
    pub domain: String,
    pub persona: String,
    pub tone: Option<String>,
    pub audience: Option<String>,
    pub fixed_views: Option<String>,
    pub catchphrases: Option<String>,
    pub ending_tpl: Option<String>,
    pub banned_topics: Option<String>,
    pub banned_words: Option<String>,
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
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Material {
    pub id: i64,
    pub ip_id: i64,
    pub source: String,
    pub source_id: Option<i64>,
    pub url: Option<String>,
    pub title: String,
    pub summary: Option<String>,
    pub content: Option<String>,
    pub category: Option<String>,
    /// 热度分。`None` = **未打分**（手动录入、或采集时无法确定发布时间）。
    /// 与 `Some(0.0)` 语义不同：0 分是「打过分且得 0」，`None` 是「没打过」。
    ///
    /// **写入时必须显式列出这一列**，未打分就写 `NULL`。
    /// 省略它会命中 `001_init.sql` 里的 `DEFAULT 0`，存成 `0.0`——
    /// 读回来就成了「打了 0 分」，与「未打分」混为一谈，而且不报任何错。
    /// 护栏见 `crate::infra::db` 里的 `hot_score_default_zero_is_a_trap_for_omitted_columns`
    /// （钉 schema 的坑），写入路径由 Task 4 的 `upsert_keeps_unscored_hot_score_as_null` 守。
    pub hot_score: Option<f64>,
    pub used_count: i64,
    /// 原文发布时间（`%Y-%m-%d %H:%M:%S`）。
    ///
    /// 热度分按它衰减。手动录入通常为 `None`。
    /// **注意**：这不是 `created_at`（那是入库时间）。
    ///
    /// SQL 里这一列的**物理位置在表末尾**（`ALTER TABLE ADD COLUMN` 是追加的），
    /// 与本结构体里的字段顺序不一致。按列名取值没问题，按下标取值会错位。
    /// 后续迁移再加列会往后排，届时需同步更新这条注释与
    /// `infra::db` 里 `material_has_published_at_column` 的「末尾」断言。
    pub published_at: Option<String>,
    pub fingerprint: Option<String>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
}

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
    /// 因单源条数上限而被丢弃的条目数。
    ///
    /// `fetched` 统计的是订阅源里的**全部**条目，而入库只取前
    /// `collector::MAX_ENTRIES_PER_SOURCE` 条。没有这个字段的话，
    /// 报告会写成「抓到 300 条，新增 50 条」——用户以为丢了 250 条，
    /// 其实是单源上限正常截断。
    pub truncated: i64,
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

/// `source` 有 CHECK 约束（'rss'/'manual'/'api'），不能用 derive(Default) 的空串。
/// 素材入库时大概率来自采集器，默认按 'rss' 处理。
impl Default for Material {
    fn default() -> Self {
        Self {
            id: 0,
            ip_id: 0,
            source: "rss".to_string(),
            source_id: None,
            url: None,
            title: String::new(),
            summary: None,
            content: None,
            category: None,
            hot_score: None,
            used_count: 0,
            published_at: None,
            fingerprint: None,
            created_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Article {
    pub id: i64,
    pub ip_id: i64,
    pub material_id: Option<i64>,
    pub prompt_id: Option<i64>,
    pub title: String,
    pub content_md: String,
    pub variants: Option<String>,
    pub status: String,
    pub quality_note: Option<String>,
    pub content_words: i64,
    /// 与历史文章的最高相似度。`None` = **没比过**。
    ///
    /// 与 `Some(0.0)` 语义不同：0 是「比过且相似度为 0」，`None` 是「没比过」。
    ///
    /// **写入时必须显式列出这一列**：省略它会命中 `001_init.sql` 里的
    /// `DEFAULT 0`，存成 `0.0`——读回来就成了「比过且完全不相似」，
    /// 与「没比过」混为一谈，而且没有任何测试会红。
    /// 护栏见 `domain::article` 的 `insert_writes_sim_score_explicitly`。
    pub sim_score: Option<f64>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub updated_at: Option<String>,
}

/// `status` 有 CHECK 约束，不能用 derive(Default) 的空串。
/// 注意：这里**不能**写 `..Default::default()`——那会无限递归。
/// 全部字段显式列出，或用 `..fields::default()` 之类的独立基结构。
impl Default for Article {
    fn default() -> Self {
        Self {
            id: 0,
            ip_id: 0,
            material_id: None,
            prompt_id: None,
            title: String::new(),
            content_md: String::new(),
            variants: None,
            status: "draft".to_string(),
            quality_note: None,
            content_words: 0,
            sim_score: None,
            created_at: None,
            updated_at: None,
        }
    }
}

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
            // **默认报告是「没查过」**：它从没真的查过人设，
            // 说「查过了且一致」是撒谎。
            persona_checked: false,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PublishRecord {
    pub id: i64,
    pub article_id: i64,
    /// **刻意用 `String` 而不是 `Platform`**：这一列直接承载库里的原始值，
    /// 发布记录那一列的取值清单以 `001_init.sql` 的 CHECK 为准；
    /// 收紧类型会波及读库那一层（要按 `Platform::from_value` 解析，坏值会报错），
    /// 留给发布那一节一起改。
    pub platform: String,
    pub url: Option<String>,
    pub published_at: Option<String>,
    /// 平台侧的数据截止时间（平台上的累计数字统计到什么时候）。
    ///
    /// **与 `fetched_at` 是两件事**：`fetched_at` 是「这批数据什么时候写进我们库里的」，
    /// 这一列是「平台上这批数据统计到什么时候」——
    /// 平台上的数字是**一段时间内的累计值**，那个截止点只有用户知道。
    pub data_cutoff_at: Option<String>,
    pub views: i64,
    pub likes: i64,
    pub saves: i64,
    pub shares: i64,
    pub fans: i64,
    pub fetched_at: Option<String>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
}

/// `platform` 有 CHECK 约束，不能用 derive(Default) 的空串。
impl Default for PublishRecord {
    fn default() -> Self {
        Self {
            id: 0,
            article_id: 0,
            platform: "wechat".to_string(),
            url: None,
            published_at: None,
            data_cutoff_at: None,
            views: 0,
            likes: 0,
            saves: 0,
            shares: 0,
            fans: 0,
            fetched_at: None,
            created_at: None,
        }
    }
}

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
    /// 平台侧的数据截止时间。
    pub data_cutoff_at: Option<String>,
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
    /// 平台侧的数据截止时间。
    pub data_cutoff_at: Option<String>,
    pub views: i64,
    pub likes: i64,
    pub saves: i64,
    pub shares: i64,
    pub fans: i64,
    pub fetched_at: Option<String>,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub id: i64,
    pub record_id: i64,
    /// 平台侧评论 id；手动录入为 None。去重靠它，不靠 content。
    pub external_id: Option<String>,
    pub content: String,
    pub sentiment: Option<String>,
    pub intent: Option<String>,
    pub topic: Option<String>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
}

/// 导入评论的结果。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CommentImportResult {
    /// 文本里拆出多少条评论。
    pub parsed: usize,
    /// **新写进库**的条数（重复的合并进已有那条，不算新写）。
    pub imported: usize,
    /// 文本里**此前就有**的条数（重复的）。
    pub duplicated: usize,
}

/// 抓评论的结果。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CommentFetchResult {
    /// 页面上抽到的条数。
    pub fetched: usize,
    /// **新写进库**的条数。
    pub imported: usize,
    /// **没能入库**的条数——**取不到平台侧 id** 的、
    /// **平台侧 id 与前面重复**的，以及**装着好几条评论的容器元素**。
    pub skipped: usize,
    /// 实际用的是哪个选择器。
    pub selector: String,
}

/// 打标的结果。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CommentTagResult {
    /// 送去问模型的条数。
    pub tagged: usize,
    /// 标签写回库里的条数。
    pub written: usize,
    /// 这一批之后**还剩多少条没打标**。
    pub remaining: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackDigest {
    pub id: i64,
    pub ip_id: i64,
    pub period: String,
    pub summary: String,
    pub directives: String,
    /// 表现好的话题。**库里那一列是 TEXT，存的是 JSON 数组文本**。
    ///
    /// Rust 侧用 `Vec<String>` 而不是 `String`：
    /// 前端要把它当**列表**渲染（一个话题一个标签），
    /// 拿一整串 JSON 文本去渲染只会显示成 `["话题一","话题二"]`。
    pub top_topics: Option<Vec<String>>,
    /// 表现差的话题。**同上**，库里存 JSON 数组文本。
    pub bad_topics: Option<Vec<String>>,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PromptVersion {
    pub id: i64,
    pub ip_id: i64,
    pub version: String,
    pub body: String,
    pub spec: Option<String>,
    pub is_active: bool,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TaskRun {
    pub id: i64,
    pub job: String,
    pub status: String,
    pub message: Option<String>,
    pub attempt: i64,
    /// 任务真正开始执行的时间。
    ///
    /// `None` = 还没开始（排队中）；`Some(s)` = `datetime('now','localtime')` 形状的真实时间。
    ///
    /// 一般情况下（**有 DB 默认值的列**，如 `source_config.created_at`）**插入时不要显式写**——
    /// 写空串会覆盖掉 DB 的默认值，列表页就会出现空的时间，且没有任何测试会红。
    ///
    /// **但 `started_at` 是例外**：排队中的任务要**显式写 NULL**，
    /// 否则 DB 的 DEFAULT 会在 INSERT 的瞬间就填上时间，
    /// 「还没开始」的任务看起来已经开始了。真正的开始时间留到
    /// `mark_running` 时再写。
    pub started_at: Option<String>,
    /// 任务结束的时间。
    ///
    /// 这一列**没有 DB 默认值**——由 `finish` 显式写入 `datetime('now','localtime')`；
    /// 任务没结束时就是 `None`。
    pub ended_at: Option<String>,
}

/// `status` 有 CHECK 约束，不能用 derive(Default) 的空串。
impl Default for TaskRun {
    fn default() -> Self {
        Self {
            id: 0,
            job: String::new(),
            status: "queued".to_string(),
            message: None,
            attempt: 0,
            started_at: None,
            ended_at: None,
        }
    }
}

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
    pub id: i64,
    pub kind: String,
    pub name: String,
    pub url: String,
    pub category: Option<String>,
    pub weight: f64,
    pub enabled: bool,
    /// 由数据库默认值填充（`datetime('now','localtime')`）。
    ///
    /// `None` = 尚未持久化（交给 DB 填）；`Some(s)` = DB 已填的真实时间。
    ///
    /// **插入时不要显式写这一列**——写空串会覆盖掉 DB 的默认值，
    /// 列表页就会出现空的创建时间，且没有任何测试会红。
    pub created_at: Option<String>,
}

/// `kind` 有 CHECK 约束；`enabled` 的 derive 默认 false 不合语义，应为 true。
impl Default for SourceConfig {
    fn default() -> Self {
        Self {
            id: 0,
            kind: "rss".to_string(),
            name: String::new(),
            url: String::new(),
            category: None,
            weight: 1.0,
            enabled: true,
            created_at: None,
        }
    }
}

/// 采集源的**输入形状**（前端发来的那份）。
///
/// **与 `SourceConfig` 分开，是因为两者的语义不同**：
/// - `SourceConfig` 是**落库后的实体**：每个字段**都有值**。
/// - `SourceConfigInput` 是**输入**：字段是 `Option`，`None` = **没传 = 不改它**。
///
/// **为什么不能拿 `SourceConfig` 直接反序列化**：
/// 它**以前**上面有容器级 `#[serde(default)]`（为了让 `{ id, name, url }`
/// 这种残缺表单不报 serde 的英文原文）。可同一个 `default` 会让
/// **缺的字段被默默重置成默认值**——前端发 `{ id, name, url }`
/// 去编辑一个已停用的源，`enabled` 会被重置回 `true`（用户刚停用的源
/// 又活过来了）、`weight` 会被重置回 `1.0`。
/// 那是**静默的数据损坏**：不报错、不留痕，用户事后才发现。
///
/// （`SourceConfig` 现在已经**摘掉了** `Deserialize` 与那个容器级 `default`
/// ——这段说明留着，是为了记住「为什么不能回退到那条路上」。）
///
/// `Option` 把「没传」和「传了」区分开：
/// - `enabled: Some(false)` → 停用；
/// - `enabled: None` → 保持原样。
///
/// **刻意没有 `Serialize`**：这个类型**只用来接收**前端的输入。
/// 它的 `category` 是两层 `Option`，序列化成 JSON 时
/// 「没传」与「显式 null」会**分不清**（`None` 会被写成 `null`，
/// 再读回来就成了「显式清空分类」）——一次 JSON 往返就把
/// 「没传分类」变成「清空分类」。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn article_serializes_camel_case() {
        let a = Article {
            id: 1,
            ip_id: 2,
            material_id: Some(3),
            title: "标题".into(),
            content_md: "正文".into(),
            content_words: 123,
            status: "draft".into(),
            ..Default::default()
        };
        let text = serde_json::to_string(&a).expect("序列化");
        assert!(text.contains("\"contentMd\""), "实际: {text}");
        assert!(text.contains("\"contentWords\""));
        assert!(text.contains("\"materialId\""));
    }

    #[test]
    fn prompt_version_is_active_is_bool() {
        let p = PromptVersion { is_active: true, ..Default::default() };
        let text = serde_json::to_string(&p).expect("序列化");
        assert!(text.contains("\"isActive\":true"), "实际: {text}");
    }

    #[test]
    fn article_round_trips() {
        let a = Article { id: 7, title: "T".into(), content_words: 42, ..Default::default() };
        let back: Article = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert_eq!(back, a);
    }

    /// N11 的直接护栏：带 CHECK 约束的字段，其默认值必须**本身就是合法枚举值**。
    /// 否则命令层用 `..Default::default()` 组装实体入库时，会抛一条难懂的 CHECK 错误。
    #[test]
    fn defaulted_entities_use_check_valid_values() {
        assert_eq!(Article::default().status, "draft");
        assert_eq!(PublishRecord::default().platform, "wechat");
        assert_eq!(TaskRun::default().status, "queued");
        assert_eq!(SourceConfig::default().kind, "rss");
        assert!(SourceConfig::default().enabled);
        assert!(!PromptVersion::default().is_active);
        assert_eq!(Material::default().source, "rss");
        // comment 的三列 CHECK 约束：默认是 None（走 SQL NULL），必须是"未标注"而不是空串。
        assert!(Comment::default().sentiment.is_none());
        assert!(Comment::default().intent.is_none());
        assert!(Comment::default().topic.is_none());
    }

    /// 采集器按 models.rs 注释推荐的写法组装素材：
    /// `Material { ip_id: 1, title: "标题".into(), ..Default::default() }`。
    ///
    /// 这条写法必须能通过 `material.source` 的 CHECK 约束——
    /// 否则入库直接报错，且错误信息里**不出现 "Material" 字样**，排查成本极高。
    #[test]
    fn material_default_is_usable_with_struct_update_syntax() {
        let m = Material {
            ip_id: 1,
            title: "标题".into(),
            ..Default::default()
        };
        assert_eq!(
            m.source, "rss",
            "Material::default() 的 source 必须是合法枚举值，否则入库撞 CHECK 约束"
        );
    }

    /// 手动录入、未经打分的素材，热度是「未打分」而不是「0 分」。
    ///
    /// 用 `f64` 的话这两者无法区分：`Some(0.0)` 与 `None` 语义完全不同。
    #[test]
    fn material_hot_score_is_optional() {
        let m = Material::default();
        assert!(m.hot_score.is_none(), "默认应是「未打分」");
        assert!(m.published_at.is_none(), "默认应无发布时间");
    }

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
        // 用 `get` 而不是 `a["hotScore"]`：`Value` 的 `Index<&str>` 对**不存在的键**
        // 返回 `&Value::Null`（不 panic），所以 `a["hotScore"].is_null()` 在
        // 「键存在且值为 null」和「键整个不存在」两种情况下都判绿——
        // 将来有人为减小 payload 加 `#[serde(skip_serializing_if = "Option::is_none")]`
        // （前端拿到的是 `undefined` 而非 `null`，TS 侧 `=== null` 与 `=== undefined`
        // 不等价），这个回归会静默溜过去。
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

    /// `Comment` 的 `external_id` 必须是 `Option`——手动录入没有平台评论 id。
    #[test]
    fn comment_external_id_is_optional() {
        let c = Comment::default();
        assert!(c.external_id.is_none());
        let text = serde_json::to_string(&c).expect("序列化");
        assert!(text.contains("\"externalId\""), "实际: {text}");
    }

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
}
