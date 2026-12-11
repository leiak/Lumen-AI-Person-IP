use crate::infra::http;

/// 一组 robots 规则。
struct Group {
    agents: Vec<String>,
    /// `(是否允许, 路径模式)`
    rules: Vec<(bool, String)>,
}

/// 拆解 robots.txt 文本为分组。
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
                    groups.push(Group {
                        agents: std::mem::take(&mut agents),
                        rules: std::mem::take(&mut rules),
                    });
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

/// 路径模式匹配（支持 `*` 与结尾的 `$`）。
fn glob_match(pattern: &str, path: &str) -> bool {
    let anchored = pattern.ends_with('$');
    let core = if anchored {
        &pattern[..pattern.len() - 1]
    } else {
        pattern
    };
    let segs: Vec<&str> = core.split('*').collect();
    if segs.len() == 1 {
        return if anchored {
            path == core
        } else {
            path.starts_with(core)
        };
    }
    if !path.starts_with(segs[0]) {
        return false;
    }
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
        if g.agents.iter().any(|a| a.as_str().eq_ignore_ascii_case(http::UA_TOKEN)) {
            has_exact = true;
            matched.extend(g.rules.iter());
        }
    }
    // 有精确组就**完全忽略** `*` 组（RFC 9309 §2.2.2）。
    if !has_exact {
        for g in &groups {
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

/// 取某个地址的 robots.txt 并判定路径是否被允许。
///
/// - `2xx` → 按规则判定；
/// - `404` / `410` → 没有 robots.txt → 允许；
/// - `401` / `403` → 服务器明确拒绝 → **不允许**；
/// - 其它状态码或网络错误 → 允许，但记一条 `warn` 日志
///   （宁可少抓一条，也不要因为对方站点挂了就整个采集失败）。
pub async fn check(url: &str) -> Result<bool, String> {
    let (origin, _host, path) = http::split_url(url)?;
    let robots_url = format!("{origin}/robots.txt");
    match http::get(&robots_url).await {
        Ok(resp) if resp.status == 404 || resp.status == 410 => Ok(true),
        Ok(resp) if resp.status == 401 || resp.status == 403 => Ok(false),
        Ok(resp) if resp.status < 400 => Ok(is_allowed(&resp.text(), &path)),
        Ok(resp) => {
            tracing::warn!("robots.txt 返回状态码 {}，按允许处理: {robots_url}", resp.status);
            Ok(true)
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
    }

    /// 连续多个 User-agent 行属于同一组。
    #[test]
    fn consecutive_user_agent_lines_share_a_group() {
        let rules = "User-agent: LumenPersonIP\nUser-agent: OtherBot\nDisallow: /x\n";
        assert!(!is_allowed(rules, "/x/y"));
    }
}
