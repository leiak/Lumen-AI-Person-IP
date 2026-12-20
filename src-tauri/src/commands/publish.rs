//! 发布相关的命令层。
//!
//! **三个命令**：
//! - `approve_article`：批准一篇文章（`draft → approved`）；
//! - `upsert_publish_record`：回填发布数据（**更新**不是追加），并把文章标成已发布；
//! - `list_publish_records`：列出某人设下的发布记录。
//!
//! **命令层只做编排**：校验在 domain（`domain::publish_record`），
//! 事务也在 domain（回填与改状态必须一起成功）。

use crate::domain::article;
use crate::domain::publish_record;
use crate::models::{Article, PublishRecord, PublishRecordInput, PublishRecordRow};
use crate::state::AppState;

/// 批准一篇文章。
///
/// **返回落库后那一份**：前端要拿新的 `status` 刷新界面——
/// 返回旧的等于界面显示「草稿」而库里已经是「已批准」。
#[tauri::command]
pub async fn approve_article(
    state: tauri::State<'_, AppState>,
    article_id: i64,
) -> Result<Article, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        article::approve(&c, article_id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("批准文章", &e))?
}

/// 回填发布数据。
///
/// **入参是一整个 `input` 对象**：它有 9 个字段，
/// 平铺成 9 个命令参数的话，参数名一改前端就传不对。
#[tauri::command]
pub async fn upsert_publish_record(
    state: tauri::State<'_, AppState>,
    input: PublishRecordInput,
) -> Result<PublishRecord, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || publish_record::upsert(&pool, &input))
        .await
        .map_err(|e| crate::error::blocked_task_failed("回填发布数据", &e))?
}

/// 列出某人设下的发布记录。
#[tauri::command]
pub async fn list_publish_records(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    limit: Option<i64>,
) -> Result<Vec<PublishRecordRow>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        publish_record::list(&c, ip_id, limit)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取发布记录", &e))?
}
