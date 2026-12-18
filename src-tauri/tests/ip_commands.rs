//! 命令层的 IPC 契约测试（走 Tauri 的 mock runtime）。
//!
//! 领域层的测试只证明「函数本身对」；
//! 这里证明「**从 webview 发出的 invoke 能真的跑通**」——
//! 命令名、参数键（`{ id }` / `{ profile }`）、serde 的 camelCase 命名、
//! 返回结构，全在这条链路上。
//!
//! 为什么必须单独守这条链路：前端 `src/api/ip.ts` 发的就是这些参数名。
//! 一旦漂移（比如把 `{ profile }` 写成 `{ data }`），
//! 前端单测（mock 掉了 invoke）与后端单测（直接调函数）**都还是绿的**，
//! 只有真机上才会报 "command not found" 或 "missing required key"。
//!
//! 参照 `src/api/__tests__/settings.test.ts`——那边钉住前端发的形状，
//! 这边钉住后端收的形状，两头对得上才算数。

use ip_desk_lib::commands::ip;
use ip_desk_lib::infra::config::SettingsStore;
use ip_desk_lib::infra::db;
use ip_desk_lib::state::AppState;
use serde_json::{Value, json};
use std::path::Path;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindowBuilder};

/// 造一个带真实 SQLite 的 mock 应用。
fn mock_app(dir: &Path) -> tauri::App<MockRuntime> {
    let pool = db::open(&dir.join("ip.db")).expect("打开数据库");
    let store = SettingsStore::new(dir.join("settings.json"));
    let app = mock_builder()
        .manage(AppState::new(pool, store))
        .invoke_handler(tauri::generate_handler![
            ip::list_ips,
            ip::get_ip_profile,
            ip::save_ip_profile,
            ip::preview_prompt,
        ])
        .build(mock_context(noop_assets()))
        .expect("构建 mock 应用");
    // mock_context 里没有默认窗口，invoke 需要一个 webview 来收 IPC 消息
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

/// 前端 `emptyProfile()` 的形状——camelCase，与 `src/stores/ip.ts` 逐字一致。
fn draft_json() -> Value {
    json!({
        "id": 0,
        "name": "老王聊后端",
        "domain": "后端架构",
        "persona": "十年后端",
        "tone": "冷静",
        "audience": "工作 3-8 年的后端工程师",
        "fixedViews": "不为了追求新而重写老系统",
        "catchphrases": "先说结论",
        "endingTpl": "评论区聊聊你踩过的坑",
        "bannedTopics": "政治, 娱乐八卦",
        "bannedWords": "最, 第一",
        "endingMarkers": null,
        "bannedWholeWord": false,
        "createdAt": null,
        "updatedAt": null
    })
}

/// `save_ip_profile` → `list_ips` → `get_ip_profile` 全链路跑通。
///
/// 覆盖前端发出的参数名 `{ profile }`、命令名，以及返回体的 camelCase。
#[test]
fn save_then_list_then_get_over_ipc() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());

    // 保存
    let saved = invoke(&app, "save_ip_profile", json!({ "profile": draft_json() }))
        .expect("save_ip_profile 应成功");
    let id = saved["id"].as_i64().expect("保存后应返回自增 id");
    assert!(id > 0, "新建应拿到正 id，实际 {id}");
    assert_eq!(saved["name"], "老王聊后端");
    assert_eq!(saved["fixedViews"], "不为了追求新而重写老系统");
    assert!(
        saved["createdAt"].as_str().is_some_and(|s| !s.is_empty()),
        "createdAt 应由 DB 填出真时间，实际 {}",
        saved["createdAt"]
    );

    // 列表
    let list = invoke(&app, "list_ips", json!({})).expect("list_ips 应成功");
    let arr = list.as_array().expect("list_ips 应返回数组");
    assert_eq!(arr.len(), 1, "刚存的人设应在列表里");
    assert_eq!(arr[0]["id"], id);
    assert_eq!(arr[0]["name"], "老王聊后端");

    // 单条读取
    let one = invoke(&app, "get_ip_profile", json!({ "id": id })).expect("get_ip_profile 应成功");
    assert_eq!(one["id"], id);
    assert_eq!(one["endingTpl"], "评论区聊聊你踩过的坑");
    assert_eq!(one["tone"], "冷静");
}

/// `preview_prompt` 拿**表单当前状态**（还没落库）出四段提示词。
///
/// 这是 S1 的核心承诺：改一个字 → 右侧立刻变。所以入参必须能是「未保存的草稿」。
#[test]
fn preview_prompt_accepts_unsaved_draft() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());

    // 先看库里是空的——预览不该依赖任何已保存数据
    let list = invoke(&app, "list_ips", json!({})).expect("list_ips 应成功");
    assert!(list.as_array().expect("应是数组").is_empty(), "此时不该有人设");

    let preview = invoke(&app, "preview_prompt", json!({ "profile": draft_json() }))
        .expect("preview_prompt 应成功");

    for key in ["system", "constraint", "history", "current", "full"] {
        assert!(
            preview.get(key).and_then(Value::as_str).is_some(),
            "预览缺段落 {key}：{preview}"
        );
    }
    // 草稿里的字段要出现在系统段里
    // （系统段按设计文档 5.1 收 7 个字段：persona / domain / tone / audience /
    //   fixed_views / catchphrases / ending_tpl——**不含 name**，
    //   name 是给用户看的人设标签，不是给模型看的人设描述。）
    let system = preview["system"].as_str().unwrap();
    assert!(system.contains("十年后端"), "系统段缺少人设描述：{system}");
    assert!(system.contains("不为了追求新而重写老系统"), "系统段缺少固定观点：{system}");
    // 铁律：模板与提示词里不出现「IP」
    assert!(
        !preview["full"].as_str().unwrap().to_uppercase().contains("IP"),
        "完整提示词里出现了「IP」：{}",
        preview["full"]
    );
}

/// 必填字段为空时，命令要返回**可读的中文错误**，而不是崩。
#[test]
fn save_with_empty_name_returns_chinese_error() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());

    let mut draft = draft_json();
    draft["name"] = json!("   ");
    let err = invoke(&app, "save_ip_profile", json!({ "profile": draft }))
        .expect_err("人设名称为空应报错");
    let msg = err.to_string();
    assert!(msg.contains("名称"), "错误文案要说清是哪个字段：{msg}");
}

/// `directives` 是 `Option<String>`——前端不传这个键时不能报「missing required key」。
#[test]
fn preview_prompt_works_without_directives_key() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());

    let preview = invoke(&app, "preview_prompt", json!({ "profile": draft_json() }))
        .expect("缺 directives 键不应报错");
    assert!(preview["history"].as_str().unwrap().contains("暂无"));
}
