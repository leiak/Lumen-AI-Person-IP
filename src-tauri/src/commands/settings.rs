use crate::infra::config::Settings;
use crate::state::AppState;

/// 读取应用设置。API Key 不在此返回——它只在系统钥匙串里。
#[tauri::command]
pub fn get_settings(state: tauri::State<'_, AppState>) -> Result<Settings, String> {
    Ok(state.settings())
}

/// 保存应用设置并落盘。
///
/// 文件写入是阻塞操作，放进 `spawn_blocking`——直接在 async 命令里调
/// `std::fs::write` 会占住 tokio worker。
#[tauri::command]
pub async fn save_settings(
    state: tauri::State<'_, AppState>,
    settings: Settings,
) -> Result<(), String> {
    let store = state.settings_store.clone();
    let normalized = tauri::async_runtime::spawn_blocking(move || store.save(&settings))
        .await
        .map_err(|e| format!("保存设置任务失败: {e}"))??;
    state.replace_settings(normalized)
}

/// 健康检查：确认数据库连接可用且迁移已应用。
#[tauri::command]
pub async fn ping(state: tauri::State<'_, AppState>) -> Result<String, String> {
    let db = state.db.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = crate::infra::db::conn(&db)?;
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_version", [], |r| r.get(0))
            .map_err(|e| format!("查询迁移版本失败: {e}"))?;
        Ok::<String, String>(format!("ok, migrations={n}"))
    })
    .await
    .map_err(|e| format!("健康检查任务失败: {e}"))?
}
