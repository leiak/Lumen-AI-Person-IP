//! 提示词版本、复盘、提示词预览与文章生成命令的 IPC 契约：**命令名与参数键不得漂移**。
//!
//! 后端 Rust 侧写的是 `ip_id`，但 tauri-macros 默认
//! `argument_case = ArgumentCase::Camel`——前端必须发 `ipId`。
//!
//! **必填参数**传 snake_case 会得到 "missing required key"，
//! 而那是**运行期**才炸，编译期看不出来。
//!
//! **`Option` 形参不一样**：键名漂移**不会报错**，只会静默当成「没传」
//! （本文件的 `spec` / `version` / `directives` / `period` / `limit` /
//! `materialId` / `promptId` 都是这种）。最后两条用例查的就是这一类。
//!
//! **写法参照 `src-tauri/tests/comment_commands.rs`**：用 Tauri 的 mock runtime
//! **真的把命令调起来**，看它收不收这个键。
//! （最后两条用例是例外：它们只查**参数键表**、不真调——一条因为命令带
//! `AppHandle` 进不了 mock 的 handler，一条因为查键表比真调更省事也更精确。）
//!
//! **不许在本文件里写裸 SQL**：造数走 `domain::test_support` 的函数
//! （`src-tauri/tests/no_raw_sql.rs` 会扫这个文件）。

use ip_desk_lib::commands::{article, feedback, ip, prompt};
use ip_desk_lib::domain::test_support;
use ip_desk_lib::infra::config::SettingsStore;
use ip_desk_lib::infra::db;
use ip_desk_lib::state::AppState;
use serde_json::{Value, json};
use std::path::Path;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindowBuilder};

/// 造一个带真实 SQLite 的 mock 应用，返回**人设 id**。
fn mock_app(dir: &Path) -> (tauri::App<MockRuntime>, i64) {
    let pool = db::open(&dir.join("prompt.db")).expect("打开数据库");
    let store = SettingsStore::new(dir.join("settings.json"));

    // **先建一个人设**（走造数函数，**不写裸 SQL**）。
    let conn = db::conn(&pool).expect("取连接");
    let ip_id = test_support::insert_ip_profile(&conn).expect("插人设");
    drop(conn);

    let app = mock_builder()
        .manage(AppState::new(pool, store))
        .invoke_handler(tauri::generate_handler![
            ip::preview_prompt,
            prompt::list_prompt_versions,
            prompt::create_prompt_version,
            prompt::activate_prompt,
            feedback::build_digest,
            feedback::list_digests,
        ])
        .build(mock_context(noop_assets()))
        .expect("构建 mock 应用");
    // mock_context 里没有默认窗口，invoke 需要一个 webview 来收 IPC 消息
    WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("创建主窗口");
    (app, ip_id)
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

/// 一个能用的 `IpProfile` 请求体（键名是 camelCase）。
///
/// **内容是随意的**：`preview_prompt` 是纯函数、**不查库**（见 `commands/ip.rs`），
/// 所以这里只需要一个能反序列化的形状。
/// **要钉的只是 `profile` 这个参数键**（漂移了会报 missing required key）；
/// **里面那些字段名并没有被钉住**：`IpProfile` 没有 `deny_unknown_fields`，
/// 字段名写错会被 serde 静默丢掉，这条用例照样绿。
fn profile_json(ip_id: i64) -> Value {
    json!({
        "id": ip_id,
        "name": "老王",
        "domain": "后端架构",
        "persona": "写了十年后端",
        "tone": null,
        "audience": null,
        "fixedViews": null,
        "catchphrases": null,
        "endingTpl": null,
        "bannedTopics": null,
        "bannedWords": null,
        "endingMarkers": null,
        "bannedWholeWord": false,
        "createdAt": null,
        "updatedAt": null
    })
}

/// 错误文案里有没有「missing required key」。
fn is_missing_key(err: &Value) -> bool {
    err.to_string().contains("missing required key")
}

#[test]
fn creating_a_version_takes_the_ip_id_key() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let v = invoke(
        &app,
        "create_prompt_version",
        json!({ "ipId": ip_id, "body": "开头直接给结论", "spec": null }),
    )
    .expect("建版本");

    assert_eq!(v["ipId"].as_i64(), Some(ip_id), "返回的版本要属于这个人设");
    assert_eq!(v["body"].as_str(), Some("开头直接给结论"));
    assert_eq!(v["isActive"].as_bool(), Some(false), "新建的版本默认不生效");
}

#[test]
fn a_snake_case_key_is_refused_with_a_missing_key_error() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let err = invoke(
        &app,
        "create_prompt_version",
        json!({ "ip_id": ip_id, "body": "开头直接给结论" }),
    )
    .expect_err("snake_case 的键不该被收下");

    assert!(is_missing_key(&err), "实际错误：{err}");
}

/// **启用命令的键是 `id`**——它本来就是 camelCase，
/// 这条钉的是「形参没被改名」，不是 camelCase 转换本身。
#[test]
fn activating_a_version_takes_the_id_key() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let v = invoke(
        &app,
        "create_prompt_version",
        json!({ "ipId": ip_id, "body": "第一版", "spec": null }),
    )
    .expect("建版本");
    let id = v["id"].as_i64().expect("版本 id");

    let active = invoke(&app, "activate_prompt", json!({ "id": id })).expect("启用");
    assert_eq!(active["isActive"].as_bool(), Some(true), "启用后就是生效的");
    assert_eq!(active["id"].as_i64(), Some(id));
}

#[test]
fn listing_the_versions_takes_the_ip_id_key() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    invoke(
        &app,
        "create_prompt_version",
        json!({ "ipId": ip_id, "body": "第一版", "spec": null }),
    )
    .expect("建版本");

    // **再种一个人设**：只有一个人设时，「列表里有一条」断不了 `ip_id` 真进了 `WHERE`。
    let conn = db::conn(app.state::<AppState>().db()).expect("取连接");
    let other = test_support::insert_ip_profile_with(&conn, "别人", "生活", "普通人").expect("插人设");
    invoke(
        &app,
        "create_prompt_version",
        json!({ "ipId": other, "body": "别人家的版本", "spec": null }),
    )
    .expect("建版本");
    drop(conn);

    let list = invoke(&app, "list_prompt_versions", json!({ "ipId": ip_id })).expect("列版本");
    let arr = list.as_array().expect("应是数组");
    assert_eq!(arr.len(), 1, "列表里不该有别人人设的版本");
    assert_eq!(arr[0]["ipId"].as_i64(), Some(ip_id), "回来的版本要属于问的那个人设");
}

#[test]
fn the_preview_takes_a_version_and_puts_it_into_the_prompt() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let v = invoke(
        &app,
        "create_prompt_version",
        json!({ "ipId": ip_id, "body": "开头直接给结论", "spec": null }),
    )
    .expect("建版本");

    let r = invoke(
        &app,
        "preview_prompt",
        json!({ "profile": profile_json(ip_id), "directives": null, "version": v }),
    )
    .expect("预览");

    let history = r["history"].as_str().expect("历史段是字符串");
    assert!(
        history.contains("生效版本指令：开头直接给结论"),
        "版本指令要进历史段，实际：{history}"
    );
}

#[test]
fn the_preview_works_without_a_version() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    // **不传 `version` 这个键**：`Option` 型的参数缺了就是 `None`。
    let r = invoke(
        &app,
        "preview_prompt",
        json!({ "profile": profile_json(ip_id) }),
    )
    .expect("预览");

    let history = r["history"].as_str().expect("历史段是字符串");
    assert!(
        history.contains("还没有启用提示词版本"),
        "没有版本时要说清楚，实际：{history}"
    );
}

#[test]
fn a_version_with_a_broken_spec_is_refused() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let v = invoke(
        &app,
        "create_prompt_version",
        json!({ "ipId": ip_id, "body": "开头直接给结论", "spec": "{不是JSON" }),
    )
    // **建版本时就会拒绝坏 spec**。
    .expect_err("坏 spec 不该被收下");
    assert!(
        v.as_str().unwrap_or_default().contains("提示词版本的参数格式不对"),
        "实际错误：{v}"
    );
}

#[test]
fn a_digest_without_publish_records_says_so_in_chinese() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    // **库里没有发布记录** → 查库就知道没数据 → **不调模型**直接报错。
    let err = invoke(&app, "build_digest", json!({ "ipId": ip_id, "period": null }))
        .expect_err("没有数据不该成功");

    let msg = err.as_str().unwrap_or_default();
    assert!(
        msg.contains("没有发布记录"),
        "报错的应该是「没有发布记录」，不是参数键的问题，实际错误：{msg}"
    );
}

#[test]
fn a_digest_with_a_malformed_period_says_so_in_chinese() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let err = invoke(
        &app,
        "build_digest",
        json!({ "ipId": ip_id, "period": "2026-12-18" }),
    )
    .expect_err("格式不对不该成功");

    let msg = err.as_str().unwrap_or_default();
    assert!(msg.contains("复盘周期的格式不对"), "实际错误：{msg}");
}

#[test]
fn listing_the_digests_takes_the_ip_id_key() {
    let dir = tempfile::tempdir().expect("建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let conn = db::conn(app.state::<AppState>().db()).expect("取连接");
    test_support::insert_feedback_digest(&conn, ip_id, "2026-12-18~2026-12-24", "整体还行", "多用反例")
        .expect("插复盘摘要");
    drop(conn);

    let list = invoke(&app, "list_digests", json!({ "ipId": ip_id, "limit": null }))
        .expect("列复盘");
    let arr = list.as_array().expect("应是数组");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["period"].as_str(), Some("2026-12-18~2026-12-24"));
    assert_eq!(arr[0]["directives"].as_str(), Some("多用反例"));
}

/// **`generate_article` 的 `promptId` 与 `materialId` 键名不许漂移**。
///
/// **为什么这条特别**：**必填**键漂移会报 "missing required key"，
/// 而 `prompt_id` 与 `material_id` 都是 `Option<i64>`——
/// **缺失的 Option 键就是 `None`**，
/// 键名漂移**不会报错，只会静默变成「没传版本 / 没传素材」**。
/// 前端单测（mock 掉 invoke）与后端单测（直接调函数）都还是绿的，
/// 只有真机上用户「选了版本/素材却没用上」。
///
/// **这条为什么查的是「参数键表」而不是发一条 invoke**：
/// `generate_article` 的第一个参数是 `tauri::AppHandle`，
/// 而 **`AppHandle<Wry>` 没有实现 `CommandArg<'_, MockRuntime>`**
/// （`tests/article_commands.rs` 的开头写着同一件事）——
/// 它注册进 mock 的 `generate_handler!` 会**编译不过**。
/// 所以这条用例查 tauri 自己从**生产函数签名**里算出来的那张参数键表
/// （`tauri::command_metadata!`）：键名一漂移，这张表就变，本用例立刻变红。
#[test]
fn the_optional_keys_of_generate_article_do_not_drift() {
    let meta = tauri::command_metadata!(article::generate_article);
    let keys = meta.arguments;

    // `prompt_id` 与 `material_id` 都是 `Option`：漂移是静默的，详见上面的文档注释。
    for (camel, snake) in [("promptId", "prompt_id"), ("materialId", "material_id")] {
        assert!(
            keys.contains(&camel),
            "前端发的 {camel} 必须在参数键表里，实际：{keys:?}"
        );
        assert!(
            !keys.contains(&snake),
            "参数键表里不该出现 snake_case 的 {snake}，实际：{keys:?}"
        );
    }
}

/// **另外四个命令的 `Option` 键也不许漂移**。
///
/// **为什么它们同样要紧**：键名漂移**不会报错**，只会静默当成「没传」——
/// 前端单测（mock 掉 invoke）与后端单测（直接调函数）都还是绿的，
/// 只有真机上用户「填了却没用上」。
///
/// **这四个命令本来就能进 mock 的 `generate_handler!`**（没有 `AppHandle`
/// 那种限制），查键表只是**更省事、更精确**——手法与上面那条一样。
///
/// **下面每一组断言钉的是「键名不许被改名」**：这几个键都是**单个单词**，
/// camelCase 与 snake_case **长得一模一样**——
/// 所以只断「键表里必须有这么一个键」；
/// 「不该出现 snake_case」那种断法对单词键是**恒假**的假断言——单词键的
/// snake 与 camel **是同一个字符串**，写上去就跟上面的正断言自相矛盾、
/// 测试永远红——所以不写。
#[test]
fn the_optional_keys_of_the_prompt_and_feedback_commands_do_not_drift() {
    // **`preview_prompt` 的版本与指令**。
    let preview = tauri::command_metadata!(ip::preview_prompt).arguments;
    for key in ["version", "directives"] {
        assert!(
            preview.contains(&key),
            "前端发的 {key} 必须在 preview_prompt 的参数键表里，实际：{preview:?}"
        );
    }

    // **`create_prompt_version` 的版本参数**。
    let create = tauri::command_metadata!(prompt::create_prompt_version).arguments;
    assert!(
        create.contains(&"spec"),
        "前端发的 spec 必须在 create_prompt_version 的参数键表里，实际：{create:?}"
    );

    // **`build_digest` 的复盘周期**。
    let digest = tauri::command_metadata!(feedback::build_digest).arguments;
    assert!(
        digest.contains(&"period"),
        "前端发的 period 必须在 build_digest 的参数键表里，实际：{digest:?}"
    );

    // **`list_digests` 的条数上限**。
    let list = tauri::command_metadata!(feedback::list_digests).arguments;
    assert!(
        list.contains(&"limit"),
        "前端发的 limit 必须在 list_digests 的参数键表里，实际：{list:?}"
    );
}
