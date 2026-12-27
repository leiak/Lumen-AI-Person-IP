use crate::domain::banned;
use crate::domain::ending;
use crate::domain::prompt;
use crate::domain::similarity;
use crate::models::{IpProfile, QualityReport};

/// 质检需要的输入。
pub struct QcInput<'a> {
    /// 人设（禁用词、固定观点、口头禅都从这里来）。
    pub profile: &'a IpProfile,
    /// 文章标题。
    pub title: &'a str,
    /// 正文（Markdown）。
    pub content: &'a str,
    /// 历史正文，用来比相似度。
    pub history: &'a [String],
    /// **这篇文章用的那一份字数区间**。
    ///
    /// `None` = 用默认区间（[`prompt::DEFAULT_WORD_RANGE`]）。
    ///
    /// **为什么要传进来**：质检报告里的「区间是 x-y 字」是一句
    /// **对提示词要求的断言**——提示词要求的是哪一份，就该按哪一份判。
    /// 提示词版本能覆盖字数区间，不传的话质检永远拿默认区间判，
    /// 用户看到的「字数不合格」是假的。
    pub word_range: Option<&'a str>,
}

/// 最少几个小节才算「结构完整」。
pub const MIN_SECTIONS: usize = 3;

/// 只按换行切（口头禅与固定观点是**短语**，不能按顿号切碎）。
pub fn split_lines(raw: &str) -> Vec<String> {
    raw.split(['\n', '\r'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 正文字数。
///
/// **跟中文「字数」的习惯对齐**，不是「非空白字符数」：
/// - 一个**连续的英文/数字串**算 **1** 个字（`Hello` 算 1，不是 5）；
/// - **汉字**、**中文标点**各算 1 个；
/// - **ASCII 标点与符号不算字**——Markdown 标记（`###`、`**`、`-`）
///   全是 ASCII 符号，把它们算进字数，界面上显示的字数就是虚的。
///
/// 这条数字要跟提示词里的「1200-2000 字」对齐，所以口径必须先定死。
pub fn count_words(content: &str) -> i64 {
    let mut n: i64 = 0;
    let mut in_ascii_word = false;
    for c in content.chars() {
        if c.is_whitespace() {
            in_ascii_word = false;
            continue;
        }
        if c.is_ascii_alphanumeric() {
            // **连续的英文/数字串算 1 个字**。
            if !in_ascii_word {
                n += 1;
                in_ascii_word = true;
            }
            continue;
        }
        in_ascii_word = false;
        if c.is_ascii_punctuation() {
            // Markdown 标记等，不算字。
            continue;
        }
        n += 1;
    }
    n
}

/// 从 `1200-2000 字` 里解析出 (下限, 上限)。
///
/// **解析不出来返回 (0, 0)**，由调用方当作「区间未知」处理——
/// 宁可不做字数检查，也不要用一个猜出来的区间把好稿子判成残缺。
///
/// **只给一个数字也返回 (0, 0)**：`1500 字` / `1500 字以上` 说的**不是**「正好 1500 字」，
/// 猜不出上下限。当成 `(1500, 1500)` 的话，**除了正好 1500 字以外每一篇都不合格**
/// （正文短于它报「低于下限」，长于它报「高于上限」），
/// 而报告里还会写出一句自相矛盾的「区间是 1500-1500 字」。
/// 与其猜错，不如不查（报告里会明写「未做字数检查」）。
///
/// **区间反了也返回 (0, 0)**：`(min..=max)` 是空区间时 `contains` 恒为 false，
/// 于是每一篇文章都会被判成「低于下限」。
pub fn parse_word_range(spec: &str) -> (i64, i64) {
    let nums = digit_runs(spec);
    let (min, max) = match nums.len() {
        0 => (0, 0),
        1 => (0, 0),
        _ => (nums[0], nums[1]),
    };
    if min > max {
        return (0, 0);
    }
    (min, max)
}

/// 取文本里所有**连续的数字**。
fn digit_runs(spec: &str) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    let mut cur = String::new();
    for ch in spec.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            out.push(cur.parse::<i64>().unwrap_or(0));
            cur.clear();
        }
    }
    if !cur.is_empty() {
        out.push(cur.parse::<i64>().unwrap_or(0));
    }
    out
}

/// 正文里命中的禁用词（去重、保持词表顺序）。
pub fn banned_hits(profile: &IpProfile, content: &str) -> Vec<String> {
    let words = banned::split_terms(profile.banned_words.as_deref().unwrap_or(""));
    banned::hits(&words, content, profile.banned_whole_word)
}

/// 词表里被忽略的退化通配项（`*`、`**`……）。
///
/// 单独拿来做质检报告的备注——`banned_hits` 只返回命中的词。
pub fn ignored_wildcards(profile: &IpProfile) -> Vec<String> {
    let words = banned::split_terms(profile.banned_words.as_deref().unwrap_or(""));
    banned::ignored_wildcards(&words)
}

/// 小节数：正文里以 `###` 开头的行数。
pub fn section_count(content: &str) -> usize {
    content
        .lines()
        .filter(|l| l.trim_start().starts_with("###"))
        .count()
}

/// 取文本末尾最多 `n` 个字符。
///
/// **从尾部往回数，不整体 collect**：
/// 之前为了看最后 120 个字把整篇正文收成 `Vec<char>`——
/// 一篇 2000 字的文章就是几千个 `char` 的堆分配加一次全量拷贝。
fn tail_chars(content: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    match content.char_indices().rev().nth(n - 1) {
        // 从尾数第 n 个字的位置开始的那一段，就是末尾 n 个字。
        Some((i, _)) => content[i..].to_string(),
        // 不足 n 个字：整篇都是「末尾」。
        None => content.to_string(),
    }
}

/// 结尾有没有互动段。
///
/// **用户自定义了结尾模板时，模板本身就算互动段**。
///
/// 提示词里会把 `ending_tpl` 告诉模型，模型照着写结尾——
/// 那质检就该认这个结尾。只认硬编码标志词的话，
/// 用了自定义模板的用户**每一篇稿子**都会被误判成「结构不完整」。
///
/// **模板命中按整篇正文找**（不是只找末尾 120 字）：
/// 模板可能比 120 字长，也可能模型把它放在了稍微靠前一点的位置。
///
/// **标志词那份判据来自 `ending::markers`**（用户自定义的那一份，或默认那 6 个）——
/// 它与提示词告诉模型的那一份是**同一个来源**：两边对不上，
/// 模型写的结尾与这里认的结尾就会错开，于是每一篇都被判成「结构不完整」。
pub fn has_ending_interaction(content: &str, profile: &IpProfile) -> bool {
    if let Some(tpl) = profile
        .ending_tpl
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        && content.contains(tpl)
    {
        return true;
    }
    let tail = tail_chars(content, 120);
    ending::markers(profile).iter().any(|m| tail.contains(m))
}

/// 人设一致性：正文里命中的固定观点 / 口头禅。
pub fn persona_hits(profile: &IpProfile, content: &str) -> Vec<String> {
    let mut terms = split_lines(profile.catchphrases.as_deref().unwrap_or(""));
    terms.extend(split_lines(profile.fixed_views.as_deref().unwrap_or("")));
    let mut hits = Vec::new();
    for term in terms {
        if !term.is_empty() && content.contains(&term) && !hits.contains(&term) {
            hits.push(term);
        }
    }
    hits
}

/// 跑完质检五项：禁用词、字数区间、结构完整性、相似度、人设一致性。
///
/// **纯函数**：不碰数据库、不碰网络——同样的入参永远得到同样的报告。
/// 落库由 `domain::generate` 负责。
///
/// **报告里的文案用半角「: 」**：质检报告是「检查结果 / 问题清单」，
/// 与 `save_draft` 的错误文案同一口径；**一条笔记里不许两种冒号并存**。
pub fn check(input: &QcInput<'_>) -> QualityReport {
    let words = count_words(input.content);
    let hits = banned_hits(input.profile, input.content);
    let blocked = !hits.is_empty();
    let mut notes: Vec<String> = Vec::new();

    // 1) 禁用词
    if blocked {
        notes.push(format!("命中禁用词: {}", hits.join("、")));
    } else {
        notes.push("未命中禁用词".to_string());
    }
    // 被忽略的退化通配项要**说出来**——否则用户以为自己写了通配符就该生效。
    let ignored = ignored_wildcards(input.profile);
    if !ignored.is_empty() {
        notes.push(format!("已忽略的通配符项: {}", ignored.join("、")));
    }

    // 2) 字数区间
    //
    // **按「这篇文章用的那一份」判**：提示词版本覆盖了区间就按覆盖后的判
    // （提示词要求多少，质检就按多少判）。
    let (min, max) = parse_word_range(&prompt::effective_word_range(input.word_range));
    let words_ok = if min <= 0 || max <= 0 {
        true
    } else {
        (min..=max).contains(&words)
    };
    if min <= 0 || max <= 0 {
        // **区间没写清就说没写清**：不写「在区间 0-0 字内」这种自相矛盾的话。
        notes.push(format!("字数 {words}，字数区间没写清，未做字数检查"));
    } else if !words_ok {
        let side = if words < min { "低于下限" } else { "高于上限" };
        notes.push(format!("字数 {words} {side}，区间是 {min}-{max} 字"));
    } else {
        notes.push(format!("字数 {words}，在区间 {min}-{max} 字内"));
    }

    // 3) 结构完整性
    let sections = section_count(input.content);
    let title_ok = !input.title.trim().is_empty();
    let ending_ok = has_ending_interaction(input.content, input.profile);
    let structure_ok = title_ok && sections >= MIN_SECTIONS && ending_ok;
    if structure_ok {
        notes.push(format!("结构完整: {sections} 个小节，结尾有互动段"));
    } else {
        let mut missing: Vec<&str> = Vec::new();
        if !title_ok {
            missing.push("标题");
        }
        if sections < MIN_SECTIONS {
            missing.push("小节");
        }
        if !ending_ok {
            missing.push("结尾互动段");
        }
        notes.push(format!("结构不完整: 缺少{}", missing.join("、")));
    }

    // 4) 与历史文章的相似度
    let sim_score = similarity::max_similarity(input.content, input.history);
    match sim_score {
        None => notes.push("没有可比的历史文章，未做相似度检查".to_string()),
        Some(s) if s >= similarity::SIMILARITY_THRESHOLD => {
            notes.push(format!("与历史文章相似度 {:.0}%，偏高", s * 100.0));
        }
        Some(s) => notes.push(format!("与历史文章相似度 {:.0}%", s * 100.0)),
    }

    // 5) 人设一致性
    let has_persona_terms = !split_lines(input.profile.catchphrases.as_deref().unwrap_or("")).is_empty()
        || !split_lines(input.profile.fixed_views.as_deref().unwrap_or("")).is_empty();
    let hits_of_persona = persona_hits(input.profile, input.content);
    // **「没检查」与「检查通过」必须分开记**：
    // 只有 persona_ok 一个 bool 时，「人设没设标记」与「完全一致」都是 true，
    // 界面上分不开，用户会以为系统真按人设查过了。
    //
    // **口径是「人设设了标记」**，不是「命中了至少一条」——
    // 设了标记却一条都没命中，那是「不一致」，不是「没查过」。
    //
    // **必须与下面 `persona_ok` 的分支条件同源**：
    // 两者都取 `has_persona_terms`（`persona_hits` 用的也是同两个字段、
    // 同一个 `split_lines`），否则会出现「查过了却说没查过」的错档。
    let persona_checked = has_persona_terms;
    let persona_ok = if !has_persona_terms {
        notes.push("人设未设置固定观点与口头禅，未做人设一致性检查".to_string());
        true
    } else if hits_of_persona.is_empty() {
        notes.push("正文未命中人设的固定观点或口头禅".to_string());
        false
    } else {
        notes.push(format!("人设一致性命中: {}", hits_of_persona.join("、")));
        true
    };

    QualityReport {
        words,
        words_ok,
        blocked,
        banned_hits: hits,
        structure_ok,
        sim_score,
        persona_ok,
        persona_checked,
        notes,
    }
}

/// 禁用词拦截的**错误文案**（`save_draft` 用）。
///
/// **半角「: 」**：这是错误文案，与后端所有错误文案同一口径。
pub fn blocked_message(hits: &[String]) -> String {
    format!("正文包含禁用词: {}", hits.join("、"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::IpProfile;

    fn profile() -> IpProfile {
        IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            catchphrases: Some("一起交流".into()),
            fixed_views: Some("小步快跑".into()),
            banned_words: Some("最好\n第一".into()),
            ..Default::default()
        }
    }

    fn good_content() -> String {
        let mut s = String::new();
        s.push_str("小步快跑，才是稳稳的进步。\n");
        s.push_str("### 一、先想清楚问题\n");
        s.push_str("### 二、再动手实现\n");
        s.push_str("### 三、回头复盘\n");
        s.push_str("欢迎在评论区留言，一起交流、共同成长！\n");
        s
    }

    fn input<'a>(p: &'a IpProfile, content: &'a str, history: &'a [String]) -> QcInput<'a> {
        input_with_range(p, content, history, None)
    }

    /// **带字数区间的质检输入**：区间不给就是「用默认那一份」。
    fn input_with_range<'a>(
        p: &'a IpProfile,
        content: &'a str,
        history: &'a [String],
        word_range: Option<&'a str>,
    ) -> QcInput<'a> {
        QcInput {
            profile: p,
            title: "标题",
            content,
            history,
            word_range,
        }
    }

    #[test]
    fn word_range_is_parsed_from_the_prompt_spec() {
        assert_eq!(parse_word_range("1200-2000 字"), (1200, 2000));
        // **只给一个数字 = 猜不出区间** → 当作「未设定」，
        // 不猜成 `(800, 800)`（那会让除了正好 800 字以外的每一篇都不合格）。
        assert_eq!(parse_word_range("800 字"), (0, 0));
        assert_eq!(parse_word_range("没有数字"), (0, 0));
        // **区间反了当作「未设定」**：空区间会让 contains 恒为 false，
        // 于是每一篇文章都被判成「低于下限」。
        assert_eq!(parse_word_range("2000-1200 字"), (0, 0));
    }

    /// **只给一个数字时，不做字数检查**。
    ///
    /// **为什么**：`1500 字` / `1500 字以上` 说的**不是**「正好 1500 字」，
    /// 猜不出上下限。当成 `(1500, 1500)` 的话，
    /// **除了正好 1500 字以外每一篇都不合格**（正文短于它报「低于下限」，长于它报「高于上限」）——
    /// 而报告里还写着一句自相矛盾的「区间是 1500-1500 字」。
    /// 与其猜错，不如不查。
    #[test]
    fn a_single_number_is_not_a_word_range() {
        assert_eq!(parse_word_range("1500 字"), (0, 0), "只有一个数字猜不出区间");
        assert_eq!(parse_word_range("1500 字以上"), (0, 0), "「以上」也猜不出上限");
        // **两个数字才是一个区间**。
        assert_eq!(parse_word_range("1200-2000 字"), (1200, 2000));
    }

    /// **提示词里的字数区间必须可解析**。
    ///
    /// `DEFAULT_WORD_RANGE` 被改坏（比如写成 `"1200~2000"`）时，
    /// 质检第 2 项会静默地变成「区间未设定」——不报错，只是不再检查字数。
    #[test]
    fn the_default_word_range_is_parseable() {
        assert_eq!(
            parse_word_range(prompt::DEFAULT_WORD_RANGE),
            (1200, 2000),
            "提示词里的字数区间必须能解析出上下限"
        );
    }

    /// **质检按「给的那一份」字数区间判**。
    ///
    /// 提示词版本能覆盖字数区间，质检还拿默认区间判的话，
    /// 用户看到的「字数不合格」是假的。
    #[test]
    fn the_word_range_being_checked_is_the_one_that_was_given() {
        let p = profile();
        let c = good_content();
        // **正文约 50 字，给一个 5-10 字的小区间**：必然超出上限。
        let r = check(&input_with_range(&p, &c, &[], Some("5-10 字")));
        assert!(!r.words_ok, "超出给定区间就不该判合格");
        assert!(
            r.notes.iter().any(|n| n.contains("区间是 5-10 字")),
            "备注里要写明用的是哪一份区间，实际: {:?}",
            r.notes
        );
    }

    /// **不给区间就用默认那一份**。
    #[test]
    fn without_a_word_range_the_default_one_is_used() {
        let p = profile();
        let c = good_content();
        let r = check(&input(&p, &c, &[]));
        // **默认区间是 1200-2000 字**：这几十字的正文远在区间之下。
        assert!(!r.words_ok, "默认区间是 1200-2000 字，这么短的正文不该判合格");
        assert!(
            r.notes.iter().any(|n| n.contains("区间是 1200-2000 字")),
            "备注里要写明用的是默认区间，实际: {:?}",
            r.notes
        );
    }

    /// **字数区间只给一个数字时，报告明写「未做字数检查」**。
    ///
    /// **为什么**：猜出来的 `(1500, 1500)` 会把好稿子判成残缺，
    /// 而报告里那句「区间是 1500-1500 字」是**自相矛盾的断言**。
    /// **不查就说没查**——那是真话。
    #[test]
    fn a_word_range_with_one_number_is_not_checked() {
        let p = profile();
        let c = good_content();
        let r = check(&input_with_range(&p, &c, &[], Some("1500 字")));
        assert!(
            r.words_ok,
            "区间未设定时按「合格」算（没查过，不是不合格），实际: {}",
            r.words_ok
        );
        assert!(
            r.notes.iter().any(|n| n.contains("未做字数检查")),
            "报告里要明写没做字数检查，实际: {:?}",
            r.notes
        );
        assert!(
            r.notes.iter().any(|n| n.contains("没写清")),
            "区间读不出上下限时要说清楚，别只说「未设定」，实际: {:?}",
            r.notes
        );
        assert!(
            !r.notes.iter().any(|n| n.contains("1500-1500")),
            "不许写出「区间是 1500-1500 字」这种自相矛盾的断言，实际: {:?}",
            r.notes
        );
    }

    /// **字数口径**：汉字与中文标点各算 1，连续英文/数字串算 1，
    /// ASCII 标点与符号（Markdown 标记）不算。
    #[test]
    fn words_count_text_and_not_markdown_marks() {
        assert_eq!(count_words("一 二\n三\t四"), 4, "空白不算字");
        assert_eq!(
            count_words("### 一、开始"),
            4,
            "Markdown 标记不算字，实际: {}",
            count_words("### 一、开始")
        );
        assert_eq!(count_words("**加粗**"), 2, "强调标记不算字");
        assert_eq!(count_words("Hello 世界"), 3, "英文串算 1 个字");
    }

    #[test]
    fn a_clean_article_passes_every_check() {
        let p = profile();
        let c = good_content();
        let r = check(&input(&p, &c, &[]));
        assert!(!r.blocked, "不该命中禁用词");
        assert!(r.structure_ok, "结构应完整，实际: {:?}", r.notes);
        assert!(r.persona_ok, "应命中人设口头禅");
        assert_eq!(r.sim_score, None, "没有历史文章时是「没比过」");
    }

    /// 禁用词命中 → `blocked = true`。
    #[test]
    fn a_banned_word_blocks_the_article() {
        let p = profile();
        let c = format!("{}这里写了最好两个字", good_content());
        let r = check(&input(&p, &c, &[]));
        assert!(r.blocked, "应命中禁用词");
        assert_eq!(r.banned_hits, vec!["最好".to_string()]);
        assert!(
            r.notes.iter().any(|n| n.contains("命中禁用词")),
            "提示里要说清命中了什么，实际: {:?}",
            r.notes
        );
    }

    /// 禁用词表里的多个词命中时，**全部**报出来（用户要一次改干净）。
    #[test]
    fn every_hit_banned_word_is_reported() {
        let p = profile();
        let c = format!("{}最好第一", good_content());
        let r = check(&input(&p, &c, &[]));
        assert_eq!(r.banned_hits, vec!["最好".to_string(), "第一".to_string()]);
    }

    /// 结构残缺要**说清缺什么**，不能只说「结构不完整」。
    #[test]
    fn structure_report_names_the_missing_parts() {
        let p = profile();
        let c = "小步快跑\n### 一、只有一个小节\n";
        let r = check(&input(&p, c, &[]));
        assert!(!r.structure_ok);
        let note = r.notes.iter().find(|n| n.contains("结构不完整")).expect("应有结构提示");
        assert!(note.contains("小节"), "应指出缺小节，实际: {note}");
        assert!(note.contains("结尾互动段"), "应指出缺结尾互动段，实际: {note}");
    }

    /// 结尾以**感叹号**收尾的互动段要被认出来。
    ///
    /// 这是实测踩过的坑：只认问号会把正常稿子全判成结构残缺。
    #[test]
    fn ending_with_an_exclamation_mark_still_counts_as_interaction() {
        let p = profile();
        let mut c = good_content();
        c.push_str("欢迎在评论区留言，一起交流、共同成长！");
        let r = check(&input(&p, &c, &[]));
        assert!(r.structure_ok, "感叹号结尾的互动段应被认出来，实际: {:?}", r.notes);
    }

    /// **自定义结尾模板也算结尾互动段**。
    ///
    /// 用户在创作台填了「结尾模板」，提示词会把模板告诉模型，模型照着写结尾——
    /// 质检却只认 6 个硬编码标志词，于是**每一篇稿子**都被判成「结构不完整」。
    ///
    /// 模板**前后带空格**也要认：模板先 `trim` 过再比。
    #[test]
    fn a_custom_ending_template_counts_as_the_ending_interaction() {
        let mut p = profile();
        p.ending_tpl = Some("  说说你的看法  ".into());
        let c = "小步快跑\n### 一、先想清楚问题\n### 二、再动手实现\n### 三、回头复盘\n说说你的看法\n";
        let r = check(&input(&p, c, &[]));
        assert!(
            r.structure_ok,
            "自定义模板应算结尾互动段，实际: {:?}",
            r.notes
        );
    }

    /// **自定义模板没出现在正文里** → 仍按硬编码标志词判。
    ///
    /// 模板命中是「多认一条路」，不是「顶替标志词」：
    /// 模型没照模板写时，标志词那条路还得留着。
    #[test]
    fn a_missing_custom_ending_template_falls_back_to_the_markers() {
        let mut p = profile();
        p.ending_tpl = Some("说说你的看法".into());
        let c = "小步快跑\n### 一、只有一个小节\n";
        let r = check(&input(&p, c, &[]));
        assert!(!r.structure_ok, "正文里没有模板时应判结构不完整");
        let note = r
            .notes
            .iter()
            .find(|n| n.contains("结构不完整"))
            .expect("应有结构提示");
        assert!(note.contains("结尾互动段"), "应指出缺结尾互动段，实际: {note}");
    }

    /// **空白模板等同没设**。
    ///
    /// `ending_tpl` 是 `Some("")` 或全是空白时，不该拿它当模板去正文里找。
    #[test]
    fn a_blank_ending_template_is_treated_as_unset() {
        for tpl in ["", "   ", "\n\t"] {
            let mut p = profile();
            p.ending_tpl = Some(tpl.into());
            let c = "小步快跑\n### 一、换个说法\n### 二、再换个说法\n### 三、还是换个说法\n说说你的看法\n";
            let r = check(&input(&p, c, &[]));
            assert!(
                !r.structure_ok,
                "空白模板应等同没设，实际: {:?}",
                r.notes
            );
            let note = r
                .notes
                .iter()
                .find(|n| n.contains("结构不完整"))
                .expect("应有结构提示");
            assert!(note.contains("结尾互动段"), "应指出缺结尾互动段，实际: {note}");
        }
    }

    /// **取末尾 n 个字符**的三种边界都要钉住。
    ///
    /// 不足 n 个字返回整篇、正好 n 个字返回全部、超过 n 个字只返回最后 n 个。
    #[test]
    fn tail_chars_takes_the_last_n_characters() {
        assert_eq!(tail_chars("一二三", 5), "一二三", "不足 n 个字应返回整篇");
        assert_eq!(tail_chars("一二三", 3), "一二三", "正好 n 个字应返回全部");
        assert_eq!(tail_chars("一二三四五", 3), "三四五", "超过 n 个字只取末尾");
        assert_eq!(tail_chars("中文abc", 4), "文abc", "多字节字符不能切坏");
        assert_eq!(tail_chars("", 3), "", "空串返回空串");
    }

    /// 与历史文章高度雷同时要报出来，且 `sim_score` 要有值。
    #[test]
    fn a_near_duplicate_is_flagged() {
        let p = profile();
        let c = good_content();
        let history = [c.clone()];
        let r = check(&input(&p, &c, &history));
        let s = r.sim_score.expect("有历史文章就该有相似度");
        assert!(s > 0.9, "应判定为高度雷同，实际: {s}");
        assert!(
            r.notes.iter().any(|n| n.contains("偏高")),
            "应提示相似度偏高，实际: {:?}",
            r.notes
        );
    }

    /// 人设的固定观点一个都没命中 → 人设一致性不通过。
    #[test]
    fn missing_every_persona_marker_fails_the_persona_check() {
        let p = profile();
        let c = "### 一、换个说法\n### 二、再换个说法\n### 三、还是换个说法\n欢迎留言交流\n";
        let r = check(&input(&p, c, &[]));
        assert!(!r.persona_ok, "没命中人设标记应不通过");
        assert!(r.persona_checked, "设了标记就说明确实查过");
    }

    /// 人设什么都没设 → **不做检查**（判过），而不是判不过。
    #[test]
    fn no_persona_markers_means_no_persona_check() {
        let mut p = profile();
        p.catchphrases = None;
        p.fixed_views = None;
        let c = good_content();
        let r = check(&input(&p, &c, &[]));
        assert!(r.persona_ok, "没设标记时不该判不过");
        assert!(
            !r.persona_checked,
            "没设标记时不能说查过了——那是「未检查」那一档"
        );
        assert!(
            r.notes.iter().any(|n| n.contains("未做人设一致性检查")),
            "应说明没做这项检查，实际: {:?}",
            r.notes
        );
    }

    /// **三档一次钉住**：未检查 / 一致 / 不一致。
    ///
    /// **为什么要有这条**：只看 `persona_ok` 时，
    /// 「没查过」与「查过了且一致」都是 `true`——分不开。
    #[test]
    fn the_three_persona_states_are_distinguishable() {
        // 1) 没设任何标记 → 未检查
        let mut bare = profile();
        bare.catchphrases = None;
        bare.fixed_views = None;
        let r1 = check(&input(&bare, &good_content(), &[]));
        assert!(!r1.persona_checked, "没设标记时是未检查");
        assert!(r1.persona_ok, "未检查不算跑偏");

        // 2) 设了标记且命中 → 一致
        let hit = profile();
        let r2 = check(&input(&hit, &good_content(), &[]));
        assert!(r2.persona_checked, "设了标记就是查过了");
        assert!(r2.persona_ok, "命中口头禅应算一致");

        // 3) 设了标记但一个都没命中 → 不一致
        let p = profile();
        let c = "### 一、换个说法\n### 二、再换个说法\n### 三、还是换个说法\n欢迎留言交流\n";
        let r3 = check(&input(&p, c, &[]));
        assert!(r3.persona_checked, "设了标记就是查过了");
        assert!(!r3.persona_ok, "一个都没命中应算跑偏");
    }

    /// **整词模式**下，「第一」不该命中「第一步」。
    #[test]
    fn whole_word_mode_does_not_flag_a_longer_word() {
        let mut p = profile();
        p.banned_words = Some("第一".into());
        p.banned_whole_word = true;
        assert!(
            banned_hits(&p, "第一步先做，二步再走").is_empty(),
            "整词模式下「第一」不该命中「第一步」"
        );
        assert_eq!(banned_hits(&p, "我拿了第一。"), vec!["第一".to_string()]);
    }

    /// **子串模式是默认行为**，不能因为加了整词模式就被改掉。
    #[test]
    fn substring_mode_still_flags_a_longer_word() {
        let mut p = profile();
        p.banned_words = Some("第一".into());
        p.banned_whole_word = false;
        assert_eq!(banned_hits(&p, "第一步先做"), vec!["第一".to_string()]);
    }

    /// **退化通配项（`*`）要被忽略，而且要说出来**。
    ///
    /// 一条纯 `*` 的禁用词会命中正文的每一个位置——
    /// 也就是「任何文章都被拦下」，而且是硬失败（存不进草稿）。
    /// 忽略它还不够，还得**在报告里说清楚**，
    /// 否则用户以为自己写了通配符就该生效。
    #[test]
    fn a_degenerate_wildcard_is_ignored_and_reported() {
        let mut p = profile();
        p.banned_words = Some("*".into());
        p.banned_whole_word = false;
        let r = check(&input(&p, "这是我的方案", &[]));
        assert!(
            !r.blocked,
            "纯 `*` 不该把文章拦下来，实际: {:?}",
            r.notes
        );
        assert!(r.banned_hits.is_empty(), "不该报出任何命中的禁用词");
        let note = r
            .notes
            .iter()
            .find(|n| n.contains("已忽略的通配符项"))
            .expect("应说明哪些项被忽略了");
        assert!(note.contains('*'), "应指出被忽略的是 `*`，实际: {note}");
        assert!(!note.contains('：'), "质检报告的文案用半角冒号，实际: {note}");
    }

    /// 退化通配项**不许**混进命中的禁用词里。
    #[test]
    fn a_degenerate_wildcard_never_lands_in_the_hits() {
        let mut p = profile();
        p.banned_words = Some("*\n最好".into());
        p.banned_whole_word = false;
        let hits = banned_hits(&p, "这是最好的方案");
        assert_eq!(hits, vec!["最好".to_string()], "`*` 不该出现在命中列表里");
    }

    /// 拦截文案用**半角冒号**，与后端所有错误文案同口径。
    #[test]
    fn blocked_message_uses_a_half_width_colon() {
        let msg = blocked_message(&["最".to_string()]);
        assert_eq!(msg, "正文包含禁用词: 最");
        assert!(!msg.contains("："), "不该用全角冒号，实际: {msg}");
    }

    /// 一条笔记里不许两种冒号并存。
    #[test]
    fn no_note_mixes_half_width_and_full_width_colons() {
        let p = profile();
        let c = format!("{}最好第一", good_content());
        let r = check(&input(&p, &c, &[]));
        for n in &r.notes {
            assert!(!n.contains("："), "笔记里不该出现全角冒号，实际: {n}");
        }
    }

    /// **用户自定义的标志词是替换默认，不是追加。**
    ///
    /// 默认那 6 个词太通用，正文里随便出现一次「留言」就算命中；
    /// 用户自己定了列表，就说明他要的就是那一份。
    #[test]
    fn a_custom_marker_list_replaces_the_default_one() {
        let mut p = profile();
        // 默认词「留言」出现，但用户自己定的是「评论区见」——不该算有互动段。
        p.ending_markers = Some("评论区见".into());
        assert!(!has_ending_interaction("正文里提到留言，但没照用户的要求收尾。", &p));
        assert!(has_ending_interaction("正文讲完了。评论区见", &p));
    }

    /// **留空 = 用默认那 6 个。**
    ///
    /// 全是空白跟没设一样——不然用户清空输入框就会把质检的判断一起关掉。
    #[test]
    fn an_empty_marker_list_falls_back_to_the_defaults() {
        let mut p = profile();
        p.ending_markers = Some("   ".into());
        assert_eq!(ending::markers(&p).len(), ending::DEFAULT_MARKERS.len());
        assert!(has_ending_interaction("欢迎留言", &p));
    }
}
