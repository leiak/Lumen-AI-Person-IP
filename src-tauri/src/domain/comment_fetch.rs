//! 抓公开评论页 + 从 HTML 里抽出评论。
//!
//! **为什么抓取放在后端**：设计文档 §5.3 的合规约束（单域名并发 1、
//! 两次请求间隔 ≥2s、不碰 robots 禁止的路径）**只有在后端抓时才落得了地**——
//! 前端直接抓的话，那几条约束一条也管不住。
//!
//! **抓来的评论必须有平台侧 id**：取不到 id 的**不按平台来源入库**
//! （`domain::comment::insert_external` 的规矩）——它们在这里就计入「跳过」。
//!
//! **选择器是可选的**：用户不填就依次试内置的那几个常见评论区选择器，
//! 第一个能选出元素的就是它；填了就只按用户给的那个抽。

use scraper::{Html, Selector};

use crate::infra::{http, robots};

/// 内置的评论区选择器（用户没填选择器时**按顺序**试）。
///
/// **第一个能选出元素的就是它**——不同站点的评论区结构差别很大，
/// 与其猜，不如挨个试。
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
const ID_ATTRS: [&str; 4] = ["data-comment-id", "data-id", "data-cid", "id"];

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
    /// **取不到平台侧 id** 的条数——这些**不入库**。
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
    let id_sels = parse_selectors(&["[data-comment-id]", "[data-id]"]);

    match selector {
        Some(sel) => {
            // **用户给的选择器坏了要说清**：一句「选择器写错了」比
            // 一句解析器原文有用得多（英文原文只进日志）。
            let s = Selector::parse(sel).map_err(|_| format!("选择器写错了: {sel}"))?;
            let (comments, skipped) = collect(&doc, &s, &content_sels, &id_sels);
            Ok(Extraction {
                comments,
                skipped,
                matched: sel.to_string(),
            })
        }
        None => {
            for sel in DEFAULT_SELECTORS {
                let Ok(s) = Selector::parse(sel) else { continue };
                let (comments, skipped) = collect(&doc, &s, &content_sels, &id_sels);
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
/// 返回 `(抽到的评论, 取不到平台侧 id 的条数)`。
fn collect(
    doc: &Html,
    selector: &Selector,
    content_sels: &[Selector],
    id_sels: &[Selector],
) -> (Vec<ExtractedComment>, usize) {
    let mut comments = Vec::new();
    let mut skipped = 0usize;
    for el in doc.select(selector) {
        let content = pick_content(&el, content_sels);
        if content.is_empty() {
            // **空正文不算评论**：页面上有些元素只是壳。
            continue;
        }
        match pick_external_id(&el, id_sels) {
            Some(id) => comments.push(ExtractedComment {
                external_id: id,
                content,
            }),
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
/// 再看它有没有专门放 id 的子元素。
fn pick_external_id(el: &scraper::ElementRef<'_>, id_sels: &[Selector]) -> Option<String> {
    for attr in ID_ATTRS {
        if let Some(v) = el.attr(attr) {
            let v = v.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    for sel in id_sels {
        for child in el.select(sel) {
            if let Some(v) = child
                .attr("data-comment-id")
                .or_else(|| child.attr("data-id"))
            {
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
/// **英文原文只进日志**，不进这里。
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
        assert_eq!(
            extraction.matched, "[data-comment-id]",
            "第一个能选出元素的内置选择器就该用它"
        );
    }

    /// **没有 `data-comment-id` 时退到下一个内置选择器**。
    ///
    /// **示例元素带 `id` 属性**：**取不到平台侧 id 的元素不入库**
    /// （计入「跳过」）——示例元素没有 id 的话，这里抽出来的是零条。
    #[test]
    fn the_next_builtin_selector_is_tried() {
        let page = "<html><body><div class=\"comment-item\" id=\"c1\">写得好</div></body></html>";
        let extraction = extract_comments(page, None).expect("抽取应成功");
        assert_eq!(extraction.comments.len(), 1, "实际: {:?}", extraction.comments);
        assert_eq!(extraction.matched, ".comment-item");
        assert_eq!(extraction.comments[0].content, "写得好");
    }

    /// **用户给的选择器就用它**。
    ///
    /// **示例元素用 `data-cid`**：平台侧 id 从 `data-comment-id` / `data-id` /
    /// `data-cid` / `id` 这几个属性里取；这里用一个**不在内置选择器里**的属性，
    /// 演示的正是「用户给的选择器说了算」。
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
        assert_eq!(extraction.skipped, 1, "取不到 id 的那条要计入跳过");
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

    /// **坏选择器要说清楚**。
    #[test]
    fn a_broken_selector_is_refused() {
        let err = extract_comments("<p>x</p>", Some("###")).expect_err("坏选择器要被拒");
        assert!(err.contains("选择器写错了"), "实际: {err}");
    }

    /// **能抓到页面并抽出评论**（真起一个假 HTTP 服务）。
    ///
    /// **绑在 `127.0.0.2` 上**：robots 的缓存按 origin 存，
    /// 别的用例都绑 `127.0.0.1`——端口被系统复用时，
    /// 缓存里那条**别的用例的规则**会替我们做判定，结果不可预期。
    /// 整个 `127.0.0.0/8` 都是回环，换个地址就与别的用例**不可能撞上**。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_page_is_fetched_and_the_comments_are_pulled_out() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));

        let robots_body = "User-agent: *\nDisallow:\n";
        let server = start_fake_server(
            "127.0.0.2",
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
        http::set_min_interval(http::MIN_INTERVAL);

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
    ///
    /// **绑在 `127.0.0.3` 上**（理由见上面那条用例）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_path_forbidden_by_robots_is_not_fetched() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));

        let robots_body = "User-agent: *\nDisallow: /private\n";
        let server = start_fake_server(
            "127.0.0.3",
            vec![response(200, robots_body.as_bytes())],
            1,
            Duration::from_millis(300),
        );
        let url = format!("http://{}/private/comments", server.addr);

        let err = fetch(&url, None).await.expect_err("被禁的路径不该抓");
        let count = server.handle.join().expect("假服务不该 panic");
        http::set_min_interval(http::MIN_INTERVAL);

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
