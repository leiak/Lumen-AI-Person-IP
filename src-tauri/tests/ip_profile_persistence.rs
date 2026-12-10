//! 人设的存取往返（真实数据库）。
//!
//! 命令层只做编排，真正的护栏在 domain 层；
//! 这里验证「领域层 + 真实 schema」能对上——
//! 尤其是「插入不列时间列」这条约定在真实 SQL 下确实生效。

use ip_desk_lib::domain::ip_profile;
use ip_desk_lib::infra::db;
use ip_desk_lib::models::IpProfile;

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
