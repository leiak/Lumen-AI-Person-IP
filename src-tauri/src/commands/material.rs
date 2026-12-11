use tauri::Emitter;

use crate::domain::{collector, material, source_config, task_run};
use crate::infra::db::conn;
use crate::models::{CollectReport, Material, Progress, SourceConfig, TaskRun};
use crate::state::AppState;

/// 进度事件名。前后端共用。
pub const PROGRESS_EVENT: &str = "task://progress";

/// 采集任务名。
const JOB_COLLECT: &str = "collect_materials";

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
    .map_err(|e| format!("读取素材列表任务失败: {e}"))?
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
    .map_err(|e| format!("录入素材任务失败: {e}"))?
}

/// 触发一次采集。**立刻返回**任务记录，实际抓取在后台跑。
#[tauri::command]
pub async fn collect_materials(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    ip_id: i64,
) -> Result<TaskRun, String> {
    let pool = state.db().clone();

    // 先落一条 queued 任务记录——前端马上就能看到「任务已创建」。
    let task = tauri::async_runtime::spawn_blocking(move || {
        let c = conn(&pool).map_err(|e| e.to_string())?;
        task_run::start(&c, JOB_COLLECT)
    })
    .await
    .map_err(|e| format!("创建采集任务失败: {e}"))??;

    let work_pool = state.db().clone();
    let task_id = task.id;

    tauri::async_runtime::spawn(async move {
        // 标记开始执行
        let _ = tauri::async_runtime::spawn_blocking({
            let p = work_pool.clone();
            move || {
                let c = conn(&p).map_err(|e| e.to_string())?;
                task_run::mark_running(&c, task_id)
            }
        })
        .await;

        let emit_app = app.clone();
        let report: CollectReport = collector::collect_all(work_pool.clone(), ip_id, move |pct, msg| {
            let _ = emit_app.emit(
                PROGRESS_EVENT,
                Progress {
                    job: JOB_COLLECT.to_string(),
                    pct,
                    msg: msg.to_string(),
                    done: false,
                },
            );
        })
        .await;

        // 收尾：写任务结果，发最后一条 done = true 的进度
        let message = summarize(&report);
        let status = if report.errors.is_empty() {
            task_run::STATUS_SUCCESS
        } else {
            task_run::STATUS_FAILED
        };
        let _ = tauri::async_runtime::spawn_blocking({
            let p = work_pool.clone();
            let m = message.clone();
            move || {
                let c = conn(&p).map_err(|e| e.to_string())?;
                task_run::finish(&c, task_id, status, Some(&m))
            }
        })
        .await;

        let _ = app.emit(
            PROGRESS_EVENT,
            Progress {
                job: JOB_COLLECT.to_string(),
                pct: 100,
                msg: message,
                done: true,
            },
        );
    });

    Ok(task)
}

/// 把采集报告压成一句话。
///
/// **「出错」的口径**：`report.errors` 里混着**源级**错误（某个源抓不到）
/// 与**非源级**错误（读源列表失败、撞上总时长上限），
/// 所以不能说「N 个源出错」——那会把系统级问题说成源的问题。
/// 一律说「N 处出错」，并把前几条原因带上（只报个数的话用户得再去翻日志）。
///
/// **被上限砍掉的条数也要报**：否则用户看到「抓到 300 条，新增 50 条」，
/// 会以为另外 250 条丢了。
fn summarize(report: &CollectReport) -> String {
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
        s.push_str(&format!("，{} 处出错", report.errors.len()));
        for e in report.errors.iter().take(3) {
            s.push_str(&format!("；{e}"));
        }
        if report.errors.len() > 3 {
            s.push_str(&format!("；另有 {} 条", report.errors.len() - 3));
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
        .map_err(|e| format!("读取采集源列表任务失败: {e}"))?
}

/// 新建或更新采集源，返回**落库后**的那份。
#[tauri::command]
pub async fn save_source(
    state: tauri::State<'_, AppState>,
    source: SourceConfig,
) -> Result<SourceConfig, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || source_config::save(&pool, &source))
        .await
        .map_err(|e| format!("保存采集源任务失败: {e}"))?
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
        .map_err(|e| format!("删除采集源任务失败: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一份报告（只填关心的字段，其余留默认）。
    fn report() -> CollectReport {
        CollectReport::default()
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
    #[test]
    fn summarize_mentions_truncated_only_when_entries_were_cut() {
        let mut r = report();
        r.fetched = 60;
        r.inserted = 50;
        r.truncated = 10;
        let s = summarize(&r);
        assert!(s.contains("超出单源上限未入库"), "实际: {s}");
        assert!(s.contains("10 条"), "应说明砍掉多少条，实际: {s}");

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

    /// 出错要说「N **处**出错」，**不是**「N 个源出错」。
    ///
    /// `errors` 里混着非源级错误（读源列表失败、撞总时长上限），
    /// 说成「个源出错」会把系统级问题说成源的问题。
    #[test]
    fn summarize_counts_errors_as_places_not_sources() {
        let mut r = report();
        r.sources = 2;
        r.errors = vec!["源A：连接超时".to_string()];
        let s = summarize(&r);
        assert!(s.contains("1 处出错"), "应说「处」，实际: {s}");
        assert!(
            !s.contains("个源出错"),
            "不该说「个源出错」——errors 里混着非源级错误，实际: {s}"
        );
        assert!(s.contains("源A：连接超时"), "应带上错误原因，实际: {s}");
    }

    /// 超过 3 条错误时只列前 3 条，其余用「另有 N 条」概括。
    ///
    /// 全列出来会让文案长到没法看；但一个数都不列的话用户得去翻日志。
    #[test]
    fn summarize_lists_first_three_errors_and_counts_the_rest() {
        let mut r = report();
        r.errors = (1..=5)
            .map(|i| format!("错误{i}"))
            .collect::<Vec<String>>();
        let s = summarize(&r);
        assert!(s.contains("5 处出错"), "实际: {s}");
        assert!(s.contains("错误1"), "应列出第 1 条，实际: {s}");
        assert!(s.contains("错误2"), "应列出第 2 条，实际: {s}");
        assert!(s.contains("错误3"), "应列出第 3 条，实际: {s}");
        assert!(!s.contains("错误4"), "第 4 条不该逐条列出，实际: {s}");
        assert!(s.contains("另有 2 条"), "剩余的应概括成个数，实际: {s}");
    }

    /// 恰好 3 条错误时**不该**出现「另有 N 条」。
    ///
    /// `len > 3` 的判断一旦写成 `>= 3`，就会凭空多出「另有 0 条」。
    #[test]
    fn summarize_does_not_add_a_tail_note_for_exactly_three_errors() {
        let mut r = report();
        r.errors = vec!["甲".to_string(), "乙".to_string(), "丙".to_string()];
        let s = summarize(&r);
        assert!(s.contains("3 处出错"), "实际: {s}");
        assert!(!s.contains("另有"), "恰好 3 条时不该有「另有」，实际: {s}");
    }

    /// 一条错误都没有时，文案里不该出现「出错」。
    #[test]
    fn summarize_stays_quiet_when_there_are_no_errors() {
        let r = report();
        let s = summarize(&r);
        assert!(!s.contains("出错"), "没有错误时不该提「出错」，实际: {s}");
    }
}
