//! 提示词版本：一套**生效的写作指令**，可切换、可回滚。
//!
//! **版本里存两样东西**：
//! - `body`：自然语言指令（接进提示词的 `[历史]` 段）；
//! - `spec`：结构化参数（字数区间、结构模板），**JSON 文本**。
//!
//! **`spec` 解析失败必须报错，不许静默退回默认值**——
//! `domain/prompt.rs` 的注释早就写明了这个担心：
//! 「用户改了提示词版本却看不到任何变化，且没有任何测试会红」。
//!
//! **同时只有一个生效版本**：激活时在一个事务里
//! 先把该人设的所有版本置 0、再把目标置 1——不靠应用层自觉。

use crate::infra::db::DbConn;
use crate::models::PromptVersion;

/// 版本的**结构化参数**。
///
/// **键名用 camelCase**：前端用 `JSON.stringify` 拼出来，与实体模型的口径一致。
///
/// **`deny_unknown_fields`**：键名拼错（`wordrange`）必须报错——
/// 放过它的话，用户改了参数却什么都没发生，且没有任何测试会红。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptSpec {
    /// 字数区间（如「1200-2000 字」）。`None` = 用默认值。
    #[serde(default)]
    pub word_range: Option<String>,
    /// 结构模板（如「标题 + 3-5 个小节 + 结尾互动段」）。`None` = 用默认值。
    #[serde(default)]
    pub structure: Option<String>,
}

impl PromptSpec {
    /// 这个 spec **有没有**给出任何一项参数。
    ///
    /// **「没给」不等于「给错了」**：字段没写 = 用默认值（由 `domain::prompt` 决定）；
    /// 字段写错了 = 解析阶段就报错。两件事不许混。
    pub fn is_empty(&self) -> bool {
        self.word_range.is_none() && self.structure.is_none()
    }
}

/// 解析 `spec` 文本。
///
/// **空 / 没有这一列 → 空的 spec**（两个字段都 `None`，用默认值）。
///
/// **不是合法 JSON → 报错**（不许静默退回默认）。
/// **英文原文只进 `tracing`**，用户看到的是一句中文。
pub fn parse_spec(raw: Option<&str>) -> Result<PromptSpec, String> {
    let Some(text) = raw else {
        return Ok(PromptSpec::default());
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(PromptSpec::default());
    }
    serde_json::from_str::<PromptSpec>(trimmed).map_err(|e| {
        tracing::warn!(error = %e, "解析提示词版本参数失败");
        "提示词版本的参数格式不对: 请检查是不是合法的 JSON".to_string()
    })
}

/// 列出这个人设下的所有版本（**按 id 升序**——`v1` 在前）。
pub fn list(conn: &DbConn, ip_id: i64) -> Result<Vec<PromptVersion>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, ip_id, version, body, spec, is_active, created_at
             FROM prompt_version WHERE ip_id = ?1 ORDER BY id ASC",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备查询提示词版本失败");
            "读取提示词版本失败".to_string()
        })?;
    let rows = stmt
        .query_map([ip_id], |row| {
            Ok(PromptVersion {
                id: row.get(0)?,
                ip_id: row.get(1)?,
                version: row.get(2)?,
                body: row.get(3)?,
                spec: row.get(4)?,
                is_active: row.get::<_, i64>(5)? != 0,
                created_at: row.get(6)?,
            })
        })
        .map_err(|e| {
            tracing::error!(error = %e, "查询提示词版本失败");
            "读取提示词版本失败".to_string()
        })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| {
            tracing::error!(error = %e, "读取提示词版本的一行失败");
            "读取提示词版本失败".to_string()
        })?);
    }
    Ok(out)
}

/// 读一个版本。**不存在就报错**（不返回 `None`）。
pub fn get(conn: &DbConn, id: i64) -> Result<PromptVersion, String> {
    let v = conn
        .query_row(
            "SELECT id, ip_id, version, body, spec, is_active, created_at
             FROM prompt_version WHERE id = ?1",
            [id],
            |row| {
                Ok(PromptVersion {
                    id: row.get(0)?,
                    ip_id: row.get(1)?,
                    version: row.get(2)?,
                    body: row.get(3)?,
                    spec: row.get(4)?,
                    is_active: row.get::<_, i64>(5)? != 0,
                    created_at: row.get(6)?,
                })
            },
        )
        .map_err(|e| {
            tracing::error!(error = %e, "读取提示词版本失败");
            "提示词版本不存在".to_string()
        })?;
    Ok(v)
}

/// 这个人设**当前生效**的版本。**没有就返回 `None`**（不是错误）。
pub fn active(conn: &DbConn, ip_id: i64) -> Result<Option<PromptVersion>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, ip_id, version, body, spec, is_active, created_at
             FROM prompt_version WHERE ip_id = ?1 AND is_active = 1 ORDER BY id ASC LIMIT 1",
        )
        .map_err(|e| {
            tracing::error!(error = %e, "准备查询生效版本失败");
            "读取生效的提示词版本失败".to_string()
        })?;
    let mut rows = stmt
        .query_map([ip_id], |row| {
            Ok(PromptVersion {
                id: row.get(0)?,
                ip_id: row.get(1)?,
                version: row.get(2)?,
                body: row.get(3)?,
                spec: row.get(4)?,
                is_active: row.get::<_, i64>(5)? != 0,
                created_at: row.get(6)?,
            })
        })
        .map_err(|e| {
            tracing::error!(error = %e, "查询生效版本失败");
            "读取生效的提示词版本失败".to_string()
        })?;
    match rows.next() {
        Some(row) => Ok(Some(row.map_err(|e| {
            tracing::error!(error = %e, "读取生效版本的一行失败");
            "读取生效的提示词版本失败".to_string()
        })?)),
        None => Ok(None),
    }
}

/// 新建一个版本（**不激活**——激活是另一件事，由人决定）。
///
/// **`spec` 先解析再插**：参数坏了就**不落库**，
/// 否则库里会留下一条永远启用不了的版本。
pub fn create(
    conn: &DbConn,
    ip_id: i64,
    body: &str,
    spec: Option<&str>,
) -> Result<PromptVersion, String> {
    let parsed = parse_spec(spec)?;
    let body = body.trim().to_string();
    if body.is_empty() && parsed.is_empty() {
        return Err("提示词版本不能是空的: 请至少写一条指令或改一项参数".to_string());
    }
    // **版本名按已有数量顺延**：`v1`、`v2`……
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM prompt_version WHERE ip_id = ?1",
            [ip_id],
            |row| row.get(0),
        )
        .map_err(|e| {
            tracing::error!(error = %e, "统计提示词版本数量失败");
            "新建提示词版本失败".to_string()
        })?;
    let version = format!("v{}", count + 1);
    // **不写 created_at**：交给 DB 的默认值填。
    conn.execute(
        "INSERT INTO prompt_version(ip_id, version, body, spec) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![ip_id, version, body, spec],
    )
    .map_err(|e| {
        tracing::error!(error = %e, "写入提示词版本失败");
        "新建提示词版本失败".to_string()
    })?;
    let id = conn.last_insert_rowid();
    get(conn, id)
}

/// 启用一个版本（**同一个人设下，原来生效的那个自动失效**）。
///
/// **参数坏了不许启用**——启用它等于让生成用一份「看不懂」的参数，
/// 而那会在**几分钟后**（生成时）才炸，用户根本想不出是自己启用了什么。
pub fn activate(conn: &DbConn, id: i64) -> Result<PromptVersion, String> {
    let v = get(conn, id)?;
    parse_spec(v.spec.as_deref())?;
    let tx = conn.unchecked_transaction().map_err(|e| {
        tracing::error!(error = %e, "开启事务失败");
        "启用提示词版本失败".to_string()
    })?;
    tx.execute(
        "UPDATE prompt_version SET is_active = 0 WHERE ip_id = ?1",
        [v.ip_id],
    )
    .map_err(|e| {
        tracing::error!(error = %e, "把旧版本置为失效失败");
        "启用提示词版本失败".to_string()
    })?;
    tx.execute(
        "UPDATE prompt_version SET is_active = 1 WHERE id = ?1",
        [v.id],
    )
    .map_err(|e| {
        tracing::error!(error = %e, "启用提示词版本失败");
        "启用提示词版本失败".to_string()
    })?;
    tx.commit().map_err(|e| {
        tracing::error!(error = %e, "提交事务失败");
        "启用提示词版本失败".to_string()
    })?;
    get(conn, v.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::db::{conn, DbPool};
    use crate::models::IpProfile;

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    fn seed_ip(pool: &DbPool) -> IpProfile {
        crate::domain::ip_profile::save(pool, &IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            ..Default::default()
        })
        .expect("建人设")
    }

    #[test]
    fn an_absent_spec_parses_into_an_empty_parameter_set() {
        let spec = parse_spec(None).expect("解析");
        assert!(spec.is_empty(), "没有 spec 时不该有任何参数");
    }

    #[test]
    fn a_spec_with_parameters_parses_into_them() {
        let spec = parse_spec(Some(
            r#"{"wordRange": "800 字", "structure": "只有开头"}"#,
        ))
        .expect("解析");
        assert_eq!(spec.word_range.as_deref(), Some("800 字"));
        assert_eq!(spec.structure.as_deref(), Some("只有开头"));
        assert!(!spec.is_empty());
    }

    #[test]
    fn a_spec_that_is_not_valid_json_is_refused() {
        let err = parse_spec(Some("{这不是 JSON")).expect_err("应该报错");
        assert!(err.contains("提示词版本的参数格式不对"));
    }

    #[test]
    fn a_spec_with_a_misspelled_key_is_refused() {
        // **拼错的键名必须报错**：放过它的话，用户改了参数却什么都没发生。
        let err = parse_spec(Some(r#"{"wordrange": "800 字"}"#)).expect_err("应该报错");
        assert!(err.contains("提示词版本的参数格式不对"));
    }

    #[test]
    fn a_spec_with_one_field_leaves_the_other_empty() {
        let spec = parse_spec(Some(r#"{"wordRange": "800 字"}"#)).expect("解析");
        assert_eq!(spec.word_range.as_deref(), Some("800 字"));
        assert!(spec.structure.is_none(), "没写的字段是「没给」，不是「空串」");
        assert!(!spec.is_empty());
    }

    #[test]
    fn a_new_version_is_not_active_by_default() {
        let (dir, pool) = temp_pool();
        let ip = seed_ip(&pool);
        let c = conn(&pool).expect("取连接");
        let v = create(&c, ip.id, "开头直接给结论", None).expect("新建");
        assert!(!v.is_active);
        assert_eq!(v.version, "v1");
        assert!(v.created_at.is_some(), "创建时间应由数据库默认值填上");
        drop(dir);
    }

    #[test]
    fn a_version_with_neither_body_nor_spec_is_refused() {
        let (dir, pool) = temp_pool();
        let ip = seed_ip(&pool);
        let c = conn(&pool).expect("取连接");
        let err = create(&c, ip.id, "   ", None).expect_err("应该报错");
        assert!(err.contains("提示词版本不能是空的"));
        drop(dir);
    }

    #[test]
    fn activating_a_version_deactivates_the_other_one() {
        let (dir, pool) = temp_pool();
        let ip = seed_ip(&pool);
        let c = conn(&pool).expect("取连接");
        let v1 = create(&c, ip.id, "第一条", None).expect("新建");
        let v2 = create(&c, ip.id, "第二条", None).expect("新建");

        activate(&c, v1.id).expect("启用");
        assert!(active(&c, ip.id).expect("读生效版本").expect("有生效版本").id == v1.id);
        assert!(!get(&c, v2.id).expect("读版本").is_active);

        // **切回旧版本就是回滚**
        activate(&c, v2.id).expect("启用");
        assert!(active(&c, ip.id).expect("读生效版本").expect("有生效版本").id == v2.id);
        assert!(!get(&c, v1.id).expect("读版本").is_active);
        drop(dir);
    }

    #[test]
    fn activating_a_version_only_affects_its_own_profile() {
        let (dir, pool) = temp_pool();
        let ip1 = seed_ip(&pool);
        let ip2 = seed_ip(&pool);
        let c = conn(&pool).expect("取连接");
        let a = create(&c, ip1.id, "甲的", None).expect("新建");
        let b = create(&c, ip2.id, "乙的", None).expect("新建");
        activate(&c, a.id).expect("启用");
        // **甲已经生效了**——这时再启用乙，甲**不能**被带走。
        // **只断言「乙没生效」是抓不住 bug 的**（乙本来就没生效过）；
        // 必须先让甲生效，再启用乙，然后断言甲**仍然**生效。
        activate(&c, b.id).expect("启用");
        assert!(get(&c, a.id).expect("读版本").is_active, "启用乙不该动到甲");
        assert!(get(&c, b.id).expect("读版本").is_active);
        assert_eq!(
            active(&c, ip1.id).expect("读生效版本").expect("有生效版本").id,
            a.id
        );
        assert_eq!(
            active(&c, ip2.id).expect("读生效版本").expect("有生效版本").id,
            b.id
        );
        drop(dir);
    }

    #[test]
    fn a_version_with_a_broken_spec_cannot_be_activated() {
        let (dir, pool) = temp_pool();
        let ip = seed_ip(&pool);
        let c = conn(&pool).expect("取连接");
        let v = create(&c, ip.id, "指令", None).expect("新建");
        // **绕过 create 直接写坏参数**（模拟库里已有的坏行）。
        // **造数 SQL 归 `domain::test_support.rs`**——测试里不许直接写 SQL。
        crate::domain::test_support::set_prompt_version_spec(&c, v.id, "{坏掉的")
            .expect("写坏参数");
        let err = activate(&c, v.id).expect_err("应该报错");
        assert!(err.contains("提示词版本的参数格式不对"));
        drop(dir);
    }
}
