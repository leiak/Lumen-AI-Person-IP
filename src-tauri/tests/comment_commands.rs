//! 评论命令的 IPC 契约：**命令名与参数键不得漂移**。
//!
//! 后端 Rust 侧写的是 `record_id`，但 tauri-macros 默认
//! `argument_case = ArgumentCase::Camel`——前端必须发 `recordId`。
//! 传 snake_case 会得到 "missing required key"，而那是**运行期**才炸，
//! 编译期看不出来。
//!
//! **写法参照 `src-tauri/tests/publish_commands.rs`**：用 Tauri 的 mock runtime
//! **真的把命令调起来**，看它收不收这个键。
//!
//! **不许在本文件里写裸 SQL**：造数走 `domain::test_support` 的函数
//! （`src-tauri/tests/no_raw_sql.rs` 会扫这个文件）。

use ip_desk_lib::commands::comment;
use ip_desk_lib::domain::test_support;
use ip_desk_lib::infra::config::SettingsStore;
use ip_desk_lib::infra::db;
use ip_desk_lib::models::Comment;
use ip_desk_lib::state::AppState;
use serde_json::{Value, json};
use std::path::Path;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewWindowBuilder};

/// 造一个带真实 SQLite 的 mock 应用，返回**发布记录 id**。
///
/// **总是造一条发布记录**：多数用例都要它。
/// 「记录不存在」那几条**用不上**它，但多造一条不影响断言——
/// 它们传的是 `9999`（一个库里没有的 id），造出来那条碰不到。
fn mock_app(dir: &Path) -> (tauri::App<MockRuntime>, i64) {
    let pool = db::open(&dir.join("comment.db")).expect("打开数据库");
    let store = SettingsStore::new(dir.join("settings.json"));

    // **先建一条发布记录**（走造数函数，**不写裸 SQL**）。
    let conn = db::conn(&pool).expect("取连接");
    let ip_id = test_support::insert_ip_profile(&conn).expect("插人设");
    let article_id = test_support::insert_article(&conn, ip_id, "标题", "正文").expect("插文章");
    let record_id =
        test_support::insert_publish_record(&conn, article_id, "wechat").expect("插发布记录");
    drop(conn);

    let app = mock_builder()
        .manage(AppState::new(pool, store))
        .invoke_handler(tauri::generate_handler![
            comment::import_comments,
            comment::fetch_public_comments,
            comment::list_comments,
            comment::tag_comments,
        ])
        .build(mock_context(noop_assets()))
        .expect("构建 mock 应用");
    // mock_context 里没有默认窗口，invoke 需要一个 webview 来收 IPC 消息
    WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("创建主窗口");
    (app, record_id)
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
/// **故意只认子串、不认是哪个键**：框架的原文是
/// `command {命令名} missing required key {键名}`，
/// 键名那一段由宏的 `to_lower_camel_case` 生成——
/// 认键名会把这儿绑到框架的实现细节上。
/// 同款写法在 `tests/publish_commands.rs` 里。
fn is_missing_key(err: &Value) -> bool {
    err.to_string().contains("missing required key")
}

/// 取一个整数字段。
fn num(v: &Value, key: &str) -> i64 {
    v.get(key)
        .and_then(|x| x.as_i64())
        .unwrap_or_else(|| panic!("{key} 应该是数字: {v:?}"))
}

/// **camelCase 的键必须被收下**。
///
/// **断言的是「命令真的跑起来了」**：导入与列表都只碰数据库，
/// 在 mock runtime 里能真的跑通。
#[test]
fn camel_case_keys_are_accepted() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, record_id) = mock_app(dir.path());

    // **导入**：一行一条。
    let imported = invoke(
        &app,
        "import_comments",
        json!({ "recordId": record_id, "text": "第一条\n第二条" }),
    )
    .expect("import_comments 应成功");
    assert_eq!(num(&imported, "parsed"), 2, "应拆出两条: {imported:?}");
    assert_eq!(num(&imported, "imported"), 2, "应新写进两条: {imported:?}");
    assert_eq!(num(&imported, "duplicated"), 0, "不该有重复的: {imported:?}");

    // **列表**：连着内容一起带出来。
    let list = invoke(
        &app,
        "list_comments",
        json!({ "recordId": record_id, "limit": 50 }),
    )
    .expect("list_comments 应成功");
    let rows = list.as_array().expect("应是数组");
    assert_eq!(rows.len(), 2, "刚导入过，应该有两条: {list:?}");
    assert_eq!(
        rows[0].get("content").and_then(|v| v.as_str()),
        Some("第一条"),
        "列表要带出评论内容: {list:?}"
    );
    assert_eq!(
        rows[0].get("recordId").and_then(|v| v.as_i64()),
        Some(record_id),
        "列表要带出发布记录 id: {list:?}"
    );
}

/// **snake_case 的键必须被拒**——四个命令都要钉住。
///
/// camelCase 通过还不够：万一宏的 `argument_case` 坏了，
/// snake_case 也可能被收下（那前端与后端就各说各话了）。
///
/// **地址用 `127.0.0.1:1`（连不上的本地端口）**：这条测试
/// **一个网络请求都不该发**（参数反序列化阶段就拒了）。
/// 万一这道护栏失效，它会**立刻**失败，而不是去访问一个真网站、
/// 拖到 20 秒超时。
#[test]
fn snake_case_keys_are_rejected() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, record_id) = mock_app(dir.path());

    for (cmd, body) in [
        (
            "import_comments",
            json!({ "record_id": record_id, "text": "写得好" }),
        ),
        (
            "fetch_public_comments",
            json!({ "record_id": record_id, "url": "http://127.0.0.1:1/never" }),
        ),
        ("list_comments", json!({ "record_id": record_id, "limit": 10 })),
        ("tag_comments", json!({ "record_id": record_id })),
    ] {
        let err = invoke(&app, cmd, body).expect_err("snake_case 的键应被拒");
        assert!(
            is_missing_key(&err),
            "{cmd} 收到 snake_case 的键时应报 missing required key，实际: {err}"
        );
    }
}

/// **抓取命令必须收 `url`**。
///
/// 少了它，前端漏发地址时命令会**默默抓一个空地址**——
/// 而报错得等到**地址解析层**才出来（空地址报「地址格式不正确」），
/// 用户看到的是一句莫名其妙的话。
#[test]
fn the_fetch_command_needs_a_url() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, record_id) = mock_app(dir.path());

    let err = invoke(
        &app,
        "fetch_public_comments",
        json!({ "recordId": record_id }),
    )
    .expect_err("缺 url 应被拒");
    assert!(
        is_missing_key(&err),
        "缺 url 时应报 missing required key，实际: {err}"
    );
}

/// **发布记录不存在时，不该先发起网络请求**。
///
/// 顺序反了（先抓后校验）的话，用户输错 id 也会真的去访问那个站点——
/// 抓回来才发现是别人的页面，白跑一趟（**这个地址连不上时**，
/// 报出来的还是一句网络错误，不是「这条发布记录没了」）。
///
/// **不碰真网络**：地址给 `127.0.0.1:1`（本地端口 1），
/// 连不上立刻被拒；顺序若反了，报错文案就不是「发布记录不存在」。
#[test]
fn the_fetch_command_refuses_a_missing_publish_record_before_making_a_request() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, _record_id) = mock_app(dir.path());

    let err = invoke(
        &app,
        "fetch_public_comments",
        json!({ "recordId": 9999, "url": "http://127.0.0.1:1/never" }),
    )
    .expect_err("不存在的发布记录应被拒");
    assert!(
        err.to_string().contains("发布记录不存在"),
        "记录不存在时要先说清是记录没了，而不是网络错误，实际: {err}"
    );
}

/// **同一条评论导入两遍，第二遍不该算新增**。
///
/// **为什么这条重要**：用户粘错了会再粘一遍，
/// 而界面上要显示的是「新增了几条」——重复的那条**库里早就有了**。
/// 把「处理了几条」当成「新增了几条」，用户会看到「又导入了 1 条」，
/// 而库里一条也没多。
#[test]
fn the_same_comment_is_imported_once() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, record_id) = mock_app(dir.path());

    let first = invoke(
        &app,
        "import_comments",
        json!({ "recordId": record_id, "text": "写得好" }),
    )
    .expect("第一次导入应成功");
    assert_eq!(num(&first, "imported"), 1, "第一条是新增的: {first:?}");

    let second = invoke(
        &app,
        "import_comments",
        json!({ "recordId": record_id, "text": "写得好" }),
    )
    .expect("第二次导入不该报错");
    assert_eq!(num(&second, "parsed"), 1, "还是拆出一条: {second:?}");
    assert_eq!(
        num(&second, "imported"),
        0,
        "重复的那条不是新增（库里早就有了）: {second:?}"
    );
    assert_eq!(
        num(&second, "duplicated"),
        1,
        "重复的那条要算进重复数: {second:?}"
    );

    // **库里确实只有一条**。
    let list = invoke(
        &app,
        "list_comments",
        json!({ "recordId": record_id, "limit": 50 }),
    )
    .expect("list_comments 应成功");
    assert_eq!(
        list.as_array().expect("应是数组").len(),
        1,
        "库里只该有一条: {list:?}"
    );
}

/// **空文本要被拒**。
///
/// 粘了个空框进来却提示「导入成功 0 条」，用户会以为自己弄错了什么。
#[test]
fn an_import_of_an_empty_text_is_refused() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, record_id) = mock_app(dir.path());

    let err = invoke(
        &app,
        "import_comments",
        json!({ "recordId": record_id, "text": "   \n  \n" }),
    )
    .expect_err("空文本应被拒");
    assert!(
        err.to_string().contains("没有评论"),
        "错误文案要说清是文本里没有评论，实际: {err}"
    );
}

/// **发布记录不存在时要拒**。
///
/// 评论挂在发布记录上。少了这一步，数据库的**外键约束**也会把写入挡下来，
/// 但报出来的是一句「引用的数据不存在或已被删除」——
/// 用户看不懂「是哪条发布记录没了」。
#[test]
fn comments_of_a_missing_publish_record_are_refused() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, _record_id) = mock_app(dir.path());

    let err = invoke(
        &app,
        "import_comments",
        json!({ "recordId": 9999, "text": "写得好" }),
    )
    .expect_err("不存在的发布记录应被拒");
    assert!(
        err.to_string().contains("发布记录不存在"),
        "错误文案要说清是发布记录没了，实际: {err}"
    );
}

/// **没有待打标的评论时，不该去调模型**。
///
/// **为什么这条重要**：打标是要花钱的（要走模型）。
/// **要是**代码在「没有评论」时也去发一次请求，等于用户什么都没干
/// 就烧一次模型调用。
///
/// **怎么验「没调模型」**：把轻量模型的地址指向一个**连不上的本地端口**
/// （`127.0.0.1:1`）。要是真的发了请求，整个命令会**失败**——
/// 现在它成功返回，说明**一个请求都没发出去**。
///
/// **额度还是计了**：闸门在取批次**之前**（见 `commands/comment.rs`
/// 里那个「取舍」说明）——但**请求没发出去**，所以没有烧钱。
///
/// **「不调模型」这个保证来自 domain 层**：`domain::comment_tag::tag`
/// 自己对空批次短路（那边另有一条测试 `an_empty_batch_asks_nothing` 守着）；
/// 命令层那个提前返回省掉的是**构造 HTTP 客户端与读钥匙串**这两步。
#[test]
fn tagging_a_record_without_comments_does_not_call_the_model() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, record_id) = mock_app(dir.path());

    // **把轻量模型的地址指向一个连不上的本地端口**。
    let state = app.state::<AppState>();
    let mut settings = state.settings().expect("读设置");
    settings.llm_light.base_url = "http://127.0.0.1:1/v1".to_string();
    let saved = state.save_settings(settings).expect("保存设置");
    // **死地址要真的生效**：将来 `normalize` 若开始改写 `base_url`，
    // 这条测试会**静默失去死地址**——下面那个变异就红不了了。
    assert_eq!(saved.llm_light.base_url, "http://127.0.0.1:1/v1");

    let out = invoke(&app, "tag_comments", json!({ "recordId": record_id }))
        .expect("没有待打标的评论时不该去连模型，也不该因此报错");
    assert_eq!(num(&out, "tagged"), 0, "没有评论就没得打标: {out:?}");
    assert_eq!(num(&out, "written"), 0, "没写任何标签: {out:?}");
    assert_eq!(num(&out, "remaining"), 0, "也没有剩下的: {out:?}");
}

/// **列不存在的发布记录的评论，也要拒**。
///
/// 回一个**空数组**的话，前端分不清「这条记录还没有评论」
/// 与「这条记录已经没了」——后者是彻底的数据错误，
/// 前端会拿一个空列表把它当成「正常，这里没有评论」。
///
/// 这条**关掉了 Task 7 登记的那处缺口**
/// （「把 `list_comments` 的 `ensure_record` 删掉 → 没有测试会红」）。
#[test]
fn comments_of_a_missing_publish_record_cannot_be_listed() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, _record_id) = mock_app(dir.path());

    let err = invoke(&app, "list_comments", json!({ "recordId": 9999, "limit": 50 }))
        .expect_err("不存在的发布记录应被拒");
    assert!(
        err.to_string().contains("发布记录不存在"),
        "错误文案要说清是发布记录没了，实际: {err}"
    );
}

/// **给不存在的发布记录打标，也要拒**。
///
/// **取舍**：额度是**先**计上的（`mark_task_running` 在查记录之前），
/// 所以这一次调用**照样占一次额度**——但报出来的是
/// 「这条发布记录没了」，而不是一句含糊的失败。
#[test]
fn tagging_a_missing_publish_record_is_refused() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, _record_id) = mock_app(dir.path());

    let err = invoke(&app, "tag_comments", json!({ "recordId": 9999 }))
        .expect_err("不存在的发布记录应被拒");
    assert!(
        err.to_string().contains("发布记录不存在"),
        "错误文案要说清是发布记录没了，实际: {err}"
    );
}

/// **给不存在的发布记录打标，额度照样被计上**。
///
/// **取舍**：闸门在查记录**之前**（`mark_task_running` 先写 `started_at`），
/// 所以这一次调用**占掉一次额度**——而它**一个模型请求都没发**
/// （记录没了，压根走不到取批次那一步）。
///
/// **为什么要钉住**：这条取舍写在 `commands/comment.rs` 的文档里，
/// 但**没有测试守着**——哪天有人把 `mark_task_running` 挪到打标之后，
/// 「失败的调用不计额度」就悄悄变了，而界面上的额度数字会骗人。
///
/// 把额度设成 1 次：第一次（打一条不存在的记录）占掉额度，
/// 第二次就该被闸门拦住。
#[test]
fn tagging_a_missing_publish_record_still_counts_towards_the_daily_limit() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, _record_id) = mock_app(dir.path());

    let state = app.state::<AppState>();
    let mut settings = state.settings().expect("读设置");
    settings.max_calls_per_day = 1;
    settings.llm_light.base_url = "http://127.0.0.1:1/v1".to_string();
    let saved = state.save_settings(settings).expect("保存设置");
    assert_eq!(saved.llm_light.base_url, "http://127.0.0.1:1/v1");

    // **第一次**：记录不存在 → 报错，但额度已经计上了。
    invoke(&app, "tag_comments", json!({ "recordId": 9999 }))
        .expect_err("不存在的发布记录应被拒");

    // **第二次**：额度用完了 → 被闸门拦住。
    let err = invoke(&app, "tag_comments", json!({ "recordId": 9999 }))
        .expect_err("超限应被拦住");
    assert!(
        err.to_string().contains("今日模型调用次数已达上限"),
        "额度要算进每日的模型调用上限，实际: {err}"
    );
}

/// **打标要算进每日的模型调用上限**。
///
/// **为什么这条重要**：打标是**模型请求**，与整篇生成、平台改写共用同一个
/// 计数桶（`generate_article`）。不打进这个桶的话，用户点几次「打标」
/// 就把当天的额度用光了——闸门形同虚设。
///
/// **它同时钉住「标记开始执行」那一步**：闸门数的是
/// `task_run.started_at` 不为空的行，而那一列是 `mark_task_running` 写的。
/// 少了那一步，任务停在「排队中」，**这次调用就不计数**——
/// 于是第二次调用照样放行，下面那条断言就会红。
///
/// **前提：两次调用在同一个日历日**。闸门数的是
/// `started_at >= date('now','localtime')` 的行——测试正好跨过午夜的话，
/// 计数会归零，第二次调用不会被拦（**这条会假红**）。
/// 窗口只有几毫秒，但仓库对日历边界很在意，所以写明。
#[test]
fn tagging_counts_towards_the_daily_model_call_limit() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (app, record_id) = mock_app(dir.path());

    // **把额度调到 1 次**。
    // **顺带把轻量模型的地址指向一个连不上的本地端口**：
    // 这条测试**一个网络请求都不该发**（压根没有待打标的评论）。
    // 地址钉死，测试就不依赖「那个模型服务在不在」——
    // 万一哪天真去连了，也是**立刻**失败，不会拖到超时。
    let state = app.state::<AppState>();
    let mut settings = state.settings().expect("读设置");
    settings.max_calls_per_day = 1;
    settings.llm_light.base_url = "http://127.0.0.1:1/v1".to_string();
    let saved = state.save_settings(settings).expect("保存设置");
    assert_eq!(saved.llm_light.base_url, "http://127.0.0.1:1/v1");

    // **第一次**：放行。
    invoke(&app, "tag_comments", json!({ "recordId": record_id }))
        .expect("第一次打标应放行（额度还有 1 次）");

    // **第二次**：超限。
    let err = invoke(&app, "tag_comments", json!({ "recordId": record_id }))
        .expect_err("超限应被拦住");
    assert!(
        err.to_string().contains("今日模型调用次数已达上限"),
        "超限时该说清是今日次数用完了，实际: {err}"
    );
}

/// **评论的字段名不许漂移**：前端按 camelCase 读，
/// serde 按 camelCase 写（`#[serde(rename_all = "camelCase")]`）。
#[test]
fn the_comment_fields_use_camel_case_names() {
    let raw = serde_json::to_value(Comment {
        id: 1,
        record_id: 7,
        external_id: Some("c-1".into()),
        content: "写得好".into(),
        sentiment: Some("positive".into()),
        intent: Some("求更新".into()),
        topic: Some("干货".into()),
        created_at: Some("2026-12-14 10:00:00".into()),
    })
    .expect("序列化");
    let obj = raw.as_object().expect("是个对象");
    for key in [
        "id",
        "recordId",
        "externalId",
        "content",
        "sentiment",
        "intent",
        "topic",
        "createdAt",
    ] {
        assert!(obj.contains_key(key), "评论里必须有 {key}: {obj:?}");
    }
    assert!(
        !obj.contains_key("record_id"),
        "评论里不许有 snake_case 的键: {obj:?}"
    );
}
