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

/// 解析用的格式：比 `TS_FORMAT` 多一段**可选**的小数秒。
///
/// `%.f` 的「可选」是关键：它既能吃下 `2026-12-10 12:00:00.123`，
/// 也能吃下不带小数秒的 `2026-12-10 12:00:00`——
/// 所以解析只用这一个格式就够，不必先试标准格式再试带小数的。
const TS_PARSE_FORMAT: &str = "%Y-%m-%d %H:%M:%S%.f";

/// 热度分保留的小数位数的缩放因子（`10^4`）。
///
/// 用来把分数四舍五入到 4 位小数，避免浮点噪声
/// （`0.30000000000000004` 这种）写进库里。
const SCORE_SCALE: f64 = 10_000.0;

/// 一天有多少秒。算「小数天」时用。
const SECS_PER_DAY: f64 = 86_400.0;

/// 解析时间戳。解析不了返回 `None`。
///
/// 接受 `%Y-%m-%d %H:%M:%S` 与 `%Y-%m-%d %H:%M:%S%.f` 两种形态。
///
/// **不接受 RFC 3339**（`2026-12-10T12:00:00Z`）：那是带时区的，
/// 与库里存的**本地时间**不是一个基准，混着算会让热度整体偏一个时区。
/// 要用 RFC 3339 就先转成本地时间再存。
///
/// **解析失败与「没有时间」同归 `UNKNOWN_RECENCY`，且不报错**——
/// 所以写入方必须用本模块的 `format_local` 产出时间戳，别自己拼字符串。
pub fn parse_published_at(s: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(s.trim(), TS_PARSE_FORMAT).ok()
}

/// 把 Unix 秒级时间戳格式化成本地时间字符串。
///
/// **不能用 `single()`**：夏令时回拨的那一小时里，同一个 Unix 秒对应
/// 两个合法本地时间，`single()` 会返回 `None`——调用方分不清
/// 「没有时间戳」和「这个时刻有两个解释」。`earliest()` 取第一个。
/// 返回 `None` 只剩一种情况：这个本地时刻**不存在**（夏令时前跳跳过的那一小时）。
pub fn format_local(secs: i64) -> Option<String> {
    Local
        .timestamp_opt(secs, 0)
        .earliest()
        .map(|dt| dt.format(TS_FORMAT).to_string())
}

/// 时效系数：`0.5 ^ (age_days / 7)`，**age_days 是小数天**。
///
/// - 未来时间 → 1.0（不是 >1）
/// - 不足 24 小时 → 接近 1.0（随时间连续下降，不是满血）
/// - 解析不了或为 `None` → `UNKNOWN_RECENCY`
///
/// **为什么用小数天而不是 `num_days()`**：`num_days()` 是向零截断，
/// 于是「昨天 23:00 发布」和「今天 12:00 发布」得到同一个系数（都算 0 天 → 1.0），
/// 而且曲线在每天 0 点会突然掉 9.4%，按天跳成阶梯。
///
/// **夏令时切换当天有 ±1 小时误差**：`now` 与 `t` 都是**墙钟**时间，
/// 夏令时回拨的那一小时里同一个墙钟对应两个真实瞬间，naive 相减分不清。
/// 影响 <1%（半衰期 7 天，1 小时只占 0.6%），不值得为此引入时区库。
///
/// `now` 必须是**本地时间**（`Local::now().naive_local()`）——
/// 传 UTC 会整体偏一个时区，热度排序静默错乱。
pub fn recency(published_at: Option<&str>, now: NaiveDateTime) -> f64 {
    let Some(raw) = published_at else {
        return UNKNOWN_RECENCY;
    };
    let Some(t) = parse_published_at(raw) else {
        return UNKNOWN_RECENCY;
    };
    let age_days = (now - t).num_seconds() as f64 / SECS_PER_DAY;
    if age_days <= 0.0 {
        return 1.0;
    }
    0.5f64.powf(age_days / HALF_LIFE_DAYS)
}

/// 热度分 = 来源权重 × 时效系数。
///
/// 权重被夹到 `[0.1, 3.0]`——用户可能填 0 或 100，前者会让素材永远沉底，
/// 后者会让它永远置顶。
///
/// **NaN 单独挡掉**：`clamp` 挡不住 NaN（NaN 与任何数的比较都返回 false），
/// 而 NaN 一路传下去会被 SQLite 存成 NULL——「已打分」就变成了「未打分」。
/// `±inf` 仍由 `clamp` 正常处理（→ 0.1 / 3.0）。
///
/// **返回 0.0 是「有效分数」**，与「未打分」（`None`）语义不同：
/// 写入路径必须显式列出 `hot_score` 列，未打分就写 NULL。
///
/// `now` 必须是**本地时间**（`Local::now().naive_local()`）。
pub fn hot_score(weight: f64, published_at: Option<&str>, now: NaiveDateTime) -> f64 {
    if weight.is_nan() {
        return 0.0;
    }
    let w = weight.clamp(MIN_WEIGHT, MAX_WEIGHT);
    (w * recency(published_at, now) * SCORE_SCALE).round() / SCORE_SCALE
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
        // 0.5 是**字面量**：时间未知取中位数，既不占便宜也不吃亏。
        // 若改成断言 UNKNOWN_RECENCY 自身，改常量这条测试就抓不住了。
        assert_eq!(recency(None, now()), 0.5);
        assert_eq!(recency(Some("不是时间"), now()), 0.5);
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

    /// 时效按**小数天**连续衰减，不能按整天截断。
    ///
    /// 12 小时前发布的素材不该和「刚刚发布」一样满血——
    /// 截断成整天的话两者都是 0 天 → 1.0。
    #[test]
    fn recency_uses_fractional_days() {
        let half_day_ago = (now() - chrono::Duration::hours(12))
            .format(TS_FORMAT)
            .to_string();
        let r = recency(Some(&half_day_ago), now());
        let expected = 0.5f64.powf(0.5 / HALF_LIFE_DAYS);
        assert!((r - expected).abs() < 1e-9, "12 小时前应约等于 {expected}，实际: {r}");
        assert!(
            r < 1.0,
            "12 小时前不应与刚刚发布同分（整天截断的坑），实际: {r}"
        );
    }

    /// 跨过 24 小时的那一分钟，不该让分数突然掉一截。
    ///
    /// 截断成整天的话：23 小时 58 分前 → 0 天 → 1.0；
    /// 24 小时 2 分前 → 1 天 → 0.9057。**差 2 分钟掉 9.4%**。
    #[test]
    fn recency_does_not_step_at_day_boundary() {
        let just_under = (now() - chrono::Duration::hours(24) + chrono::Duration::minutes(2))
            .format(TS_FORMAT)
            .to_string();
        let just_over = (now() - chrono::Duration::hours(24) - chrono::Duration::minutes(2))
            .format(TS_FORMAT)
            .to_string();
        let a = recency(Some(&just_under), now());
        let b = recency(Some(&just_over), now());
        assert!(a > b, "更近的应更热，实际: {a} vs {b}");
        assert!(
            (a - b).abs() < 0.01,
            "跨 24 小时边界不应有跳变，实际差: {}",
            (a - b).abs()
        );
    }

    #[test]
    fn weight_is_clamped() {
        // 期望值写**字面量**：断言 MIN_WEIGHT / MAX_WEIGHT 自身的话，
        // 改常量这条测试就抓不住了。
        let s = hot_score(0.0, Some(&ts(0)), now());
        assert!((s - 0.1).abs() < 1e-9, "权重下界应夹到 0.1，实际: {s}");

        let s = hot_score(100.0, Some(&ts(0)), now());
        assert!((s - 3.0).abs() < 1e-9, "权重上界应夹到 3.0，实际: {s}");

        // 区间内**不夹**——这一支没被上面两条覆盖。
        let s = hot_score(1.5, Some(&ts(0)), now());
        assert!((s - 1.5).abs() < 1e-9, "区间内的权重不该被夹，实际: {s}");

        // ±inf 由 `clamp` 正常夹到边界（不像 NaN 那样穿过去）。
        let s = hot_score(f64::INFINITY, Some(&ts(0)), now());
        assert!((s - 3.0).abs() < 1e-9, "正无穷应夹到上界，实际: {s}");
        let s = hot_score(f64::NEG_INFINITY, Some(&ts(0)), now());
        assert!((s - 0.1).abs() < 1e-9, "负无穷应夹到下界，实际: {s}");
    }

    #[test]
    fn hot_score_combines_weight_and_recency() {
        let s = hot_score(2.0, Some(&ts(7)), now());
        assert!((s - 1.0).abs() < 1e-6, "2.0 × 0.5 = 1.0，实际: {s}");
    }

    /// 时间未知时，`hot_score` 也要走中性系数（0.5），而不是别的分支。
    #[test]
    fn hot_score_with_unknown_published_at_uses_half_recency() {
        // 2.0 × 0.5 = 1.0
        let s = hot_score(2.0, None, now());
        assert!((s - 1.0).abs() < 1e-9, "未知时间的热度应折半，实际: {s}");
        let s = hot_score(2.0, Some("不是时间"), now());
        assert!((s - 1.0).abs() < 1e-9, "解析失败的时刻同样折半，实际: {s}");
    }

    /// 分数的**具体值**必须钉死。
    ///
    /// 只断言「小数位 ≤ 4」区分不出四舍五入与截断，也不校验任何数值。
    /// 这条用黄金值把整条计算链（时效 × 权重 × 舍入）钉死：
    /// recency(3 天) = 0.5^(3/7) ≈ 0.742997，
    /// 0.742997 × 1.23456 ≈ 0.917274 → 四舍五入到 4 位 = 0.9173。
    #[test]
    fn hot_score_has_a_pinned_golden_value() {
        let s = hot_score(1.23456, Some(&ts(3)), now());
        assert!((s - 0.9173).abs() < 1e-9, "热度分应等于 0.9173，实际: {s}");
    }

    /// NaN 权重不能变成 NaN 分数。
    ///
    /// NaN 存进 SQLite 会变成 NULL，「已打分」就变成了「未打分」。
    #[test]
    fn nan_weight_does_not_produce_nan_score() {
        let s = hot_score(f64::NAN, Some(&ts(0)), now());
        assert!(!s.is_nan(), "NaN 权重不应产出 NaN 分数，实际: {s}");
        assert_eq!(s, 0.0, "NaN 权重的分数应是 0.0，实际: {s}");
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
        // RFC 3339 带时区，与库里的本地时间不是一个基准，不接受。
        assert!(
            parse_published_at("2026-12-10T12:00:00Z").is_none(),
            "RFC 3339 不该被接受"
        );
        // 前后空白要能被 trim 掉——从 DB 读出来的 TEXT 是可能带空白的。
        assert!(
            parse_published_at("  2026-12-10 12:00:00  ").is_some(),
            "前后空白应被 trim 掉"
        );
    }

    /// 带小数秒的时间戳也要能解析。
    ///
    /// `chrono` 的 `NaiveDateTime` 默认 `Display` 就带毫秒——
    /// 解析不了它，整批素材的时效系数会恒为 0.5（静默降级）。
    #[test]
    fn parse_accepts_fractional_seconds() {
        let t = parse_published_at("2026-12-10 12:00:00.123").expect("带小数秒的时间戳应能解析");
        assert_eq!(
            t.format(TS_FORMAT).to_string(),
            "2026-12-10 12:00:00",
            "小数秒部分应被丢弃——存储格式是秒级精度"
        );
        // 不带小数秒的老格式依然能解析。
        assert!(parse_published_at("2026-12-10 12:00:00").is_some());
    }

    /// Unix 秒 → 本地时间字符串。跨时区时也必须能跑通。
    #[test]
    fn format_local_round_trips() {
        let s = format_local(1_700_000_000).expect("格式化");
        assert_eq!(s.len(), 19, "格式应为 YYYY-MM-DD HH:MM:SS，实际: {s}");
        // 真 round trip：自己解析得回来。
        assert!(
            parse_published_at(&s).is_some(),
            "格式化结果应能被自己解析回来: {s}"
        );
    }
}
