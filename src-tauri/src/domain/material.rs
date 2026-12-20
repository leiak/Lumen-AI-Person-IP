use crate::domain::{classify, fingerprint};
use crate::infra::db::{brief_db_error, conn, DbPool};
use crate::models::Material;
use rusqlite::params;

const COLUMNS: &str = "id, ip_id, source, source_id, url, title, summary, content, \
                       category, hot_score, used_count, fingerprint, published_at, created_at";

/// 列表默认条数。
pub const DEFAULT_LIMIT: i64 = 200;

/// 列表条数上限。
///
/// 上限存在的理由：`limit` 是前端传进来的，一个 `limit = 1000000`
/// 会把整库素材拉进内存——素材库是随采集不断增长的单表。
pub const MAX_LIMIT: i64 = 1000;

/// 列出某个人设的素材。
///
/// `category` 为 `None` 表示不限分类；`limit` 为 `None` 用默认条数。
/// 排序：热度分降序、id 降序。**未打分（NULL）的素材排在最后**——
/// SQLite 在 `DESC` 下把 NULL 排在末尾，符合「打分过的优先看」的预期。
pub fn list(
    pool: &DbPool,
    ip_id: i64,
    category: Option<&str>,
    limit: Option<i64>,
) -> Result<Vec<Material>, String> {
    let conn = conn(pool)?;
    let limit = effective_limit(limit);
    let sql = format!(
        "SELECT {COLUMNS} FROM material \
         WHERE ip_id = ?1 AND (?2 IS NULL OR category = ?2) \
         ORDER BY hot_score DESC, id DESC LIMIT ?3"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备素材列表查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![ip_id, category, limit], row_to_material)
        .map_err(|e| format!("查询素材列表失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取素材列表出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 把传入的 limit 夹到 `[1, MAX_LIMIT]`；`None` 用默认条数。
///
/// 抽成纯函数是为了能**直接测这张表**——在 SQL 层只看得到「返回了几行」，
/// 「夹到 1」和「夹到 2」不造够数据区分不出来。
fn effective_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// 写入或更新一条素材。
///
/// **必须用 `ON CONFLICT` upsert，不能「先 SELECT 查重再 INSERT」**——
/// 后者是 TOCTOU 竞态：两个采集任务同时处理同一条目时，
/// 两次 SELECT 都没查到，各自 INSERT，插出两行。
///
/// **DO UPDATE 是 last-non-null wins**：`summary` / `content` / `hot_score` /
/// `published_at` 都写成 `COALESCE(excluded.x, x)`——新值为 NULL 时**保留原值**。
/// 直接写 `excluded.x` 是 last-write-wins，NULL 会把已有值抹成空：
/// `add_manual` 的 `summary` 与 `hot_score` 恒为 `None`、`content` 在用户没填时
/// 为 `None`，用户第二次录入同一个素材、这次没填正文时，第一次存的正文会被静默清空。
///
/// **DO UPDATE 不碰 `used_count`**：那是 S3 选题消费时累加的，采集器碰它是越权。
/// 同理不碰 `title` / `url` / `source`：这三列是素材的身份标识，
/// 同一个指纹只应代表同一条素材。
///
/// **调用方必须先 trim 标题再算指纹**：`upsert` 存进库里的是 trim 过的标题，
/// 若指纹按未 trim 的标题算，同一条素材两轮采集的空白差异会算出两个指纹、插出两行。
///
/// **「是否新增」标志位是尽力而为**：它来自写库**前**的一次预读 SELECT，
/// 与随后的 INSERT 之间没有事务，极端并发下可能把「更新」报成「新增」。
/// 它只用来填采集报表的计数，**不影响数据正确性**（去重靠 `ON CONFLICT` 保证）。
///
/// **传入的连接必须来自连接池**（`infra::db::conn`），或自行开过
/// `PRAGMA foreign_keys = ON`：`foreign_keys` 与 `busy_timeout` 都是**连接级**设置，
/// 裸 `rusqlite::Connection` 默认**不开外键**，`material.ip_id → ip_profile(id)`
/// 的外键保护会被静默放松。
///
/// 返回 `(落库后的行, 是否新增)`。
pub fn upsert(conn: &rusqlite::Connection, m: &Material) -> Result<(Material, bool), String> {
    let fp = m
        .fingerprint
        .as_deref()
        .ok_or_else(|| "素材指纹缺失，无法入库".to_string())?;
    if m.title.trim().is_empty() {
        return Err("素材标题不能为空".to_string());
    }

    // 区分「新增」与「更新」：**先看这条指纹在不在库里**。
    //
    // 为什么不用 `last_insert_rowid()`：它是**连接级**的，不是**表级**的。
    // 往 `ip_profile` 插一行（测试里的 `seed_ip` 就是这么干的）会把
    // `last_insert_rowid()` 推到 1；紧接着往 `material` 插第一行，
    // 它的 rowid **也是 1**（每张表各有自己的 rowid 空间）——
    // 于是前后相等，**首次入库被误判成「更新」**。
    //
    // 为什么不用 `changes()`：`INSERT ... ON CONFLICT DO UPDATE`
    // 在新增与更新两条路径上都返回 1，也分不出来。
    //
    // 这次预读只用来算**报表用的标志位**；真正的写库仍是一次原子的
    // `ON CONFLICT` upsert，所以即便两个采集任务并发，也插不出重复行。
    let existed = match conn.query_row(
        "SELECT 1 FROM material WHERE ip_id = ?1 AND fingerprint = ?2",
        params![m.ip_id, fp],
        |_| Ok(()),
    ) {
        Ok(()) => true,
        Err(rusqlite::Error::QueryReturnedNoRows) => false,
        Err(e) => return Err(format!("查询素材是否已存在失败: {}", brief_db_error(&e))),
    };
    conn.execute(
        "INSERT INTO material (ip_id, source, source_id, url, title, summary, content,
                               category, hot_score, published_at, fingerprint)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(ip_id, fingerprint) DO UPDATE SET
           summary      = COALESCE(excluded.summary, summary),
           content      = COALESCE(excluded.content, content),
           category     = excluded.category,
           hot_score    = COALESCE(excluded.hot_score, hot_score),
           published_at = COALESCE(excluded.published_at, published_at)",
        params![
            m.ip_id,
            m.source,
            m.source_id,
            m.url,
            m.title.trim(),
            m.summary,
            m.content,
            m.category,
            m.hot_score,
            m.published_at,
            fp,
        ],
    )
    .map_err(|e| format!("写入素材失败: {}", brief_db_error(&e)))?;

    let stored = get_by_fingerprint(conn, m.ip_id, fp)?;
    Ok((stored, !existed))
}

/// 按 (ip_id, fingerprint) 读一条素材（复用传入的连接）。
fn get_by_fingerprint(
    conn: &rusqlite::Connection,
    ip_id: i64,
    fp: &str,
) -> Result<Material, String> {
    let sql = format!("SELECT {COLUMNS} FROM material WHERE ip_id = ?1 AND fingerprint = ?2");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备素材查询失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![ip_id, fp], row_to_material)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "素材不存在".to_string(),
            other => format!("读取素材失败: {}", brief_db_error(&other)),
        })?;
    Ok(row)
}

/// 统计某人设下的素材条数。
pub fn count(conn: &rusqlite::Connection, ip_id: i64) -> Result<i64, String> {
    conn.query_row(
        "SELECT COUNT(*) FROM material WHERE ip_id = ?1",
        params![ip_id],
        |r| r.get(0),
    )
    .map_err(|e| format!("统计素材失败: {}", brief_db_error(&e)))
}

/// 统计某个采集源下的素材条数（删源前的守卫用）。
pub fn count_by_source(conn: &rusqlite::Connection, source_id: i64) -> Result<i64, String> {
    conn.query_row(
        "SELECT COUNT(*) FROM material WHERE source_id = ?1",
        params![source_id],
        |r| r.get(0),
    )
    .map_err(|e| format!("统计源下素材失败: {}", brief_db_error(&e)))
}

/// 手动录入一条素材。
///
/// **指纹的偏离（要记在文档里）**：
/// 规格公式是 `sha256(source_id || '\x1f' || (url ?? '') || '\x1f' || title)`。
/// 手动素材 `source_id` 恒为 NULL，于是同标题的两条手动素材会算出**同一个指纹**，
/// 后录的那条会把先录的静默覆盖掉——用户以为自己存了两条，其实只剩一条。
///
/// 所以：**有 url 的**手动素材照规格公式算（url 不同则指纹不同）；
/// **没有 url 的**手动素材改用 `sha256("manual\x1f{title}\x1f{content}")`。
///
/// 偏离只发生在指纹的**计算口径**：存进 `fingerprint` 列的值与规格公式不同
/// （`url` 列仍是 NULL，数据本身没被污染），但任何按规格公式重算指纹来去重的
/// 后续功能都对不上手动素材。
///
/// 另外：带 url 的手动素材指纹是 `sha256("\x1f{url}\x1f{title}")`，
/// 与将来 `source_id` 为 NULL 的 `api` 源素材**共用同一命名空间**——
/// 两者撞上时，手动录入会把那条 api 素材的打分与正文覆盖掉。
/// S2 只产 RSS（`source_id` 恒为 `Some`），撞不上；引入 api 源时必须重新设计指纹口径。
///
/// 分类：用户指定就用用户指定的，没指定就按关键词自动分类。
pub fn add_manual(
    pool: &DbPool,
    ip_id: i64,
    title: &str,
    content: Option<&str>,
    url: Option<&str>,
    category: Option<&str>,
) -> Result<Material, String> {
    if title.trim().is_empty() {
        return Err("素材标题不能为空".to_string());
    }
    let title = title.trim().to_string();
    let content = content.map(str::trim).filter(|s| !s.is_empty());
    let url = url.map(str::trim).filter(|s| !s.is_empty());

    let fp = match url {
        Some(u) => fingerprint::compute(None, Some(u), &title),
        None => fingerprint::sha256_hex(&format!("manual\x1f{title}\x1f{}", content.unwrap_or(""))),
    };

    let category = category
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            classify::classify(
                classify::PlainText(&title),
                classify::PlainText(content.unwrap_or("")),
            )
            .to_string()
        });

    let m = Material {
        id: 0,
        ip_id,
        source: "manual".to_string(),
        source_id: None,
        url: url.map(str::to_string),
        title,
        summary: None,
        content: content.map(str::to_string),
        category: Some(category),
        // 手动录入**不打分**：hot_score 留 None（「未打分」），不是 0。
        hot_score: None,
        used_count: 0,
        fingerprint: Some(fp),
        published_at: None,
        created_at: None,
    };

    let conn = conn(pool)?;
    let (stored, _inserted) = upsert(&conn, &m)?;
    Ok(stored)
}

/// 读一条素材（按 id）。
///
/// **连接级的要紧设置是 `busy_timeout`**：连接被别的写占用时，
/// 它决定「等一等」还是「立刻报 `database is locked`」。
/// 连接池给每条连接都显式设了 5 秒超时。
///
/// **外键在这里无关**：`get` 是**纯 SELECT**，不插入也不更新任何行，
/// `material.ip_id → ip_profile(id)` 这条外键约束在这条路径上根本不会被触发——
/// 所以「这里没开外键」不是隐患，别照着 `upsert` 的要求去改这个签名。
pub fn get(conn: &rusqlite::Connection, id: i64) -> Result<Material, String> {
    let sql = format!("SELECT {COLUMNS} FROM material WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备素材查询失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_material)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "素材不存在，可能已被删除".to_string(),
            other => format!("读取素材失败: {}", brief_db_error(&other)),
        })?;
    Ok(row)
}

/// 把素材的「被用过次数」加一。
///
/// **选题消费时累加**：同一条素材被反复用来生成文章，
/// 用户要能从「用过几次」看出哪条是主力素材。
///
/// **`COALESCE(used_count, 0)`**：该列可空，NULL 直接加一会得到 NULL。
///
/// **外键在这里也无关**：这条 UPDATE 只改 `used_count` 一列，不碰 `ip_id`，
/// `material.ip_id → ip_profile(id)` 的外键约束不参与。
/// 连接级真正要紧的是 `busy_timeout`（连接被占用时等一等，
/// 而不是立刻报 `database is locked`）。
pub fn bump_used_count(conn: &rusqlite::Connection, id: i64) -> Result<(), String> {
    let n = conn
        .execute(
            "UPDATE material SET used_count = COALESCE(used_count, 0) + 1 WHERE id = ?1",
            params![id],
        )
        .map_err(|e| format!("更新素材使用次数失败: {}", brief_db_error(&e)))?;
    if n == 0 {
        return Err("素材不存在，可能已被删除".to_string());
    }
    Ok(())
}

/// 行 → 实体。
///
/// **按列名取值**而不是按下标：列序一变就全错位，而错位读出来的
/// 是另一个同类型字段的值，不报错、测试也可能照样绿。
///
/// **`used_count` 要显式兜 NULL**：该列可空（`used_count INTEGER DEFAULT 0`，
/// 没写 `NOT NULL`），而实体字段是**整数** `i64`。
/// 直读整数遇 NULL 会让**整行**映射失败——`get` 读不出这一条，
/// `list` 整张表都读不出来，**一行脏数据毁掉整个列表**。
/// 写侧用 `COALESCE` 兜，读侧用 `unwrap_or(0)` 兜，两侧口径一致。
fn row_to_material(row: &rusqlite::Row<'_>) -> rusqlite::Result<Material> {
    Ok(Material {
        id: row.get("id")?,
        ip_id: row.get("ip_id")?,
        source: row.get("source")?,
        source_id: row.get("source_id")?,
        url: row.get("url")?,
        title: row.get("title")?,
        summary: row.get("summary")?,
        content: row.get("content")?,
        category: row.get("category")?,
        hot_score: row.get("hot_score")?,
        used_count: row.get::<_, Option<i64>>("used_count")?.unwrap_or(0),
        fingerprint: row.get("fingerprint")?,
        published_at: row.get("published_at")?,
        created_at: row.get("created_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::test_support;

    /// 建一个空库 + 连接池。
    ///
    /// **必须先插一行 `source_config`**：`material.source_id` 有外键指向
    /// `source_config(id)`，而 `infra/db.rs` 给**每条连接**都开了
    /// `PRAGMA foreign_keys = ON`——引用一个不存在的 source_id 会直接报
    /// "FOREIGN KEY constraint failed"，所有写素材的测试都会挂。
    ///
    /// 这个库是刚建的，`source_config` 是空的，所以插入的这行 id 必然是 1，
    /// 与 `rss_material` 里用的 `source_id: Some(1)` 对得上。
    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        let c = conn(&pool).expect("取连接");
        test_support::insert_source_config(&c, "rss", "测试源", "https://a.com/feed", true)
            .expect("插入采集源");
        assert_eq!(c.last_insert_rowid(), 1, "source_config 的首行 id 应为 1");
        (dir, pool)
    }

    fn rss_material(ip_id: i64, title: &str, score: f64) -> Material {
        Material {
            id: 0,
            ip_id,
            source: "rss".into(),
            source_id: Some(1),
            url: Some("https://a.com/p".into()),
            title: title.into(),
            summary: Some("摘要".into()),
            content: None,
            category: Some("干货素材".into()),
            hot_score: Some(score),
            used_count: 0,
            fingerprint: Some(fingerprint::compute(Some(1), Some("https://a.com/p"), title)),
            published_at: Some("2026-12-01 10:00:00".into()),
            created_at: None,
        }
    }

    /// 同一 (ip_id, fingerprint) 重复写入 → 只更新，不新增行。
    ///
    /// 这是 S2 的核心验收点之一。
    #[test]
    fn upsert_same_fingerprint_updates_instead_of_inserting() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");

        let m = rss_material(ip_id, "标题", 1.5);
        let (first, inserted) = upsert(&conn, &m).expect("首次写入");
        assert!(inserted, "首次应新增");

        let mut m2 = m.clone();
        m2.summary = Some("更新后的摘要".into());
        m2.hot_score = Some(2.5);
        let (second, inserted2) = upsert(&conn, &m2).expect("二次写入");
        assert!(!inserted2, "同指纹二次写入应是更新");
        assert_eq!(first.id, second.id, "应是同一行");
        assert_eq!(second.summary.as_deref(), Some("更新后的摘要"));
        assert_eq!(second.hot_score, Some(2.5));
        assert_eq!(count(&conn, ip_id).unwrap(), 1, "行数不应增加");
    }

    /// 「新增 / 更新」的标志位不能被**别的表**的 rowid 干扰。
    ///
    /// `last_insert_rowid()` 是**连接级**的：`seed_ip` 刚往 `ip_profile`
    /// 插了一行（rowid = 1），紧接着往 `material` 插第一行，
    /// 它的 rowid **也是 1**（每张表各有自己的 rowid 空间）。
    /// 拿 `last_insert_rowid()` 前后比较，这次**新增**会被误判成「更新」。
    ///
    /// 这条测试把那个坑钉死：先给别的表插一行，再写素材，
    /// 标志位必须仍然是「新增」。
    #[test]
    fn insert_flag_survives_an_insert_into_another_table() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        // 这一句已经把 last_insert_rowid 推到 1（ip_profile 的 rowid）。
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let (_stored, inserted) = upsert(&conn, &rss_material(ip_id, "标题", 1.0)).expect("首次写入");
        assert!(
            inserted,
            "首次写入应判定为新增（不能被 ip_profile 的 rowid 干扰）"
        );
    }

    /// 采集器更新素材时**不能**动 `used_count`——那是 S3 的消费计数。
    #[test]
    fn upsert_does_not_touch_used_count() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let m = rss_material(ip_id, "标题", 1.0);
        upsert(&conn, &m).expect("写入");
        test_support::set_material_used_count_by_ip(&conn, ip_id, 7).expect("改计数");
        upsert(&conn, &m).expect("再次写入");
        let n: i64 = test_support::material_used_count_by_ip(&conn, ip_id).unwrap();
        assert_eq!(n, 7, "采集器不得重置 used_count");
    }

    /// 不同人设的同 fingerprint 可以共存——不同人设可以复用同一个 RSS 源。
    #[test]
    fn same_fingerprint_across_ips_is_allowed() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip1 = test_support::insert_ip_profile(&conn).expect("插入人设");
        let ip2 = test_support::insert_ip_profile_with(&conn, "测试2", "技术", "人设2")
            .expect("插入人设2");

        upsert(&conn, &rss_material(ip1, "标题", 1.0)).expect("写入人设1");
        upsert(&conn, &rss_material(ip2, "标题", 1.0)).expect("写入人设2");
        assert_eq!(count(&conn, ip1).unwrap(), 1);
        assert_eq!(count(&conn, ip2).unwrap(), 1);
    }

    /// 列表按热度降序，未打分的排最后。
    #[test]
    fn list_orders_by_hot_score_desc_with_nulls_last() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");

        let mut low = rss_material(ip_id, "低分", 0.5);
        low.fingerprint = Some("fp-low".into());
        let mut high = rss_material(ip_id, "高分", 9.0);
        high.fingerprint = Some("fp-high".into());
        let mut none = rss_material(ip_id, "未打分", 0.0);
        none.fingerprint = Some("fp-none".into());
        none.hot_score = None;

        upsert(&conn, &low).expect("写入低分");
        upsert(&conn, &high).expect("写入高分");
        upsert(&conn, &none).expect("写入未打分");

        let rows = list(&pool, ip_id, None, None).expect("列出");
        let titles: Vec<&str> = rows.iter().map(|m| m.title.as_str()).collect();
        assert_eq!(titles, vec!["高分", "低分", "未打分"]);

        // 光看顺序不够：「未打分」若被写成 0.0，顺序仍然是「高分、低分、未打分」，
        // 断言照样绿。所以还要查库确认这一行的值**真的是 NULL**。
        let stored: Option<f64> =
            test_support::material_hot_score_by_title(&conn, "未打分").expect("读未打分的分数");
        assert!(
            stored.is_none(),
            "未打分的素材在库里必须存成 NULL，实际: {stored:?}"
        );
    }

    /// 未打分的素材在**库里**必须存成 NULL，不是 0.0。
    ///
    /// `material.hot_score` 的默认值是 `0`——省略这一列的 INSERT 会存成 0.0，
    /// 读回来变成「打了 0 分」。「未打分」与「0 分」在业务上完全不同，
    /// 所以 `upsert` 必须**显式列出**该列。
    #[test]
    fn upsert_keeps_unscored_hot_score_as_null() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let mut m = rss_material(ip_id, "标题", 1.0);
        m.fingerprint = Some("fp-null".into());
        m.hot_score = None;

        let (stored, _) = upsert(&conn, &m).expect("写入");
        assert_eq!(stored.hot_score, None, "读回来应是「未打分」");

        let raw: Option<f64> =
            test_support::material_hot_score_by_fingerprint(&conn, "fp-null").expect("读库里的值");
        assert!(raw.is_none(), "库里必须存成 NULL，实际: {raw:?}");
    }

    #[test]
    fn list_filters_by_category() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let mut a = rss_material(ip_id, "甲", 1.0);
        a.fingerprint = Some("fp-a".into());
        a.category = Some("热点选题".into());
        let mut b = rss_material(ip_id, "乙", 1.0);
        b.fingerprint = Some("fp-b".into());
        b.category = Some("避雷内容".into());
        upsert(&conn, &a).expect("写入甲");
        upsert(&conn, &b).expect("写入乙");

        let rows = list(&pool, ip_id, Some("避雷内容"), None).expect("列出");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "乙");
    }

    /// limit 超出上限要被夹住——前端传多大都不能把整库拉出来。
    #[test]
    fn list_clamps_limit() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let mut m = rss_material(ip_id, "标题", 1.0);
        m.fingerprint = Some("fp-1".into());
        upsert(&conn, &m).expect("写入");
        assert_eq!(list(&pool, ip_id, None, Some(0)).unwrap().len(), 1, "limit=0 应夹到 1");
        assert_eq!(
            list(&pool, ip_id, None, Some(999_999)).unwrap().len(),
            1,
            "超大 limit 不应报错"
        );
    }

    /// `effective_limit` 这张表必须钉死——
    /// 夹取逻辑一旦被改写，SQL 层只看得见「返回了几行」，很难发现。
    #[test]
    fn effective_limit_clamps_into_range() {
        assert_eq!(effective_limit(None), DEFAULT_LIMIT);
        assert_eq!(effective_limit(Some(0)), 1, "limit=0 必须夹到 1");
        assert_eq!(effective_limit(Some(-5)), 1, "负数必须夹到 1");
        assert_eq!(effective_limit(Some(1000)), 1000);
        assert_eq!(effective_limit(Some(1001)), MAX_LIMIT, "超上限必须夹到 1000");
        assert_eq!(effective_limit(Some(999_999)), MAX_LIMIT);
    }

    /// DB 层确实应用了夹取：`limit=0` 必须只回 **1 行**，不是 0 行、也不是全部行。
    ///
    /// 造 2 行数据是必要的：库里只有 1 行时，「夹到 1」和「夹到 2」返回的行数一样，
    /// 区分不出来。
    #[test]
    fn list_limit_zero_returns_exactly_one_of_two_rows() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let mut a = rss_material(ip_id, "甲", 1.0);
        a.fingerprint = Some("fp-lim-a".into());
        let mut b = rss_material(ip_id, "乙", 2.0);
        b.fingerprint = Some("fp-lim-b".into());
        upsert(&conn, &a).expect("写入甲");
        upsert(&conn, &b).expect("写入乙");
        assert_eq!(count(&conn, ip_id).unwrap(), 2, "库里应有 2 行");

        let rows = list(&pool, ip_id, None, Some(0)).expect("列出");
        assert_eq!(rows.len(), 1, "limit=0 必须被夹到 1，只回一行");
    }

    /// 素材没有指纹就必须拒绝入库，且**失败不落库**。
    ///
    /// 指纹是去重键：`material` 上有 `UNIQUE(ip_id, fingerprint)` 索引，
    /// 没有指纹的行一旦插进去，任何按指纹去重的后续逻辑都会漏掉它。
    #[test]
    fn upsert_rejects_a_material_without_fingerprint() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let mut m = rss_material(ip_id, "标题", 1.0);
        m.fingerprint = None;

        let err = upsert(&conn, &m).expect_err("没有指纹的素材应被拒绝");
        assert!(err.contains("指纹"), "错误信息应指出指纹缺失，实际: {err}");
        assert_eq!(count(&conn, ip_id).unwrap(), 0, "被拒绝的素材不应留在库里");
    }

    /// 列表必须按人设隔离：不同人设的素材不能混在一起返回。
    ///
    /// 两个 `ip_profile` 行都要**真实插入**——`material.ip_id` 有外键指向
    /// `ip_profile(id)`，不插父行素材根本写不进去。
    #[test]
    fn list_only_returns_materials_of_the_given_ip() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip1 = test_support::insert_ip_profile(&conn).expect("插入人设");
        let ip2 = test_support::insert_ip_profile_with(&conn, "测试2", "技术", "人设2")
            .expect("插入人设2");

        let mut a = rss_material(ip1, "人设一的素材", 1.0);
        a.fingerprint = Some("fp-of-ip1".into());
        let mut b = rss_material(ip2, "人设二的素材", 2.0);
        b.fingerprint = Some("fp-of-ip2".into());
        upsert(&conn, &a).expect("写入人设一");
        upsert(&conn, &b).expect("写入人设二");

        let rows = list(&pool, ip1, None, None).expect("列出");
        assert_eq!(rows.len(), 1, "只应返回指定人设的素材");
        assert_eq!(rows[0].title, "人设一的素材");
        assert_eq!(rows[0].ip_id, ip1);
    }

    /// 同指纹二次写入**不能**改掉 `title` / `url` / `source`。
    ///
    /// 这三列不在 `DO UPDATE` 的 SET 子句里，是有意为之：它们是素材的**身份标识**，
    /// 同一个指纹只应代表同一条素材。采集器每轮带来的标题/url 与首轮一致，
    /// 改它们只会把「同一素材的两次观测」变成「两个不同的东西共用一个指纹」。
    #[test]
    fn upsert_does_not_overwrite_title_url_or_source() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let m = rss_material(ip_id, "第一次的标题", 1.0);
        let (first, _) = upsert(&conn, &m).expect("首次写入");

        let mut m2 = m.clone();
        m2.title = "第二次的标题".into();
        m2.url = Some("https://b.com/other".into());
        m2.source = "manual".into();
        let (second, _) = upsert(&conn, &m2).expect("二次写入");

        assert_eq!(first.id, second.id, "同指纹应是同一行");
        assert_eq!(second.title, "第一次的标题", "title 不该被覆盖");
        assert_eq!(second.url.as_deref(), Some("https://a.com/p"), "url 不该被覆盖");
        assert_eq!(second.source, "rss", "source 不该被覆盖");
    }

    /// 重复录入同一个手动素材、这次没填正文时，**第一次的正文必须还在**。
    ///
    /// 指纹是 `sha256("\x1f{url}\x1f{title}")`——同 url 同标题必然同指纹，
    /// 于是第二次走 `DO UPDATE` 分支。若 SET 子句直接写 `excluded.content`，
    /// 用户没填的正文（NULL）会把已存的正文**静默清空**：用户存了两条内容不同的素材，
    /// 库里只剩一条空壳。`COALESCE(excluded.content, content)` 修掉了这个。
    #[test]
    fn re_adding_the_same_manual_material_keeps_existing_content() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");

        let first = add_manual(
            &pool,
            ip_id,
            "同一个标题",
            Some("重要正文"),
            Some("https://a.com/p"),
            None,
        )
        .expect("首次录入");
        let second = add_manual(&pool, ip_id, "同一个标题", None, Some("https://a.com/p"), None)
            .expect("二次录入");

        assert_eq!(first.id, second.id, "同 url 同标题应是同一行");
        assert_eq!(
            second.content.as_deref(),
            Some("重要正文"),
            "第二次没填正文不应把已存的正文清空"
        );
        assert_eq!(count(&conn, ip_id).unwrap(), 1, "行数不应增加");
    }

    /// **空标题必须被拒绝**——且错误文案是中文。
    ///
    /// 这是**防御性代码**：生产路径上 `parse_feed` 会把没标题的条目兜底成
    /// `"(无标题)"`，`add_manual` 另有自己的守卫，所以这条平时**走不到**。
    /// 但它是**最后一道闸**——哪天兜底逻辑被改坏，库里就会多出一堆
    /// 标题为空白的素材，而列表、导出、选题全都拿它们没办法。
    ///
    /// **守的是 `upsert` 里的 `if m.title.trim().is_empty()`**：
    /// 把它删掉，本用例立刻变红（素材会被写进库里）。
    #[test]
    fn upsert_rejects_an_empty_title() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let mut m = rss_material(ip_id, "标题", 1.0);
        m.title = "   ".into();
        m.fingerprint = Some("fp-empty-title".into());

        let err = upsert(&conn, &m).expect_err("空标题应被拒绝");
        assert!(err.contains("标题"), "应说明标题有问题，实际: {err}");
        assert!(
            !err.contains("constraint") && !err.contains("NOT NULL"),
            "不该漏出 SQLite 的英文原文，实际: {err}"
        );
        assert_eq!(count(&conn, ip_id).unwrap(), 0, "被拒绝的素材不应留在库里");
    }

    /// 手动录入：标题空要报错，且失败不落库。
    #[test]
    fn add_manual_rejects_empty_title() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let err = add_manual(&pool, ip_id, "   ", Some("内容"), None, None).unwrap_err();
        assert!(err.contains("标题"), "实际: {err}");
        assert_eq!(count(&conn, ip_id).unwrap(), 0);
    }

    /// 手动素材**不打分**——hot_score 读回来是 None（未打分），不是 0。
    #[test]
    fn add_manual_leaves_hot_score_unscored() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let m = add_manual(&pool, ip_id, "标题", Some("内容"), None, None).expect("录入");
        assert_eq!(m.hot_score, None, "手动录入不应打分");
        assert_eq!(m.source, "manual");
        assert_eq!(m.source_id, None);
    }

    /// 同标题、不同内容的两条手动素材必须**都留下**。
    ///
    /// 这条守的是「无 url 的手动素材改用 content 参与指纹」那个偏离。
    /// 若照搬规格公式（source_id=NULL、url=NULL），两条会撞成同一个指纹，
    /// 后一条把前一条覆盖掉——用户存了两条只剩一条。
    #[test]
    fn manual_materials_without_url_do_not_overwrite_each_other() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        add_manual(&pool, ip_id, "同一个标题", Some("内容一"), None, None).expect("录入一");
        add_manual(&pool, ip_id, "同一个标题", Some("内容二"), None, None).expect("录入二");
        assert_eq!(
            count(&conn, ip_id).unwrap(),
            2,
            "同标题不同内容的手动素材不应互相覆盖"
        );
    }

    /// 手动素材自动分类。
    #[test]
    fn add_manual_classifies_when_no_category_given() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let m = add_manual(&pool, ip_id, "千万别买这款", None, None, None).expect("录入");
        assert_eq!(m.category.as_deref(), Some("避雷内容"));
    }

    /// 用户指定的分类优先于自动分类。
    #[test]
    fn add_manual_respects_explicit_category() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let m = add_manual(&pool, ip_id, "千万别买这款", None, None, Some("干货素材")).expect("录入");
        assert_eq!(m.category.as_deref(), Some("干货素材"));
    }

    /// 插入不列 created_at——时间戳由数据库默认值填。
    #[test]
    fn created_at_is_filled_by_database() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let (m, _) = upsert(&conn, &rss_material(ip_id, "标题", 1.0)).expect("写入");
        let s = m.created_at.expect("created_at 应有值");
        assert_eq!(s.len(), 19, "格式应为 YYYY-MM-DD HH:MM:SS，实际: {s}");
    }

    /// 并发写不能把连接池耗尽。
    ///
    /// **主线程必须先把连接还回池**再起线程：连接池的 `max_size` 是 8，
    /// 主线程占着 1 条、8 个子线程各要 1 条 → 9 条 > 8，
    /// 第 8 个子线程会干等 `connection_timeout`（5 秒）然后**超时失败**——
    /// 测试挂在 `expect("取连接")` 上，报错信息是「timed out waiting for connection」，
    /// 跟「并发写」本身没关系，极难定位。
    #[test]
    fn concurrent_upserts_do_not_exhaust_the_pool() {
        let (_dir, pool) = temp_pool();
        let pool = std::sync::Arc::new(pool);
        // 局部变量**不能叫 `conn`**：它会遮蔽 `infra::db::conn` 这个函数，
        // 后面线程里的 `conn(&pool)` 就会变成「拿连接变量当函数调用」，
        // 编译不过。改叫 `c`。
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插入人设");
        // 把连接还回池，腾出全部 8 条槽位给子线程。
        drop(c);
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let pool = pool.clone();
                std::thread::spawn(move || {
                    let c = conn(&pool).expect("取连接");
                    let mut m = rss_material(ip_id, &format!("标题{i}"), 1.0);
                    m.fingerprint = Some(format!("fp-{i}"));
                    upsert(&c, &m).expect("并发写入不应失败")
                })
            })
            .collect();
        for h in handles {
            h.join().expect("线程不应 panic");
        }
        // 重新取一条连接来统计。
        let c = conn(&pool).expect("取连接");
        assert_eq!(count(&c, ip_id).unwrap(), 8);
    }

    /// 并发写**同一条**素材：两方都必须成功，库里**只能有 1 行**。
    ///
    /// 这条守的是「写库必须用 `INSERT ... ON CONFLICT`」这条硬约束：
    /// 「先 SELECT 查重再 INSERT」在并发下会有一方撞 UNIQUE 约束而报错
    /// （TOCTOU 竞态），两方的 SELECT 都没查到、各自 INSERT。
    /// 改写成「先查后插」的实现，这两条断言会立刻红。
    ///
    /// **为什么必须稳定**：两个线程各取**各自**的连接（不是共用一条），
    /// 用 `Barrier` 对齐后再同时写。SQLite 的写事务是串行的，
    /// 后到的一方会等前一方提交（`busy_timeout` 5 秒），
    /// 然后走 `DO UPDATE` 分支——所以两边都是 `Ok`。
    /// 本机连跑 20 次稳定通过。
    #[test]
    fn concurrent_upserts_of_the_same_material_keep_exactly_one_row() {
        let (_dir, pool) = temp_pool();
        let pool = std::sync::Arc::new(pool);
        // 先把主线程占着的连接还回池，腾出槽位给子线程。
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插入人设");
        drop(c);

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let pool = pool.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let c = conn(&pool).expect("取连接");
                    // 两边都拿到连接后再一起动手，最大化撞车的概率。
                    barrier.wait();
                    upsert(&c, &rss_material(ip_id, "同一条素材", 1.0)).expect("并发写入不应失败")
                })
            })
            .collect();
        for h in handles {
            h.join().expect("线程不应 panic");
        }

        let c = conn(&pool).expect("取连接");
        assert_eq!(
            count(&c, ip_id).unwrap(),
            1,
            "并发写同一条素材，库里只能有 1 行"
        );
    }

    /// 读回一条素材，`used_count` 从 0 起。
    #[test]
    fn a_material_can_be_read_back_by_id() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let m = add_manual(&pool, ip_id, "标题", Some("正文"), None, None).expect("录入");
        let got = get(&conn, m.id).expect("读取");
        assert_eq!(got.id, m.id);
        assert_eq!(got.title, "标题");
        assert_eq!(got.used_count, 0, "新素材的用过次数是 0");
    }

    /// **用过次数要真的加一**，且素材不存在时要报错。
    #[test]
    fn bumping_the_used_count_adds_one_and_fails_for_a_missing_row() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let m = add_manual(&pool, ip_id, "标题", Some("正文"), None, None).expect("录入");

        bump_used_count(&conn, m.id).expect("第一次加一");
        bump_used_count(&conn, m.id).expect("第二次加一");
        assert_eq!(get(&conn, m.id).expect("读取").used_count, 2);

        let err = bump_used_count(&conn, 9999).expect_err("不存在的素材应报错");
        assert!(err.contains("不存在"), "实际: {err}");

        // **计数列为空时也要能加一**：该列可空（schema 是
        // `used_count INTEGER DEFAULT 0`，没写 `NOT NULL`），库里可能有 NULL 的行。
        // `NULL + 1` 还是 NULL——计数会永远停在「空」，
        // 用户看到的「用过几次」永远是空的，而不是 1。
        //
        // 这里必须**先把那一行置空**才能暴露差别：默认插出来的行是 0，
        // 0 与 NULL 在 `+ 1` 之后都是 1，光用默认行测不出 `COALESCE` 在不在。
        let blank = add_manual(&pool, ip_id, "标题二", Some("正文"), None, None).expect("录入");
        test_support::set_material_used_count_null(&conn, blank.id).expect("把用过次数置空");
        bump_used_count(&conn, blank.id).expect("对空计数加一");
        assert_eq!(
            get(&conn, blank.id).expect("读取").used_count,
            1,
            "空计数应按 0 次起算，加一后是 1"
        );
    }

    /// **`used_count` 为 NULL 的行照样读得出来**。
    ///
    /// 该列可空（`used_count INTEGER DEFAULT 0`，没写 `NOT NULL`），
    /// 库里可能有 NULL 的行。读侧直读整数的话，一行 NULL 就让
    /// `get` 失败、`list` 整张表失败——一行脏数据毁掉整个列表。
    ///
    /// 写侧已经用 `COALESCE` 兜住了，读侧也得兜：两侧口径必须一致。
    #[test]
    fn a_material_with_a_null_used_count_can_still_be_read() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let (stored, _) = upsert(&conn, &rss_material(ip_id, "标题", 1.0)).expect("写入");

        // **先把那一行置空**：默认插出来的行是 0，
        // 0 与 NULL 在读侧的行为完全不同（一个读得出，一个整行报错）。
        test_support::set_material_used_count_null(&conn, stored.id).expect("把用过次数置空");

        // 前提：那一行还在，而且**那一列是 NULL**。
        //
        // **为什么断言的是「读不出来」而不是「读出 None」**：
        // `material_used_count` 把那一列读成**非空整数**——
        // 列里存着 NULL 时读**必然失败**（这正是「NULL 与 0 不是一回事」的证据：
        // 存着 0 时读得出 0，断言会红）。
        // 而 `count` 数得到这一行，所以「读不出来」只能是「那一列是 NULL」。
        assert_eq!(count(&conn, ip_id).expect("计数"), 1, "前提：那一行应该还在");
        let raw = test_support::material_used_count(&conn, stored.id);
        assert!(
            raw.is_err(),
            "库里必须存成 NULL（读成非空整数会失败），实际读出: {raw:?}"
        );

        // `get` 要读得出来，且 NULL 回落成 0。
        let got = get(&conn, stored.id).expect("读取");
        assert_eq!(got.id, stored.id);
        assert_eq!(got.used_count, 0, "NULL 应回落到 0 次");

        // `list` 也要读得出来——**整张表**不能被这一行脏数据毁掉。
        let rows = list(&pool, ip_id, None, None).expect("列出");
        assert_eq!(rows.len(), 1, "列表不该被这一行脏数据毁掉");
        assert_eq!(rows[0].used_count, 0, "列表里的 NULL 也应回落到 0 次");
    }
}
