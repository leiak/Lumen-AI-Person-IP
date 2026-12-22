//! 把粘贴的文本拆成一条条评论。
//!
//! **一行一条**：用户从网页复制评论时，通常一条一行。
//! 空行跳过、行首行尾的空白去掉。
//!
//! **超长的行截断到上限**（正文上限 2000 字，截断后末尾留一个省略号）。
//!
//! **同一份文本里内容一样的只留一条**（保留首次出现）：
//! 重复粘贴同一段话不该产生两条评论。
//! **比的是截断之后的内容**——截断后才算一样。
//!
//! **这一层不碰数据库**：拆完是「一批文本」，
//! 入库与去重是 `domain::comment` 的事——两层分开，
//! 「怎么拆」与「怎么存」能各自单测。

/// 一条评论的**正文**上限：2000 字。
///
/// **超出的部分截断并追加一个省略号**：所以截断之后整条的长度是
/// **上限 + 1**（2000 字正文 + 1 个 `…`）。
/// 入库那一侧（`domain::comment` 与表结构）没有长度约束，
/// 2001 字的评论是真的能存进去的。
pub const MAX_CONTENT_CHARS: usize = 2000;

/// 把粘贴的文本拆成一条条评论。
///
/// **三个动作的顺序：trim → 截断 → 去重。**
///
/// - **trim**：去掉行首行尾的空白；空行跳过。
/// - **截断**：正文超过上限的部分砍掉，末尾补一个省略号。
///   **按字符（Unicode 标量）算，不是按字节**——按字节砍会把汉字切成半个。
///   代价是 emoji 这类由多个标量组成的表情可能被砍成半个。
/// - **去重**：截断之后整串一样的内容只留一条（保留首次出现的那条）。
///
/// **「先截断、后去重」有个后果**：两条**正文不同**的长评论，
/// 只要前 2000 字一样，截断之后就变得一样，第二条会被当成重复项丢掉。
/// 规格没写这种情况怎么办，这里按「截断后一样就是重复」处理——
/// **代价是第二条评论被静默丢掉**。
///
/// **孤立的 `\r` 不算换行**：`str::lines()` 只认 `\n` 与 `\r\n`。
/// 用户粘来一段含孤立 `\r` 的文本（老 Mac 格式、部分 PDF 复制）时，
/// 整段会被当成一行，然后被截断到上限——**后面的内容全丢**。
/// 这是当前的行为，不改。
///
/// **去重是 O(n²)**：每条都跟已收的全部条目比一遍。
/// 一次粘贴也就几百行，这个量级完全够用；
/// 换成 `HashSet` 只会让「保留首次出现」这条语义更难读。
pub fn parse_pasted(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in raw.lines() {
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        // **太长的行截断**：一整篇被当成一行粘进来时，
        // 不截的话那一条会长到把界面撑坏。
        let capped: String = if text.chars().count() > MAX_CONTENT_CHARS {
            let mut cut: String = text.chars().take(MAX_CONTENT_CHARS).collect();
            cut.push('…');
            cut
        } else {
            text.to_string()
        };
        // **同一份文本里重复的行只留一条**：
        // 用户把同一段话粘贴两遍，不该产生两条评论。
        if out.iter().any(|c| c == &capped) {
            continue;
        }
        out.push(capped);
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

    /// **正好 2000 字不该被截断**。
    ///
    /// **为什么这条重要**：截断的判据是「超出的部分」——
    /// 正好到上限的行没有超出的部分，既不该被截短，更不该多出省略号。
    /// 判据差一（`>` 写成 `>=`）就会把用户的内容平白砍掉。
    #[test]
    fn a_line_at_the_limit_is_not_cut() {
        let exact = "字".repeat(2000);
        let out = parse_pasted(&exact);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].chars().count(), 2000, "正好 2000 字不该被截断");
        assert!(!out[0].ends_with('…'), "正好 2000 字不该多出省略号");
    }

    /// **正文上限就是 2000 字**。
    ///
    /// **为什么这条重要**：上限是这个模块对外的约定——
    /// 改小了会让长评论被提前截断，改大了会让界面撑坏。
    /// 别的测试都拿 `MAX_CONTENT_CHARS` 来构造输入与断言，
    /// 常量一改它们跟着改，就测不出「上限被人动了」。
    #[test]
    fn the_content_limit_is_two_thousand() {
        assert_eq!(MAX_CONTENT_CHARS, 2000, "一条评论的正文上限是 2000 字");
    }

    /// **截断保留的是开头那一段**。
    ///
    /// **为什么这条重要**：用户粘的是一整段话，砍掉开头就丢了最初的语境。
    /// 输入用两种不同的字，从尾巴取还是从开头取一眼就能看出来。
    #[test]
    fn a_cut_line_keeps_its_beginning() {
        let long = "甲".repeat(2000) + "乙".repeat(50).as_str();
        let out = parse_pasted(&long);
        assert_eq!(out.len(), 1);
        assert!(
            out[0].starts_with(&"甲".repeat(2000)),
            "截断后要保留开头那一段"
        );
        assert!(out[0].ends_with('…'), "截断后要留一个省略号");
    }

    /// **trim 过的与没 trim 过的同一条，只算一条**。
    ///
    /// **为什么这条重要**：去重是按**内容**做的，而 trim 在去重**之前**——
    /// 「abc」与「  abc  」是同一条，不该变成两条。
    /// 两种先后顺序都要盖住：谁先谁后都不该多出一条。
    #[test]
    fn a_line_and_its_trimmed_version_count_as_one() {
        let out = parse_pasted("  abc  \nabc");
        assert_eq!(out, vec!["abc"], "trim 之后的同一条只该留一条");

        let out = parse_pasted("abc\n  abc  ");
        assert_eq!(out, vec!["abc"], "trim 之后的同一条只该留一条");
    }

    /// **一行里的空格不该把它拆成两条**。
    ///
    /// **为什么这条重要**：评论正文里常有空格（「写得真好 哈哈哈」）。
    /// 按空白拆行会把这种一行炸成两条评论。
    #[test]
    fn a_line_with_spaces_inside_stays_one_comment() {
        let out = parse_pasted("第一条 补充说明\n第二条");
        assert_eq!(out, vec!["第一条 补充说明", "第二条"]);
    }

    /// **空输入不给评论**。
    ///
    /// **为什么这条重要**：用户可能什么都不粘就点导入。
    /// 空输入该得到「一条都没有」，而不是一条空评论。
    ///
    /// **「空串」那条断言防的是整体走偏**（比如有人把 `lines()` 换成
    /// 会给空串也产出一行的写法）——它**没有单点变异能单独打红**：
    /// `str::lines()` 对空串不产出行是 Rust 的既定行为。
    /// 真正把它打红的是下面「只有空白」与「只有空行」那两条
    /// （变异：删掉空行检查）。
    #[test]
    fn an_empty_text_gives_no_comments() {
        assert!(parse_pasted("").is_empty(), "空输入不该产出评论");
        assert!(
            parse_pasted("   ").is_empty(),
            "只有空白的输入不该产出评论"
        );
        assert!(
            parse_pasted("\n\n").is_empty(),
            "只有空行的输入不该产出评论"
        );
    }
}
