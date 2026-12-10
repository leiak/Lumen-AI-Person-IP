use crate::infra::db::{conn, DbPool};
use crate::models::IpProfile;
use rusqlite::params;

const COLUMNS: &str = "id, name, domain, persona, tone, audience, fixed_views, \
                       catchphrases, ending_tpl, banned_topics, banned_words, \
                       created_at, updated_at";

/// 必填字段校验。错误文案直接可展示给用户。
pub fn validate(profile: &IpProfile) -> Result<(), String> {
    if profile.name.trim().is_empty() {
        return Err("人设名称不能为空".to_string());
    }
    if profile.domain.trim().is_empty() {
        return Err("领域不能为空".to_string());
    }
    if profile.persona.trim().is_empty() {
        return Err("人设描述不能为空".to_string());
    }
    Ok(())
}

/// 列出全部人设，按 id 升序。
pub fn list(pool: &DbPool) -> Result<Vec<IpProfile>, String> {
    let conn = conn(pool)?;
    let sql = format!("SELECT {COLUMNS} FROM ip_profile ORDER BY id");
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("准备人设列表查询失败: {e}"))?;
    let rows = stmt
        .query_map([], row_to_profile)
        .map_err(|e| format!("查询人设列表失败: {e}"))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取人设列表出错: {e}"))?);
    }
    Ok(out)
}

/// 读取单个人设。
pub fn get(pool: &DbPool, id: i64) -> Result<IpProfile, String> {
    let conn = conn(pool)?;
    let sql = format!("SELECT {COLUMNS} FROM ip_profile WHERE id = ?1");
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("准备人设查询失败: {e}"))?;
    let row = stmt
        .query_row(params![id], row_to_profile)
        .map_err(|e| format!("人设不存在或读取失败: {e}"))?;
    Ok(row)
}

/// 新建或更新人设，返回**落库后**的那份（含 id 与数据库填的时间戳）。
///
/// `id == 0` 表示新建；`id > 0` 表示更新。
/// **INSERT 不列 created_at / updated_at**（让 DB 填默认值）；
/// **UPDATE 显式写 updated_at**（否则改了内容看不到更新时间）。
pub fn save(pool: &DbPool, profile: &IpProfile) -> Result<IpProfile, String> {
    validate(profile)?;
    let conn = conn(pool)?;
    let id = if profile.id > 0 {
        let n = conn
            .execute(
                "UPDATE ip_profile SET name = ?1, domain = ?2, persona = ?3, tone = ?4,
                 audience = ?5, fixed_views = ?6, catchphrases = ?7, ending_tpl = ?8,
                 banned_topics = ?9, banned_words = ?10,
                 updated_at = datetime('now','localtime')
                 WHERE id = ?11",
                params![
                    profile.name.trim(),
                    profile.domain.trim(),
                    profile.persona.trim(),
                    profile.tone,
                    profile.audience,
                    profile.fixed_views,
                    profile.catchphrases,
                    profile.ending_tpl,
                    profile.banned_topics,
                    profile.banned_words,
                    profile.id,
                ],
            )
            .map_err(|e| format!("更新人设失败: {e}"))?;
        if n == 0 {
            return Err("人设不存在，可能已被删除".to_string());
        }
        profile.id
    } else {
        conn.execute(
            "INSERT INTO ip_profile (name, domain, persona, tone, audience, fixed_views,
             catchphrases, ending_tpl, banned_topics, banned_words)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                profile.name.trim(),
                profile.domain.trim(),
                profile.persona.trim(),
                profile.tone,
                profile.audience,
                profile.fixed_views,
                profile.catchphrases,
                profile.ending_tpl,
                profile.banned_topics,
                profile.banned_words,
            ],
        )
        .map_err(|e| format!("新建人设失败: {e}"))?;
        conn.last_insert_rowid()
    };
    get(pool, id)
}

/// 行 → 实体。
///
/// 可空列用 `Option<String>` 读：DB 里是 NULL 就是 `None`，
/// **不能读成空串**（空串与「没填」不可区分）。
fn row_to_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<IpProfile> {
    Ok(IpProfile {
        id: row.get(0)?,
        name: row.get(1)?,
        domain: row.get(2)?,
        persona: row.get(3)?,
        tone: row.get(4)?,
        audience: row.get(5)?,
        fixed_views: row.get(6)?,
        catchphrases: row.get(7)?,
        ending_tpl: row.get(8)?,
        banned_topics: row.get(9)?,
        banned_words: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> IpProfile {
        IpProfile {
            id: 0,
            name: "老王".into(),
            domain: "后端架构".into(),
            persona: "十年后端".into(),
            tone: None,
            audience: None,
            fixed_views: None,
            catchphrases: None,
            ending_tpl: None,
            banned_topics: None,
            banned_words: None,
            created_at: None,
            updated_at: None,
        }
    }

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 值形如 `2026-12-10 18:22:33`（DB 的 `datetime('now','localtime')`）。
    ///
    /// 断言「非空」**不够**：代码在 INSERT 里写 `created_at = ''` 会读回
    /// `Some("")`，`is_some()` 照样成立——于是「INSERT 不列时间列」这条约定
    /// 根本没被守住。直接比对形状，才能区分「DB 填的真时间」与「代码自己写的」。
    fn is_db_datetime(s: Option<&str>) -> bool {
        let Some(v) = s else { return false };
        let b = v.as_bytes();
        b.len() == 19
            && b[4] == b'-'
            && b[7] == b'-'
            && b[10] == b' '
            && b[13] == b':'
            && b[16] == b':'
    }

    /// 必填字段为空要拦住，且文案要说清是哪个字段。
    #[test]
    fn validate_rejects_missing_required_fields() {
        let mut p = profile();
        p.name = "  ".into();
        let err = validate(&p).unwrap_err();
        assert!(err.contains("名称"), "实际: {err}");

        let mut p = profile();
        p.domain = String::new();
        assert!(validate(&p).unwrap_err().contains("领域"));

        let mut p = profile();
        p.persona = String::new();
        assert!(validate(&p).unwrap_err().contains("人设描述"));

        assert!(validate(&profile()).is_ok());
    }

    /// 保存后能读回，且**时间戳由数据库填**（插入语句不列时间列）。
    #[test]
    fn save_then_get_round_trips_and_fills_timestamps() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &profile()).expect("保存人设");
        assert!(saved.id > 0, "新建应拿到自增 id");
        assert!(
            is_db_datetime(saved.created_at.as_deref()),
            "created_at 应由数据库默认值填充出真时间，实际: {:?}",
            saved.created_at
        );
        assert!(
            is_db_datetime(saved.updated_at.as_deref()),
            "updated_at 应由数据库默认值填充出真时间，实际: {:?}",
            saved.updated_at
        );

        let got = get(&pool, saved.id).expect("读取人设");
        assert_eq!(got.name, "老王");
        assert_eq!(got.domain, "后端架构");
        assert_eq!(got.persona, "十年后端");
        assert_eq!(got.tone, None, "未填的可空字段应读回 None，而不是空串");
    }

    /// 更新已有记录：字段改了要生效，updated_at 要刷新。
    #[test]
    fn update_changes_fields_and_refreshes_updated_at() {
        let (_dir, pool) = temp_pool();
        let mut saved = save(&pool, &profile()).expect("保存人设");
        // 让 updated_at 与 created_at 不同，才能看出它被刷新了
        let conn = conn(&pool).expect("取连接");
        conn.execute(
            "UPDATE ip_profile SET updated_at = '2000-01-01 00:00:00' WHERE id = ?1",
            params![saved.id],
        )
        .expect("改时间");

        saved.name = "老李".into();
        let updated = save(&pool, &saved).expect("更新人设");
        assert_eq!(updated.name, "老李");
        assert_ne!(
            updated.updated_at.as_deref(),
            Some("2000-01-01 00:00:00"),
            "updated_at 应被刷新"
        );
        assert_eq!(
            list(&pool).expect("列出人设").len(),
            1,
            "更新不应新增行"
        );
    }

    /// 更新不存在的 id 要报错，不能静默成功。
    #[test]
    fn update_of_missing_id_fails() {
        let (_dir, pool) = temp_pool();
        let mut p = profile();
        p.id = 999;
        let err = save(&pool, &p).unwrap_err();
        assert!(err.contains("不存在"), "实际: {err}");
    }

    /// 必填字段为空时不能落库。
    #[test]
    fn save_rejects_invalid_profile() {
        let (_dir, pool) = temp_pool();
        let mut p = profile();
        p.name = String::new();
        assert!(save(&pool, &p).is_err());
        assert!(list(&pool).expect("列出人设").is_empty(), "校验失败不应写库");
    }

    /// 列表按 id 升序。
    #[test]
    fn list_returns_profiles_ordered_by_id() {
        let (_dir, pool) = temp_pool();
        let mut a = profile();
        a.name = "甲".into();
        save(&pool, &a).expect("保存甲");
        let mut b = profile();
        b.name = "乙".into();
        save(&pool, &b).expect("保存乙");
        let names: Vec<String> = list(&pool).expect("列出").into_iter().map(|p| p.name).collect();
        assert_eq!(names, vec!["甲".to_string(), "乙".to_string()]);
    }
}
