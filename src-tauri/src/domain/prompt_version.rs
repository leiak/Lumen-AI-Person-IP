//! 提示词版本：一套**生效的写作指令**，可切换、可回滚。
//!
//! **版本里存两样东西**：
//! - `body`：自然语言指令（**S7 Task 5 接线**——到本任务为止它**还没有**接进任何提示词，
//!   `domain/prompt.rs` 的 `HISTORY_TEMPLATE` 仍然只有「上一周期反馈指令」那一行）；
//! - `spec`：结构化参数（字数区间、结构模板），**JSON 文本**。
//!
//! **`spec` 解析失败必须报错，不许静默退回默认值**——
//! `domain/prompt.rs` 的注释早就写明了这个担心：
//! 「用户改了提示词版本却看不到任何变化，且没有任何测试会红」。
//!
//! **同时只有一个生效版本**：激活时在一个事务里
//! 先把该人设的所有版本置 0、再把目标置 1——不靠应用层自觉。
//!
//! **但这不是数据库层给的保证**：`prompt_version` 表**没有**部分唯一索引
//! （`001_init.sql` 里只有普通索引 `idx_prompt_ip`），
//! 保证来自 **`activate()` 这条唯一的写路径** +
//! 那两条 UPDATE 在**同一个事务**里。
//!
//! **`body` 与 `spec` 都没有长度上限**（推迟项）：两者都会原样进提示词，
//! 超长会撑爆上下文——本切片不做长度校验。

use crate::infra::db::{brief_db_error, DbConn};
use crate::models::PromptVersion;
use rusqlite::params;

/// 版本表的列（**三处查询共用**）。
///
/// **为什么抽出来**：列顺序（或列集合）改一次要改三处，
/// 少改一处就是「某个查询少读一列」的静默 bug。
const COLUMNS: &str = "id, ip_id, version, body, spec, is_active, created_at";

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
///
/// **键名拼错也走这一条文案**（说不太准：「不是合法 JSON」这说法对拼错的键名不严格，
/// 但键名拼错时 JSON **是**合法的、只是键不对）。前端用 `JSON.stringify` 拼参数、
/// 用户不手写，这条路径用户基本看不到，不值得为它单开一句文案。
pub fn parse_spec(raw: Option<&str>) -> Result<PromptSpec, String> {
    let Some(text) = raw else {
        return Ok(PromptSpec::default());
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(PromptSpec::default());
    }
    // **把错误类型钉死成 `serde_json::Error`**：`from_str` 的错误类型本来就固定，
    // 但**不写这个标注**，把右值换成 `Ok(PromptSpec::default())`
    // （=「静默退回默认值」，本模块最该防的坏法）就**编不过**——`e` 的类型推不出来。
    // 写上它，那个变异就能写成一行，变异验证才做得动。
    let parsed: Result<PromptSpec, serde_json::Error> = serde_json::from_str::<PromptSpec>(trimmed);
    parsed.map_err(|e| {
        tracing::warn!(error = %e, "解析提示词版本参数失败");
        "提示词版本的参数格式不对: 请检查是不是合法的 JSON".to_string()
    })
}

/// 行 → 实体（按列名取值）。
fn row_to_version(row: &rusqlite::Row<'_>) -> rusqlite::Result<PromptVersion> {
    Ok(PromptVersion {
        id: row.get("id")?,
        ip_id: row.get("ip_id")?,
        version: row.get("version")?,
        body: row.get("body")?,
        spec: row.get("spec")?,
        is_active: row.get::<_, i64>("is_active")? != 0,
        created_at: row.get("created_at")?,
    })
}

/// 列出这个人设下的所有版本（**按 id 升序**——id 随创建递增，
/// 所以看起来就是 `v1`、`v2` 的顺序）。
pub fn list(conn: &DbConn, ip_id: i64) -> Result<Vec<PromptVersion>, String> {
    let sql = format!("SELECT {COLUMNS} FROM prompt_version WHERE ip_id = ?1 ORDER BY id ASC");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备查询提示词版本失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![ip_id], row_to_version)
        .map_err(|e| format!("查询提示词版本失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取提示词版本的一行失败: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 读一个版本。**不存在就报错**（不返回 `None`）。
///
/// **「查无此行」与「数据库出错」必须分开**：
/// 数据库正忙时若也报成「提示词版本不存在」，用户会以为自己的版本被删了。
pub fn get(conn: &DbConn, id: i64) -> Result<PromptVersion, String> {
    let sql = format!("SELECT {COLUMNS} FROM prompt_version WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备查询提示词版本失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_version)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "提示词版本不存在".to_string(),
            other => format!("读取提示词版本失败: {}", brief_db_error(&other)),
        })?;
    Ok(row)
}

/// 这个人设**当前生效**的版本。**没有就返回 `None`**（不是错误）。
pub fn active(conn: &DbConn, ip_id: i64) -> Result<Option<PromptVersion>, String> {
    let sql = format!(
        "SELECT {COLUMNS} FROM prompt_version WHERE ip_id = ?1 AND is_active = 1 ORDER BY id ASC LIMIT 1"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备查询生效版本失败: {}", brief_db_error(&e)))?;
    let mut rows = stmt
        .query_map(params![ip_id], row_to_version)
        .map_err(|e| format!("查询生效版本失败: {}", brief_db_error(&e)))?;
    match rows.next() {
        Some(row) => Ok(Some(row.map_err(|e| {
            format!("读取生效版本的一行失败: {}", brief_db_error(&e))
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
    // **空白 spec 归一成 NULL**：存空串会让「没给参数」与「给了空参数」分不清。
    let spec_text: Option<&str> = match spec {
        Some(s) if s.trim().is_empty() => None,
        other => other,
    };
    // **版本名按已有数量顺延**：`v1`、`v2`……
    //
    // **前提是「本切片不删版本」**：一旦支持删除，条数会回退，
    // 新版本的名字会与旧版本重名。
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM prompt_version WHERE ip_id = ?1",
            params![ip_id],
            |row| row.get(0),
        )
        .map_err(|e| format!("统计提示词版本数量失败: {}", brief_db_error(&e)))?;
    let version = format!("v{}", count + 1);
    // **不写 created_at**：交给 DB 的默认值填。
    conn.execute(
        "INSERT INTO prompt_version(ip_id, version, body, spec) VALUES (?1, ?2, ?3, ?4)",
        params![ip_id, version, body, spec_text],
    )
    .map_err(|e| format!("写入提示词版本失败: {}", brief_db_error(&e)))?;
    let id = conn.last_insert_rowid();
    get(conn, id)
}

/// 启用一个版本（**同一个人设下，原来生效的那个自动失效**）。
///
/// **回滚就是启用旧版本**——本模块**没有**单独的 `rollback` 函数：
/// 旧版本一直留着，启用它就是回去。
///
/// **参数坏了不许启用**——启用它等于让生成用一份「看不懂」的参数，
/// 而那会在**几分钟后**（生成时）才炸，用户根本想不出是自己启用了什么。
pub fn activate(conn: &DbConn, id: i64) -> Result<PromptVersion, String> {
    let v = get(conn, id)?;
    parse_spec(v.spec.as_deref())?;
    // **事务取舍**：用 `unchecked_transaction()`——它收 `&Connection`，
    // 不必把连接借成 `&mut`（这里拿到的是 `&DbConn`，借不出 `&mut`）。
    //
    // **为什么不需要 IMMEDIATE**：这两条 UPDATE 之间没有「先读后写」的升级路径——
    // 事务里第一条语句就是写，撞不到 `SQLITE_BUSY_SNAPSHOT`
    // （那是「读事务读到旧快照、升级写锁时别人已提交」才会撞的）。
    //
    // **`Drop` 会回滚**：第二条 UPDATE 失败时 `tx` 被 drop → 自动 ROLLBACK，
    // 不会出现「全都失效了、新的还没生效」的中间态。
    //
    // **这条原子性目前没有用例钉住**：要区分「有事务」与「无事务」，
    // 得让**第二条** UPDATE 单独失败——没有便宜的注入点
    // （别的连接持写锁时第一条也会先失败，两种写法表现一样）。
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("开启事务失败: {}", brief_db_error(&e)))?;
    tx.execute(
        "UPDATE prompt_version SET is_active = 0 WHERE ip_id = ?1",
        params![v.ip_id],
    )
    .map_err(|e| format!("把旧版本置为失效失败: {}", brief_db_error(&e)))?;
    tx.execute(
        "UPDATE prompt_version SET is_active = 1 WHERE id = ?1",
        params![v.id],
    )
    .map_err(|e| format!("启用提示词版本失败: {}", brief_db_error(&e)))?;
    tx.commit()
        .map_err(|e| format!("提交事务失败: {}", brief_db_error(&e)))?;
    get(conn, v.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::db::{conn, DbPool};

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造一个人设，返回它的 id。
    ///
    /// **为什么走 `domain::test_support` 而不是生产函数 `ip_profile::save`**：
    /// 生产路径将来一改（加校验、改字段），这个测试失败的原因就变成
    /// 「人设保存失败」而不是「版本行为不对」——排错方向被带偏。
    fn seed_ip(c: &DbConn) -> i64 {
        crate::domain::test_support::insert_ip_profile(c).expect("插入人设")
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
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let v = create(&c, ip_id, "开头直接给结论", None).expect("新建");
        assert!(!v.is_active);
        assert_eq!(v.version, "v1");
        assert!(v.created_at.is_some(), "创建时间应由数据库默认值填上");
        drop(dir);
    }

    #[test]
    fn a_version_with_neither_body_nor_spec_is_refused() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let err = create(&c, ip_id, "   ", None).expect_err("应该报错");
        assert!(err.contains("提示词版本不能是空的"));
        drop(dir);
    }

    #[test]
    fn activating_a_version_deactivates_the_other_one() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let v1 = create(&c, ip_id, "第一条", None).expect("新建");
        let v2 = create(&c, ip_id, "第二条", None).expect("新建");

        activate(&c, v1.id).expect("启用");
        assert!(active(&c, ip_id).expect("读生效版本").expect("有生效版本").id == v1.id);
        assert!(!get(&c, v2.id).expect("读版本").is_active);

        // **切回旧版本就是回滚**
        activate(&c, v2.id).expect("启用");
        assert!(active(&c, ip_id).expect("读生效版本").expect("有生效版本").id == v2.id);
        assert!(!get(&c, v1.id).expect("读版本").is_active);
        drop(dir);
    }

    #[test]
    fn activating_a_version_only_affects_its_own_profile() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip1 = seed_ip(&c);
        let ip2 = seed_ip(&c);
        let a = create(&c, ip1, "甲的", None).expect("新建");
        let b = create(&c, ip2, "乙的", None).expect("新建");
        activate(&c, a.id).expect("启用");
        // **甲已经生效了**——这时再启用乙，甲**不能**被带走。
        // **只断言「乙没生效」是抓不住 bug 的**（乙本来就没生效过）；
        // 必须先让甲生效，再启用乙，然后断言甲**仍然**生效。
        activate(&c, b.id).expect("启用");
        assert!(get(&c, a.id).expect("读版本").is_active, "启用乙不该动到甲");
        assert!(get(&c, b.id).expect("读版本").is_active);
        assert_eq!(
            active(&c, ip1).expect("读生效版本").expect("有生效版本").id,
            a.id
        );
        assert_eq!(
            active(&c, ip2).expect("读生效版本").expect("有生效版本").id,
            b.id
        );
        drop(dir);
    }

    #[test]
    fn a_version_with_a_broken_spec_cannot_be_activated() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let v = create(&c, ip_id, "指令", None).expect("新建");
        // **绕过 create 直接写坏参数**（模拟库里已有的坏行）。
        // **造数 SQL 归 `domain::test_support.rs`**——测试里不许直接写 SQL。
        crate::domain::test_support::set_prompt_version_spec(&c, v.id, "{坏掉的")
            .expect("写坏参数");
        let err = activate(&c, v.id).expect_err("应该报错");
        assert!(err.contains("提示词版本的参数格式不对"));
        drop(dir);
    }

    #[test]
    fn list_returns_the_versions_of_one_profile_in_creation_order() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip1 = seed_ip(&c);
        let ip2 = seed_ip(&c);
        create(&c, ip1, "第一条", None).expect("新建");
        create(&c, ip1, "第二条", None).expect("新建");
        create(&c, ip1, "第三条", None).expect("新建");
        create(&c, ip2, "别人设的", None).expect("新建");

        let mine = list(&c, ip1).expect("读版本列表");
        // **只含这个人设自己的版本**——别把别人设的也列进来。
        assert_eq!(mine.len(), 3, "列表里不该有别人设的版本");
        // **顺序是创建顺序**（列表按 id 升序，id 随创建递增）。
        let names: Vec<&str> = mine.iter().map(|v| v.version.as_str()).collect();
        assert_eq!(names, vec!["v1", "v2", "v3"]);
        // **版本名按已有数量顺延**——这一条也顺手钉死。
        let ids: Vec<i64> = mine.iter().map(|v| v.id).collect();
        assert!(ids[0] < ids[1] && ids[1] < ids[2], "版本应按 id 升序");
        drop(dir);
    }

    #[test]
    fn a_profile_with_no_active_version_has_none() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        create(&c, ip_id, "建了但不启用", None).expect("新建");
        // **「没有生效版本」是正常状态，不是错误**——
        // 文档明写 `active` 返回 `Ok(None)`。
        assert!(
            active(&c, ip_id).expect("读生效版本").is_none(),
            "没人启用过就该是 None"
        );
        drop(dir);
    }

    #[test]
    fn a_blank_spec_parses_into_an_empty_parameter_set() {
        // **空白串 = 没给参数**，不是错误——
        // 文档明写「空 / 没有这一列 → 空的 spec」。
        let spec = parse_spec(Some("   ")).expect("解析");
        assert!(spec.is_empty(), "空白 spec 不该解析出任何参数");
    }

    #[test]
    fn a_version_with_a_broken_spec_is_never_written() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let err = create(&c, ip_id, "指令", Some("{坏掉的")).expect_err("应该报错");
        assert!(err.contains("提示词版本的参数格式不对"));
        // **参数坏了就不许落库**——库里不能留下一条永远启用不了的版本。
        assert!(
            list(&c, ip_id).expect("读版本列表").is_empty(),
            "参数坏了不该写进库"
        );
        drop(dir);
    }

    #[test]
    fn a_version_with_only_parameters_and_no_body_is_allowed() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        // **空 body 允许**：那种版本只改参数、不改指令。
        let v = create(&c, ip_id, "  ", Some(r#"{"wordRange": "800 字"}"#)).expect("新建");
        assert_eq!(v.body, "");
        assert!(!v.is_active, "新建的版本默认不生效");
        drop(dir);
    }

    #[test]
    fn a_blank_spec_is_stored_as_null() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = seed_ip(&c);
        let v = create(&c, ip_id, "指令", Some("   ")).expect("新建");
        // **空白 spec 存成 NULL**（不是空串）：存空串会让「没给参数」
        // 与「给了空参数」分不清——前端拿到的分别是 `null` 与 `""`。
        assert_eq!(v.spec, None, "空白 spec 该存成 NULL");
        drop(dir);
    }

    #[test]
    fn a_missing_version_says_so_in_chinese() {
        let (dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let err = get(&c, 9999).expect_err("应该报错");
        // **「查无此行」要说「不存在」**：数据库正忙时若也说「不存在」，
        // 用户会以为自己的版本被删了——这两条文案必须分开。
        assert!(err.contains("提示词版本不存在"), "文案不对: {err}");
        drop(dir);
    }
}
