//! 跨语言流式载荷契约：**Rust 与前端对着同一份 fixture**。
//!
//! **为什么要有这份 fixture**：「模型输出 → 事件载荷」这个中继段
//! 原先散在命令里，**没有任何断言**——键名写错要等真机上前端才发现。
//! 现在载荷的形状由纯函数产出，这里断言它**逐字**等于 fixture 里的形状；
//! 前端那边（`src/api/__tests__/article.test.ts`）读**同一个文件**。
//! 改一边，另一边就红。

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

#[test]
fn the_stream_chunk_matches_the_fixture() {
    let f = fixture();
    let got = serde_json::to_value(stream_chunk(11, Some(7), "正文片段", false))
        .expect("应能序列化");
    assert_eq!(got, f["streamChunk"], "正文流式载荷与契约不一致");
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
    assert_eq!(
        VARIANT_EVENT,
        f["events"]["variant"].as_str().expect("应是字符串")
    );
    assert_eq!(
        VARIANT_READY_EVENT,
        f["events"]["variantReady"].as_str().expect("应是字符串")
    );
    assert_eq!(
        ip_desk_lib::commands::article::STREAM_EVENT,
        f["events"]["stream"].as_str().expect("应是字符串")
    );
    assert_eq!(
        JOB_REWRITE,
        f["events"]["rewriteJob"].as_str().expect("应是字符串"),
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
            f["platformLabels"][key].as_str().expect("应是字符串"),
            "平台 {key} 的显示名与契约不一致"
        );
    }
}
