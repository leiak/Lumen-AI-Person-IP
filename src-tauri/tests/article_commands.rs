//! 文章命令的 IPC 契约测试（走 Tauri 的 mock runtime）。
//!
//! 参照 `tests/material_commands.rs`：这里证明「从 webview 发出的 invoke
//! 能真的跑通」——命令名、参数键（`{ ipId }` / `{ contentMd }`）、
//! serde 的 camelCase 命名、返回结构。
//!
//! **注意**：`generate_article` / `regenerate_section` 不在这里。
//! 它们带 `tauri::AppHandle` 参数，而 `AppHandle<Wry>` 没有实现
//! `CommandArg<'_, MockRuntime>`——注册进 mock 的 `generate_handler!`
//! 会**编译报错**。

use ip_desk_lib::commands::article;
use ip_desk_lib::domain::{generate, ip_profile, task_run};
use ip_desk_lib::infra::config::SettingsStore;
use ip_desk_lib::infra::db;
use ip_desk_lib::models::{Article, IpProfile};
use ip_desk_lib::state::AppState;
use serde_json::{Value, json};
use std::path::Path;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindowBuilder};

/// 造一个带真实 SQLite 的 mock 应用。
fn mock_app(dir: &Path) -> tauri::App<MockRuntime> {
    let pool = db::open(&dir.join("ip.db")).expect("打开数据库");
    let store = SettingsStore::new(dir.join("settings.json"));
    let app = mock_builder()
        .manage(AppState::new(pool, store))
        .invoke_handler(tauri::generate_handler![
            article::list_articles,
            article::get_article,
            article::save_draft,
            article::cancel_generate,
        ])
        .build(mock_context(noop_assets()))
        .expect("构建 mock 应用");
    WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("创建主窗口");
    app
}

/// 发一条 invoke，返回 JSON 结果（成功是 Ok，失败是 Err）。
fn invoke(app: &tauri::App<MockRuntime>, cmd: &str, body: Value) -> Result<Value, Value> {
    let webview = app.get_webview_window("main").expect("取主窗口");
    get_ipc_response(
        &webview,
        InvokeRequest {
            cmd: cmd.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: "http://tauri.localhost".parse().unwrap(),
            body: InvokeBody::Json(body),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
    .map(|body| body.deserialize::<Value>().expect("响应应是合法 JSON"))
}

/// 建人设并落一篇草稿，返回（人设、文章）。
///
/// **走 domain 层建数据**：不直接写 SQL——SQL 只该出现在 `domain/<entity>.rs`。
fn seed_article(app: &tauri::App<MockRuntime>) -> (IpProfile, Article) {
    let pool = app.state::<AppState>().db().clone();
    let profile = ip_profile::save(
        &pool,
        &IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            catchphrases: Some("一起交流".into()),
            ..Default::default()
        },
    )
    .expect("建人设");
    let content = "小步快跑。\n### 一、甲\n### 二、乙\n### 三、丙\n欢迎留言，一起交流！\n";
    let c = db::conn(&pool).expect("取连接");
    let (article, _report) =
        generate::store_generated(&c, &profile, None, "幂等设计三问", content, &[]).expect("落库");
    (profile, article)
}

/// **参数名必须是 camelCase**：传 `ip_id` 必须失败。
///
/// 这条测试钉的是「tauri-macros 的 `argument_case = ArgumentCase::Camel`」
/// 这条约定。哪天有人改了 `argument_case`，或者前端把 `ipId` 写成 `ip_id`，
/// 这条会红——而没有它，两边会各自绿到真机才炸。
#[test]
fn list_articles_over_ipc_reads_the_camel_case_ip_id() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let (profile, article) = seed_article(&app);

    let ok = invoke(&app, "list_articles", json!({ "ipId": profile.id }))
        .expect("camelCase 应成功");
    let arr = ok.as_array().expect("应返回数组");
    assert_eq!(arr.len(), 1, "刚落的文章该在列表里");
    assert_eq!(arr[0]["id"], article.id);

    let err = invoke(&app, "list_articles", json!({ "ip_id": profile.id }))
        .expect_err("snake_case 的 ip_id 必须被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("ipId"),
        "错误信息应点名期望的键名 ipId，实际: {msg}"
    );
}

/// **`save_draft` 的正文参数名是 `contentMd`**。
///
/// Rust 侧是 `content_md`，前端发的是 `contentMd`——
/// 中间少一次转换就意味着前端永远存不进去正文。
#[test]
fn save_draft_over_ipc_uses_the_camel_case_content_md() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let (_profile, article) = seed_article(&app);

    let body = "小步快跑。\n### 一、甲\n### 二、乙\n### 三、丙\n欢迎留言，一起交流！\n";
    let saved = invoke(
        &app,
        "save_draft",
        json!({ "id": article.id, "title": "新标题", "contentMd": body }),
    )
    .expect("camelCase 应成功");
    assert_eq!(saved["title"], "新标题");
    assert_eq!(saved["contentMd"], body);

    let err = invoke(
        &app,
        "save_draft",
        json!({ "id": article.id, "title": "新标题", "content_md": body }),
    )
    .expect_err("snake_case 的 content_md 必须被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("contentMd"),
        "错误信息应点名期望的键名 contentMd，实际: {msg}"
    );
}

/// **返回体的字段名也必须是 camelCase**。
///
/// 前端 `types/models.ts` 与后端**一一对应**：
/// `contentMd` / `qualityNote` / `contentWords` / `simScore`。
/// 后端一旦改成 snake_case，前端的字段就全是 `undefined`——
/// 而且界面**不会报错**，只是内容悄悄变空。
#[test]
fn get_article_over_ipc_returns_camel_case_fields() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let (_profile, article) = seed_article(&app);

    let got = invoke(&app, "get_article", json!({ "id": article.id })).expect("get_article 应成功");
    assert_eq!(got["id"], article.id);
    assert_eq!(got["ipId"], article.ip_id);
    assert!(got["contentMd"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(got["qualityNote"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(got["contentWords"].as_i64().is_some());
    // 没比过时是 **null**，不是 0——「没比过」与「打了 0 分」要分得开。
    assert!(
        got["simScore"].is_null(),
        "没比过的相似度应是 null，实际: {}",
        got["simScore"]
    );
}

/// **取消任务的参数名是 `taskId`**。
///
/// **必须先种一条真任务**：命令拿到 `task_id` 之后**先读任务行**，
/// 读不到就拒绝（「用户点错了一个任务」）——那是业务校验，
/// 不是参数名的锅。所以这里先建一条 `running` 的任务再取消它。
#[test]
fn cancel_generate_over_ipc_uses_the_camel_case_task_id() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let pool = app.state::<AppState>().db().clone();
    let c = db::conn(&pool).expect("取连接");
    let t = task_run::start(&c, "generate_article").expect("创建任务");
    task_run::mark_running(&c, t.id).expect("标记运行");

    invoke(&app, "cancel_generate", json!({ "taskId": t.id })).expect("camelCase 应成功");

    let err = invoke(&app, "cancel_generate", json!({ "task_id": t.id }))
        .expect_err("snake_case 的 task_id 必须被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("taskId"),
        "错误信息应点名期望的键名 taskId，实际: {msg}"
    );
}
