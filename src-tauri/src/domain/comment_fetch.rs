//! 抓公开评论页 + 从 HTML 里抽出评论。
//!
//! **为什么抓取放在后端**：设计文档 §5.3 的合规约束（单域名并发 1、
//! 两次请求间隔 ≥2s、不碰 robots 禁止的路径）**只有在后端抓时才落得了地**——
//! 前端直接抓的话，那几条约束一条也管不住。
//!
//! **抓来的评论必须有平台侧 id**：取不到 id 的**不按平台来源入库**
//! （`domain::comment::insert_external` 的规矩）——它们在这里就计入「跳过」。
//!
//! **同一个平台侧 id 只留一条**：一次抽取里 id 重复的，后一条不入库——
//! 入库是按 `external_id` 覆盖更新的（`ON CONFLICT ... DO UPDATE SET content`），
//! 重复的 id 会让**前一条的正文静默丢失**（界面上看不出任何异常）。
//!
//! **选择器是可选的**：用户不填就依次试内置的那几个常见评论区选择器，
//! 第一个能**抽出评论**的选择器就是它；填了就只按用户给的那个抽。

use std::collections::HashSet;

use scraper::{Html, Selector};

use crate::infra::{http, robots};

/// 内置的评论区选择器（用户没填选择器时**按顺序**试）。
///
/// **第一个能抽出评论的选择器就是它**——不同站点的评论区结构差别很大，
/// 与其猜，不如挨个试。
///
/// **能选到元素还不算**：那个选择器还得能抽出**带平台侧 id 的评论**，
/// 否则会被跳过（`extract_comments` 接着试下一个）。
pub const DEFAULT_SELECTORS: [&str; 8] = [
    "[data-comment-id]",
    ".comment-item",
    ".comment-list li",
    ".comments li",
    ".reply-item",
    "#comments .item",
    ".comment",
    "[data-id]",
];

/// 找正文用的子元素选择器（按顺序试，第一个有文字的胜出）。
const CONTENT_SELECTORS: [&str; 5] = [
    ".content",
    ".text",
    ".comment-content",
    ".comment-text",
    ".body",
];

/// 找平台侧 id 用的属性名（按顺序试）。
///
/// **不含 `id`**：HTML 的 `id` 是**文档级锚点 id**（`comments`、`ad-slot`……），
/// 跟「平台侧评论 id」无关。拿它当平台侧 id 会凭空造出用户根本没看到的评论，
/// 同一个 id 出现在多个元素上时还会互相覆盖。
const ID_ATTRS: [&str; 3] = ["data-comment-id", "data-id", "data-cid"];

/// 抽到的一条评论。
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedComment {
    /// 平台侧评论 id。**没有它就不入库**。
    pub external_id: String,
    /// 评论正文。
    pub content: String,
}

/// 一次抽取的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Extraction {
    /// 抽到的评论（**每条都有平台侧 id**）。
    pub comments: Vec<ExtractedComment>,
    /// **没能入库**的条数——**取不到平台侧 id** 的，
    /// **以及平台侧 id 与前面重复**的。
    ///
    /// **正文为空的壳元素不计入**：那些根本不是评论。
    pub skipped: usize,
    /// 实际用的是哪个选择器。
    pub matched: String,
}

/// 从 HTML 里抽评论。
///
/// **`selector` 是可选的**：填了就只按用户给的那个抽；
/// 不填就按 `DEFAULT_SELECTORS` 的顺序挨个试。
pub fn extract_comments(html: &str, selector: Option<&str>) -> Result<Extraction, String> {
    let doc = Html::parse_document(html);
    let content_sels = parse_selectors(&CONTENT_SELECTORS);

    match selector {
        Some(sel) => {
            // **用户给的选择器坏了要说清**：一句「选择器写错了」比
            // 一句解析器原文有用得多（英文原文只进日志）。
            let s = Selector::parse(sel).map_err(|e| {
                tracing::warn!(error = %e, selector = sel, "选择器解析失败");
                format!("选择器写错了: {sel}")
            })?;
            let (comments, skipped) = collect(&doc, &s, &content_sels);
            // **用户给的选择器一条都没选中**：要说清是**他那个选择器**的问题——
            // 用户填选择器正是「内置选择器不灵」的时候，这时更需要一句能照着改的话。
            // （不填选择器时同样「没找到」是 `Err`，这里也得是 `Err`——
            // 同一客观事实不能两种结论。）
            if comments.is_empty() {
                return Err(
                    "你给的选择器在这个页面上没选出评论，换个选择器或换个地址再试".to_string(),
                );
            }
            Ok(Extraction {
                comments,
                skipped,
                matched: sel.to_string(),
            })
        }
        None => {
            for sel in DEFAULT_SELECTORS {
                let Ok(s) = Selector::parse(sel) else { continue };
                let (comments, skipped) = collect(&doc, &s, &content_sels);
                if !comments.is_empty() {
                    return Ok(Extraction {
                        comments,
                        skipped,
                        matched: sel.to_string(),
                    });
                }
            }
            Err("这个页面里没找到评论列表，换个地址或自己填选择器再试".to_string())
        }
    }
}

/// 抓一个公开评论页并抽出评论。
///
/// **先查 robots**：被禁的路径**根本不请求**（连页面都不打开）。
pub async fn fetch(url: &str, selector: Option<&str>) -> Result<Extraction, String> {
    let allowed = robots::check(url).await?;
    if !allowed {
        return Err("这个地址被站点的 robots 规则挡住了，换个地址再试".to_string());
    }
    let resp = http::get(url).await?;
    if resp.status >= 400 {
        return Err(format!("抓取失败: {}", status_message(resp.status)));
    }
    extract_comments(&resp.text(), selector)
}

/// 按一个选择器把元素扫一遍。
///
/// 返回 `(抽到的评论, 没能入库的条数)`。
fn collect(
    doc: &Html,
    selector: &Selector,
    content_sels: &[Selector],
) -> (Vec<ExtractedComment>, usize) {
    let mut comments = Vec::new();
    let mut skipped = 0usize;
    // **同一个平台侧 id 只留第一条**。
    //
    // 入库是按 `external_id` 覆盖更新的（`insert_external` 是
    // `ON CONFLICT(record_id, external_id) DO UPDATE SET content`）——
    // 一次抽取里出现两个同 id 的元素时，后一条会把前一条的正文**顶掉**，
    // 用户看到的是「评论不见了」，界面上没有任何异常提示。
    let mut seen: HashSet<String> = HashSet::new();
    for el in doc.select(selector) {
        let content = pick_content(&el, content_sels);
        if content.is_empty() {
            // **空正文不算评论**：页面上有些元素只是壳。
            // **不计入 `skipped`**——它不是「没能入库的评论」，是根本不是评论的元素。
            continue;
        }
        match pick_external_id(&el) {
            Some(id) => {
                if !seen.insert(id.clone()) {
                    // **id 与前面重复**：只留第一条，这条不入库、计入 `skipped`。
                    skipped += 1;
                    continue;
                }
                comments.push(ExtractedComment {
                    external_id: id,
                    content,
                });
            }
            // **取不到平台侧 id 的不入库**——它会落进「同内容只留一条」
            // 的手动分支，等于退回「同文案不同用户互相覆盖」的老问题。
            None => skipped += 1,
        }
    }
    (comments, skipped)
}

/// 取一条评论的正文。
///
/// **优先取正文那个子元素**（`.content` 那一类）：
/// 整个元素里往往还有时间、点赞数那些，一并当正文就脏了。
///
/// **兜底是「自身 + 所有后代」的无分隔拼接**：没有 `.content` 那样的子元素时，
/// 正文里会粘上时间、点赞数（`<span class="time">` 的文字会紧跟在正文后面）。
/// 这是已知取舍——按直接子节点分别取文字再拼要重写整条抽取链，本轮不做。
fn pick_content(el: &scraper::ElementRef<'_>, content_sels: &[Selector]) -> String {
    for sel in content_sels {
        for child in el.select(sel) {
            let text = collapse_spaces(&child.text().collect::<String>());
            if !text.is_empty() {
                return text;
            }
        }
    }
    collapse_spaces(&el.text().collect::<String>())
}

/// 取一条评论的平台侧 id。
///
/// **先看元素自己的属性**（`data-comment-id` 那一类），
/// 再看它有没有**直接子元素**带着这样的属性。
///
/// **兜底只看直接子元素**（`el.child_elements()`，不看孙子）：
/// 评论经常是**嵌套**的（父评论里挂着回复）——父元素自己没有 id 时，
/// 按「所有后代」找会抓到**子回复的 id**，父评论与那条回复于是拿到同一个 id，
/// 入库时互相覆盖，**父评论的正文静默丢失**。
fn pick_external_id(el: &scraper::ElementRef<'_>) -> Option<String> {
    for attr in ID_ATTRS {
        if let Some(v) = el.attr(attr) {
            let v = v.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    for child in el.child_elements() {
        for attr in ID_ATTRS {
            if let Some(v) = child.attr(attr) {
                let v = v.trim();
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

/// 把连续的空白压成一个空格，并去掉首尾空白。
fn collapse_spaces(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 解析一组选择器；**解析不了的直接跳过**（内置的那几个都是对的，
/// 跳过不影响功能——总比整个功能挂掉强）。
fn parse_selectors(list: &[&str]) -> Vec<Selector> {
    list.iter()
        .filter_map(|s| Selector::parse(s).ok())
        .collect()
}

/// 把状态码翻成一句能照着改的话。
///
/// **只给中文**：底层库报错的中文翻译在 `infra/http.rs` 的 `brief_http_error`
/// 那里，这里只处理状态码。
fn status_message(status: u16) -> String {
    match status {
        403 => "对方不让抓（403）".to_string(),
        404 => "页面不存在（404）".to_string(),
        429 => "对方限流了（429），过一会儿再试".to_string(),
        s if s >= 500 => format!("对方服务出错了（{s}）"),
        s => format!("请求没成功（{s}）"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::http::tests::GLOBAL_LOCK;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    /// 一页有两条评论的 HTML。
    const PAGE: &str = "<html><body><ul class=\"comment-list\">\
        <li class=\"comment-item\" data-comment-id=\"c1\"><span class=\"content\">写得好</span></li>\
        <li class=\"comment-item\" data-comment-id=\"c2\"><span class=\"content\">催更</span></li>\
        </ul></body></html>";

    /// **内置选择器按顺序试**。
    ///
    /// **为什么这条重要**：不同站点的评论区结构差别很大，
    /// 与其猜一个，不如挨个试——试的顺序就是能不能抽到的关键。
    #[test]
    fn the_comments_are_pulled_out_by_the_builtin_selector() {
        let extraction = extract_comments(PAGE, None).expect("抽取应成功");
        assert_eq!(
            extraction.comments.len(),
            2,
            "两条评论都该抽出来，实际: {:?}",
            extraction.comments
        );
        assert_eq!(extraction.comments[0].external_id, "c1");
        assert_eq!(extraction.comments[0].content, "写得好");
        assert_eq!(extraction.comments[1].external_id, "c2");
        assert_eq!(extraction.comments[1].content, "催更");
        assert_eq!(
            extraction.matched, "[data-comment-id]",
            "第一个能选出元素的内置选择器就该用它"
        );
    }

    /// **没有 `data-comment-id` 时退到下一个内置选择器**。
    ///
    /// **示例元素用 `data-cid`**：平台侧 id 从 `data-comment-id` / `data-id` /
    /// `data-cid` 这几个属性里取（**不含 `id`**——那是文档级锚点 id）。
    /// 示例元素没有平台侧 id 的话，这里**抽不出评论**
    ///（会报「没找到评论列表」）。
    #[test]
    fn the_next_builtin_selector_is_tried() {
        let page = "<html><body><div class=\"comment-item\" data-cid=\"c1\">写得好</div></body></html>";
        let extraction = extract_comments(page, None).expect("抽取应成功");
        assert_eq!(extraction.comments.len(), 1, "实际: {:?}", extraction.comments);
        assert_eq!(extraction.matched, ".comment-item");
        assert_eq!(
            extraction.comments[0].external_id, "c1",
            "平台侧 id 要从 data-cid 里取"
        );
        assert_eq!(extraction.comments[0].content, "写得好");
    }

    /// **用户给的选择器就用它**。
    ///
    /// **示例元素用 `data-cid`**：它在 `ID_ATTRS` 里，
    /// 又**不在内置选择器里**——演示的正是「用户给的选择器说了算」。
    #[test]
    fn the_selector_the_user_gives_is_used() {
        let page = "<div class=\"mine\"><p data-cid=\"p1\">自定义</p></div>";
        let extraction = extract_comments(page, Some("[data-cid]")).expect("抽取应成功");
        assert_eq!(extraction.comments.len(), 1, "实际: {:?}", extraction.comments);
        assert_eq!(extraction.comments[0].external_id, "p1");
        assert_eq!(extraction.comments[0].content, "自定义");
        assert_eq!(extraction.matched, "[data-cid]");
    }

    /// **取不到平台侧 id 的那条要计入跳过，且不入库**。
    #[test]
    fn a_comment_without_a_platform_id_is_skipped() {
        let page = "<ul class=\"comments\">\
            <li class=\"comment-item\" data-comment-id=\"c1\">有 id</li>\
            <li class=\"comment-item\">没 id</li>\
            </ul>";
        let extraction = extract_comments(page, Some(".comment-item")).expect("抽取应成功");
        assert_eq!(
            extraction.comments.len(),
            1,
            "取不到 id 的那条不入库，实际: {:?}",
            extraction.comments
        );
        assert_eq!(extraction.comments[0].external_id, "c1");
        assert_eq!(extraction.skipped, 1, "取不到 id 的那条要计入跳过");
    }

    /// **嵌套的回复不能把子回复的 id 借给父评论**。
    ///
    /// **为什么这条重要**：父评论自己没有平台侧 id 时，
    /// 若按「所有后代」找 id，就会抓到**子回复的 id**——
    /// 父评论与那条回复拿到同一个 id，入库时互相覆盖，
    /// **父评论的正文静默丢失**（界面上看不出任何异常）。
    ///
    /// **正确做法**：兜底只看**直接子元素**。
    #[test]
    fn a_nested_reply_does_not_lend_its_id_to_the_parent() {
        let page = "<ul class=\"comments\">\
            <li class=\"comment-item\">\
              <div class=\"content\">父评论正文</div>\
              <ul><li class=\"comment-item\" data-comment-id=\"r1\">回复正文</li></ul>\
            </li>\
            </ul>";
        let extraction = extract_comments(page, Some(".comment-item")).expect("抽取应成功");
        assert_eq!(
            extraction.comments.len(),
            1,
            "只有那条回复有平台侧 id，实际: {:?}",
            extraction.comments
        );
        assert_eq!(extraction.comments[0].external_id, "r1");
        assert_eq!(extraction.comments[0].content, "回复正文");
        assert_eq!(
            extraction.skipped, 1,
            "父评论取不到 id，要计入跳过，实际: {}",
            extraction.skipped
        );
    }

    /// **一次抽取里同一个平台侧 id 只留第一条**。
    ///
    /// **为什么这条重要**：入库是按 `external_id` 覆盖更新的
    /// （`ON CONFLICT(record_id, external_id) DO UPDATE SET content`）——
    /// id 重复时后一条会把前一条的正文**顶掉**，用户看到的是「评论不见了」。
    #[test]
    fn a_duplicated_platform_id_is_kept_once() {
        let page = "<ul class=\"comments\">\
            <li class=\"comment-item\" data-comment-id=\"c1\">第一条</li>\
            <li class=\"comment-item\" data-comment-id=\"c1\">第二条</li>\
            </ul>";
        let extraction = extract_comments(page, Some(".comment-item")).expect("抽取应成功");
        assert_eq!(
            extraction.comments.len(),
            1,
            "同一个 id 只该留一条，实际: {:?}",
            extraction.comments
        );
        assert_eq!(
            extraction.comments[0].content, "第一条",
            "留的应该是第一条"
        );
        assert_eq!(extraction.skipped, 1, "重复的那条要计入跳过");
    }

    /// **正文取自正文那个子元素**，不是整个元素。
    ///
    /// **为什么这条重要**：评论块里往往还有时间、点赞数，
    /// 一并当正文就脏了。
    #[test]
    fn the_content_is_taken_from_the_child_element() {
        let page = "<li class=\"comment-item\" data-comment-id=\"c1\">\
            <span class=\"content\">真内容</span><span class=\"time\">2026-12-20</span></li>";
        let extraction = extract_comments(page, Some(".comment-item")).expect("抽取应成功");
        assert_eq!(
            extraction.comments[0].content, "真内容",
            "正文要取 .content 那一份，不是整块文字"
        );
    }

    /// **评论里的连续空白压成一个空格**。
    #[test]
    fn the_whitespace_in_a_comment_is_collapsed() {
        let page = "<li class=\"comment-item\" data-comment-id=\"c1\">\n  写得\n  很好\n</li>";
        let extraction = extract_comments(page, Some(".comment-item")).expect("抽取应成功");
        assert_eq!(extraction.comments[0].content, "写得 很好");
    }

    /// **页面里没有评论列表要说清楚**。
    #[test]
    fn a_page_without_comments_is_refused() {
        let err = extract_comments("<html><body><p>这里没有评论</p></body></html>", None)
            .expect_err("没评论要被拒");
        assert!(err.contains("没找到评论列表"), "实际: {err}");
    }

    /// **用户给的选择器一条都没选中，要说清是「他那个选择器」的问题**。
    ///
    /// **为什么这条重要**：用户填选择器正是「内置选择器不灵」的时候，
    /// 这时更需要一句能照着改的话——返回「成功但 0 条」只会让人干瞪眼。
    ///
    /// **与「不填选择器」那句文案要区分开**：不填时是「这个页面里没找到评论列表」，
    /// 填了则是「你给的选择器没选出评论」。
    #[test]
    fn a_user_selector_that_matches_nothing_is_refused() {
        let err = extract_comments(
            "<div class=\"comment-item\">写得好</div>",
            Some(".comment_items"),
        )
        .expect_err("选不到元素要被拒");
        assert!(
            err.contains("你给的选择器"),
            "错误文案要点明是用户给的选择器的问题，实际: {err}"
        );
    }

    /// **坏选择器要说清楚**。
    #[test]
    fn a_broken_selector_is_refused() {
        let err = extract_comments("<p>x</p>", Some("###")).expect_err("坏选择器要被拒");
        assert!(err.contains("选择器写错了"), "实际: {err}");
    }

    /// **能抓到页面并抽出评论**（真起一个假 HTTP 服务）。
    ///
    /// **前后各清一次 robots 缓存**：缓存按 origin 存，
    /// 而本用例绑的是 `127.0.0.1`——端口被系统复用时，
    /// 缓存里那条**别的用例的规则**会替我们做判定，结果不可预期。
    /// 清掉缓存后就与别的用例无关了。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_page_is_fetched_and_the_comments_are_pulled_out() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        crate::infra::robots::clear_cache();

        let robots_body = "User-agent: *\nDisallow:\n";
        let server = start_fake_server(
            "127.0.0.1",
            vec![
                response(200, robots_body.as_bytes()),
                response(200, PAGE.as_bytes()),
            ],
            2,
            Duration::from_millis(300),
        );
        let url = format!("http://{}/comments", server.addr);

        let extraction = fetch(&url, None).await.expect("抓取应成功");
        let count = server.handle.join().expect("假服务不该 panic");
        // **先把全局状态恢复，再断言**：断言失败时也不会污染别的用例。
        http::set_min_interval(http::MIN_INTERVAL);
        crate::infra::robots::clear_cache();

        assert_eq!(
            extraction.comments.len(),
            2,
            "两条评论都该抽出来，实际: {:?}",
            extraction.comments
        );
        assert_eq!(extraction.comments[0].content, "写得好");
        assert_eq!(
            count,
            2,
            "应请求两次：先 robots.txt，再页面"
        );
    }

    /// **robots 禁止的路径不许抓**——这是设计文档写明的合规约束。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_path_forbidden_by_robots_is_not_fetched() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        crate::infra::robots::clear_cache();

        let robots_body = "User-agent: *\nDisallow: /private\n";
        let server = start_fake_server(
            "127.0.0.1",
            vec![response(200, robots_body.as_bytes())],
            1,
            Duration::from_millis(300),
        );
        let url = format!("http://{}/private/comments", server.addr);

        let err = fetch(&url, None).await.expect_err("被禁的路径不该抓");
        let count = server.handle.join().expect("假服务不该 panic");
        // **先把全局状态恢复，再断言**：断言失败时也不会污染别的用例。
        http::set_min_interval(http::MIN_INTERVAL);
        crate::infra::robots::clear_cache();

        assert!(
            err.contains("robots"),
            "错误文案要说清是被 robots 禁了，实际: {err}"
        );
        assert_eq!(
            count,
            1,
            "只该请求 robots.txt，不该再请求页面，实际: {count}"
        );
    }

    /// **页面不存在（404）要说清**。
    ///
    /// **为什么这条重要**：这是用户看得见的错误文案之一。
    /// 只说「没找到评论列表」会让人以为是选择器的问题——
    /// 其实页面压根不存在。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_page_that_does_not_exist_says_so() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        crate::infra::robots::clear_cache();

        let robots_body = "User-agent: *\nDisallow:\n";
        let server = start_fake_server(
            "127.0.0.1",
            vec![
                response(200, robots_body.as_bytes()),
                response(404, b""),
            ],
            2,
            Duration::from_millis(300),
        );
        let url = format!("http://{}/comments", server.addr);

        let err = fetch(&url, None).await.expect_err("404 该报错");
        let count = server.handle.join().expect("假服务不该 panic");
        // **先把全局状态恢复，再断言**：断言失败时也不会污染别的用例。
        http::set_min_interval(http::MIN_INTERVAL);
        crate::infra::robots::clear_cache();

        assert!(
            err.contains("页面不存在"),
            "错误文案要说清是页面不存在，实际: {err}"
        );
        assert_eq!(count, 2, "先 robots.txt，再页面，两个请求都要发出去");
    }

    // ---- 假 HTTP 服务 ----

    /// accept 一个连接，并把它**改回阻塞模式**。
    ///
    /// **Windows 上必须这么干**：非阻塞监听 socket accept 出来的连接
    /// 会**继承**非阻塞标志（Unix 上不继承）。
    /// 不改回来的话，`read()` 在数据还没到时立刻返回 `WouldBlock`——
    /// 服务端于是读不到请求头、提前把响应甩出去再把连接一关，
    /// 客户端拿到 `ConnectionReset`，整套用例随机变红。
    fn accept_blocking(listener: &TcpListener) -> std::io::Result<TcpStream> {
        let (stream, _) = listener.accept()?;
        stream.set_nonblocking(false)?;
        Ok(stream)
    }

    /// 假服务：按顺序回放 `responses` 里的 raw 报文，并记录收到的请求数。
    struct FakeServer {
        addr: SocketAddr,
        handle: std::thread::JoinHandle<usize>,
    }

    /// 启动假 HTTP 服务，**绑在指定的回环地址上**。
    ///
    /// 回放 `responses` 里的 raw 报文（按收到的请求顺序取，取完了回 404）。
    ///
    /// `expect` = **期望收到的请求数**；`grace` = 收够之后**再多等多久**，
    /// 用来发现「本来不该发生的额外请求」。
    ///
    /// **按「请求数」收摊、不按「时长」收摊**：第二个请求要等第一个响应
    /// **整个读完**才发得出来；按时长收摊，那段等待就成了 flaky 的根源。
    fn start_fake_server(
        bind_ip: &str,
        responses: Vec<Vec<u8>>,
        expect: usize,
        grace: Duration,
    ) -> FakeServer {
        let listener = TcpListener::bind((bind_ip, 0)).expect("绑定本地端口");
        listener.set_nonblocking(true).expect("设为非阻塞");
        let addr = listener.local_addr().expect("读本地地址");
        let handle = std::thread::spawn(move || {
            let mut count = 0usize;
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut last_hit = Instant::now();
            while Instant::now() < deadline {
                match accept_blocking(&listener) {
                    Ok(mut stream) => {
                        count += 1;
                        last_hit = Instant::now();
                        let resp = responses
                            .get(count - 1)
                            .cloned()
                            .unwrap_or_else(|| response(404, b""));
                        std::thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                            // 先把请求头读完再回，否则客户端可能收到 RST。
                            if !read_request_head(&mut stream) {
                                return;
                            }
                            let _ = stream.write_all(&resp);
                            let _ = stream.flush();
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        // 收够期望的请求之后，再等一小段时间没有新连接就收摊：
                        // 这样「本来不该发生的额外请求」会被数出来。
                        if count >= expect && last_hit.elapsed() > grace {
                            break;
                        }
                        // **请求没来齐**（客户端提前失败、或压根没发第二个请求）：
                        // 静默超过 3 秒就收摊——否则 `server.handle.join()`
                        // 会一直等到 15 秒的 deadline，用例白等。
                        //
                        // **3 秒足够宽裕**：限速调到 10ms，两个请求之间只隔 10ms。
                        if count < expect && last_hit.elapsed() > Duration::from_secs(3) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            count
        });
        FakeServer { addr, handle }
    }

    /// 构造一个带 `Content-Length` 的 raw 响应。
    fn response(status: u16, body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: text/html; charset=utf-8\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    /// 读到 HTTP 请求头结束（`\r\n\r\n`）为止。
    ///
    /// 返回**是否真的读到了一份请求头**：
    /// 对端连上就断了、或读超时，都算「没读到」——
    /// 这时候服务端不能回任何东西（回了就是给客户端一个来路不明的应答，
    /// 还可能把它顶成 RST）。
    fn read_request_head(stream: &mut TcpStream) -> bool {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => return false,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        return true;
                    }
                }
                Err(_) => return false,
            }
        }
    }
}
