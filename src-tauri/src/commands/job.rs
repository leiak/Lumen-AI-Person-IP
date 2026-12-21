//! 任务状态机：**采集与生成共用**。
//!
//! **任务相关的公共 helper 也住在这里**：建任务的 `create_generate_task`，
//! 收尾的 `finish_task` / `write_task_result` / `emit_terminal_progress`，
//! 外加私有的 `write_task_result_with`——
//! 它们管的是**任务**，跟文章没关系；原先住在 `commands/article.rs`，
//! 于是「平台改写」得去「文章」模块借任务管理的函数。
//!
//! **为什么从 `commands/material.rs` 抽出来**：生成任务要走同一套
//! 「落一条 queued → 标记 running → 写结果 → 保证落终态」的流程。
//! 抄一遍的话，「panic 之后任务永远停在 running」这类坑要踩两次，
//! 而且两边的修法会慢慢分叉。
//!
//! **进度出口刻意不依赖 Tauri**：进度出口是注入的 sink，
//! 所以它能被单测直接驱动；命令层只负责把 `AppHandle::emit` 适配成 sink。
//!
//! **唯一的例外是 `start_task`**：它用 `tauri::async_runtime::spawn_blocking`
//! 把同步的数据库调用挪出 worker 线程——这跟 `commands/` 下别的命令一致，
//! 也跟仓库里「命令层用 Tauri 的异步运行时」的做法一致。
//! 任务主体与写库重试那部分（`write_with_retry` / `run_guarded`）
//! 则刻意只用 `tokio::task::spawn_blocking`，不碰 `tauri::`。

use std::sync::Arc;

use crate::domain::task_run;
use crate::infra::db::{conn, DbConn, DbPool};
use crate::models::{Progress, TaskRun};

/// 进度事件名。**前端必须用同一个字符串**（前端那侧叫 `PROGRESS_EVENT`，
/// 见 `src/api/material.ts`）。
pub const PROGRESS_EVENT: &str = "task://progress";

/// 进度出口：把一条进度交给调用方。
///
/// **做成注入的 sink**（而不是在任务流程里直接 `app.emit`）是为了让后台任务
/// 主体不依赖 Tauri——这样它能被单测直接驱动，任务状态机才有覆盖。
pub type ProgressSink = Arc<dyn Fn(Progress) + Send + Sync>;

/// 写库操作：拿一条连接，做一次写库。
///
/// **用 `Arc<dyn Fn(..)>` 而不是泛型 `FnOnce`**：重试要把闭包**再搬一次**，
/// `FnOnce` 只能搬一次；`Arc` 克隆的是指针，闭包本体不动。
pub type WriteOp = Arc<dyn Fn(&DbConn) -> Result<(), String> + Send + Sync>;

/// **写任务结果**这一步的写入口（可注入）。
///
/// **为什么要能注入**：「写任务结果失败 → 再尽力标一次 failed」这条恢复路径
/// 用**同一个连接池造不出来**：
/// - `task_run::finish` 是 `UPDATE … WHERE id = ?1`——它只在**行不存在**
///   （或 SQL 报错）时失败；
/// - `task_run::finish_if_not_finished` 多一个 `AND status IN ('queued','running')`，
///   行不存在时它返回 `Ok(false)`——**不报错**。
///
/// 于是「第一次写报 `Err`、第二次写真的改到了行」在同一张库上**自然不可能发生**。
/// 把这一步做成**可替换的写入口**（生产传真实实现，测试传一个会失败的实现），
/// 这条路径才**测得到**。**生产行为不变**：生产传的就是原来那个实现。
pub type TaskResultWriter = Arc<dyn Fn(&DbConn, i64, &str, &str) -> Result<(), String> + Send + Sync>;

/// 新建一条**排队中**的任务记录，返回落库后的那一份。
///
/// **不填 `started_at`**：那列有 DEFAULT，会在 INSERT 的瞬间就写入，
/// 于是「排队中」的任务看起来已经开始了。`domain::task_run::start` 显式写 NULL，
/// 等 `mark_running` 时再填真正的开始时间。
///
/// `ctx` 写**动作**（「创建采集任务」），用于把底层英文错误翻成中文。
pub async fn start_task(
    pool: &DbPool,
    job_name: &str,
    ctx: &'static str,
) -> Result<TaskRun, String> {
    let p = pool.clone();
    let name = job_name.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let c = conn(&p)?;
        task_run::start(&c, &name)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed(ctx, &e))?
}

/// 在阻塞任务里写库，**失败重试一次**。
///
/// 本地 SQLite 偶发「数据库正忙」（采集器正用写锁写素材）是常态，
/// 写失败不重试 = 这条任务永远停在 queued，用户在任务中心看不到它在跑。
///
/// **用 `tokio::task::spawn_blocking` 而不是 `tauri::async_runtime::spawn_blocking`**：
/// 这段编排本就不该依赖 Tauri（进度出口是注入的 sink），留着 `tauri::` 符号
/// 就等于把「不依赖 Tauri」的承诺又漏了一半。
///
/// `op` 拿到的连接来自连接池（`PRAGMA foreign_keys = ON`）。
///
/// `op` 用 `Arc<dyn Fn(..)>` 而不是泛型 `FnOnce`：重试要把闭包**再搬一次**，
/// `FnOnce` 只能搬一次。`Arc` 克隆的是指针，闭包本体不动。
pub async fn write_with_retry(
    pool: DbPool,
    ctx: &'static str,
    op: WriteOp,
) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 1..=2 {
        let p = pool.clone();
        let op = op.clone();
        let r = tokio::task::spawn_blocking(move || {
            let c = conn(&p)?;
            op(&c)
        })
        .await;
        match r {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(e)) => {
                tracing::warn!(error = %e, attempt, "{}", ctx);
                last = e;
            }
            Err(e) => {
                // `JoinError` 的原文是英文的，**不许进用户可见文案**——
                // 原始信息已经进上面的日志了。
                tracing::warn!(error = %e, attempt, "{}", ctx);
                last = crate::error::blocked_task_failed(ctx, &e);
            }
        }
    }
    Err(last)
}

/// 标记任务开始执行。**失败重试一次**。
pub async fn mark_task_running(pool: DbPool, task_id: i64) -> Result<(), String> {
    write_with_retry(
        pool,
        "标记任务状态",
        Arc::new(move |c: &DbConn| task_run::mark_running(c, task_id)),
    )
    .await
}

/// 生产用的「写任务结果」写入口：真的去写 `task_run` 表。
///
/// **这是生产路径上唯一实际生效的实现**——`finish_collect_job` 传的就是它。
/// 之所以把它单独拿出来，是为了让「写任务结果失败」这一步**可以被替换**
/// （见 `TaskResultWriter`）。
pub fn real_task_result_writer() -> TaskResultWriter {
    Arc::new(|c: &DbConn, task_id: i64, status: &str, message: &str| {
        task_run::finish(c, task_id, status, Some(message))
    })
}

/// 跑一个后台任务，**并保证任务行一定落到终态**。
///
/// **为什么要单独抽出来**：panic → 标 failed 这条路径没法在
/// `collect_materials` 里测（那个命令要 `AppHandle`）。
/// 把「接 panic + 标终态 + 发终态进度」抽成一个**能注入 job 体**的函数，
/// 测试就能塞一个 `panic!()` 的 job 进去——否则这条路径**零覆盖**，
/// 谁把 `tokio::spawn` 改回去都没人拦得住。
///
/// **`job_name` 是参数**：采集与生成的任务名不同，
/// 终态进度必须报出**自己那个**任务名——前端靠它把进度路由到对应任务。
///
/// **job 体自己不发终态进度**（那是各 job 自己的事）；
/// 这里发的是「异常中断」那一条。
pub async fn run_guarded(
    pool: DbPool,
    job_name: &'static str,
    task_id: i64,
    body: impl std::future::Future<Output = ()> + Send + 'static,
    sink: ProgressSink,
) {
    let handle = tokio::spawn(body);
    if let Err(e) = handle.await {
        tracing::error!(error = %e, job = %job_name, "任务异常中断");
        // **必须补发终态进度**：前端只等 `done = true`，
        // 不发的话采集页的进度条会永远转圈——
        // 用户看到的是「界面卡住」，而不是「任务失败」。
        //
        // **文案说的是「任务体崩了」，不是「任务失败了」**：
        // panic 可能发生在 success 已经写进库之后（最后那次进度发送里炸了），
        // 此时任务行仍是「成功」——见 domain::task_run::finish_if_not_finished 的守卫。
        sink(Progress {
            job: job_name.to_string(),
            task_id,
            pct: 100,
            msg: "任务异常中断".to_string(),
            done: true,
        });
        // 标终态。**用带守卫的那版**：panic 可能发生在任务已经写完
        // success 之后（最后那次进度发送里炸了），
        // 无守卫的 finish 会把那条成功的任务改回 failed，还把汇总文案抹掉。
        let _ = write_with_retry(
            pool,
            "标记任务失败",
            Arc::new(move |c: &DbConn| {
                task_run::finish_if_not_finished(
                    c,
                    task_id,
                    task_run::STATUS_FAILED,
                    Some("任务异常中断"),
                )
                .map(|_| ())
            }),
        )
        .await;
    }
}

/// 问单日闸门 + 落一条 queued 任务记录。
///
/// **顺序是这条函数存在的全部理由**：闸门在**创建任务记录之前**——
/// 超限时连一条任务记录都不留，界面上的任务列表不会多出一条「没跑成」，
/// 用户也不会以为模型被叫过了。
///
/// **为什么不分开放回两个命令里**：分开放的话，下次改代码就可能把顺序颠倒，
/// 而那样的 bug 只有真超了配额才看得见。
///
/// **`label` 是给人看的用途名**（`BUDGET_USAGE_LABEL`），拼进错误文案里；
/// `job_name` 是**计数的口径**（两种都是 `generate_article`——成本闸门数的是
/// 「今天发出去几次模型请求」，整篇生成与局部重写都得算）。
///
/// **文案里的用途名必须与计数口径一致**：两条路径共用一个计数桶，
/// 文案却说「重写」的话，用户会以为重写另有额度。
///
/// **抽成独立函数是为了能单测**：命令要 `AppHandle`，单测驱动不了；
/// 而「超限时不留任务记录」这条**零覆盖**的话，把闸门挪到建任务之后
/// 不会有任何测试变红。
///
/// **平台改写也走这个闸门**（`commands/rewrite.rs`）——闸门数的是
/// 「今天发出去几次模型请求」，改写也是模型请求。
pub(crate) async fn create_generate_task(
    pool: &DbPool,
    job_name: &'static str,
    ctx: &'static str,
    max_per_day: i64,
    label: &str,
) -> Result<TaskRun, String> {
    // **闸门先问**：超限直接拒绝，**一个模型请求都不发**。
    //
    // 计数用的是 `started_at`——排队中的任务不计入（它还没消耗调用）。
    let p = pool.clone();
    let job_owned = job_name.to_string();
    let label_owned = label.to_string();
    tokio::task::spawn_blocking(move || {
        let c = conn(&p)?;
        task_run::ensure_daily_budget(&c, &job_owned, max_per_day, &label_owned)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("统计今日生成次数", &e))??;

    // **闸门放行之后**才建任务记录——前端马上就能看到「任务已创建」。
    start_task(pool, job_name, ctx).await
}

/// 给任务收尾：**非成功路径**专用（失败与取消）——写任务行 + 发终态进度。
///
/// **任务行**是错误文案（半角「: 」）；**进度文案不嵌错误详情**
/// （原因去任务中心看），所以两句话是分开的两个参数。
///
/// **成功路径不走这里**：成功要先发完成回执再发终态进度，
/// 顺序由**两个任务体各自排**（见 `commands/article.rs` 的 `run_generate_job_with`
/// 与 `commands/rewrite.rs` 的 `run_rewrite_job`）。
///
/// **`job_name` 是进度事件的 job 名**：整篇生成传 `JOB_GENERATE`，
/// 平台改写传 `JOB_REWRITE`（见 `commands/rewrite.rs`）。
/// **前端靠它把两条流程的终态分开**——共用一个名字的话，
/// 平台改写的失败进度会被整篇生成的处理器当成「不是自己的」丢掉，
/// 界面就永远转圈。
pub(crate) async fn finish_task(
    pool: &DbPool,
    job_name: &str,
    task_id: i64,
    status: &str,
    task_message: &str,
    progress_message: &str,
    sink: &ProgressSink,
) {
    let written = write_task_result(pool, task_id, status, task_message).await;
    // **写库失败时要在进度文案里说清楚「结果没记上」**——
    // 不能还报喜（用户会以为一切正常，而任务行其实停在 failed）。
    // **不把原因拼进来**：原因是**错误文案**（半角冒号），
    // 拼进**进度文案**（全角冒号）会让同一条消息里两种冒号并存。
    let final_message = if written {
        progress_message.to_string()
    } else {
        format!("{progress_message}（任务结果未能写入数据库）")
    };
    emit_terminal_progress(sink, job_name, task_id, &final_message);
}

/// 只写任务行（**不发终态进度**）。
///
/// 返回 `true` = 写进去了；`false` = 写失败了（已尽力把任务标成失败）。
///
/// **`pub(crate)`**：平台改写（`commands/rewrite.rs`）也要写任务行。
///
/// **本函数只管「写任务行」这一步**：成功路径的「先写任务行、再发回执」
/// 这个顺序由**两个任务体各自排**（`commands/article.rs` 的 `run_generate_job_with`
/// 与 `commands/rewrite.rs` 的 `run_rewrite_job`）——**不是本函数保证的**。
pub(crate) async fn write_task_result(
    pool: &DbPool,
    task_id: i64,
    status: &str,
    task_message: &str,
) -> bool {
    let writer = real_task_result_writer();
    write_task_result_with(pool, task_id, status, task_message, &writer).await
}

/// 只写任务行，**「写任务结果」这一步的写入口可注入**。
///
/// **为什么要能注入**：「写任务结果失败 → 再尽力标一次 failed」这条恢复路径
/// 用**同一个连接池造不出来**：
/// - `task_run::finish` 只在**行不存在**（或 SQL 报错）时失败；
/// - `task_run::finish_if_not_finished` 在行不存在时返回 `Ok(false)`——**不报错**。
///
/// 于是「第一次写报 `Err`、第二次写真的改到了行」在同一张库上**自然不可能发生**。
/// 把这一步做成**可替换的写入口**（生产传真实实现，测试传一个会失败的实现），
/// 这条路径才**测得到**。**生产行为不变**：生产传的就是原来那个实现。
///
/// **写失败时怎么办**：写不进去 → 那条任务会**永远停在 `running`**，
/// 而前端这边已经收到了「生成完成 / 生成失败」的回执——
/// 任务中心里那条任务会**一直转圈**，而且它还继续占着当天的调用计数。
/// 所以这里**再尽力**把它标成失败（用带守卫的 `finish_if_not_finished`，
/// 不会把已经成功的行改回失败）。
///
/// **口径**：原因写进**任务行**（错误文案，半角「: 」）；
/// **进度文案不嵌原因**（进度文案该用全角「：」，混用会一条消息里两种冒号）。
async fn write_task_result_with(
    pool: &DbPool,
    task_id: i64,
    status: &str,
    task_message: &str,
    writer: &TaskResultWriter,
) -> bool {
    let st = status.to_string();
    let msg = task_message.to_string();
    // `Arc::clone` 而不是 `writer.clone()`：后者的接收者是 `&Arc<..>`，
    // 克隆出来的是**引用**而不是那个 `Arc`（`Clone` 对 `&T` 也实现了）。
    let writer = Arc::clone(writer);
    let outcome = write_with_retry(
        pool.clone(),
        "写入任务结果",
        Arc::new(move |c: &DbConn| writer(c, task_id, &st, &msg)),
    )
    .await;
    match outcome {
        Ok(()) => true,
        Err(msg) => {
            tracing::error!(error = %msg, "写入生成任务结果失败");
            // **原因写进任务行**：任务行是**错误文案**（半角冒号），
            // 原因本身也是错误文案（半角冒号）——同一条里口径一致。
            let failure = format!("任务结果未能写入数据库: {msg}");
            // 状态写不进去 → 这条任务会永远停在 running。
            // **再尽力把它标成失败**：这一次写**也可能**失败（库真的坏了）——
            // 库彻底坏掉时，那条行**就是**会停在 running，所以这里只能说「尽力」。
            let _ = write_with_retry(
                pool.clone(),
                "标记任务失败",
                Arc::new(move |c: &DbConn| {
                    task_run::finish_if_not_finished(
                        c,
                        task_id,
                        task_run::STATUS_FAILED,
                        Some(&failure),
                    )
                    .map(|_| ())
                }),
            )
            .await;
            false
        }
    }
}

/// 发终态进度。
///
/// **`job_name` 是进度事件的 job 名**：整篇生成传 `JOB_GENERATE`，
/// 平台改写传 `JOB_REWRITE`（见 `commands/rewrite.rs`）。
/// 前端靠它把「平台改写」的终态与「整篇生成」的终态分开。
pub(crate) fn emit_terminal_progress(
    sink: &ProgressSink,
    job_name: &str,
    task_id: i64,
    progress_message: &str,
) {
    sink(Progress {
        job: job_name.to_string(),
        task_id,
        pct: 100,
        msg: progress_message.to_string(),
        done: true,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    use crate::infra::db::conn;

    // **只为了测试**：任务行上记的 job 名。
    // **`commands::job` 不依赖 `commands::article`**——这是本任务要立的依赖方向；
    // 这里反向 import 只发生在 `#[cfg(test)]` 里，不进生产依赖图。
    use crate::commands::article::JOB_GENERATE;

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造一个**收集进度**的 sink，并把收到的进度存进 `Arc<Mutex<Vec<Progress>>>`。
    fn progress_sink() -> (Arc<Mutex<Vec<Progress>>>, ProgressSink) {
        let seen = Arc::new(Mutex::new(Vec::<Progress>::new()));
        let s = seen.clone();
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            s.lock().expect("锁进度").push(p);
        });
        (seen, sink)
    }

    /// 读回一条任务记录（按 id）。
    fn task_row(pool: &DbPool, id: i64) -> TaskRun {
        let c = conn(pool).expect("取连接");
        task_run::list(&c, Some(1000))
            .expect("列出任务")
            .into_iter()
            .find(|t| t.id == id)
            .expect("任务记录应存在")
    }

    /// `mark_task_running` 必须真的把任务标成「执行中」。
    ///
    /// 以前这一步的失败被 `let _ =` 吞掉：任务永远停在 queued，
    /// 而用户看到的终态进度却说「做完了」——两个真相互相矛盾。
    #[tokio::test]
    async fn mark_task_running_marks_the_task_as_running() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, "collect_materials").expect("创建任务");

        mark_task_running(pool.clone(), t.id).await.expect("标记执行中");

        let row = task_row(&pool, t.id);
        assert_eq!(row.status, task_run::STATUS_RUNNING, "任务应处于执行中");
        assert!(row.attempt >= 1, "应记录尝试次数，实际: {}", row.attempt);
        assert!(row.started_at.is_some(), "执行中的任务应有开始时间");
        assert!(row.ended_at.is_none(), "还没结束，不该有结束时间");
    }

    /// 新建的任务**一开始是排队中**，且**没有开始时间**。
    ///
    /// `started_at` 有 DEFAULT：若不显式写 NULL，任务一落库就带着开始时间，
    /// 「排队中」看起来像「已经在跑」。
    #[tokio::test]
    async fn a_new_task_starts_queued_without_a_start_time() {
        let (_dir, pool) = temp_pool();
        let t = start_task(&pool, "generate_article", "创建生成任务")
            .await
            .expect("创建任务");
        assert_eq!(t.status, task_run::STATUS_QUEUED, "新任务应是排队中");
        assert!(t.started_at.is_none(), "新任务不该有开始时间");
        assert_eq!(t.job, "generate_article", "任务名要如实记下");
    }

    /// panic 的任务体 → 任务行必须落到 `failed`，且必须发出终态进度。
    ///
    /// **这条守的是「panic → 标失败」这条路径**：
    /// 它在 `collect_materials` 里没法驱动（那个命令要 `AppHandle`），
    /// 所以被抽成了 `run_guarded`——这里塞一个 `panic!()` 的 job 进去。
    /// 没有这条的话，把 `tokio::spawn` 改回直接 `.await` 也照样全绿，
    /// 而「任务行永远停在 running」就静悄悄复活了。
    ///
    /// **断言两件事**：
    /// 1. 任务行落到了 `failed`（且有结束时间）；
    /// 2. **发过一条 `done = true` 的进度**——不发的话前端进度条永远转圈。
    #[tokio::test]
    async fn panicking_job_marks_task_failed_and_emits_terminal_progress() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, "collect_materials").expect("创建任务");
        task_run::mark_running(&c, task.id).expect("标记运行");

        let (seen, sink) = progress_sink();

        run_guarded(
            pool.clone(),
            "collect_materials",
            task.id,
            async { panic!("采集任务炸了") },
            sink,
        )
        .await;

        // **用一条新连接读**（`task_row` 走的是池子）：
        // 失败标记是在池子的另一条连接上写的，读要能看到它已提交。
        let row = task_row(&pool, task.id);
        assert_eq!(row.status, task_run::STATUS_FAILED, "panic 的任务应标成失败");
        assert!(row.ended_at.is_some(), "失败的任务应有结束时间");

        let seen = seen.lock().expect("锁进度");
        assert!(
            seen.iter().any(|p| p.done),
            "panic 后必须发出 done = true 的终态进度，否则前端进度条永远转圈"
        );
    }

    /// **终态进度必须报出它自己的任务名**。
    ///
    /// 采集与生成共用这一套状态机，两者的任务名不同
    /// （`collect_materials` / `generate_article`）。前端靠这个字段把进度
    /// 路由到对应的那条任务——写死成某一个的话，生成任务的进度会跑到采集页去。
    #[tokio::test]
    async fn the_terminal_progress_carries_the_given_job_name() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, "generate_article").expect("创建任务");
        task_run::mark_running(&c, task.id).expect("标记运行");

        let (seen, sink) = progress_sink();
        run_guarded(
            pool.clone(),
            "generate_article",
            task.id,
            async { panic!("生成任务炸了") },
            sink,
        )
        .await;

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert_eq!(last.job, "generate_article", "任务名应如实报出");
        assert_eq!(last.task_id, task.id, "任务 id 应如实报出");
    }

    /// panic 发生在**任务已经写完 success 之后**时，那条任务必须**保持成功**——
    /// 不能被改回 failed，原来那条采集汇总文案也不能被抹掉。
    ///
    /// **这个时序是真的**：panic 发生在**最后一次进度发送**里
    /// （`finish_collect_job` 写完 success 之后、发终态进度时炸了）。
    ///
    /// **这条守的是 `run_guarded` 选用哪个写库函数**：
    /// - `domain` 层那条同名测试直接调 domain 函数，**绕过**了 `run_guarded`；
    /// - 「panic 标失败」那条测试的任务还在 `running` 态——
    ///   带守卫与不带守卫的结果**完全一样**（都标成 failed）。
    ///
    /// 两条现有用例都杀不掉「把 `finish_if_not_finished` 换成 `finish`」这个变异，
    /// 只能靠这条。
    ///
    /// **注意**：任务行**预先处于终态**是本用例的**前提**，不是异常——
    /// `run_guarded` 在 `tokio::spawn` 之前不碰任务行，所以这是合法入参状态。
    #[tokio::test]
    async fn panic_after_a_successful_write_keeps_the_task_successful() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, "collect_materials").expect("创建任务");
        task_run::mark_running(&c, task.id).expect("标记运行");
        // 采集已经跑完，结果也已经写进库了。
        task_run::finish(&c, task.id, task_run::STATUS_SUCCESS, Some("采到 3 条")).expect("写成功");

        let (seen, sink) = progress_sink();
        // 最后那次进度发送里炸了。
        run_guarded(
            pool.clone(),
            "collect_materials",
            task.id,
            async { panic!("最后一条进度炸了") },
            sink,
        )
        .await;

        let row = task_row(&pool, task.id);
        assert_eq!(
            row.status,
            task_run::STATUS_SUCCESS,
            "已经成功的任务不该被改回失败"
        );
        assert_eq!(
            row.message.as_deref(),
            Some("采到 3 条"),
            "原来的采集汇总文案不该被抹掉"
        );
        // 前端仍然要收到一条终态进度，否则进度条永远转圈。
        let seen = seen.lock().expect("锁进度");
        assert!(
            seen.iter().any(|p| p.done),
            "panic 后仍必须发一条 done = true 的终态进度"
        );
    }

    /// **写任务结果失败 → 任务行必须落到 `failed`**。
    ///
    /// 以前 `write_task_result` 用 `let _ = ...` 把错误**整个吞掉**：
    /// 两次重试都失败时，任务行停在 `running`，而前端已经收到了完成回执——
    /// 任务中心里那条任务会**一直转圈**，而且它还继续占着当天的调用计数。
    ///
    /// **怎么造出「写不进去」**：注入一个**必定失败**的写入口，
    /// 而随后的「标 failed」走**真实**的库（同池造不出这个差别，
    /// 理由见 `TaskResultWriter` 的注释）。
    #[tokio::test]
    async fn a_failed_task_result_write_still_marks_the_task_failed() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_GENERATE).expect("创建任务");

        let failing: TaskResultWriter = Arc::new(
            |_c: &DbConn, _task_id: i64, _status: &str, _message: &str| {
                Err("注入的失败: 模拟写任务结果失败".to_string())
            },
        );

        let written = write_task_result_with(
            &pool,
            task.id,
            task_run::STATUS_SUCCESS,
            "生成完成，共 12 字",
            &failing,
        )
        .await;
        assert!(!written, "写失败时该返回 false（调用方据此改进度文案）");

        let rows = task_run::list(&c, Some(100)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task.id).expect("任务行");
        assert_eq!(
            row.status,
            task_run::STATUS_FAILED,
            "写任务结果失败后，应尽力把任务标成失败（而不是永远停在 running）"
        );
        let msg = row.message.as_deref().expect("失败任务应有说明");
        assert!(
            msg.starts_with("任务结果未能写入数据库: "),
            "任务行应写明结果没记上（错误文案用半角冒号），实际: {msg}"
        );
        // **不许出现全角冒号**：任务行是**错误文案**，分句冒号一律半角。
        //
        // 这条**不是**「含半角冒号」——那一条已被上面那句
        // `starts_with("任务结果未能写入数据库: ")` **完全蕴含**，恒真、测不出任何东西。
        // 有区分度的是**反向**断言：任务行里不该混进全角「：」。
        assert!(
            !msg.contains('：'),
            "任务行是错误文案，分句冒号应是半角，不该出现全角，实际: {msg}"
        );
    }

    /// **写任务结果成功时，任务行按写入的内容落终态**（对照上一条）。
    ///
    /// 只钉「失败」那一侧的话，把整段兜底逻辑删掉也能过——
    /// 那会让**每一次**成功的生成都变成失败。
    #[tokio::test]
    async fn a_successful_task_result_write_keeps_the_status() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_GENERATE).expect("创建任务");

        let writer = real_task_result_writer();
        let written = write_task_result_with(
            &pool,
            task.id,
            task_run::STATUS_SUCCESS,
            "生成完成，共 12 字",
            &writer,
        )
        .await;
        assert!(written, "写成功时该返回 true");

        let rows = task_run::list(&c, Some(100)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task.id).expect("任务行");
        assert_eq!(row.status, task_run::STATUS_SUCCESS, "任务应成功");
        assert_eq!(
            row.message.as_deref(),
            Some("生成完成，共 12 字"),
            "任务行文案应如实写进去"
        );
    }

    /// **任务行是错误文案、进度行不带错误详情**——两种口径**各自钉住**。
    ///
    /// **为什么要两种都钉**：它们是**故意**不同的（职责不同）：
    /// - **任务行**是**错误文案**（「哪里失败了、为什么」）→ 分句冒号**半角**；
    /// - **进度行**只回答「这一轮干完了没有」，**不嵌错误详情**——
    ///   所以它整条里**一个分句冒号都没有**（半角全角都没有）。
    ///
    /// 只钉一种的话，把另一种改掉没有测试会红。
    ///
    /// **抄自 `commands/material.rs` 的同类护栏**（采集侧），
    /// 文案按**生成侧的实际措辞**改。
    #[tokio::test]
    async fn the_task_row_keeps_half_width_colons_and_the_progress_text_does_not() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_GENERATE).expect("创建任务");

        // **注入一个必定失败的写入口**：写失败时任务行才会拿到那句
        // 「任务结果未能写入数据库: …」（错误文案口径，半角冒号）。
        let failing: TaskResultWriter = Arc::new(
            |_c: &DbConn, _task_id: i64, _status: &str, _message: &str| {
                Err("注入的失败: 模拟写任务结果失败".to_string())
            },
        );
        let written = write_task_result_with(
            &pool,
            task.id,
            task_run::STATUS_SUCCESS,
            "生成完成，共 12 字",
            &failing,
        )
        .await;
        assert!(!written, "写失败时该返回 false");

        // **任务行**：半角。
        let rows = task_run::list(&c, Some(100)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task.id).expect("任务行");
        let task_text = row.message.as_deref().expect("失败任务应有说明");
        assert!(
            task_text.contains(": "),
            "任务行是错误文案，分句冒号应是半角，实际: {task_text}"
        );
        assert!(
            !task_text.contains('：'),
            "任务行是错误文案，不该混进全角冒号，实际: {task_text}"
        );

        // **进度行**：这里整条里一个分句冒号都没有（不嵌错误详情）。
        let (seen, sink) = progress_sink();
        finish_task(
            &pool,
            JOB_GENERATE,
            task.id,
            task_run::STATUS_FAILED,
            "模型服务返回状态码 400",
            "生成失败",
            &sink,
        )
        .await;
        // **按 `done` 找那条终态进度**：不是「最后一条」——
        // 「最后一条」是**假定**终态进度发在最后，将来多发一条就会静默断言错那条。
        let all = seen.lock().expect("锁").clone();
        let terminal = all.iter().find(|p| p.done).expect("应该发过一条终态进度");
        let progress_text = &terminal.msg;
        assert!(
            !progress_text.contains("400"),
            "进度文案不该嵌错误详情（原因只进任务行），实际: {progress_text}"
        );
        assert!(
            !progress_text.contains(": "),
            "这条进度文案里不该有半角分句冒号（没有要分句的内容），实际: {progress_text}"
        );
        assert!(
            !progress_text.contains('：'),
            "这条进度文案里不该有全角分句冒号（没有要分句的内容），实际: {progress_text}"
        );
    }
}
