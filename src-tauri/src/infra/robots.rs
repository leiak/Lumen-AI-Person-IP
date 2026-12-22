use crate::infra::http;

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

/// 一组 robots 规则。
struct Group {
    agents: Vec<String>,
    /// `(是否允许, 路径模式)`
    rules: Vec<(bool, String)>,
}

/// robots.txt 缓存的有效期（1 小时）。
const ROBOTS_CACHE_TTL: Duration = Duration::from_secs(3600);

/// 缓存的 robots.txt 正文上限（500 KiB）。
///
/// RFC 9309 §2.5 要求解析器至少能处理 500 KiB 的 robots.txt，
/// 这正好是个合理上限：**超过它的正文照常判定，只是不缓存**——
/// 否则 50 个 origin 最坏就是 250 MB 常驻内存。
const ROBOTS_CACHE_MAX_BYTES: usize = 500 * 1024;

/// robots.txt 缓存：同一 origin 只取一次。
///
/// key = origin（`scheme://host[:port]`），value = `(规则正文, 抓取时刻)`。
///
/// **为什么必须有**：限速器按 host 分桶（同 host 串行、相邻两次至少隔 2 秒），
/// 用户配 50 个**同域名**的源 → 50 次 robots 请求 → 光限速就 100 秒，
/// 把整轮采集的时长上限吃光。RFC 9309 §2.4 也建议缓存。
static CACHE: OnceLock<RwLock<HashMap<String, (String, Instant)>>> = OnceLock::new();

/// 拆解 robots.txt 文本为分组。
///
/// **空行不结束分组**（RFC 9309 §2.1：group 由下一个 user-agent 行或 EOF 终止）——
/// 很容易被后人「顺手改成空行分段」而悄悄破坏。
///
/// **出现在任何 user-agent 行之前的 `allow` / `disallow` 按 RFC 应被忽略**
/// （group 必须以 user-agent 行开头）：这类规则没有归属，直接丢掉。
fn parse_groups(text: &str) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let mut agents: Vec<String> = Vec::new();
    let mut rules: Vec<(bool, String)> = Vec::new();

    for raw in text.lines() {
        // `#` 之后是注释
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().to_lowercase();
        let value = value.trim().to_string();
        match key.as_str() {
            "user-agent" => {
                // 遇到新的 UA 行时，如果已经攒了规则，说明上一组结束了
                if !rules.is_empty() {
                    if agents.is_empty() {
                        // 规则出现在任何 user-agent 行之前 → 没有归属，
                        // 按 RFC 9309 §2.1 忽略掉（不留一个 agents 为空的空组）。
                        rules.clear();
                    } else {
                        groups.push(Group {
                            agents: std::mem::take(&mut agents),
                            rules: std::mem::take(&mut rules),
                        });
                    }
                }
                agents.push(value.to_lowercase());
            }
            "allow" => rules.push((true, value)),
            "disallow" => rules.push((false, value)),
            _ => {}
        }
    }
    if !agents.is_empty() {
        groups.push(Group { agents, rules });
    }
    groups
}

/// C0 控制符与全部非 ASCII —— WHATWG 的 C0 control percent-encode set。
fn needs_c0_encode(c: char) -> bool {
    let v = c as u32;
    // U+0000–U+001F 是 C0 控制符；U+007F 及以上（含全部非 ASCII）也要编码。
    // 可打印 ASCII（U+0020–U+007E）不编码。
    !(0x20..=0x7E).contains(&v)
}

/// WHATWG 的 **path** percent-encode set。
///
/// **已逐字符对照 `url` crate 实测过**（0x01–0x7F 全量扫一遍）：
/// 路径侧两边只差 `^` 一个字符——`url` 编它（`/a^b` → `/a%5Eb`），
/// 所以我们也要编，否则 `Disallow: /a^b` 永远匹配不上 URL 侧的 `/a%5Eb`。
/// 查询侧两边零差异（`^` 不在 query 集里）。
///
/// **别只照 WHATWG 抄**：编码集必须和 `url` crate 实际行为对齐，
/// 抄错了就是「规则侧编了、URL 侧没编」或反过来，两边对不上 →
/// 该禁的路径被判为允许。
fn in_path_encode_set(c: char) -> bool {
    needs_c0_encode(c) || matches!(c, ' ' | '"' | '#' | '<' | '>' | '?' | '^' | '`' | '{' | '}')
}

/// WHATWG 的 **query** percent-encode set（http/https 属特殊 URL，
/// 用的是 special-query 集，比普通 query 集多一个 `'`）。
///
/// 与 path 集的差别：query 集**没有** `?` `^` `` ` `` `{` `}`，多了 `'`。
fn in_query_encode_set(c: char) -> bool {
    needs_c0_encode(c) || matches!(c, ' ' | '"' | '#' | '<' | '>' | '\'')
}

/// 按给定的编码集做百分号编码。
///
/// **`*` / `$` / `%` 一律原样保留**：
/// - `*` 与 `$` 是 glob 元字符，编码了就永远匹配不上；
/// - `%` 不在编码集里，已有的百分号编码要原样保留。
fn percent_encode(s: &str, in_set: fn(char) -> bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '*' || ch == '$' || ch == '%' {
            out.push(ch);
        } else if in_set(ch) {
            let mut buf = [0u8; 4];
            for byte in ch.encode_utf8(&mut buf).as_bytes() {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0f) as usize] as char);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// 把 robots.txt 里的规则模式归一化成 URL 侧的形式。
///
/// **为什么必须做**：URL 侧的 path 一定是百分号编码过的
/// （`https://a.com/私密` → `/%E7%A7%81%E5%AF%86`，裸空格 → `%20`），
/// 而 robots.txt 里的规则是原始 UTF-8（`Disallow: /私密`）。
/// 两边不归一就**永远匹配不上** → 该禁的路径被判为允许，
/// 等于没遵守 robots.txt。
///
/// 规则里的第一个 `?` 是「路径 / 查询串」的分界：
/// 路径部分按 path 编码集处理，查询部分按 query 编码集处理
/// （两者只差 `?` `` ` `` `{` `}` 与 `'`）。
fn normalize_pattern(pattern: &str) -> String {
    let (head, tail) = match pattern.split_once('?') {
        Some((h, t)) => (h, Some(t)),
        None => (pattern, None),
    };
    // `url` crate 对 http/https 会把路径里的 `\` 归一成 `/`（WHATWG 规则），
    // 规则侧要跟着归一，否则两边永远对不上。
    let head: String = head
        .chars()
        .map(|c| if c == '\\' { '/' } else { c })
        .collect();
    let mut out = percent_encode(&head, in_path_encode_set);
    if let Some(t) = tail {
        out.push('?');
        out.push_str(&percent_encode(t, in_query_encode_set));
    }
    out
}

/// 路径模式匹配（支持 `*` 与结尾的 `$`）。
fn glob_match(pattern: &str, path: &str) -> bool {
    // 用 `strip_suffix` 剥 `$` 而不是 `&pattern[..pattern.len()-1]`：
    // 后者要靠「`$` 是 ASCII 单字节、末字节必为 `$`」才敢切，
    // 换成多字节锚点就会切在字符中间而 panic。`strip_suffix` 没这个坑。
    let (raw_core, anchored) = match pattern.strip_suffix('$') {
        Some(core) => (core, true),
        None => (pattern, false),
    };
    let core = normalize_pattern(raw_core);
    let segs: Vec<&str> = core.split('*').collect();
    if segs.len() == 1 {
        return if anchored {
            path == core
        } else {
            path.starts_with(&core)
        };
    }
    if !path.starts_with(segs[0]) {
        return false;
    }
    // `segs[0]` 已被上面的 `starts_with` 证明是 path 的前缀，
    // 所以 `segs[0].len()` 必落在 path 的字符边界上，切片安全。
    let mut rest = &path[segs[0].len()..];
    for seg in &segs[1..segs.len() - 1] {
        match rest.find(seg) {
            Some(i) => rest = &rest[i + seg.len()..],
            None => return false,
        }
    }
    let last = segs[segs.len() - 1];
    if anchored {
        rest.ends_with(last)
    } else {
        rest.contains(last)
    }
}

/// 判定某个路径是否被 robots.txt 允许。
///
/// **纯函数**：输入是 robots.txt 正文与路径，输出是允许/拒绝。
/// 没有匹配到任何组 → 允许（没有针对我们的规则）。
pub fn is_allowed(rules: &str, path: &str) -> bool {
    let groups = parse_groups(rules);

    // 收集命中的规则。
    //
    // **比较必须忽略大小写**：`parse_groups` 把 UA 行统一转成了小写，
    // 而 `UA_TOKEN` 是驼峰的 `"LumenPersonIP"`——直接 `==` 的话
    // 精确组**永远匹配不上**，会一路掉到 `*` 组去，
    // 于是「精确组优先」这条规则形同虚设。
    //
    // **同名组要合并**（RFC 9309 §2.2.2）：同一个产品 token 散落在多个组里时，
    // 规则是它们的并集。只取第一个组的话，后面的 `Disallow` 会被整条漏掉——
    // 而「多个 `User-agent: *` 组」在真实站点的 robots.txt 里并不罕见。
    let mut matched: Vec<&(bool, String)> = Vec::new();
    let mut has_exact = false;
    for g in &groups {
        // 一条规则都没有的组不算「匹配到精确组」——它没有针对我们说过任何话，
        // 不该把 `*` 组的 `Disallow` 整条吞掉（那是实打实的违反 robots.txt）。
        //
        // 但**空值 `Disallow:` 不算「没有规则」**：那是站点明说「对这个 agent 没有限制」，
        // 匹配到了就只看这个组，`*` 组不适用（RFC 9309 §2.2.2）。
        if g.rules.is_empty() {
            continue;
        }
        if g.agents
            .iter()
            .any(|a| a.as_str().eq_ignore_ascii_case(http::UA_TOKEN))
        {
            has_exact = true;
            matched.extend(g.rules.iter());
        }
    }
    // 有精确组就**完全忽略** `*` 组（RFC 9309 §2.2.2）。
    if !has_exact {
        for g in &groups {
            // `*` 是通配符、不是产品 token，所以这里是**精确比较**，
            // 不像上面的 UA 名那样做大小写折叠。
            if g.agents.iter().any(|a| a == "*") {
                matched.extend(g.rules.iter());
            }
        }
    }

    // 最长匹配优先；同长度时 Allow 优先。
    let mut best: Option<(usize, bool)> = None;
    for (allow, pattern) in matched {
        // `Disallow:` 空值 = 不限制任何路径，跳过
        if pattern.is_empty() {
            continue;
        }
        if !glob_match(pattern, path) {
            continue;
        }
        // 规则长度按**原始模式**的字符数算，不按编码后的：
        // 按 Google 口径，`*` 与 `$` 各算 1 个字符；
        // RFC 9309 的「most octets」口径只在规则含非 ASCII 时才与之有差异，
        // 这里保持 Google 口径。别改成 `len()`（字节数）——
        // 那会让含中文的规则长度虚高，最长匹配的排序结果就变了。
        let len = pattern.chars().count();
        match best {
            None => best = Some((len, *allow)),
            Some((best_len, best_allow)) => {
                if len > best_len || (len == best_len && *allow && !best_allow) {
                    best = Some((len, *allow));
                }
            }
        }
    }
    match best {
        Some((_, allow)) => allow,
        None => true,
    }
}

/// 按状态码与正文决定某个路径是否允许抓取。
///
/// 抽成**纯函数**是为了让整张状态码矩阵**不用开网络**就能测。
fn decide(status: u16, body: &str, path: &str) -> bool {
    match status {
        // 正常拿到 robots.txt → 按规则判定。
        200..=299 => is_allowed(body, path),
        // 服务器明确拒绝（`401` / `403`）与被限流（`429`）→ 不允许。
        401 | 403 | 429 => false,
        // 服务端错误 → RFC 9309 §2.3.1.4：robots.txt 因服务端错误不可达时
        // 按完全禁止处理。`5xx` / `429` 恰恰是「对方在限流或封禁」的时刻，
        // 继续抓是最不该发生的行为。
        500..=599 => false,
        // `404` / `410`（没有 robots.txt）与其它 `4xx`（资源不存在）→ 没有限制。
        400..=499 => true,
        // 重定向：reqwest 默认已跟随跳转，落到这里说明没有规则可依。
        300..=399 => true,
        // `1xx` 等没见过的状态码：不据此拒绝。
        _ => true,
    }
}

/// 取缓存。
fn cache() -> &'static RwLock<HashMap<String, (String, Instant)>> {
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// 取缓存里的 robots.txt 正文（未命中或已过期返回 `None`）。
fn cache_get(origin: &str) -> Option<String> {
    {
        let map = cache().read().unwrap_or_else(|e| e.into_inner());
        let (rules, at) = map.get(origin)?;
        if at.elapsed() < ROBOTS_CACHE_TTL {
            return Some(rules.clone());
        }
        // 过期了 → 落到下面把它清掉。
    }
    // **必须先释放读锁再拿写锁**：`std::sync::RwLock` 不可重入，
    // 同一线程持着读锁再去拿写锁会**死锁**。
    let mut map = cache().write().unwrap_or_else(|e| e.into_inner());
    // 只删「确实还是过期」的那一条——可能已经被别人换成新的了。
    if map
        .get(origin)
        .is_some_and(|(_, at)| at.elapsed() >= ROBOTS_CACHE_TTL)
    {
        map.remove(origin);
    }
    None
}

/// 写回缓存。
fn cache_put(origin: &str, rules: &str) {
    let mut map = cache().write().unwrap_or_else(|e| e.into_inner());
    map.insert(origin.to_string(), (rules.to_string(), Instant::now()));
}

/// 清空 robots.txt 缓存。**仅测试用**。
#[cfg(test)]
pub(crate) fn clear_cache() {
    cache().write().unwrap_or_else(|e| e.into_inner()).clear();
}

/// 取某个地址的 robots.txt 并判定路径是否被允许。
///
/// **状态码口径**：
///
/// | 响应 | 判定 | 理由 |
/// |---|---|---|
/// | `2xx` | 按规则判定 | 正常拿到 robots.txt |
/// | `404` / `410` | 允许 | 没有 robots.txt = 没有限制 |
/// | 其它 `4xx` | 允许 | 资源不存在 = 无限制 |
/// | `401` / `403` | **拒绝** | 服务器明确拒绝 |
/// | `429` | **拒绝** | 被限流 |
/// | `5xx` | **拒绝** | 服务端错误 → RFC 9309 §2.3.1.4「完全禁止」 |
/// | `3xx` | 允许 | reqwest 默认已跟随跳转，没有规则可依 |
/// | 网络错误 | 允许 + `warn` | 见下 |
///
/// **网络错误时放行是有意偏离 RFC 9309 §2.3.1.4**（那里要求不可达时完全禁止）：
/// 走到这里多半是**自己这边**断网 / 超时，fail-closed 会让整轮采集颗粒无收，
/// 与产品目标冲突。对方站点真的挂了，那是下一轮的事。
///
/// **跨主机重定向是简化处理**：RFC 9309 §2.3.1.2 要求重定向后
/// 「in the context of the initial authority」套用规则；`reqwest` 默认跟随跳转，
/// 所以 `a.com/robots.txt` 跳到 `b.com/robots.txt` 时，
/// 我们会把 b.com 的规则套到 a.com 上。这有意保留：跨主机跳 robots.txt 极罕见，
/// 且影响方向偏保守（多禁一点，不漏抓被禁路径）。
pub async fn check(url: &str) -> Result<bool, String> {
    let (origin, _host, path) = http::split_url(url)?;

    // 同一 origin 的多个源只取一次 robots.txt。
    if let Some(rules) = cache_get(&origin) {
        return Ok(is_allowed(&rules, &path));
    }

    let robots_url = format!("{origin}/robots.txt");
    match http::get(&robots_url).await {
        Ok(resp) => {
            let status = resp.status;
            let body = resp.text();
            if (300..400).contains(&status) {
                // **不是失败**：重定向按允许处理，这是**例行事件**，用 `info!` 不用 `warn!`。
                tracing::info!("robots.txt 返回重定向状态码 {status}，按允许处理: {robots_url}");
            }
            // 只缓存「确定的答案」：`2xx`（拿到规则）与 `404` / `410`（确定没有）。
            // `401` / `403` / `429` / `5xx` **不缓存**——
            // Cloudflare 的一次临时 403 不该把整个域名封禁一小时。
            //
            // 正文超过 `ROBOTS_CACHE_MAX_BYTES` 也**不缓存**（照样判定）：
            // 缓存是无上限的内存占用，50 个 origin 最坏就是几十 MB。
            if (200..300).contains(&status) {
                if body.len() <= ROBOTS_CACHE_MAX_BYTES {
                    cache_put(&origin, &body);
                }
            } else if status == 404 || status == 410 {
                // 没有 robots.txt → 缓存空正文（等价于「没有任何规则」）。
                cache_put(&origin, "");
            }
            Ok(decide(status, &body, &path))
        }
        Err(e) => {
            tracing::warn!("获取 robots.txt 失败，按允许处理: {robots_url} ({e})");
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::http::tests::GLOBAL_LOCK;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};

    #[test]
    fn no_rules_means_allowed() {
        assert!(is_allowed("", "/feed.xml"));
        assert!(is_allowed("User-agent: *\n", "/feed.xml"));
    }

    #[test]
    fn wildcard_group_disallows_prefix() {
        let rules = "User-agent: *\nDisallow: /private\n";
        assert!(!is_allowed(rules, "/private/feed.xml"));
        assert!(is_allowed(rules, "/public/feed.xml"));
    }

    /// 精确匹配的 UA 组**优先于** `*` 组。
    ///
    /// 这条同时钉住了**大小写**：UA 行在解析时统一转成了小写，
    /// 而 `UA_TOKEN` 是驼峰的 `"LumenPersonIP"`——
    /// 比较时若不忽略大小写，精确组永远匹配不上，会一路掉到 `*` 组，
    /// 第一条断言立刻红。
    #[test]
    fn exact_agent_group_wins_over_wildcard() {
        let rules = "User-agent: *\nDisallow: /\n\nUser-agent: LumenPersonIP\nDisallow: /nope\n";
        assert!(is_allowed(rules, "/feed.xml"), "精确组放行时应允许");
        assert!(!is_allowed(rules, "/nope/x"), "精确组禁止时应拒绝");
    }

    /// 散落在多个组里的同名 UA，规则要**合并**（RFC 9309 §2.2.2）。
    ///
    /// 只取第一个组的话，后面的 `Disallow` 会被整条漏掉——
    /// 而「多个 `User-agent: *` 组」在真实站点的 robots.txt 里并不罕见。
    #[test]
    fn same_agent_groups_are_merged() {
        let rules = "User-agent: *\nDisallow: /a\n\nUser-agent: *\nDisallow: /b\n";
        assert!(!is_allowed(rules, "/a/x"), "第一个组的规则要生效");
        assert!(!is_allowed(rules, "/b/x"), "第二个组的规则也要生效");
    }

    /// 最长匹配优先。
    #[test]
    fn longest_match_wins() {
        let rules = "User-agent: *\nDisallow: /a\nAllow: /a/b\n";
        assert!(!is_allowed(rules, "/a/x"));
        assert!(is_allowed(rules, "/a/b/x"));
    }

    /// 长度相同时 Allow 优先。
    #[test]
    fn allow_wins_on_tie() {
        let rules = "User-agent: *\nDisallow: /x\nAllow: /x\n";
        assert!(is_allowed(rules, "/x/y"));
    }

    /// `Disallow:` 空值 = 不限制任何路径。
    #[test]
    fn empty_disallow_allows_everything() {
        let rules = "User-agent: *\nDisallow:\n";
        assert!(is_allowed(rules, "/anything"));
    }

    #[test]
    fn wildcard_pattern_matches() {
        let rules = "User-agent: *\nDisallow: /*.xml\n";
        assert!(!is_allowed(rules, "/feed.xml"));
        assert!(is_allowed(rules, "/feed.json"));
    }

    #[test]
    fn dollar_anchor_matches_exactly() {
        let rules = "User-agent: *\nDisallow: /exact$\n";
        assert!(!is_allowed(rules, "/exact"));
        assert!(is_allowed(rules, "/exact/more"));
    }

    /// 注释不生效。
    #[test]
    fn comments_are_ignored() {
        let rules = "# Disallow: /\nUser-agent: *\nAllow: /\n";
        assert!(is_allowed(rules, "/feed.xml"));

        // 行尾注释不能被当成路径的一部分。
        // 不剥注释时值会变成 "/x # 仅公开目录"，前缀匹配 "/x/y" 失败 → 变成放行 → 这条断言红。
        assert!(!is_allowed(
            "User-agent: *\nDisallow: /x # 仅公开目录\n",
            "/x/y"
        ));
    }

    /// 连续多个 User-agent 行属于同一组。
    #[test]
    fn consecutive_user_agent_lines_share_a_group() {
        let rules = "User-agent: LumenPersonIP\nUser-agent: OtherBot\nDisallow: /x\n";
        assert!(!is_allowed(rules, "/x/y"));
    }

    // ---- 规则归一化与分组边界 ----

    /// 精确组**一条有效规则都没有**时，不能把 `*` 组整条忽略。
    ///
    /// 这条守的是「实打实违反 robots.txt」：
    /// 精确组存在但没规则 → 应当退回 `*` 组，`*` 组的 `Disallow` 必须生效。
    /// 少了这个判断，`/private/feed.xml` 会被判为允许 → 采集器抓到了本应被禁的路径。
    #[test]
    fn exact_group_without_rules_falls_back_to_wildcard() {
        // 末尾的精确组一条规则都没有。
        let rules = "User-agent: *\nDisallow: /private\n\nUser-agent: LumenPersonIP\n";
        assert!(
            !is_allowed(rules, "/private/feed.xml"),
            "精确组没有规则时，`*` 组的禁用必须生效"
        );
        assert!(is_allowed(rules, "/public/feed.xml"));

        // 精确组只有一条空值 `Disallow:` → 它**就是**针对我们的放行声明，
        // 匹配到了就只看它，`*` 组不适用。
        let rules = "User-agent: *\nDisallow: /private\n\nUser-agent: LumenPersonIP\nDisallow:\n";
        assert!(
            is_allowed(rules, "/private/feed.xml"),
            "精确组显式放行时，`*` 组不适用"
        );
    }

    /// 精确组里的**空值 `Disallow:`** 是「放行这个 agent 的全部路径」的标准写法
    /// （RFC 9309 与 Google 同款语义）。
    ///
    /// 站点专门点名我们、明确说「你随便抓」，我们就必须真的能抓到：
    /// 匹配到精确组就只看它，`*` 组不适用（RFC 9309 §2.2.2）。
    ///
    /// 这条与 `exact_group_without_rules_falls_back_to_wildcard` 是一对：
    /// **一条规则都没有** = 站点对我们什么都没说 → 退回 `*` 组；
    /// **有一条空值 `Disallow:`** = 站点明说「对你没有限制」→ 只看它。
    #[test]
    fn exact_group_with_empty_disallow_grants_access() {
        // 站点点名白名单我们，同时用 `*` 组禁掉全站。
        let rules = "User-agent: *\nDisallow: /\n\nUser-agent: LumenPersonIP\nDisallow:\n";
        assert!(
            is_allowed(rules, "/feed.xml"),
            "站点点名白名单我们时，必须真的抓得到"
        );
        assert!(
            is_allowed(rules, "/private/feed.xml"),
            "精确组显式放行时，`*` 组的全站禁用不适用"
        );

        // 反过来：精确组**没有**规则时，站点什么都没说 → 退回 `*` 组。
        let rules = "User-agent: *\nDisallow: /\n\nUser-agent: LumenPersonIP\n";
        assert!(
            !is_allowed(rules, "/feed.xml"),
            "精确组没说话时，`*` 组的全站禁用必须生效"
        );
    }

    /// 出现在任何 user-agent 行之前的规则没有归属，按 RFC 应被忽略。
    #[test]
    fn rules_before_user_agent_are_ignored() {
        let rules = "Disallow: /\nUser-agent: *\n";
        assert!(is_allowed(rules, "/feed.xml"), "无归属的规则不应生效");

        // 后面这个组有自己的规则，无归属的规则也不能混进来。
        //
        // **两条规则必须长度不等**：长度相同会走「同长度 Allow 优先」的平局规则，
        // 就算泄漏了也照样放行 —— 那样这条断言就是恒绿假阳性。
        // 这里 `/private`（8 字符）比 `/`（1 字符）长：一旦泄漏，它会赢 → 断言红。
        let rules = "Disallow: /private\nUser-agent: *\nAllow: /\n";
        assert!(
            is_allowed(rules, "/private/x"),
            "无归属的规则不应混进后面的组"
        );
    }

    /// `$` 与 `*` 组合：锚点要求**整个路径**都以 `.xml` 结尾。
    #[test]
    fn dollar_and_star_combined() {
        let rules = "User-agent: *\nDisallow: /*.xml$\n";
        assert!(!is_allowed(rules, "/feed.xml"), "应以 .xml 结尾才算命中");
        assert!(
            is_allowed(rules, "/feed.xml?x=1"),
            "带查询串时路径不再以 .xml 结尾，不算命中"
        );
    }

    /// 规则侧的**非 ASCII** 必须归一化成百分号编码，否则永远匹配不上 URL 侧。
    ///
    /// URL 侧的 path 一定是编码过的（`https://a.com/私密` → `/%E7%A7%81%E5%AF%86`），
    /// 规则侧不跟着编码 → 该禁的路径被判为允许 → 静默违反 robots.txt。
    #[test]
    fn non_ascii_rule_matches_percent_encoded_path() {
        let rules = "User-agent: *\nDisallow: /私密\n";
        assert!(
            !is_allowed(rules, "/%E7%A7%81%E5%AF%86"),
            "非 ASCII 规则应匹配编码后的路径"
        );
        assert!(is_allowed(rules, "/public"), "别的路径不应受影响");

        // 裸空格同理：`Disallow: /a b` 要能挡住 `/a%20b`。
        let rules = "User-agent: *\nDisallow: /a b\n";
        assert!(!is_allowed(rules, "/a%20b"));
    }

    /// URL 侧确实把 `^` 编成 `%5E`——归一化规则的前提。
    ///
    /// 前提钉死了，规则侧才敢把 `^` 加进 path 编码集：
    /// 若 `url` 不编 `^`，规则侧跟着编反而会**制造**新的 fail-open。
    #[test]
    fn url_side_percent_encodes_caret() {
        let (_, _, path) = http::split_url("https://a.com/a^b").expect("拆解");
        assert_eq!(path, "/a%5Eb");
    }

    /// `^` 必须**两侧都编**：规则 `Disallow: /a^b` 要能挡住 URL 侧的 `/a%5Eb`。
    #[test]
    fn caret_rule_matches_percent_encoded_path() {
        assert!(
            !is_allowed("User-agent: *\nDisallow: /a^b\n", "/a%5Eb"),
            "`^` 规则必须匹配编码后的路径"
        );
        // 别的路径不受影响。
        assert!(is_allowed("User-agent: *\nDisallow: /a^b\n", "/ab"));
    }

    /// URL 侧确实是非 ASCII 百分号编码的——上面那条规则的前提。
    #[test]
    fn url_side_percent_encodes_non_ascii() {
        let (_, _, path) = http::split_url("https://a.com/私密").expect("拆解");
        assert_eq!(path, "/%E7%A7%81%E5%AF%86");
    }

    /// `glob_match` 的边界：纯通配、连续通配、锚点与通配组合。
    #[test]
    fn glob_match_edge_cases() {
        // 纯 `*`：匹配一切。
        assert!(glob_match("*", "/anything"));
        assert!(glob_match("*", "/"));

        // 连续两个 `*`：中间的段可以为空。
        assert!(glob_match("/a**b", "/aXXb"));
        assert!(!glob_match("/a**b", "/aXXc"));

        // 锚点 + 前缀通配：整个路径必须以 `.xml` 结尾。
        assert!(glob_match("*.xml$", "/feed.xml"));
        assert!(!glob_match("*.xml$", "/feed.xml?x=1"));

        // 锚点 + 中间通配。
        assert!(glob_match("/a*b$", "/aXb"));
        assert!(!glob_match("/a*b$", "/aXbC"));
    }

    // ---- 状态码矩阵（纯函数，不开网络） ----

    /// `2xx` → 按规则判定。
    #[test]
    fn decide_2xx_uses_rules() {
        let body = "User-agent: *\nDisallow: /private\n";
        assert!(!decide(200, body, "/private/x"), "2xx 要按规则判定");
        assert!(decide(200, body, "/public/x"), "2xx 要按规则判定");
        assert!(!decide(204, body, "/private/x"), "2xx 整段都按规则判定");
    }

    /// `404` / `410` → 没有 robots.txt → 允许。
    #[test]
    fn decide_missing_robots_allows() {
        assert!(decide(404, "", "/private/x"));
        assert!(decide(410, "", "/private/x"));
    }

    /// 其它 `4xx`（资源不存在）→ 允许。
    #[test]
    fn decide_other_4xx_allows() {
        assert!(decide(400, "", "/private/x"));
        assert!(decide(404, "", "/private/x"));
        assert!(decide(451, "", "/private/x"));
    }

    /// `401` / `403` → 服务器明确拒绝 → 不允许。
    #[test]
    fn decide_unauthorized_denies() {
        assert!(!decide(401, "", "/private/x"));
        assert!(!decide(403, "", "/private/x"));
    }

    /// `429` → 被限流 → 不允许。
    #[test]
    fn decide_rate_limited_denies() {
        assert!(!decide(429, "", "/private/x"));
    }

    /// `5xx` → 服务端错误 → 按 RFC 9309 §2.3.1.4 完全禁止。
    #[test]
    fn decide_server_error_denies() {
        assert!(!decide(500, "", "/private/x"));
        assert!(!decide(503, "", "/private/x"));
        assert!(!decide(599, "", "/private/x"));
    }

    /// `3xx` → 没有规则可依 → 允许。
    #[test]
    fn decide_redirect_allows() {
        assert!(decide(301, "", "/private/x"));
        assert!(decide(304, "", "/private/x"));
    }

    // ---- 走网络的判定 ----

    /// `2xx` + 有 `Disallow` 规则 → 被禁的路径确实被挡住。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_blocks_path_disallowed_by_rules() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        let body = b"User-agent: *\nDisallow: /private\n";
        let server = start_fake_server(vec![response(200, body)], 1, Duration::from_millis(100));
        let url = format!("http://{}/private/feed.xml", server.addr);

        let allowed = check(&url).await.expect("判定不应出错");
        let count = server.handle.join().expect("假服务不应 panic");
        // 先把全局状态恢复，再断言：断言失败时也不会污染别的用例。
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert_eq!(count, 1, "应只请求一次 robots.txt");
        assert!(!allowed, "被 Disallow 命中的路径不应允许");
    }

    /// `404` → 没有 robots.txt → 允许。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_allows_when_robots_missing() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        let server = start_fake_server(vec![response(404, b"")], 1, Duration::from_millis(100));
        let url = format!("http://{}/private/feed.xml", server.addr);

        let allowed = check(&url).await.expect("判定不应出错");
        let _ = server.handle.join();
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert!(allowed, "没有 robots.txt 时应允许");
    }

    /// `403` → 服务器明确拒绝 → 不允许。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_denies_when_server_refuses() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        let server = start_fake_server(vec![response(403, b"")], 1, Duration::from_millis(100));
        let url = format!("http://{}/feed.xml", server.addr);

        let allowed = check(&url).await.expect("判定不应出错");
        let _ = server.handle.join();
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert!(!allowed, "服务器明确拒绝时不应允许");
    }

    /// `500` → 服务端错误 → 不允许（新口径）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_denies_when_server_errors() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        let server = start_fake_server(vec![response(500, b"")], 1, Duration::from_millis(100));
        let url = format!("http://{}/feed.xml", server.addr);

        let allowed = check(&url).await.expect("判定不应出错");
        let _ = server.handle.join();
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert!(!allowed, "服务端错误时不应允许");
    }

    /// 网络错误 → 允许（有意偏离 RFC，怕整轮采集颗粒无收）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_allows_on_network_error() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        // 占一个端口再立刻放开：连过去一定是「连接被拒」。
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
        let port = listener.local_addr().expect("读本地地址").port();
        drop(listener);
        let url = format!("http://127.0.0.1:{port}/feed.xml");

        let allowed = check(&url).await.expect("网络错误不算判定失败");
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert!(allowed, "网络错误按允许处理");
    }

    /// 同一 origin 连续调两次 → 假服务只应收到 **1 个请求**。
    ///
    /// 这是缓存的价值所在：50 个同域名的源若各取一次 robots.txt，
    /// 光限速（按 host 分桶、间隔 2 秒）就吃掉 100 秒。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_caches_robots_by_origin() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        let body = b"User-agent: *\nDisallow: /private\n";
        // grace 给足：万一第二次请求真的发出去了，得被这个假服务数出来。
        let server = start_fake_server(vec![response(200, body)], 1, Duration::from_millis(600));
        let url = format!("http://{}/feed.xml", server.addr);

        let first = check(&url).await.expect("第一次判定不应出错");
        let second = check(&url).await.expect("第二次判定不应出错");
        let count = server.handle.join().expect("假服务不应 panic");
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert!(first, "允许的路径应放行");
        assert!(second, "缓存命中后的判定结果应一致");
        assert_eq!(
            count, 1,
            "同一 origin 只应取一次 robots.txt，实际收到 {count} 次"
        );
    }

    /// 超过缓存上限的正文：**照常判定，但不缓存**。
    ///
    /// 缓存是无上限的内存占用，50 个 origin 最坏就是几十 MB。
    /// 这条同时验证两件事：判定没被跳过（被禁路径仍被挡住）、
    /// 以及正文确实没进缓存（第二次仍然发请求）。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn check_does_not_cache_oversized_robots() {
        let _guard = GLOBAL_LOCK.lock().await;
        http::set_min_interval(Duration::from_millis(10));
        clear_cache();
        let body = format!(
            "User-agent: *\nDisallow: /private\n# {}\n",
            "x".repeat(600 * 1024)
        );
        assert!(
            body.len() > ROBOTS_CACHE_MAX_BYTES,
            "测试正文必须超过缓存上限"
        );
        let resp = response(200, body.as_bytes());
        let server =
            start_fake_server(vec![resp.clone(), resp.clone()], 2, Duration::from_millis(300));
        let url = format!("http://{}/private/feed.xml", server.addr);

        let first = check(&url).await.expect("第一次判定不应出错");
        let second = check(&url).await.expect("第二次判定不应出错");
        let count = server.handle.join().expect("假服务不应 panic");
        http::set_min_interval(http::MIN_INTERVAL);
        clear_cache();

        assert!(!first, "超限正文也要照常判定：被禁路径应被挡住");
        assert!(!second, "超限正文也要照常判定：被禁路径应被挡住");
        assert_eq!(count, 2, "超限的正文不应进缓存，第二次仍要发请求");
    }

    /// 过期条目会从缓存里被清掉，不是一直赖着。
    ///
    /// **拿 `GLOBAL_LOCK`**：缓存是**全局**的，别的用例会往里写、
    /// 也会 `clear_cache()`——不拿锁的话，这里「缓存里正好只有我那条」
    /// 的前提随时可能被别人打破（别的用例一写，条数就变了）。
    /// `GLOBAL_LOCK` 是 `tokio::sync::Mutex`，所以这条得是 `#[tokio::test]`。
    ///
    /// **断言改成按 key 查**（`contains_key(origin)`）而不是断言整个缓存的条数：
    /// 就算还有别的 key 在缓存里，我这条**过期条目被清掉了**这件事
    /// 照样成立——按 key 查才是在断言真正想断言的那件事。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cache_drops_expired_entries() {
        let _guard = GLOBAL_LOCK.lock().await;
        clear_cache();
        // 塞一条两小时前的条目（TTL 是一小时）。
        let origin = "http://expired.example";
        cache().write().unwrap_or_else(|e| e.into_inner()).insert(
            origin.to_string(),
            (
                "User-agent: *\n".to_string(),
                Instant::now() - Duration::from_secs(7200),
            ),
        );
        assert!(
            cache()
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(origin),
            "刚塞进去的条目应在缓存里"
        );

        // 读一次（未命中）→ 过期条目应被清掉。
        assert!(cache_get(origin).is_none());
        assert!(
            !cache()
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(origin),
            "过期条目应从缓存里清掉"
        );
        clear_cache();
    }

    // ---- 假 HTTP 服务 ----

    /// accept 一个连接，并把它**改回阻塞模式**。
    ///
    /// **Windows 上必须这么干**：非阻塞监听 socket accept 出来的连接
    /// 会**继承**非阻塞标志（Unix 上不继承）。
    /// 不改回来的话，`read()` 在数据还没到时立刻返回 `WouldBlock`——
    /// 服务端于是读不到请求头、提前把响应甩出去再把连接一关，
    /// 客户端拿到 `ConnectionReset`（10054），
    /// 整套 robots 用例随机变红（而且只在跑全套、机器忙的时候才复现）。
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

    /// 启动假 HTTP 服务。
    ///
    /// 回放 `responses` 里的 raw 报文（按收到的请求顺序取，取完了回 404）。
    ///
    /// `expect` = **期望收到的请求数**；`grace` = 收够之后**再多等多久**，
    /// 用来发现「本来不该发生的额外请求」——缓存那条用例就靠它。
    ///
    /// **为什么按「请求数」收摊，而不是按「时长」收摊**：
    /// 按时长收摊是 flaky 的根源。第二个请求要等第一个响应**整个读完**
    /// 才发得出来；而那个响应有 600 KiB，机器一忙读它就要几百毫秒——
    /// 固定时长一到，监听 socket 就被关掉了，客户端拿到「连接被拒」，
    /// 判定于是变成「放行」，测试时绿时红，**而生产代码没问题**。
    /// 按 `expect` 收摊，服务会**一直开到请求收够为止**，这条竞态就没了。
    fn start_fake_server(
        responses: Vec<Vec<u8>>,
        expect: usize,
        grace: Duration,
    ) -> FakeServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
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
                            // 读超时给足：请求头可能晚一点才到。
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                            // 写超时给足：600 KiB 的正文在机器忙的时候
                            // 写不完就断，客户端会拿到「响应内容不完整」。
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                            // 先把请求头读完再回，否则客户端可能收到 RST。
                            if !read_request_head(&mut stream) {
                                // 没读到请求头（对端连上就断了）→ 不回任何东西。
                                // 回一个响应反而会让客户端拿到一个来路不明的应答。
                                return;
                            }
                            let _ = stream.write_all(&resp);
                            let _ = stream.flush();
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        // 收够期望的请求之后，再等一小段时间没有新连接就收摊：
                        // 这样「本来不该发生的额外请求」会被数出来，
                        // 而不必等到 deadline（15 秒）才结束。
                        //
                        // **判据是 `count >= expect`，不是「时间到了」**——
                        // 见上面的注释：按时长收摊会让慢请求的用例随机变红。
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
            "HTTP/1.1 {status} X\r\nContent-Type: text/plain; charset=utf-8\r\n\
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

    /// 假服务 accept 出来的连接必须是**阻塞**模式。
    ///
    /// **回归测试**：Windows 上非阻塞监听 socket accept 出来的连接
    /// 会继承非阻塞标志。曾经因为没改回来，`read()` 在请求还没到时
    /// 立刻返回 `WouldBlock` → 服务端读不到请求头就提前回响应并断开
    /// → 客户端拿到 `ConnectionReset`（10054）→ robots 用例随机变红，
    /// 而且只在跑全套、机器忙的时候才复现（最难查的那种）。
    ///
    /// **怎么验「阻塞」**：设一个 300ms 的读超时，在没有数据时读一次——
    /// 阻塞 socket 会一直等到超时（耗时 ≈300ms），
    /// 非阻塞 socket 会**立刻**返回 `WouldBlock`（耗时 ≈0）。
    #[test]
    fn accepted_connection_is_switched_back_to_blocking() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定本地端口");
        listener.set_nonblocking(true).expect("设为非阻塞");
        let addr = listener.local_addr().expect("读本地地址");
        // 连上但什么都不发——服务端那边就没有请求头可读。
        let _client = TcpStream::connect(addr).expect("连接");

        let mut stream = accept_blocking(&listener).expect("接受连接");
        let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
        let started = Instant::now();
        let r = stream.read(&mut [0u8; 1]);
        let elapsed = started.elapsed();

        assert!(r.is_err(), "没有数据时读应失败（超时），实际: {r:?}");
        assert!(
            elapsed >= Duration::from_millis(200),
            "读应阻塞到超时，而不是立刻返回——非阻塞 socket 会立刻返回 WouldBlock。实际耗时: {elapsed:?}"
        );
    }
}
