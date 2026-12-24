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
/// **只有一个 ``` 时，去掉首尾空白后整段返回**——模型只吐半个围栏是很常见的输出，
/// 那时**不能去切**（`first == last` 时切出来的区间起止颠倒，**会 panic**）。
pub fn strip_fence(text: &str) -> &str {
    let trimmed = text.trim();
    let Some(first) = trimmed.find("```") else {
        return trimmed;
    };
    let Some(last) = trimmed.rfind("```") else {
        return trimmed;
    };
    if last <= first {
        return trimmed;
    }
    let inner = &trimmed[first + 3..last];
    // 围栏后面可能跟着语言名（```json / ```JSON）。
    // **只去空格与制表符，换行不去**：换行是「语言名那一行」与「内容第一行」的分界，
    // 一起去掉就分不出来了——```\n[1]``` 这种**没有语言名**的围栏
    // 会把内容那一行也当成语言名丢掉，抠出来是空串。
    let inner = inner.trim_start_matches([' ', '\t']);
    match inner.find('\n') {
        Some(i) => inner[i + 1..].trim(),
        None => inner.trim(),
    }
}

/// 抠出 JSON **数组**的文本（第一个 `[` 到最后一个 `]`）。
///
/// **模型常在 JSON 外面套一层 ``` 围栏**，还爱加一句「好的，这是结果：」。
/// 所以这里先去掉围栏，再取**第一个 `[` 到最后一个 `]`** 之间那一段。
///
/// **已知边界**：模型正文里若在 JSON 之前先写了带方括号的说明，
/// 区间会从那个 `[` 起算，抠出来的东西不是合法 JSON。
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
        assert_eq!(strip_fence("```\n[1]\n```"), "[1]");
    }

    #[test]
    fn a_text_without_a_fence_is_returned_as_is() {
        assert_eq!(strip_fence("  [1]  "), "[1]");
    }

    #[test]
    fn a_half_fence_is_not_cut() {
        // **不能 panic**：只有一个 ``` 时切出来的区间起止颠倒。
        assert_eq!(strip_fence("```json\n[1]"), "```json\n[1]");
    }

    #[test]
    fn the_json_array_is_extracted() {
        let raw = "好的，这是结果：\n```json\n[{\"id\": 1}]\n```";
        assert_eq!(extract_json_array(raw).as_deref(), Some("[{\"id\": 1}]"));
    }

    #[test]
    fn a_text_without_an_array_extracts_nothing() {
        assert!(extract_json_array("模型只说了一句话").is_none());
    }

    #[test]
    fn the_json_object_is_extracted() {
        let raw = "```json\n{\"summary\": \"还行\"}\n```";
        assert_eq!(
            extract_json_object(raw).as_deref(),
            Some("{\"summary\": \"还行\"}")
        );
    }

    #[test]
    fn a_text_without_an_object_extracts_nothing() {
        assert!(extract_json_object("模型只说了一句话").is_none());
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
