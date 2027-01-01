//! 看板相关的命令层。
//!
//! **一个命令**：读一屏看板数据。
//!
//! **看板不算额度**：它只查库，不调模型——
//! 额度是给模型请求用的，看板一次都不发。

use crate::domain::dashboard;
use crate::models::Dashboard;
use crate::state::AppState;

/// 读一屏看板数据。
///
/// **`period` 可选**：不传（或传空）就是**最近 30 天**。
///
/// **为什么默认 30 天而不是 7 天**：7 天是复盘的默认（看「刚发的那批」），
/// 看板要看趋势——7 天铺不出形状，30 天才看得出「哪几天在掉」。
///
/// **周期在命令层解析**：解析失败的用户输入**不该进到查库那一步**。
#[tauri::command]
pub async fn get_dashboard(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    period: Option<String>,
) -> Result<Dashboard, String> {
    let pool = state.db().clone();

    // **周期先解析**：用户填的周期不对，一个查询都不该发。
    let period_text = match period.as_deref() {
        Some(p) if !p.trim().is_empty() => p.trim().to_string(),
        _ => crate::domain::period::recent_period(30),
    };
    // **校验只有一份实现**（`domain::period::parse_period`）：
    // 抄一份会漂——校验规则一改，抄的那份就会放行坏文本。
    //
    // **文案里的「看板」两个字**：看板页不该弹出「复盘周期的格式不对」。
    let (start, end) = crate::domain::period::parse_period("看板", &period_text)?;

    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        dashboard::collect(&c, ip_id, start, end)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取看板数据", &e))?
}
