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
