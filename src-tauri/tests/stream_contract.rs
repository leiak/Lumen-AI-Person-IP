//! 跨语言流式载荷契约：**Rust 与前端对着同一份 fixture**。
//!
//! **为什么要有这份 fixture**：「模型输出 → 事件载荷」这个中继段
//! 原先散在命令里，**没有任何断言**——键名写错要等真机上前端才发现。
//! 现在载荷的形状由纯函数产出，这里断言它**逐字**等于 fixture 里的形状；
//! 前端那边（`src/api/__tests__/article.test.ts`）读**同一个文件**。
//!
//! **红的方向**：改 fixture → **两边同时红**；
//! 改 Rust 实现 → **Rust 侧先红**，改完 fixture 前端侧才跟着红。

use ip_desk_lib::commands::article::stream_chunk;
use ip_desk_lib::commands::rewrite::{
    variant_chunk, variant_ready, JOB_REWRITE, VARIANT_EVENT, VARIANT_READY_EVENT,
};
use ip_desk_lib::domain::platform::display_name;
use ip_desk_lib::models::{Platform, PlatformVariant};

const FIXTURE: &str = include_str!("fixtures/stream_contract.json");

fn fixture() -> serde_json::Value {
    serde_json::from_str(FIXTURE).expect("fixture 必须是合法 JSON")
}

/// 取 fixture 里的一个字符串值。**键名写进 panic 消息**。
///
/// 只说「应是字符串」的话，红了也不知道是**缺了哪个键**——
/// 将来加了第五个平台而忘了改 fixture，读者只能自己猜。
fn fixture_str<'a>(obj: &'a serde_json::Value, key: &str) -> &'a str {
    obj.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("fixture 里 {key} 缺失或不是字符串"))
}

#[test]
fn the_stream_chunk_matches_the_fixture() {
    let f = fixture();
    let got = serde_json::to_value(stream_chunk(11, Some(7), "正文片段", false))
        .expect("应能序列化");
    assert_eq!(got, f["streamChunk"], "正文流式载荷与契约不一致");
}

/// **`articleId` 为 `null` 的那条路径也要钉住**。
///
/// 生成过程中正文还没落库，`article_id` 就是 `None`——
/// serde 默认把它序列化成 `"articleId": null`（**键在场，值为 null**）。
///
/// **为什么钉这一档**：将来有人给它加
/// `#[serde(skip_serializing_if = "Option::is_none")]`，前端收到的就是
/// **键缺失**（`undefined`）而不是 `null`——
/// 前端类型写的是 `articleId: number | null`，
/// 判 `chunk.articleId === null` 会是 `false`，于是**走错分支**，
/// 而当时**没有任何测试会红**。
#[test]
fn the_stream_chunk_with_no_article_keeps_the_null_key() {
    let f = fixture();
    let got = serde_json::to_value(stream_chunk(11, None, "正文片段", false))
        .expect("应能序列化");
    // **键必须在场**：值是 `null` 与「键整个没有」是**两回事**。
    assert!(
        got.get("articleId").is_some(),
        "articleId 键必须在场，值才轮得到是 null"
    );
    assert_eq!(
        got["articleId"],
        serde_json::Value::Null,
        "articleId 为 null 时必须序列化成 null 而不是别的值"
    );
    assert_eq!(
        got, f["streamChunkNull"],
        "正文流式载荷（文章未落库）与契约不一致"
    );
}

#[test]
fn the_variant_chunk_matches_the_fixture() {
    let f = fixture();
    let got = serde_json::to_value(variant_chunk(12, 7, Platform::Wechat, "片段", false))
        .expect("应能序列化");
    assert_eq!(got, f["variantChunk"], "平台版本流式载荷与契约不一致");
}

#[test]
fn the_variant_ready_matches_the_fixture() {
    let f = fixture();
    let v = PlatformVariant {
        platform: Platform::Wechat,
        title: "标题".into(),
        content_md: "正文".into(),
        word_count: 2,
        created_at: "2026-12-14 10:00:00".into(),
    };
    let got = serde_json::to_value(variant_ready(12, 7, Platform::Wechat, v))
        .expect("应能序列化");
    assert_eq!(got, f["variantReady"], "平台版本回执与契约不一致");
}

#[test]
fn the_event_names_match_the_fixture() {
    let f = fixture();
    let events = &f["events"];
    assert_eq!(VARIANT_EVENT, fixture_str(events, "variant"));
    assert_eq!(VARIANT_READY_EVENT, fixture_str(events, "variantReady"));
    assert_eq!(
        ip_desk_lib::commands::article::STREAM_EVENT,
        fixture_str(events, "stream")
    );
    assert_eq!(
        JOB_REWRITE,
        fixture_str(events, "rewriteJob"),
        "平台改写的进度 job 名与契约不一致"
    );
}

/// 平台的中文显示名**两端各写了一份**（Rust 的 `display_name` 与
/// 前端的 `PLATFORM_LABELS`），各改一处不会互相报错——这里对着 fixture 钉住。
#[test]
fn the_platform_display_names_match_the_fixture() {
    let f = fixture();
    for p in Platform::ALL {
        let key = p.as_str();
        assert_eq!(
            display_name(p),
            fixture_str(&f["platformLabels"], key),
            "平台 {key} 的显示名与契约不一致"
        );
    }
}

/// **平台的顺序也是契约**：界面上的四个 tab 就是这个顺序。
///
/// **为什么不能靠 `platformLabels` 的键序**：JSON 对象的键序
/// **两侧不一样**——Rust 侧 `serde_json` 的 `Map` 默认是 `BTreeMap`
/// （**字母序**），JS 侧 `JSON.parse` 是**插入序**。
/// 拿对象键序当顺序，两边**根本对不上**，等于没钉。
///
/// 所以顺序单独用**数组**这一份数据来钉。
#[test]
fn the_platform_order_matches_the_fixture() {
    let f = fixture();
    let got: Vec<&str> = Platform::ALL.iter().map(|p| p.as_str()).collect();
    let want: Vec<&str> = f["platformOrder"]
        .as_array()
        .expect("fixture 的 platformOrder 必须是数组")
        .iter()
        .map(|v| {
            v.as_str()
                .unwrap_or_else(|| panic!("fixture 的 platformOrder 里有一项不是字符串"))
        })
        .collect();
    assert_eq!(got, want, "平台的顺序与契约不一致");
}
