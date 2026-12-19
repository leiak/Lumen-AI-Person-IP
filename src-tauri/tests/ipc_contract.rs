//! IPC 参数名契约：**用 Tauri 的 mock runtime 真调一次命令**。
//!
//! **为什么要有这条**：前端发的是 camelCase（`articleId`），
//! Rust 侧认的形参是 snake_case（`article_id`）——
//! tauri-macros 默认 `argument_case = ArgumentCase::Camel` 把它转过去。
//! **转错了不会编译报错**，而是运行期得到
//! `command get_variants missing required key articleId`。
//!
//! 之前两端各钉一半：前端单测钉「发出去的键名」（`src/api/__tests__/article.test.ts`），
//! Rust 侧**没有**钉「认的键名」——中间没人钉。
//! 这里补上那一半：**真的把命令调起来**，看它收不收这个键。
//!
//! 参照 `src-tauri/tests/ip_commands.rs`——那边是同一套写法。

use ip_desk_lib::commands::rewrite;
use ip_desk_lib::domain::article;
use ip_desk_lib::domain::ip_profile;
use ip_desk_lib::infra::config::SettingsStore;
use ip_desk_lib::infra::db;
use ip_desk_lib::models::{Article, IpProfile};
use ip_desk_lib::state::AppState;
use serde_json::{Value, json};
use std::path::Path;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindowBuilder};

/// 造一个带真实 SQLite 的 mock 应用，外加一篇文章的 id。
///
/// **为什么要真的建一篇文章**：`get_variants` 是**唯一一条能成功返回**的命令
/// （它只读库、不调模型、不碰剪贴板、不弹对话框）。
/// 有它，这条测试才不只是「全都报错」——
/// 能证明整条链路（webview → 命令 → 领域层 → SQLite）**真的跑通了**。
fn mock_app(dir: &Path) -> (tauri::App<MockRuntime>, i64) {
    let pool = db::open(&dir.join("ipc.db")).expect("打开数据库");
    let store = SettingsStore::new(dir.join("settings.json"));

    // **先建人设与文章**（走领域层的函数，**不写裸 SQL**）。
    let profile = ip_profile::save(
        &pool,
        &IpProfile {
            name: "测试人设".into(),
            domain: "职场".into(),
            persona: "说人话".into(),
            ..Default::default()
        },
    )
    .expect("存人设");
    let conn = db::conn(&pool).expect("取连接");
    let article = article::insert(
        &conn,
        &Article {
            ip_id: profile.id,
            title: "标题".into(),
            content_md: "正文".into(),
            status: "draft".into(),
            ..Default::default()
        },
    )
    .expect("建文章");
    drop(conn);

    let app = mock_builder()
        .manage(AppState::new(pool, store))
        .invoke_handler(tauri::generate_handler![
            rewrite::rewrite_article,
            rewrite::get_variants,
            rewrite::export_article,
            rewrite::copy_to_clipboard,
        ])
        .build(mock_context(noop_assets()))
        .expect("构建 mock 应用");
    // mock_context 里没有默认窗口，invoke 需要一个 webview 来收 IPC 消息
    WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("创建主窗口");
    (app, article.id)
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

/// 错误文案里有没有「missing required key」。
///
/// **这是 tauri 运行期拒绝参数时的那句话**
/// （`tauri/src/ipc/command.rs`：`command {name} missing required key {key}`）。
fn is_missing_key(err: &Value) -> bool {
    err.to_string().contains("missing required key")
}

/// camelCase 的键必须被收下。
///
/// **断言的是「没有 missing required key」**，不是「成功」——
/// 这几个命令都会因为业务原因失败（文章不存在、没有版本、文本为空），
/// 但那说明**键名对上了、命令跑起来了**。
#[test]
fn camel_case_keys_are_accepted() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, article_id) = mock_app(dir.path());

    // **唯一一条能成功返回的命令**：这篇还没有任何版本 → 空列表。
    let list = invoke(&app, "get_variants", json!({ "articleId": article_id }))
        .expect("get_variants 应成功");
    assert_eq!(
        list.as_array().expect("应是数组").len(),
        0,
        "刚建的文章还没有平台版本"
    );

    // **改写用一个不存在的文章 id**：它会在**读文章那一步**就拒绝，
    // 于是**不会调模型、不会扣当天的次数闸门、不会起后台任务**。
    // 这条断言要的就是「键名被收下了、命令跑到了业务逻辑里」。
    let err = invoke(
        &app,
        "rewrite_article",
        json!({ "articleId": 999_999, "platform": "wechat" }),
    )
    .expect_err("文章不存在应报错");
    assert!(
        !is_missing_key(&err),
        "camelCase 的 articleId 应被收下，实际错误: {err}"
    );

    // **导出**：这篇没有那个平台的版本 → 报错。
    // **这条特别重要**：版本查找在 `app.dialog()` **之前**，
    // 所以在 mock runtime 里（没装对话框插件）也不会 panic。
    let err = invoke(
        &app,
        "export_article",
        json!({ "articleId": article_id, "platform": "wechat" }),
    )
    .expect_err("没有版本应报错");
    assert!(
        !is_missing_key(&err),
        "camelCase 的 articleId 应被收下，实际错误: {err}"
    );
    assert!(
        err.to_string().contains("没有"),
        "错误文案要说清缺了什么，实际: {err}"
    );

    // **复制**：空文本 → 守卫报错（**在碰剪贴板之前**）。
    let err = invoke(&app, "copy_to_clipboard", json!({ "text": "   " }))
        .expect_err("空文本应报错");
    assert!(
        !is_missing_key(&err),
        "camelCase 的 text 应被收下，实际错误: {err}"
    );
}

/// snake_case 的键必须被拒。
///
/// **这是这条测试存在的另一半**：camelCase 通过还不够——
/// 万一宏的转换坏了、或者哪次重构把形参改名了，
/// snake_case 也可能被收下（那前端与后端就各说各话了）。
#[test]
fn snake_case_keys_are_rejected() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, article_id) = mock_app(dir.path());

    for (cmd, body) in [
        ("get_variants", json!({ "article_id": article_id })),
        (
            "rewrite_article",
            json!({ "article_id": 999_999, "platform": "wechat" }),
        ),
        (
            "export_article",
            json!({ "article_id": article_id, "platform": "wechat" }),
        ),
        ("copy_to_clipboard", json!({ "txet": "内容" })),
    ] {
        let err = invoke(&app, cmd, body).expect_err("snake_case 的键应被拒");
        assert!(
            is_missing_key(&err),
            "{cmd} 收到 snake_case 的键时应报 missing required key，实际: {err}"
        );
    }
}
