use crate::domain::task_run;
use crate::infra::db::conn;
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
        // `conn()` 返回的已经是中文 `String`，不用再 `map_err` 包一层。
        let c = conn(&pool)?;
        task_run::list(&c, limit)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取任务列表", &e))?
}
