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
        msg.contains("`ipId`"),
        "错误信息应点名期望的键名 ipId，实际: {msg}"
    );
}

/// **列表必须按人设过滤**——不能把别人家的文章列出来。
///
/// **为什么这条不能省**：本文件原来只种**一个人设、一篇文章**，
/// 所以「列表里有一篇」根本断不了「`ip_id` 真进了 `WHERE`」。
/// 把 `domain/article.rs` 里那句 `WHERE ip_id = ?1` 改坏，
/// **A 人设的文章会出现在 B 人设的列表里**——跨人设串号。
///
/// **种两个人设各一篇文章**，然后各查各的：
/// 查 A 只该看见 A 的，查 B 只该看见 B 的。
#[test]
fn list_articles_over_ipc_never_returns_another_profile_s_articles() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let pool = app.state::<AppState>().db().clone();

    // 两个人设，各落一篇文章（正文不同，好分辨）。
    let profile_a = ip_profile::save(
        &pool,
        &IpProfile {
            name: "甲".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            ..Default::default()
        },
    )
    .expect("建人设甲");
    let profile_b = ip_profile::save(
        &pool,
        &IpProfile {
            name: "乙".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            ..Default::default()
        },
    )
    .expect("建人设乙");
    let c = db::conn(&pool).expect("取连接");
    let (article_a, _) = generate::store_generated(
        &c,
        &profile_a,
        None,
        "甲的文章",
        "小步快跑。\n### 一、甲\n### 二、乙\n### 三、丙\n欢迎留言，一起交流！\n",
        &[],
    )
    .expect("落甲的文章");
    let (article_b, _) = generate::store_generated(
        &c,
        &profile_b,
        None,
        "乙的文章",
        "慢慢来。\n### 一、丁\n### 二、戊\n### 三、己\n欢迎留言，一起交流！\n",
        &[],
    )
    .expect("落乙的文章");

    // 查甲：只该看见甲的那一篇。
    let a = invoke(&app, "list_articles", json!({ "ipId": profile_a.id }))
        .expect("camelCase 应成功");
    let a_arr = a.as_array().expect("应返回数组");
    assert_eq!(a_arr.len(), 1, "甲的列表里只该有甲自己的文章");
    assert_eq!(a_arr[0]["id"], article_a.id, "甲的列表里不该有别人的文章");

    // 查乙：只该看见乙的那一篇。
    let b = invoke(&app, "list_articles", json!({ "ipId": profile_b.id }))
        .expect("camelCase 应成功");
    let b_arr = b.as_array().expect("应返回数组");
    assert_eq!(b_arr.len(), 1, "乙的列表里只该有乙自己的文章");
    assert_eq!(b_arr[0]["id"], article_b.id, "乙的列表里不该有别人的文章");
}

/// **`status` 与 `limit` 两个可选参数要真的生效**。
///
/// **为什么不能省**：前端 `src/api/article.ts` 每次都发这两个键
/// （默认 null），可它们**一次都没被传过**——
/// 参数名改了、或者中间少一次转换，Option 收到 None
/// → **静默不筛选、不限条**，界面看着正常，数据是错的。
///
/// **注意**：可选参数**传错名字不会报错**——
/// tauri 收到缺键的 `Option` 会当 None 处理，
/// 所以「不传」与「传错名字」长得一模一样，
/// 光看「没报错」断不出差别。
///
/// 这条要靠**值的变化**来断：键名真被认下时，
/// `limit` 给 1 就只回一篇、`status` 给 "published" 就一篇不剩；
/// 键名被忽略（当 None）时，这两种情况**都回三篇**。
#[test]
fn list_articles_over_ipc_honours_the_status_and_limit_arguments() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let pool = app.state::<AppState>().db().clone();
    let profile = ip_profile::save(
        &pool,
        &IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            ..Default::default()
        },
    )
    .expect("建人设");
    let c = db::conn(&pool).expect("取连接");
    for i in 1..=3 {
        generate::store_generated(
            &c,
            &profile,
            None,
            &format!("第{i}篇"),
            "小步快跑。\n### 一、甲\n### 二、乙\n### 三、丙\n欢迎留言，一起交流！\n",
            &[],
        )
        .expect("落库");
    }

    // **limit 真的限条**：三篇只回来一篇。
    let limited = invoke(
        &app,
        "list_articles",
        json!({ "ipId": profile.id, "status": null, "limit": 1 }),
    )
    .expect("camelCase 应成功");
    assert_eq!(
        limited.as_array().expect("应返回数组").len(),
        1,
        "limit 传 1 就该只回来一篇"
    );

    // **status 真的筛**：只传 status 不传 limit，三篇都在（都是 draft）。
    let filtered = invoke(
        &app,
        "list_articles",
        json!({ "ipId": profile.id, "status": "draft", "limit": null }),
    )
    .expect("camelCase 应成功");
    assert_eq!(
        filtered.as_array().expect("应返回数组").len(),
        3,
        "全是 draft 时不该被筛掉"
    );

    // **status 传一个不存在的状态**：该一篇都不剩。
    let none = invoke(
        &app,
        "list_articles",
        json!({ "ipId": profile.id, "status": "published", "limit": null }),
    )
    .expect("camelCase 应成功");
    assert!(
        none.as_array().expect("应返回数组").is_empty(),
        "没有 published 的文章时不该返回"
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
        msg.contains("`contentMd`"),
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
    // **剩下几个 camelCase 敏感字段也要断**——
    // `materialId` / `promptId` / `createdAt` / `updatedAt` 一个都没断过，
    // 给它们任何一个改成 snake_case，前端那边就是 undefined、
    // 界面**不报错**只是内容悄悄变空。
    assert!(
        got["materialId"].is_null(),
        "没挂素材时应是 null，实际: {}",
        got["materialId"]
    );
    assert!(
        got["promptId"].is_null(),
        "没挂提示词时应是 null，实际: {}",
        got["promptId"]
    );
    assert!(
        got["createdAt"].as_str().is_some_and(|s| !s.is_empty()),
        "创建时间该由数据库默认值填上，实际: {}",
        got["createdAt"]
    );
    assert!(
        got["updatedAt"].as_str().is_some_and(|s| !s.is_empty()),
        "更新时间该由数据库默认值填上，实际: {}",
        got["updatedAt"]
    );
    // **值要钉住，不只是「非空」**：
    // `contentWords` 坏成恒 0 时「是数字」照样绿，
    // `contentMd` 被截断成 5 个字时「非空」照样绿。
    assert_eq!(
        got["contentMd"], article.content_md,
        "返回的正文应与落库的那份逐字一致"
    );
    assert_eq!(
        got["contentWords"], article.content_words,
        "返回的字数应与落库的那份一致"
    );
    assert!(
        article.content_words > 0,
        "落库时的字数就该是正数，实际: {}",
        article.content_words
    );
    assert!(got["qualityNote"].as_str().is_some_and(|s| !s.is_empty()));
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

    // **返回体也要钉**：命令返回 `()` → 序列化成 **null**。
    // 前端 `src/api/article.ts` 靠「返回 null」与 `withToast` 的 null
    // 区分「成功但没内容」——返回体一变，这条约定就没人守了。
    let body = invoke(&app, "cancel_generate", json!({ "taskId": t.id })).expect("camelCase 应成功");
    assert_eq!(body, Value::Null, "取消成功时返回体应是 null，实际: {body}");

    let err = invoke(&app, "cancel_generate", json!({ "task_id": t.id }))
        .expect_err("snake_case 的 task_id 必须被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("`taskId`"),
        "错误信息应点名期望的键名 taskId，实际: {msg}"
    );
}
