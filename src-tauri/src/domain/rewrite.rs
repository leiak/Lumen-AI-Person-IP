//! 平台改写：提示词组装、模型输出解析、版本的 JSON 编解码。
//!
//! **这里只放纯逻辑**（不碰数据库、不碰网络）：
//! SQL 在 `domain/article.rs`（`variants` 是 `article` 表的一列）。
//!
//! **为什么提示词不放在 `domain/prompt.rs`**：那个文件是「整篇生成」的提示词，
//! 改写是另一回事（没有历史、没有素材，只有原文与平台规格），
//! 混在一起会让两个文件都变难读。

use crate::domain::generate::split_title_content;
use crate::domain::platform;
use crate::domain::prompt;
use crate::domain::qc::count_words;
use crate::infra::llm::LlmRequest;
use crate::models::{IpProfile, Platform, PlatformVariant};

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
/// **链式替换只会吃掉「先插入、后被替换」的值**——
/// 所以**替换顺序也是契约的一部分**，换个顺序结论就变了。
/// （本模板的顺序是 persona → domain → … → title → article：
/// 标题里的字面量 `{domain}` 恰好**不会**被吃掉——domain 那一步早就过去了。）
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
            ("article", body),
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
    let system = format!(
        "你是{}，{}方向的内容作者。你只输出改写后的成稿，不解释、不寒暄、不复述要求。",
        profile.persona.trim(),
        profile.domain.trim()
    );
    LlmRequest {
        system,
        user: build_prompt(profile, title, body, platform),
        model: model.to_string(),
        temperature,
        max_tokens,
    }
}

/// 解析模型输出：标题 + 正文。
///
/// **`created_at` 由调用方传进来**：这个函数保持纯函数，
/// 同样的入参永远得到同样的结果（时间戳一变就不纯了）。
pub fn parse_variant(
    raw: &str,
    platform: Platform,
    created_at: &str,
) -> Result<PlatformVariant, String> {
    let (title, content) = split_title_content(raw);
    let title = title.trim().to_string();
    let content = content.trim().to_string();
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
/// **空列表存 `None`**（不是 `"[]"`）：那一列本来就允许是 NULL，
/// 存 `None` 与「没有版本」是同一件事，读回来就不用特判空串。
pub fn encode_variants(variants: &[PlatformVariant]) -> Option<String> {
    if variants.is_empty() {
        return None;
    }
    serde_json::to_string(variants).ok()
}

/// 解码 `article.variants` 那一列。
///
/// **坏 JSON 不炸**：解析不出来就当没有版本——那一列是人能改的字符串容器，
/// 坏掉的时候界面该显示「没有版本」，而不是整个文章都打不开。
pub fn decode_variants(raw: Option<&str>) -> Vec<PlatformVariant> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<PlatformVariant>>(s).unwrap_or_default()
}

/// 把一个平台版本并进列表（**同平台覆盖旧版**，别的平台留着）。
///
/// **覆盖之后新版本排在最后**：旧的那一版被摘掉了，剩下的是别的平台，
/// 新版本追加在末尾。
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
        assert!(p.contains("300-800"), "小红书的字数区间要进提示词: {p}");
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
    #[test]
    fn the_assembled_prompt_has_no_ip_when_the_profile_has_none() {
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

    #[test]
    fn a_variant_is_parsed_out_of_the_model_output() {
        let v = parse_variant("新标题\n\n第一段\n\n第二段", Platform::Wechat, "2026-12-14 10:00:00")
            .expect("应解析成功");
        assert_eq!(v.title, "新标题");
        assert_eq!(v.content_md, "第一段\n\n第二段");
        assert_eq!(v.platform, Platform::Wechat);
        assert_eq!(v.created_at, "2026-12-14 10:00:00");
    }

    #[test]
    fn a_missing_title_is_an_error() {
        let err = parse_variant("\n\n只有正文", Platform::Wechat, "t").unwrap_err();
        assert!(err.contains("标题"), "错误文案要指明缺了什么: {err}");
    }

    #[test]
    fn variants_survive_a_json_round_trip() {
        let vs = vec![variant(Platform::Wechat, "甲"), variant(Platform::Zhihu, "乙")];
        let raw = encode_variants(&vs).expect("应能编码");
        let back = decode_variants(Some(&raw));
        assert_eq!(back, vs);
    }

    #[test]
    fn an_empty_list_encodes_to_none() {
        assert_eq!(encode_variants(&[]), None);
        assert!(decode_variants(None).is_empty());
        assert!(decode_variants(Some("")).is_empty());
    }

    #[test]
    fn broken_json_reads_as_no_versions() {
        assert!(decode_variants(Some("{不是 json")).is_empty());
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
