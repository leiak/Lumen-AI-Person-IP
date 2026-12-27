use crate::domain::article::STATUS_DRAFT;
use crate::domain::{article as article_store, prompt, qc};
use crate::infra::db::DbConn;
use crate::infra::llm::LlmRequest;
use crate::models::{Article, IpProfile, QualityReport};

/// 生成用的系统段。
///
/// **只是一句「怎么写」的交代**：人设、领域、语气、读者那些全在四段提示词里。
/// 系统段**不重复人设**——重复一遍等于白烧 token。
pub const GENERATE_SYSTEM: &str =
    "你是一名中文长文作者。严格按用户给出的四段提示词写作，只输出标题与正文，不要解释。";

/// **局部重写**用的系统段。
///
/// **为什么要自己的**：整篇生成的系统段说的是「只输出标题与正文」，
/// 而局部重写的用户段说的是「只重写这一段……不要加标题」。
/// 两段指令**打架**时，模型有一半的可能会听系统段的话——多吐一行标题。
/// 而那一行标题会被原样插进文章正文里（用户看到的是段落里凭空多出一个标题）。
///
/// **所以这里另起一套**：局部重写要的输出形状**根本不同**
/// （一段正文，没有标题），系统段必须跟着变。
///
/// **分隔符协议**：用 `<<<` 开头、`>>>` 结尾把结果包起来。
/// 它给解析留了**唯一的确定性抓手**——见 [`extract_rewrite_body`]。
pub const REWRITE_SYSTEM: &str = "你正在改写一篇文章里的一段。只输出改写后的这一段正文本身，不要标题、不要解释、不要 markdown 标题标记。用 <<< 开头、>>> 结尾把结果包起来。";

/// 从模型输出里取出**改写后的正文**。
///
/// **返回的是「正文本身」**，不是「标题 + 正文」——
/// 局部重写要回填的是一段正文，多一行标题就会在正文里凭空多出一个标题。
///
/// **两条路**：
/// 1. **有分隔符**（`<<<` … `>>>`，取**第一个** `<<<` 与**最后一个** `>>>` 之间）：
///    这是提示词里明说的协议，是**确定性的**那一半。
///    **分隔符里是空的** → **没有正文**（返回空串），由调用方报错。
/// 2. **没有分隔符**：模型没听话。这时**不能**猜「第一行是不是标题」——
///    改写结果本来就常是一两行短句，猜错就等于**吃掉正文的第一行**，
///    那比标题混进正文更糟（见下面的说明）。
///    这时只做一件**保守**的事：剥掉开头**连续的 markdown 标题行**
///    （**真正的 ATX 标题**，判据见 [`is_atx_heading`]），其余**一个字都不动**。
///
/// **为什么绝不「丢掉第一行」**：改写结果常常就是一两行，
/// 第一行是**内容**而不是标题。丢掉它 = 静默吞掉用户选中段落的一部分，
/// 而用户完全看不出来（正文里就是少了一句话）。
/// 同样**不能**复用 [`split_title_content`]——它**永远**把第 0 行当标题，
/// 于是照样会吃掉第一行。
///
/// **宁可少修，不误伤正文**：这里的所有取舍都服从这一条。
///
/// **空结果**由调用方报错（「模型没有输出改写内容，请重试」）。
pub fn extract_rewrite_body(raw: &str) -> String {
    match delimited_body(raw.trim()) {
        Delimited::Body(body) => body,
        // **分隔符里是空的** → **没有内容**。
        // 返回空串，调用方那句「模型没有输出改写内容，请重试」才生效。
        Delimited::Empty => String::new(),
        // **没找到分隔符** → 走保守的兜底（整段当正文）。
        //
        // **这里传的是 `raw` 而不是 `raw.trim()`**：`trim()` 会把**第一行的缩进**
        // 也掐掉，于是「4 空格缩进的代码块」的第一行变成 `# 不是标题`——
        // 那行**看起来**就是标题，于是被当成标题剥掉，
        // 用户的代码就**被静默删掉了一行**。
        Delimited::Absent => strip_leading_headings(raw),
    }
}

/// 分隔符协议的**结果**。
///
/// **为什么要三态**：「没找到分隔符」与「分隔符里是空的」是**两件不同的事**：
/// - 前者 → 模型**没按协议来** → 走**保守兜底**（整段当正文）；
/// - 后者 → 模型**按协议来了，却没写内容** → **没有正文**，
///   该由调用方报「模型没有输出改写内容，请重试」。
///
/// 合成一个 `Option` 的话，这两种情况都会变成 `None`——
/// 于是「分隔符里是空的」被当成「模型没听话」，`<<<>>>` 会被**原样写进正文**。
enum Delimited {
    /// 没找到成对的分隔符 → 走兜底（把整段当正文）。
    Absent,
    /// 找到了分隔符，但区间是空的 → **没有内容**。
    Empty,
    /// 找到了分隔符，正文就是它。
    Body(String),
}

/// 取 `<<<` 与 `>>>` 之间的内容。
///
/// **取舍**：取的是**第一个** `<<<` 与**最后一个** `>>>` 之间。
/// 模型要是**忘了收尾**（只吐了 `<<<` 却没吐 `>>>`），整段都会被丢掉；
/// 模型要是**正文里出现了 `>>>`**，尾于最后一个 `>>>` 的内容会被丢掉。
///
/// **这个取舍是有意的**：协议是提示词里明说的（`<<<` 开头、`>>>` 结尾），
/// 改行为就得引入「像启发式」的猜法——而猜错就是**改坏正文**。
/// 「宁可少修，不误伤正文」在这里表现为：**宁可少取，不乱猜**。
fn delimited_body(text: &str) -> Delimited {
    let Some(open) = text.find("<<<") else {
        return Delimited::Absent;
    };
    let Some(close) = text.rfind(">>>") else {
        return Delimited::Absent;
    };
    // 分隔符必须**前后各留出内容**：开头的 `<<<` 在 `>>>` 之后就不算了。
    if open + 3 > close {
        return Delimited::Absent;
    }
    let body = text[open + 3..close].trim();
    // 分隔符里是空的 → **没有内容**（不是「模型没按协议来」）。
    if body.is_empty() {
        return Delimited::Empty;
    }
    Delimited::Body(body.to_string())
}

/// 判断一行是不是 markdown 的 **ATX 标题**。
///
/// **CommonMark 的规则**：`#` 1..=6 个，其后必须是**行尾或空格/制表符**。
///
/// **为什么不能只看「以 `#` 开头」**：`#标签` 是**行内 hashtag**，不是标题。
/// 把它当标题剥掉 = **静默吞掉正文的第一行**，而用户完全看不出来。
/// 局部重写的结果第一行经常就是 `#今日话题` 这种行内 hashtag。
///
/// **七个井号也不是标题**：ATX 标题最多 6 个 `#`，再多就只是正文。
///
/// **缩进 4 列及以上也不是标题**：按 CommonMark，那是**缩进代码块**
/// （代码块里的 `#` 是**代码的一部分**，不是标题）。
/// 把它当标题剥掉 = **静默删掉了用户的一段代码**。
fn is_atx_heading(line: &str) -> bool {
    // **先判缩进**：`trim_start()` 会把缩进**全去掉**，
    // 不先拦一道的话，`    # 不是标题`（4 空格 = 代码块）会被当成标题。
    if indent_columns(line) >= 4 {
        return false;
    }
    let t = line.trim_start();
    // `#` 是 ASCII 单字节，所以**字符数 == 字节下标**，`&t[hashes..]` 安全。
    let hashes = t.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&hashes) {
        return false;
    }
    let rest = &t[hashes..];
    rest.is_empty() || rest.starts_with([' ', '\t'])
}

/// 算一行的**缩进列数**（CommonMark 的列宽算法）。
///
/// **空格**算 1 列；**制表符**跳到下一个 4 的倍数（`4 - (cols % 4)`）——
/// 所以行首那个制表符是 4 列（正好够格进缩进代码块），
/// 而已经缩了 1 列的制表符只占 3 列。
///
/// **为什么按「列」不按「字符数」**：制表符的宽度**取决于它落在哪一列**，
/// 按字符数算会把 `\t# 标题` 误判成 1 列缩进（= 标题），
/// 而它其实是 4 列缩进（= 代码块）。
fn indent_columns(line: &str) -> usize {
    let mut cols = 0usize;
    for c in line.chars() {
        match c {
            ' ' => cols += 1,
            '\t' => cols += 4 - (cols % 4),
            _ => break,
        }
    }
    cols
}

/// 剥掉开头**连续的 markdown 标题行**（**真正的 ATX 标题**），其余一字不动。
///
/// **只剥开头**：正文中间出现的 `#`（比如话题标签）不是标题。
///
/// **判据是 [`is_atx_heading`]**，不是「以 `#` 开头」——
/// `#标签` 是行内 hashtag，剥掉它就是**静默吞掉正文的第一行**。
fn strip_leading_headings(text: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut seen_body = false;
    for line in text.lines() {
        // **开头的空行不算正文**：它们只是把标题往后推了几行。
        // 跳过它们，标题区才继续往后延——
        // 否则模型在标题前面多吐一个空行，那行标题就剥不掉了。
        if !seen_body && line.trim().is_empty() {
            continue;
        }
        if !seen_body && is_atx_heading(line) {
            continue;
        }
        seen_body = true;
        kept.push(line);
    }
    // **只掐尾部**：两头都掐会把**第一行的缩进**也掐掉，
    // 而那正是「这一行是代码块里的代码」的信号——
    // 掐掉等于**改了正文**（代码块的第一行会被提成标题）。
    kept.join("\n").trim_end().to_string()
}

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
///
/// **首尾的处理各不相同**：
/// - **原文的首部一律不动**（**标题那一步看的必须是原文**；正文那一份的首部
///   在**标题定下来之后**才由 `trim_start()` 去掉空行）：`trim()` 会把开头的空行也吃掉，于是
///   「第一行是空行」这件事根本不会发生——第一行变成了后面那行非空内容，
///   标题就被「猜」出来了，正是这段注释说不许做的事。
///   原文开头的空行原样留着，让「标题留空」这条规则真的能生效。
/// - **尾部只去换行**：模型输出末尾常带换行，那要去掉；
///   但**行尾的空格不能去**——那两个空格是 Markdown 的**硬换行**，
///   去了就没了（终审 P2-23）。
///
/// **已知取舍**：正文末尾若是「只含空白的行」（例如 `内容\n  \n`），
/// 那个空行会**留着**（结果是 `内容\n  `）。
/// 本仓库的规矩是「**宁可少修，不误伤正文**」——
/// 那两个空格**可能**就是硬换行，删掉它就是误伤正文，所以不删。
pub fn split_title_content(raw: &str) -> (String, String) {
    // **只去尾部的换行，不去尾部的空格**：
    // 行尾那两个空格是 Markdown 的硬换行，去掉就没了（终审 P2-23）。
    let cleaned = raw.trim_end_matches(['\r', '\n']).trim_start_matches('\u{feff}');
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
    (
        title,
        body.join("\n")
            .trim_start()
            .trim_end_matches(['\r', '\n'])
            .to_string(),
    )
}

/// 把质检结果拼成一篇**待入库**的文章（**不写库**）。
///
/// **为什么要拆出来**：写库之前要再问一次「用户是不是取消了」——
/// 那个问题必须问在**质检之后、插库之前**。不拆的话，
/// 「问」与「写」之间隔着整个质检过程（几十到几百毫秒），
/// 那个窗口里取消会被受理、结果却照样落库（终审 P1-7）。
///
/// **拆出来的另一个好处**：调用方能自己决定**写不写**——
/// 命令层要在这里插一道「取消了吗」的检查。
///
/// **下面四条落库不变量就挂在里**（**生产路径走的就是它**：
/// `build_draft` + `article_store::insert`）：
///
/// 1. **落库顺序**：先质检再落库——质检报告要写进 `article.quality_note`，
///    所以必须先拿到报告再插。
/// 2. **命中禁用词也照常落库**（状态 `draft`）：拦截的语义是
///    「改干净之前存不进草稿」，不是「不生成」。
///    真正拒绝的是 `save_draft`——见 `domain::qc::blocked_message`。
/// 3. **`sim_score` 显式写**：报告里的 `sim_score` 是 `Option<f64>`，
///    「没比过」时是 `None`——省略这一列会存成 `0.0`（列默认值），
///    「没比过」与「打了 0 分」就混成了一件事。
/// 4. **不写 `created_at` / `updated_at`**：两列由数据库默认值填充。
///
/// **字数区间从外面传进来**：质检要按「这篇文章用的那一份」判
/// （提示词版本能覆盖区间），所以这里不能自己写死默认值。
/// **`None` = 用默认区间**（`prompt::DEFAULT_WORD_RANGE`）。
pub fn build_draft(
    profile: &IpProfile,
    material_id: Option<i64>,
    title: &str,
    content: &str,
    history: &[String],
    word_range: Option<&str>,
) -> Result<(Article, QualityReport), String> {
    let report = qc::check(&qc::QcInput {
        profile,
        title,
        content,
        history,
        word_range,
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
    Ok((draft, report))
}

/// 质检并落库。**给「不关心取消」的调用方用**。
///
/// **现在只有测试在调它**——生产路径走的是 `build_draft` + `article_store::insert`
/// （命令层要在质检与插库之间插一道取消检查）。
///
/// **那四条落库不变量写在 [`build_draft`] 上**（生产路径走的是它）：
/// 落库顺序／命中禁用词也照常落库／`sim_score` 显式写／不写 `created_at`。
pub fn store_generated(
    conn: &DbConn,
    profile: &IpProfile,
    material_id: Option<i64>,
    title: &str,
    content: &str,
    history: &[String],
) -> Result<(Article, QualityReport), String> {
    // **没有版本**：这条路径只在测试里用（生产走 `build_draft` + `article_store::insert`），
    // 没有「提示词版本」的概念，字数区间按默认的判。
    let (draft, report) = build_draft(profile, material_id, title, content, history, None)?;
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

    /// **正文末尾的 Markdown 硬换行不许被切掉**。
    ///
    /// **为什么要这条**：Markdown 的硬换行是「行尾两个空格」。
    /// `trim_end()` 会把**行尾的空格**也去掉——那处硬换行就没了，
    /// 贴到平台上变成两段而不是一段。
    ///
    /// **这条钉的是「入库前的第一站」**：拆标题与正文这一步要是吃了
    /// 行尾空格，后面再怎么改 trim 都救不回来。
    #[test]
    fn the_trailing_hard_line_break_survives_the_split() {
        let (_title, content) =
            split_title_content("幂等设计三问\n\n第一问是什么\n第二问怎么做  \n");
        assert!(
            content.ends_with("第二问怎么做  "),
            "正文末尾行尾的那两个空格不许被切掉: {content:?}"
        );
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

    /// **没有分隔符时，正文的第一行不许被吃掉**。
    ///
    /// 改写结果本来就常是一两行短句——第一行是**内容**，不是标题。
    /// 「丢掉第一行」这种做法会静默吞掉用户选中段落的一部分，
    /// 而用户完全看不出来（正文里就是少了一句话）。
    #[test]
    fn a_rewrite_without_delimiters_keeps_every_line() {
        let body = extract_rewrite_body("改写后的第一行\n改写后的第二行");
        assert!(
            body.contains("改写后的第一行"),
            "第一行是正文，不许被当成标题丢掉，实际: {body}"
        );
        assert!(
            body.contains("改写后的第二行"),
            "第二行也不许丢，实际: {body}"
        );
        assert_eq!(body, "改写后的第一行\n改写后的第二行");
    }

    /// **模型多吐了一行 markdown 标题时，那行标题不许进正文**。
    ///
    /// 标题混进正文里，用户看到的是段落里凭空多出一个标题。
    #[test]
    fn a_leading_markdown_heading_is_stripped_from_the_rewrite_body() {
        let body = extract_rewrite_body("## 标题\n\n正文");
        assert!(
            !body.contains("## 标题"),
            "标题行不该混进正文，实际: {body}"
        );
        assert!(
            !body.contains("标题"),
            "标题一个字都不该进正文，实际: {body}"
        );
        assert_eq!(body, "正文");
    }

    /// **按分隔符协议取正文**。
    #[test]
    fn a_delimited_rewrite_yields_the_wrapped_body() {
        assert_eq!(extract_rewrite_body("<<<正文内容>>>"), "正文内容");
        // 分隔符里有多余的空白，要去掉。
        assert_eq!(extract_rewrite_body("<<<  正文内容  >>>"), "正文内容");
    }

    /// **分隔符里是空的** → **没有正文**（返回空串）。
    ///
    /// 模型**按协议来了，却没写内容**——这不是「模型没按协议来」。
    /// 返回空串，调用方那句「模型没有输出改写内容，请重试」才生效。
    ///
    /// **不能**把 `<<<` 与 `>>>` 本身当成正文（那等于把分隔符写进文章）。
    #[test]
    fn an_empty_delimited_rewrite_yields_no_body() {
        assert_eq!(extract_rewrite_body("<<<>>>"), "");
        assert_eq!(extract_rewrite_body("<<< >>>"), "");
        assert_eq!(extract_rewrite_body("<<< \n >>>"), "");
    }

    /// **`#标签` 是行内 hashtag，不是标题**——第一行**必须保留**。
    ///
    /// 局部重写的结果第一行经常就是 `#今日话题` 这种行内 hashtag。
    /// 把它当标题剥掉 = **静默吞掉正文的第一行**，而用户完全看不出来。
    #[test]
    fn a_hashtag_on_the_first_line_is_not_stripped() {
        let body = extract_rewrite_body("#标签\n正文");
        assert_eq!(
            body, "#标签\n正文",
            "行内 hashtag 不是标题，第一行必须保留"
        );
    }

    /// **`# 标题`（井号后有空格）才是标题**——那一行**必须被剥掉**。
    ///
    /// 这是上面那条的**对照**：两条合起来才把判据钉死
    /// （只看「以 `#` 开头」的话，上面那条会红）。
    #[test]
    fn a_real_atx_heading_on_the_first_line_is_stripped() {
        assert_eq!(extract_rewrite_body("# 标题\n正文"), "正文");
        assert_eq!(extract_rewrite_body("## 标题\n正文"), "正文");
    }

    /// **七个井号不是标题**（ATX 最多 6 个）——保留。
    #[test]
    fn seven_hashes_are_not_a_heading() {
        let body = extract_rewrite_body("####### 七个井号\n正文");
        assert_eq!(
            body, "####### 七个井号\n正文",
            "七个井号不是 ATX 标题，不该被剥掉"
        );
    }

    /// **缩进 4 列的行是「缩进代码块」，不是标题**——必须**原样保留**。
    ///
    /// 按 CommonMark，4 空格（或一个制表符）缩进的块是**代码**，
    /// 代码里的 `#` 是**代码的一部分**。把它当标题剥掉 =
    /// **静默删掉了用户的一段代码**。
    ///
    /// **这是 `a_real_atx_heading_on_the_first_line_is_stripped` 的反向对照**：
    /// 缩进 3 列是标题（要剥），缩进 4 列是代码（要留）——
    /// 差一列，方向完全相反。
    #[test]
    fn an_indented_code_block_is_not_stripped() {
        let body = extract_rewrite_body("    # 不是标题\n正文");
        assert_eq!(
            body, "    # 不是标题\n正文",
            "4 空格缩进的是代码块，不该被剥掉，实际: {body}"
        );
    }

    /// **缩进 3 列仍然是标题**——要剥掉。
    ///
    /// CommonMark 允许标题**最多缩进 3 列**；4 列才变成代码块。
    /// 少了这条，`an_indented_code_block_is_not_stripped` 那种
    /// 「一律按缩进拒掉」的写法也能全绿——那会把 3 缩进的真标题留在正文里。
    #[test]
    fn a_three_space_indented_heading_is_stripped() {
        assert_eq!(extract_rewrite_body("   # 是标题\n正文"), "正文");
    }

    /// **行首一个制表符 = 4 列缩进 = 代码块**——保留。
    ///
    /// **为什么单独一条**：制表符的宽度**取决于它落在哪一列**。
    /// 按「字符数」算缩进的话，`\t# x` 会被当成 1 列缩进（= 标题）而剥掉，
    /// 那就**删掉了用户的一段代码**。
    #[test]
    fn a_tab_indented_line_is_not_stripped() {
        let body = extract_rewrite_body("\t# 不是标题\n正文");
        assert_eq!(
            body, "\t# 不是标题\n正文",
            "制表符缩进 4 列，是代码块，不该被剥掉，实际: {body}"
        );
    }

    /// **正文中间出现的 `#` 不是标题**，不许被剥掉。
    ///
    /// 只剥**开头连续**的标题行——中间的 `#` 是内容的一部分。
    #[test]
    fn a_hash_inside_the_body_is_not_stripped() {
        let body = extract_rewrite_body("正文第一行\n# 中间的话题标签\n正文第二行");
        assert!(
            body.contains("# 中间的话题标签"),
            "正文中间的 # 行不该被剥掉，实际: {body}"
        );
    }

    /// **空输出** → 空串（由调用方报「模型没有输出改写内容，请重试」）。
    #[test]
    fn an_empty_rewrite_yields_an_empty_body() {
        assert_eq!(extract_rewrite_body(""), "");
        assert_eq!(extract_rewrite_body("   \n  "), "");
    }

    /// **系统段里不许出现「IP」**。
    ///
    /// **为什么这条护栏放在这个文件里**：护栏要守着**常量所在的文件**——
    /// `domain/prompt.rs` 那条只扫它自己的四个模板常量，
    /// 扫不到这里的 `GENERATE_SYSTEM` 与 `REWRITE_SYSTEM`。
    /// 今天两个常量都没「IP」，但护栏护不住就等于没护。
    ///
    /// **为什么禁**：模型很容易把「IP」理解成网络协议，
    /// 于是整篇文章去谈网络协议而不是个人品牌的内容创作。
    #[test]
    fn the_system_prompts_never_contain_ip() {
        for (name, sys) in [
            ("GENERATE_SYSTEM", GENERATE_SYSTEM),
            ("REWRITE_SYSTEM", REWRITE_SYSTEM),
        ] {
            assert!(
                !sys.to_uppercase().contains("IP"),
                "{name} 里出现了「IP」，实测会把模型带偏到网络协议：{sys}"
            );
        }
    }
}
