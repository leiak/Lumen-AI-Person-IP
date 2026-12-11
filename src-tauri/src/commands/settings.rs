use crate::infra::config::Settings;
use crate::state::AppState;

/// 读取应用设置。API Key 不在此返回——它只在系统钥匙串里。
///
/// **async**：Tauri v2 里同步命令跑在**主线程**上。同文件的 `save_settings`/`ping`
/// 是 async，这里保持一致——下一个给本命令加数据库查询的人不会踩到
/// 「主线程上跑 rusqlite 阻塞调用」的坑（`infra/db.rs` 里明确警告过这一点）。
#[tauri::command]
pub async fn get_settings(state: tauri::State<'_, AppState>) -> Result<Settings, String> {
    state.settings()
}

/// 保存应用设置并落盘。
///
/// 写盘是阻塞操作，整个「写盘 + 更新内存」放进 `spawn_blocking`——
/// 直接在 async 命令里调 `std::fs::write` 会占住 tokio worker。
///
/// 返回**归一化后**的设置：用户填了非法值（如采集间隔 0）时，
/// 后端会夹到合法值，前端据此回显，避免界面显示 0 而实际按 2 秒跑。
#[tauri::command]
pub async fn save_settings(
    state: tauri::State<'_, AppState>,
    settings: Settings,
) -> Result<Settings, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.save_settings(settings))
        .await
        .map_err(|e| crate::error::blocked_task_failed("保存设置", &e))?
}

/// 健康检查：确认数据库连接可用，且**已应用的迁移集合 == 期望集合**。
#[tauri::command]
pub async fn ping(state: tauri::State<'_, AppState>) -> Result<String, String> {
    let db = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = crate::infra::db::conn(&db)?;
        let applied = crate::infra::db::applied_versions_sorted(&conn)?;
        let expected = crate::infra::db::expected_versions();
        if applied != expected {
            tracing::warn!("迁移版本不一致: 已应用 {applied:?}, 期望 {expected:?}");
            // 版本号集合不含本机路径，可以安全地展示给用户。
            let msg = if applied.len() < expected.len() {
                format!("数据库迁移版本不完整（已应用 {applied:?}，期望 {expected:?}）")
            } else if applied.len() > expected.len() {
                format!("数据库迁移版本超出预期（已应用 {applied:?}，期望 {expected:?}）")
            } else {
                format!("数据库迁移版本不匹配（已应用 {applied:?}，期望 {expected:?}）")
            };
            return Err(msg);
        }
        let version = applied.last().copied().unwrap_or(0);
        Ok::<String, String>(format!("ok, schema=v{version}"))
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("健康检查", &e))?
}
