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
//! 3. **整词**：开关打开后按**分词结果**比对，不是按子串比对。
//!    子串匹配会把「第一」匹配到「第一步」，整词匹配不会。
//!
//! **通配与整词互斥**：带 `*` 的词**一律**按通配子串匹配。
//! `*` 的语义就是「模糊命中」，跟「整词」不是一回事。

use jieba_rs::Jieba;
use std::sync::OnceLock;

/// 切分禁用词表。
///
/// **逐级切**：换行 → 中文标点 → 空白。
///
/// **相邻的纯 ASCII 字母数字片段合并成一个词**：
/// - `New York` → `["New York"]`（合成一个：拆开就永远匹配不上「New York」）；
/// - `AI 时代` → `["AI", "时代"]`（不合成：`AI` 与 `时代` 是两个要分别管的词）；
/// - `最好 第一个` → `["最好", "第一个"]`（不合成）。
pub fn split_terms(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in raw.split(['\n', '\r']) {
        for piece in line.split(['，', '、', '；', ';', ',']) {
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

/// 通配匹配：`*` 匹配任意长度（含空）的字符序列。
///
/// **两段式 DP**：`prev[j]` = 「pattern 的前 i 个字符能否匹配 text 的前 j 个字符」。
/// 遇到 `*` 时有两种走法：吃掉 0 个字符（`cur[j] = prev[j]`），
/// 或者吃掉 text 的第 j 个字符（`cur[j] = cur[j-1]`）。
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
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

/// 分词器（全局一份）。
///
/// **`Jieba::new()` 要把整本词典读进来**，所以只造一次，全进程复用。
fn jieba() -> &'static Jieba {
    static J: OnceLock<Jieba> = OnceLock::new();
    J.get_or_init(Jieba::new)
}

/// 切成「词序列」：分词 → 去掉空白 → 英文转小写。
fn tokenize(text: &str) -> Vec<String> {
    jieba()
        .cut(text, true)
        .into_iter()
        .map(|t| t.word.trim().to_lowercase())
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
    let needle = tokenize(term);
    if needle.is_empty() {
        return false;
    }
    let hay = tokenize(content);
    if hay.len() < needle.len() {
        return false;
    }
    hay.windows(needle.len()).any(|w| w == needle.as_slice())
}

/// 一个禁用词是否命中正文。
///
/// **带 `*` 的词一律走通配子串匹配**（`whole_word` 对它不生效）。
pub fn term_hits(term: &str, content: &str, whole_word: bool) -> bool {
    if term.contains('*') {
        wildcard_match(term, content)
    } else if whole_word {
        whole_word_hit(term, content)
    } else {
        content.contains(term)
    }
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
    fn a_star_matches_any_run_of_characters() {
        assert!(wildcard_match("第一*", "第一方案很好"));
        assert!(wildcard_match("第一*", "第一"));
        assert!(!wildcard_match("第一*", "第二方案"));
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
    fn a_star_ignores_the_whole_word_switch() {
        // 带 `*` 的词一律按通配匹配，整词开关对它不生效。
        assert!(term_hits("第一*", "第一步先做", true));
        assert!(term_hits("第一*", "第一步先做", false));
    }
}
