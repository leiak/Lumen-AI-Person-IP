pub mod commands;
pub mod infra;
pub mod models;
pub mod state;

use infra::config::SettingsStore;
use infra::db;
use state::AppState;
use std::path::PathBuf;
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // 单实例锁：用户双击两次 / 更新后重启窗口时，第二个进程聚焦已有窗口而不是再开一份。
        // 与 `infra/db.rs::migrate()` 的 BEGIN IMMEDIATE 一起构成并发首启的双重保险。
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            let _ = app.get_webview_window("main").map(|w| { let _ = w.set_focus(); });
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            // 日志：tracing-subscriber 必须装上，否则 infra 层的 tracing::warn!
            // （设置文件解析失败、读不动等）全部静默丢失，用户改了设置却不知道没生效。
            // 已知局限：release 包没有控制台（main.rs 设了 windows_subsystem），
            // 日志只在 dev 模式可见；落盘日志由 S9 的 infra/log 负责。
            // try_init 而非 init：init 在已有全局 subscriber 时会 panic。
            // 这里失败说明已经初始化过了，记一行即可。
            if let Err(e) = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .try_init()
            {
                tracing::debug!("日志 subscriber 已初始化过: {e}");
            }

            let data_dir: PathBuf = app.path().app_data_dir()?;
            let db_path = data_dir.join("ip.db");
            let pool = db::open(&db_path)?;
            let store = SettingsStore::new(data_dir.join("settings.json"));
            app.manage(AppState::new(pool, store));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::settings::get_settings,
            commands::settings::save_settings,
            commands::settings::ping,
        ])
        .run(tauri::generate_context!())
        .expect("启动 Tauri 应用失败");
}
