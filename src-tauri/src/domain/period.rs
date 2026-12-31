//! 周期文本的公共件：**一段日期区间**怎么写、怎么解析。
//!
//! **为什么要抽出来**：复盘（`domain/feedback.rs`）与看板（`domain/dashboard.rs`）
//! 都要处理 `起始日~结束日` 这段文本。抄一份会漂——
//! 校验规则一改，抄的那份就会**放行坏文本**，两处的报错文案也就对不上了。
//!
//! **周期的形状**：`YYYY-MM-DD~YYYY-MM-DD`（例：`2026-12-18~2026-12-24`）。
//!
//! **日期必须定宽**（年份四位、月份与日期各两位）：
//! 周期文本是**排序键**——`feedback::list` 按 `period` 排，
//! 定宽不成立的话字典序就不是时间序。
//!
//! **`label` 是给错误文案用的**：复盘说「复盘周期…」，看板说「看板周期…」。
//! **同一套校验、两处文案**——校验只有一份实现，话各说各的。
//!
//! **按日期部分比较，不按整串比较**：那是**查询**层的口径
//! （`substr(published_at, 1, 10) BETWEEN 起 AND 止`），不在本模块。

use chrono::{Duration, Local, NaiveDate};

/// 最近 N 天的周期文本（**含今天**）。
///
/// **N 是天数，不是「往回退几天」**：`recent_period(7)` 覆盖今天在内的 7 天，
/// 起始日是 `结束日 - 6 天`。
///
/// **N 小于 1 时按 1 天算**：负的天数会让起始日晚于结束日，
/// 周期文本就成了「倒着的一段」。
pub fn recent_period(days: i64) -> String {
    let days = days.max(1);
    let end = Local::now().date_naive();
    let start = end - Duration::days(days - 1);
    format!("{start}~{end}")
}

/// 判断一段日期文本是不是**定宽**的 `YYYY-MM-DD`，且**每一段都是 ASCII 数字**。
///
/// **为什么要自己校验**：chrono 的 `%Y-%m-%d` **照单全收 1~4 位**——
/// `26-12-20` 会被当成公元 26 年，`2026-1-2` 也能过。
///
/// **为什么还要查「是不是数字」（不只是位宽）**：
/// 位宽查的是**字节数**，而一个汉字占 3 个字节——「：6」正好 4 个字节，
/// 能混过位宽检查，一路走到「回显用户输入」那条路，
/// 错误消息里就带进了全角冒号（**一条消息两种冒号**，违反仓库规矩）。
/// 换个带换行的输入（「2026-1\n-18」里的 `"1\n"` 正好 2 个字节），
/// 消息里还会带进裸换行。
/// **「ABCD-EF-GH」过得了位宽，但它压根不是日期。**
///
/// **只管定宽与数字，不管「是不是个存在的日子」**：
/// 那件事交给 chrono 的解析（`2026-02-30` 解析失败就报错）。
fn is_canonical_date(text: &str) -> bool {
    let Some((year, rest)) = text.split_once('-') else {
        return false;
    };
    let Some((month, day)) = rest.split_once('-') else {
        return false;
    };
    is_ascii_digits(year, 4) && is_ascii_digits(month, 2) && is_ascii_digits(day, 2)
}

/// 一段文本是不是**正好 `n` 个 ASCII 数字**。
///
/// **用字节数就够**：全是 ASCII 数字时，字节数与字符数相等。
fn is_ascii_digits(text: &str, n: usize) -> bool {
    text.len() == n && text.bytes().all(|b| b.is_ascii_digit())
}

/// 解析周期文本，返回（起始日，结束日）。
///
/// **格式必须是 `YYYY-MM-DD~YYYY-MM-DD`**：起始日不晚于结束日。
///
/// **`label` 是文案里的那两个字**（`复盘` / `看板`）：
/// 同一套校验，两处各说各的话。
///
/// **日期的两种坏法，文案要分开**：
/// - **格式不对**（位宽不对，或某一段不是数字，如 `2026-1-2`、`：6-12-18`）
///   → 说「请写成 2026-12-18 这样的格式」；
/// - **日子不存在**（写法对、但那天不存在，如 `2026-02-30`）→ 说「不存在」。
///
/// **分成两句不是为了啰嗦**：共用一句的话，
/// **把两条路的文案对调，用户就会收到「格式不对」去改一个格式没问题的日期**。
pub fn parse_period(label: &str, period: &str) -> Result<(NaiveDate, NaiveDate), String> {
    // **整体先 trim 一次**——其实**是冗余的**：`~` 两边各 trim 一次已经吃干净了，
    // 删掉它行为不变（等价变异，没有用例会红）。
    // 留着是因为「先去掉整体空白」这件事一眼看得见。
    let trimmed = period.trim();
    let Some((from, to)) = trimmed.split_once('~') else {
        return Err(format!(
            "{label}周期的格式不对: 请用「起始日~结束日」，例如 2026-12-18~2026-12-24"
        ));
    };
    let from = from.trim();
    let to = to.trim();
    if !is_canonical_date(from) {
        return Err(format!(
            "{label}周期的起始日期不对: 请写成 2026-12-18 这样的格式（年份四位，月份与日期各两位，且全是数字）"
        ));
    }
    if !is_canonical_date(to) {
        return Err(format!(
            "{label}周期的结束日期不对: 请写成 2026-12-24 这样的格式（年份四位，月份与日期各两位，且全是数字）"
        ));
    }
    let start = NaiveDate::parse_from_str(from, "%Y-%m-%d")
        .map_err(|_| format!("{label}周期的起始日期不存在: {from} 不是一个存在的日子"))?;
    let end = NaiveDate::parse_from_str(to, "%Y-%m-%d")
        .map_err(|_| format!("{label}周期的结束日期不存在: {to} 不是一个存在的日子"))?;
    if start > end {
        return Err(format!("{label}周期的起始日期不能晚于结束日期"));
    }
    Ok((start, end))
}

/// 把一段周期写成规范文本（`起始日~结束日`，定宽）。
///
/// **为什么要有这个出口**：存进去的周期文本必须是规范文本——
/// 免得同一段日期落成两种写法。
pub fn format_period(start: NaiveDate, end: NaiveDate) -> String {
    format!("{start}~{end}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_canonical_period_is_parsed() {
        let (start, end) = parse_period("看板", "2026-12-18~2026-12-24").expect("应该能解析");
        assert_eq!(start.to_string(), "2026-12-18", "起始日");
        assert_eq!(end.to_string(), "2026-12-24", "结束日");
    }

    #[test]
    fn the_spaces_around_the_tilde_are_ignored() {
        // **周期文本的两边可以有空格**：`~` 两边各 trim 一次。
        let (start, end) = parse_period("看板", " 2026-12-18 ~ 2026-12-24 ").expect("应该能解析");
        assert_eq!(start.to_string(), "2026-12-18", "起始日");
        assert_eq!(end.to_string(), "2026-12-24", "结束日");
    }

    #[test]
    fn the_label_shows_up_in_the_error_message() {
        // **同一套校验、两处文案**：看板这边说的是「看板周期」。
        let err = parse_period("看板", "2026-12-18").expect_err("应该报错");
        assert!(err.contains("看板周期的格式不对"), "实际: {err}");
        assert!(!err.contains("复盘"), "看板的文案里不该出现「复盘」: {err}");
    }

    #[test]
    fn the_six_kinds_of_bad_periods_are_refused() {
        // **六条分支各来一个**：格式、起始日格式、结束日格式、
        // 起始日不存在、结束日不存在、起始日晚于结束日。
        let cases = [
            ("2026-12-18", "格式不对"),
            ("26-12-18~2026-12-24", "起始日期不对"),
            ("2026-12-18~2026-12-4", "结束日期不对"),
            ("2026-02-30~2026-03-05", "起始日期不存在"),
            ("2026-01-01~2026-02-30", "结束日期不存在"),
            ("2026-12-24~2026-12-18", "不能晚于结束日期"),
        ];
        for (text, want) in cases {
            let err = parse_period("看板", text).expect_err("应该报错");
            assert!(
                err.contains(want),
                "周期 {text} 的文案里该有「{want}」，实际: {err}"
            );
        }
    }

    #[test]
    fn a_date_with_non_digit_characters_is_refused() {
        // **位宽对、但不是数字**：一个汉字占 3 个字节，
        // 「：6」正好 4 个字节，能混过位宽检查。
        // **换行**：「1\n」正好 2 个字节，也过得了位宽。
        // **压根不是日期**：四段位宽全对，但一个数字都没有。
        for text in [
            "：6-12-18~2026-12-24",
            "2026-1\n-18~2026-12-24",
            "ABCD-EF-GH~2026-12-24",
        ] {
            let err = parse_period("看板", text).expect_err("应该报错");
            assert!(
                err.contains("起始日期不对"),
                "周期 {text:?} 的文案里该有「起始日期不对」，实际: {err}"
            );
            assert!(!err.contains('：'), "错误消息里不许出现全角冒号: {err}");
            assert!(!err.contains('\n'), "错误消息里不许出现换行: {err}");
        }
    }

    #[test]
    fn the_recent_period_covers_the_given_number_of_days() {
        // **前后各取一次**：只取一次的话，跨过午夜的那一瞬间
        // 「取到的今天」和「算出来的今天」会差一天，测试假红。
        let before = Local::now().date_naive();
        let p = recent_period(7);
        let after = Local::now().date_naive();
        let (start, end) = parse_period("看板", &p).expect("最近 N 天要能解析");
        assert!(
            end == before || end == after,
            "最近 N 天要含今天（取到的今天：{before} 或 {after}，实际：{end}）"
        );
        assert_eq!((end - start).num_days(), 6, "7 天（含今天）是 6 天跨度");
    }

    #[test]
    fn a_non_positive_number_of_days_is_treated_as_one_day() {
        // **0 天（或负数）按 1 天算**：不然起始日晚于结束日，
        // 周期文本成了「倒着的一段」。
        let (start, end) = parse_period("看板", &recent_period(0)).expect("要能解析");
        assert_eq!(start, end, "0 天按 1 天算");
    }

    #[test]
    fn the_period_text_is_canonical() {
        let start = NaiveDate::from_ymd_opt(2026, 12, 18).expect("造起始日");
        let end = NaiveDate::from_ymd_opt(2026, 12, 24).expect("造结束日");
        assert_eq!(format_period(start, end), "2026-12-18~2026-12-24");
    }
}
