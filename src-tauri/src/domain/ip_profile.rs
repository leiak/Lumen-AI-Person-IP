use crate::infra::db::{brief_db_error, conn, DbConn, DbPool};
use crate::models::IpProfile;
use rusqlite::params;

const COLUMNS: &str = "id, name, domain, persona, tone, audience, fixed_views, \
                       catchphrases, ending_tpl, banned_topics, banned_words, \
                       ending_markers, banned_whole_word, \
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
    for (label, limit, value) in field_values(profile) {
        let n = value.trim().chars().count();
        if n > limit {
            return Err(format!("{label}太长了（{n} 字），上限 {limit} 字"));
        }
    }
    Ok(())
}

/// 把**有上限的** 10 个字段收成「标签 / 上限 / 值」的平铺列表，便于统一校验。
///
/// 这 10 项是**进提示词**的字段（必填三项 + 语气/读者/固定观点/口头禅/
/// 结尾模板/禁用话题/禁用词）。
///
/// **为什么要有上限**：这些字段会**原样**进系统段，S3 起整段提示词要发给 LLM。
/// 用户粘一段 5000 字的自传 → 上下文溢出 → 模型端报 "context length exceeded"，
/// 在应用层看只是「生成失败」，排查方向完全错位。宁可在这里拦下并说清楚。
///
/// 上限按 **Unicode 字符数**算（`chars().count()`），不是字节数——
/// 汉字占 3 字节，按字节算的话 500 字的人设描述就超限了。
///
/// **这份名单不是「人设一共有几个可填字段」**：像 `ending_markers`
/// （结尾标志词）也是用户可填的字符串，但它**不进提示词、只参与质检比对**，
/// 不占模型上下文，所以**不受这里的字段上限约束**——
/// 把提示词字段的上限套到它身上，会拦下一次与上下文无关的编辑。
fn field_values(p: &IpProfile) -> Vec<(&'static str, usize, &str)> {
    /// 可空字段取原值（`None` 视为空串）。
    ///
    /// 与下面的 `opt`（规范化成 `Option<String>`）刻意不同名，
    /// 免得两个同名不同义的函数在同一个文件里互相看错。
    fn value(v: &Option<String>) -> &str {
        v.as_deref().unwrap_or("")
    }
    vec![
        ("人设名称", 50, p.name.as_str()),
        ("领域", 50, p.domain.as_str()),
        ("人设描述", 500, p.persona.as_str()),
        ("语气", 100, value(&p.tone)),
        ("读者", 100, value(&p.audience)),
        ("固定观点", 300, value(&p.fixed_views)),
        ("口头禅", 100, value(&p.catchphrases)),
        ("结尾模板", 100, value(&p.ending_tpl)),
        ("禁用话题", 200, value(&p.banned_topics)),
        ("禁用词", 500, value(&p.banned_words)),
    ]
}

/// 可空字段的规范化：**去首尾空白，全空则存 NULL**。
///
/// 为什么要规范：表单里清空一个可选字段，前端发来的是 `null`；
/// 但「只打了几个空格」在前端看起来是「填了」，
/// 直接入库就是 `Some("   ")`——读回来既不是 `None`（看不出没填），
/// 又在提示词里渲染成一段空格。统一成 `None` 才有一致语义。
fn opt(v: Option<&str>) -> Option<String> {
    match v.map(str::trim) {
        Some(s) if !s.is_empty() => Some(s.to_string()),
        _ => None,
    }
}

/// 列出全部人设，按 id 升序。
pub fn list(pool: &DbPool) -> Result<Vec<IpProfile>, String> {
    let conn = conn(pool)?;
    let sql = format!("SELECT {COLUMNS} FROM ip_profile ORDER BY id");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备人设列表查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map([], row_to_profile)
        .map_err(|e| format!("查询人设列表失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取人设列表出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 读取单个人设（复用传入的连接）。
///
/// `save` 落完库要用**同一条连接**回读：若在这里再 `conn(pool)` 取一条，
/// 一次 save 就占住两条连接。池上限 8，8 个并发 save 会互相等连接、超时失败。
fn get_with(conn: &DbConn, id: i64) -> Result<IpProfile, String> {
    let sql = format!("SELECT {COLUMNS} FROM ip_profile WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备人设查询失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_profile)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "人设不存在".to_string(),
            other => format!("读取人设失败: {}", brief_db_error(&other)),
        })?;
    Ok(row)
}

/// 读取单个人设。
pub fn get(pool: &DbPool, id: i64) -> Result<IpProfile, String> {
    let conn = conn(pool)?;
    get_with(&conn, id)
}

/// 人设是否存在。
///
/// **与 `get` 分开**：`get` 把「查无此行」和「数据库出错」都变成 `Err`，
/// 调用方分不清「人设没了」与「数据库正忙」——后者报成「人设不存在」会把用户带偏。
/// 这里只回答「在不在」，出错仍然是中文的错误（`brief_db_error`）。
pub fn exists(pool: &DbPool, id: i64) -> Result<bool, String> {
    let conn = conn(pool)?;
    let sql = "SELECT 1 FROM ip_profile WHERE id = ?1 LIMIT 1";
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("准备人设存在性查询失败: {}", brief_db_error(&e)))?;
    let mut rows = stmt
        .query(params![id])
        .map_err(|e| format!("查询人设存在性失败: {}", brief_db_error(&e)))?;
    // `rusqlite 0.43` 的 `Rows::next` 返回 `Result<Option<&Row>>`——
    // 读行本身也可能出错，所以错误也要走 `brief_db_error`（不许漏英文原文）。
    let found = rows
        .next()
        .map_err(|e| format!("读取人设存在性结果失败: {}", brief_db_error(&e)))?
        .is_some();
    Ok(found)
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
                 banned_topics = ?9, banned_words = ?10, ending_markers = ?11,
                 banned_whole_word = ?12,
                 updated_at = datetime('now','localtime')
                 WHERE id = ?13",
                params![
                    profile.name.trim(),
                    profile.domain.trim(),
                    profile.persona.trim(),
                    opt(profile.tone.as_deref()),
                    opt(profile.audience.as_deref()),
                    opt(profile.fixed_views.as_deref()),
                    opt(profile.catchphrases.as_deref()),
                    opt(profile.ending_tpl.as_deref()),
                    opt(profile.banned_topics.as_deref()),
                    opt(profile.banned_words.as_deref()),
                    opt(profile.ending_markers.as_deref()),
                    profile.banned_whole_word,
                    profile.id,
                ],
            )
            .map_err(|e| format!("更新人设失败: {}", brief_db_error(&e)))?;
        if n == 0 {
            return Err("人设不存在，可能已被删除".to_string());
        }
        profile.id
    } else {
        conn.execute(
            "INSERT INTO ip_profile (name, domain, persona, tone, audience, fixed_views,
             catchphrases, ending_tpl, banned_topics, banned_words, ending_markers,
             banned_whole_word)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                profile.name.trim(),
                profile.domain.trim(),
                profile.persona.trim(),
                opt(profile.tone.as_deref()),
                opt(profile.audience.as_deref()),
                opt(profile.fixed_views.as_deref()),
                opt(profile.catchphrases.as_deref()),
                opt(profile.ending_tpl.as_deref()),
                opt(profile.banned_topics.as_deref()),
                opt(profile.banned_words.as_deref()),
                opt(profile.ending_markers.as_deref()),
                profile.banned_whole_word,
            ],
        )
        .map_err(|e| format!("新建人设失败: {}", brief_db_error(&e)))?;
        conn.last_insert_rowid()
    };
    // 回读复用**同一条连接**：再 `conn(pool)` 取第二条会占住两条连接，
    // 8 个并发 save 会互相等连接、5 秒后集体超时。
    get_with(&conn, id)
}

/// 行 → 实体。
///
/// 可空列用 `Option<String>` 读：DB 里是 NULL 就是 `None`，
/// **不能读成空串**（空串与「没填」不可区分）。
///
/// **按列名取值**而不是按下标：`COLUMNS` 一旦增删列，下标全错位，
/// 而下标错位读出来的是**另一个字段的类型相同的数据**（比如两个都是 TEXT），
/// 于是 `name` 混进 `persona`，不报错、测试也可能照样绿。列名对不上会直接报错。
fn row_to_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<IpProfile> {
    Ok(IpProfile {
        id: row.get("id")?,
        name: row.get("name")?,
        domain: row.get("domain")?,
        persona: row.get("persona")?,
        tone: row.get("tone")?,
        audience: row.get("audience")?,
        fixed_views: row.get("fixed_views")?,
        catchphrases: row.get("catchphrases")?,
        ending_tpl: row.get("ending_tpl")?,
        banned_topics: row.get("banned_topics")?,
        banned_words: row.get("banned_words")?,
        ending_markers: row.get("ending_markers")?,
        banned_whole_word: row.get::<_, i64>("banned_whole_word")? != 0,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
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
            ending_markers: None,
            banned_whole_word: false,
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

    /// 并发保存不能把连接池耗尽。
    ///
    /// 池上限 8。`save` 若在写完之后又 `conn(pool)` 取第二条连接回读，
    /// 8 个并发 save 就会各占一条再各要一条 → 互相等 → 5 秒后集体超时。
    /// 修法是回读复用同一条连接。
    #[test]
    fn concurrent_saves_do_not_exhaust_the_pool() {
        let (_dir, pool) = temp_pool();
        let pool = std::sync::Arc::new(pool);
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let pool = pool.clone();
                std::thread::spawn(move || {
                    let mut p = profile();
                    p.name = format!("人设{i}");
                    save(&pool, &p).expect("并发保存不应失败")
                })
            })
            .collect();
        for h in handles {
            h.join().expect("线程不应 panic");
        }
        assert_eq!(list(&pool).expect("列出人设").len(), 8, "8 个并发保存应全部落库");
    }

    /// 超过长度上限要拦下，且错误文案要说出是哪个字段、上限是多少。
    #[test]
    fn validate_rejects_overlong_fields() {
        let mut p = profile();
        p.persona = "长".repeat(501);
        let err = validate(&p).unwrap_err();
        assert!(err.contains("人设描述"), "实际: {err}");
        assert!(err.contains("500"), "错误文案要说出上限: {err}");
        // 正好 500 字应通过
        p.persona = "长".repeat(500);
        assert!(validate(&p).is_ok(), "刚好到上限应通过");
    }

    /// 可空字段要规范化：去首尾空白，全空存成 NULL。
    #[test]
    fn optional_fields_are_trimmed_and_blank_becomes_null() {
        let (_dir, pool) = temp_pool();
        let mut p = profile();
        p.tone = Some("  冷静  ".into());
        p.audience = Some("   ".into());
        let saved = save(&pool, &p).expect("保存人设");
        assert_eq!(saved.tone.as_deref(), Some("冷静"), "可空字段应去掉首尾空白");
        assert_eq!(saved.audience, None, "全是空白的可空字段应存成 NULL");
    }

    /// 两个质检可配项要能**存得住**（写入 → 回读都不丢）。
    ///
    /// 这两个字段是 S4 里「人设可配」的入口：结尾标志词与整词匹配开关。
    /// 它们一旦存不住，用户在界面上调了设置却被悄悄丢掉，
    /// 质检又按默认值判——「我明明改了」的投诉无从查起。
    #[test]
    fn the_two_qc_options_survive_a_round_trip() {
        let (_dir, pool) = temp_pool();
        let mut p = profile();
        p.ending_markers = Some("欢迎留言".into());
        p.banned_whole_word = true;
        let saved = save(&pool, &p).expect("保存");
        assert_eq!(saved.ending_markers.as_deref(), Some("欢迎留言"));
        assert!(saved.banned_whole_word, "整词匹配的开关要存得住");
        let read = get(&pool, saved.id).expect("回读");
        assert_eq!(read.ending_markers.as_deref(), Some("欢迎留言"));
        assert!(read.banned_whole_word, "回读时整词匹配的开关也要在");
    }

    /// **更新路径**也要把两个质检可配项写对。
    ///
    /// 上面那条往返测试建的是 `id == 0`，走的是 **INSERT** 分支；
    /// 而用户真实路径是「建了人设 → 回来打开开关 → 再保存」，走的是 **UPDATE**——
    /// 那是**另一条语句、另一套占位符**（`ending_markers = ?11`、
    /// `banned_whole_word = ?12`、`WHERE id = ?13`）。
    ///
    /// UPDATE 里少写一列、占位符编号写错（`?11` 写成 `?1`，复制粘贴手误），
    /// INSERT 那条测试**照样绿**——它根本不碰 UPDATE 语句。
    /// 而「用户在界面上调了设置却被悄悄丢掉」正是这两个字段最核心的承诺。
    #[test]
    fn updating_a_profile_rewrites_the_two_qc_options() {
        let (_dir, pool) = temp_pool();
        let mut p = profile();
        let saved = save(&pool, &p).expect("先建一条");
        assert!(saved.id > 0, "新建应拿到 id，否则这条测试走的还是 INSERT 分支");
        assert_eq!(saved.ending_markers, None);
        assert!(!saved.banned_whole_word);

        // 打开两个开关 → 走 UPDATE 分支
        p.id = saved.id;
        p.ending_markers = Some("欢迎留言".into());
        p.banned_whole_word = true;
        let updated = save(&pool, &p).expect("更新");
        assert_eq!(
            updated.ending_markers.as_deref(),
            Some("欢迎留言"),
            "UPDATE 要把结尾标志词写进去"
        );
        assert!(updated.banned_whole_word, "UPDATE 要把整词匹配的开关写进去");

        // 再改回默认值：标志词清空 → NULL，开关关掉 → false。
        // 这一步还顺带钉住「SET 列表里不能漏列」：漏了的话，
        // 上一步写进去的值会**留在库里**，这里就回不到默认值。
        p.ending_markers = None;
        p.banned_whole_word = false;
        let cleared = save(&pool, &p).expect("改回默认值");
        assert_eq!(cleared.ending_markers, None, "标志词应能清回 NULL");
        assert!(!cleared.banned_whole_word, "整词匹配的开关应能关回 false");
    }

    /// **数据库出错时不能把 SQLite 英文原文漏给用户**。
    ///
    /// 静态守卫（`infra/db.rs` 的 `domain_layer_does_not_use_raw_sqlite_error_text`）
    /// 只查 `brief_error(` 这个标识符，抓不到 `{e}` 这种裸插值——
    /// 所以这条必须用运行时测试钉住：把表删掉，让查询真的失败一次，
    /// 看返回给用户的到底是不是中文。
    #[test]
    fn db_errors_are_not_leaked_in_english() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        conn.execute("DROP TABLE ip_profile", [])
            .expect("删掉人设表");

        let err = list(&pool).expect_err("表没了，列出人设应该失败");
        assert!(
            err.contains("失败"),
            "错误文案要有中文说明，实际: {err}"
        );
        assert!(
            !err.contains("no such table") && !err.contains("unable to open"),
            "不该漏出 SQLite 英文原文，实际: {err}"
        );
    }
}
