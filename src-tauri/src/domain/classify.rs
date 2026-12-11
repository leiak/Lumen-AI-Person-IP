use scraper::{Html, Node};

/// 五个分类桶。取值即写进 `material.category` 列。
pub const CATEGORY_HOT: &str = "热点选题";
pub const CATEGORY_DRY: &str = "干货素材";
pub const CATEGORY_PAIN: &str = "用户痛点";
pub const CATEGORY_CONTROVERSY: &str = "争议话题";
pub const CATEGORY_AVOID: &str = "避雷内容";

/// 避雷词。排在优先级第一位。
const WORDS_AVOID: &[&str] = &[
    "避雷", "踩坑", "翻车", "千万别", "不要买", "后悔", "坑位", "血泪", "教训", "警惕",
];

/// 用户痛点词。
const WORDS_PAIN: &[&str] = &[
    "怎么办", "求助", "卡住", "解决不了", "不会用", "报错", "异常", "求教", "疑难",
];

/// 争议话题词。
const WORDS_CONTROVERSY: &[&str] = &[
    "争议", "反对", "质疑", "到底是", "反驳", "不认同", "对立", "扯淡", "打脸",
];

/// 热点选题词。
const WORDS_HOT: &[&str] = &[
    "热点", "最新", "发布", "上线", "首发", "官宣", "新版本", "重磅", "突发", "刷屏", "爆火",
];

/// 整棵摘掉的子树：这些标签里的文字不是正文。
///
/// `title` / `iframe` / `noscript` / `template` 也在内——
/// 有些 RSS 源直接塞整页 HTML，`<title>` 里的站点名、`iframe` 里的嵌入内容
/// 混进正文会误判分类。
///
/// `svg` / `textarea` / `select` / `object` 也在内：内联 SVG 的 `<text>`
/// 会把图标里的字当正文；后三个是表单控件，RSS 摘要里几乎不可能出现，
/// 出现即噪声。
const SKIP_TAGS: &[&str] = &[
    "script", "style", "title", "iframe", "noscript", "template", "svg", "textarea", "select",
    "object",
];

/// 纯文本入参。
///
/// **为什么要 newtype 而不是裸 `&str`**：`classify`（纯文本入口）与
/// `classify_html`（HTML 入口）若签名都是 `&str`，编译器**分不出**调用方
/// 传的是哪一种。传错不会报错——把 HTML 传进 `classify` 只是让
/// `<script>` 里的字参与了判定，**静默误判分类**。
///
/// 用 newtype 把两种入参在**类型上**分开，传错就编译不过。
#[derive(Debug, Clone, Copy)]
pub struct PlainText<'a>(pub &'a str);

/// HTML 入参。与 [`PlainText`] 配对，理由见那里。
///
/// （不能叫 `Html`——那个名字属于 `scraper::Html`。）
#[derive(Debug, Clone, Copy)]
pub struct Markup<'a>(pub &'a str);

/// 把 HTML 摘要转成纯文本。
///
/// **用 scraper 而不是自己剥标签**：手写标签剥离器会漏掉 `<script>` 里的内容、
/// 实体（`&amp;`）也不会解码，RSS 摘要里这两样都不罕见。
///
/// **必须摘掉 script / style 子树**：scraper 的 `ElementRef::text()` 遍历**所有**后代文本节点，
/// 而 html5ever 把 `<script>` 的内容也存成文本节点——不摘掉的话，
/// `<script>var x = '避雷';</script>` 会把「避雷」算进正文，直接误判分类。
/// （scraper 0.29 的 `Text` 迭代器只判断 `Node::Text`，不做 script/style 过滤——
/// 见 `scraper-0.29.0/src/element_ref/mod.rs` 的 `impl Iterator for Text`。）
///
/// **中文之间不插空格**：标签边界经常落在词中间（`<b>怎么</b>办`），
/// 插空格会把「怎么办」切成「怎么 办」，分类就漏判了。
/// 但两边都是 ASCII 字母数字时必须插空格，否则 "hello" + "world" 会粘成 "helloworld"。
///
/// **只按 ASCII 空白切分**（`split_ascii_whitespace` 而不是 `split_whitespace`）：
/// `&nbsp;`（U+00A0）也算 Unicode 空白，`split_whitespace` 会把它当分隔符——
/// 「不要&nbsp;买这款」被切成「不要 买这款」，正文里凭空多个空格。
/// U+00A0 是**不换行空格**，语义上属于词内部，不该被切。
///
/// 注意：**关键词匹配**那侧另有 `bucket_of` 里的去空白兜底，与这里无关——
/// 这里影响的是**落库正文的空白保真度**（`material.summary` / `content`
/// 原样展示给用户）：`&nbsp;` 会被保留成 NBSP，而不是被换成普通空格。
pub fn plain_text(html: &str) -> String {
    let mut doc = Html::parse_document(html);

    // 摘掉 script / style 子树
    let skip_ids: Vec<_> = doc
        .tree
        .nodes()
        .filter(|n| match n.value() {
            Node::Element(el) => SKIP_TAGS.contains(&el.name()),
            _ => false,
        })
        .map(|n| n.id())
        .collect();
    for id in skip_ids {
        if let Some(mut node) = doc.tree.get_mut(id) {
            node.detach();
        }
    }

    // 逐个文本节点拼接（各自折叠连续空白，去掉纯空白的节点）
    //
    // **判空要看「有没有非空白字符」，不能只看 `is_empty()`**：
    // `split_ascii_whitespace` 只切 ASCII 空白，所以一个只含 `&nbsp;`（U+00A0）
    // 或全角空格（U+3000）的节点会**原样留下**，拼出「hello\u{a0}world」。
    // 这类节点不承载任何内容，应当整块剔掉——否则它既污染落库的正文，
    // 又在相邻两块之间充当「粘合剂」，让本该有的空格消失。
    let chunks: Vec<String> = doc
        .root_element()
        .text()
        .map(|s| s.split_ascii_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| s.chars().any(|c| !c.is_whitespace()))
        .collect();

    let mut out = String::new();
    for (i, chunk) in chunks.iter().enumerate() {
        if i > 0 && needs_space(&chunks[i - 1], chunk) {
            out.push(' ');
        }
        out.push_str(chunk);
    }
    out
}

/// 句末标点。
///
/// 只有这些标点后面才可能在块边界处补空格。**刻意不含** `- _ + / =` 等
/// 词内标点——`well-` + `known` 是 `well-known`，切成 `well- known`
/// 会把词改坏。
///
/// **闭合类标点（`)` `]` `}` `"` `'`）也在内**：规则是「**以该标点收尾的块**」
/// 与下一块之间视为词边界，所以 `<span>(note)</span><span>hello</span>`
/// 该是 "(note) hello" 而不是 "(note)hello"。
///
/// **代价**：撇号 `'` 其实可以出现在词**内部**，所以标签边界正好落在撇号后面时
/// 会被切开（`don'` + `t` → `don' t`）。这与既有的「英文词在标签边界处被切开」
/// （`hello` + `world` → `hello world`）是同一类行为，不是新缺陷；
/// 撤掉 `'` 只会把 `James'` + `book` 粘成 `James'book`，更糟。
const SENTENCE_PUNCT: &[char] = &['.', '!', '?', ';', ':', ',', ')', ']', '}', '"', '\''];

/// 前一块是不是「裸数字字面量」（只有数字、小数点、千分位逗号，且**至少有一位数字**）。
///
/// **这是「小数」与「句末」的分界**：同样是「以 `.` 结尾」，
/// `3.` + `14` 是小数 `3.14`，而 `Buy now.` + `50% off` 是两句之间。
/// 只看「下一段是不是数字开头」分不开这两种情形——
/// 那会把句子粘成 "Buy now.50% off"，正文被改坏还要落库展示。
///
/// **要求至少一位数字**：只由标点组成的块（`.` / `,` / `..`）不是数字字面量，
/// 否则 `<span>.</span><span>5</span>` 会被拼成 ".5"。
///
/// **取舍（有意为之）**：整块是裸数字时按小数续写，所以 `<p>1.</p><p>5 reasons</p>`
/// 会得到 "1.5 reasons"（有序列表编号与后文粘连）。「小数」与「句末」在这类输入上
/// 本来就是二选一的歧义，选「小数」是因为 `3.14` 这类真实小数比列表编号常见得多。
fn is_numeric_literal(s: &str) -> bool {
    let mut has_digit = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            has_digit = true;
        } else if c != '.' && c != ',' {
            return false;
        }
    }
    has_digit
}

/// 两个相邻文本块之间要不要插空格。
///
/// **中文标点不受影响**：中文标点（`，。！？`）不是 ASCII，
/// `SENTENCE_PUNCT` 里没有它们，中文词不会被切开。
///
/// **句末标点后接数字时，只有「前一块本身是数字字面量」才不插空格**：
/// `3.` + `14` 是小数 `3.14`，不是词边界；
/// `end.` + `2024` / `Buy now.` + `50% off` 是句与句的边界，必须留空格。
fn needs_space(prev: &str, next: &str) -> bool {
    let (Some(a), Some(b)) = (prev.chars().last(), next.chars().next()) else {
        return false;
    };
    // 两个 ASCII 字母数字之间：英文单词边界。
    if a.is_ascii_alphanumeric() && b.is_ascii_alphanumeric() {
        return true;
    }
    if !SENTENCE_PUNCT.contains(&a) {
        return false;
    }
    // 句末标点之后：只有「小数续写」例外（`3.` + `14` → `3.14`）。
    let decimal_continuation = b.is_ascii_digit() && is_numeric_literal(prev);
    !decimal_continuation
}

/// 判定素材分类（**入参必须是纯文本**）。
///
/// **为什么不做 HTML 解析**：html5ever 会把 `<T>` 当成未知标签，
/// 标签名里的字符就凭空消失了——`"Rust<T> 泛型"` 会被读成 `"Rust 泛型"`。
/// 用户手打的标题、库里读出来的摘要**都是纯文本**，塞进 HTML 解析器只会丢字。
///
/// HTML 一律走 [`classify_html`]。入参类型由 [`PlainText`] / [`Markup`] 区分，
/// 传错**编译不过**。
///
/// 返回值是 `'static str`——桶是编译期固定的五个常量。
pub fn classify(title: PlainText<'_>, summary: PlainText<'_>) -> &'static str {
    bucket_of(title.0, summary.0)
}

/// 判定素材分类（**入参是 HTML**）。
///
/// 与 `classify` 的区别只有一处：先剥掉 HTML（含 `<script>` / `<style>` 子树）。
pub fn classify_html(title: Markup<'_>, summary: Markup<'_>) -> &'static str {
    let t = plain_text(title.0);
    let s = plain_text(summary.0);
    classify(PlainText(&t), PlainText(&s))
}

/// 按关键词把标题与摘要归到某个桶。
///
/// 优先级：避雷 > 痛点 > 争议 > 热点 > 干货（兜底）。
///
/// **匹配前先去掉所有空白**：词表里的词都不含空白，去空白只会**新增**匹配、
/// 不会破坏原有匹配。而不去空白的话，RSS 摘要里的 `&nbsp;` 或换行会把
/// 多字中文词切碎——「不要&nbsp;买这款」在去空白前是「不要 买这款」，
/// 匹配不上「不要买」，这条素材就被丢进兜底桶「干货素材」，
/// 避雷内容被埋掉，**且不报任何错**。
///
/// **标题与摘要之间用 `\0` 连接**：去空白后若直接拼接，
/// 「不要」（标题）+「买这款」（摘要）会拼成「不要买这款」，
/// 凭空造出一个跨字段的关键词命中。两段之间必须留一个**词表里不可能出现**的隔断。
fn bucket_of(title: &str, summary: &str) -> &'static str {
    let compact = |s: &str| -> String { s.chars().filter(|c| !c.is_whitespace()).collect() };
    let text = format!("{}\0{}", compact(title), compact(summary));
    if WORDS_AVOID.iter().any(|w| text.contains(w)) {
        return CATEGORY_AVOID;
    }
    if WORDS_PAIN.iter().any(|w| text.contains(w)) {
        return CATEGORY_PAIN;
    }
    if WORDS_CONTROVERSY.iter().any(|w| text.contains(w)) {
        return CATEGORY_CONTROVERSY;
    }
    if WORDS_HOT.iter().any(|w| text.contains(w)) {
        return CATEGORY_HOT;
    }
    CATEGORY_DRY
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 纯文本入口的简写。
    fn pt(s: &str) -> PlainText<'_> {
        PlainText(s)
    }

    /// HTML 入口的简写。
    fn mk(s: &str) -> Markup<'_> {
        Markup(s)
    }

    #[test]
    fn avoid_wins_over_everything() {
        assert_eq!(
            classify(pt("最新发布，但千万别买这款"), pt("")),
            CATEGORY_AVOID
        );
    }

    #[test]
    fn pain_beats_controversy_and_hot() {
        assert_eq!(classify(pt("求助：报错怎么办"), pt("")), CATEGORY_PAIN);
        assert_eq!(classify(pt("新版本上线，用户卡住求助"), pt("")), CATEGORY_PAIN);
    }

    #[test]
    fn controversy_beats_hot() {
        assert_eq!(
            classify(pt("最新发布被质疑，到底是炒作吗"), pt("")),
            CATEGORY_CONTROVERSY
        );
    }

    #[test]
    fn hot_is_detected() {
        assert_eq!(classify(pt("官方重磅发布新版本"), pt("")), CATEGORY_HOT);
    }

    #[test]
    fn dry_is_the_fallback_bucket() {
        assert_eq!(classify(pt("如何写好一篇技术文章"), pt("")), CATEGORY_DRY);
        assert_eq!(classify(pt(""), pt("")), CATEGORY_DRY);
    }

    /// 摘要也要参与判定——很多信号只出现在摘要里。
    #[test]
    fn summary_participates_in_classification() {
        assert_eq!(
            classify(pt("标题很普通"), pt("正文提到了踩坑")),
            CATEGORY_AVOID
        );
    }

    /// 优先级是**跨字段的全局优先级**，不是「先标题后摘要」。
    ///
    /// 摘要里的「踩坑」（避雷）要压过标题里的「争议」（争议）——
    /// 否则同一条素材会因为标题摘要各命中一个桶而落到**较轻**的那个桶上，
    /// 避雷内容被埋掉。
    #[test]
    fn priority_is_global_across_title_and_summary() {
        assert_eq!(
            classify(pt("这件事有争议"), pt("前人踩坑")),
            CATEGORY_AVOID,
            "摘要里的避雷词应压过标题里的争议词"
        );
    }

    /// 四张词表必须**两两不相交**（干货是兜底桶，本来就没有词表）。
    ///
    /// 相交的话同一条素材可能被两个桶命中，分类结果取决于词表顺序——
    /// 而词表顺序是没有业务含义的，改一次词表就会静默改变一批老素材的分类。
    ///
    /// 注意这条只查「子串包含」关系，查不出同义近义的重叠
    /// （比如避雷的「翻车」与争议的「打脸」）——近义重叠靠人工看。
    #[test]
    fn word_lists_are_pairwise_disjoint() {
        let lists: [(&str, &[&str]); 4] = [
            ("avoid", WORDS_AVOID),
            ("pain", WORDS_PAIN),
            ("controversy", WORDS_CONTROVERSY),
            ("hot", WORDS_HOT),
        ];
        for i in 0..lists.len() {
            for j in (i + 1)..lists.len() {
                for a in lists[i].1 {
                    for b in lists[j].1 {
                        assert!(
                            !a.contains(b) && !b.contains(a),
                            "词表 {} 与 {} 的词互相包含: {a:?} / {b:?}",
                            lists[i].0,
                            lists[j].0
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn plain_text_strips_tags_and_decodes_entities() {
        let html = "<p>踩坑<br/>指南 &amp; 避雷</p>";
        let text = plain_text(html);
        assert!(text.contains("踩坑"), "实际: {text}");
        assert!(text.contains("&"), "实体应被解码，实际: {text}");
        assert!(!text.contains("<p>"), "标签应被剥掉，实际: {text}");
    }

    /// 标签里的文字不算内容——否则 `<b>避雷</b>` 这种装饰性用法会误判。
    #[test]
    fn plain_text_ignores_script_content() {
        let html = "<div><script>var x = '避雷';</script>正文</div>";
        let text = plain_text(html);
        assert!(!text.contains("避雷"), "script 内容不应进入正文，实际: {text}");
    }

    /// 标签边界落在词中间时，中文**不能**被切开。
    ///
    /// `<b>怎么</b>办` 若被拼成「怎么 办」，「怎么办」这个词就匹配不到了——
    /// 用户痛点桶会漏判。而英文相反：`hello` + `world` 必须留空格，
    /// 否则粘成 "helloworld"。
    #[test]
    fn tag_boundaries_do_not_split_chinese_words() {
        assert_eq!(
            plain_text("<b>怎么</b>办"),
            "怎么办",
            "中文词不应被标签边界切开"
        );
        assert_eq!(
            plain_text("<b>hello</b>world"),
            "hello world",
            "英文单词之间应留空格"
        );
    }

    /// 英文句末标点后面要留空格——`end.` + `Next` 不该粘成 "end.Next"。
    #[test]
    fn ascii_punctuation_boundary_keeps_a_space() {
        assert_eq!(
            plain_text("<p>end.<b>Next</b></p>"),
            "end. Next",
            "英文标点后应留空格"
        );
    }

    /// 小数点**不是**词边界：`3.` + `14` 是 `3.14`。
    ///
    /// 「凡是标点后面就插空格」会把小数拆成 "3. 14"——
    /// 这段文本会作为 `material.summary` **落库并展示**给用户，数字被改坏了。
    #[test]
    fn decimal_number_is_not_split_at_a_tag_boundary() {
        assert_eq!(
            plain_text("<span>3.</span><span>14</span>"),
            "3.14",
            "小数不应被标签边界切开"
        );
    }

    /// 但**句末**的点后面接数字，仍然是句与句的边界，必须留空格。
    ///
    /// 「下一段以数字开头就不插空格」这条规则分不开「小数」和「句末」——
    /// `Save 20% today.` + `50% off` 是两句，会被粘成 "Save 20% today.50% off"，
    /// 同样是要落库展示的正文，不能被改坏。
    ///
    /// 分界靠**前一块是不是裸数字字面量**：`3.` 是，`today.` 不是。
    #[test]
    fn sentence_boundary_before_a_number_keeps_a_space() {
        assert_eq!(
            plain_text("<p>Save 20% today.</p><p>50% off</p>"),
            "Save 20% today. 50% off",
            "句末点后面接数字仍是句边界"
        );
        assert_eq!(
            plain_text("<p>end.</p><p>2024年新版</p>"),
            "end. 2024年新版",
            "句末点后面接数字仍是句边界"
        );
        // 千分位逗号同理：1,000 是一个数字，不是两个。
        assert_eq!(
            plain_text("<span>1,</span><span>000</span>"),
            "1,000",
            "千分位逗号不应被切开"
        );
        // 只由标点组成的块**不是**数字字面量——「数字字面量」至少要有一位数字。
        assert_eq!(
            plain_text("<span>.</span><span>5</span>"),
            ". 5",
            "单独的标点不该被当数字字面量"
        );
    }

    /// 闭合类标点后面要留空格。
    ///
    /// `)` `]` `}` `"` `'` 只出现在词的**末尾**，不会出现在词内部，
    /// 所以 `<span>(note)</span><span>hello</span>` 该是 "(note) hello"。
    #[test]
    fn closing_punctuation_keeps_a_space() {
        assert_eq!(
            plain_text("<span>(note)</span><span>hello</span>"),
            "(note) hello",
            "右括号后应留空格"
        );
        assert_eq!(
            plain_text("<span>\"Hello\"</span><span>world</span>"),
            "\"Hello\" world",
            "引号后应留空格"
        );
        // **取舍**：撇号可以出现在词内部，标签边界正好落在它后面时会被切开。
        // 这与「英文词在标签边界处被切开」（`hello` + `world`）是同一类行为，
        // 不是新缺陷——撤掉 `'` 只会把 `James'` + `book` 粘成 `James'book`。
        assert_eq!(
            plain_text("<span>don'</span><span>t</span>"),
            "don' t",
            "词内撇号在标签边界处会被切开（已知取舍）"
        );
    }

    /// 词内标点（连字符、下划线、斜杠、等号）同样**不是**词边界。
    #[test]
    fn hyphenated_word_is_not_split_at_a_tag_boundary() {
        assert_eq!(
            plain_text("<span>well-</span><span>known</span>"),
            "well-known",
            "连字符词不应被切开"
        );
        assert_eq!(
            plain_text("<span>foo_</span><span>bar</span>"),
            "foo_bar",
            "下划线词不应被切开"
        );
        assert_eq!(
            plain_text("<span>a/</span><span>b</span>"),
            "a/b",
            "斜杠不应被切开"
        );
        assert_eq!(
            plain_text("<span>a=</span><span>b</span>"),
            "a=b",
            "等号不应被切开"
        );
    }

    /// `<style>` 里的文字同样不是正文——CSS 里出现关键词会误判分类。
    #[test]
    fn plain_text_ignores_style_content() {
        let html = "<style>.a{content:'避雷'}</style><p>正文</p>";
        let text = plain_text(html);
        assert!(!text.contains("避雷"), "style 内容不应进入正文，实际: {text}");
    }

    /// `<title>` / `<iframe>` 里的文字也不是正文。
    ///
    /// 有些 RSS 源直接塞整页 HTML，`<title>` 里的站点名会混进正文。
    #[test]
    fn plain_text_ignores_title_and_iframe_content() {
        let html = "<title>避雷</title><iframe>内嵌避雷</iframe><p>正文</p>";
        let text = plain_text(html);
        assert!(!text.contains("避雷"), "title/iframe 内容不应进入正文，实际: {text}");
    }

    /// 内联 SVG 的 `<text>` 也不是正文。
    ///
    /// 图标里的字恰好含关键词时，会把一条普通素材误判成避雷/热点。
    #[test]
    fn inline_svg_text_is_not_body_text() {
        let text = plain_text("<p>正文</p><svg><text>避雷</text></svg>");
        assert!(!text.contains("避雷"), "SVG 里的文字不应进入正文，实际: {text}");
    }

    /// 连续空白折叠成一个空格。
    #[test]
    fn plain_text_collapses_runs_of_whitespace() {
        assert_eq!(plain_text("<p>a   \n  b</p>"), "a b");
    }

    /// **只含非 ASCII 空白的节点要整块剔掉**。
    ///
    /// `split_ascii_whitespace` 只切 ASCII 空白，所以一个只含 `&nbsp;`（U+00A0）
    /// 的节点会原样留下，拼成 "hello\u{a0}world"——
    /// 正文里凭空多个不可见字符，而且这块「空白」还把两侧该有的空格也吃掉了。
    #[test]
    fn whitespace_only_blocks_are_dropped() {
        assert_eq!(
            plain_text("<p>hello</p><p>&nbsp;</p><p>world</p>"),
            "hello world",
            "纯空白的节点应被剔掉"
        );
        assert_eq!(
            plain_text("<p>a</p><p>　</p><p>b</p>"),
            "a b",
            "全角空格节点应被剔掉"
        );
    }

    /// `classify` 是**纯文本**入口：它不剥 HTML，也不该丢字。
    ///
    /// 这条同时钉住两个语义：`<script>` 里的字**算**正文
    /// （调用方自己负责先剥 HTML），而纯文本里的尖括号内容**不丢**。
    #[test]
    fn classify_treats_input_as_plain_text() {
        // 纯文本入口不做 HTML 解析：`<script>` 里的字照样参与判定。
        assert_eq!(
            classify(pt("标题"), pt("<script>var x='避雷'</script>")),
            CATEGORY_AVOID,
            "纯文本入口不剥标签"
        );
        // 而 HTML 入口要先剥——同一段输入，两个入口结论不同。
        assert_eq!(
            classify_html(mk("标题"), mk("<script>var x='避雷'</script>")),
            CATEGORY_DRY,
            "HTML 入口要剥掉 script 子树"
        );
    }

    /// 纯文本入口**不丢字**——这正是拆成两个入口的理由。
    ///
    /// html5ever 会把 `<a争议>` 当成一个标签（标签名允许含非 ASCII 字符），
    /// 剥成纯文本后整段消失，连带「争议」这个词也没了。
    /// 纯文本入口不做解析，字符原样保留，判定照常生效。
    #[test]
    fn plain_text_entry_does_not_swallow_tag_like_content() {
        assert_eq!(
            classify(pt("<a争议>"), pt("")),
            CATEGORY_CONTROVERSY,
            "纯文本入口不该丢字"
        );
        assert_eq!(
            classify_html(mk("<a争议>"), mk("")),
            CATEGORY_DRY,
            "HTML 入口里 `<a争议>` 整个是标签名，正文为空"
        );
    }

    /// HTML 入口必须先剥标签再判定。
    ///
    /// 这条守一个变异：把 `classify_html` 里的 `plain_text` 调用去掉
    /// （直接拿原始 HTML 匹配），本条会红。
    #[test]
    fn classify_html_strips_html_before_matching() {
        assert_eq!(classify_html(mk("<p>踩坑指南</p>"), mk("")), CATEGORY_AVOID);
        assert_eq!(
            classify_html(mk("标题很普通"), mk("<div><script>var x='避雷'</script>正文</div>")),
            CATEGORY_DRY,
            "script 里的词不能算进正文"
        );
    }

    /// `&nbsp;`（U+00A0）**不能**把多字中文词切开。
    ///
    /// 「不要&nbsp;买这款」若被切成「不要 买这款」，「不要买」就匹配不上，
    /// 这条避雷素材会被丢进兜底桶「干货素材」——而且**不报任何错**。
    #[test]
    fn nbsp_does_not_split_a_chinese_keyword() {
        assert_eq!(
            classify_html(mk("<p>不要&nbsp;买这款</p>"), mk("")),
            CATEGORY_AVOID,
            "不换行空格不该把「不要买」切开"
        );
        let text = plain_text("<p>不要&nbsp;买这款</p>");
        assert!(
            !text.contains("不要 买这款"),
            "正文里不该凭空多出普通空格，实际: {text}"
        );
    }

    /// 纯文本入口同样不受空白影响。
    ///
    /// 用户手打的标题、库里读出来的摘要都可能是「不要 买这款」这种形态。
    #[test]
    fn whitespace_does_not_split_a_chinese_keyword() {
        assert_eq!(
            classify(pt("不要 买这款"), pt("")),
            CATEGORY_AVOID,
            "空白不该把「不要买」切开"
        );
    }

    /// 关键词**不能跨字段**命中。
    ///
    /// 「不要」（标题）+「买这款」（摘要）不能被拼成「不要买这款」——
    /// 否则一条普通素材会因为标题摘要恰好相邻而落到避雷桶。
    #[test]
    fn keywords_do_not_span_title_and_summary() {
        assert_eq!(
            classify(pt("不要"), pt("买这款")),
            CATEGORY_DRY,
            "关键词不应跨标题与摘要拼接命中"
        );
    }
}
