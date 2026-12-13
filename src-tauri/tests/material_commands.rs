//! 素材相关命令的 IPC 契约测试（走 Tauri 的 mock runtime）。
//!
//! 参照 `tests/ip_commands.rs`：这里证明「从 webview 发出的 invoke 能真的跑通」——
//! 命令名、参数键（`{ ipId }` / `{ source }`）、serde 的 camelCase 命名、返回结构。
//!
//! **注意**：`collect_materials` 不在这里。
//! 它带 `tauri::AppHandle` 参数，而 `AppHandle<Wry>` 没有实现
//! `CommandArg<'_, MockRuntime>`——注册进 mock 的 `generate_handler!` 会**编译报错**。
//! 它的契约由前端测试（`src/api/__tests__/material.test.ts`）与
//! Task 14 的 `tests/collect_pipeline.rs`（端到端驱动
//! `collector::collect_all`）补上。

use ip_desk_lib::commands::material;
use ip_desk_lib::commands::task;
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
            material::list_materials,
            material::add_material,
            material::list_sources,
            material::save_source,
            material::delete_source,
            task::list_task_runs,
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

/// 建一个人设，返回它的 id（素材有外键指着人设）。
fn seed_ip(app: &tauri::App<MockRuntime>) -> i64 {
    let pool = app.state::<AppState>().db().clone();
    let conn = db::conn(&pool).expect("取连接");
    conn.execute(
        "INSERT INTO ip_profile (name, domain, persona) VALUES ('测试', '技术', '人设')",
        [],
    )
    .expect("插入人设");
    conn.last_insert_rowid()
}

/// 前端 `saveSource` 发的形状——camelCase。
///
/// **形状必须与前端真的发出去的完全一致**：
/// 输入类型是 `SourceConfigInput`，**没有 `createdAt`**——那是服务端自己填的。
/// 契约测试钉的就是「前端发什么，后端收什么」，
/// 夹带一个前端早就不发的字段，钉的就不是真的契约了。
fn source_json(name: &str, url: &str) -> Value {
    json!({
        "id": 0,
        "kind": "rss",
        "name": name,
        "url": url,
        "category": null,
        "weight": 1.0,
        "enabled": true,
    })
}

/// **部分更新**的形状：只带 `id` 与 `name`，其余字段一个都不传。
///
/// 前端编辑表单常常就是这么发的——而 `SourceConfigInput` 的语义是
/// 「没传 = 不改它」。
fn partial_source_json(id: i64, name: &str) -> Value {
    json!({
        "id": id,
        "name": name,
    })
}

/// **部分更新不许静默重置 `enabled`**——源甲：**启用中**。
///
/// 断言值取 `true`。这里要说清**它能杀什么、杀不掉什么**：
/// - **能杀**「被重置成 `false`」的变异：
///   `enabled: input.enabled.unwrap_or(false)`（把启用中的源静默停用），
///   以及 `SourceConfigInput.enabled` 从 `Option<bool>` 退化成 `bool`
///   + `#[serde(default)]`（serde 的 `bool` 默认值恰好是 `false`）——
///     `models.rs` 整段设计正是为了防它。
/// - **杀不掉**「被重置成 `true`」的变异——`true` 恰恰**是**一个可能的默认值
///   （`SourceConfig::default().enabled` 就是 `true`）。
///   那一条由源乙（`partial_source_update_over_ipc_keeps_enabled_false`）守着。
///
/// **只断 `false` 侧是恒真的**：`false` 既是「保留旧值」的结果，
/// 也是「被默认值重置成 false」的结果——那样断言照样绿。
/// 所以**两条必须成对**：甲断「不许变 false」、乙断「不许变 true」。
///
/// **失败场景**：用户建了一个**启用中**的源（绝大多数源都是这个状态），
/// 在界面上改一下它的名字 → 前端发 `{ id, name }` → 后端把 `enabled` 写成 `false`
/// → 采集器**逐源复查 `enabled`** 时把它跳过（计入 `report.skipped`）
/// → **采集器再也不抓这个源了**：
/// 没有报错、没有提示，界面上的源还亮着。
///
/// （采集器走的是 `list`（全部源）+ 逐源 `get` 复查 `enabled`，
/// **不是** `list_enabled_rss`——那条只被测试用，理由见 `domain/source_config.rs`。）
///
/// 以前 `save_source` 收的是 `SourceConfig`，容器级 `#[serde(default)]`
/// 会把缺的字段补成默认值——于是字段**被静默改掉**，用户毫无察觉。
///
/// **Task 9i 只在 domain 层测过这一条**；IPC 这一层
/// （`{ "source": { ... } }` 的嵌套形状）还没钉过——这里补上。
#[test]
fn partial_source_update_over_ipc_keeps_enabled_true() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());

    // 先建一个**启用中**、权重 2.5 的源。
    let mut src = source_json("源甲", "https://a.com/rss");
    src["enabled"] = json!(true);
    src["weight"] = json!(2.5);
    let saved = invoke(&app, "save_source", json!({ "source": src })).expect("新建应成功");
    let id = saved["id"].as_i64().expect("应返回 id");
    assert_eq!(saved["enabled"], true, "新建时该是启用中");

    // 只发 `{ id, name }`——其余字段一个都不传。
    let updated = invoke(
        &app,
        "save_source",
        json!({ "source": partial_source_json(id, "新名字") }),
    )
    .expect("部分更新应成功");

    assert_eq!(updated["name"], "新名字");
    assert_eq!(
        updated["enabled"], true,
        "没传 enabled 不该把它停用（停用后采集器会跳过它，且没有任何提示），实际: {}",
        updated["enabled"]
    );
    assert!(
        (updated["weight"].as_f64().expect("权重应是数字") - 2.5).abs() < 1e-9,
        "没传 weight 不该被重置成 1.0，实际: {}",
        updated["weight"]
    );
}

/// **部分更新不许静默重置 `enabled`**——源乙：**已停用**。
///
/// 这是源甲的**反向**：源甲断言「启用中不许变停用」，这条断言
/// 「已停用不许变启用」——它杀死 `enabled: input.enabled.unwrap_or(true)`
/// （用户刚停用的源又活过来了）。
///
/// **两条必须成对**：只断一边，另一边的变异就是存活的。
#[test]
fn partial_source_update_over_ipc_keeps_enabled_false() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());

    // 先建一个**已停用**、权重 2.5 的源。
    let mut src = source_json("源乙", "https://b.com/rss");
    src["enabled"] = json!(false);
    src["weight"] = json!(2.5);
    let saved = invoke(&app, "save_source", json!({ "source": src })).expect("新建应成功");
    let id = saved["id"].as_i64().expect("应返回 id");
    assert_eq!(saved["enabled"], false, "新建时该是停用状态");

    // 只发 `{ id, name }`——其余字段一个都不传。
    let updated = invoke(
        &app,
        "save_source",
        json!({ "source": partial_source_json(id, "新名字") }),
    )
    .expect("部分更新应成功");

    assert_eq!(updated["name"], "新名字");
    assert_eq!(
        updated["enabled"], false,
        "没传 enabled 不该把它改回启用（用户刚停用的源不该又活过来），实际: {}",
        updated["enabled"]
    );
    assert!(
        (updated["weight"].as_f64().expect("权重应是数字") - 2.5).abs() < 1e-9,
        "没传 weight 不该被重置成 1.0，实际: {}",
        updated["weight"]
    );
}

/// **部分更新不许静默清空 `category`**（IPC 层的契约）。
///
/// `SourceConfigInput.category` 是**双层** `Option<Option<String>>`：
/// - **不传这个键** = 「不动它」；
/// - 传 `null` = 「显式清空」。
///
/// 所以只发 `{ id, name }` 时，分类必须**原样保留**——
/// 被清空的话，列表页上的分类会静悄悄消失（用户刚整理好的分类没了）。
///
/// **断言值取「非空分类」**：清空后的结果是 `null`，
/// 与「保留非空分类」**不同**——这条断言才有鉴别力。
#[test]
fn partial_source_update_over_ipc_keeps_category() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());

    // 建源时带一个**非空**分类。
    let mut src = source_json("源丙", "https://c.com/rss");
    src["category"] = json!("干货素材");
    let saved = invoke(&app, "save_source", json!({ "source": src })).expect("新建应成功");
    let id = saved["id"].as_i64().expect("应返回 id");
    assert_eq!(saved["category"], "干货素材", "新建时分类应落库");

    // 只发 `{ id, name }`——`category` 这个键**一个都没传**。
    let updated = invoke(
        &app,
        "save_source",
        json!({ "source": partial_source_json(id, "新名字") }),
    )
    .expect("部分更新应成功");

    assert_eq!(
        updated["category"], "干货素材",
        "没传 category 不该把它清空（没传 = 不动它），实际: {}",
        updated["category"]
    );
}

/// 录入 → 列表全链路跑通。
///
/// 覆盖前端发出的参数名 `{ ipId }`、命令名，以及返回体的 camelCase。
#[test]
fn add_then_list_materials_over_ipc() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let ip_id = seed_ip(&app);

    let saved = invoke(
        &app,
        "add_material",
        json!({
            "ipId": ip_id,
            "title": "一次线上故障的复盘",
            "content": "正文内容",
            "url": "https://example.com/post",
            "category": "干货素材",
        }),
    )
    .expect("add_material 应成功");

    assert!(saved["id"].as_i64().expect("应返回自增 id") > 0);
    assert_eq!(saved["title"], "一次线上故障的复盘");
    assert_eq!(saved["ipId"], ip_id);
    assert_eq!(saved["source"], "manual");
    // 未打分 → hotScore 是 null，不是 0
    assert!(
        saved["hotScore"].is_null(),
        "手动录入的热度应是 null（未打分），实际 {}",
        saved["hotScore"]
    );
    assert!(saved["publishedAt"].is_null(), "手动录入没有发布时间");
    assert!(
        saved["createdAt"].as_str().is_some_and(|s| !s.is_empty()),
        "createdAt 应由 DB 填出真时间，实际 {}",
        saved["createdAt"]
    );

    let list = invoke(&app, "list_materials", json!({ "ipId": ip_id })).expect("list_materials 应成功");
    let arr = list.as_array().expect("应返回数组");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["title"], "一次线上故障的复盘");
}

/// **参数名必须是 camelCase**：传 `ip_id` 必须失败。
///
/// 这条测试钉的是「tauri-macros 的 `argument_case = ArgumentCase::Camel`」
/// 这条约定。哪天有人改了 `argument_case`，或者前端把 `ipId` 写成 `ip_id`，
/// 这条会红——而没有它，两边会各自绿到真机才炸。
#[test]
fn list_materials_rejects_snake_case_ip_id() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let ip_id = seed_ip(&app);

    let ok = invoke(&app, "list_materials", json!({ "ipId": ip_id })).expect("camelCase 应成功");
    assert!(ok.is_array());

    let err = invoke(&app, "list_materials", json!({ "ip_id": ip_id }))
        .expect_err("snake_case 的 ip_id 必须被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("ipId"),
        "错误信息应点名期望的键名 ipId，实际: {msg}"
    );
}

/// 可选参数**不传**不能报 "missing required key"，也**不该套上筛选**。
///
/// **先录一条素材再断言**：表是空的时候，「返回空数组」是**恒真**的——
/// 就算实现错误地套用了筛选条件（或者把列表查空了），它也照样绿。
/// 录一条之后，「返回**那一条**」才有鉴别力。
#[test]
fn list_materials_works_without_optional_keys() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let ip_id = seed_ip(&app);

    // 先录一条素材——表**不为空**，断言才有鉴别力。
    let saved = invoke(
        &app,
        "add_material",
        json!({ "ipId": ip_id, "title": "一条素材" }),
    )
    .expect("录入应成功");
    let material_id = saved["id"].as_i64().expect("应返回 id");

    // 不传 `category` / `limit` —— 两个可选键缺失不该报错，更不该套上筛选。
    let list = invoke(&app, "list_materials", json!({ "ipId": ip_id })).expect("缺可选键不应报错");
    let arr = list.as_array().expect("应是数组");
    assert_eq!(
        arr.len(),
        1,
        "不传可选键不该套筛选——刚录的那一条必须在列表里"
    );
    assert_eq!(arr[0]["id"], material_id, "列表里就该是刚录的那一条");
}

/// 标题为空要返回**可读的中文错误**。
#[test]
fn add_material_with_empty_title_returns_chinese_error() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let ip_id = seed_ip(&app);

    let err = invoke(
        &app,
        "add_material",
        json!({ "ipId": ip_id, "title": "   " }),
    )
    .expect_err("空标题应报错");
    assert!(err.to_string().contains("标题"), "实际: {err}");
}

/// 采集源：保存 → 列表 → 删除全链路。
#[test]
fn save_list_delete_source_over_ipc() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());

    let saved = invoke(
        &app,
        "save_source",
        json!({ "source": source_json("阮一峰周刊", "https://example.com/feed.xml") }),
    )
    .expect("save_source 应成功");
    let id = saved["id"].as_i64().expect("应返回自增 id");
    assert!(id > 0);
    assert_eq!(saved["name"], "阮一峰周刊");
    assert_eq!(saved["kind"], "rss");
    assert_eq!(saved["enabled"], true);
    assert!(
        saved["createdAt"].as_str().is_some_and(|s| !s.is_empty()),
        "createdAt 应由 DB 填出真时间"
    );

    let list = invoke(&app, "list_sources", json!({})).expect("list_sources 应成功");
    let arr = list.as_array().expect("应返回数组");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["url"], "https://example.com/feed.xml");

    invoke(&app, "delete_source", json!({ "id": id })).expect("delete_source 应成功");
    let list = invoke(&app, "list_sources", json!({})).expect("list_sources 应成功");
    assert!(list.as_array().expect("应是数组").is_empty());
}

/// 非 http(s) 地址要报错。
#[test]
fn save_source_rejects_bad_url() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let err = invoke(
        &app,
        "save_source",
        json!({ "source": source_json("坏地址", "ftp://example.com/feed.xml") }),
    )
    .expect_err("非 http(s) 地址应报错");
    assert!(err.to_string().contains("http://"), "实际: {err}");
}

/// 任务列表命令能跑通（此刻没有任务，返回空数组）。
#[test]
fn list_task_runs_over_ipc() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let list = invoke(&app, "list_task_runs", json!({})).expect("list_task_runs 应成功");
    assert!(list.as_array().expect("应是数组").is_empty());
}

/// **缺字段的采集源不能报英文错误**。
///
/// 前端表单的第一版形状往往只有 `{ id, name, url }`——少了
/// `kind` / `weight` / `enabled`。
/// serde 缺字段的报错原文是 `missing field \`kind\``，会**原样**从 IPC 层漏给用户。
/// `SourceConfigInput` 的字段全是 `Option`（外加容器级 `#[serde(default)]`），
/// 缺的字段是「没传」，由 `source_config::save_input` 在**新建**分支上补默认值，
/// 再由 `source_config::validate` 出中文错误。
///
/// **`id` 必须传**（新建传 `0`）：`SourceConfigInput.id` 是 `Option<i64>`，
/// **没传 id 分不清是「新建」还是「更新」**——那由 domain 层给中文错误
/// （见 `save_input_without_id_is_refused_in_chinese`），不是这里守的东西。
///
/// **注意语义**：默认值只在**新建**（`id == 0`）时补；
/// 更新（`id > 0`）时缺字段是「不改它」，沿用库里的旧值。
/// 那条语义由三条用例守着：
/// `partial_source_update_over_ipc_keeps_enabled_true`、
/// `partial_source_update_over_ipc_keeps_enabled_false`、
/// `partial_source_update_over_ipc_keeps_category`。
#[test]
fn save_source_with_missing_fields_fills_defaults() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let saved = invoke(
        &app,
        "save_source",
        json!({ "source": { "id": 0, "name": "本地源", "url": "https://example.com/feed.xml" } }),
    )
    .expect("缺字段不该报英文错");
    assert_eq!(saved["kind"], "rss", "缺省类型应是 rss");
    assert_eq!(saved["enabled"], true, "缺省应启用");
    assert_eq!(saved["weight"], 1.0, "缺省权重应是 1.0");
}

/// 缺字段**又填了非法值**时，报的必须是**中文**的校验错误。
#[test]
fn save_source_with_missing_and_bad_field_returns_chinese_error() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let err = invoke(
        &app,
        "save_source",
        json!({ "source": { "id": 0, "name": "本地源", "url": "ftp://example.com/feed.xml" } }),
    )
    .expect_err("非 http(s) 地址应报错");
    let msg = err.to_string();
    assert!(msg.contains("http://"), "实际: {msg}");
    assert!(!msg.contains("missing field"), "不该漏出 serde 的英文原文，实际: {msg}");
}
