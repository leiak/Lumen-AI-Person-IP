//! 平台改写：提示词组装、模型输出解析、版本的 JSON 编解码。
//!
//! **这里只放纯逻辑**（不碰数据库、不碰网络）：
//! SQL 在 `domain/article.rs`（`variants` 是 `article` 表的一列）。
//!
//! **为什么提示词不放在 `domain/prompt.rs`**：那个文件是「整篇生成」的提示词，
//! 改写是另一回事（没有历史、没有素材，只有原文与平台规格），
//! 混在一起会让两个文件都变难读。

// **协议是共用的**：`domain/prompt.rs`（整篇生成）与
// `domain/platform.rs`（平台改写）两个模板说的是同一套协议——
// 「第一行是标题、其余是正文」。这里借的是 `generate` 的那套拆分函数，
// **改一处协议要同时改两处**（否则一边改了一边没改，解析就会对不上）。
use crate::domain::generate::split_title_content;
use crate::domain::platform;
use crate::domain::prompt;
use crate::domain::qc::count_words;
use crate::infra::llm::LlmRequest;
use crate::models::{IpProfile, Platform, PlatformVariant};

/// **平台改写**用的系统段。
///
/// **只是一句「怎么写」的交代**：人设、领域、平台规格全在用户段的模板里。
/// 系统段**不重复人设**——重复一遍等于白烧 token，
/// 与 `domain/generate.rs` 的 `GENERATE_SYSTEM` 同一口径。
///
/// **输出形状写在这里**：模型读到的第一段话就是它，
/// 而「第一行是标题、其余是正文」这条协议正是 `split_title_content` 依赖的。
///
/// **与 `domain/generate.rs` 的 `REWRITE_SYSTEM`（局部重写）刻意不同名**：
/// 那个是「局部重写」的系统段（只输出一段正文、不带标题、要用 `<<< >>>` 包起来），
/// 这个是「平台改写」的系统段（只输出标题与正文）。
/// **两个调用点都是模块限定的，编译器兜不住**（同名不同义要到真用上才报），
/// 而贴错的**后果不是编译错误，是给模型发错系统段**——
/// 局部改写那段要求「不要标题、用分隔符包起来」，发给平台改写，
/// 模型会把标题包进分隔符，后面的拆分随即把标题当正文，产出直接坏掉。
/// 所以这里的名字带上「平台」二字，与局部重写那个**刻意分开**。
pub const PLATFORM_REWRITE_SYSTEM: &str =
    "你是一名中文内容改写作者。严格按用户给出的改写要求改写，只输出标题与正文（第一行是标题，其余是正文），不要解释。";

/// 组装平台改写的提示词。
///
/// **纯函数**：同样的入参永远得到同样的提示词。
///
/// **必须单遍替换**：`prompt::render` 只在**原始模板**上找占位符，
/// 插入的值原样带出去。链式 `.replace()` 是「替换完的整段文本再被下一轮扫描」，
/// 于是**用户填的内容里若恰好含有占位符，就会被二次替换**——
/// 例：人设描述（`persona`）里写「{domain}」，链式渲染的结果是「后端架构」，
/// 用户写的字被静默改掉了。
///
/// **如果**改成链式 `.replace()`，**替换顺序就是契约的一部分**——
/// 链式替换只会吃掉「先插入、后被替换」的值，换个顺序结论就变了。
/// （本模板的顺序是 persona → domain → … → title → article：
/// 标题里的字面量 `{domain}` 恰好**不会**被吃掉——domain 那一步早就过去了。）
///
/// **但现在不是链式**：`prompt::render` 是**单遍**的——按占位符名在**原始模板**上查找，
/// 插入的值原样带出去、**不再参与替换**。
/// 所以**顺序无关**：`pairs` 的先后**不影响**结果，
/// 上面那个顺序**不是**本函数的契约，**别把它当契约读**。
pub fn build_prompt(
    profile: &IpProfile,
    title: &str,
    body: &str,
    platform: Platform,
) -> String {
    let spec = platform::spec(platform);
    // `render` 的键是**不带花括号**的占位符名（它自己按 `{`/`}` 切）。
    prompt::render(
        platform::REWRITE_TEMPLATE,
        &[
            ("persona", profile.persona.trim()),
            ("domain", profile.domain.trim()),
            ("min_words", &spec.min_words.to_string()),
            ("max_words", &spec.max_words.to_string()),
            ("style", spec.style),
            ("structure", spec.structure),
            ("opening", spec.opening),
            ("ending", spec.ending),
            ("title", title.trim()),
            // **正文也 trim**：其余几个占位符的值都去了首尾空白，
            // 只有正文留着——同一份提示词里两种口径，模型会当成两回事。
            ("article", body.trim()),
        ],
    )
}

/// 组装模型请求。
///
/// **改写不重跑质检**（见计划「一、本切片已定的决策」）：
/// 平台版本是导出物，不落 `article` 表，不参与保存校验。
/// 字数按**各平台自己的区间**要求，不走全局字数区间。
pub fn build_request(
    profile: &IpProfile,
    title: &str,
    body: &str,
    platform: Platform,
    model: &str,
    temperature: f64,
    max_tokens: i64,
) -> LlmRequest {
    LlmRequest {
        // **系统段是常量，不复述人设**：用户段模板的第一行已经写着
        // 「你是{persona}，{domain}方向的内容作者」（见 `platform::REWRITE_TEMPLATE`），
        // 系统段再说一遍就是同一条请求里同一句话出现两次——白烧 token。
        system: PLATFORM_REWRITE_SYSTEM.to_string(),
        user: build_prompt(profile, title, body, platform),
        model: model.to_string(),
        temperature,
        max_tokens,
    }
}

/// 剥掉行首的模板标签（**只剥标签，不吃整行**）。
///
/// **为什么**：平台改写的模板里，原文块带着「标题：」「正文：」两行标签
/// （见 `platform::REWRITE_TEMPLATE`）。模型照着输入的形状输出时，
/// 会把这两个标签也写进结果——不剥的话，导出的 `.md` 里就多两行废话。
///
/// **全角与半角都认**：模型用哪个全看心情。
///
/// **只剥标签、保留整行**：「正文：」独占一行时剥完剩一个空行（不是把整行删掉），
/// 空行由调用方 trim 掉。
///
/// **已知形态：标签独占一行（只对标题有后果）**——模型若输出
/// 「标题：\n真标题」，`split_title_content` 取到的 title 就是「标题：」，
/// 剥完是空串，于是报「平台改写没有产出标题」。
/// **这个形态不处理**：模板已经告诉模型「先输出标题，空一行，再输出正文」，
/// 出现得很少；真要处理，就得让「标签行」与「标题行」分行后重新拼回去，
/// 那会动到「标题 + 空行 + 正文」这条**与 `domain/prompt.rs` 共用的协议**。
/// 正文那侧没有这个问题：正文的标签独占一行时，
/// 剥完剩下的空行会被 trim 掉，标签那行与正文行本来就该分开。
///
/// **有意取舍：用户自己的标题若以「标题：」开头，那一层也会被剥掉**
/// （例：标题就叫「标题：三个技巧」，而模型照着输入的形状把它原样吐了出来，
/// 剥完就只剩「三个技巧」）。
/// 这是**故意**的：留着这一层，导出的 `.md` 里就多一行废话；
/// 而平台改写产出的是**新标题**，模型的输出几乎不会正好以「标题：」开头。
/// 看到标题被削掉一层时，先想到这是这条取舍，不是 bug。
fn strip_label(text: &str, label: &str) -> String {
    let Some((first, rest)) = text.split_once('\n') else {
        return strip_label_from_line(text, label);
    };
    format!("{}\n{}", strip_label_from_line(first, label), rest)
}

/// 剥掉**一行**行首的标签。
fn strip_label_from_line(line: &str, label: &str) -> String {
    let trimmed = line.trim_start();
    for sep in ["：", ":"] {
        let prefix = format!("{label}{sep}");
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            return rest.trim_start().to_string();
        }
    }
    line.to_string()
}

/// 解析模型输出：标题 + 正文。
///
/// **`created_at` 由调用方传进来**：这个函数保持纯函数，
/// 同样的入参永远得到同样的结果（时间戳一变就不纯了）。
///
/// **模板标签要剥掉**：见 [`strip_label`]——模型照着原文块的形状输出时，
/// 会把「标题：」「正文：」一并写出来。
pub fn parse_variant(
    raw: &str,
    platform: Platform,
    created_at: &str,
) -> Result<PlatformVariant, String> {
    let (raw_title, raw_content) = split_title_content(raw);
    let title = strip_label(&raw_title, "标题").trim().to_string();
    // **正文只去首尾的换行**：行尾的两个空格是 Markdown 的硬换行，
    // `trim()` 会把它去掉（终审 P2-23）。
    let content = trim_blank_edges(&strip_label(&raw_content, "正文"));
    if title.is_empty() {
        return Err("平台改写没有产出标题".to_string());
    }
    // **正文判空用 `trim()`**：判的是「有没有真正的内容」，
    // 不是「字符串长度是不是零」——正文只含空白时也要拒绝。
    if content.trim().is_empty() {
        return Err("平台改写没有产出正文".to_string());
    }
    Ok(PlatformVariant {
        platform,
        word_count: count_words(&content),
        title,
        content_md: content,
        created_at: created_at.to_string(),
    })
}

/// 版本列表编码成 JSON（存进 `article.variants` 那一列）。
///
/// **两种含义必须分开**：
/// - **空列表** → `Ok(None)`：那一列本来就允许是 NULL，
///   存 `None` 与「没有版本」是同一件事，读回来就不用特判空串；
/// - **序列化失败** → `Err(中文文案)`：**绝不退化成空串**。
///   空串会被 [`decode_variants`] 当成「没有版本」，
///   于是「保存失败」变成「已存的全部版本被无声抹掉」——谁也看不出发生过什么。
///
/// **今天 `PlatformVariant` 只有 `String`/`i64`/枚举，`to_string` 其实不会失败**——
/// 但这条陷阱会在将来给版本加新字段（自定义序列化、地图键……）的那天
/// 变成真的数据丢失，所以现在就要钉住：**失败必须是 `Err`，不许是空串**。
pub fn encode_variants(variants: &[PlatformVariant]) -> Result<Option<String>, String> {
    if variants.is_empty() {
        return Ok(None);
    }
    encode_json(variants, "序列化平台版本").map(Some)
}

/// 把一个值序列化成 JSON（**失败必须是错误，不许退化成空串**）。
///
/// **`what` 是「被序列化的东西」的名字**（例如「序列化平台版本」），
/// 失败文案由它拼出来——**文案不许写死在这个泛型函数里**：
/// 函数是泛型的，将来被别的东西复用时，写死的文案就会说错
/// （日志与用户看到的都会指向一个不相干的东西）。
///
/// **为什么单独抽出来**：版本里今天只有 `String`/`i64`/枚举，
/// `to_string` 根本不会失败——契约写在 [`encode_variants`] 上却没有测试守得住。
/// 抽成泛型函数之后，就能用一个**必然失败**的值（JSON 的键必须是字符串，
/// 元组键编不出来）直接试那条失败路径。
///
/// **失败时只给中文文案**：英文原文只进 [`tracing`] 日志。
fn encode_json<T: serde::Serialize + ?Sized>(value: &T, what: &str) -> Result<String, String> {
    match serde_json::to_string(value) {
        Ok(s) => Ok(s),
        Err(err) => {
            // **英文原文只进日志**，不进用户可见文案。
            //
            // **用 `error!` 而不是 `debug!`**：序列化失败意味着
            // 「这一列版本**存不进去**」——**丢数据级**的问题，
            // 不是「某个值有点怪」。仓库对同一类事件的先例是
            // `domain/generate.rs` 的「序列化质检报告失败」（`error!`）。
            tracing::error!(error = %err, "{what}失败");
            Err(format!("{what}失败"))
        }
    }
}

/// 解码 `article.variants` 那一列。
///
/// **坏 JSON 不炸**：解析不出来就当没有版本——那一列是人能改的字符串容器，
/// 坏掉的时候界面该显示「没有版本」，而不是整个文章都打不开。
///
/// **但必须留一条日志**：数据坏了没人知道，用户只会看到「没有版本」，
/// 永远查不到那列 JSON 已经烂了。
///
/// **写路径不许用这个**：见 [`decode_variants_strict`]——
/// 那一列是整列覆盖的，写的时候把坏 JSON 当成「空列表」，
/// 别的平台的版本就被无声抹掉了。
pub fn decode_variants(raw: Option<&str>) -> Vec<PlatformVariant> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<PlatformVariant>>(s) {
        Ok(vs) => vs,
        Err(err) => {
            tracing::warn!(error = %err, "平台版本那一列的 JSON 坏了，按没有版本处理");
            Vec::new()
        }
    }
}

/// **严格**解码 `article.variants` 那一列（**写路径用**）。
///
/// **与 [`decode_variants`] 只差一处**：坏 JSON 是**错误**，不是「没有版本」。
///
/// **为什么写路径不容忍**：那一列是**整列覆盖**的——
/// 写路径要读出旧列表、往里加一版、再把整列写回去。
/// 若把坏 JSON 当成「空列表」，这一写就把**别的平台的版本无声抹掉**，
/// 而且**没有任何报错**（界面上那些版本卡片直接消失，用户还以为没生成过）。
/// 读路径容忍是对的（坏数据不该让整篇文章打不开），
/// **写路径必须知道旧列表是不是真的**。
///
/// **`None`（列是 NULL）与空串都算「没有版本」**：那不是「坏数据」，
/// 只是「还没存过版本」——新文章就是这样，写进去不会丢任何东西。
///
/// **失败时只给中文文案**：英文的 serde 原文只进 [`tracing`] 日志。
/// 文案里带**修复办法**（重新保存草稿会清空旧版本），
/// 让用户自己能解开这个局面，而不是只看到一句「数据坏了」。
pub fn decode_variants_strict(raw: Option<&str>) -> Result<Vec<PlatformVariant>, String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Vec::new());
    };
    match serde_json::from_str::<Vec<PlatformVariant>>(s) {
        Ok(vs) => Ok(vs),
        Err(err) => {
            // **英文原文只进日志**，不进用户可见文案。
            tracing::error!(error = %err, "平台版本那一列的 JSON 坏了");
            Err("已有的平台版本数据损坏，请先重新保存草稿以清空旧版本".to_string())
        }
    }
}

/// 把一个平台版本并进列表（**同平台覆盖旧版**，别的平台留着）。
///
/// **覆盖之后新版本排在最后**：旧的那一版被摘掉了，剩下的是别的平台，
/// 新版本追加在末尾。
///
/// **与 `domain/material.rs` 里的 `upsert` 不是一回事**：
/// 那个是「写库（有则更新）」，这个只改**内存里的列表**——
/// 落库是调用方（`domain/article.rs` 的 `save_variant`）的事。
pub fn upsert(variants: &mut Vec<PlatformVariant>, variant: PlatformVariant) {
    variants.retain(|v| v.platform != variant.platform);
    variants.push(variant);
}

/// **只去首尾的换行**，不去行尾的空格。
///
/// **为什么不能直接用 `trim()`**：`trim()` 会把**行尾的空格**也去掉——
/// 而 Markdown 的**硬换行**就是「行尾两个空格」：
/// ```text
/// 第一行␠␠
/// 第二行
/// ```
/// `trim()` 之后那两处空格没了，贴到平台上就变成两段而不是一段。
///
/// **也不能用 `trim_end()`**：它同样去行尾空格。
///
/// **只去换行**：首尾的空行是「模型多写的」，要去；
/// 行尾的空格是**内容**，要留。
///
/// **首部连行首空白一起去**：模型有时会给正文加缩进，
/// 那不是内容。**尾部只去换行**——那正是硬换行要活下来的地方。
///
/// **已知代价**：首行若是**有意的缩进**（比如 Markdown 的缩进代码块），
/// 那层缩进会被削平——这跟改之前的 `.trim()` 是同一个行为，
/// 本切片没有改变它。
fn trim_blank_edges(s: &str) -> String {
    s.trim_start().trim_end_matches(['\r', '\n']).to_string()
}

/// 导出的 Markdown 正文。
///
/// **带标题**：导出物要能直接发布，发布平台上都得先有标题再贴正文。
///
/// **正文只去首尾的换行**：行尾的两个空格是 Markdown 的硬换行，
/// `trim()` 会把它去掉（终审 P2-23）。
pub fn to_markdown(variant: &PlatformVariant) -> String {
    format!(
        "{}\n\n{}",
        variant.title.trim(),
        trim_blank_edges(&variant.content_md)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> IpProfile {
        IpProfile {
            id: 1,
            name: "老王".into(),
            domain: "职场".into(),
            persona: "十年HR，说人话".into(),
            ..Default::default()
        }
    }

    fn variant(platform: Platform, title: &str) -> PlatformVariant {
        PlatformVariant {
            platform,
            title: title.into(),
            content_md: "正文".into(),
            word_count: 2,
            created_at: "2026-12-14 10:00:00".into(),
        }
    }

    #[test]
    fn the_prompt_carries_the_platform_spec() {
        let p = build_prompt(&profile(), "原题", "原正文", Platform::Xiaohongshu);
        // **断言整句**：只断言「300-800」的话，把上下限对调成「800-300」照样绿。
        assert!(p.contains("字数 300-800 字"), "小红书的字数区间要进提示词: {p}");
        assert!(p.contains("原正文"), "原文要进提示词");
        assert!(p.contains("轻松口语"), "风格要求要进提示词");
    }

    #[test]
    fn the_prompt_does_not_leak_the_other_platforms_ranges() {
        let p = build_prompt(&profile(), "原题", "原正文", Platform::Xiaohongshu);
        assert!(!p.contains("1200-2000"), "公众号的字数区间不该串进小红书: {p}");
    }

    /// 组装出来的改写提示词里也不能有「IP」——前提是用户自己的字段里没有。
    ///
    /// **为什么要扫组装后的整条**：模板常量干净不代表拼出来的提示词干净。
    /// 平台规格（风格、结构、开头、结尾）也是我们自己写死的文案，
    /// 它们会被拼进同一份提示词——漏扫就是漏扫。
    ///
    /// **四个平台都要过**：四个平台的规格文案各不相同，
    /// 只测一个平台的话，另外三个平台里的「IP」照样漏过去。
    ///
    /// **系统段也要扫**：它是一条**独立的常量**，不在组装后的用户段里——
    /// 只扫用户段等于给了一个「已覆盖」的假象。
    #[test]
    fn the_assembled_prompt_has_no_ip_when_the_profile_has_none() {
        assert!(
            !PLATFORM_REWRITE_SYSTEM.to_uppercase().contains("IP"),
            "改写的系统段里出现了「IP」，实测会把模型带偏到网络协议: {PLATFORM_REWRITE_SYSTEM}"
        );
        for p in Platform::ALL {
            let prompt = build_prompt(&profile(), "原题", "原正文", p);
            assert!(
                !prompt.to_uppercase().contains("IP"),
                "改写提示词里出现了「IP」，实测会把模型带偏到网络协议: {prompt}"
            );
        }
    }

    /// 用户内容里恰好写着占位符时，**不能被二次替换**。
    ///
    /// 链式 `.replace()` 会把用户写的字静默改掉：
    /// 人设描述写「{domain}」，链式渲染的结果是「职场」——
    /// 用户写的字被当成了模板变量，他自己都不知道。
    ///
    /// **例子必须挑「先插入、后被替换」的那一个**：
    /// 替换顺序是 persona → domain → … → title → article，
    /// 所以「标题里写 `{domain}`」恰好**不会**被吃掉（domain 那一步早就过去了），
    /// 「正文里写 `{persona}`」也不会（正文是最后插进去的，后面没有替换了）。
    /// 拿它们当例子，链式实现照样全绿——这条护栏就白写了。
    ///
    /// 真正会被吃掉的是：**人设描述里的 `{domain}`**（persona 先、domain 后）
    /// 与**标题里的 `{article}`**（title 先、article 后）。
    #[test]
    fn user_content_containing_placeholders_is_not_resubstituted() {
        let mut prof = profile();
        // 人设描述里写着 `{domain}`：persona 先插入、domain 后替换——
        // 链式渲染会把它吃掉。
        prof.persona = "我的领域其实是 {domain}".into();
        let p = build_prompt(
            &prof,
            "标题里写了 {article}",
            "正文里写了 {persona}",
            Platform::Wechat,
        );
        assert!(
            p.contains("我的领域其实是 {domain}"),
            "用户人设描述里的占位符字面量要原样保留: {p}"
        );
        assert!(
            p.contains("标题里写了 {article}"),
            "用户标题里的占位符字面量要原样保留: {p}"
        );
        assert!(
            p.contains("正文里写了 {persona}"),
            "用户正文里的占位符字面量要原样保留: {p}"
        );
    }

    /// **系统段不许复述人设。**
    ///
    /// 用户段模板的第一行已经写着「你是{persona}，{domain}方向的内容作者」
    /// （见 `platform::REWRITE_TEMPLATE`）——系统段再说一遍，
    /// 同一条请求里同一句话出现两次，白烧 token。
    /// 与 `domain/generate.rs` 的 `GENERATE_SYSTEM` 同一口径。
    #[test]
    fn the_system_segment_does_not_repeat_the_persona() {
        let req = build_request(
            &profile(),
            "原题",
            "原正文",
            Platform::Wechat,
            "qwen3:14b",
            0.7,
            2000,
        );
        assert!(
            !req.system.contains("十年HR"),
            "系统段不该复述人设: {}",
            req.system
        );
        assert!(
            !req.system.contains("职场"),
            "系统段不该复述领域: {}",
            req.system
        );
        // 人设**要**进用户段——那是它该待的地方。
        assert!(req.user.contains("十年HR"), "人设要进用户段: {}", req.user);
    }

    /// **平台改写的请求必须带「平台改写」那一段系统段。**
    ///
    /// **为什么这条要单独钉住**：仓库里有**两段**改写的系统段——
    /// `domain/generate.rs` 的 `REWRITE_SYSTEM`（**局部重写**：只输出一段正文、
    /// 用 `<<< >>>` 包起来）与这里的 `PLATFORM_REWRITE_SYSTEM`
    /// （**平台改写**：只输出标题与正文）。它们**曾经同名**，
    /// 而两个调用点都是模块限定的，**编译器兜不住**（同名要到真用上才报）。
    ///
    /// 贴错的后果**不是编译错误，是给模型发错系统段**：
    /// 局部重写那段要求「不要标题、用分隔符包起来」，
    /// 发给平台改写，模型会把标题包进分隔符，
    /// 后面的拆分随即把标题当正文——**产出直接坏掉，且界面看不出出了什么事**。
    ///
    /// 三条断言各钉一件事：
    /// - **用哪一段**（`build_request` 的接线对不对）；
    /// - **不是哪一段**（不许是局部重写那一段）；
    /// - **内容对不对**（没有分隔符协议，且明确要求标题与正文）。
    #[test]
    fn the_platform_request_carries_the_platform_system_segment() {
        let req = build_request(
            &profile(),
            "原题",
            "原正文",
            Platform::Wechat,
            "qwen3:14b",
            0.7,
            2000,
        );
        assert_eq!(
            req.system, PLATFORM_REWRITE_SYSTEM,
            "平台改写请求的系统段必须是平台改写那一段"
        );
        assert_ne!(
            req.system, crate::domain::generate::REWRITE_SYSTEM,
            "不许把局部重写的系统段发给平台改写（那一段要标题包在分隔符里，产出会坏）"
        );
        assert!(
            !req.system.contains("<<<") && !req.system.contains(">>>"),
            "平台改写的系统段不该带局部重写的分隔符协议: {}",
            req.system
        );
        assert!(
            req.system.contains("标题") && req.system.contains("正文"),
            "平台改写的系统段要明确要求输出标题与正文: {}",
            req.system
        );
    }

    /// **模型参数要原样传下去。**
    ///
    /// 把 `model` 写死、把 `temperature` 固定成 `0.0`，界面上的设置就成了摆设，
    /// 而没有一条测试会红。
    #[test]
    fn the_request_carries_the_model_settings() {
        let req = build_request(
            &profile(),
            "原题",
            "原正文",
            Platform::Xiaohongshu,
            "qwen3:14b",
            0.35,
            4096,
        );
        assert_eq!(req.model, "qwen3:14b", "模型名要原样传下去");
        assert_eq!(req.temperature, 0.35, "温度要原样传下去");
        assert_eq!(req.max_tokens, 4096, "token 上限要原样传下去");
        // 平台规格要进**用户段**（系统段只交代「怎么写」）。
        assert!(
            req.user.contains("字数 300-800 字"),
            "平台规格要进用户段: {}",
            req.user
        );
    }

    #[test]
    fn a_variant_is_parsed_out_of_the_model_output() {
        let v = parse_variant("新标题\n\n第一段\n\n第二段", Platform::Wechat, "2026-12-14 10:00:00")
            .expect("应解析成功");
        assert_eq!(v.title, "新标题");
        assert_eq!(v.content_md, "第一段\n\n第二段");
        // **字数也要断言**：其余四个字段都断了，
        // 把 `word_count` 改成 0 或 `content.len()` 测试照样绿。
        // 口径见 `qc::count_words`（中文标点算 1 个字、ASCII 标点不算、
        // 连续的英文/数字串算 1 个字）：「第一段\n\n第二段」是 **6** 个字。
        assert_eq!(v.word_count, 6, "字数要按 count_words 的口径算");
        assert_eq!(v.platform, Platform::Wechat);
        assert_eq!(v.created_at, "2026-12-14 10:00:00");
    }

    #[test]
    fn a_missing_title_is_an_error() {
        let err = parse_variant("\n\n只有正文", Platform::Wechat, "t").unwrap_err();
        assert!(err.contains("标题"), "错误文案要指明缺了什么: {err}");
    }

    /// **「没有正文」也是一条错误分支**。
    ///
    /// 只测了缺标题那条：模型只吐一个标题就收工时，
    /// 存下去的是一个空正文的版本——导出时是个空文件。
    #[test]
    fn a_missing_body_is_an_error() {
        let err = parse_variant("只有标题", Platform::Wechat, "t").unwrap_err();
        assert!(err.contains("正文"), "错误文案要指明缺了什么: {err}");
    }

    /// **模型照抄模板标签时要把标签剥掉。**
    ///
    /// 平台改写的模板里，原文块带着「标题：」「正文：」两行标签。
    /// 模型照着输入的形状输出，就会把这两个标签也写出来——
    /// 不剥的话，导出的 `.md` 里就多两行废话。
    ///
    /// **全角与半角都认**：模型用哪个全看心情。
    #[test]
    fn the_template_labels_are_stripped_from_the_model_output() {
        let v = parse_variant(
            "标题：真的标题\n\n正文：第一段\n第二段",
            Platform::Wechat,
            "t",
        )
        .expect("应解析成功");
        assert_eq!(v.title, "真的标题", "标题前的模板标签要剥掉");
        assert_eq!(v.content_md, "第一段\n第二段", "正文前的模板标签要剥掉");
    }

    #[test]
    fn variants_survive_a_json_round_trip() {
        let vs = vec![variant(Platform::Wechat, "甲"), variant(Platform::Zhihu, "乙")];
        let raw = encode_variants(&vs)
            .expect("应能编码")
            .expect("非空列表应编出 JSON");
        let back = decode_variants(Some(&raw));
        assert_eq!(back, vs);
    }

    #[test]
    fn an_empty_list_encodes_to_none() {
        assert_eq!(encode_variants(&[]).expect("空列表不该是失败"), None);
        assert!(decode_variants(None).is_empty());
        assert!(decode_variants(Some("")).is_empty());
    }

    #[test]
    fn broken_json_reads_as_no_versions() {
        assert!(decode_variants(Some("{不是 json")).is_empty());
    }

    /// **严格解码：坏 JSON 是错误，不是「没有版本」。**
    ///
    /// **读路径容忍、写路径不容忍**：那一列是**整列覆盖**的——
    /// 写的时候把坏 JSON 当成「空列表」，别的平台的版本就被无声抹掉。
    /// 这条测试钉住严格解码的那一侧。
    ///
    /// **NULL 与空串不算坏数据**：那只是「还没存过版本」，
    /// 新文章就是这样——写进去不会丢任何东西。
    #[test]
    fn the_strict_decoder_rejects_a_broken_json() {
        let err = decode_variants_strict(Some("{不是 json")).expect_err("坏 JSON 要报错");
        assert!(err.contains("数据损坏"), "错误文案要说清是数据坏了: {err}");
        // **提示要给用户指路**：重新保存草稿会清空旧版本。
        assert!(
            err.contains("重新保存草稿"),
            "错误文案要告诉用户怎么自己解开这个局面: {err}"
        );
        // **英文原文不许外泄**：serde 的原文只进日志。
        assert!(
            !err.contains("key must be") && !err.contains("expected"),
            "错误文案不该带英文原文: {err}"
        );

        // **NULL / 空串 / 全是空白**：都算「没有版本」，不是错误。
        assert!(decode_variants_strict(None).expect("NULL 不算坏数据").is_empty());
        assert!(decode_variants_strict(Some("")).expect("空串不算坏数据").is_empty());
        assert!(
            decode_variants_strict(Some("   "))
                .expect("空白不算坏数据")
                .is_empty()
        );

        // **合法的 JSON 照旧解出来**：严格不等于「什么都不许解」。
        let vs = vec![variant(Platform::Wechat, "甲")];
        let raw = serde_json::to_string(&vs).expect("序列化");
        assert_eq!(
            decode_variants_strict(Some(&raw)).expect("合法 JSON 要解得出"),
            vs
        );
    }

    /// **序列化失败必须是错误，不许退化成空串。**
    ///
    /// 空串会被 [`decode_variants`] 当成「没有版本」——
    /// 「保存失败」于是变成「已存的全部版本被无声抹掉」，谁也看不出发生过什么。
    ///
    /// **今天 `PlatformVariant` 序列化不会失败**（只有 `String`/`i64`/枚举），
    /// 所以拿一个**必然失败**的值去试那条路径：
    /// **JSON 的键必须是字符串**，元组键必然编不出来。
    /// （顺带一提：`f64::NAN` 编出来是 `null`——**不报错**，
    ///  所以拿 NaN 当例子是错的。）
    /// **将来给版本加 `f64` 字段时，这条测试就是那天的哨兵。**
    ///
    /// **标签用测试自己的**：泛型函数里的文案不许写死，
    /// 这条断言正是钉住「文案跟着调用方给的标签走」——
    /// 把 `encode_json` 里的文案改回写死的那一句，这里立刻红。
    #[test]
    fn a_serialization_failure_is_an_error_not_an_empty_string() {
        let mut map = std::collections::HashMap::new();
        map.insert((1_i32, 2_i32), "值".to_string());
        let err = encode_json(&map, "序列化测试值").expect_err("元组做键，JSON 编不出来");
        assert_eq!(
            err, "序列化测试值失败",
            "错误文案要跟着调用方给的标签走（泛型函数不许把文案写死）"
        );
        assert!(err.contains("序列化"), "错误文案要说清是序列化失败: {err}");
        // **英文原文不许外泄**：serde 的原文只进日志。
        assert!(
            !err.contains("key must be"),
            "错误文案不该带英文原文: {err}"
        );
    }

    /// **只换掉同平台的那一版**，别的平台原样留着。
    ///
    /// **下标顺序跟着实现走**：`upsert` 是「摘掉旧的那一版、新的追加到末尾」，
    /// 所以微信那一版落在末尾（知乎那一版留在前面）。
    #[test]
    fn upsert_replaces_only_the_same_platform() {
        let mut vs = vec![variant(Platform::Wechat, "旧"), variant(Platform::Zhihu, "乙")];
        upsert(&mut vs, variant(Platform::Wechat, "新"));
        assert_eq!(vs.len(), 2);
        assert_eq!(vs[0].title, "乙");
        assert_eq!(vs[1].title, "新");
    }

    #[test]
    fn the_markdown_starts_with_the_title() {
        let md = to_markdown(&variant(Platform::Wechat, "标题"));
        assert!(md.starts_with("标题\n\n"), "导出的文件要先有标题: {md}");
    }

    /// **正文末尾的 Markdown 硬换行不许被 trim 掉**。
    ///
    /// **为什么**：Markdown 的硬换行是「行尾两个空格」。
    /// `trim()` 会把行尾空格也去掉——那两处硬换行就没了，
    /// 贴到平台上变成两段而不是一段。
    ///
    /// **这条护栏钉的是「导出的那一份」**：
    /// `to_markdown` 是**导出**走的那条路
    /// （复制那条在前端 TS 里自己拼，不经过这里）。
    #[test]
    fn the_hard_line_break_at_the_end_survives_the_trim() {
        let variant = PlatformVariant {
            platform: Platform::Wechat,
            title: "标题".into(),
            // **最后一行以两个空格结尾**——那是 Markdown 的硬换行。
            content_md: "第一行\n第二行  \n".to_string(),
            word_count: 2,
            created_at: "2026-12-20 10:00:00".into(),
        };
        let md = to_markdown(&variant);
        assert!(
            md.contains("第二行  "),
            "行尾的两个空格不许被 trim 掉: {md:?}"
        );
    }

    /// **首尾的空行要去掉**（模型多写的那些）。
    #[test]
    fn the_blank_lines_at_both_ends_are_trimmed() {
        assert_eq!(trim_blank_edges("\n\n正文\n\n"), "正文");
    }

    /// **模型输出末尾的硬换行，从原始输出一路活到导出**。
    ///
    /// **为什么要走全链路**：这条硬换行会被**三处**的 trim 盯上——
    /// `split_title_content`（`domain/generate.rs`）、`parse_variant`
    /// （`domain/rewrite.rs`）与 `to_markdown`（导出那一步）——
    /// 任一处用 `.trim()` 就会把它吃掉。
    /// 只测最后一步（手工造一个 `PlatformVariant`）的话，
    /// 上游那处照样能吃掉它，而测试照样绿。
    ///
    /// **这条钉的是「导出文件里那处硬换行还在」**。
    #[test]
    fn the_hard_line_break_survives_the_whole_way_from_the_model_output() {
        // **模型的原始输出**：最后一行以两个空格结尾。
        let raw = "标题：三个技巧\n\n正文：第一问是什么\n第二问怎么做  \n";
        let variant = parse_variant(raw, Platform::Wechat, "2026-12-20 10:00:00")
            .expect("解析模型输出");
        // **入库的那一份**就得带着硬换行。
        assert!(
            variant.content_md.contains("第二问怎么做  "),
            "入库的正文不许丢掉行尾的两个空格: {:?}",
            variant.content_md
        );
        // **导出的那一份**也得带着。
        let md = to_markdown(&variant);
        assert!(
            md.contains("第二问怎么做  "),
            "导出的正文不许丢掉行尾的两个空格: {md:?}"
        );
    }

    /// **模型只吐了空白** → 仍然报「没有产出正文」。
    ///
    /// **为什么**：trim 改成「只去换行」之后，全空白正文不再变成空串——
    /// 不改这道判断，空白输出就会变成一篇空白文章。
    #[test]
    fn a_whitespace_only_model_output_is_still_refused() {
        let err = parse_variant(
            "标题：三个技巧\n\n正文：   \n",
            Platform::Wechat,
            "2026-12-20 10:00:00",
        )
        .expect_err("只吐空白就该拒绝");
        assert!(err.contains("没有产出正文"), "错误文案要说得清: {err}");
    }
}
