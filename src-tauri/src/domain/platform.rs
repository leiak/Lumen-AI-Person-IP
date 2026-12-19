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
