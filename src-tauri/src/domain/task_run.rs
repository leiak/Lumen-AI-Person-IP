use crate::infra::db::{brief_db_error, DbConn};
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

/// 任务状态：已取消。
///
/// **为什么单独一档**：用户主动取消不是「失败」——
/// 把它写成 failed 的话，任务中心显示成红色「失败」，
/// 用户明明是自己点的取消，看到的却是「失败」。
pub const STATUS_CANCELLED: &str = "cancelled";

/// 「这条任务不存在」的错误文案。
///
/// **为什么要它是一个常量**：命令层要区分「任务不存在」（用户取消了一个
/// 已经没掉的任务）与「数据库正忙」（数据库的问题）——两者混成一句话，
/// 用户会去查错方向。错误的类型是 `String`，**比对文案是唯一的办法**。
///
/// **⚠ 改这里必须同时改命令层**：`commands/article.rs` 的
/// `map_task_read_error` 拿这条文案做**字符串比对**，把「任务不存在」
/// 翻成「任务不存在或已被清理」。只改这一处的话，命令层会静默地不再匹配，
/// 于是「任务不存在」**原样**透给用户（而不是那句更完整的说法），
/// 而且**没有任何测试会红**。
pub const ERR_NOT_FOUND: &str = "任务不存在";

/// 列表默认条数。
pub const DEFAULT_LIMIT: i64 = 200;

/// 列表条数上限。
///
/// 上限存在的理由：`limit` 是前端传进来的，一个 `limit = 1000000`
/// 会把整库任务记录拉进内存——任务记录是随每次采集不断增长的单表。
pub const MAX_LIMIT: i64 = 1000;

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
    .map_err(|e| format!("创建任务记录失败: {}", brief_db_error(&e)))?;
    let id = conn.last_insert_rowid();
    get_with(conn, id)
}

/// 建一条任务记录，**指定 id**。
///
/// **只给测试用**（`#[cfg(test)]`，不进发布构建）：
/// 每个测试的临时库都**从 1 开始编号**，而取消标记（`cancelled_tasks`）
/// 是**进程全局**的、按 task id 索引——测试之间会**撞号**：
/// A 测试插进去的取消标记会让 B 测试的作业提前收场（「生成已取消」），
/// 测试于是变成 flaky 的。用**互不重叠的 id 段**来避免。
///
/// **显式插 id 是允许的**：`task_run.id` 是 `INTEGER PRIMARY KEY AUTOINCREMENT`，
/// 显式插 id 会把 `sqlite_sequence` 推到那个值——同一个池里后续自动分配的 id
/// 不会跟它撞。
///
/// **不写 `created_at` / `updated_at`**：`task_run` 表**没有**这两列。
#[cfg(test)]
pub fn start_with_id(conn: &DbConn, id: i64, job: &str) -> Result<TaskRun, String> {
    conn.execute(
        "INSERT INTO task_run (id, job, status, started_at) VALUES (?1, ?2, ?3, NULL)",
        params![id, job, STATUS_QUEUED],
    )
    .map_err(|e| format!("创建任务记录失败: {}", brief_db_error(&e)))?;
    get_with(conn, id)
}

/// 标记任务开始执行。
pub fn mark_running(conn: &DbConn, id: i64) -> Result<(), String> {
    let n = conn
        .execute(
            "UPDATE task_run SET status = ?2, started_at = datetime('now','localtime'),
             attempt = COALESCE(attempt, 0) + 1 WHERE id = ?1",
            params![id, STATUS_RUNNING],
        )
        .map_err(|e| format!("更新任务状态失败: {}", brief_db_error(&e)))?;
    if n == 0 {
        return Err("任务不存在，可能已被删除".to_string());
    }
    Ok(())
}

/// 全部合法状态。`finish` 的 status 必须是其中之一。
const ALL_STATUSES: [&str; 5] = [
    STATUS_QUEUED,
    STATUS_RUNNING,
    STATUS_SUCCESS,
    STATUS_FAILED,
    STATUS_CANCELLED,
];

/// 任务的**终态**（跑完了）。
///
/// **这是 `finish_if_not_finished` 允许的终态入参白名单**——
/// 它管的是「**允许把任务写成哪些终态**」，不是「哪些行算已结束」。
/// 后者由那条 UPDATE 自带的 `AND status IN ('queued','running')` 守卫管：
/// 已结束的行**不再被改**。
///
/// **`cancelled` 在这里意味着**：取消是一个终态——
/// `finish_if_not_finished` **接受**它（不会报「未知的任务终态」），
/// 且**已经结束的行不再被改成别的终态**。
///
/// **为什么是 `pub`**：命令层要靠它判断「这个任务还能不能取消」
/// （`commands/article.rs` 的 `is_terminal_status`）。
/// **命令层自己再抄一份的话，domain 那边一加状态，命令层就会漏**——
/// 漏掉的后果是「已取消的任务再点取消时不报『任务已经结束』」，
/// 取消标记插进去后没人清，进程全局集合里的标记**永久泄漏**。
pub const TERMINAL_STATUSES: [&str; 3] = [STATUS_SUCCESS, STATUS_FAILED, STATUS_CANCELLED];

/// 标记任务结束。
pub fn finish(conn: &DbConn, id: i64, status: &str, message: Option<&str>) -> Result<(), String> {
    if !ALL_STATUSES.contains(&status) {
        return Err(format!("未知的任务状态: {status}"));
    }
    let n = conn
        .execute(
            "UPDATE task_run SET status = ?2, message = COALESCE(?3, message),
             ended_at = datetime('now','localtime') WHERE id = ?1",
            params![id, status, message],
        )
        .map_err(|e| format!("更新任务状态失败: {}", brief_db_error(&e)))?;
    if n == 0 {
        return Err("任务不存在，可能已被删除".to_string());
    }
    Ok(())
}

/// 只有**还没结束**的任务才允许被标成终态。
///
/// **为什么要守卫**：panic 处理器会把任务标成 failed——
/// 可它跑在 `tokio::spawn` 里，panic 可能发生在任务**已经写完 success 之后**
/// （比如最后那次进度发送里炸了）。没有守卫的话，那条已经成功的任务
/// 会被改回 failed，而且 `COALESCE(?3, message)` 会把原来那条
/// 采集汇总文案（抓到多少条）**整个抹掉**。
///
/// 返回**是否真的改了**——`false` 表示这条任务已经是终态了，什么都没动。
///
/// **能写成哪些终态**由 [`TERMINAL_STATUSES`] 这份入参白名单管：
/// 不在白名单里的状态**在进 SQL 之前**就被拒掉（报「未知的任务终态」）。
pub fn finish_if_not_finished(
    conn: &DbConn,
    id: i64,
    status: &str,
    message: Option<&str>,
) -> Result<bool, String> {
    if !TERMINAL_STATUSES.contains(&status) {
        // **错误文案用半角「: 」**（进度文案才用全角「：」）。
        return Err(format!("未知的任务终态: {status}"));
    }
    let n = conn
        .execute(
            "UPDATE task_run SET status = ?2, message = COALESCE(?3, message),
             ended_at = datetime('now','localtime')
             WHERE id = ?1 AND status IN ('queued', 'running')",
            params![id, status, message],
        )
        .map_err(|e| format!("更新任务状态失败: {}", brief_db_error(&e)))?;
    Ok(n > 0)
}

/// 列出最近的任务记录，按 id 降序。
///
/// `limit` 为 `None` 用默认条数。
pub fn list(conn: &DbConn, limit: Option<i64>) -> Result<Vec<TaskRun>, String> {
    let limit = effective_limit(limit);
    let sql = format!("SELECT {COLUMNS} FROM task_run ORDER BY id DESC LIMIT ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备任务查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![limit], row_to_task)
        .map_err(|e| format!("查询任务失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取任务出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 数**今天已经开始执行过**的某类任务有多少个。
///
/// **为什么按 `started_at` 算**：成本闸门要数的是「今天真的发出去几次请求」。
/// `started_at` 由 `mark_running` 写入，正是任务真正开始的那一刻；
/// 排队中的任务（`started_at` 是 NULL）**不计入**——它还没消耗任何一次调用。
///
/// **「今天」是本地日历日，不是滚动 24 小时**：`date('now','localtime')`
/// 取的是**当天零点**（`YYYY-MM-DD`），`started_at` 存的是
/// `datetime('now','localtime')`（`YYYY-MM-DD HH:MM:SS`）——
/// 两者做**字符串比较**，昨天的行自然小于今天的起点。
/// 副作用是：跨过本地午夜的那一刻，「今天」会从 23:59 的那批切到 00:00 的那批。
///
/// **日期比较同时是索引条件**：`started_at >= date('now','localtime')`
/// 能走 `idx_taskrun_started` 的范围扫描；把日期**拿回来**再跟列比
/// （例如 `WHERE date(started_at) = date('now')`）就把索引废掉了，退化成全表扫描。
pub fn count_started_today(conn: &DbConn, job: &str) -> Result<i64, String> {
    let sql = "SELECT COUNT(*) FROM task_run WHERE job = ?1 \
               AND started_at IS NOT NULL AND started_at >= date('now','localtime')";
    let n: i64 = conn
        .query_row(sql, params![job], |r| r.get(0))
        .map_err(|e| format!("统计今日任务数失败: {}", brief_db_error(&e)))?;
    Ok(n)
}

/// **单日调用闸门**。
///
/// 数今天已经开始了多少次 `job`——**排队中的不算**
/// （它还没消耗任何一次调用）。
///
/// 超限直接返回中文错误，**一个模型请求都不发**：
/// 调用方必须**在创建任务记录之前**问它——
/// 闸门放在创建任务之后的话，界面上会多出一条「没跑成」的任务记录，
/// 用户以为模型被叫了但其实没有，白白心疼一次配额。
///
/// **`max_per_day <= 0` 是一律拦掉**（fail-closed），**不是「不限次数」**：
/// 判断是 `today >= max_per_day`，额度为 0 时 `0 >= 0` 为真，
/// 于是今天一次都不许。宁可拦住，也不要在配置出错（额度读成了 0）时
/// 把成本闸门放开。
///
/// **闸门是尽力而为，不是原子预留**：数今天几次与创建任务记录**不是原子的**，
/// 两个并发触发可能都过闸——它是个**省钱闸门**，不是并发锁。
/// 想要严格的上限得靠别的手段（串行化、唯一约束之类），这里不提供。
///
/// `label` 是给人看的用途名（「生成」），拼进错误文案里。
///
/// **参数顺序：`job` → `max_per_day` → `label`**。
/// `label` 排在最后**不是随手排的**：`job` 与 `label` **都是 `&str`**，
/// 两个挨在一起时**传反了编译也过**——而传反的后果是
/// 「今日生成次数已达上限」变成「今日generate_article次数已达上限」
/// （任务名被当成用途名拼进了文案）。
/// 把 `max_per_day`（`i64`）插在中间，两种类型不同，**传反就是编译错误**。
pub fn ensure_daily_budget(
    conn: &DbConn,
    job: &str,
    max_per_day: i64,
    label: &str,
) -> Result<(), String> {
    let today = count_started_today(conn, job)?;
    if today >= max_per_day {
        return Err(format!(
            "今日{label}次数已达上限（{max_per_day} 次），请明天再试"
        ));
    }
    Ok(())
}

/// 把传入的 limit 夹到 `[1, MAX_LIMIT]`；`None` 用默认条数。
///
/// 抽成纯函数是为了能**直接测这张表**——在 SQL 层只看得到「返回了几行」，
/// 「夹到 1」和「夹到 2」不造够数据区分不出来。
fn effective_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// 读一条任务（按 id）。
///
/// **为什么要有它**：命令层要判断「这条任务是不是已经结束了」
/// （取消一个已经跑完的任务是没意义的），而 SQL 只许出现在
/// `domain/<实体>.rs`——命令层拿不到单条任务，只能拿到整个列表。
///
/// **不存在时返回 `Err(ERR_NOT_FOUND)`**：调用方要把它与「数据库正忙」分开，
/// 前者是「用户点错了一个任务」，后者是「数据库的问题」。
pub fn get(conn: &DbConn, id: i64) -> Result<TaskRun, String> {
    get_with(conn, id)
}

/// 读取单条任务（复用传入的连接）。
fn get_with(conn: &DbConn, id: i64) -> Result<TaskRun, String> {
    let sql = format!("SELECT {COLUMNS} FROM task_run WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备任务查询失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_task)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => ERR_NOT_FOUND.to_string(),
            other => format!("读取任务失败: {}", brief_db_error(&other)),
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
        // `attempt` 列可空，而模型里是 i64：NULL 会让读回整行报错。
        attempt: row.get::<_, Option<i64>>("attempt")?.unwrap_or(0),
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

        let rows = list(&conn, Some(10)).expect("列出");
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
        let rows = list(&conn, Some(10)).expect("列出");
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
        assert_eq!(list(&conn, Some(2)).expect("列出").len(), 2);
    }

    /// 标记不存在的任务必须报错，不能静默返回 Ok。
    #[test]
    fn mark_running_of_missing_task_fails() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let err = mark_running(&conn, 999).expect_err("不存在的任务应报错");
        assert!(err.contains("不存在"), "实际: {err}");
    }

    /// 同上，finish 也不能静默成功。
    #[test]
    fn finish_of_missing_task_fails() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let err = finish(&conn, 999, STATUS_SUCCESS, None).expect_err("不存在的任务应报错");
        assert!(err.contains("不存在"), "实际: {err}");
    }

    /// 非法状态必须在进 SQL 之前就被挡掉——
    /// 否则用户看到的是一段英文 SQL 约束报错。
    #[test]
    fn finish_rejects_unknown_status() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建");
        let err = finish(&conn, t.id, "bogus", None).expect_err("非法状态应被拒绝");
        assert!(err.contains("状态"), "实际: {err}");
        // 状态没被改坏
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].status, STATUS_QUEUED);
    }

    /// `finish` 传 None 不该抹掉上一次的 message。
    #[test]
    fn finish_without_message_keeps_previous_message() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建");
        finish(&conn, t.id, STATUS_SUCCESS, Some("采到 3 条")).expect("第一次");
        finish(&conn, t.id, STATUS_SUCCESS, None).expect("第二次");
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].message.as_deref(), Some("采到 3 条"));
    }

    /// `effective_limit` 这张表必须钉死——
    /// 夹取逻辑一旦被改写，SQL 层只看得见「返回了几行」，很难发现。
    #[test]
    fn effective_limit_clamps_into_range() {
        assert_eq!(effective_limit(None), DEFAULT_LIMIT);
        assert_eq!(effective_limit(Some(0)), 1, "limit=0 必须夹到 1");
        assert_eq!(effective_limit(Some(-5)), 1, "负数必须夹到 1");
        assert_eq!(effective_limit(Some(500)), 500);
        assert_eq!(effective_limit(Some(100_000)), MAX_LIMIT, "超上限必须夹到上限");
        assert_eq!(effective_limit(Some(999_999)), MAX_LIMIT);
    }

    /// DB 层确实应用了夹取：`limit = 0` 必须只回 **1 行**，不是 0 行、也不是全部行。
    ///
    /// 造 2 行数据是必要的：库里只有 1 行时，「夹到 1」和「夹到 2」返回的行数一样，
    /// 区分不出来。
    #[test]
    fn list_limit_zero_returns_exactly_one_of_two_rows() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        start(&conn, "a").expect("创建");
        start(&conn, "b").expect("创建");
        assert_eq!(list(&conn, Some(0)).expect("列出").len(), 1);
        assert_eq!(list(&conn, None).expect("列出").len(), 2, "None 用默认条数");
    }

    /// 库里有一行 `attempt IS NULL` 时读回来必须是 0，不能整行报错。
    #[test]
    fn null_attempt_reads_back_as_zero() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建");
        conn.execute(
            "UPDATE task_run SET attempt = NULL WHERE id = ?1",
            params![t.id],
        )
        .expect("把尝试次数置空");
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].attempt, 0, "NULL 应回落到 0");
    }

    /// 已经结束的任务**不能再被改回失败**。
    ///
    /// 守的是 `finish_if_not_finished` 的 `AND status IN ('queued','running')`：
    /// 没有这个守卫时，panic 处理器会把一条已经写完 success 的任务
    /// 改回 failed，还把原来那条采集汇总文案覆盖掉。
    #[test]
    fn finish_if_not_finished_does_not_overwrite_a_finished_task() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建任务");
        mark_running(&conn, t.id).expect("标记运行");
        finish(&conn, t.id, STATUS_SUCCESS, Some("采到 3 条")).expect("标记完成");

        let changed = finish_if_not_finished(&conn, t.id, STATUS_FAILED, Some("任务异常中断"))
            .expect("尝试改写");
        assert!(!changed, "已经结束的任务不该被改回失败");
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].status, STATUS_SUCCESS, "状态不该被改");
        assert_eq!(
            rows[0].message.as_deref(),
            Some("采到 3 条"),
            "原来的采集汇总文案不该被覆盖"
        );
    }

    /// 还在跑的任务**应该**能被标成失败（守卫不能挡掉正常用法）。
    #[test]
    fn finish_if_not_finished_marks_a_running_task_failed() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建任务");
        mark_running(&conn, t.id).expect("标记运行");

        let changed = finish_if_not_finished(&conn, t.id, STATUS_FAILED, Some("任务异常中断"))
            .expect("标失败");
        assert!(changed, "还在跑的任务应该被标成失败");
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].status, STATUS_FAILED);
        assert_eq!(rows[0].message.as_deref(), Some("任务异常中断"));
        assert!(rows[0].ended_at.is_some(), "失败的任务应有结束时间");
    }

    /// **排队中的任务也必须能被标成终态**。
    ///
    /// 守的是 `finish_if_not_finished` 的 `AND status IN ('queued','running')` 里
    /// **`'queued'` 那一支**——把它从那个列表里删掉，本用例立刻变红。
    ///
    /// **为什么这一支重要**：`commands/material.rs` 的 `mark_task_running`
    /// **写失败只 log 不阻断**（`mark_task_running` 失败时任务体照跑），
    /// 于是任务可能**停在 `queued`**；随后任务体 panic → 守卫跳过 →
    /// 那条任务**永远停在 `queued`**（界面上永远转圈，且没有任何报错）。
    ///
    /// 所以这里**直接造一条 `queued` 状态的任务**（不调 `mark_running`），
    /// 断言它**真的被改成了终态**：返回值 `true`，行上的 `status` 变了、
    /// `ended_at` 非空。
    #[test]
    fn finish_if_not_finished_marks_a_queued_task_failed() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建任务");
        // **没有**调 `mark_running` —— 任务停在排队中。
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].status, STATUS_QUEUED, "前提：任务应停在排队中");

        let changed = finish_if_not_finished(&conn, t.id, STATUS_FAILED, Some("任务异常中断"))
            .expect("标失败");
        assert!(changed, "排队中的任务也必须能被标成终态");
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].status, STATUS_FAILED, "状态应被改成终态");
        assert_eq!(rows[0].message.as_deref(), Some("任务异常中断"));
        assert!(rows[0].ended_at.is_some(), "结束的任务应有结束时间");
    }

    /// **对照**：已经是终态的任务 → 返回 `false` 且**行没被改动**。
    ///
    /// 与上面那条成对：只看「`queued` 能被改」不够——守卫要是被放宽成
    /// 「什么都改」，已结束的任务也会被覆盖（那条由
    /// [`finish_if_not_finished_does_not_overwrite_a_finished_task`] 守着）。
    /// 这里守的是**另一个方向**：守卫生效时**不该动**的行就真的没动。
    #[test]
    fn finish_if_not_finished_leaves_an_already_finished_task_untouched() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建任务");
        mark_running(&conn, t.id).expect("标记运行");
        finish(&conn, t.id, STATUS_SUCCESS, Some("采到 3 条")).expect("标记完成");
        let before = list(&conn, Some(10)).expect("列出");
        let ended_at_before = before[0].ended_at.clone();

        let changed = finish_if_not_finished(&conn, t.id, STATUS_FAILED, Some("任务异常中断"))
            .expect("尝试改写");
        assert!(!changed, "已经是终态的任务不该被改");
        let after = list(&conn, Some(10)).expect("列出");
        assert_eq!(after[0].status, STATUS_SUCCESS, "状态不该被改");
        assert_eq!(after[0].message.as_deref(), Some("采到 3 条"), "文案不该被改");
        assert_eq!(
            after[0].ended_at, ended_at_before,
            "结束时间不该被刷新——那会让「已经跑了多久」算错"
        );
    }

    /// **非法状态必须在进 SQL 之前就被挡掉**——
    /// 否则用户看到的是一段 SQLite 的英文 CHECK 约束报错。
    ///
    /// 这条比 [`finish_rejects_unknown_status`] 更严：那条只断
    /// `err.contains("状态")`，而「更新任务状态失败: 数据不符合约束要求」
    /// **也含「状态」**——白名单检查被删掉时，那条**照样绿**。
    /// 这里断的是**确切的那句文案**。
    ///
    /// **为什么重要**：DB 侧有 `CHECK (status IN (...))` 兜底，
    /// 删掉白名单检查的后果不是「数据坏了」，而是**错误文案从中文
    /// 退化成 SQLite 的英文原文**——用户看到 "CHECK constraint failed"。
    #[test]
    fn finish_rejects_unknown_status_with_a_chinese_message() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建");
        for bad in ["已完成", "unknown"] {
            let err = finish(&conn, t.id, bad, None)
                .expect_err("非法状态应被拒绝");
            assert!(
                err.contains("未知的任务状态"),
                "应明确说明是未知任务状态，实际: {err}"
            );
            // **不许漏出 SQLite 的英文原文**。
            assert!(
                !err.contains("CHECK")
                    && !err.contains("constraint")
                    && !err.contains("SQLITE")
                    && !err.contains("constraint failed"),
                "不该漏出 SQLite 的英文原文，实际: {err}"
            );
        }
        // 状态没被改坏。
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].status, STATUS_QUEUED);
    }

    /// `attempt` 为 NULL 时，`mark_running` 必须把它当成 **0 次**再自增，
    /// 而不是让 `NULL + 1` 永远等于 NULL。
    ///
    /// **这条测试守的是写端的 `COALESCE`**：库里 `attempt = 0` 的行上，
    /// `attempt + 1` 与 `COALESCE(attempt, 0) + 1` 结果都是 1，
    /// 改掉 `COALESCE` 测试照样绿——只有先把 `attempt` 置成 NULL，
    /// 两者的差别才显现出来。
    #[test]
    fn mark_running_counts_a_null_attempt_as_zero() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "collect").expect("创建");
        conn.execute(
            "UPDATE task_run SET attempt = NULL WHERE id = ?1",
            params![t.id],
        )
        .expect("把尝试次数置空");
        mark_running(&conn, t.id).expect("标记运行");
        let rows = list(&conn, Some(10)).expect("列出");
        assert_eq!(rows[0].attempt, 1, "NULL 应按 0 次起算，自增后是 1");
    }

    /// **排队中的任务不计入**——它还没消耗任何一次调用。
    ///
    /// 「今天已经用了几次」是成本闸门的依据，
    /// 把还没开始的排队任务算进去等于凭空少叫一次模型。
    #[test]
    fn queued_tasks_do_not_count_towards_todays_total() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let queued = start(&c, "generate_article").expect("创建任务");
        assert_eq!(
            count_started_today(&c, "generate_article").expect("计数"),
            0,
            "排队中的任务不该计数"
        );
        mark_running(&c, queued.id).expect("标记运行");
        assert_eq!(
            count_started_today(&c, "generate_article").expect("计数"),
            1,
            "开始执行后才计数"
        );
    }

    /// **只数同一个任务名**：采集任务不该占掉生成任务的配额。
    #[test]
    fn only_the_given_job_is_counted() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = start(&c, "collect_materials").expect("创建任务");
        mark_running(&c, t.id).expect("标记运行");
        assert_eq!(
            count_started_today(&c, "generate_article").expect("计数"),
            0,
            "采集任务不该计入生成配额"
        );
        assert_eq!(
            count_started_today(&c, "collect_materials").expect("计数"),
            1
        );
    }

    /// **闸门在第 N+1 次拦住**，且**拦住时不留下任何任务记录**。
    ///
    /// 「一个请求都不发」是命令层的事，这里守的是**它能守的那一半**：
    /// 闸门问的是「今天还能不能叫模型」，答「不能」时**连任务记录都不该建**——
    /// 建了的话界面上会多出一条「没跑成」的任务，
    /// 用户以为模型被叫了、其实没有，白白心疼一次配额。
    ///
    /// **闸门与创建是「一问一答」**：每次问过闸门放行之后，调用方就会
    /// 建任务、跑起来（计数 +1）。所以配额 2 次时，问两次、放行两次、
    /// 第三次就该被拦住。
    #[test]
    fn the_daily_budget_stops_the_next_call() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");

        // 配额 2 次。
        ensure_daily_budget(&c, "generate_article", 2, "生成").expect("第一次应放行");
        let t1 = start(&c, "generate_article").expect("创建任务");
        mark_running(&c, t1.id).expect("标记运行");
        ensure_daily_budget(&c, "generate_article", 2, "生成").expect("第二次应放行");
        let t2 = start(&c, "generate_article").expect("创建任务");
        mark_running(&c, t2.id).expect("标记运行");

        // 第三次：配额已用完。
        let err = ensure_daily_budget(&c, "generate_article", 2, "生成")
            .expect_err("超限应被拦住");
        assert!(
            err.contains("今日生成次数已达上限"),
            "错误文案应说清是今日次数超限，实际: {err}"
        );
        assert!(
            err.contains("2 次"),
            "错误文案应带上限值，实际: {err}"
        );

        // **拦住时不该新建任务记录**：任务表里还是那两条（都是 running），
        // 被拦住的那一次**连创建都没有**。
        assert_eq!(
            count_started_today(&c, "generate_article").expect("计数"),
            2,
            "超限的那次不该留下开始执行的任务记录"
        );
        assert_eq!(
            list(&c, Some(100)).expect("列出").len(),
            2,
            "被拦住的那次不该在任务表里留下任何记录"
        );
    }

    /// **昨天开始的任务不算今天的**。
    ///
    /// 「今天」是**本地日历日**（`date('now','localtime')`），不是滚动 24 小时。
    /// 现有几条测试全都在「此刻」造任务，所以把日期比较改成滚动窗口也照样绿——
    /// 这条测试把「本地日历日」钉死。
    ///
    /// **为什么把开始时间定在「昨天的 23:59:59」**：那一刻是**昨天**，
    /// 但离现在**不到 24 小时**——按滚动 24 小时窗口算它算「今天」，
    /// 按日历日算它算「昨天」。这一行正好卡在两种口径的分界上，
    /// 日期比较一改，**一定**看得出差别。
    #[test]
    fn a_task_started_yesterday_does_not_count_towards_todays_total() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = start(&c, "generate_article").expect("创建任务");
        mark_running(&c, t.id).expect("标记运行");
        c.execute(
            "UPDATE task_run SET started_at = datetime(date('now','localtime','-1 day'), '23:59:59')
             WHERE id = ?1",
            params![t.id],
        )
        .expect("把开始时间挪到昨天");
        assert_eq!(
            count_started_today(&c, "generate_article").expect("计数"),
            0,
            "昨天开始的任务不该算进今天"
        );
    }

    /// **额度是 0（或负数）时一律拦掉**，不是「不限次数」。
    ///
    /// `0 >= 0` 为真，所以额度为 0 时**今天一次都不许**——
    /// 这是 fail-closed：宁可拦住，也不要在配置出错时放开成本闸门。
    #[test]
    fn a_zero_budget_blocks_every_call() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");

        let err = ensure_daily_budget(&c, "generate_article", 0, "生成")
            .expect_err("额度为 0 时应一律拦掉");
        assert!(err.contains("上限"), "错误文案应说明是超上限，实际: {err}");

        let err = ensure_daily_budget(&c, "generate_article", -1, "生成")
            .expect_err("负额度应一律拦掉");
        assert!(err.contains("上限"), "错误文案应说明是超上限，实际: {err}");

        // 被拦下来的时候**一条任务记录都不该留下**。
        assert_eq!(
            list(&c, Some(10)).expect("列出").len(),
            0,
            "被拦住的调用不该留下任务记录"
        );
    }

    /// **指定 id 建任务**：id 就是给定的那个，状态是「排队中」。
    ///
    /// **为什么需要它**：每个测试的临时库都**从 1 开始编号**，
    /// 而取消标记是**进程全局**的、按 task id 索引——
    /// 测试之间会撞号，于是整套测试变成 flaky 的。
    #[test]
    fn start_with_id_uses_the_given_id() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start_with_id(&conn, 9101, "generate_article").expect("创建任务");
        assert_eq!(t.id, 9101, "id 必须就是给定的那个");
        assert_eq!(t.status, STATUS_QUEUED, "新任务是排队中");
        assert!(t.started_at.is_none(), "排队中的任务不应有开始时间");
    }

    /// **`get` 要能按 id 读回一条任务**。
    ///
    /// 命令层判断「这条任务是不是已经结束了」靠它——
    /// 没有它，命令层只能拉整个列表去猜。
    #[test]
    fn get_reads_a_task_back_by_id() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = start(&c, "generate_article").expect("创建任务");
        mark_running(&c, t.id).expect("标记运行");

        let got = get(&c, t.id).expect("读取");
        assert_eq!(got.id, t.id, "读回的应该是同一条任务");
        assert_eq!(got.job, "generate_article");
        assert_eq!(got.status, STATUS_RUNNING, "状态要如实读回");
    }

    /// **读不存在的任务时，报的是 `ERR_NOT_FOUND`**——
    /// 命令层靠它把「用户点错了一个任务」与「数据库正忙」分开。
    #[test]
    fn get_of_a_missing_task_reports_not_found() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let err = get(&c, 999).expect_err("不存在的任务应报错");
        assert_eq!(
            err, ERR_NOT_FOUND,
            "不存在时必须报「任务不存在」，实际: {err}"
        );
    }

    /// **「不存在」与「数据库故障」必须分开**。
    ///
    /// 用一个**没迁移过**的库 → 查询直接失败（不是「查无此行」）。
    /// 这时**不能**报 `ERR_NOT_FOUND`——那会把用户带偏
    /// （用户会去检查任务列表，而真正的原因是数据库坏了）。
    ///
    /// **不在这里写 `DROP TABLE`**：命令层与 domain 层都不写裸 SQL，
    /// 空库是靠「不迁移」得到的。
    #[test]
    fn get_does_not_report_not_found_when_the_database_is_broken() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let manager = r2d2_sqlite::SqliteConnectionManager::file(dir.path().join("empty.db"));
        let pool = r2d2::Pool::builder()
            .max_size(4)
            .build(manager)
            .expect("建连接池");
        let c = conn(&pool).expect("取连接");

        let err = get(&c, 1).expect_err("表没了，查询应该失败");
        assert_ne!(
            err, ERR_NOT_FOUND,
            "数据库故障不该报成「任务不存在」，实际: {err}"
        );
        assert!(
            !err.contains("no such table") && !err.contains("SQL"),
            "不该漏出 SQLite 英文原文，实际: {err}"
        );
    }

    /// **取消是一个独立状态，且是终态**。
    ///
    /// **对着后果断言，不对着实现细节断言**：
    /// `TERMINAL_STATUSES` 是 `finish_if_not_finished` **允许的终态入参白名单**，
    /// 所以「`cancelled` 是不是终态」这件事的**可测形态**是它的**后果**：
    /// 1. `finish_if_not_finished(..., STATUS_CANCELLED, ...)` **被接受**（返回 `true`），
    ///    且行上的 `status` 与 `message` 原样存着；
    /// 2. 之后**再也不能**把这条任务改成别的终态（返回 `false`，行没被改）。
    ///
    /// **为什么第 1 条是「真实效果」**：白名单里没有 `cancelled` 时，
    /// `finish_if_not_finished` 会**直接报错**（「未知的任务终态」）——
    /// 不是「静默不生效」。断言「白名单里含某个值」只能证明
    /// 「有人把那个值写进了那个数组」；断言「调用返回 `Ok(true)` 且行真的变了」
    /// 才证明了**系统行为**。
    ///
    /// **为什么第 2 条也要断**：取消过的任务不该再被改成别的终态
    /// （比如 panic 处理器把它改回 failed）。
    /// 这一条守的是那条 UPDATE 自带的 `AND status IN ('queued','running')` 守卫。
    #[test]
    fn finish_if_not_finished_accepts_cancelled_and_then_keeps_it_terminal() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let t = start(&conn, "generate_article").expect("建任务");

        // 第一次：取消**必须被接受**。
        let changed =
            finish_if_not_finished(&conn, t.id, STATUS_CANCELLED, Some("生成已取消"))
                .expect("取消是终态，不该报「未知的任务终态」");
        assert!(changed, "取消必须被接受并真的改写了这行");
        let after = get(&conn, t.id).expect("读回任务");
        assert_eq!(after.status, STATUS_CANCELLED, "状态必须原样存着");
        assert_eq!(
            after.message.as_deref(),
            Some("生成已取消"),
            "文案必须原样存着"
        );

        // 第二次：**已取消的任务不该再被改成别的终态**。
        let changed_again = finish_if_not_finished(&conn, t.id, STATUS_FAILED, Some("生成失败"))
            .expect("改写不该报错");
        assert!(!changed_again, "已取消的任务不该被改成别的终态");
        let after_again = get(&conn, t.id).expect("读回任务");
        assert_eq!(after_again.status, STATUS_CANCELLED, "状态不该被改");
        assert_eq!(
            after_again.message.as_deref(),
            Some("生成已取消"),
            "文案不该被改"
        );
    }

    /// 从 `task_run` 的建表 SQL 里解析出 `status` 的 CHECK 允许值。
    ///
    /// **只认 `status IN ('a','b',...)` 这一种形状**：SQL 的 CHECK 表达式
    /// 有无数种写法，这里只处理迁移里实际用的那一种。
    /// 形状变了就**解析不出值**（下面直接 `expect` 炸掉），
    /// 而不是解析出一个空列表、把断言悄悄放过。
    fn status_check_values(ddl: &str) -> Vec<&str> {
        const MARKER: &str = "status IN (";
        let start = ddl
            .find(MARKER)
            .expect("task_run 的建表 SQL 里应有 status IN (...)")
            + MARKER.len();
        let rest = &ddl[start..];
        let end = rest.find(')').expect("status IN (...) 没有闭合的右括号");
        rest[..end]
            .split(',')
            .map(|s| s.trim().trim_matches('\''))
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// **`task_run` 的 CHECK 允许值与 Rust 侧的 `ALL_STATUSES` 必须逐项相等**。
    ///
    /// **为什么要这条**：DB 侧的 `CHECK (status IN (...))` 与 Rust 侧的
    /// `ALL_STATUSES` 是**两份各自写下的清单**，中间**没有任何连接**——
    /// 往 CHECK 里多加一个值而忘了改 Rust（或反过来），
    /// **没有任何测试会红**，问题要等到运行时才炸：
    /// 往 CHECK 里加了值而 Rust 没加 → 那个值在 Rust 侧写不进去；
    /// Rust 加了值而 CHECK 没加 → 插库时被 SQLite 拒绝，
    /// 用户看到的是一段英文的约束报错。
    ///
    /// **两个方向都要断**：DB 里有而 Rust 里没有的（有人多写了 CHECK 值），
    /// 以及 Rust 里有而 DB 里没有的（有人忘了改迁移），**都要红**。
    ///
    /// **为什么这条测试放在 domain 层**：依赖方向是 **domain → infra**，
    /// `infra/db.rs` 引用不了 domain 的常量；反过来 domain 可以读 infra 的库。
    /// （`infra/db.rs` 里已有同型的 `the_platform_check_values_match_the_rust_side`，
    /// 那里读的是 `models::Platform`，不涉及 domain。）
    ///
    /// **迁移文件不许改**：这里只读现状。
    #[test]
    fn the_task_run_status_check_matches_the_rust_side() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ddl: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='task_run'",
                [],
                |r| r.get(0),
            )
            .expect("读 task_run 的建表 SQL");
        let db_values = status_check_values(&ddl);
        let rust_values = super::ALL_STATUSES.to_vec();

        // **两个方向都要断**：DB 多出来的、Rust 多出来的。
        let db_only: Vec<&&str> = db_values
            .iter()
            .filter(|v| !rust_values.contains(*v))
            .collect();
        let rust_only: Vec<&&str> = rust_values
            .iter()
            .filter(|v| !db_values.contains(*v))
            .collect();
        assert!(
            db_only.is_empty() && rust_only.is_empty(),
            "task_run 的 CHECK 允许值与 Rust 侧的 ALL_STATUSES 不一致：\
             两份清单要同时改（改迁移 + 改 ALL_STATUSES + 改这条断言）。\
             DB 多出来: {db_only:?}；Rust 多出来: {rust_only:?}"
        );
    }
}
