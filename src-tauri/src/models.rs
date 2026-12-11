use serde::{Deserialize, Serialize};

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
    pub sim_score: f64,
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
            sim_score: 0.0,
            created_at: None,
            updated_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PublishRecord {
    pub id: i64,
    pub article_id: i64,
    pub platform: String,
    pub url: Option<String>,
    pub published_at: Option<String>,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackDigest {
    pub id: i64,
    pub ip_id: i64,
    pub period: String,
    pub summary: String,
    pub directives: String,
    pub top_topics: Option<String>,
    pub bad_topics: Option<String>,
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

/// 一个采集源。
///
/// **容器级 `default`**：缺哪个字段就用 `Default::default()` 里的那个补上。
///
/// 为什么不能让它反序列化失败：前端写表单时最常见的第一版形状是
/// `{ id, name, url }`（漏了 `kind`/`weight`/`enabled`）。若这里直接失败，
/// Tauri 会把 serde 的**英文原文**（`missing field 'kind'`）从 IPC 层抛出去，
/// 前端原样弹给用户——违反「给用户的错误必须是中文」这条硬约束。
/// 补上默认值后，非法值交给 `domain::source_config::validate` 出中文错误。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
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
}
