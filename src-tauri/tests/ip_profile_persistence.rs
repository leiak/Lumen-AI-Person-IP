//! 人设的存取往返（真实数据库）。
//!
//! 命令层只做编排，真正的护栏在 domain 层；
//! 这里验证「领域层 + 真实 schema」能对上——
//! 尤其是「插入不列时间列」这条约定在真实 SQL 下确实生效。

use ip_desk_lib::domain::ip_profile;
use ip_desk_lib::infra::db;
use ip_desk_lib::models::IpProfile;
use serde_json::Value;

/// IPC 契约护栏：前端发的 JSON（camelCase）必须能被后端反序列化。
///
/// 这是整条链路上**唯一**没被任何测试覆盖的接缝：
/// 前端 `src/stores/ip.ts` 把 `IpProfile` 对象直接丢给 `invoke('save_ip_profile', { profile })`，
/// Tauri 用 serde 把它反序列化成 Rust 结构体。
///
/// 一旦某边改了字段名（比如 `fixedViews` 写成 `fixed_views`），
/// 后端不会报「字段缺失」，而是**静默丢成 None**——
/// 用户填的「固定观点」就没了，而两端单测都还是绿的。
///
/// 所以这里钉死：前端实际发送的 JSON 形状 → Rust 字段 → 再存回 DB 一路不丢。
#[test]
fn frontend_camel_case_json_maps_onto_backend_fields() {
    // 与 src/stores/ip.ts::emptyProfile() 的键名逐字一致
    let payload = r#"{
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
        "endingMarkers": "欢迎留言",
        "bannedWholeWord": true,
        "createdAt": null,
        "updatedAt": null
    }"#;

    let profile: IpProfile =
        serde_json::from_str(payload).expect("前端 camelCase JSON 应能反序列化为 IpProfile");

    assert_eq!(profile.name, "老王聊后端");
    assert_eq!(profile.domain, "后端架构");
    assert_eq!(profile.persona, "十年后端");
    assert_eq!(profile.tone.as_deref(), Some("冷静"));
    assert_eq!(profile.audience.as_deref(), Some("工作 3-8 年的后端工程师"));
    assert_eq!(profile.fixed_views.as_deref(), Some("不为了追求新而重写老系统"));
    assert_eq!(profile.catchphrases.as_deref(), Some("先说结论"));
    assert_eq!(profile.ending_tpl.as_deref(), Some("评论区聊聊你踩过的坑"));
    assert_eq!(profile.banned_topics.as_deref(), Some("政治, 娱乐八卦"));
    assert_eq!(profile.banned_words.as_deref(), Some("最, 第一"));
    // 两个质检可配项**要用非默认值**来验：入参给 null / false、
    // 期望值也正好是 null / false 的话，两个字段在这条测试里
    // 只是「透传默认值」，值丢了、写反了都看不出来。
    assert_eq!(
        profile.ending_markers.as_deref(),
        Some("欢迎留言"),
        "endingMarkers 应映射到 ending_markers"
    );
    assert!(
        profile.banned_whole_word,
        "bannedWholeWord 应映射到 banned_whole_word"
    );
    assert_eq!(profile.created_at, None);
    assert_eq!(profile.updated_at, None);

    // 再走一遍真实落库，确认这批值真的存得进去（不是只过了序列化这一关）
    let dir = tempfile::tempdir().expect("创建临时目录");
    let pool = db::open(&dir.path().join("ip.db")).expect("打开数据库");
    let saved = ip_profile::save(&pool, &profile).expect("保存人设");
    assert_eq!(saved.fixed_views.as_deref(), Some("不为了追求新而重写老系统"));
    assert_eq!(saved.ending_tpl.as_deref(), Some("评论区聊聊你踩过的坑"));

    // 反过来：Rust 出参也必须是 camelCase，前端按 camelCase 取字段。
    //
    // 只验「键存在」不够：键在但类型错了（数字/对象/数组），前端照样会炸，
    // 而类型错了不会有任何编译期或序列化期报错。
    //
    // 这里断言的是**落库后**的那份：`createdAt` / `updatedAt` 已是 DB 填的真时间（字符串），
    // 直接断言未落库的 `profile` 会让这两个键是 null，字符串断言就名不副实了。
    let out = serde_json::to_value(&saved).expect("IpProfile 应能序列化为 JSON");
    for key in [
        "name",
        "domain",
        "persona",
        "tone",
        "audience",
        "fixedViews",
        "catchphrases",
        "endingTpl",
        "bannedTopics",
        "bannedWords",
        "createdAt",
        "updatedAt",
    ] {
        assert!(
            out.get(key).is_some_and(Value::is_string),
            "出参 {key} 应存在且是字符串：{out}"
        );
    }
    assert!(out.get("id").is_some_and(Value::is_i64), "出参 id 应是数字：{out}");
    // 两个质检可配项的**类型**也要对：标志词是「可空字符串」，
    // 整词匹配开关是「布尔」。类型错了前端不会编译报错，
    // 只会在读的时候拿到 undefined。
    assert_eq!(
        out.get("endingMarkers"),
        Some(&serde_json::json!("欢迎留言")),
        "出参 endingMarkers 应是那条标志词：{out}"
    );
    assert_eq!(
        out.get("bannedWholeWord"),
        Some(&serde_json::json!(true)),
        "出参 bannedWholeWord 应是布尔 true：{out}"
    );
    assert!(out.get("fixed_views").is_none(), "出参不该出现 snake_case 键：{out}");
}

#[test]
fn profile_round_trips_through_real_database() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let pool = db::open(&dir.path().join("ip.db")).expect("打开数据库");

    let profile = IpProfile {
        id: 0,
        name: "老王".into(),
        domain: "后端架构".into(),
        persona: "十年后端".into(),
        tone: Some("冷静".into()),
        audience: None,
        fixed_views: None,
        catchphrases: None,
        ending_tpl: None,
        banned_topics: None,
        banned_words: None,
        ending_markers: None,
        banned_whole_word: false,
        created_at: None,
        updated_at: None,
    };

    let saved = ip_profile::save(&pool, &profile).expect("保存人设");
    assert!(saved.id > 0);
    assert!(is_db_datetime(saved.created_at.as_deref()), "created_at 应由 DB 默认值填出真时间，实际: {:?}", saved.created_at);
    assert!(is_db_datetime(saved.updated_at.as_deref()), "updated_at 应由 DB 默认值填出真时间，实际: {:?}", saved.updated_at);
    assert_eq!(saved.tone.as_deref(), Some("冷静"));
    assert_eq!(saved.audience, None, "未填字段应读回 None 而不是空串");
}

/// 值形如 `2026-12-10 18:22:33`（DB 的 `datetime('now','localtime')`）。
///
/// 断言「非空」不够：代码在 INSERT 里写 `created_at = ''` 会读回 `Some("")`，
/// `is_some()` 照样成立——「插入不列时间列」这条约定就守不住了。
fn is_db_datetime(s: Option<&str>) -> bool {
    let Some(v) = s else { return false };
    let b = v.as_bytes();
    b.len() == 19
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b' '
        && b[13] == b':'
        && b[16] == b':'
}
