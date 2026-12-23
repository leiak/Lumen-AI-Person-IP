//! 评论相关的命令层。
//!
//! **四个命令**：
//! - `import_comments`：把粘贴的文本拆成一条条评论入库；
//! - `fetch_public_comments`：抓一个公开评论页并入库；
//! - `list_comments`：列出某条发布记录下的评论；
//! - `tag_comments`：用**轻量模型**给还没打标的评论批量打标。
//!
//! **命令层只做编排**：拆分在 `domain::comment_parse`、
//! 抽取在 `domain::comment_fetch`、打标在 `domain::comment_tag`、
//! 入库在 `domain::comment`。
//!
//! **抓取放在后端**：设计文档 §5.3 的合规约束
//! （单域名并发 1、两次请求间隔 ≥2s、不碰 robots 禁止的路径）
//! **只有在后端抓时才落得了地**——前端直接抓的话，那几条约束一条也管不住。

use std::sync::Arc;

use crate::commands::article::{BUDGET_USAGE_LABEL, JOB_GENERATE};
use crate::commands::job::{create_generate_task, mark_task_running, write_task_result};
use crate::commands::settings::api_key_for;
use crate::domain::task_run;
use crate::domain::{comment, comment_fetch, comment_parse, comment_tag};
use crate::infra::config::Settings;
use crate::infra::db::DbPool;
use crate::infra::llm::{OpenAiCompatClient, TextGenerator};
use crate::models::{Comment, CommentFetchResult, CommentImportResult, CommentTagResult};
use crate::state::AppState;

/// 把粘贴的评论文本导入某条发布记录。
///
/// **报的是「新增了几条」**：重复的评论**合并进已有那条**，不算新增——
/// 否则用户粘一遍同样的内容，就会看到「又导入了 20 条」，而库里一条也没多。
#[tauri::command]
pub async fn import_comments(
    state: tauri::State<'_, AppState>,
    record_id: i64,
    text: String,
) -> Result<CommentImportResult, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        let parsed = comment_parse::parse_pasted(&text);
        if parsed.is_empty() {
            return Err("粘贴的内容里没有评论".to_string());
        }
        comment::ensure_record(&c, record_id)?;
        // **新增 = 导入后 − 导入前**：不能拿「处理了几条」当「新增了几条」。
        let before = comment::count(&c, record_id)?;
        for one in &parsed {
            comment::insert_manual(&c, record_id, one)?;
        }
        let after = comment::count(&c, record_id)?;
        let imported = (after - before).max(0) as usize;
        Ok(CommentImportResult {
            parsed: parsed.len(),
            imported,
            duplicated: parsed.len().saturating_sub(imported),
        })
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("导入评论", &e))?
}

/// 抓一个公开评论页并入库。
///
/// **抓取是网络调用**：直接在命令里 `await`（`domain::comment_fetch::fetch`
/// 本身是 async 的），**不塞进 `spawn_blocking`**——
/// 那会把一次异步网络请求堵在阻塞线程上。
#[tauri::command]
pub async fn fetch_public_comments(
    state: tauri::State<'_, AppState>,
    record_id: i64,
    url: String,
    selector: Option<String>,
) -> Result<CommentFetchResult, String> {
    let pool = state.db().clone();

    // **先校验发布记录**：记录不在就别去访问那个页面——
    // 白白发一次网络请求（还要按合规约束等请求间隔），最后整条丢掉。
    tauri::async_runtime::spawn_blocking({
        let pool = pool.clone();
        move || {
            let c = crate::infra::db::conn(&pool)?;
            comment::ensure_record(&c, record_id)
        }
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("校验发布记录", &e))??;

    let extraction = comment_fetch::fetch(&url, selector.as_deref()).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        // **这里再查一次**：校验与抓取之间那条记录可能被删了。
        comment::ensure_record(&c, record_id)?;
        let before = comment::count(&c, record_id)?;
        for one in &extraction.comments {
            comment::insert_external(&c, record_id, &one.external_id, &one.content)?;
        }
        let after = comment::count(&c, record_id)?;
        let imported = (after - before).max(0) as usize;
        Ok(CommentFetchResult {
            fetched: extraction.comments.len(),
            imported,
            skipped: extraction.skipped,
            selector: extraction.matched,
        })
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("写入抓到的评论", &e))?
}

/// 列出某条发布记录下的评论。
#[tauri::command]
pub async fn list_comments(
    state: tauri::State<'_, AppState>,
    record_id: i64,
    limit: Option<i64>,
) -> Result<Vec<Comment>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        // **记录不在就说清楚**：回一个空数组的话，
        // 前端分不清「这条记录还没有评论」与「这条记录已经没了」。
        comment::ensure_record(&c, record_id)?;
        comment::list(&c, record_id, limit)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取评论", &e))?
}

/// 用**轻量模型**给还没打标的评论批量打标。
///
/// **一次只处理一批**（`comment_tag::BATCH_SIZE` 条）——
/// 剩下的留给下一次，用户可以再点一次。
///
/// **算进每日的模型调用上限**：与整篇生成、平台改写共用同一个计数桶。
///
/// **取舍**：闸门**先于**取批次——**额度从 `mark_task_running` 那一刻起就计了**，
/// 所以下面三种情况**一样占一次额度**：
/// - **没有待打标的评论**（压根没发请求）；
/// - **发布记录不存在**（额度已经计上了，才轮到查记录）；
/// - **模型连不上**（请求发出去了，但没拿到结果）。
/// 界面靠「还剩 0 条时按钮变灰」来避免用户踩到第一种；
/// 验收步骤「点两次打标、第二次报今日模型调用次数已达上限」也依赖这个顺序。
#[tauri::command]
pub async fn tag_comments(
    state: tauri::State<'_, AppState>,
    record_id: i64,
) -> Result<CommentTagResult, String> {
    let settings = state.settings()?;
    let pool = state.db().clone();

    // **先问单日闸门 + 建任务记录**：闸门数的是「今天发出去几次模型请求」，
    // 打标也是模型请求——不进去的话，用户点几次「打标」就把额度用光了。
    let task = create_generate_task(
        &pool,
        JOB_GENERATE,
        "创建打标任务",
        settings.max_calls_per_day as i64,
        BUDGET_USAGE_LABEL,
    )
    .await?;

    // **标记开始执行**：闸门数的是「今天**开始执行过**几次」——
    // `task_run` 的 `started_at` 由这一步写入，**不写就不计数**。
    // 少了这一步，打标每次都白嫖一次配额（任务行停在「排队中」，
    // `count_started_today` 看不见它）。
    //
    // **写失败只记日志、不上抛**：它不致命——
    // 后面的 `write_task_result` 用的 `task_run::finish` 是无守卫的 UPDATE，
    // 任务停在「排队中」也会被写成终态。
    // **但额度会白送一次**：写失败意味着 `started_at` 没写上，
    // 闸门数的是 `started_at`，这次调用就**不计入今天的额度**。
    if let Err(e) = mark_task_running(pool.clone(), task.id).await {
        tracing::error!(error = %e, "标记打标任务开始执行失败");
    }

    match tag_one_batch(&pool, &settings, record_id).await {
        Ok(out) => {
            if !write_task_result(&pool, task.id, task_run::STATUS_SUCCESS, "打标完成").await {
                tracing::error!(task_id = task.id, "打标任务的成功状态没写进任务表");
            }
            Ok(out)
        }
        Err(e) => {
            // **失败也要收尾**：任务行停在「排队中」的话，
            // 任务中心里会一直挂着一个跑不起来的任务。
            if !write_task_result(&pool, task.id, task_run::STATUS_FAILED, &e).await {
                tracing::error!(task_id = task.id, "打标任务的失败状态没写进任务表");
            }
            Err(e)
        }
    }
}

/// 打标的那一批（**命令层里的一个函数**，不是任务体）。
///
/// **名字不叫 `run_*_job`**：它不是后台任务，是一次命令调用里的一步。
async fn tag_one_batch(
    pool: &DbPool,
    settings: &Settings,
    record_id: i64,
) -> Result<CommentTagResult, String> {
    // **取出待打标的这一批**。
    let comments = tauri::async_runtime::spawn_blocking({
        let pool = pool.clone();
        move || {
            let c = crate::infra::db::conn(&pool)?;
            comment::ensure_record(&c, record_id)?;
            comment::list_untagged(&c, record_id, comment_tag::BATCH_SIZE as i64)
        }
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取待打标评论", &e))??;

    if comments.is_empty() {
        return Ok(CommentTagResult {
            tagged: 0,
            written: 0,
            remaining: 0,
        });
    }

    // **轻量模型**：打标是分类任务，用主模型是浪费。
    let cfg = settings.llm_light.clone();
    let generator: Arc<dyn TextGenerator> = Arc::new(OpenAiCompatClient::new(
        cfg.base_url.clone(),
        api_key_for(&cfg),
        cfg.timeout_secs,
    )?);
    let assignments = comment_tag::tag(
        generator.as_ref(),
        &comments,
        &cfg.model,
        cfg.temperature as f64,
        comment_tag::MAX_TOKENS,
    )
    .await?;

    // **写回标签 + 数还剩多少条没打标**。
    let (written, remaining) = tauri::async_runtime::spawn_blocking({
        let pool = pool.clone();
        move || {
            let c = crate::infra::db::conn(&pool)?;
            let written = comment::apply_tags(&c, &assignments)?;
            // **`count_untagged` 返回的是 i64**，这里要的是条数——转一下。
            let remaining = comment::count_untagged(&c, record_id)? as usize;
            Ok::<_, String>((written, remaining))
        }
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("写入评论标签", &e))??;

    Ok(CommentTagResult {
        tagged: comments.len(),
        written,
        remaining,
    })
}
