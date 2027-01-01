//! 看板命令的 IPC 契约：**命令名与参数键不得漂移**。
//!
//! 后端 Rust 侧写的是 `ip_id` / `period`，但 tauri-macros 默认
//! `argument_case = ArgumentCase::Camel`——前端必须发 `ipId`。
//! 传 snake_case 会得到 "missing required key"，而那是**运行期**才炸，
//! 编译期看不出来。
//!
//! **写法参照 `src-tauri/tests/publish_commands.rs`**——那边是同一套写法：
//! 用 Tauri 的 mock runtime **真的把命令调起来**，看它收不收这个键。
//!
//! **造数走 `domain::test_support`**：集成测试是外部 crate，
//! 只能用公开 API 造数据，**一处裸 SQL 都不许有**。

use chrono::NaiveDate;
use ip_desk_lib::commands::dashboard;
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
///
/// **造数走 `domain::test_support`**（不写裸 SQL）：
/// 那里的函数直接写库、不走业务规则，是测试专用的后门。
fn mock_app(dir: &Path) -> (tauri::App<MockRuntime>, i64) {
    let pool = db::open(&dir.join("dashboard.db")).expect("打开数据库");
    let store = SettingsStore::new(dir.join("settings.json"));

    // **先建人设与发布记录**。
    // **发布时间钉在 2019 年**：那样无论这条测试哪天跑，
    // 「显式周期」与「默认周期」的结果都稳定——默认周期（最近 30 天）
    // 永远不含它。
    let conn = db::conn(&pool).expect("取连接");
    let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
    let article_id =
        test_support::insert_article(&conn, ip_id, "标题", "正文").expect("建文章");
    let record_id =
        test_support::insert_publish_record(&conn, article_id, "wechat").expect("建发布记录");
    test_support::set_publish_record_published_at(&conn, record_id, "2019-01-03 10:00:00")
        .expect("写发布时间");
    test_support::set_publish_record_metrics(&conn, record_id, 100, 10, 0, 0, 0)
        .expect("写平台数据");
    drop(conn);

    let app = mock_builder()
        .manage(AppState::new(pool, store))
        .invoke_handler(tauri::generate_handler![dashboard::get_dashboard])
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

/// 错误文案里有没有「missing required key」。
fn is_missing_key(err: &Value) -> bool {
    err.to_string().contains("missing required key")
}

/// **camelCase 的键必须被收下**。
#[test]
fn camel_case_keys_are_accepted() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let d = invoke(
        &app,
        "get_dashboard",
        json!({ "ipId": ip_id, "period": "2019-01-01~2019-01-07" }),
    )
    .expect("get_dashboard 应成功");
    assert_eq!(
        d.get("totals").and_then(|v| v.get("published")).and_then(|v| v.as_i64()),
        Some(1),
        "周期里的那条发布记录要算数: {d:?}"
    );
}

/// **snake_case 的键必须被拒**。
///
/// 这是这条测试存在的另一半：camelCase 通过还不够——
/// 万一宏的转换坏了、或者哪次重构把形参改名了，
/// snake_case 也可能被收下（那前端与后端就各说各话了）。
#[test]
fn snake_case_keys_are_rejected() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let err = invoke(
        &app,
        "get_dashboard",
        json!({ "ip_id": ip_id, "period": "2019-01-01~2019-01-07" }),
    )
    .expect_err("snake_case 的键应被拒");
    assert!(
        is_missing_key(&err),
        "get_dashboard 收到 snake_case 的键时应报 missing required key，实际: {err}"
    );
}

/// **响应的键名必须是 camelCase**。
///
/// 前端按 camelCase 取（`d.totals` / `d.topArticles`），
/// 后端改回 snake_case 的话前端就全是 `undefined`——**而且不报错**。
#[test]
fn the_response_uses_camel_case_keys() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let d = invoke(
        &app,
        "get_dashboard",
        json!({ "ipId": ip_id, "period": "2019-01-01~2019-01-07" }),
    )
    .expect("get_dashboard 应成功");
    let obj = d.as_object().expect("响应是个对象");
    for key in [
        "ipId",
        "period",
        "startDate",
        "endDate",
        "totals",
        "platforms",
        "trend",
        "topArticles",
        "bottomArticles",
    ] {
        assert!(obj.contains_key(key), "响应里必须有 {key}: {obj:?}");
    }
    for key in ["ip_id", "start_date", "end_date", "top_articles", "bottom_articles"] {
        assert!(!obj.contains_key(key), "响应里不许有 snake_case 的键 {key}: {obj:?}");
    }
}

/// **四个平台都要在响应里**（没有数据的给 0）。
///
/// 前端的柱状图按这个数组画——少一个平台，那根柱子就没了。
#[test]
fn the_four_platforms_are_in_the_response() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let d = invoke(
        &app,
        "get_dashboard",
        json!({ "ipId": ip_id, "period": "2019-01-01~2019-01-07" }),
    )
    .expect("get_dashboard 应成功");
    let platforms = d
        .get("platforms")
        .and_then(|v| v.as_array())
        .expect("platforms 是数组");
    assert_eq!(platforms.len(), 4, "四个平台都要在: {d:?}");
    let names: Vec<&str> = platforms
        .iter()
        .filter_map(|p| p.get("platform").and_then(|v| v.as_str()))
        .collect();
    assert_eq!(
        names,
        vec!["wechat", "xiaohongshu", "zhihu", "toutiao"],
        "顺序要固定: {names:?}"
    );
}

/// **不传周期时用最近 30 天**。
///
/// **断言的是「周期文本长什么样」**：那 30 天里有没有数据
/// 取决于这条测试哪天跑，断言那个就假红。
#[test]
fn the_default_period_covers_thirty_days() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, ip_id) = mock_app(dir.path());

    let d = invoke(&app, "get_dashboard", json!({ "ipId": ip_id, "period": null }))
        .expect("get_dashboard 应成功");
    let period = d.get("period").and_then(|v| v.as_str()).expect("要有周期");
    let (from, to) = period.split_once('~').expect("周期是「起~止」");
    let days = (NaiveDate::parse_from_str(to, "%Y-%m-%d").expect("结束日")
        - NaiveDate::parse_from_str(from, "%Y-%m-%d").expect("起始日"))
    .num_days()
        + 1;
    assert_eq!(days, 30, "默认周期是最近 30 天（含今天）: {period}");
}
