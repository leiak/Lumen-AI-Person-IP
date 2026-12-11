use crate::infra::db::{brief_error, DbConn};
use crate::models::TaskRun;
use rusqlite::params;

const COLUMNS: &str = "id, job, status, message, attempt, started_at, ended_at";

/// 任务状态：排队中。
pub const STATUS_QUEUED: &str = "queued";
/// 任务状态：执行中。
pub const STATUS_RUNNING: &str = "running";
/// 任务状态：成功。
pub const STATUS_SUCCESS: &str = "success";
/// 任务状态：失败。
pub const STATUS_FAILED: &str = "failed";

/// 新建一条任务记录，返回**落库后**的那份。
///
/// **插入时不填 `started_at`**——它有 DEFAULT，会在 INSERT 的瞬间就写入，
/// 于是「排队中」的任务看起来已经开始了。显式写 NULL，
/// 等 `mark_running` 时再填真正的开始时间。
///
/// `task_run` 表**没有** `created_at` 列，不要试图写它。
pub fn start(conn: &DbConn, job: &str) -> Result<TaskRun, String> {
    conn.execute(
        "INSERT INTO task_run (job, status, started_at) VALUES (?1, ?2, NULL)",
        params![job, STATUS_QUEUED],
    )
    .map_err(|e| format!("创建任务记录失败: {}", brief_error(&e)))?;
    let id = conn.last_insert_rowid();
    get_with(conn, id)
}

/// 标记任务开始执行。
pub fn mark_running(conn: &DbConn, id: i64) -> Result<(), String> {
    conn.execute(
        "UPDATE task_run SET status = ?2, started_at = datetime('now','localtime'),
         attempt = attempt + 1 WHERE id = ?1",
        params![id, STATUS_RUNNING],
    )
    .map_err(|e| format!("更新任务状态失败: {}", brief_error(&e)))?;
    Ok(())
}

/// 标记任务结束。
pub fn finish(conn: &DbConn, id: i64, status: &str, message: Option<&str>) -> Result<(), String> {
    conn.execute(
        "UPDATE task_run SET status = ?2, message = ?3, ended_at = datetime('now','localtime')
         WHERE id = ?1",
        params![id, status, message],
    )
    .map_err(|e| format!("更新任务状态失败: {}", brief_error(&e)))?;
    Ok(())
}

/// 列出最近的任务记录，按 id 降序。
pub fn list(conn: &DbConn, limit: i64) -> Result<Vec<TaskRun>, String> {
    let sql = format!("SELECT {COLUMNS} FROM task_run ORDER BY id DESC LIMIT ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备任务查询失败: {}", brief_error(&e)))?;
    let rows = stmt
        .query_map(params![limit.max(1)], row_to_task)
        .map_err(|e| format!("查询任务失败: {}", brief_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取任务出错: {}", brief_error(&e)))?);
    }
    Ok(out)
}

/// 读取单条任务（复用传入的连接）。
fn get_with(conn: &DbConn, id: i64) -> Result<TaskRun, String> {
    let sql = format!("SELECT {COLUMNS} FROM task_run WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备任务查询失败: {}", brief_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_task)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "任务不存在".to_string(),
            other => format!("读取任务失败: {}", brief_error(&other)),
        })?;
    Ok(row)
}

/// 行 → 实体（按列名取值）。
fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRun> {
    Ok(TaskRun {
        id: row.get("id")?,
        job: row.get("job")?,
        status: row.get("status")?,
        message: row.get("message")?,
        attempt: row.get("attempt")?,
        started_at: row.get("started_at")?,
        ended_at: row.get("ended_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    // `conn` / `DbPool` 只有测试用得上（正式 API 收的是 `&DbConn`），
    // 放在模块顶层会让非测试构建报 unused import。
    use crate::infra::db::{conn, DbPool};

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    #[test]
    fn start_creates_queued_task_without_started_at() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建任务");
        assert_eq!(t.status, STATUS_QUEUED);
        assert!(t.started_at.is_none(), "排队中的任务不应有开始时间");
        assert!(t.ended_at.is_none());
    }

    #[test]
    fn lifecycle_goes_queued_running_success() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建任务");
        mark_running(&conn, t.id).expect("标记运行");
        finish(&conn, t.id, STATUS_SUCCESS, Some("采到 3 条")).expect("标记完成");

        let rows = list(&conn, 10).expect("列出");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, STATUS_SUCCESS);
        assert_eq!(rows[0].message.as_deref(), Some("采到 3 条"));
        assert!(rows[0].started_at.is_some(), "运行后应有开始时间");
        assert!(rows[0].ended_at.is_some(), "结束后应有结束时间");
        assert_eq!(rows[0].attempt, 1, "应记录尝试次数");
    }

    #[test]
    fn list_returns_newest_first() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        start(&conn, "a").expect("创建");
        start(&conn, "b").expect("创建");
        let rows = list(&conn, 10).expect("列出");
        assert_eq!(rows[0].job, "b");
        assert_eq!(rows[1].job, "a");
    }

    #[test]
    fn list_respects_limit() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        for i in 0..5 {
            start(&conn, &format!("job{i}")).expect("创建");
        }
        assert_eq!(list(&conn, 2).expect("列出").len(), 2);
    }
}
