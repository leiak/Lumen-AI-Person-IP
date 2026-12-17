//! 生成流水线的端到端测试：生成 → 质检 → 落库 → 保存。
//!
//! 这一份文件钉的是**整条链路连起来对不对**：
//! 模型的输出被拆成标题与正文 → 质检 → 落库 → 界面保存 → 落库更新。
//!
//! **为什么不用真的模型**：生成要发 HTTP 请求，慢且不稳。
//! 这里驱动的是**模型吐完字之后的那一半**（`domain::generate`）。
//! 发请求那一半由 `infra::llm` 的流式解析测试与前端 API 测试守着。
//!
//! **`generate_article` / `regenerate_section` 不在这里**：
//! 它们带 `tauri::AppHandle` 参数，而 `AppHandle<Wry>` 没有实现
//! `CommandArg<'_, MockRuntime>`——注册进 mock 的 `generate_handler!`
//! 会**编译报错**。命令层能被 mock 测的那部分（列表 / 详情 / 保存 / 取消）
//! 在本文件与 `tests/article_commands.rs` 里。

use ip_desk_lib::commands::article;
use ip_desk_lib::domain::{article as article_store, generate, ip_profile, task_run};
use ip_desk_lib::infra::config::SettingsStore;
use ip_desk_lib::infra::db;
use ip_desk_lib::models::IpProfile;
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

/// 建人设（走 domain 层，不直接写 SQL）。
fn seed_profile(app: &tauri::App<MockRuntime>) -> IpProfile {
    let pool = app.state::<AppState>().db().clone();
    ip_profile::save(
        &pool,
        &IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            catchphrases: Some("一起交流".into()),
            banned_words: Some("最好".into()),
            ..Default::default()
        },
    )
    .expect("建人设")
}

/// 一篇**结构完整、口径干净**的正文：有标题、三个小节、结尾互动段、命中人设口头禅。
///
/// **注意它的字数远低于区间**（约 55 字，区间是 1200-2000），
/// 所以 `words_ok` 是 **false**——本文件**不拿它当「字数达标」的样本**，
/// 字数那一项在下面由 `wordsOk` 断言显式钉住。
fn good_content() -> String {
    "小步快跑，才是稳稳的进步。\n### 一、先想清楚问题\n### 二、再动手实现\n### 三、回头复盘\n欢迎在评论区留言，一起交流、共同成长！\n"
        .to_string()
}

/// **整条链路**：模型输出 → 拆标题正文 → 质检 → 落库 → 界面保存。
///
/// 这是本切片**最核心的一条**：前面每个零件都单测过，
/// 这里证明它们**接在一起**时也对。
#[test]
fn the_pipeline_generates_checks_stores_and_saves() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let profile = seed_profile(&app);
    let pool = app.state::<AppState>().db().clone();
    let c = db::conn(&pool).expect("取连接");

    // 模型输出：「标题 + 空行 + 正文」。
    let raw = format!("幂等设计三问\n\n{}", good_content());
    let (title, content) = generate::split_title_content(&raw);
    assert_eq!(title, "幂等设计三问", "第一行是标题");

    // 质检 + 落库。
    let (stored, report) =
        generate::store_generated(&c, &profile, None, &title, &content, &[]).expect("落库");
    assert_eq!(stored.status, "draft", "生成出来就是草稿");
    assert!(!report.blocked, "这篇不该命中禁用词，实际: {:?}", report.notes);
    assert!(report.structure_ok, "结构应完整，实际: {:?}", report.notes);
    assert_eq!(stored.content_words, report.words, "字数应与质检报告一致");

    // **质检报告落在 `quality_note` 里，是一份 JSON**。
    let note: Value =
        serde_json::from_str(stored.quality_note.as_deref().expect("应有质检报告"))
            .expect("质检报告应是合法 JSON");
    assert_eq!(note["words"], report.words, "报告里的字数应与库里对得上");
    assert_eq!(note["blocked"], false, "报告里应标出「没命中禁用词」");
    assert_eq!(note["structureOk"], true);

    // **`wordsOk` 与 `personaOk` 的值也要钉住**：
    // 这两个字段全仓库**没有别的断言**断过它们的值——
    // 把 `words_ok` 改成恒 `true`、把 `persona_ok` 改成恒 `false`，
    // Rust 与前端**都照样全绿**，而界面上的红绿跟着错。
    //
    // `good_content()` 只有约 55 字，区间是 1200-2000 → **字数不达标**；
    // 它带着人设的口头禅「一起交流」→ **人设口径通过**。
    assert_eq!(note["wordsOk"], false, "55 字低于下限，字数这一项该不通过");
    assert_eq!(note["personaOk"], true, "正文里有口头禅「一起交流」，人设这一项该通过");

    // 界面上的列表能看见它。
    let list = invoke(&app, "list_articles", json!({ "ipId": profile.id }))
        .expect("list_articles 应成功");
    let arr = list.as_array().expect("应返回数组");
    assert_eq!(arr.len(), 1, "刚生成的那篇该在列表里");
    assert_eq!(arr[0]["id"], stored.id, "列表里就该是刚生成的那篇");
    assert_eq!(arr[0]["contentMd"], content, "列表里的正文应是正文");
    assert_eq!(arr[0]["status"], "draft");

    // 保存草稿：改标题与正文。
    let new_body = format!("{}\n补充一句。\n", good_content());
    let saved = invoke(
        &app,
        "save_draft",
        json!({ "id": stored.id, "title": "幂等设计三问（改）", "contentMd": new_body }),
    )
    .expect("保存应成功");
    assert_eq!(saved["title"], "幂等设计三问（改）");
    assert_eq!(saved["contentMd"], new_body);
    assert_eq!(saved["status"], "draft", "保存草稿不改状态");
    assert!(
        saved["qualityNote"].as_str().is_some_and(|s| !s.is_empty()),
        "保存后应重新写了一份质检报告"
    );

    // **重新质检**：字数跟着新正文走。
    let new_words = saved["contentWords"].as_i64().expect("字数应是数字");
    assert!(
        new_words > report.words,
        "补了一句之后字数应变多，实际 {new_words}，原来 {}",
        report.words
    );
}

/// **命中禁用词**：照样落库，但**保存被拒**。
///
/// 这是本切片的**验收标准第 2 条**：拦截必须看得见，
/// 不能是「生成不出来」，也不能是「静默放过」。
#[test]
fn a_banned_word_is_stored_but_refuses_to_be_saved() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let profile = seed_profile(&app);
    let pool = app.state::<AppState>().db().clone();
    let c = db::conn(&pool).expect("取连接");

    // 正文里塞了禁用词「最好」。
    let raw = format!("标题\n\n这里写了最好两个字\n{}", good_content());
    let (title, content) = generate::split_title_content(&raw);
    let (stored, report) =
        generate::store_generated(&c, &profile, None, &title, &content, &[]).expect("命中禁用词也要落库");
    assert!(report.blocked, "应命中禁用词");
    assert_eq!(report.banned_hits, vec!["最好".to_string()]);
    assert_eq!(stored.status, "draft", "命中禁用词也还是草稿");

    // 界面保存 → **拒绝**。
    let err = invoke(
        &app,
        "save_draft",
        json!({ "id": stored.id, "title": title, "contentMd": content }),
    )
    .expect_err("命中禁用词不该保存成功");
    let msg = err.to_string();
    assert!(msg.contains("禁用词"), "错误文案应说清是禁用词，实际: {msg}");
    assert!(msg.contains("最好"), "错误文案应点名命中的词，实际: {msg}");
    // **错误文案用半角分句冒号**——只断「没有全角」的话，
    // 把文案改成「正文包含禁用词 最好」（干脆不用冒号）这条照样绿。
    assert!(msg.contains(": "), "错误文案该用半角分句冒号，实际: {msg}");
    assert!(!msg.contains("："), "错误文案不该用全角冒号，实际: {msg}");

    // **拒绝时正文一个字都不许动**——否则用户改了一半就丢了。
    //
    // **`save_draft` 一次写四列**（正文、标题、字数、质检报告），
    // 只验前两列的话，「正文不变、字数先更新」这种**部分更新**的 bug
    // 就溜过去了——字数与报告跟正文对不上，界面显示的是旧数据的口径。
    let again = article_store::get(&c, stored.id).expect("读取");
    assert_eq!(again.content_md, stored.content_md, "拒绝保存时正文不该被改");
    assert_eq!(again.title, stored.title, "拒绝保存时标题不该被改");
    assert_eq!(
        again.content_words, stored.content_words,
        "拒绝保存时字数不该被改"
    );
    assert_eq!(
        again.quality_note, stored.quality_note,
        "拒绝保存时质检报告不该被改"
    );

    // 改干净了就能存。
    let clean = good_content();
    let saved = invoke(
        &app,
        "save_draft",
        json!({ "id": stored.id, "title": title, "contentMd": clean }),
    )
    .expect("改干净后应能保存");
    assert_eq!(saved["contentMd"], clean);
}

/// **第二篇要跟第一篇比相似度**——雷同要报出来。
///
/// 相似度是**拿库里已有的文章**比的，
/// 所以这里必须先落一篇，再让第二篇对着它算。
#[test]
fn a_second_article_is_scored_against_the_first_one() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let profile = seed_profile(&app);
    let pool = app.state::<AppState>().db().clone();
    let c = db::conn(&pool).expect("取连接");

    let raw = format!("第一篇\n\n{}", good_content());
    let (title, content) = generate::split_title_content(&raw);
    let (first, _) =
        generate::store_generated(&c, &profile, None, &title, &content, &[]).expect("落库");

    // 历史正文来自**库里**（排除正在比的这篇）。
    let history = article_store::history_contents(&c, profile.id, 999, 20).expect("取历史");
    assert_eq!(history.len(), 1, "历史里该有第一篇");
    assert_eq!(history[0], content);

    // 第二篇正文与第一篇几乎一样。
    let raw2 = format!("第二篇\n\n{}", good_content());
    let (title2, content2) = generate::split_title_content(&raw2);
    let (second, report) =
        generate::store_generated(&c, &profile, None, &title2, &content2, &history).expect("落库");

    let s = report.sim_score.expect("有历史文章就该有相似度");
    assert!(s > 0.9, "两篇几乎一样，相似度该很高，实际: {s}");
    assert_eq!(second.sim_score, Some(s), "相似度要落库");
    assert!(
        report.notes.iter().any(|n| n.contains("偏高")),
        "应提示相似度偏高，实际: {:?}",
        report.notes
    );

    // 历史正文**排除自己**：比第一篇时不该把它自己算进去。
    let hist_excluding_first = article_store::history_contents(&c, profile.id, first.id, 20)
        .expect("取历史");
    assert_eq!(
        hist_excluding_first.len(),
        1,
        "排除第一篇之后应剩下第二篇"
    );
    assert_eq!(hist_excluding_first[0], content2);
}

/// **单日闸门在第 N+1 次拦住**，且**文案说得清**。
///
/// **这里守的是「闸门本身」**：额度用尽时它答「不能」，
/// 而且文案要说清是**今日次数**超限、带**上限值**。
///
/// **「一个请求都不发」「连任务记录都不建」那一半不在这里**——
/// 那由 `commands/article.rs` 的
/// `the_daily_budget_blocks_before_a_task_record_is_created` 守着：
/// **闸门与建任务记录的顺序只有它能断**——
/// `ensure_daily_budget` 结构上就没有 INSERT 路径，
/// 把闸门挪到建记录之后，本文件这些用例**照样全绿**。
#[test]
fn the_daily_budget_stops_the_next_generation_with_a_clear_message() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let app = mock_app(dir.path());
    let pool = app.state::<AppState>().db().clone();
    let c = db::conn(&pool).expect("取连接");

    // 配额 1 次，已经用掉一次。
    let t = task_run::start(&c, "generate_article").expect("创建任务");
    task_run::mark_running(&c, t.id).expect("标记运行");

    let err = task_run::ensure_daily_budget(&c, "generate_article", 1, "生成")
        .expect_err("超限应被拦住");
    assert!(
        err.contains("今日生成次数已达上限"),
        "错误文案应说清是今日次数超限，实际: {err}"
    );
    assert!(err.contains("1 次"), "错误文案应带上限值，实际: {err}");
}
