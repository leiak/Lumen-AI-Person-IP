use crate::domain::score::{MAX_WEIGHT, MIN_WEIGHT};
use crate::infra::db::{brief_error, conn, DbConn, DbPool};
use crate::models::SourceConfig;
use rusqlite::params;

const COLUMNS: &str = "id, kind, name, url, category, weight, enabled, created_at";

/// S2 只开放 RSS 源。
///
/// `comment_page`（评论页源）在 S6 才开放——那时的采集器是另一套逻辑
/// （抓评论而不是抓条目），放在 S2 只会让用户建了一个采不出东西的源。
pub const KIND_RSS: &str = "rss";

/// 源名称长度上限。
const MAX_NAME_LEN: usize = 50;

/// 校验一个采集源。错误文案直接可展示给用户。
pub fn validate(src: &SourceConfig) -> Result<(), String> {
    let name = src.name.trim();
    if name.is_empty() {
        return Err("采集源名称不能为空".to_string());
    }
    if name.chars().count() > MAX_NAME_LEN {
        return Err(format!(
            "采集源名称太长了（{} 字），上限 {MAX_NAME_LEN} 字",
            name.chars().count()
        ));
    }
    if src.kind.trim() != KIND_RSS {
        return Err(format!(
            "当前只支持 RSS 源（kind = {KIND_RSS}），评论页源将在后续版本开放"
        ));
    }
    let url = src.url.trim();
    if url.is_empty() {
        return Err("采集源地址不能为空".to_string());
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("采集源地址必须以 http:// 或 https:// 开头".to_string());
    }
    // NaN 权重必须在这里挡掉：`clamp` 挡不住 NaN（NaN 与任何数的比较都是 false），
    // 而 NaN 写进 SQLite 的 REAL 列会变成 **NULL**——`weight` 是可空列，
    // 于是下一次 `row.get::<f64>("weight")` 读回 NULL 会直接报错，
    // 一条坏数据能把整个采集源列表拖垮。`score::hot_score` 也单独挡了 NaN，两处一致。
    if src.weight.is_nan() {
        return Err("采集源权重必须是数字".to_string());
    }
    Ok(())
}

/// 列出全部采集源，按 id 升序。
pub fn list(pool: &DbPool) -> Result<Vec<SourceConfig>, String> {
    let conn = conn(pool)?;
    let sql = format!("SELECT {COLUMNS} FROM source_config ORDER BY id");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备采集源查询失败: {}", brief_error(&e)))?;
    let rows = stmt
        .query_map([], row_to_source)
        .map_err(|e| format!("查询采集源失败: {}", brief_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取采集源出错: {}", brief_error(&e)))?);
    }
    Ok(out)
}

/// 列出**启用状态**的 RSS 源（采集器只跑这些）。
pub fn list_enabled_rss(conn: &DbConn) -> Result<Vec<SourceConfig>, String> {
    let sql = format!(
        "SELECT {COLUMNS} FROM source_config WHERE enabled = 1 AND kind = ?1 ORDER BY id"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备采集源查询失败: {}", brief_error(&e)))?;
    let rows = stmt
        .query_map(params![KIND_RSS], row_to_source)
        .map_err(|e| format!("查询采集源失败: {}", brief_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取采集源出错: {}", brief_error(&e)))?);
    }
    Ok(out)
}

/// 新建或更新采集源，返回**落库后**的那份。
///
/// `id == 0` 表示新建；`id > 0` 表示更新。
/// 权重被夹到 `[0.1, 3.0]`——用户可能填 0 或 100。
///
/// **注意**：`source_config` 表**没有** `updated_at` 列，
/// 所以 UPDATE 里不能写 `updated_at`（会报 "no such column"）。
pub fn save(pool: &DbPool, src: &SourceConfig) -> Result<SourceConfig, String> {
    validate(src)?;
    let conn = conn(pool)?;
    let weight = src.weight.clamp(MIN_WEIGHT, MAX_WEIGHT);
    let id = if src.id > 0 {
        let n = conn
            .execute(
                "UPDATE source_config SET kind = ?1, name = ?2, url = ?3, category = ?4,
                 weight = ?5, enabled = ?6 WHERE id = ?7",
                params![
                    src.kind.trim(),
                    src.name.trim(),
                    src.url.trim(),
                    src.category,
                    weight,
                    src.enabled,
                    src.id,
                ],
            )
            .map_err(|e| format!("更新采集源失败: {}", brief_error(&e)))?;
        if n == 0 {
            return Err("采集源不存在，可能已被删除".to_string());
        }
        src.id
    } else {
        conn.execute(
            "INSERT INTO source_config (kind, name, url, category, weight, enabled)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                src.kind.trim(),
                src.name.trim(),
                src.url.trim(),
                src.category,
                weight,
                src.enabled,
            ],
        )
        .map_err(|e| format!("新建采集源失败: {}", brief_error(&e)))?;
        conn.last_insert_rowid()
    };
    get_with(&conn, id)
}

/// 读取单个采集源（复用传入的连接）。
fn get_with(conn: &DbConn, id: i64) -> Result<SourceConfig, String> {
    let sql = format!("SELECT {COLUMNS} FROM source_config WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备采集源查询失败: {}", brief_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_source)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "采集源不存在".to_string(),
            other => format!("读取采集源失败: {}", brief_error(&other)),
        })?;
    Ok(row)
}

/// 删除采集源。
///
/// 源下还有素材时**拒绝删除**——`material.source_id` 外键指着它，
/// 硬删会撞外键约束，报出来的是一句看不懂的 SQL 错误。
/// 想停用一个源，应该把它 `enabled` 置 0。
pub fn delete(pool: &DbPool, id: i64) -> Result<(), String> {
    let conn = conn(pool)?;
    let n = crate::domain::material::count_by_source(&conn, id)?;
    if n > 0 {
        return Err(format!(
            "该采集源下还有 {n} 条素材，请把它停用（enabled = 0）而不是删除"
        ));
    }
    let affected = conn
        .execute("DELETE FROM source_config WHERE id = ?1", params![id])
        .map_err(|e| format!("删除采集源失败: {}", brief_error(&e)))?;
    if affected == 0 {
        return Err("采集源不存在，可能已被删除".to_string());
    }
    Ok(())
}

/// 行 → 实体（按列名取值）。
fn row_to_source(row: &rusqlite::Row<'_>) -> rusqlite::Result<SourceConfig> {
    Ok(SourceConfig {
        id: row.get("id")?,
        kind: row.get("kind")?,
        name: row.get("name")?,
        url: row.get("url")?,
        category: row.get("category")?,
        weight: row.get("weight")?,
        enabled: row.get("enabled")?,
        created_at: row.get("created_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    fn source() -> SourceConfig {
        SourceConfig {
            id: 0,
            kind: "rss".into(),
            name: "阮一峰周刊".into(),
            url: "https://www.ruanyifeng.com/blog/atom.xml".into(),
            category: None,
            weight: 1.0,
            enabled: true,
            created_at: None,
        }
    }

    #[test]
    fn validate_rejects_bad_input() {
        let mut s = source();
        s.name = "  ".into();
        assert!(validate(&s).unwrap_err().contains("名称"));

        let mut s = source();
        s.url = "ftp://x.com/feed".into();
        assert!(validate(&s).unwrap_err().contains("http://"));

        let mut s = source();
        s.kind = "comment_page".into();
        assert!(validate(&s).unwrap_err().contains("RSS"));

        // NaN 权重必须被挡掉：`clamp` 挡不住，NaN 落库变 NULL，
        // 下次读 `weight` 就会整列表报错。
        let mut s = source();
        s.weight = f64::NAN;
        assert!(validate(&s).unwrap_err().contains("权重"));
    }

    #[test]
    fn save_then_list_round_trips() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存");
        assert!(saved.id > 0);
        assert_eq!(saved.name, "阮一峰周刊");
        assert!(saved.created_at.is_some(), "created_at 应由数据库填");
        assert_eq!(list(&pool).expect("列出").len(), 1);
    }

    /// 权重要被夹到 [0.1, 3.0]。
    #[test]
    fn weight_is_clamped_on_save() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.weight = 0.0;
        let saved = save(&pool, &s).expect("保存");
        assert!((saved.weight - 0.1).abs() < 1e-9, "实际: {}", saved.weight);

        let mut s = source();
        s.weight = 100.0;
        let saved = save(&pool, &s).expect("保存");
        assert!((saved.weight - 3.0).abs() < 1e-9, "实际: {}", saved.weight);
    }

    /// 停用的源不出现在「启用列表」里。
    #[test]
    fn disabled_sources_are_excluded_from_enabled_list() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let mut s = source();
        s.enabled = false;
        save(&pool, &s).expect("保存停用源");
        assert!(list_enabled_rss(&conn).expect("列出启用源").is_empty());
    }

    /// 源下有素材时不能删——外键会挡，给个能看懂的错误。
    #[test]
    fn delete_refuses_when_materials_exist() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let saved = save(&pool, &source()).expect("保存源");
        conn.execute(
            "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设')",
            [],
        )
        .expect("插入人设");
        conn.execute(
            "INSERT INTO material (ip_id, source, source_id, title, fingerprint)
             VALUES (1, 'rss', ?1, '标题', 'fp1')",
            params![saved.id],
        )
        .expect("插入素材");
        let err = delete(&pool, saved.id).unwrap_err();
        assert!(err.contains("素材"), "实际: {err}");
    }

    #[test]
    fn delete_removes_empty_source() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存源");
        delete(&pool, saved.id).expect("删除");
        assert!(list(&pool).expect("列出").is_empty());
    }

    #[test]
    fn delete_of_missing_source_fails() {
        let (_dir, pool) = temp_pool();
        assert!(delete(&pool, 999).is_err());
    }

    /// 更新不存在的 id 要报错，不能静默成功。
    #[test]
    fn update_of_missing_id_fails() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.id = 999;
        assert!(save(&pool, &s).unwrap_err().contains("不存在"));
    }
}
