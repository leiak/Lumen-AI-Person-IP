use crate::domain::task_run;
use crate::models::TaskRun;
use crate::state::AppState;

/// 列出最近的任务记录。
#[tauri::command]
pub async fn list_task_runs(
    state: tauri::State<'_, AppState>,
    limit: Option<i64>,
) -> Result<Vec<TaskRun>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = crate::infra::db::conn(&pool).map_err(|e| e.to_string())?;
        task_run::list(&conn, limit)
    })
    .await
    .map_err(|e| format!("读取任务列表任务失败: {e}"))?
}
