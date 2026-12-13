use tauri::Emitter;

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use crate::domain::{collector, ip_profile, material, source_config, task_run};
use crate::infra::db::{conn, DbConn, DbPool};
use crate::models::{CollectReport, Material, Progress, SourceConfig, SourceConfigInput, TaskRun};
use crate::state::AppState;

// **本文件同时承担三件事**：Tauri 命令的适配层（6 个 `#[tauri::command]`），
// 采集任务的状态机编排（`run_collect_job` / `finish_collect_job` /
// `mark_task_running` / 写任务结果的入口 `TaskResultWriter`）与报告文案
// （`summarize` 与 `summarize_progress`），
// 以及**进程级的采集位注册表**（`RUNNING_COLLECTS` / `CollectSlot`）。
//
// 编排部分**刻意不依赖 Tauri**——进度出口是注入的 sink，所以它能被单测直接驱动；
// 命令层只负责把 `AppHandle::emit` 适配成 sink。
// 把编排抽到独立模块是 S3 的事（任务中心要复用同一套状态机），本切片先留在这里。

/// 进度事件名。**前端必须用同一个字符串**（前端那侧叫 `PROGRESS_EVENT`，
/// 见 `src/api/material.ts`——Task 10 建）。
pub const PROGRESS_EVENT: &str = "task://progress";

/// **正在进行中的采集**（按人设 id 记）。
///
/// 用来挡住「用户连点两次采集」——两个任务同时抓同一批 RSS，
/// 白白翻倍的网络请求；而且限速器 `http::set_min_interval` 是**全局**的，
/// 两个任务会互相抢配额。
///
/// **只存在内存里**：进程重启后集合自然清空——这正是我们要的。
/// 若把「正在跑」记进数据库，进程被杀留下的那条 `running` 记录
/// 会**永久挡住**这个人的所有后续采集，而用户根本没有清理它的入口
/// （那属于 S3 的任务中心）。
static RUNNING_COLLECTS: OnceLock<Mutex<HashSet<i64>>> = OnceLock::new();

/// 取全局的「正在采集」集合。
fn running_collects() -> &'static Mutex<HashSet<i64>> {
    RUNNING_COLLECTS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 采集占用标记。**Drop 时自动释放**——
/// 任务体 panic 时也会被释放（栈展开会跑 `Drop`）。
#[derive(Debug)]
struct CollectSlot(i64);

impl Drop for CollectSlot {
    fn drop(&mut self) {
        // **毒化也要把锁拿回来**：否则这个人设的采集位**永久泄漏**。
        // 这里可以安全地 recovering——临界区里只有 `HashSet::insert/remove`，
        // 它们不会 panic，也不会把集合弄坏。
        let mut set = match running_collects().lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                // 锁中毒：把锁拿回来继续用（临界区里只做集合增删，不会写坏），
                // 但**要留痕**——否则将来真出事时，这里是零痕迹的。
                tracing::warn!("采集状态锁中毒，已取回锁继续使用");
                poisoned.into_inner()
            }
        };
        set.remove(&self.0);
    }
}

/// 占用「这个人设的采集位」。**成功返回守卫对象，Drop 时自动释放。**
///
/// **为什么要单独抽出来**：占用逻辑写在 `collect_materials` 里就没法测
/// （那个命令要 `AppHandle`）。抽出来之后，
/// 「同一个人设不能同时采两次」这条就能直接测。
///
/// **锁中毒当作可恢复**：理由同 `CollectSlot::drop`——临界区里只有
/// `HashSet::insert`，不会 panic、也不会把集合弄坏。原来的写法是
/// 「一条报错、一条静默不释放」，后者会让那个人的采集位**永久泄漏**。
fn acquire_collect_slot(ip_id: i64) -> Result<CollectSlot, String> {
    let mut set = match running_collects().lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            // 锁中毒：把锁拿回来继续用（临界区里只做集合增删，不会写坏），
            // 但**要留痕**——否则将来真出事时，这里是零痕迹的。
            tracing::warn!("采集状态锁中毒，已取回锁继续使用");
            poisoned.into_inner()
        }
    };
    if !set.insert(ip_id) {
        return Err("已有一个采集任务在运行，请等它结束后再试".to_string());
    }
    Ok(CollectSlot(ip_id))
}

/// 采集任务名。
const JOB_COLLECT: &str = "collect_materials";

/// 进度出口：把一条进度交给调用方。
///
/// **做成注入的 sink**（而不是在采集流程里直接 `app.emit`）是为了让后台任务
/// 主体不依赖 Tauri——这样它能被单测直接驱动，任务状态机才有覆盖。
type ProgressSink = Arc<dyn Fn(Progress) + Send + Sync>;

/// 写库操作：拿一条连接，做一次写库。
///
/// **用 `Arc<dyn Fn(..)>` 而不是泛型 `FnOnce`**：重试要把闭包**再搬一次**，
/// `FnOnce` 只能搬一次；`Arc` 克隆的是指针，闭包本体不动。
type WriteOp = Arc<dyn Fn(&DbConn) -> Result<(), String> + Send + Sync>;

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
/// 之前那条用例用「一张没迁移过的库」当目标库，**两次写都失败**，
/// 任务行的 `status` 从头到尾**没人读过**——整条恢复路径零覆盖。
///
/// 把这一步做成**可替换的写入口**（生产传真实实现，测试传一个会失败的实现），
/// 这条路径才**测得到**。**生产行为不变**：生产传的就是原来那个实现。
type TaskResultWriter = Arc<dyn Fn(&DbConn, i64, &str, &str) -> Result<(), String> + Send + Sync>;

/// 列出某人设的素材。
#[tauri::command]
pub async fn list_materials(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    category: Option<String>,
    limit: Option<i64>,
) -> Result<Vec<Material>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        material::list(&pool, ip_id, category.as_deref(), limit)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取素材列表", &e))?
}

/// 手动录入一条素材。
#[tauri::command]
pub async fn add_material(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    title: String,
    content: Option<String>,
    url: Option<String>,
    category: Option<String>,
) -> Result<Material, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        material::add_manual(
            &pool,
            ip_id,
            &title,
            content.as_deref(),
            url.as_deref(),
            category.as_deref(),
        )
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("录入素材", &e))?
}

/// 触发一次采集。**立刻返回**任务记录，实际抓取在后台跑。
#[tauri::command]
pub async fn collect_materials(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    ip_id: i64,
) -> Result<TaskRun, String> {
    let pool = state.db().clone();

    // **先确认人设还在**：否则采集会白跑 180 秒、联网抓完所有源，
    // 最后每个源都撞外键（`material.ip_id → ip_profile(id)`），
    // 用户看到的是「抓到 45 条却一条没入库」，而不是「你选的人设不存在」。
    ensure_persona_exists(pool.clone(), ip_id).await?;

    // **占住这个人的采集位**：连点两次时，第二次要立刻被拒，
    // 而不是开两个任务去抓同一批源。
    // 守卫对象一路搬进后台任务，任务结束（**含 panic**）时自动释放。
    let slot = acquire_collect_slot(ip_id)?;

    // 先落一条 queued 任务记录——前端马上就能看到「任务已创建」。
    let task = tauri::async_runtime::spawn_blocking({
        let p = pool.clone();
        move || {
            let c = conn(&p)?;
            task_run::start(&c, JOB_COLLECT)
        }
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("创建采集任务", &e))??;

    let work_pool = pool.clone();
    let task_id = task.id;
    let emit_app = app.clone();

    tauri::async_runtime::spawn(async move {
        // 后台任务的**主体**放在 `run_collect_job` 里——它不依赖 Tauri，
        // 所以能被单测直接驱动（这里只把 `AppHandle::emit` 适配成 sink）。
        //
        // **外面再套一层 `tokio::spawn`**（在 `run_guarded` 里）：
        // tokio 会把任务体的 panic 接成 `JoinError`，
        // 外层据此把任务标成失败——否则任务体一 panic，任务行就永远停在 `running`，
        // 前端也永远收不到 `done = true`。
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            let _ = emit_app.emit(PROGRESS_EVENT, p);
        });
        // 同一个出口克隆一份给守卫用：`ProgressSink` 是 `Arc`，
        // 克隆的是指针，两边发的是同一条通道。
        let panic_sink = sink.clone();
        let guard_pool = work_pool.clone();
        // **`slot` 传进去，由 `run_collect_guarded` 持有到任务结束**
        // （含 panic 时的栈展开）。
        run_collect_guarded(
            slot,
            guard_pool,
            task_id,
            run_collect_job(work_pool, ip_id, task_id, sink),
            panic_sink,
        )
        .await;
    });

    Ok(task)
}

/// 确认人设还在，否则拒绝开始采集。
///
/// **单独抽出来是为了能直接测**：这句错误文案是用户唯一能看到的线索，
/// 必须钉住「它是中文的『人设不存在，可能已被删除』」，
/// 而且**不能**把「数据库正忙」也报成「人设不存在」——
/// `ip_profile::exists` 把这两种情况分开，命令层原样区分。
async fn ensure_persona_exists(pool: DbPool, ip_id: i64) -> Result<(), String> {
    let p = pool.clone();
    let exists = tauri::async_runtime::spawn_blocking(move || ip_profile::exists(&p, ip_id))
        .await
        .map_err(|e| crate::error::blocked_task_failed("校验人设", &e))??;
    if !exists {
        return Err("人设不存在，可能已被删除".to_string());
    }
    Ok(())
}

/// 跑一个后台任务，**并保证任务行一定落到终态**。
///
/// **为什么要单独抽出来**：panic → 标 failed 这条路径没法在
/// `collect_materials` 里测（那个命令要 `AppHandle`）。
/// 把「接 panic + 标终态 + 发终态进度」抽成一个**能注入 job 体**的函数，
/// 测试就能塞一个 `panic!()` 的 job 进去——否则这条路径**零覆盖**，
/// 谁把 `tokio::spawn` 改回去都没人拦得住。
///
/// **job 体自己不发终态进度**（那是 `run_collect_job` 的事）；
/// 这里发的是「异常中断」那一条。
async fn run_guarded(
    pool: DbPool,
    task_id: i64,
    job: impl std::future::Future<Output = ()> + Send + 'static,
    sink: ProgressSink,
) {
    let handle = tokio::spawn(job);
    if let Err(e) = handle.await {
        tracing::error!(error = %e, "采集任务异常中断");
        // **必须补发终态进度**：前端只等 `done = true`，
        // 不发的话采集页的进度条会永远转圈——
        // 用户看到的是「界面卡住」，而不是「任务失败」。
        //
        // **文案说的是「任务体崩了」，不是「任务失败了」**：
        // panic 可能发生在 success 已经写进库之后（最后那次进度发送里炸了），
        // 此时任务行仍是「成功」——见 domain::task_run::finish_if_not_finished 的守卫。
        sink(Progress {
            job: JOB_COLLECT.to_string(),
            task_id,
            pct: 100,
            msg: "任务异常中断".to_string(),
            done: true,
        });
        // 标终态。**用带守卫的那版**：panic 可能发生在任务已经写完
        // success 之后（最后那次进度发送里炸了），
        // 无守卫的 finish 会把那条成功的任务改回 failed，还把采集汇总文案抹掉。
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

/// 跑一次采集任务，**并把采集位守卫持有到任务结束**。
///
/// **为什么要单独抽一层**：`collect_materials` 命令要 `AppHandle`，
/// 单测驱动不了——于是「守卫活到后台任务结束」这条**零覆盖**：
/// 守卫只要没被交进后台任务，`drop` 会在**函数一进门**就把它释放掉，
/// 而**全部单测照样全绿**，守卫已经**静默失效**了。
///
/// **`_slot` 是参数、不是局部变量**：所有权在**签名里交接**，
/// 读代码时一眼看得见「这个守卫被交出去了」；
/// 写成局部变量（`let _slot = slot;`）时，一行「顺手清理」
/// 就能把它提前释放——而 `let _slot = slot;` 在读者眼里极像一句废话。
///
/// **注意**：参数**也一样能被显式 `drop`**——
/// 签名交接所有权是**降低误写概率**，**不是**语法保证。
/// 真正兜住这条的是那条用例（把 `drop(_slot)` 提前释放，用例会红）。
async fn run_collect_guarded(
    _slot: CollectSlot,
    pool: DbPool,
    task_id: i64,
    job: impl std::future::Future<Output = ()> + Send + 'static,
    sink: ProgressSink,
) {
    run_guarded(pool, task_id, job, sink).await;
}

/// 跑一轮采集：标记任务开始 → 采集 → 写任务结果 → 发终态进度。
///
/// **不依赖 Tauri**：进度出口是注入的 sink，所以这段编排能被单测直接驱动。
/// 命令层只负责把 `AppHandle::emit` 适配成 sink。
async fn run_collect_job(pool: DbPool, ip_id: i64, task_id: i64, sink: ProgressSink) {
    // 标记开始执行。**写失败不能吞**：吞了这条任务会一直停在「排队中」。
    // 但它不致命——下面的 `finish_collect_job` 仍会把状态写成 success/failed。
    if let Err(e) = mark_task_running(pool.clone(), task_id).await {
        tracing::error!(error = %e, "标记采集任务开始执行失败");
    }

    let emit_sink = sink.clone();
    let report: CollectReport = collector::collect_all(pool.clone(), ip_id, move |pct, msg| {
        emit_sink(Progress {
            job: JOB_COLLECT.to_string(),
            task_id,
            pct,
            msg: msg.to_string(),
            done: false,
        });
    })
    .await;

    finish_collect_job(pool, task_id, &report, sink).await;
}

/// 把采集结果写进任务表，并发出终态进度（`done = true`）。
///
/// **单独抽出来是为了能直接测**：这段逻辑一旦退化成 `let _ = ...`，
/// 任务就会永远停在 running，而用户看到的进度却说「做完了」。
async fn finish_collect_job(
    pool: DbPool,
    task_id: i64,
    report: &CollectReport,
    sink: ProgressSink,
) {
    finish_collect_job_with(pool, task_id, report, sink, real_task_result_writer()).await
}

/// 收尾编排，**「写任务结果」这一步的写入口可注入**。
///
/// **生产入口是 `finish_collect_job`**（传真实的写入口）；
/// 这里多出来的那个参数只为**测那条恢复路径**（见 `TaskResultWriter` 的注释）。
/// **生产行为不变**。
async fn finish_collect_job_with(
    pool: DbPool,
    task_id: i64,
    report: &CollectReport,
    sink: ProgressSink,
    write_result: TaskResultWriter,
) {
    // **任务行文案**：错误语境 → 错误文案的标点口径（分句冒号**半角**）。
    let message = summarize(report);
    // **进度文案**：进度语境 → 进度文案的标点口径（分句冒号**全角**）。
    //
    // **两种口径故意不同**：任务行记的是「哪里失败了、为什么」（错误文案），
    // 进度行说的是「这一轮干完了没有」（进度文案）——语境不同，标点口径就不同。
    // 采集器自己发的每一条进度（「正在采集：源A」）都是全角，
    // 终态进度**必须**跟它们同口径，否则用户看到的是「前面全角、最后一条半角」。
    let progress_message = summarize_progress(report);
    let status = if report.errors.is_empty() {
        task_run::STATUS_SUCCESS
    } else {
        task_run::STATUS_FAILED
    };
    let writer = write_result.clone();
    let status = status.to_string();
    let write_outcome = write_with_retry(
        pool.clone(),
        "写入任务结果",
        Arc::new(move |c: &DbConn| writer(c, task_id, &status, &message)),
    )
    .await;
    let final_msg = match write_outcome {
        Ok(()) => progress_message,
        Err(msg) => {
            tracing::error!(error = %msg, "写入采集任务结果失败");
            // **原因写进任务行**：任务行是**错误文案**（半角冒号），
            // 原因本身也是错误文案（半角冒号）——同一条里口径一致。
            // 进度文案那边**不嵌**原因：进度文案该用全角冒号，
            // 两者混在一条消息里会看到一半一半的冒号。
            let failure = format!("任务结果未能写入数据库: {msg}");
            // 状态写不进去 → 这条任务会永远停在 running。
            // **再尽力把它标成失败**：这一次写**也可能**失败（库真的坏了）——
            // 库彻底坏掉时，那条行**就是**会停在 running，所以这里只能说「尽力」，
            // 不能承诺「一定不会留下永远执行中的行」。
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
            // 至少要让用户从文案里知道「结果没记上」，不能还报喜。
            // **不把 `{msg}` 拼进来**：它是**错误文案**（半角冒号），
            // 拼进**进度文案**（全角冒号）会让同一条消息里两种冒号混用。
            format!("{progress_message}（任务结果未能写入数据库）")
        }
    };
    sink(Progress {
        job: JOB_COLLECT.to_string(),
        task_id,
        pct: 100,
        msg: final_msg,
        done: true,
    });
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
async fn write_with_retry(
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
async fn mark_task_running(pool: DbPool, task_id: i64) -> Result<(), String> {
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
fn real_task_result_writer() -> TaskResultWriter {
    Arc::new(|c: &DbConn, task_id: i64, status: &str, message: &str| {
        task_run::finish(c, task_id, status, Some(message))
    })
}

/// 把采集报告压成一句话（**任务行**文案）。
///
/// **口径**：**错误文案**——分句冒号是**半角**「: 」。
/// 任务行记的是「哪里失败了、为什么」，与后端所有错误文案同一口径。
///
/// **「出错」的口径**：命令层与采集器的收尾文案**必须同源同口径**——
/// 采集器数的是「出错的**源**」（`report.failed_sources`），
/// 这里也用同一个数；剩下的才算系统级问题（读源列表失败、撞总时长上限）。
/// 两边口径不一致的话，用户会在同一次会话里先看到「有 2 个源出错」、
/// 紧接着看到「3 处出错」两个对不上的数字。
///
/// **被上限砍掉的条数也要报**：否则用户看到「抓到 300 条，新增 50 条」，
/// 会以为另外 250 条丢了。条数取 `report.truncated`（真的被砍掉的），
/// **不能**用 `fetched - inserted`——那会把「已存在而被更新」的条目也算成被砍掉的。
fn summarize(report: &CollectReport) -> String {
    summarize_with(report, |msg| msg.to_string())
}

/// 把采集报告压成一句话（**进度文案**）。
///
/// **与 `summarize` 的唯一区别**：错误详情里的**分句冒号**从半角「: 」
/// 换成全角「：」——进度文案是这个口径（采集器发的每一条进度都是全角：
/// 「正在采集：源A」「已跳过停用的源：源A」）。
///
/// **信息一个字都不许丢**：任务列表要到 S3 才渲染，
/// **终态进度文案是 S2 里用户唯一的诊断入口**——
/// 把错误详情删掉 = 把「哪个源失败了、为什么」从用户眼前拿走。
/// 所以这里只换标点，不换内容。
///
/// **两种口径并存是故意的**：任务行是**错误文案**、进度行是**进度文案**，
/// 语境不同，标点口径就不同。
fn summarize_progress(report: &CollectReport) -> String {
    summarize_with(report, to_progress_punctuation)
}

/// 把错误文案里的**分句冒号**（半角「: 」）换成进度文案的全角「：」。
///
/// **只换「冒号 + 空格」**：URL 里的冒号（`https://…`）后面跟的是 `/`
/// 不是空格，属于**技术记号**（和 `ip_id` 同性质），**一个字都不许动**——
/// 把 `https:` 换成 `https：`，用户点不开链接。
fn to_progress_punctuation(msg: &str) -> String {
    msg.replace(": ", "：")
}

/// 汇总文案的**公共骨架**：计数部分与错误详情怎么渲染是分开的两件事。
///
/// - 计数部分（几个源、几条、跳过几个、超限几条）**两种口径完全一致**；
/// - 错误详情由 `render_error` 决定用哪种标点口径
///   （任务行半角 / 进度行全角）。
fn summarize_with<F>(report: &CollectReport, render_error: F) -> String
where
    F: Fn(&str) -> String,
{
    let mut s = format!(
        "处理 {} 个源，抓到 {} 条，新增 {} 条，更新 {} 条",
        report.sources, report.fetched, report.inserted, report.updated
    );
    if report.skipped > 0 {
        s.push_str(&format!("，跳过 {} 个停用的源", report.skipped));
    }
    if report.truncated > 0 {
        s.push_str(&format!("，{} 条超出单源上限未入库", report.truncated));
    }
    if !report.errors.is_empty() {
        // **口径必须与采集器的收尾文案一致**：那边数的是「出错的源」，
        // 这边也数「出错的源」——两边都拿 `failed_sources`，
        // 否则用户会看到「有 2 个源出错」紧跟着「3 处出错」两个对不上的数字。
        if report.failed_sources > 0 {
            s.push_str(&format!("，{} 个源出错", report.failed_sources));
        }
        let system_errors = report.errors.len() as i64 - report.failed_sources;
        if system_errors > 0 {
            s.push_str(&format!("，另有 {system_errors} 处系统级问题"));
        }
        for msg in report.errors.iter().take(3) {
            s.push_str(&format!("；{}", render_error(msg)));
        }
        if report.errors.len() > 3 {
            s.push_str(&format!("；其余 {} 条错误未列出", report.errors.len() - 3));
        }
    }
    s
}

/// 列出全部采集源。
#[tauri::command]
pub async fn list_sources(state: tauri::State<'_, AppState>) -> Result<Vec<SourceConfig>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || source_config::list(&pool))
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取采集源列表", &e))?
}

/// 新建或更新采集源，返回**落库后**的那份。
///
/// **收的是 `SourceConfigInput` 而不是 `SourceConfig`**：
/// 前端编辑表单常常只发 `{ id, name, url }`——
/// 若按「实体」反序列化，缺的字段会被**默默重置成默认值**
/// （`enabled` 变回 `true`、`weight` 变回 `1.0`）。
/// 输入类型的 `Option` 表达「没传 = 不改它」。
#[tauri::command]
pub async fn save_source(
    state: tauri::State<'_, AppState>,
    source: SourceConfigInput,
) -> Result<SourceConfig, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || source_config::save_input(&pool, &source))
        .await
        .map_err(|e| crate::error::blocked_task_failed("保存采集源", &e))?
}

/// 删除采集源。源下还有素材时拒绝。
#[tauri::command]
pub async fn delete_source(
    state: tauri::State<'_, AppState>,
    id: i64,
) -> Result<(), String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || source_config::delete(&pool, id))
        .await
        .map_err(|e| crate::error::blocked_task_failed("删除采集源", &e))?
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    use crate::models::IpProfile;

    /// 造一份报告（只填关心的字段，其余留默认）。
    fn report() -> CollectReport {
        CollectReport::default()
    }

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造一个**没迁移过**的连接池：里面一张表都没有。
    ///
    /// 用来制造「写库真的失败一次」的 SQLite 错误——
    /// `task_run::finish` 会撞 "no such table: task_run"。
    ///
    /// **不写任何 SQL**：命令层不写 SQL（SQL 只在 `domain/<entity>.rs`），
    /// 测试也不例外——空库是靠「不迁移」得到的，不是靠 `DROP TABLE`。
    fn unmigrated_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let manager = r2d2_sqlite::SqliteConnectionManager::file(dir.path().join("empty.db"));
        let pool = r2d2::Pool::builder()
            .max_size(4)
            .build(manager)
            .expect("建连接池");
        (dir, pool)
    }

    /// 建一条人设，返回它的 id。
    ///
    /// 走 `domain::ip_profile::save` 而不是裸 SQL——命令层不写 SQL
    /// （SQL 只在 `domain/<entity>.rs`），测试也不例外。
    fn seed_ip(pool: &DbPool) -> i64 {
        let p = IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "人设".into(),
            ..Default::default()
        };
        ip_profile::save(pool, &p).expect("建人设").id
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

    /// 正常报告：四个计数都要出现在文案里。
    ///
    /// 这条守的是「用户看得懂发生了什么」——只报一个总数的话，
    /// 用户分不清「抓到但没入库」和「压根没抓到」。
    #[test]
    fn summarize_reports_the_four_counters() {
        let mut r = report();
        r.sources = 3;
        r.fetched = 120;
        r.inserted = 100;
        r.updated = 20;
        let s = summarize(&r);
        assert!(s.contains("3 个源"), "应说明处理了几个源，实际: {s}");
        assert!(s.contains("120 条"), "应说明抓到多少条，实际: {s}");
        assert!(s.contains("新增 100 条"), "应说明新增多少条，实际: {s}");
        assert!(s.contains("更新 20 条"), "应说明更新多少条，实际: {s}");
    }

    /// `skipped > 0` 才提「跳过」；`skipped == 0` 时**一个字都不许提**。
    ///
    /// 反过来（跳过 0 个源却说「跳过 0 个停用的源」）会让人以为
    /// 「有源没采到」，是误导。
    #[test]
    fn summarize_mentions_skipped_only_when_there_are_skipped_sources() {
        let mut r = report();
        r.sources = 5;
        r.skipped = 2;
        let s = summarize(&r);
        assert!(s.contains("跳过 2 个停用的源"), "实际: {s}");

        let mut r0 = report();
        r0.sources = 5;
        r0.skipped = 0;
        let s0 = summarize(&r0);
        assert!(!s0.contains("跳过"), "没有源被跳过时不该提「跳过」，实际: {s0}");
    }

    /// `truncated > 0` 才提「超出单源上限未入库」；为 0 时不许提。
    ///
    /// 这条很重要：用户看到「抓到 300 条，新增 50 条」会以为丢了 250 条，
    /// 必须明确告诉他那 250 条是被上限砍掉的。
    ///
    /// **样本刻意做成 `fetched - inserted != truncated`**：
    /// 源 A 抓到 60 条、其中 50 条已存在（所以 `updated = 50`、`inserted = 0`），
    /// 上限砍掉 10 条 → 真的被砍掉的是 **10 条**。
    /// 若实现改成拿 `fetched - inserted`（= 60）来算，就会说「60 条超出上限」，
    /// 让用户以为丢了 60 条——而这 50 条其实是被**更新**了，不是被砍掉。
    #[test]
    fn summarize_mentions_truncated_only_when_entries_were_cut() {
        let mut r = report();
        r.fetched = 60;
        r.inserted = 0;
        r.updated = 50;
        r.truncated = 10;
        let s = summarize(&r);
        assert!(s.contains("10 条超出单源上限未入库"), "实际: {s}");
        assert!(
            !s.contains("60 条超出单源上限未入库"),
            "被砍的是 10 条不是 60 条，实际: {s}"
        );

        let mut r0 = report();
        r0.fetched = 50;
        r0.inserted = 50;
        r0.truncated = 0;
        let s0 = summarize(&r0);
        assert!(
            !s0.contains("超出单源上限"),
            "没砍条数时不该提上限，实际: {s0}"
        );
    }

    /// **出错的源**与**系统级问题**必须分开报，且与采集器的收尾文案同口径。
    ///
    /// `errors` 里混着源级错误（某个源抓不到）与系统级错误
    /// （读源列表失败、撞总时长上限），所以「N 个源出错」只能数
    /// `failed_sources`，不能数 `errors.len()`——
    /// 否则用户会看到「2 个源出错」紧跟着「3 处出错」两个对不上的数字。
    #[test]
    fn summarize_counts_failed_sources_and_system_errors_separately() {
        let mut r = report();
        r.sources = 2;
        r.failed_sources = 2;
        r.errors = vec![
            "源A: 连接超时".to_string(),
            "源B: 返回状态码 404".to_string(),
            "读取采集源失败: 数据库正忙".to_string(),
        ];
        let s = summarize(&r);
        assert!(s.contains("2 个源出错"), "应说清出错了几个源，实际: {s}");
        assert!(
            s.contains("1 处系统级问题"),
            "系统级问题要单独报，实际: {s}"
        );
        assert!(s.contains("源A: 连接超时"), "应带上错误原因，实际: {s}");
    }

    /// 超过 3 条错误时只列前 3 条，其余用「其余 N 条错误未列出」概括。
    ///
    /// 全列出来会让文案长到没法看；但一个数都不列的话用户得去翻日志。
    #[test]
    fn summarize_lists_first_three_errors_and_counts_the_rest() {
        let mut r = report();
        r.failed_sources = 5;
        r.errors = (1..=5)
            .map(|i| format!("错误{i}"))
            .collect::<Vec<String>>();
        let s = summarize(&r);
        assert!(s.contains("5 个源出错"), "实际: {s}");
        assert!(s.contains("错误1"), "应列出第 1 条，实际: {s}");
        assert!(s.contains("错误2"), "应列出第 2 条，实际: {s}");
        assert!(s.contains("错误3"), "应列出第 3 条，实际: {s}");
        assert!(!s.contains("错误4"), "第 4 条不该逐条列出，实际: {s}");
        assert!(
            s.contains("其余 2 条错误未列出"),
            "剩余的应概括成个数，实际: {s}"
        );
    }

    /// 恰好 3 条错误时**不该**出现「其余 N 条错误未列出」。
    ///
    /// `len > 3` 的判断一旦写成 `>= 3`，就会凭空多出「其余 0 条错误未列出」。
    ///
    /// 注意断言的是「其余」而不是「另有」——「另有 N 处系统级问题」是另一件事，
    /// 用的是另一个词。
    #[test]
    fn summarize_does_not_add_a_tail_note_for_exactly_three_errors() {
        let mut r = report();
        r.failed_sources = 3;
        r.errors = vec!["甲".to_string(), "乙".to_string(), "丙".to_string()];
        let s = summarize(&r);
        assert!(s.contains("3 个源出错"), "实际: {s}");
        assert!(
            !s.contains("其余"),
            "恰好 3 条时不该有「其余」，实际: {s}"
        );
        assert!(
            !s.contains("处系统级问题"),
            "3 条都是源级错误，不该报系统级问题，实际: {s}"
        );
    }

    /// 一条错误都没有时，文案里不该出现「出错」。
    #[test]
    fn summarize_stays_quiet_when_there_are_no_errors() {
        let r = report();
        let s = summarize(&r);
        assert!(!s.contains("出错"), "没有错误时不该提「出错」，实际: {s}");
    }

    /// `mark_task_running` 必须真的把任务标成「执行中」。
    ///
    /// 以前这一步的失败被 `let _ =` 吞掉：任务永远停在 queued，
    /// 而用户看到的终态进度却说「做完了」——两个真相互相矛盾。
    #[tokio::test]
    async fn mark_task_running_marks_the_task_as_running() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");

        mark_task_running(pool.clone(), t.id).await.expect("标记执行中");

        let row = task_row(&pool, t.id);
        assert_eq!(row.status, task_run::STATUS_RUNNING, "任务应处于执行中");
        assert!(row.attempt >= 1, "应记录尝试次数，实际: {}", row.attempt);
        assert!(row.started_at.is_some(), "执行中的任务应有开始时间");
        assert!(row.ended_at.is_none(), "还没结束，不该有结束时间");
    }

    /// 没有错误时，任务必须被写成「成功」，且终态进度 `done = true`。
    #[tokio::test]
    async fn finish_collect_job_writes_success_when_there_are_no_errors() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        finish_collect_job(pool.clone(), t.id, &CollectReport::default(), sink).await;

        let row = task_row(&pool, t.id);
        assert_eq!(row.status, task_run::STATUS_SUCCESS, "没有错误应记成功");
        assert!(row.ended_at.is_some(), "结束的任务应有结束时间");

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert!(last.done, "最后一条进度必须是终态（done = true）");
        assert_eq!(last.pct, 100, "终态进度应是 100%");
    }

    /// 有错误时，任务必须被写成「失败」，且文案里说得出「出错」。
    ///
    /// `failed_sources` 与 `errors` **必须配套**：`errors` 里的源级错误
    /// 一条就意味着有一个源没采成，所以 `failed_sources` 是 1。
    /// 两者的口径不一致正是这次要修的问题。
    #[tokio::test]
    async fn finish_collect_job_writes_failed_when_there_are_errors() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        let r = CollectReport {
            failed_sources: 1,
            errors: vec!["源A: 连接超时".to_string()],
            ..Default::default()
        };
        finish_collect_job(pool.clone(), t.id, &r, sink).await;

        let row = task_row(&pool, t.id);
        assert_eq!(row.status, task_run::STATUS_FAILED, "有错误应记失败");
        let msg = row.message.as_deref().expect("失败任务应有说明");
        assert!(msg.contains("出错"), "说明里要说清出错了，实际: {msg}");

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert!(last.done, "最后一条进度必须是终态（done = true）");
    }

    /// `run_collect_job` 在**一个源都没有**时要走完整个流程。
    ///
    /// 这条路径**不联网**（没有源可采）：标记执行中 → 采集 → 写任务结果 →
    /// 发终态进度。任务最终必须是「成功」，且终态进度必须 `done = true`。
    #[tokio::test]
    async fn run_collect_job_finishes_the_whole_flow_with_no_sources() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        run_collect_job(pool.clone(), ip_id, t.id, sink).await;

        let row = task_row(&pool, t.id);
        assert_eq!(row.status, task_run::STATUS_SUCCESS, "没出错应记成功");
        assert!(row.ended_at.is_some(), "结束的任务应有结束时间");

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert!(last.done, "最后一条进度必须是终态（done = true）");
        assert_eq!(last.pct, 100, "终态进度应是 100%");
    }

    /// 每一条进度都必须带**正确的任务 id**。
    ///
    /// 没有它就无法区分并发跑的两条采集流——同一个 `job` 可能对应多个任务，
    /// 前端只能靠它把进度事件路由到对应的任务。
    #[tokio::test]
    async fn every_progress_carries_the_task_id() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        run_collect_job(pool.clone(), ip_id, t.id, sink).await;

        let seen = seen.lock().expect("锁进度");
        assert!(!seen.is_empty(), "应至少发一条进度");
        for p in seen.iter() {
            assert_eq!(
                p.task_id, t.id,
                "进度事件必须带任务 id（task_id = {}），实际: {p:?}",
                t.id
            );
        }
    }

    /// 任务结果写不进库时，用户看到的话必须说清楚「结果没记上」，
    /// 而且**不能漏出 SQLite 的英文原文**。
    ///
    /// 做法：让写库真的失败一次——**用一张没迁移过的库**（里面根本没有
    /// `task_run` 表），于是 `task_run::finish` 会撞上真正的 SQLite 错误。
    ///
    /// **不在这里写 `DROP TABLE`**：命令层不写 SQL（SQL 只在
    /// `domain/<entity>.rs`），测试也不例外——空库是靠「不迁移」得到的。
    #[tokio::test]
    async fn finish_collect_job_reports_a_failed_write_in_chinese() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_COLLECT).expect("创建任务");

        // 一个**没迁移过**的库：写任务结果必然失败。
        let (_empty_dir, broken_pool) = unmigrated_pool();
        let (seen, sink) = progress_sink();

        finish_collect_job(broken_pool, task.id, &CollectReport::default(), sink).await;

        let msgs = seen.lock().expect("锁进度").clone();
        let last = msgs.last().expect("应该有一条终态进度");
        assert!(last.done, "最后一条应该是终态进度");
        assert!(
            last.msg.contains("任务结果未能写入数据库"),
            "用户应该被告知结果没记上，实际: {}",
            last.msg
        );
        assert!(
            !last.msg.contains("no such table") && !last.msg.contains("SQL"),
            "不该漏出 SQLite 英文原文，实际: {}",
            last.msg
        );
        // **进度文案的后缀里不许嵌错误详情**——
        // 错误文案用半角冒号、进度文案用全角，
        // 两者混在同一条消息里会看到一半一半的冒号。
        //
        // **现在可以钉整条消息了**：终态进度文案走的是**进度口径**的渲染
        // （`summarize_progress`），错误详情里的分句冒号**已经**被换成全角，
        // 所以整条消息里**不该再有半角「: 」**。
        // 以前钉不了整条，是因为错误详情原样进进度（半角）——
        // 那时只能退而求其次钉后缀；口径统一之后就不必了。
        //
        // 这条报告**没有错误**，所以整条消息里连一个分句冒号都没有——
        // 真正带错误详情的那条由
        // `the_terminal_progress_message_uses_progress_punctuation` 钉。
        assert!(
            !last.msg.contains(": "),
            "终态进度文案里不该有半角冒号（进度文案用全角），实际: {}",
            last.msg
        );
        let suffix = last.msg.rsplit_once('（').map(|(_, s)| s).unwrap_or("");
        assert_eq!(
            suffix, "任务结果未能写入数据库）",
            "进度文案的后缀不该嵌错误详情（错误文案用半角冒号、进度文案用全角，混在一起一条消息里两种冒号并存），实际: {}",
            last.msg
        );
    }

    /// **任务行半角、进度行全角**——两种口径**各自钉住**。
    ///
    /// **为什么要两种都钉**：它们是**故意**不同的（语境不同）：
    /// - **任务行**是**错误文案**（「哪里失败了、为什么」）→ 分句冒号**半角**；
    /// - **进度行**是**进度文案** → 分句冒号**全角**。
    ///
    /// 只钉一种的话，把另一种改掉没有测试会红——
    /// 而用户看到的是「前面全角、最后一条半角」的混排。
    ///
    /// **URL 里的冒号不许动**：`https://` 的冒号后面跟的是 `/` 不是空格，
    /// 属于**技术记号**（和 `ip_id` 同性质）——换成全角会让用户点不开链接。
    #[test]
    fn the_task_row_keeps_half_width_colons_and_the_progress_text_does_not() {
        let mut r = report();
        r.failed_sources = 1;
        r.errors = vec!["源A: 采集源返回状态码 404: https://example.com/feed.xml".to_string()];

        // 任务行：半角。
        let task_text = summarize(&r);
        assert!(
            task_text.contains(": "),
            "任务行是错误文案，分句冒号应是半角，实际: {task_text}"
        );
        assert!(
            task_text.contains("源A: 采集源返回状态码 404"),
            "任务行应保留错误详情原文，实际: {task_text}"
        );

        // 进度行：全角。
        let progress_text = summarize_progress(&r);
        assert!(
            !progress_text.contains(": "),
            "进度文案不该有半角冒号，实际: {progress_text}"
        );
        assert!(
            progress_text.contains("源A：采集源返回状态码 404"),
            "进度文案应把分句冒号换成全角，实际: {progress_text}"
        );
        assert!(
            progress_text.contains("https://example.com/feed.xml"),
            "URL 里的冒号是技术记号，不许被换成全角，实际: {progress_text}"
        );
        // **信息一个字都不许丢**。
        assert!(
            progress_text.contains("源A") && progress_text.contains("404"),
            "错误详情不许丢（终态进度是 S2 里唯一的诊断入口），实际: {progress_text}"
        );
        assert!(
            progress_text.contains("1 个源出错"),
            "应报出出错的源数，实际: {progress_text}"
        );
    }

    /// **终态进度文案**（用户屏幕上最后那一行）必须按**进度口径**渲染。
    ///
    /// 以前终态进度直接用 `summarize()` 的结果——那是**任务行**的口径
    /// （错误详情半角冒号）。于是用户看到的是：
    /// 「正在采集：源A」（全角）…… 最后一条「…；源A: 采集源返回状态码 404: https://…」（半角），
    /// **一条消息里两种冒号并存**。
    ///
    /// 这里钉的是**整条**终态进度文案：不含半角「: 」，
    /// 但**「源A」「404」「1 个源出错」一个都不许丢**——
    /// 任务列表要到 S3 才渲染，终态进度是 S2 里用户**唯一的诊断入口**。
    #[tokio::test]
    async fn the_terminal_progress_message_uses_progress_punctuation() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        let r = CollectReport {
            sources: 1,
            failed_sources: 1,
            errors: vec!["源A: 采集源返回状态码 404: https://example.com/feed.xml".to_string()],
            ..Default::default()
        };
        finish_collect_job(pool.clone(), t.id, &r, sink).await;

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert!(last.done, "最后一条进度必须是终态（done = true）");
        let msg = &last.msg;
        assert!(
            !msg.contains(": "),
            "终态进度文案里不该有半角冒号（进度文案用全角），实际: {msg}"
        );
        assert!(msg.contains("源A"), "信息不许丢：应指出是哪个源，实际: {msg}");
        assert!(msg.contains("404"), "信息不许丢：应说清状态码，实际: {msg}");
        assert!(msg.contains("1 个源出错"), "应报出出错源数，实际: {msg}");
        assert!(
            msg.contains("https://example.com/feed.xml"),
            "URL 里的冒号是技术记号，不许被换成全角，实际: {msg}"
        );

        // **任务行仍然是错误文案口径**：分句冒号保持半角，详情原文保留。
        let row = task_row(&pool, t.id);
        assert_eq!(row.status, task_run::STATUS_FAILED, "有错误应记失败");
        let row_msg = row.message.as_deref().expect("失败任务应有说明");
        assert!(
            row_msg.contains(": "),
            "任务行是错误文案，分句冒号应是半角，实际: {row_msg}"
        );
        assert!(
            row_msg.contains("源A: 采集源返回状态码 404: https://example.com/feed.xml"),
            "任务行应保留错误详情原文，实际: {row_msg}"
        );
    }

    /// **没有错误时，终态进度文案里不该有多余的分号。**
    ///
    /// 错误详情是用「；」串进汇总的——一条错误都没有时，
    /// 那个「；」不该出现（否则末尾挂着一个孤零零的分号）。
    #[tokio::test]
    async fn the_terminal_progress_message_has_no_stray_separator_without_errors() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        let r = CollectReport {
            sources: 2,
            fetched: 5,
            inserted: 5,
            ..Default::default()
        };
        finish_collect_job(pool.clone(), t.id, &r, sink).await;

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert!(last.done, "最后一条进度必须是终态（done = true）");
        assert!(
            !last.msg.contains("；"),
            "没有错误时不该有多余的分号，实际: {}",
            last.msg
        );
        assert!(
            last.msg.contains("处理 2 个源"),
            "计数部分仍应说清处理了几个源，实际: {}",
            last.msg
        );
    }

    /// **「写任务结果失败 → 再尽力标一次 failed」这条恢复路径必须真的走到。**
    ///
    /// 以前这条路径**零覆盖**：整块删掉，318 条 Rust 测试 + 63 条前端测试
    /// 照样全绿。原因是它**造不出来**——
    /// `task_run::finish` 与 `task_run::finish_if_not_finished` 的失败条件不同，
    /// 同一个池上「第一次写报 Err、第二次写真的改到了行」自然不可能发生。
    ///
    /// 现在「写任务结果」这一步是**可注入的**（见 `TaskResultWriter`）：
    /// 这里注入一个**必定失败**的写入口，而随后的「标 failed」走**真实**的库。
    ///
    /// **断言四件事**：
    /// 1. 任务行最终是 `failed`（不是永远停在 `running`）；
    /// 2. `ended_at` 非空；
    /// 3. `message` 以「任务结果未能写入数据库」开头；
    /// 4. **终态进度照样发出来了**（`done = true`）——写库失败不能让界面卡住。
    #[tokio::test]
    async fn a_failed_task_result_write_still_marks_the_task_failed() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let t = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let (seen, sink) = progress_sink();

        // 注入一个**必定失败**的写入口：写任务结果这一步失败，
        // 而随后的「标 failed」用的是**真实**的写入口（走同一个池）。
        let failing: TaskResultWriter = Arc::new(
            |_c: &DbConn, _task_id: i64, _status: &str, _message: &str| {
                Err("注入的失败：模拟写任务结果失败".to_string())
            },
        );

        finish_collect_job_with(
            pool.clone(),
            t.id,
            &CollectReport::default(),
            sink,
            failing,
        )
        .await;

        let row = task_row(&pool, t.id);
        assert_eq!(
            row.status,
            task_run::STATUS_FAILED,
            "写任务结果失败后，应尽力把任务标成失败（而不是永远停在 running）"
        );
        assert!(row.ended_at.is_some(), "失败的任务应有结束时间");
        let msg = row.message.as_deref().expect("失败任务应有说明");
        assert!(
            msg.starts_with("任务结果未能写入数据库"),
            "任务行应写明结果没记上，实际: {msg}"
        );

        let seen = seen.lock().expect("锁进度");
        let last = seen.last().expect("应至少发一条进度");
        assert!(
            last.done,
            "即使写库失败也必须发终态进度，否则前端进度条永远转圈"
        );
        assert!(
            last.msg.contains("任务结果未能写入数据库"),
            "终态进度也要告诉用户结果没记上，实际: {}",
            last.msg
        );
    }

    /// `JoinError` 的原文是英文的，**不许进用户可见文案**。
    #[tokio::test]
    async fn blocked_task_error_text_is_chinese() {
        // 造一个真实的 `JoinError`：让一个阻塞任务 panic。
        let e = tokio::spawn(async { panic!("boom") })
            .await
            .expect_err("panic 的任务应该返回 Err");
        let msg = crate::error::blocked_task_failed("读取素材列表", &e);
        assert!(msg.contains("读取素材列表"), "实际: {msg}");
        assert!(
            !msg.contains("panicked") && !msg.contains("boom"),
            "不该漏出英文原文，实际: {msg}"
        );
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
        let task = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        task_run::mark_running(&c, task.id).expect("标记运行");

        let (seen, sink) = progress_sink();

        run_guarded(pool.clone(), task.id, async { panic!("采集任务炸了") }, sink).await;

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
        let task = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        task_run::mark_running(&c, task.id).expect("标记运行");
        // 采集已经跑完，结果也已经写进库了。
        task_run::finish(&c, task.id, task_run::STATUS_SUCCESS, Some("采到 3 条")).expect("写成功");

        let (seen, sink) = progress_sink();
        // 最后那次进度发送里炸了。
        run_guarded(
            pool.clone(),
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

    /// 人设不存在时，**必须**用中文告诉用户「人设不存在」，而且**不能**启动采集。
    ///
    /// 这条守的是「预检真的有效果」：以前预检用的是 `ip_profile::get`，
    /// 它把「查无此行」与「数据库出错」都变成 `Err`，命令层一律报成
    /// 「人设不存在」——于是「数据库正忙」也被说成「人设没了」。
    /// 现在预检走 `ip_profile::exists`，**「不存在」与「数据库故障」分开**：
    /// 不存在 → 中文提示；数据库故障 → 数据库自己的中文错误，原样透出。
    #[tokio::test]
    async fn collect_refuses_to_start_when_the_persona_does_not_exist() {
        let (_dir, pool) = temp_pool();
        // 库里一个人设都没有——id = 1 一定不存在。
        let err = ensure_persona_exists(pool.clone(), 1)
            .await
            .expect_err("人设不存在时必须报错");
        assert!(
            err.contains("人设不存在"),
            "用户应该被告知人设不存在，实际: {err}"
        );
        assert!(
            !err.contains("no such table") && !err.contains("SQL"),
            "不该漏出 SQLite 英文原文，实际: {err}"
        );
    }

    /// 人设存在时，预检必须放行。
    ///
    /// 「存在性检查」一旦写反（永远返回 false / 永远返回 true），
    /// 采集要么永远起不来，要么永远拦不住不存在的人设——
    /// 这条把两个方向都钉住。
    #[tokio::test]
    async fn collect_starts_when_the_persona_exists() {
        let (_dir, pool) = temp_pool();
        let ip_id = seed_ip(&pool);
        ensure_persona_exists(pool.clone(), ip_id)
            .await
            .expect("人设存在时应放行");
    }

    /// 「数据库出故障」与「人设不存在」**必须**是两种不同的结果。
    ///
    /// 用一个**没迁移过**的库 → 存在性查询直接失败（不是「查无此行」）。
    /// 这时**不能**报「人设不存在」——那会把用户带偏（用户会去检查人设列表，
    /// 而真正的原因是数据库坏了）。
    ///
    /// **不在这里写 `DROP TABLE`**：命令层不写 SQL（SQL 只在
    /// `domain/<entity>.rs`），测试也不例外——空库是靠「不迁移」得到的。
    #[tokio::test]
    async fn a_database_failure_is_not_reported_as_a_missing_persona() {
        let (_dir, broken_pool) = unmigrated_pool();

        let err = ensure_persona_exists(broken_pool, 1)
            .await
            .expect_err("表没了，预检应该失败");
        assert!(
            !err.contains("人设不存在"),
            "数据库故障不该报成「人设不存在」，实际: {err}"
        );
        assert!(
            !err.contains("no such table") && !err.contains("SQL"),
            "不该漏出 SQLite 英文原文，实际: {err}"
        );
    }

    /// **同一个人设不能同时采两次**。
    ///
    /// 这条守的是「连点两次采集」：以前两个任务会一起跑，
    /// 白白翻倍的网络请求，还互相抢全局限速器的配额。
    ///
    /// **用专门的 id**（9001/9002/…）：这些用例在同一个进程里
    /// **并行**跑，共用一个全局集合——共用 id 会互相干扰。
    #[test]
    fn a_second_collect_for_the_same_persona_is_refused() {
        let _slot = acquire_collect_slot(9001).expect("第一次占用应成功");
        let err = acquire_collect_slot(9001).expect_err("同一个人设不该能同时采两次");
        assert!(
            err.contains("采集任务在运行"),
            "应说明已有一个任务在跑，实际: {err}"
        );
    }

    /// **不同的人设可以同时采**。
    ///
    /// 守卫挡的是「同一人设重复采」，不是「全局只能采一个」——
    /// 方向反了就会把用户完全堵死。
    #[test]
    fn different_personas_can_collect_at_the_same_time() {
        let _a = acquire_collect_slot(9002).expect("人设甲应成功");
        let _b = acquire_collect_slot(9003).expect("人设乙应成功");
    }

    /// **释放之后要能再占**。
    ///
    /// 释放靠 `Drop`——而 `Drop` 在**任务体 panic** 时也会跑（栈展开）。
    /// 这条不测 panic，只测「守卫析构后能重新占用」；
    /// 守的是「占用位不会泄漏」——
    /// 泄漏一次，这个人的采集就**永久**被挡住了。
    #[test]
    fn the_collect_slot_is_released_when_the_guard_is_dropped() {
        {
            let _slot = acquire_collect_slot(9004).expect("占用");
            assert!(
                acquire_collect_slot(9004).is_err(),
                "占用期间不该能再占"
            );
        }
        assert!(
            acquire_collect_slot(9004).is_ok(),
            "守卫析构后应能重新占用"
        );
    }

    /// **采集位必须活到后台任务结束**——
    /// 任务还在跑的时候，同一个人设不能开始第二次采集。
    ///
    /// 这条守的是「守卫有没有被搬进后台任务」这段**接线**：
    /// 命令 `collect_materials` 要 `AppHandle`，单测驱动不了，
    /// 所以这段接线由 `run_collect_guarded` 承担、由本条用例直接驱动。
    ///
    /// **为什么不能只用一个永不结束的 job**：还得保证后台任务**真的被 poll 过**
    /// ——否则「守卫提前释放」这个变异可能还没来得及发生，断言就绿了（假绿）。
    /// 所以这里用一个 `Notify` 等到任务体真的启动，再断言。
    #[tokio::test]
    async fn the_collect_slot_is_held_until_the_background_job_finishes() {
        let slot = acquire_collect_slot(9005).expect("占用");
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_COLLECT).expect("创建任务");
        let sink: ProgressSink = Arc::new(|_| {});

        // 任务体启动的信号 + 让任务体一直等下去的信号。
        let started = Arc::new(tokio::sync::Notify::new());
        let started2 = started.clone();
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel::<()>();

        let handle = tokio::spawn(run_collect_guarded(
            slot,
            pool.clone(),
            task.id,
            async move {
                started2.notify_one();
                let _ = finish_rx.await;
            },
            sink,
        ));

        // **必须等到任务体真的跑起来**：否则「提前释放」还没发生，断言会假绿。
        tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
            .await
            .expect("后台任务应在 5 秒内启动");

        assert!(
            acquire_collect_slot(9005).is_err(),
            "后台任务还在跑时，同一个人设不该能开始第二次采集"
        );

        // 让任务结束 → 守卫随函数结束被释放 → 能再占。
        let _ = finish_tx.send(());
        handle.await.expect("后台任务应正常结束");
        assert!(
            acquire_collect_slot(9005).is_ok(),
            "后台任务结束后，采集位必须被释放"
        );
    }
}
