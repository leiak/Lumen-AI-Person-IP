//! 提示词版本相关的命令层。
//!
//! **三个命令**：列版本、新建版本、启用版本。
//!
//! **命令层只做编排**：解析与落库在 `domain::prompt_version`。
//! **启用不删**：版本一旦启用过就留在库里——
//! 要「回滚」就得还能切回去，删掉就没有回滚可说了。

use crate::domain::prompt_version;
use crate::models::PromptVersion;
use crate::state::AppState;

/// 列出这个人设下的所有提示词版本（按 id 升序）。
#[tauri::command]
pub async fn list_prompt_versions(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
) -> Result<Vec<PromptVersion>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        prompt_version::list(&c, ip_id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取提示词版本", &e))?
}

/// 新建一个提示词版本。**不自动启用**——启用是另一件事，由人决定。
#[tauri::command]
pub async fn create_prompt_version(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    body: String,
    spec: Option<String>,
) -> Result<PromptVersion, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        prompt_version::create(&c, ip_id, &body, spec.as_deref())
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("新建提示词版本", &e))?
}

/// 启用一个提示词版本（同一个人设下，原来生效的那个自动失效）。
///
/// **这就是「回滚」**：启用一个旧版本，**它重新成为这个人设的生效版本**。
#[tauri::command]
pub async fn activate_prompt(
    state: tauri::State<'_, AppState>,
    id: i64,
) -> Result<PromptVersion, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        prompt_version::activate(&c, id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("启用提示词版本", &e))?
}
