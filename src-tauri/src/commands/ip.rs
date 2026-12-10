use crate::domain::ip_profile;
use crate::domain::prompt::{self, PromptOptions, PromptPreview};
use crate::models::IpProfile;
use crate::state::AppState;

/// 列出全部人设。
#[tauri::command]
pub async fn list_ips(state: tauri::State<'_, AppState>) -> Result<Vec<IpProfile>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || ip_profile::list(&pool))
        .await
        .map_err(|e| format!("读取人设列表任务失败: {e}"))?
}

/// 读取单个人设。
#[tauri::command]
pub async fn get_ip_profile(
    state: tauri::State<'_, AppState>,
    id: i64,
) -> Result<IpProfile, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || ip_profile::get(&pool, id))
        .await
        .map_err(|e| format!("读取人设任务失败: {e}"))?
}

/// 新建或更新人设。返回**落库后**的那份（含 id 与数据库填的时间戳）。
#[tauri::command]
pub async fn save_ip_profile(
    state: tauri::State<'_, AppState>,
    profile: IpProfile,
) -> Result<IpProfile, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || ip_profile::save(&pool, &profile))
        .await
        .map_err(|e| format!("保存人设任务失败: {e}"))?
}

/// 预览四段提示词。
///
/// 入参是**前端表单当前状态**——可以还没保存。
/// 这样「改一个字，右侧立刻变」不需要先落盘。
///
/// 纯函数（不碰数据库），所以不需要 `spawn_blocking`。
#[tauri::command]
pub fn preview_prompt(
    profile: IpProfile,
    directives: Option<String>,
) -> Result<PromptPreview, String> {
    Ok(prompt::build(
        &profile,
        &PromptOptions {
            directives: directives.as_deref(),
            topic: None,
            material_summary: None,
        },
    ))
}
