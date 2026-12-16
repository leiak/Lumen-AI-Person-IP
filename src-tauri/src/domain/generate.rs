use crate::domain::{article as article_store, prompt, qc};
use crate::infra::db::DbConn;
use crate::infra::llm::LlmRequest;
use crate::models::{Article, IpProfile, QualityReport};

/// 草稿状态。`article.status` 的 CHECK 约束允许它。
pub const STATUS_DRAFT: &str = "draft";

/// 生成用的系统段。
///
/// **只是一句「怎么写」的交代**：人设、领域、语气、读者那些全在四段提示词里。
/// 系统段**不重复人设**——重复一遍等于白烧 token。
pub const GENERATE_SYSTEM: &str =
    "你是一名中文长文作者。严格按用户给出的四段提示词写作，只输出标题与正文，不要解释。";

/// 拼一次生成请求。
///
/// **用户段就是四段提示词拼出来的完整提示词**（`prompt::build` 的 `full`），
/// 不再拆开——拆开就等于把「系统段」的内容又抄一遍。
pub fn build_request(
    profile: &IpProfile,
    options: &prompt::PromptOptions<'_>,
    model: &str,
    temperature: f64,
    max_tokens: i64,
) -> LlmRequest {
    let preview = prompt::build(profile, options);
    LlmRequest {
        system: GENERATE_SYSTEM.to_string(),
        user: preview.full,
        model: model.to_string(),
        temperature,
        max_tokens,
    }
}

/// 把 JS 的 **UTF-16 下标**换成 Rust 的**字节下标**。
///
/// **为什么**：前端 `selectionStart` / `selectionEnd` 是 UTF-16 code unit 下标，
/// Rust 的 `&str` 是**字节**下标。中文一个字在 JS 里是 1 个 code unit、
/// 在 Rust 里是 3 个字节——直接当字节下标用会切在字符中间，`&str` 切片直接 panic。
///
/// 返回 `None` = **越界**，或落在一个代理对（emoji）中间。
/// 调用方必须把它变成一句中文错误，**不许 panic**。
pub fn utf16_to_byte_offset(text: &str, utf16_offset: usize) -> Option<usize> {
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if units == utf16_offset {
            return Some(byte_idx);
        }
        units += ch.len_utf16();
        if units > utf16_offset {
            // 落在一个代理对中间：那里没有合法的字节边界。
            return None;
        }
    }
    if units == utf16_offset {
        return Some(text.len());
    }
    None
}

/// 用 `replacement` 替换 UTF-16 区间 `[start, end)`。
///
/// **两端都必须换算成功才动手**：只换算一端就切片，切出来的正文是半截的，
/// 而用户看不出来。
pub fn replace_utf16_range(
    text: &str,
    start: usize,
    end: usize,
    replacement: &str,
) -> Result<String, String> {
    if start > end {
        return Err("选区起点不能大于终点".to_string());
    }
    let s = utf16_to_byte_offset(text, start)
        .ok_or_else(|| "选区起点不在正文范围内，请重新选中".to_string())?;
    let e = utf16_to_byte_offset(text, end)
        .ok_or_else(|| "选区终点不在正文范围内，请重新选中".to_string())?;
    let mut out = String::with_capacity(text.len() + replacement.len());
    out.push_str(&text[..s]);
    out.push_str(replacement);
    out.push_str(&text[e..]);
    Ok(out)
}

/// 把模型输出拆成标题与正文。
///
/// **模型按提示词输出「标题 + 空行 + 正文」**（见 `prompt::CURRENT_TEMPLATE`）：
/// 第一行是标题，其余是正文。
///
/// 标题前的 `#` 会被去掉：模型很爱输出 Markdown 标题标记，
/// 而 `article.title` 是纯文本，前端直接显示它。
///
/// **第一行是空行时标题留空**（不往后找）：标题是给人看的，
/// 猜一个「第一段非空行」当标题，常常把正文第一句当成了标题。
/// 标题为空时由调用方报错，让用户重试。
pub fn split_title_content(raw: &str) -> (String, String) {
    // **只去尾不去头**：`trim()` 会把开头的空行也吃掉，于是「第一行是空行」
    // 这件事根本不会发生——第一行变成了后面那行非空内容，标题就被「猜」出来了，
    // 正是这段注释说不许做的事。这里只去掉尾部空白（模型输出末尾常带换行），
    // 开头的空行原样留着，让「标题留空」这条规则真的能生效。
    let cleaned = raw.trim_end().trim_start_matches('\u{feff}');
    let mut title = String::new();
    let mut body: Vec<&str> = Vec::new();
    for (idx, line) in cleaned.lines().enumerate() {
        if idx == 0 {
            let t = line.trim().trim_start_matches('#').trim();
            if !t.is_empty() {
                title = t.to_string();
                continue;
            }
        }
        body.push(line);
    }
    (title, body.join("\n").trim().to_string())
}

/// 质检 + 落库：把生成出来的正文存成一篇草稿。
///
/// **落库顺序**：先质检再落库——质检报告要写进 `article.quality_note`，
/// 所以必须先拿到报告再插。
///
/// **命中禁用词也照常落库**（状态 `draft`）：拦截的语义是
/// 「改干净之前存不进草稿」，不是「不生成」。
/// 真正拒绝的是 `save_draft`——见 `domain::qc::blocked_message`。
///
/// **`sim_score` 显式写**：报告里的 `sim_score` 是 `Option<f64>`，
/// 「没比过」时是 `None`——省略这一列会存成 `0.0`（列默认值），
/// 「没比过」与「打了 0 分」就混成了一件事。
///
/// **不写 `created_at` / `updated_at`**：两列由数据库默认值填充。
pub fn store_generated(
    conn: &DbConn,
    profile: &IpProfile,
    material_id: Option<i64>,
    title: &str,
    content: &str,
    history: &[String],
) -> Result<(Article, QualityReport), String> {
    let report = qc::check(&qc::QcInput {
        profile,
        title,
        content,
        history,
    });
    let note = serde_json::to_string(&report).map_err(|e| {
        tracing::error!(error = %e, "序列化质检报告失败");
        "序列化质检报告失败".to_string()
    })?;
    let draft = Article {
        id: 0,
        ip_id: profile.id,
        material_id,
        prompt_id: None,
        title: title.to_string(),
        content_md: content.to_string(),
        variants: None,
        status: STATUS_DRAFT.to_string(),
        quality_note: Some(note),
        content_words: report.words,
        sim_score: report.sim_score,
        created_at: None,
        updated_at: None,
    };
    let stored = article_store::insert(conn, &draft)?;
    Ok((stored, report))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::db::{conn, DbPool};
    use crate::models::IpProfile;

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    fn profile() -> IpProfile {
        IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            catchphrases: Some("一起交流".into()),
            banned_words: Some("最好".into()),
            ..Default::default()
        }
    }

    /// 造一个已落库的人设。
    fn seed_profile(pool: &DbPool) -> IpProfile {
        crate::domain::ip_profile::save(pool, &profile()).expect("建人设")
    }

    /// 纯 ASCII：UTF-16 下标 == 字节下标。
    #[test]
    fn utf16_offsets_match_byte_offsets_for_ascii() {
        let text = "hello";
        assert_eq!(utf16_to_byte_offset(text, 0), Some(0));
        assert_eq!(utf16_to_byte_offset(text, 3), Some(3));
        assert_eq!(utf16_to_byte_offset(text, 5), Some(5));
        assert_eq!(utf16_to_byte_offset(text, 6), None, "越界应是 None");
    }

    /// **中文一个字是 3 个字节，但只占 1 个 UTF-16 码元**。
    ///
    /// 这是整套局部重写最容易踩的坑：把 JS 下标当字节下标用会切在字中间。
    #[test]
    fn utf16_offsets_are_not_byte_offsets_for_chinese() {
        let text = "中文测试";
        assert_eq!(utf16_to_byte_offset(text, 0), Some(0));
        assert_eq!(utf16_to_byte_offset(text, 1), Some(3), "第二个字在第 3 个字节");
        assert_eq!(utf16_to_byte_offset(text, 4), Some(12), "整串是 12 个字节");
    }

    /// 落在一个代理对（emoji）中间 → `None`。
    ///
    /// JS 的 `selectionStart` **不会**落在代理对中间，但前端传错下标时可能。
    /// 那里没有合法的字节边界，返回 `None` 让调用方报中文错误，
    /// 而不是 panic。
    #[test]
    fn an_offset_inside_a_surrogate_pair_is_rejected() {
        let text = "a😀b";
        assert_eq!(utf16_to_byte_offset(text, 1), Some(1), "a 之后");
        assert_eq!(utf16_to_byte_offset(text, 2), None, "落在代理对中间");
        assert_eq!(utf16_to_byte_offset(text, 3), Some(5), "😀 之后");
    }

    /// 用 UTF-16 下标替换中文区间，替换后其余内容一字不动。
    #[test]
    fn replace_by_utf16_range_keeps_the_rest_intact() {
        let text = "前面中文后面";
        // 「中文」是第 2、3 个码元（字节 3..9）。
        let out = replace_utf16_range(text, 2, 4, "改写").expect("替换");
        assert_eq!(out, "前面改写后面");
    }

    /// 越界时返回**中文错误**，不是 panic。
    #[test]
    fn replacing_an_out_of_range_selection_fails_in_chinese() {
        let err = replace_utf16_range("正文", 0, 99, "x").expect_err("越界应报错");
        assert!(err.contains("选区"), "实际: {err}");
        assert!(!err.contains("panic"), "实际: {err}");
    }

    /// 起点大于终点 → 报错。
    #[test]
    fn a_reversed_selection_is_rejected() {
        let err = replace_utf16_range("正文", 2, 1, "x").expect_err("反了应报错");
        assert!(err.contains("起点"), "实际: {err}");
    }

    /// 模型输出「标题 + 空行 + 正文」→ 拆成标题与正文。
    #[test]
    fn the_title_is_the_first_line_and_the_body_is_the_rest() {
        let (title, content) = split_title_content("幂等设计三问\n\n第一问是什么\n第二问怎么做");
        assert_eq!(title, "幂等设计三问");
        assert_eq!(content, "第一问是什么\n第二问怎么做");
    }

    /// 标题前的 `#` 要去掉。
    #[test]
    fn a_markdown_heading_marker_is_stripped_from_the_title() {
        let (title, _content) = split_title_content("## 幂等设计三问\n\n正文");
        assert_eq!(title, "幂等设计三问");
    }

    /// 第一行是空行时，标题留空（**不猜**）。
    #[test]
    fn an_empty_first_line_leaves_the_title_empty() {
        let (title, content) = split_title_content("\n正文第一句");
        assert_eq!(title, "", "标题不该猜");
        assert_eq!(content, "正文第一句");
    }

    /// 落库：文章是草稿、质检报告进了 `quality_note`。
    #[test]
    fn a_generated_article_is_stored_as_a_draft_with_its_report() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let p = seed_profile(&pool);

        let content = "小步快跑\n### 一、先想清楚\n### 二、再动手\n### 三、回头看\n欢迎留言交流\n";
        let (stored, report) = store_generated(&c, &p, None, "标题", content, &[])
            .expect("落库");

        assert_eq!(stored.status, STATUS_DRAFT, "生成出来就是草稿");
        assert!(stored.quality_note.is_some(), "应存质检报告");
        assert_eq!(stored.content_words, report.words);
        assert!(stored.created_at.is_some(), "创建时间应由数据库默认值填上");
    }

    /// **「没比过」必须落成 NULL**，不是 `0.0`。
    ///
    /// 没有历史文章时相似度是 `None`；`sim_score` 的列默认值是 `0`，
    /// 省略这一列就存成了「打了 0 分」——与「没比过」混为一谈。
    #[test]
    fn an_unscored_article_stores_a_null_similarity() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let p = seed_profile(&pool);

        let (stored, report) = store_generated(&c, &p, None, "标题", "正文", &[]).expect("落库");
        assert_eq!(report.sim_score, None, "没有历史文章时是「没比过」");
        assert_eq!(stored.sim_score, None, "库里必须存成 NULL");
    }

    /// 命中禁用词的文章**照样落库**（拦截发生在保存时，不在生成时）。
    #[test]
    fn a_blocked_article_is_still_stored() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let p = seed_profile(&pool);

        let content = "这里写了最好两个字\n### 一、甲\n### 二、乙\n### 三、丙\n欢迎留言交流\n";
        let (stored, report) = store_generated(&c, &p, None, "标题", content, &[])
            .expect("命中禁用词也要落库");
        assert!(report.blocked, "应命中禁用词");
        assert_eq!(stored.status, STATUS_DRAFT, "仍是草稿");
    }
}
