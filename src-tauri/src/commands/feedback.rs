//! 复盘相关的命令层。
//!
//! **两个命令**：跑一次复盘、列已有的复盘摘要。
//!
//! **额度什么时候扣**：**统计之后、问模型之前**。
//! 「这个周期没有发布记录」是**查库就能知道**的事——
//! 不查模型就别扣额度，否则用户点几次「生成复盘」就把当天额度用光了。
//!
//! **与整篇生成、评论打标共用同一个计数桶**（`JOB_GENERATE`）：
//! 三者都是模型请求，都该算进「今天的模型调用次数」。

use std::sync::Arc;

use crate::commands::article::{BUDGET_USAGE_LABEL, JOB_GENERATE};
use crate::commands::job::{create_generate_task, mark_task_running, write_task_result};
use crate::commands::settings::api_key_for;
use crate::domain::{feedback, task_run};
use crate::infra::config::Settings;
use crate::infra::db::DbPool;
use crate::infra::llm::{ChunkSink, OpenAiCompatClient, TextGenerator};
use crate::models::FeedbackDigest;
use crate::state::AppState;

/// 跑一次复盘：把周期内的数据交给模型解读，结果存进库。
///
/// **用轻量模型**：复盘是归纳任务，用主模型是浪费。
#[tauri::command]
pub async fn build_digest(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    period: Option<String>,
) -> Result<FeedbackDigest, String> {
    let settings = state.settings()?;
    let pool = state.db().clone();

    // **周期先解析**：用户填的周期不对，一个模型请求都不该发。
    let period = match period.as_deref() {
        Some(p) if !p.trim().is_empty() => p.trim().to_string(),
        _ => feedback::default_period(),
    };
    let (start, end) = feedback::parse_period(&period)?;
    // **周期归一化**：写进提示词的与存进库的都用规范文本。
    let period = feedback::format_period(start, end);

    // **统计先查**：没有发布记录就**不扣额度**直接报错。
    let stats = tauri::async_runtime::spawn_blocking({
        let p = pool.clone();
        move || {
            let c = crate::infra::db::conn(&p)?;
            feedback::collect_stats(&c, ip_id, start, end)
        }
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("统计复盘数据", &e))??;

    if stats.published == 0 {
        return Err("这段时间里没有发布记录，先发布几篇再来复盘".to_string());
    }

    // **闸门 + 建任务记录**（顺序与整篇生成、评论打标一致）。
    let task = create_generate_task(
        &pool,
        JOB_GENERATE,
        "创建复盘任务",
        settings.max_calls_per_day as i64,
        BUDGET_USAGE_LABEL,
    )
    .await?;

    // **标记开始执行**：闸门数的是「今天**开始执行过**几次」——
    // `task_run` 的 `started_at` 由这一步写入，**不写就不计数**。
    // 少了这一步，复盘每次都白嫖一次配额（任务行停在「排队中」，
    // `count_started_today` 看不见它）。
    //
    // **写失败只记日志、不上抛**：它不致命——
    // 后面的 `write_task_result` 用的 `task_run::finish` 是无守卫的 UPDATE，
    // 任务停在「排队中」也会被写成终态。
    // **但额度会白送一次**：写失败意味着 `started_at` 没写上，
    // 闸门数的是 `started_at`，这次调用就**不计入今天的额度**。
    if let Err(e) = mark_task_running(pool.clone(), task.id).await {
        tracing::error!(error = %e, "标记复盘任务开始执行失败");
    }

    match run_digest(&pool, &settings, ip_id, &period, &stats).await {
        Ok(out) => {
            if !write_task_result(&pool, task.id, task_run::STATUS_SUCCESS, "复盘完成").await {
                tracing::error!(task_id = task.id, "复盘任务的成功状态没写进任务表");
            }
            Ok(out)
        }
        Err(e) => {
            // **失败也要收尾**：任务行停在「排队中」的话，
            // 任务中心里会一直挂着一个跑不起来的任务。
            if !write_task_result(&pool, task.id, task_run::STATUS_FAILED, &e).await {
                tracing::error!(task_id = task.id, "复盘任务的失败状态没写进任务表");
            }
            Err(e)
        }
    }
}

/// 列出这个人设下的复盘摘要（**按周期倒序**）。
#[tauri::command]
pub async fn list_digests(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    limit: Option<i64>,
) -> Result<Vec<FeedbackDigest>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        // **limit 的夹取在 domain 层**：`feedback::list` 自己夹到
        // `[1, MAX_LIMIT]`——SQLite 里 `LIMIT -1` 是「不限量」，
        // 前端传个负数就变成全表拉取。命令层不重复夹一遍：
        // 两处夹、夹法不一样时，又是一条静默的 bug。
        feedback::list(&c, ip_id, limit)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取复盘摘要", &e))?
}

/// 问一次模型，把解读写进库（**命令层里的一个函数**，不是任务体）。
///
/// **名字不叫 `run_*_job`**：它不是后台任务，是一次命令调用里的一步。
async fn run_digest(
    pool: &DbPool,
    settings: &Settings,
    ip_id: i64,
    period: &str,
    stats: &feedback::DigestStats,
) -> Result<FeedbackDigest, String> {
    // **轻量模型**：复盘是归纳任务，用主模型是浪费。
    let cfg = settings.llm_light.clone();
    let generator: Arc<dyn TextGenerator> = Arc::new(OpenAiCompatClient::new(
        cfg.base_url.clone(),
        api_key_for(&cfg),
        cfg.timeout_secs,
    )?);
    let req = feedback::build_request(
        stats,
        period,
        &cfg.model,
        cfg.temperature as f64,
        feedback::MAX_TOKENS,
    );
    // **不需要增量展示**：复盘的结果是一整段，攒起来最后取 JSON 就行。
    let sink: ChunkSink = Arc::new(|_chunk: &str| {});
    let text = generator.generate(req, sink).await?;
    let content = feedback::parse_content(&text)?;
    tauri::async_runtime::spawn_blocking({
        let p = pool.clone();
        let period = period.to_string();
        move || {
            let c = crate::infra::db::conn(&p)?;
            feedback::save(&c, ip_id, &period, &content)
        }
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("写入复盘摘要", &e))?
}
