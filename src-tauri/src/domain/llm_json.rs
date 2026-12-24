//! 从模型输出里抠 JSON 的公共件。
//!
//! **模型客户端只有流式一种形态**（`infra/llm.rs` 的 `TextGenerator`），
//! 没有「让模型直接吐 JSON」的开关——所以拿到的永远是一整段文本，
//! **自己从里面抠出 JSON**。
//!
//! **模型爱在 JSON 外面套一层 ``` 围栏**，还爱加一句「好的，这是结果：」——
//! 所以先剥围栏，再按括号找区间。
//!
//! **抠不到就返回 `None`**：调用方据此报错，
//! **不拿半截文本去解析**（那样报出来的是「JSON 不合法」，而真相是「压根没有 JSON」）。

/// 去掉 ``` 围栏。
///
/// **连语言名与首尾空白一起剥掉**：```json\n[...]\n``` → `[...]`。
///
/// **只有一个 ``` 时（模型只吐半个围栏），或者两个围栏标记彼此重叠时
/// （连续四个以上反引号），去掉首尾空白后整段返回**——
/// 那时**不能去切**（切出来的区间起止颠倒，**会 panic**）。
///
/// **第一行不像语言名时保留它**：```[1, 2,\n3]``` 的第一行是内容的一部分，
/// 丢它等于**静默产出半截 JSON**。
fn strip_fence(text: &str) -> &str {
    let trimmed = text.trim();
    let Some(first) = trimmed.find("```") else {
        return trimmed;
    };
    let Some(last) = trimmed.rfind("```") else {
        return trimmed;
    };
    // **围栏标记重叠时整段返回**：第一个与最后一个 ``` 只隔 1~2 字节时
    // （例如连续四个反引号），`first + 3` 会越过 `last` → 切片 panic。
    if last < first + 3 {
        return trimmed;
    }
    let inner = &trimmed[first + 3..last];
    // 围栏后面可能跟着语言名（```json / ```JSON）。
    // **只去空格与制表符，换行不去**：换行是「语言名那一行」与「内容第一行」的分界，
    // 一起去掉就分不出来了——```\n[1]``` 这种**没有语言名**的围栏，
    // 内容那一行**不是**语言名，要靠下面那道判据保住，不能靠「吃掉换行」来区分。
    let inner = inner.trim_start_matches([' ', '\t']);
    match inner.find('\n') {
        Some(i) => {
            let (head, rest) = inner.split_at(i);
            let head = head.trim();
            if head.is_empty() || looks_like_a_language_name(head) {
                rest.trim()
            } else {
                // **第一行不是语言名**——它是内容的一部分，不许丢。
                inner.trim()
            }
        }
        None => inner.trim(),
    }
}

/// 第一行**像不像**一个围栏语言名（`json` / `JSON` / `c++`）。
///
/// **判据**：全是 ASCII 字母数字或 `+ - _ .`。
/// 中文、JSON 的括号与引号都**不算**——那些是**内容**，不是语言名。
///
/// **判据不必完美**：像 `c#`、`text/x-python` 这种判不出来，
/// 后果只是**多留一行文字**——语言名里不会有方括号，
/// 区间端点不受影响，抠出来的 JSON 照样是对的。
fn looks_like_a_language_name(head: &str) -> bool {
    !head.is_empty()
        && head
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '_' | '.'))
}

/// 抠出 JSON **数组**的文本（第一个 `[` 到最后一个 `]`）。
///
/// **模型常在 JSON 外面套一层 ``` 围栏**，还爱加一句「好的，这是结果：」。
/// 所以这里先去掉围栏，再取**第一个 `[` 到最后一个 `]`** 之间那一段。
///
/// **已知边界**：模型正文里若在 JSON **之前或之后**写了带方括号的闲话
/// （例如「详见 [注]」），区间会被那个括号带偏，抠出来的东西不是合法 JSON。
/// **围栏里的闲话同样算正文**——第一行只有「像语言名」时才会被剥掉。
/// **本任务不改这条规则**（总览计划书里已登记为推迟项）。
pub fn extract_json_array(raw: &str) -> Option<String> {
    let text = strip_fence(raw);
    let start = text.find('[')?;
    let end = text.rfind(']')?;
    if end <= start {
        return None;
    }
    Some(text[start..=end].to_string())
}

/// 抠出 JSON **对象**的文本（第一个 `{` 到最后一个 `}`）。
///
/// 与 [`extract_json_array`] 同一套思路，区别只在括号种类。
///
/// **已知边界**：同 [`extract_json_array`]——JSON **前后**的闲话里
/// 带了花括号，区间会被带偏（`rfind` 取的是最后一个 `}`）。
pub fn extract_json_object(raw: &str) -> Option<String> {
    let text = strip_fence(raw);
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    Some(text[start..=end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fence_and_the_language_name_are_stripped() {
        assert_eq!(strip_fence("```json\n[1]\n```"), "[1]");
        assert_eq!(strip_fence("```JSON\n[1]\n```"), "[1]");
    }

    /// **不带语言名的围栏也要留住内容**——
    /// 老版本那版会把内容那一行当成语言名丢掉，抠出来是空串。
    #[test]
    fn a_fence_without_a_language_name_keeps_its_content() {
        assert_eq!(strip_fence("```\n[1]\n```"), "[1]");
    }

    #[test]
    fn a_text_without_a_fence_is_returned_after_trimming() {
        assert_eq!(strip_fence("  [1]  "), "[1]");
        assert_eq!(strip_fence("   没有围栏   "), "没有围栏");
    }

    #[test]
    fn a_half_fence_is_not_cut() {
        // **不能 panic**：只有一个 ``` 时切出来的区间起止颠倒。
        assert_eq!(strip_fence("```json\n[1]"), "```json\n[1]");
    }

    /// **围栏标记重叠时也不能切**——
    /// 连续四个以上反引号时，`first + 3` 会越过 `last` → 切片 panic。
    #[test]
    fn overlapping_fences_are_not_cut() {
        assert_eq!(strip_fence("````"), "````");
        assert_eq!(strip_fence("`````"), "`````");
    }

    /// **第一行不是语言名时不许丢**——
    /// 丢了等于**静默产出半截 JSON**（`[1, 2,\n3]` 会变成 `3]`）。
    #[test]
    fn a_first_line_that_is_not_a_language_name_is_kept() {
        assert_eq!(strip_fence("```[1, 2,\n3]```"), "[1, 2,\n3]");
    }

    /// **第一行是 `{` 时也是内容，不许丢**——
    /// 那是对象的第一行（`{` 不在语言名的判据里）。
    /// 丢了会把对象截成 `"a":1}`——**那不是合法 JSON**。
    #[test]
    fn a_fence_whose_content_starts_with_a_brace_keeps_its_content() {
        assert_eq!(strip_fence("```{\n\"a\":1}\n```"), "{\n\"a\":1}");
    }

    /// **围栏内容里没有换行**时也照样剥干净。
    #[test]
    fn a_fence_whose_content_has_no_newline_is_stripped() {
        assert_eq!(strip_fence("```[1,2]```"), "[1,2]");
    }

    #[test]
    fn the_json_array_is_extracted() {
        let raw = "好的，这是结果：\n```json\n[{\"id\": 1}]\n```";
        assert_eq!(extract_json_array(raw).as_deref(), Some("[{\"id\": 1}]"));
    }

    /// **空数组也是合法答案**——模型回「没有标签」时给的就是 `[]`。
    #[test]
    fn an_empty_json_array_is_extracted() {
        assert_eq!(extract_json_array("[]").as_deref(), Some("[]"));
    }

    #[test]
    fn a_text_without_an_array_extracts_nothing() {
        assert!(extract_json_array("模型只说了一句话").is_none());
    }

    /// **`]` 早于 `[`**——抠不出数组，返回 `None`（不许 panic）。
    #[test]
    fn an_array_whose_brackets_are_reversed_extracts_nothing() {
        assert_eq!(extract_json_array("]x["), None);
    }

    #[test]
    fn the_json_object_is_extracted() {
        let raw = "```json\n{\"summary\": \"还行\"}\n```";
        assert_eq!(
            extract_json_object(raw).as_deref(),
            Some("{\"summary\": \"还行\"}")
        );
    }

    /// **空对象也是合法答案**。
    #[test]
    fn an_empty_json_object_is_extracted() {
        assert_eq!(extract_json_object("{}").as_deref(), Some("{}"));
    }

    #[test]
    fn a_text_without_an_object_extracts_nothing() {
        assert!(extract_json_object("模型只说了一句话").is_none());
    }

    /// **`}` 早于 `{`**——抠不出对象，返回 `None`（不许 panic）。
    #[test]
    fn an_object_whose_braces_are_reversed_extracts_nothing() {
        assert_eq!(extract_json_object("}x{"), None);
    }

    /// **嵌套的对象要抠全**——
    /// 取的是**最后一个 `}`**，不是第一个：
    /// 只取第一个的话，嵌套的那一层就被截断了（抠出来的不是合法 JSON）。
    #[test]
    fn a_nested_object_is_extracted_whole() {
        let raw = "```json\n{\"summary\": {\"good\": 1}}\n```";
        assert_eq!(
            extract_json_object(raw).as_deref(),
            Some("{\"summary\": {\"good\": 1}}")
        );
    }
}
