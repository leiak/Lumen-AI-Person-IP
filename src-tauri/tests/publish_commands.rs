//! 发布命令的 IPC 契约：**命令名与参数键不得漂移**。
//!
//! 后端 Rust 侧写的是 `article_id` / `ip_id`，但 tauri-macros 默认
//! `argument_case = ArgumentCase::Camel`——前端必须发 `articleId` / `ipId`。
//! 传 snake_case 会得到 "missing required key"，而那是**运行期**才炸，
//! 编译期看不出来。
//!
//! **写法参照 `src-tauri/tests/ipc_contract.rs`**——那边是同一套写法：
//! 用 Tauri 的 mock runtime **真的把命令调起来**，看它收不收这个键。
//! 只在 Rust 侧钉「函数名」不够——**参数键对不上时命令根本进不来**。

use ip_desk_lib::commands::publish;
use ip_desk_lib::domain::article;
use ip_desk_lib::domain::ip_profile;
use ip_desk_lib::infra::config::SettingsStore;
use ip_desk_lib::infra::db;
use ip_desk_lib::models::{Article, IpProfile, PublishRecordInput};
use ip_desk_lib::state::AppState;
use serde_json::{Value, json};
use std::path::Path;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindowBuilder};

/// 造一个带真实 SQLite 的 mock 应用，返回**人设 id** 与**文章 id**。
fn mock_app(dir: &Path) -> (tauri::App<MockRuntime>, i64, i64) {
    let pool = db::open(&dir.join("publish.db")).expect("打开数据库");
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
            publish::approve_article,
            publish::upsert_publish_record,
            publish::list_publish_records,
        ])
        .build(mock_context(noop_assets()))
        .expect("构建 mock 应用");
    // mock_context 里没有默认窗口，invoke 需要一个 webview 来收 IPC 消息
    WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("创建主窗口");
    (app, profile.id, article.id)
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
///
/// **断言的是「命令真的跑起来了」**——这三个命令都只碰数据库，
/// 在 mock runtime 里能真的跑通（不像改写那条要调模型）。
#[test]
fn camel_case_keys_are_accepted() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, ip_id, article_id) = mock_app(dir.path());

    // **批准**：草稿 → 已批准。
    let approved = invoke(&app, "approve_article", json!({ "articleId": article_id }))
        .expect("approve_article 应成功");
    assert_eq!(
        approved.get("status").and_then(|v| v.as_str()),
        Some("approved"),
        "批准之后状态要是已批准: {approved:?}"
    );

    // **回填**：载荷整个包在 `input` 里。
    let rec = invoke(
        &app,
        "upsert_publish_record",
        json!({ "input": { "articleId": article_id, "platform": "wechat", "views": 10 } }),
    )
    .expect("upsert_publish_record 应成功");
    assert_eq!(
        rec.get("views").and_then(|v| v.as_i64()),
        Some(10),
        "回填的数值要原样存着: {rec:?}"
    );

    // **列表**：连着文章一起带出来。
    let list = invoke(&app, "list_publish_records", json!({ "ipId": ip_id, "limit": null }))
        .expect("list_publish_records 应成功");
    let rows = list.as_array().expect("应是数组");
    assert_eq!(rows.len(), 1, "刚回填过，应该有一条: {list:?}");
    assert_eq!(
        rows[0].get("articleTitle").and_then(|v| v.as_str()),
        Some("标题"),
        "列表要连着文章标题: {list:?}"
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
    let (app, ip_id, article_id) = mock_app(dir.path());

    for (cmd, body) in [
        ("approve_article", json!({ "article_id": article_id })),
        ("list_publish_records", json!({ "ip_id": ip_id, "limit": null })),
    ] {
        let err = invoke(&app, cmd, body).expect_err("snake_case 的键应被拒");
        assert!(
            is_missing_key(&err),
            "{cmd} 收到 snake_case 的键时应报 missing required key，实际: {err}"
        );
    }
}

/// **回填命令的 snake_case 键名也必须被拒**。
///
/// 补上这条是因为原先只有 `approve_article` 与 `list_publish_records`
/// 两条命令钉住了「snake_case 的键不被收下」——
/// 而 `upsert_publish_record` 的载荷**包在 `input` 里**，
/// 键名一旦漂移（前端发 `article_id`、后端收 `articleId`），
/// 后果是**静默**的：`article_id` 不被认识，文章 id 变成 0，
/// 用户只看到一句「文章 id 不对」，完全不知道是键名写错了。
#[test]
fn snake_case_keys_are_rejected_by_the_backfill_command() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, _ip_id, article_id) = mock_app(dir.path());

    // **外层**：这个命令的键是 `input`——发 snake_case 的 `article_id` 会被拒。
    let err = invoke(&app, "upsert_publish_record", json!({ "article_id": article_id }))
        .expect_err("snake_case 的键应被拒");
    assert!(
        is_missing_key(&err),
        "回填命令收到 snake_case 的键时应报 missing required key，实际: {err}"
    );

    // **内层**：载荷里的键名必须是 camelCase——
    // `article_id` 不被认识，文章 id 落到 0，命令于是拒收
    // （不是静默回填到别的文章上）。
    let err = invoke(
        &app,
        "upsert_publish_record",
        json!({ "input": { "article_id": article_id, "platform": "wechat" } }),
    )
    .expect_err("载荷里的 snake_case 键应被拒");
    assert!(
        err.to_string().contains("文章 id 不对"),
        "载荷里的 snake_case 键应让文章 id 变成 0 并被拒，实际: {err}"
    );
}

/// **回填的载荷必须整个包在 `input` 里**。
///
/// 后端的命令签名是 `upsert_publish_record(input: PublishRecordInput)`——
/// 平铺成 `articleId` / `platform` 会得到 "missing required key `input`"。
#[test]
fn the_backfill_payload_must_be_wrapped_in_input() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, _ip_id, article_id) = mock_app(dir.path());

    let err = invoke(
        &app,
        "upsert_publish_record",
        json!({ "articleId": article_id, "platform": "wechat" }),
    )
    .expect_err("平铺的载荷应被拒");
    assert!(
        is_missing_key(&err),
        "回填的载荷没包在 input 里，实际: {err}"
    );
}

/// 回填输入的**字段名**不许漂移：前端按 camelCase 发，
/// serde 按 camelCase 收（`#[serde(rename_all = "camelCase")]`）。
#[test]
fn the_backfill_input_uses_camel_case_field_names() {
    let raw = serde_json::to_value(PublishRecordInput {
        article_id: 7,
        platform: "wechat".into(),
        url: Some("https://example.com/a".into()),
        published_at: None,
        data_cutoff_at: None,
        views: 1,
        likes: 2,
        saves: 3,
        shares: 4,
        fans: 5,
    })
    .expect("序列化");
    let obj = raw.as_object().expect("是个对象");
    for key in [
        "articleId",
        "platform",
        "url",
        "publishedAt",
        "dataCutoffAt",
        "views",
        "likes",
        "saves",
        "shares",
        "fans",
    ] {
        assert!(obj.contains_key(key), "输入里必须有 {key}: {obj:?}");
    }
    assert!(
        !obj.contains_key("article_id"),
        "输入里不许有 snake_case 的键: {obj:?}"
    );
}
