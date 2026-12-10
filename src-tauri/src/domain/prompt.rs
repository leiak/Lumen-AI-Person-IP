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
    /// [本次] 选题 + 素材摘要 +输出格式要求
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

/// 拼装四段提示词。
///
/// **纯函数**：不碰数据库、不碰文件，同样的入参永远得到同样的输出——
/// 这样「改人设 → 预览变化」可以直接在测试里断言。
pub fn build(profile: &IpProfile, options: &PromptOptions<'_>) -> PromptPreview {
    let persona = text(profile.persona.trim());
    let domain = text(profile.domain.trim());
    let tone = opt_text(profile.tone.as_deref());
    let audience = opt_text(profile.audience.as_deref());
    let fixed_views = opt_text(profile.fixed_views.as_deref());
    let catchphrases = opt_text(profile.catchphrases.as_deref());
    let ending_tpl = opt_text(profile.ending_tpl.as_deref());
    let system = render(
        SYSTEM_TEMPLATE,
        &[
            ("persona", &persona),
            ("domain", &domain),
            ("tone", &tone),
            ("audience", &audience),
            ("fixed_views", &fixed_views),
            ("catchphrases", &catchphrases),
            ("ending_tpl", &ending_tpl),
        ],
    );

    let banned_topics = list_text(profile.banned_topics.as_deref(), "无");
    let banned_words = list_text(profile.banned_words.as_deref(), "无");
    let constraint = render(
        CONSTRAINT_TEMPLATE,
        &[
            ("banned_topics", &banned_topics),
            ("banned_words", &banned_words),
            ("word_range", DEFAULT_WORD_RANGE),
            ("structure", DEFAULT_STRUCTURE),
        ],
    );

    let directives = fallback_text(options.directives, NO_DIGEST_HINT);
    let history = render(HISTORY_TEMPLATE, &[("directives", &directives)]);

    let topic = fallback_text(options.topic, NO_TOPIC_HINT);
    let material_summary = fallback_text(options.material_summary, NO_MATERIAL_HINT);
    let current = render(
        CURRENT_TEMPLATE,
        &[("topic", &topic), ("material_summary", &material_summary)],
    );

    let full = format!("{system}\n\n{constraint}\n\n{history}\n\n{current}");

    PromptPreview { system, constraint, history, current, full }
}

/// 单遍替换：插入的**值**不再参与后续替换。
///
/// 为什么不能链式 `.replace()`：链式替换是「替换完的整段文本再被下一轮扫描」，
/// 于是**用户填的内容里若恰好含有占位符，就会被二次替换**。
/// 例：人设描述填「我的领域其实是 {domain}」，
/// 链式渲染的结果是「我的领域其实是 后端架构」——用户写的字被静默改掉了。
/// 单遍渲染只在**原始模板**上找占位符，插入的值原样带出去。
fn render(tpl: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(tpl.len());
    let mut rest = tpl;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find('}') else {
            // 没有配对的 '}'——原样带出去
            out.push_str(rest);
            return out;
        };
        let name = &rest[1..end];
        match pairs.iter().find(|(k, _)| *k == name) {
            Some((_, v)) => out.push_str(v),
            // 未知占位符原样保留（不吞掉）
            None => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> IpProfile {
        IpProfile {
            id: 1,
            name: "老王".into(),
            domain: "后端架构".into(),
            persona: "十年后端，写过 3 个亿用户的后端系统".into(),
            tone: Some("冷静、克制、爱举反例".into()),
            audience: Some("工作 3-8 年的后端工程师".into()),
            fixed_views: Some("不要为了追求新而重写老系统".into()),
            catchphrases: Some("先说结论".into()),
            ending_tpl: Some("评论区聊聊你踩过的坑".into()),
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
        assert!(
            !preview.full.contains("\\n"),
            "完整提示词里出现了字面的 \\n，模型会原样吐进正文：{}",
            preview.full
        );
    }

    /// 人设名称**不进**系统段。
    ///
    /// `name` 是给用户看的人设标签（列表里显示「老王聊后端」），
    /// 不是给模型看的人设描述——描述是 `persona`（设计文档 5.1 明确列了 7 个字段，不含 name）。
    /// 混进去会让模型把品牌名当成人设定义。
    #[test]
    fn system_segment_does_not_contain_profile_name() {
        let mut p = profile();
        p.name = "老王聊后端".into();
        let preview = build(&p, &PromptOptions::default());
        assert!(
            !preview.system.contains("老王聊后端"),
            "系统段不该带人设名称：{}",
            preview.system
        );
    }

    /// 用户填的内容里若含有占位符字面量，不能被二次替换。
    ///
    /// 链式 `.replace()` 的通病：先替换 `{persona}`，产出的整段文本再被下一轮扫描，
    /// 于是「人设描述 = 我的领域其实是 {domain}」会被悄悄改成「我的领域其实是 后端架构」。
    /// 用户写的字被静默篡改，且没有任何测试会红。
    #[test]
    fn user_content_containing_placeholders_is_not_resubstituted() {
        let mut p = profile();
        p.persona = "我的领域其实是 {domain}".into();
        p.domain = "写 Rust，用 {tone} 风格".into();
        p.fixed_views = Some("认同 {catchphrases}".into());
        let preview = build(&p, &PromptOptions::default());
        assert!(
            preview.system.contains("我的领域其实是 {domain}"),
            "用户内容里的占位符被替换了：{}",
            preview.system
        );
        assert!(
            preview.system.contains("写 Rust，用 {tone} 风格"),
            "用户内容里的占位符被替换了：{}",
            preview.system
        );
        assert!(
            preview.system.contains("认同 {catchphrases}"),
            "用户内容里的占位符被替换了：{}",
            preview.system
        );
        assert!(
            !preview.system.contains("我的领域其实是 后端架构"),
            "用户内容里的占位符被替换了：{}",
            preview.system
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
            },
        );
        assert!(preview.history.contains("多用反例，少用口号"));
        assert!(preview.current.contains("为什么我不推荐微服务"));
        assert!(preview.current.contains("某公司拆分失败的复盘"));
    }
}
