use std::collections::HashSet;

/// shingle 的长度（**字符**数，不是字节数）。
///
/// 中文一个字是 3 个字节，按字节切会把一个字切成三半，
/// 拼出来的 shingle 永远对不上——相似度会恒等于 0。
pub const SHINGLE_SIZE: usize = 4;

/// 相似度达到这个值就算「和历史文章太像」。
pub const SIMILARITY_THRESHOLD: f64 = 0.6;

/// 取文本的字符 shingle 集合。
///
/// **先去掉空白**：正文里的换行与缩进不影响内容相似度，
/// 留着会让「同一篇文章的不同排版」算出不同的相似度。
pub fn shingles(text: &str, size: usize) -> HashSet<String> {
    let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    if chars.is_empty() || size == 0 {
        return HashSet::new();
    }
    if chars.len() < size {
        // 文本比一个 shingle 还短：整段当成一个 shingle。
        let whole: String = chars.iter().collect();
        return HashSet::from([whole]);
    }
    let mut out = HashSet::new();
    for w in chars.windows(size) {
        out.insert(w.iter().collect::<String>());
    }
    out
}

/// 两个 shingle 集合的 Jaccard 相似度：`|A ∩ B| / |A ∪ B|`。
///
/// **两个都空时返回 0**（不是 1）：两篇都没内容的稿子不该算「完全一样」。
pub fn jaccard_sets(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    let inter = a.iter().filter(|s| b.contains(*s)).count();
    let union = a.len() + b.len() - inter;
    if union == 0 {
        return 0.0;
    }
    inter as f64 / union as f64
}

/// 两段正文的 Jaccard 相似度。
pub fn jaccard(a: &str, b: &str) -> f64 {
    jaccard_sets(&shingles(a, SHINGLE_SIZE), &shingles(b, SHINGLE_SIZE))
}

/// 与一组历史正文的**最高**相似度。
///
/// 返回 `None` = **没有可比的历史文章**（历史全为空）。
/// 这与「相似度是 0」是两种不同的意思，别混成 0——
/// `article.sim_score` 存的就是这个值，`None` 才能表达「没比过」。
pub fn max_similarity(content: &str, history: &[String]) -> Option<f64> {
    let base = shingles(content, SHINGLE_SIZE);
    let mut best: Option<f64> = None;
    for h in history {
        if h.trim().is_empty() {
            continue;
        }
        let s = jaccard_sets(&base, &shingles(h, SHINGLE_SIZE));
        best = Some(match best {
            None => s,
            Some(m) => m.max(s),
        });
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_texts_are_fully_similar() {
        let a = "今天聊聊幂等设计的三个要点";
        let s = jaccard(a, a);
        assert!((s - 1.0).abs() < f64::EPSILON, "同一段文本应完全相似，实际: {s}");
    }

    #[test]
    fn unrelated_texts_are_not_similar() {
        let s = jaccard("今天聊聊幂等设计的三个要点", "完全不相干的另一段内容讲的是园艺与施肥");
        assert!(s < 0.2, "不相干的文本不该相似，实际: {s}");
    }

    /// 空白**不该**影响相似度——排版变了不等于内容变了。
    #[test]
    fn whitespace_does_not_change_similarity() {
        let a = "今天聊聊幂等设计的三个要点";
        let b = "今天聊聊\n幂等 设计的\n三个要点\n";
        let s = jaccard(a, b);
        assert!((s - 1.0).abs() < f64::EPSILON, "空白不该影响相似度，实际: {s}");
    }

    /// 两段都空 → 0，**不是 1**。
    ///
    /// 返回 1 会让「两篇空稿」被判成「完全重复」——
    /// 而空稿本来就该被字数检查拦下来，不该在这里再叠一条误报。
    #[test]
    fn empty_text_scores_zero_not_one() {
        assert_eq!(jaccard("", ""), 0.0, "两段都空不该算「完全一样」");
    }

    /// 没有可比的历史文章 → `None`（「没比过」），不是 `Some(0.0)`。
    #[test]
    fn max_similarity_returns_none_when_there_is_nothing_to_compare() {
        assert_eq!(max_similarity("正文", &[]), None, "没有历史文章时是「没比过」");
        assert_eq!(
            max_similarity("正文", &[String::new()]),
            None,
            "历史全是空串时也是「没比过」"
        );
    }

    #[test]
    fn max_similarity_picks_the_highest_history_score() {
        let content = "今天聊聊幂等设计的三个要点";
        let history = [
            "完全不相干的内容讲园艺与施肥".to_string(),
            "今天聊聊幂等设计的三个要点".to_string(),
        ];
        let best = max_similarity(content, &history).expect("有可比的历史文章");
        assert!((best - 1.0).abs() < f64::EPSILON, "应取最高分，实际: {best}");
    }

    /// shingle 必须按**字符**切，不按字节。
    ///
    /// 「中文测试」是 4 个字 = 12 个字节。按字节切 4 字节会切出
    /// 3 个乱码碎片，跟任何别的文本都对不上——相似度恒为 0。
    #[test]
    fn shingles_are_cut_by_character_not_by_byte() {
        let s = shingles("中文测试", 4);
        assert_eq!(s.len(), 1, "四个字正好一个 shingle，实际: {s:?}");
        assert!(s.contains("中文测试"), "实际: {s:?}");
    }
}
