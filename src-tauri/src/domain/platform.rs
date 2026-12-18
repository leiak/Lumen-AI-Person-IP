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
/// **四段结构**（与 `domain/prompt.rs` 的生成提示词同一口径）：
/// 系统 / 约束 / 原文 / 输出。
///
/// **`{article}` 独占一行**：正文如果与别的文字挤在同一行，
/// 模型分不清哪句是模板、哪句是原文——这是 `domain/prompt.rs` 里
/// `{material}` 独占一行的那条防线，在这里同样成立。
///
/// **`【】` 是段落标记**：与模板自身的占位符（`{...}`）区分开，
/// 模型不会把标记当成正文。
pub const REWRITE_TEMPLATE: &str = "\
[系统] 你是{persona}，{domain}方向的内容作者。
[约束] 字数 {min_words}-{max_words} 字。风格：{style}。结构：{structure}。开头：{opening}。结尾：{ending}。
【原文】
【标题】{title}
【正文】
{article}
【输出】先输出标题，空一行，再输出正文；纯文本，不要 JSON 包裹。";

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
}
