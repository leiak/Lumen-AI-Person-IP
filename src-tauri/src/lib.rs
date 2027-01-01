pub mod commands;
pub mod domain;
pub mod error;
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
        // 这里刻意**不装**文件系统插件：S0–S1 没有任何代码需要文件读写，
        // 而它的 `remove` 对目录走 `std::fs::remove_dir_all`（递归删除）。
        // 配合曾经存在的「appdata 写权限」（scope `$APPDATA/*` 恰好匹配
        // 应用自己的 `app_data_dir()` 一级），webview 里一行
        // `invoke('plugin:fs|remove', { path: '$APPDATA/com.lumen.personip' })`
        // 就能把 ip.db / settings.json 连同整个数据目录删掉。
        // 将来真要用文件读写（S3 导入草稿 / S5 导出清单 / S9 备份）再加回来，
        // 且 scope 必须收窄到具体子目录，**绝不能包含数据目录本身**。
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            // 日志：tracing-subscriber 必须装上，否则 infra 层的 tracing::warn!
            // （设置文件解析失败、读不动等）全部静默丢失，用户改了设置却不知道没生效。
            // 已知局限：release 包没有控制台（main.rs 设了 windows_subsystem），
            // 日志只在 dev 模式可见；落盘日志由 S9 的 infra/log 负责。
            // try_init 而非 init：init 在已有全局 subscriber 时会 panic。
            // 这里失败说明已经初始化过了，记一行即可。
            // **级别是 `warn!` 不是 `debug!`**：subscriber 钉在 `Level::INFO`，
            // `debug!` 的事件**一行都出不来**——「记一行即可」就成了空话。
            if let Err(e) = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .try_init()
            {
                tracing::warn!("日志 subscriber 已初始化过: {e}");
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
            commands::settings::set_api_key,
            commands::settings::has_api_key,
            commands::settings::delete_api_key,
            commands::ip::list_ips,
            commands::ip::get_ip_profile,
            commands::ip::save_ip_profile,
            commands::ip::preview_prompt,
            commands::prompt::list_prompt_versions,
            commands::prompt::create_prompt_version,
            commands::prompt::activate_prompt,
            commands::feedback::build_digest,
            commands::feedback::list_digests,
            commands::dashboard::get_dashboard,
            commands::material::list_materials,
            commands::material::add_material,
            commands::material::collect_materials,
            commands::material::list_sources,
            commands::material::save_source,
            commands::material::delete_source,
            commands::task::list_task_runs,
            commands::article::generate_article,
            commands::article::regenerate_section,
            commands::article::cancel_generate,
            commands::article::list_articles,
            commands::article::get_article,
            commands::article::save_draft,
            commands::rewrite::rewrite_article,
            commands::rewrite::get_variants,
            commands::rewrite::export_article,
            commands::rewrite::copy_to_clipboard,
            commands::publish::approve_article,
            commands::publish::upsert_publish_record,
            commands::publish::list_publish_records,
            commands::comment::import_comments,
            commands::comment::fetch_public_comments,
            commands::comment::list_comments,
            commands::comment::tag_comments,
        ])
        .run(tauri::generate_context!())
        .expect("启动 Tauri 应用失败");
}
