//! 把粘贴的文本拆成一条条评论。
//!
//! **一行一条**：用户从网页复制评论时，通常一条一行。
//! 空行跳过、行首行尾的空白去掉。
//!
//! **同一份文本里完全相同的内容只留一条**（保留首次出现）：
//! 重复粘贴同一段话不该产生两条评论。
//!
//! **这一层不碰数据库**：拆完是「一批文本」，
//! 入库与去重是 `domain::comment` 的事——两层分开，
//! 「怎么拆」与「怎么存」能各自单测。

/// 一条评论的最长字数。超出的部分截断。
pub const MAX_CONTENT_CHARS: usize = 2000;

/// 把粘贴的文本拆成一条条评论。
pub fn parse_pasted(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in raw.lines() {
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        // **太长的行截断**：一整篇被当成一行粘进来时，
        // 不截的话那一条会长到把界面撑坏。
        let text: String = if text.chars().count() > MAX_CONTENT_CHARS {
            let mut cut: String = text.chars().take(MAX_CONTENT_CHARS).collect();
            cut.push('…');
            cut
        } else {
            text.to_string()
        };
        // **同一份文本里重复的行只留一条**：
        // 用户把同一段话粘贴两遍，不该产生两条评论。
        if out.iter().any(|c| c == &text) {
            continue;
        }
        out.push(text);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **一行一条**。
    #[test]
    fn each_line_becomes_one_comment() {
        let out = parse_pasted("第一条\n第二条\n第三条");
        assert_eq!(out, vec!["第一条", "第二条", "第三条"]);
    }

    /// **空行跳过**。
    #[test]
    fn the_blank_lines_are_skipped() {
        let out = parse_pasted("\n  \n第一条\n\n第二条\n");
        assert_eq!(out, vec!["第一条", "第二条"]);
    }

    /// **行首行尾的空白去掉**。
    #[test]
    fn the_whitespace_around_a_line_is_removed() {
        let out = parse_pasted("  第一条  \t");
        assert_eq!(out, vec!["第一条"]);
    }

    /// **重复的行只留一条**。
    #[test]
    fn a_duplicated_line_is_kept_once() {
        let out = parse_pasted("重复\n别的\n重复");
        assert_eq!(out, vec!["重复", "别的"]);
    }

    /// **太长的行截断**，并留一个省略号。
    #[test]
    fn a_very_long_line_is_cut() {
        let long = "字".repeat(MAX_CONTENT_CHARS + 50);
        let out = parse_pasted(&long);
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].chars().count(),
            MAX_CONTENT_CHARS + 1,
            "截断后要留一个省略号"
        );
        assert!(out[0].ends_with('…'), "截断后要留一个省略号");
    }

    /// **Windows 的换行（`\r\n`）也要算一行**。
    #[test]
    fn the_windows_line_ending_is_handled() {
        let out = parse_pasted("第一条\r\n第二条");
        assert_eq!(out, vec!["第一条", "第二条"]);
    }
}
