use chrono::{Local, NaiveDateTime, TimeZone};

/// 热度半衰期（天）。7 天前的素材，热度减半。
pub const HALF_LIFE_DAYS: f64 = 7.0;

/// 时间未知时的时效系数。
///
/// 取 0.5 而不是 0 或 1：时间未知不代表「很旧」也不代表「很新」，
/// 取中位数让它既不占便宜也不吃亏。
pub const UNKNOWN_RECENCY: f64 = 0.5;

/// 来源权重的下界。
pub const MIN_WEIGHT: f64 = 0.1;

/// 来源权重的上界。
pub const MAX_WEIGHT: f64 = 3.0;

/// 时间戳的存储格式（**本地时间**，与 DB 的 `datetime('now','localtime')` 对齐）。
pub const TS_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// 解析 `%Y-%m-%d %H:%M:%S` 格式的时间戳。解析不了返回 `None`。
pub fn parse_published_at(s: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(s.trim(), TS_FORMAT).ok()
}

/// 把 Unix 秒级时间戳格式化成本地时间字符串。
pub fn format_local(secs: i64) -> Option<String> {
    Local
        .timestamp_opt(secs, 0)
        .single()
        .map(|dt| dt.format(TS_FORMAT).to_string())
}

/// 时效系数：`0.5 ^ (age_days / 7)`。
///
/// - 未来时间 → 1.0（不是 >1）
/// - 今天 → 1.0
/// - 解析不了或为 `None` → `UNKNOWN_RECENCY`
pub fn recency(published_at: Option<&str>, now: NaiveDateTime) -> f64 {
    let Some(raw) = published_at else {
        return UNKNOWN_RECENCY;
    };
    let Some(t) = parse_published_at(raw) else {
        return UNKNOWN_RECENCY;
    };
    let age_days = (now - t).num_days();
    if age_days <= 0 {
        return 1.0;
    }
    0.5f64.powf(age_days as f64 / HALF_LIFE_DAYS)
}

/// 热度分 = 来源权重 × 时效系数。
///
/// 权重被夹到 `[0.1, 3.0]`——用户可能填 0 或 100，前者会让素材永远沉底，
/// 后者会让它永远置顶。
pub fn hot_score(weight: f64, published_at: Option<&str>, now: NaiveDateTime) -> f64 {
    let w = weight.clamp(MIN_WEIGHT, MAX_WEIGHT);
    (w * recency(published_at, now) * 10_000.0).round() / 10_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> NaiveDateTime {
        NaiveDateTime::parse_from_str("2026-12-10 12:00:00", TS_FORMAT).unwrap()
    }

    fn ts(offset_days: i64) -> String {
        (now() - chrono::Duration::days(offset_days))
            .format(TS_FORMAT)
            .to_string()
    }

    #[test]
    fn unknown_published_at_uses_neutral_recency() {
        assert_eq!(recency(None, now()), UNKNOWN_RECENCY);
        assert_eq!(recency(Some("不是时间"), now()), UNKNOWN_RECENCY);
    }

    #[test]
    fn today_is_full_recency() {
        assert!((recency(Some(&ts(0)), now()) - 1.0).abs() < 1e-9);
    }

    /// 半衰期就是 7 天——这条锁住衰减曲线。
    #[test]
    fn seven_days_halves_recency() {
        assert!((recency(Some(&ts(7)), now()) - 0.5).abs() < 1e-6);
        assert!((recency(Some(&ts(14)), now()) - 0.25).abs() < 1e-6);
    }

    /// 未来时间不能给 >1 的系数——那会让「还没发布」的内容霸榜。
    #[test]
    fn future_published_at_is_capped_at_one() {
        assert_eq!(recency(Some(&ts(-3)), now()), 1.0);
    }

    #[test]
    fn weight_is_clamped() {
        let s = hot_score(0.0, Some(&ts(0)), now());
        assert!((s - MIN_WEIGHT).abs() < 1e-9, "权重下界应夹到 0.1，实际: {s}");

        let s = hot_score(100.0, Some(&ts(0)), now());
        assert!((s - MAX_WEIGHT).abs() < 1e-9, "权重上界应夹到 3.0，实际: {s}");
    }

    #[test]
    fn hot_score_combines_weight_and_recency() {
        let s = hot_score(2.0, Some(&ts(7)), now());
        assert!((s - 1.0).abs() < 1e-6, "2.0 × 0.5 = 1.0，实际: {s}");
    }

    /// 分数保留 4 位小数，避免浮点噪声写进库里。
    #[test]
    fn hot_score_is_rounded_to_four_decimals() {
        let s = hot_score(1.23456, Some(&ts(3)), now());
        let decimals = s.to_string().split('.').nth(1).map(|d| d.len()).unwrap_or(0);
        assert!(decimals <= 4, "小数位不应超过 4，实际: {s}");
    }

    #[test]
    fn parse_rejects_bad_format() {
        assert!(parse_published_at("2026/12/10").is_none());
        assert!(parse_published_at("").is_none());
        assert!(parse_published_at("2026-12-10 12:00:00").is_some());
    }

    /// Unix 秒 → 本地时间字符串。跨时区时也必须能跑通。
    #[test]
    fn format_local_round_trips() {
        let s = format_local(1_700_000_000).expect("格式化");
        assert_eq!(s.len(), 19, "格式应为 YYYY-MM-DD HH:MM:SS，实际: {s}");
    }
}
