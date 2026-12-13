use crate::domain::score::{MAX_WEIGHT, MIN_WEIGHT};
use crate::infra::db::{brief_db_error, conn, DbConn, DbPool};
use crate::models::{SourceConfig, SourceConfigInput};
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
    // **空地址与「非空但格式错」是两种错，提示要分开说**：
    // - 空 → 「采集源地址不能为空」：用户知道要填，但没填。
    // - 非空但格式错 → 「必须以 http:// 或 https:// 开头」：用户填了，
    //   但填的格式不对，照着这句就知道该改成什么样。
    //
    // 两条都在，顺序也**不能对调**：空地址若落进下面那条，
    // 用户看到的是「必须以 http:// 或 https:// 开头」——
    // 对一个**根本没填**的字段说「格式不对」，是在说一件不成立的事。
    // 顺序由 `empty_url_is_rejected_with_the_cannot_be_empty_message` 钉住。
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
        .map_err(|e| format!("准备采集源查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map([], row_to_source)
        .map_err(|e| format!("查询采集源失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取采集源出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 列出**启用状态**的 RSS 源。
///
/// **生产代码里没有调用方——这是留给 S3 的公开 API，别当成死代码删掉。**
///
/// S2 的采集器走的是**另一条路**：`list`（取**全部**源）+ **逐源复查
/// `enabled`**——用户在采集过程中把某个源停用，能**立刻生效**，
/// 不必等下一轮（见 `domain/collector.rs` 里逐源 `get` 的那一步）。
/// 这条函数是「一次性取出全部启用源」的简化版，S3 做调度时正好用得上。
pub fn list_enabled_rss(conn: &DbConn) -> Result<Vec<SourceConfig>, String> {
    let sql = format!(
        "SELECT {COLUMNS} FROM source_config WHERE enabled = 1 AND kind = ?1 ORDER BY id"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备采集源查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![KIND_RSS], row_to_source)
        .map_err(|e| format!("查询采集源失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取采集源出错: {}", brief_db_error(&e)))?);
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
///
/// **生产代码里没有调用方——这是留给 S3 的公开 API，别当成死代码删掉。**
/// S2 的 IPC 走的是 `save_input`（**部分更新**——没传的字段沿用旧值）；
/// 这条是**全量覆盖**版本，S3 做调度/批量导入时用得上。
pub fn save(pool: &DbPool, src: &SourceConfig) -> Result<SourceConfig, String> {
    validate(src)?;
    // 负 id 既不是「新建」（0）也不是「更新」（>0），落到 else 分支会静默新建一条。
    if src.id < 0 {
        return Err("采集源 id 非法".to_string());
    }
    write_source(pool, src)
}

/// 保存采集源：**缺哪个字段就不改哪个字段**。
///
/// 与 `save`（全量覆盖）的区别：
/// - `save` 收的是**完整实体**——每个字段都会被写进去。
/// - `save_input` 收的是**前端发来的形状**——它可能只带 `id` + `name`。
///   这时 `enabled` / `weight` / `category` / `kind` / `url`
///   **沿用库里原来的值**，而不是被默认值覆盖。
///
/// **新建**（`id == 0`）：缺的字段才用默认值——
/// `kind` 用 `rss`、`weight` 用 `1.0`、`enabled` 用 `true`。
///
/// **更新**（`id > 0`）：先读出库里那一行，逐字段用输入覆盖。
///
/// **`id` 没传 → 报错**：分不清是「新建」还是「更新」。
/// 以前这里会静默新建一条——用户以为在编辑，系统给他**复制**了一个源。
///
/// **落库走 `write_source`（新建）/ `write_source_on`（更新）**——
/// `save`（全量）与 `save_input`（部分更新）最终都落进 `write_source_on`，
/// 差别只在「怎么把字段凑齐」。
/// 若这里调 `save`、而 `save` 又转调 `save_input`，就成了**互相递归**。
///
/// **更新的读-改-写在同一个事务里**（`IMMEDIATE`）：
/// 分成两条连接时，中间有一个窗口——别人在这期间改了同一行，
/// 我们会把他的改动**用旧值覆盖回去**（丢更新）。
pub fn save_input(pool: &DbPool, input: &SourceConfigInput) -> Result<SourceConfig, String> {
    let id = input
        .id
        .ok_or_else(|| "缺少采集源 id，无法确定是新建还是更新".to_string())?;
    if id < 0 {
        return Err("采集源 id 非法".to_string());
    }
    if id == 0 {
        // 新建：缺的字段才用默认值。
        let src = SourceConfig {
            id: 0,
            kind: input.kind.clone().unwrap_or_else(|| KIND_RSS.to_string()),
            name: input.name.clone().unwrap_or_default(),
            url: input.url.clone().unwrap_or_default(),
            category: input.category.clone().flatten(),
            weight: input.weight.unwrap_or(1.0),
            enabled: input.enabled.unwrap_or(true),
            created_at: None,
        };
        // **校验照旧**：合并出来的实体也要过 `validate`——
        // 「名字为空」「权重是 NaN」不能因为走的是部分更新路径就被放过去。
        validate(&src)?;
        return write_source(pool, &src);
    }

    // **更新：读-改-写放在同一个事务里**——
    // 读与写分成两条连接时，中间有一个窗口：
    // 别人在这期间改了同一行，我们会把他的改动**用旧值覆盖回去**（丢更新）。
    //
    // **用 IMMEDIATE**：一上来就拿写锁，避免「先读快照、后升级写锁」
    // 撞上别的写者时冒出 `SQLITE_BUSY_SNAPSHOT`（那种错误 `busy_timeout` 等不来）。
    let mut c = conn(pool)?;
    let tx = c
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("更新采集源失败: {}", brief_db_error(&e)))?;
    // 先把库里那一行读出来，**缺的字段沿用旧值**。
    let current = match get_with(&tx, id) {
        Ok(cur) => cur,
        Err(msg) if msg.contains("不存在") => {
            return Err("采集源不存在，可能已被删除".to_string());
        }
        Err(msg) => return Err(msg),
    };
    let src = SourceConfig {
        id,
        kind: input.kind.clone().unwrap_or(current.kind),
        name: input.name.clone().unwrap_or(current.name),
        url: input.url.clone().unwrap_or(current.url),
        // `category` 是两层：外层 `None` = 没传（沿用旧值），
        // `Some(None)` = 显式清空，`Some(Some(v))` = 设成 v。
        category: match &input.category {
            Some(v) => v.clone(),
            None => current.category,
        },
        weight: input.weight.unwrap_or(current.weight),
        enabled: input.enabled.unwrap_or(current.enabled),
        created_at: current.created_at,
    };
    validate(&src)?;
    let saved = write_source_on(&tx, &src)?;
    tx.commit()
        .map_err(|e| format!("更新采集源失败: {}", brief_db_error(&e)))?;
    Ok(saved)
}

/// 落库那一步：把一份**已经凑齐**的实体写进去（**复用传入的连接**）。
///
/// **私有**：`save`（全量）与 `save_input`（部分更新）共用它——
/// 两者的差别只在「怎么把字段凑齐」，落库这一步是同一件事。
///
/// **为什么要收连接而不是自己取**：部分更新路径的「读-改-写」必须
/// 在**同一个事务**里，所以落库这一步得能用调用方给的那条连接。
fn write_source_on(conn: &rusqlite::Connection, src: &SourceConfig) -> Result<SourceConfig, String> {
    let weight = src.weight.clamp(MIN_WEIGHT, MAX_WEIGHT);
    // 与 ip_profile 的 `opt()` 同口径：去首尾空白，全空当「没填」。
    let category = src
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let id = if src.id > 0 {
        let n = conn
            .execute(
                "UPDATE source_config SET kind = ?1, name = ?2, url = ?3, category = ?4,
                 weight = ?5, enabled = ?6 WHERE id = ?7",
                params![
                    src.kind.trim(),
                    src.name.trim(),
                    src.url.trim(),
                    category,
                    weight,
                    src.enabled,
                    src.id,
                ],
            )
            .map_err(|e| format!("更新采集源失败: {}", brief_db_error(&e)))?;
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
                category,
                weight,
                src.enabled,
            ],
        )
        .map_err(|e| format!("新建采集源失败: {}", brief_db_error(&e)))?;
        conn.last_insert_rowid()
    };
    get_with(conn, id)
}

/// 落库那一步（自己取连接）。
fn write_source(pool: &DbPool, src: &SourceConfig) -> Result<SourceConfig, String> {
    let conn = conn(pool)?;
    write_source_on(&conn, src)
}

/// 读取单个采集源。
///
/// 采集器在**处理每个源之前**会重新读一次它的状态——
/// 这样用户在采集过程中把某个源停用，就能立刻生效，不必等下一轮。
pub fn get(pool: &DbPool, id: i64) -> Result<SourceConfig, String> {
    let conn = conn(pool)?;
    get_with(&conn, id)
}

/// 读取单个采集源（复用传入的连接）。
///
/// **数据库错误要带「动作」前缀**：
/// `brief_db_error` 返回的只是「原因」（"数据库操作失败"、"记录不存在"…），
/// 光有原因没有主语（「数据库操作失败」），用户看不懂是谁失败了。
/// 所以这里统一拼成「读取采集源失败: {原因}」。
///
/// 调用方（采集器）还会再加一层上下文，拼成「{源名}：读取源状态失败——{原因}」，
/// 两层不冲突：一层说**动作**，一层说**是哪个源**。
fn get_with(conn: &rusqlite::Connection, id: i64) -> Result<SourceConfig, String> {
    let sql = format!("SELECT {COLUMNS} FROM source_config WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备采集源查询失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_source)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "采集源不存在".to_string(),
            other => format!("读取采集源失败: {}", brief_db_error(&other)),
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
        .map_err(|e| {
            // 竞态窗口：查完之后、删之前，采集器给这个源插了素材。
            // 外键是最终裁决——DELETE 必然撞约束。这时再回查条数给人话，
            // 而不是把 SQLite 原文抛给用户。
            if let rusqlite::Error::SqliteFailure(err, _) = &e
                && err.code == rusqlite::ErrorCode::ConstraintViolation
                && let Ok(m) = crate::domain::material::count_by_source(&conn, id)
                && m > 0
            {
                return format!(
                    "该采集源下还有 {m} 条素材，请把它停用（enabled = 0）而不是删除"
                );
            }
            format!("删除采集源失败: {}", brief_db_error(&e))
        })?;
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
        // `weight` 列可空，而模型里是 f64：库里一行 NULL 就能让 row.get::<f64>
        // 整表报错。用 Option 读并回落列的默认值 1.0。
        weight: row.get::<_, Option<f64>>("weight")?.unwrap_or(1.0),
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

    /// **超长的名称必须被拒绝**——且错误文案是中文。
    ///
    /// 名称上限是 `MAX_NAME_LEN`（50 字）。前端不校验长度时，用户能存进去
    /// 一个几百字的源名，列表与采集汇总文案（源名进文案）都会被撑爆。
    ///
    /// **守的是 `validate` 里的「名称超长」那一支**：
    /// 把它删掉，本用例立刻变红（超长名字会被存进库里）。
    ///
    /// **边界必须一起断**：正好 50 字**要能存**——
    /// 否则「把上限写成 1 字」这种变异也会被这条用例放过。
    #[test]
    fn save_rejects_an_overlong_name() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.name = "长".repeat(MAX_NAME_LEN + 1);
        let err = save(&pool, &s).expect_err("超长名称应被拒绝");
        assert!(err.contains("太长"), "应说明名称太长，实际: {err}");
        assert!(
            !err.contains("too long") && !err.contains("constraint"),
            "不该漏出英文原文，实际: {err}"
        );
        assert!(list(&pool).expect("列出").is_empty(), "被拒的源不该落库");

        // 边界：正好到上限**必须能存**。
        let mut s = source();
        s.name = "长".repeat(MAX_NAME_LEN);
        let saved = save(&pool, &s).expect("正好到上限的名称应能存");
        assert_eq!(saved.name.chars().count(), MAX_NAME_LEN);
    }

    /// **空地址与「非空但格式错」是两种错，提示要分开说。**
    ///
    /// 空地址 → 「采集源地址**不能为空**」；
    /// 非空但格式错 → 「采集源地址**必须以 http:// 或 https:// 开头**」。
    ///
    /// 这条用例钉住**空地址那一条**：它排在 scheme 检查**前面**，
    /// 空地址必须落在这里——**不能**滑到 scheme 那条去
    /// （对一个根本没填的字段说「格式不对」，是说一件不成立的事）。
    ///
    /// 守的变异：①删掉「不能为空」这条分支 → 变红；
    /// ②把两条**顺序对调** → 也变红（错误消息会变成 scheme 那句）。
    #[test]
    fn empty_url_is_rejected_with_the_cannot_be_empty_message() {
        let (_dir, pool) = temp_pool();
        for bad in ["", "   "] {
            let mut s = source();
            s.url = bad.into();
            let err = save(&pool, &s).expect_err("空地址应被拒绝");
            assert!(
                err.contains("不能为空"),
                "空地址应提示「不能为空」，实际: {err}"
            );
            assert!(
                !err.contains("http://"),
                "空地址不该落进 scheme 那条（那说的是「格式不对」），实际: {err}"
            );
            assert!(
                !err.contains("must be") && !err.contains("constraint"),
                "不该漏出英文原文，实际: {err}"
            );
        }
        assert!(list(&pool).expect("列出").is_empty(), "被拒的源不该落库");
    }

    /// **非空但格式错的地址** → 「必须以 http:// 或 https:// 开头」。
    ///
    /// 守的变异：删掉 scheme 那条分支 → 变红。
    /// （注意这条与上面那条**必须分开写**：一条用例同时断言两种消息，
    /// 就分不清是哪一个分支在起作用。）
    #[test]
    fn a_nonempty_but_malformed_url_is_rejected_with_the_scheme_message() {
        let (_dir, pool) = temp_pool();
        for bad in ["example.com", "ftp://example.com", "www.example.com/rss"] {
            let mut s = source();
            s.url = bad.into();
            let err = save(&pool, &s).expect_err("格式错的地址应被拒绝");
            assert!(
                err.contains("必须以 http:// 或 https:// 开头"),
                "格式错的地址应提示要带 http:// 或 https://，实际: {err}"
            );
            assert!(
                !err.contains("不能为空"),
                "非空地址不该被当成空地址，实际: {err}"
            );
            assert!(
                !err.contains("must be") && !err.contains("constraint"),
                "不该漏出英文原文，实际: {err}"
            );
        }
        assert!(list(&pool).expect("列出").is_empty(), "被拒的源不该落库");
    }

    #[test]
    fn save_then_list_round_trips() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存");
        assert!(saved.id > 0);
        assert_eq!(saved.name, "阮一峰周刊");
        assert!(
            is_db_datetime(saved.created_at.as_deref()),
            "created_at 应由数据库默认值填充出真时间，实际: {:?}",
            saved.created_at
        );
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
        let err = delete(&pool, 999).expect_err("删不存在的源应报错");
        assert!(err.contains("不存在"), "实际: {err}");
    }

    /// 更新不存在的 id 要报错，不能静默成功。
    #[test]
    fn update_of_missing_id_fails() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.id = 999;
        assert!(save(&pool, &s).unwrap_err().contains("不存在"));
    }

    /// 启用中的 RSS 源必须能被查出来。
    ///
    /// 光断言「停用的源不在列表里」是不够的：如果 `list_enabled_rss`
    /// 的 SQL 写错（比如把 `enabled = 1` 写成 `enabled = 0`），
    /// 它会**永远返回空**，而那条测试照样绿。
    #[test]
    fn enabled_rss_sources_are_returned() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let saved = save(&pool, &source()).expect("保存启用源");
        let rows = list_enabled_rss(&conn).expect("列出启用源");
        assert_eq!(rows.len(), 1, "启用的 RSS 源必须能被查到");
        assert_eq!(rows[0].id, saved.id);
    }

    /// 更新走 UPDATE 分支：字段改了、行数不变。
    #[test]
    fn update_changes_fields_without_adding_rows() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.name = "旧名字".into();
        let saved = save(&pool, &s).expect("保存");
        let mut upd = saved.clone();
        upd.name = "新名字".into();
        upd.weight = 2.5;
        upd.enabled = false;
        let got = save(&pool, &upd).expect("更新");
        assert_eq!(got.id, saved.id, "更新不应换 id");
        assert_eq!(got.name, "新名字");
        assert_eq!(got.weight, 2.5);
        assert!(!got.enabled);
        assert_eq!(list(&pool).expect("列出").len(), 1, "更新不应新增行");
    }

    /// 校验没过就不该写库。
    #[test]
    fn rejected_source_is_not_written() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.name = "  ".into();
        assert!(save(&pool, &s).is_err(), "空名称应被拒绝");
        assert!(list(&pool).expect("列出").is_empty(), "被拒的源不该落库");
    }

    /// 负 id 既不是「新建」（0）也不是「更新」（>0），必须报错，不能静默新建一条。
    #[test]
    fn save_rejects_negative_id() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.id = -1;
        let err = save(&pool, &s).expect_err("负 id 应被拒绝");
        assert!(err.contains("非法"), "实际: {err}");
        assert!(list(&pool).expect("列出").is_empty(), "被拒的源不该落库");
    }

    /// 分类名要去首尾空白；全空当「没填」，存成 NULL。
    #[test]
    fn category_is_normalized_on_save() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.category = Some("   ".into());
        let saved = save(&pool, &s).expect("保存");
        assert_eq!(saved.category, None, "全空应存成 NULL");

        let mut s = source();
        s.category = Some("  技术  ".into());
        let saved = save(&pool, &s).expect("保存");
        assert_eq!(saved.category.as_deref(), Some("技术"), "首尾空白应被去掉");
    }

    /// 库里有一行 `weight IS NULL` 时，**整个列表**都要能打开——
    /// 读可空列必须用 `Option` 读，否则一行坏数据能把整张表拖垮。
    #[test]
    fn null_weight_does_not_break_list() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let saved = save(&pool, &source()).expect("保存");
        conn.execute(
            "UPDATE source_config SET weight = NULL WHERE id = ?1",
            params![saved.id],
        )
        .expect("把权重置空");
        let rows = list(&pool).expect("列表不该被一行 NULL 拖垮");
        assert_eq!(rows.len(), 1);
        assert!(
            (rows[0].weight - 1.0).abs() < 1e-9,
            "应回落到列的默认值 1.0，实际: {}",
            rows[0].weight
        );
    }

    /// **只改名字，不许动别的字段**。
    ///
    /// 这是 I-1 的正面测试：前端编辑表单常常只发 `{ id, name, url }`。
    /// 以前 `enabled` 会被重置成 `true`（用户刚停用的源又活过来）、
    /// `weight` 会被重置成 `1.0`——**静默的**数据损坏。
    ///
    /// 样本刻意先把源**停用**并把权重改成 `2.5`：
    /// 用了默认值的话，`enabled` 会变 `true`、`weight` 会变 `1.0`，
    /// 两个都跟期望不一样，测试红。
    #[test]
    fn save_input_partial_update_keeps_enabled_weight_and_category() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.enabled = false;
        s.weight = 2.5;
        s.category = Some("干货".into());
        let saved = save(&pool, &s).expect("保存");

        // 只改名字，其他字段一个都不传。
        let input = SourceConfigInput {
            id: Some(saved.id),
            name: Some("新名字".into()),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("更新");

        assert_eq!(got.name, "新名字");
        assert!(
            !got.enabled,
            "没传 enabled 不该把它改回启用——这正是 I-1 的静默重置，实际: {}",
            got.enabled
        );
        assert!(
            (got.weight - 2.5).abs() < 1e-9,
            "没传 weight 不该被重置成 1.0，实际: {}",
            got.weight
        );
        assert_eq!(
            got.category.as_deref(),
            Some("干货"),
            "没传 category 不该把它清空，实际: {:?}",
            got.category
        );
    }

    /// **更新必须真的落库**——返回值不算数。
    ///
    /// **守的是哪一步**：`save_input` 的更新路径在事务里写完就 `tx.commit()`。
    /// 而返回值里的字段是**事务内**读出来的（还没提交就读到了自己写的），
    /// 所以「返回值对」**证明不了**「库里对」。
    ///
    /// **失败场景**：哪天有人把 `tx.commit()` 换成 `drop(tx)`（回滚），
    /// 用户点「保存」看到新名字、弹出成功提示，**库里还是旧值**——
    /// 刷新一下改动就没了，而**一条测试都不会红**。
    #[test]
    fn save_input_update_is_persisted_to_the_database() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存");
        let old_name = saved.name.clone();

        let input = SourceConfigInput {
            id: Some(saved.id),
            name: Some("新名字".into()),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("更新");
        assert_eq!(got.name, "新名字", "返回值应是新名字");

        // **二次查库**：用 `get` 从库里读，而不是看返回值。
        // `get` 自己从连接池取一条连接，读到的是**已提交**的数据。
        let row = get(&pool, saved.id).expect("更新后应仍能查到这一行");
        assert_eq!(row.name, "新名字", "库里必须真的是新名字");
        assert_ne!(row.name, old_name, "这条断言要能区分「新」与「旧」");
    }

    /// **显式传 `enabled: false` 必须真的停用**。
    ///
    /// 这是上一条的反面：`Some(false)` 与 `None` 意思相反，
    /// 改错任一个都会红。
    #[test]
    fn save_input_can_disable_a_source_explicitly() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存");
        assert!(saved.enabled);

        let input = SourceConfigInput {
            id: Some(saved.id),
            enabled: Some(false),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("更新");
        assert!(!got.enabled, "显式传 false 应停用该源");
    }

    /// **显式传 `category: null` 必须真的清空分类**。
    ///
    /// 与「没传 category」方向相反，两条都要测。
    #[test]
    fn save_input_can_clear_the_category_explicitly() {
        let (_dir, pool) = temp_pool();
        let mut s = source();
        s.category = Some("干货".into());
        let saved = save(&pool, &s).expect("保存");

        let input = SourceConfigInput {
            id: Some(saved.id),
            category: Some(None),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("更新");
        assert_eq!(got.category, None, "显式传 null 应清空分类");
    }

    /// **没传 `id` 必须报错，而且不许偷偷新建一条**。
    ///
    /// 「没传 id」分不清是新建还是更新。以前 `id == 0` 走新建分支，
    /// 用户以为在编辑、系统给他**复制**了一个源。
    /// 报错必须是**中文**（不许漏 serde 的英文原文）。
    #[test]
    fn save_input_without_id_is_refused_in_chinese() {
        let (_dir, pool) = temp_pool();
        let input = SourceConfigInput {
            name: Some("源".into()),
            url: Some("https://a.com/rss".into()),
            ..Default::default()
        };
        let err = save_input(&pool, &input).expect_err("没传 id 应报错");
        assert!(
            err.contains("缺少采集源 id"),
            "应说明缺的是 id，实际: {err}"
        );
        assert!(
            !err.contains("missing field") && !err.contains("serde"),
            "不该漏出 serde 的英文原文，实际: {err}"
        );
        assert!(
            list(&pool).expect("列出").is_empty(),
            "没传 id 时不许偷偷新建一条"
        );
    }

    /// **新建时缺的字段走默认值**——这才是默认值该用的地方。
    #[test]
    fn save_input_creates_with_defaults() {
        let (_dir, pool) = temp_pool();
        let input = SourceConfigInput {
            id: Some(0),
            name: Some("源".into()),
            url: Some("https://a.com/rss".into()),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("新建");
        assert!(got.id > 0);
        assert_eq!(got.kind, KIND_RSS, "没传 kind 应默认 rss");
        assert_eq!(got.name, "源", "name 必须落库");
        assert_eq!(got.url, "https://a.com/rss", "url 必须落库");
        assert_eq!(got.category, None, "没传 category 应为空");
        assert!((got.weight - 1.0).abs() < 1e-9, "没传 weight 应默认 1.0");
        assert!(got.enabled, "没传 enabled 应默认启用");
        assert_eq!(list(&pool).expect("列出").len(), 1);
    }

    /// **新建时填的分类必须落库**。
    ///
    /// 创建分支的 `category` 走的是 `input.category.clone().flatten()`
    /// ——这一句**曾经**没有任何断言守着：
    /// 把它改成 `None`（分类一律不落库），287 条测试照样全绿。
    /// 用户新建源时填的分类会**悄悄丢掉**，列表页显示空分类。
    #[test]
    fn save_input_creates_with_the_given_category() {
        let (_dir, pool) = temp_pool();
        let input = SourceConfigInput {
            id: Some(0),
            name: Some("源".into()),
            url: Some("https://a.com/rss".into()),
            category: Some(Some("干货".into())),
            ..Default::default()
        };
        let got = save_input(&pool, &input).expect("新建");
        assert_eq!(
            got.category.as_deref(),
            Some("干货"),
            "新建时填的分类必须落库"
        );
        // **再查一次库**：返回值可能来自内存里的实体，得确认真的落库了。
        let rows = list(&pool).expect("列出");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].category.as_deref(), Some("干货"));
    }

    /// **负 id 必须报错**（不许静默新建一条）。
    ///
    /// 负 id 既不是「新建」（0）也不是「更新」（>0）——
    /// 落到新建分支会静默复制出一个新源。
    #[test]
    fn save_input_rejects_a_negative_id() {
        let (_dir, pool) = temp_pool();
        let input = SourceConfigInput {
            id: Some(-1),
            name: Some("源".into()),
            url: Some("https://a.com/rss".into()),
            ..Default::default()
        };
        let err = save_input(&pool, &input).expect_err("负 id 应报错");
        assert!(err.contains("非法"), "应说明 id 非法，实际: {err}");
        assert!(
            list(&pool).expect("列出").is_empty(),
            "负 id 时不许偷偷新建一条"
        );
    }

    /// **部分更新路径也要过校验**——
    /// 「名字是空白」不能因为走的是部分更新就被放过去。
    ///
    /// **这条守的是 `save_input` 里的 `validate(&src)?`**：
    /// 合并出来的实体必须**过一遍** `validate`，
    /// 否则「全量保存会拦、空名字」这条规则在部分更新路径上就漏了。
    #[test]
    fn save_input_partial_update_still_validates() {
        let (_dir, pool) = temp_pool();
        let saved = save(&pool, &source()).expect("保存");

        let input = SourceConfigInput {
            id: Some(saved.id),
            // 全空白——`validate` 会 trim，空名字必须被拒。
            name: Some("   ".into()),
            ..Default::default()
        };
        let err = save_input(&pool, &input).expect_err("空名字应被拒");
        assert!(err.contains("名称"), "应说明名称有问题，实际: {err}");
        // **库里那一行没被动过**——校验失败不能改坏已有数据。
        let rows = list(&pool).expect("列出");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, saved.name, "名字不该被改成空白的");
    }
}
