//! 看板：把一段时间里的发布数据按**平台**、**日期**、**文章**三个维度聚合成一屏。
//!
//! **口径与复盘一致，但摊得更开**：复盘（`domain/feedback.rs`）只要
//! 「模型看得见的那些数」，看板要的是**每个维度都摊开**：
//! 四个平台各是多少、每天各是多少、哪几篇最好、哪几篇最差。
//!
//! **按日期部分比较，不按整串比较**：`substr(published_at, 1, 10) BETWEEN 起 AND 止`。
//! 整串比较时 `2026-12-24 10:00:00 > '2026-12-24'`——**区间最后一天会被整段漏掉**。
//!
//! **`published` 数的是发布记录，不是文章**：同一篇文章发在四个平台上，
//! 那就是**四次发布**——「发布了多少」是发布记录的事。
//!
//! **没有发布时间的记录不算进任何时间段**：`published_at` 是 `NULL` 的记录
//! 不知道哪天发的，就不能算进任何一段。
//!
//! **评论数单独查**：把评论 JOIN 进主查询会**放大浏览量**——一条发布记录挂了几条评论，
//! JOIN 之后它被复制成好几行，浏览量合计跟着翻倍。
//! 这个坑 `domain/feedback.rs` 里已经踩过一次，那里的注释就是成例。

use crate::infra::db::{brief_db_error, DbConn};
use crate::models::{Dashboard, DashboardTotals, Platform, PlatformStat};

/// 看板最多看多少天（一年）。
///
/// **为什么有上限**：趋势图是按天铺开的，区间越长，图越挤、
/// 每一天在图上越窄——一年（366 天）是「一年」这个直觉的宽度。
///
/// **超了明确报错，不静默截断**：截断出来的曲线会让用户以为
/// 「这就是全部」——那比报错更坏。
pub const MAX_TREND_DAYS: i64 = 366;

/// 爆款与扑街各取几条。
pub const ARTICLE_LIST_LEN: i64 = 5;

/// 算一屏看板数据。
///
/// **`start` 与 `end` 是闭区间**（两端都算进来）。
///
/// **区间太长直接报错**（见 [`MAX_TREND_DAYS`]）。
pub fn collect(
    conn: &DbConn,
    ip_id: i64,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> Result<Dashboard, String> {
    let days = (end - start).num_days() + 1;
    if days > MAX_TREND_DAYS {
        return Err(format!(
            "这段时间太长了: 看板最多看 {MAX_TREND_DAYS} 天，这段是 {days} 天"
        ));
    }
    let from = start.format("%Y-%m-%d").to_string();
    let to = end.format("%Y-%m-%d").to_string();

    let totals = collect_totals(conn, ip_id, &from, &to)?;
    let platforms = collect_platforms(conn, ip_id, &from, &to)?;

    Ok(Dashboard {
        ip_id,
        period: crate::domain::period::format_period(start, end),
        start_date: from,
        end_date: to,
        totals,
        platforms,
        // **趋势与爆款/扑街是 Task 3 加进来的**——
        // 这一版先把两个字段摆出来，编译器逼着下一个任务把它们填上。
        trend: Vec::new(),
        top_articles: Vec::new(),
        bottom_articles: Vec::new(),
    })
}

/// 查这段时间的合计。
fn collect_totals(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
) -> Result<DashboardTotals, String> {
    let mut stmt = conn
        .prepare(
            "SELECT COUNT(*),
                    COALESCE(SUM(pr.views), 0),
                    COALESCE(SUM(pr.likes), 0),
                    COALESCE(SUM(pr.saves), 0),
                    COALESCE(SUM(pr.shares), 0),
                    COALESCE(SUM(pr.fans), 0)
             FROM publish_record pr
             JOIN article a ON a.id = pr.article_id
             WHERE a.ip_id = ?1
               AND pr.published_at IS NOT NULL
               AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备统计看板合计失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let row = stmt
        .query_row(rusqlite::params![ip_id, from, to], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "统计看板合计失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;

    // **评论条数单独查**：把它 JOIN 进上面那条 SQL 会放大浏览量。
    let comments = count_comments(conn, ip_id, from, to)?;

    Ok(DashboardTotals {
        published: row.0,
        views: row.1,
        likes: row.2,
        saves: row.3,
        shares: row.4,
        fans: row.5,
        comments,
    })
}

/// 查这段时间的评论条数。
///
/// **单独一条 SQL 的理由**（与 `domain/feedback.rs` 一样）：
/// 一条发布记录挂了几条评论，JOIN 之后它就被复制成好几行——
/// 浏览量合计跟着翻倍，评论条数却是对的。
fn count_comments(conn: &DbConn, ip_id: i64, from: &str, to: &str) -> Result<i64, String> {
    let mut stmt = conn
        .prepare(
            "SELECT COUNT(*)
             FROM comment c
             JOIN publish_record pr ON pr.id = c.record_id
             JOIN article a ON a.id = pr.article_id
             WHERE a.ip_id = ?1
               AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备统计看板评论条数失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    stmt.query_row(rusqlite::params![ip_id, from, to], |r| r.get::<_, i64>(0))
        .map_err(|e| {
            tracing::error!(error = %e, "统计看板评论条数失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })
}

/// 一行平台合计（还没归到 `Platform` 上）。
///
/// **为什么中间要过一道字符串**：`publish_record.platform` 那一列存的是
/// 原始字符串（`"wechat"`），它**不保证**是四个平台里的哪一个
/// （那一列的取值清单以 `001_init.sql` 的 CHECK 为准）。
/// 过一道字符串，**库里出现了第五个平台值时，那一行会被忽略，而不是崩掉**。
struct PlatformRow {
    /// 库里的平台字符串。
    platform: String,
    /// 发布条数。
    published: i64,
    /// 阅读合计。
    views: i64,
    /// 点赞合计。
    likes: i64,
    /// 收藏合计。
    saves: i64,
    /// 转发合计。
    shares: i64,
    /// 涨粉合计。
    fans: i64,
}

/// 查四个平台各自的合计。
///
/// **四个平台都返回**（没有数据的平台也给 0），**顺序固定**
/// （`Platform::ALL` 的顺序：公众号、小红书、知乎、头条）。
///
/// **为什么要固定顺序**：柱状图上「知乎这一栏是空的」本身是信息；
/// 顺序固定是为了四根柱子每次都在同一个位置，用户不用每次重新找。
fn collect_platforms(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
) -> Result<Vec<PlatformStat>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT pr.platform,
                    COUNT(*),
                    COALESCE(SUM(pr.views), 0),
                    COALESCE(SUM(pr.likes), 0),
                    COALESCE(SUM(pr.saves), 0),
                    COALESCE(SUM(pr.shares), 0),
                    COALESCE(SUM(pr.fans), 0)
             FROM publish_record pr
             JOIN article a ON a.id = pr.article_id
             WHERE a.ip_id = ?1
               AND pr.published_at IS NOT NULL
               AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
             GROUP BY pr.platform",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备统计各平台合计失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok(PlatformRow {
                platform: r.get(0)?,
                published: r.get(1)?,
                views: r.get(2)?,
                likes: r.get(3)?,
                saves: r.get(4)?,
                shares: r.get(5)?,
                fans: r.get(6)?,
            })
        })
        .map_err(|e| {
            tracing::error!(error = %e, "统计各平台合计失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let mut found = Vec::new();
    for r in rows {
        found.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取各平台合计的一行失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?);
    }

    // **评论条数按平台单独查**（理由与上面那条一样：JOIN 会放大浏览量）。
    let comment_counts = count_comments_by_platform(conn, ip_id, from, to)?;

    // **按 `Platform::ALL` 的顺序摆齐**：库里没有的平台也给 0。
    let mut out = Vec::new();
    for p in Platform::ALL {
        let row = found.iter().find(|r| r.platform == p.as_str());
        let comments = comment_counts
            .iter()
            .find(|(name, _)| name == p.as_str())
            .map(|(_, n)| *n)
            .unwrap_or(0);
        out.push(PlatformStat {
            platform: p,
            published: row.map(|r| r.published).unwrap_or(0),
            views: row.map(|r| r.views).unwrap_or(0),
            likes: row.map(|r| r.likes).unwrap_or(0),
            saves: row.map(|r| r.saves).unwrap_or(0),
            shares: row.map(|r| r.shares).unwrap_or(0),
            fans: row.map(|r| r.fans).unwrap_or(0),
            comments,
        });
    }
    Ok(out)
}

/// 查各平台的评论条数。
fn count_comments_by_platform(
    conn: &DbConn,
    ip_id: i64,
    from: &str,
    to: &str,
) -> Result<Vec<(String, i64)>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT pr.platform, COUNT(*)
             FROM comment c
             JOIN publish_record pr ON pr.id = c.record_id
             JOIN article a ON a.id = pr.article_id
             WHERE a.ip_id = ?1
               AND substr(pr.published_at, 1, 10) BETWEEN ?2 AND ?3
             GROUP BY pr.platform",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备统计各平台评论条数失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let rows = stmt
        .query_map(rusqlite::params![ip_id, from, to], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(|e| {
            tracing::error!(error = %e, "统计各平台评论条数失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取各平台评论条数的一行失败");
            format!("统计看板数据失败: {}", brief_db_error(&e))
        })?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::db::DbPool;

    /// 造一个临时库，返回（临时目录，连接池）。
    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造一个测试人设，返回它的 id。
    fn seed_ip(pool: &DbPool) -> i64 {
        let c = crate::infra::db::conn(pool).expect("取连接");
        crate::domain::test_support::insert_ip_profile(&c).expect("插入人设")
    }

    /// 造一条「某天发布过、有一组平台数据」的发布记录，返回它的 id。
    ///
    /// **造数走 `domain::test_support.rs`**：不写裸 SQL。
    fn seed_publish(
        conn: &rusqlite::Connection,
        ip_id: i64,
        title: &str,
        platform: &str,
        published_at: &str,
        views: i64,
        likes: i64,
    ) -> i64 {
        let aid =
            crate::domain::test_support::insert_article(conn, ip_id, title, "正文").expect("建文章");
        let rid =
            crate::domain::test_support::insert_publish_record(conn, aid, platform).expect("建发布记录");
        crate::domain::test_support::set_publish_record_published_at(conn, rid, published_at)
            .expect("写发布时间");
        crate::domain::test_support::set_publish_record_metrics(conn, rid, views, likes, 0, 0, 0)
            .expect("写平台数据");
        rid
    }

    /// 造一段周期（`起~止`），返回（起始日，结束日）。
    fn period_of(s: &str) -> (chrono::NaiveDate, chrono::NaiveDate) {
        crate::domain::period::parse_period("看板", s).expect("解析周期")
    }

    #[test]
    fn the_totals_add_up_the_publish_records() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);
        seed_publish(&c, ip_id, "乙", "zhihu", "2026-12-19 10:00:00", 50, 5);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        assert_eq!(d.totals.published, 2, "发布条数: {:?}", d.totals);
        assert_eq!(d.totals.views, 150, "阅读合计: {:?}", d.totals);
        assert_eq!(d.totals.likes, 15, "点赞合计: {:?}", d.totals);
        assert_eq!(d.totals.comments, 0, "评论条数: {:?}", d.totals);
        drop(dir);
    }

    #[test]
    fn the_four_platforms_are_always_returned_in_a_fixed_order() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **只造公众号的数据**：另外三个平台也要在清单里（给 0）。
        seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        let names: Vec<&str> = d
            .platforms
            .iter()
            .map(|p| p.platform.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["wechat", "xiaohongshu", "zhihu", "toutiao"],
            "四个平台都要在，且顺序固定: {names:?}"
        );
        assert_eq!(d.platforms[0].views, 100, "公众号的阅读数: {:?}", d.platforms[0]);
        assert_eq!(d.platforms[1].views, 0, "没数据的平台给 0: {:?}", d.platforms[1]);
        assert_eq!(d.platforms[1].published, 0, "没数据的平台给 0: {:?}", d.platforms[1]);
        drop(dir);
    }

    #[test]
    fn the_comments_are_counted_without_inflating_the_views() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rid = seed_publish(&c, ip_id, "甲", "wechat", "2026-12-18 10:00:00", 100, 10);
        // **挂两条评论**：JOIN 进主查询的话，浏览量会变成 200。
        crate::domain::test_support::insert_comment(&c, rid, "好", None, None, None).expect("建评论");
        crate::domain::test_support::insert_comment(&c, rid, "不错", None, None, None).expect("建评论");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        assert_eq!(d.totals.comments, 2, "评论条数: {:?}", d.totals);
        assert_eq!(d.totals.views, 100, "浏览量不许被评论放大: {:?}", d.totals);
        assert_eq!(d.platforms[0].comments, 2, "公众号的评论条数: {:?}", d.platforms[0]);
        drop(dir);
    }

    #[test]
    fn a_record_without_a_published_time_is_not_counted() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");
        // **不写发布时间**：不知道哪天发的，就不算进任何一段。
        let aid =
            crate::domain::test_support::insert_article(&c, ip_id, "甲", "正文").expect("建文章");
        let rid =
            crate::domain::test_support::insert_publish_record(&c, aid, "wechat").expect("建发布记录");
        crate::domain::test_support::set_publish_record_metrics(&c, rid, 100, 10, 0, 0, 0)
            .expect("写平台数据");

        let (start, end) = period_of("2026-12-18~2026-12-24");
        let d = collect(&c, ip_id, start, end).expect("算看板");
        assert_eq!(d.totals.published, 0, "没有发布时间的记录不算: {:?}", d.totals);
        assert_eq!(d.totals.views, 0, "没有发布时间的记录不算: {:?}", d.totals);
        drop(dir);
    }

    #[test]
    fn a_period_longer_than_the_maximum_is_refused() {
        let (dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = crate::infra::db::conn(&pool).expect("取连接");

        // **367 天**：比上限多一天。
        let (start, end) = period_of("2026-01-01~2027-01-03");
        let err = collect(&c, ip_id, start, end).expect_err("太长的周期应被拒");
        assert!(
            err.contains("这段时间太长了"),
            "文案里该有「这段时间太长了」，实际: {err}"
        );
        drop(dir);
    }
}
