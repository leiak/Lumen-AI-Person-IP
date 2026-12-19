//! 日志级别护栏：`src/` 下不许再出现**低级别**（`debug` / `trace`）的事件。
//!
//! **为什么要有这条**：`lib.rs` 里那个 tracing subscriber 钉在
//! `Level::INFO`——低级别的事件**一行都出不来**。
//! 于是「英文原文只进日志」「细节留在 `tracing` 里」这类说法
//! **全是假话**：那些英文错误原文在 release 版里**无处可查**。
//!
//! **这个仓库反复栽在这上面**：先是导出 `.md` 那条路径上的
//! 剪贴板错误、写入文件错误、subscriber 初始化提示，
//! 接着是钥匙串、数据库、HTTP、模型客户端、订阅源解析……
//! 每一处的注释都写着「只进日志」，每一处都用了低级别。
//!
//! **为什么扫目录而不是写死文件清单**：新增的文件自动被扫到。
//! **为什么先排序**：目录遍历顺序**不保证稳定** → 报错信息才可复现。
//!
//! **扫的是哪几种写法**（写法不止一种，**漏一种就等于没护栏**）：
//! - **直接调用**：`tracing::` + `debug!` / `trace!`；
//! - **显式写出级别**：`tracing::event!` 里手工写低级别的 `Level::` 常量
//!   ——绕开了宏名，扫宏名**扫不到它**，而它在 `Level::INFO` 下同样**一行都出不来**；
//! - **级别过滤器**：低级别的 `LevelFilter::` 常量（放到低级别为止 → 同样出不来）；
//! - **导入低级别宏**：直接导入、成组导入、带别名导入、glob 导入、跨行导入、
//!   `pub use` / `pub(crate) use`、前导 `::`。
//!
//! **注释与字符串不算违规**：`src/` 里有十来处注释写着
//! 「低级别的事件一行都出不来」——那是**说明**，不是代码。
//! 扫之前先把注释与字符串**遮蔽掉**（内容换成**空格**，行数与字节偏移不变），
//! 否则一条解释性注释就会让护栏报红，维护者只好把规则改松。
//!
//! **级别怎么选**（这条护栏只管「出不来」，不管「该不该报」）：
//! - **错误路径**（数据库失败、写盘失败、请求失败、钥匙串读不到）→ `warn!`：
//!   值得报警，用户在界面上看到的是中文，英文原因在日志里；
//! - **例行事件**（跳过一个解析不了的 SSE 分片、robots.txt 重定向按允许处理）
//!   → `info!`：记事实，不报警。
//! - **低级别**（`debug!` / `trace!`）→ **不许用**：在 `Level::INFO` 下是死代码。

use std::path::{Path, PathBuf};

/// **要禁掉的字面量**，连同它在报错里用的名字。
///
/// **为什么用拼接构造**：本文件自己不能出现那些**字面量**——
/// marker 是拼出来的；后面自测用例里出现的那些**原始写法**是**被测输入**
/// （不是 marker）。**扫描范围必须停在 `src/`**：这个文件在 `tests/` 下，
/// 扫到它就会把自测输入当成违规。
fn forbidden_literals() -> Vec<(String, String)> {
    vec![
        (
            "直接调用低级别事件".to_string(),
            format!("tracing::{}", "debug!"),
        ),
        (
            "直接调用更低级别事件".to_string(),
            format!("tracing::{}", "trace!"),
        ),
        (
            "显式写出低级别".to_string(),
            format!("Level::{}", "DEBUG"),
        ),
        (
            "显式写出更低级别".to_string(),
            format!("Level::{}", "TRACE"),
        ),
        (
            "级别过滤器写成低级别".to_string(),
            format!("{}::{}", "LevelFilter", "DEBUG"),
        ),
        (
            "级别过滤器写成更低级别".to_string(),
            format!("{}::{}", "LevelFilter", "TRACE"),
        ),
    ]
}

/// **字节是不是标识符的一部分**（字母、数字、下划线）。
fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// **把一段内容换成空格**（**换行字节保留**）。
///
/// **为什么要保留换行**：行数变了 → 报错指的行号就全错了。
fn blank_out(slice: &mut [u8]) {
    for b in slice.iter_mut() {
        if *b != b'\n' {
            *b = b' ';
        }
    }
}

/// **块注释到哪儿结束**（`/* … */`，**支持嵌套**）。
fn block_comment_end(bytes: &[u8], start: usize) -> usize {
    let mut depth = 0usize;
    let mut j = start;
    while j < bytes.len() {
        if bytes[j] == b'/' && bytes.get(j + 1) == Some(&b'*') {
            depth += 1;
            j += 2;
            continue;
        }
        if bytes[j] == b'*' && bytes.get(j + 1) == Some(&b'/') {
            depth = depth.saturating_sub(1);
            j += 2;
            if depth == 0 {
                return j;
            }
            continue;
        }
        j += 1;
    }
    bytes.len()
}

/// **在 `i` 处是不是原始字符串**（`r"…"` / `r#"…"#`）——返回 `#` 的个数。
///
/// **不带「前一个字节不是标识符」的检查**：调用方自己判断
/// （`br"…"` 的前一个字节是 `b`，那不是词首）。
fn raw_string_hashes(bytes: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    let mut hashes = 0usize;
    while bytes.get(j) == Some(&b'#') {
        hashes += 1;
        j += 1;
    }
    if bytes.get(j) == Some(&b'"') {
        Some(hashes)
    } else {
        None
    }
}

/// **原始字符串到哪儿结束**（含结尾的引号与 `#`）。
fn raw_string_end(bytes: &[u8], start: usize) -> usize {
    let Some(hashes) = raw_string_hashes(bytes, start) else {
        return start + 1;
    };
    let mut j = start + 1 + hashes + 1; // 跳过 r / # / 开头的引号
    while j < bytes.len() {
        if bytes[j] == b'"' {
            let mut k = j + 1;
            let mut cnt = 0usize;
            while cnt < hashes && bytes.get(k) == Some(&b'#') {
                cnt += 1;
                k += 1;
            }
            if cnt == hashes {
                return k;
            }
        }
        j += 1;
    }
    bytes.len()
}

/// **普通字符串（含字节串）到哪儿结束**——**转义**要跳过去。
fn normal_string_end(bytes: &[u8], start: usize) -> usize {
    let mut j = start + 1;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => j += 2,
            b'"' => return j + 1,
            _ => j += 1,
        }
    }
    bytes.len()
}

/// **字符字面量到哪儿结束**；不是字符字面量（**生命周期**、标签）就返回 `None`。
///
/// **为什么要分清生命周期与字符字面量**：`<'a>` 里的 `'a` 不是字符字面量。
/// 认错了会把后面一大段代码当成字符字面量遮蔽掉 → **规则静默失效**。
fn char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut j = start + 1;
    if j >= bytes.len() {
        return None;
    }
    if bytes[j] == b'\\' {
        // **转义**：`'\n'` / `'\''` / `'\u{1F600}'`
        j += 1;
        if bytes.get(j) == Some(&b'u') {
            // `\u{…}`
            if bytes.get(j + 1) != Some(&b'{') {
                return None;
            }
            let mut k = j + 2;
            while k < bytes.len() && bytes[k] != b'}' {
                k += 1;
            }
            if bytes.get(k) == Some(&b'}') && bytes.get(k + 1) == Some(&b'\'') {
                return Some(k + 2);
            }
            return None;
        }
        if bytes.get(j + 1) == Some(&b'\'') {
            return Some(j + 2);
        }
        return None;
    }
    // **普通字符**：找到下一个引号，内容必须**恰好是一个字符**。
    let mut k = j;
    while k < bytes.len() && bytes[k] != b'\'' {
        k += 1;
    }
    if k >= bytes.len() {
        return None;
    }
    let one_char = std::str::from_utf8(&bytes[j..k])
        .ok()
        .is_some_and(|s| s.chars().count() == 1);
    if one_char {
        Some(k + 1)
    } else {
        None
    }
}

/// **遮蔽**源码里的注释与字符串字面量：内容换成**空格**，
/// **行数与字节偏移都不变**。
///
/// **为什么必须遮蔽**：`src/` 里有十来处注释解释「低级别的事件一行都出不来」——
/// 那是**说明性文字**，不是代码。护栏在一条注释上报红，维护者就只剩两条路：
/// 删掉解释，或把规则改松——而这条护栏存在的目的**正是**保护那些解释。
///
/// **为什么要保留行数与字节偏移**：报错要指**行号**。
/// 只把字节换成空格（换行字节保留）→ 行数不变、偏移不变，
/// `line_of` 仍然算得出正确的行。
///
/// **遮蔽哪些**：行注释、块注释（含嵌套）、普通字符串、字节字符串、
/// 原始字符串（`r"…"` / `r#"…"#`）、字符字面量。
/// **代码一个字都不动**——那正是要扫的东西。
fn mask_comments_and_strings(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            // **行注释**：到行尾为止。
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            blank_out(&mut out[start..i]);
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let start = i;
            i = block_comment_end(bytes, i);
            blank_out(&mut out[start..i]);
        } else if b == b'r'
            && (i == 0 || !is_ident_byte(bytes[i - 1]))
            && raw_string_hashes(bytes, i).is_some()
        {
            let start = i;
            i = raw_string_end(bytes, i);
            blank_out(&mut out[start..i]);
        } else if b == b'b'
            && bytes.get(i + 1) == Some(&b'r')
            && raw_string_hashes(bytes, i + 1).is_some()
        {
            let start = i;
            i = raw_string_end(bytes, i + 1);
            blank_out(&mut out[start..i]);
        } else if b == b'b' && bytes.get(i + 1) == Some(&b'"') {
            let start = i;
            i = normal_string_end(bytes, i + 1);
            blank_out(&mut out[start..i]);
        } else if b == b'"' {
            let start = i;
            i = normal_string_end(bytes, i);
            blank_out(&mut out[start..i]);
        } else if b == b'\'' {
            match char_literal_end(bytes, i) {
                Some(end) => {
                    blank_out(&mut out[i..end]);
                    i = end;
                }
                // **生命周期 / 标签**：不是字符串，原样留着。
                None => i += 1,
            }
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).expect("遮蔽只把字节换成空格，UTF-8 结构不变")
}

/// **一条 `use` 语句到哪儿结束**（返回分号的下标）。
///
/// **为什么要按花括号深度找**：use 语句的花括号可能**跨行**、可能**嵌套**
/// （`use tracing::{a::{b, c}, d};`）。
///
/// **为什么在没有花括号时遇换行就放弃**：那多半不是一条 use 语句；
/// 不放弃就会一路扫到文件末尾，把后面的代码当成这条语句的一部分。
fn use_statement_end(bytes: &[u8], from: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut j = from;
    while j < bytes.len() {
        match bytes[j] {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            b';' if depth == 0 => return Some(j),
            b'\n' if depth == 0 => return None,
            _ => {}
        }
        j += 1;
    }
    None
}

/// **在 `s` 里找第一个**顶层**的 `::`**（花括号里的不算）。
fn find_top_level_double_colon(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            b':' if depth == 0 && bytes.get(i + 1) == Some(&b':') => return Some(i),
            _ => {}
        }
    }
    None
}

/// **把一条列表拆成顶层条目**（`{a::{b, c}, d}` → `["a::{b, c}", "d"]`）。
fn split_top_level_items(s: &str) -> Vec<String> {
    let s = s.trim();
    let inner = s
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or(s);
    let mut items = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for ch in inner.chars() {
        match ch {
            '{' => {
                depth += 1;
                cur.push(ch);
            }
            '}' => {
                depth = depth.saturating_sub(1);
                cur.push(ch);
            }
            ',' if depth == 0 => {
                items.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        items.push(cur.trim().to_string());
    }
    items
}

/// **去掉别名**（`debug as d` → `debug`）。
fn strip_alias(item: &str) -> &str {
    let bytes = item.as_bytes();
    let mut depth = 0i32;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            b' ' if depth == 0 && item[i..].starts_with(" as ") => return item[..i].trim(),
            _ => {}
        }
    }
    item.trim()
}

/// **一个条目（已去掉别名）判不判违规**。
fn low_level_item(item: &str) -> Option<String> {
    let item = strip_alias(item);
    let item = item.trim();
    if item.is_empty() {
        return None;
    }
    // **更深的路径**（`tracing::field::debug`）：那是**字段格式化宏**
    // （`info!(x = debug(&v))` 用的那个），**不是**低级别事件 → 不算违规。
    // 更深的 glob（`tracing::field::*`）同理：它带进来的是字段助手，不是事件宏。
    if item.contains("::") {
        return None;
    }
    // **glob**：`use tracing::*;` 把低级别的事件宏也带进来了。
    if item.contains('*') {
        return Some("用 glob 导入了低级别宏".to_string());
    }
    match item {
        "debug" => Some("导入了低级别宏 debug".to_string()),
        "trace" => Some("导入了低级别宏 trace".to_string()),
        _ => None,
    }
}

/// **这条 use 语句有没有把低级别宏引进来了**。
fn low_level_in_use(stmt: &str) -> Option<String> {
    let s = stmt.trim();
    // **前导 `::`**（`use ::tracing::debug;`）
    let s = s.strip_prefix("::").unwrap_or(s).trim();
    if s.is_empty() {
        return None;
    }
    // **顶层列表**（`use {tracing::debug, x};`）：逐项再判一次。
    if s.starts_with('{') {
        for item in split_top_level_items(s) {
            if let Some(reason) = low_level_in_use(&item) {
                return Some(reason);
            }
        }
        return None;
    }
    let (base, rest) = match find_top_level_double_colon(s) {
        Some(i) => (s[..i].trim(), s[i + 2..].trim()),
        None => (s, ""),
    };
    // **只认 `tracing`**：`tracing_subscriber::…` 是**另一个 crate**。
    if base != "tracing" {
        return None;
    }
    // `use tracing;` 引进的是 crate 本身，不是低级别宏。
    if rest.is_empty() {
        return None;
    }
    if rest.starts_with('{') {
        for item in split_top_level_items(rest) {
            if let Some(reason) = low_level_item(&item) {
                return Some(reason);
            }
        }
        return None;
    }
    low_level_item(rest)
}

/// **找出所有 `use` 语句**，逐条判断有没有把低级别宏引进来了。
///
/// **为什么是语句级而不是行级**：行级匹配漏四种写法——
/// **跨行**（rustfmt 在列表超长时就会折行）、`pub use`、`pub(crate) use`、
/// `use ::tracing::…`，以及 **glob**（`use tracing::*;` 之后正文里裸写
/// `debug!(…)`——那是**唯一一条两条规则同时漏**的写法）。
///
/// **可见性前缀**（`pub` / `pub(crate)` / `pub(super)`）在 `use` **之前**，
/// 所以从 `use` 词开始拼就自动把它们排除了。
fn scan_use_statements(src: &str) -> Vec<(usize, String)> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let is_use = bytes[i] == b'u'
            && bytes[i..].starts_with(b"use")
            && (i == 0 || !is_ident_byte(bytes[i - 1]))
            && !bytes.get(i + 3).is_some_and(|c| is_ident_byte(*c));
        if !is_use {
            i += 1;
            continue;
        }
        let stmt_start = i + 3;
        let Some(end) = use_statement_end(bytes, stmt_start) else {
            i = stmt_start;
            continue;
        };
        if let Some(reason) = low_level_in_use(&src[stmt_start..end]) {
            out.push((i, reason));
        }
        i = end;
    }
    out
}

/// **在一段源码里找出所有低级别违规**（字节偏移 + 原因）。
///
/// **注释与字符串先遮蔽**：说明性文字不算违规。
fn find_violations(src: &str) -> Vec<(usize, String)> {
    let masked = mask_comments_and_strings(src);
    let mut out = Vec::new();
    for (label, literal) in forbidden_literals() {
        let mut from = 0usize;
        while let Some(rel) = masked[from..].find(literal.as_str()) {
            let at = from + rel;
            out.push((at, label.clone()));
            from = at + literal.len();
        }
    }
    for (at, reason) in scan_use_statements(&masked) {
        out.push((at, reason));
    }
    out.sort();
    out
}

/// **递归收集** `dir` 下的所有 `.rs` 文件。
fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir).expect("读源码目录");
    for entry in entries {
        let path = entry.expect("读目录项").path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// **算出**某个字符下标在文本里是第几行（1 起）。
fn line_of(src: &str, at: usize) -> usize {
    src[..at].matches('\n').count() + 1
}

#[test]
fn src_下不许有低级别事件() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let src_dir = root.join("src");

    // **扫整个目录，不写死文件名**：新增的源码文件自动被扫到。
    let mut files: Vec<PathBuf> = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    // 目录遍历顺序**不保证稳定** → 先**排序**，报错信息才可复现。
    files.sort();

    // **先确认「要扫的文件真的被扫到了」**：
    // 一个文件都没扫到的话，下面的断言会**空过**——
    // 那这道护栏就是假的（路径写错了也一样绿）。
    assert!(
        files.len() >= 10,
        "src/ 下应该扫到十几个 Rust 源文件，实际只扫到 {} 个，扫描路径八成是错的",
        files.len()
    );
    assert!(
        files.iter().any(|p| p.file_name().is_some_and(|n| n == "lib.rs")),
        "src/lib.rs 必须被扫到（subscriber 的级别就钉在它身上），实际扫到的文件: {files:?}"
    );

    let mut violations: Vec<String> = Vec::new();
    for path in &files {
        let raw = std::fs::read_to_string(path).expect("读 Rust 源文件");
        let rel_path = path
            .strip_prefix(root)
            .unwrap_or(path.as_path())
            .to_string_lossy()
            .into_owned();
        for (at, reason) in find_violations(&raw) {
            violations.push(format!(
                "{rel_path}:{} ({reason})",
                line_of(&raw, at)
            ));
        }
    }
    // **先排序**：扫描顺序不保证稳定 → 报错信息必须可复现。
    violations.sort();
    violations.dedup();

    assert!(
        violations.is_empty(),
        "src/ 下不许再出现低级别（debug / trace）事件：\
         lib.rs 的 subscriber 钉在 `Level::INFO`，低级别的事件**一行都出不来**——\
         注释里那句「英文原文只进日志」就成了一句假话（错误原因在 release 版里无处可查）。\
         改用 `warn!`（错误路径）或 `info!`（例行事件）。\
         违规位置: {violations:?}"
    );
}

/// **规则自测：这些写法必须被护栏命中。**
///
/// **为什么要有**：哪天有人把 marker 拼错（少个叹号），规则会**静默匹配不到
/// 任何东西** → 护栏全绿而实际已失效。上面那条自证断言只证明「扫到文件了」，
/// 证明不了「规则还在工作」。
///
/// **这些用例不读仓库文件**：只把**假字符串**喂给检测函数。
#[test]
fn 规则自测_这些写法必须命中() {
    let cases: &[(&str, &str)] = &[
        ("use tracing::debug;", "直接导入"),
        ("use tracing::{debug, warn};", "成组导入"),
        ("use tracing::{debug as d};", "带别名的成组导入"),
        ("use tracing::*;", "glob 导入"),
        (
            "use tracing::{\n    debug,\n    warn,\n};",
            "跨行导入（rustfmt 折行）",
        ),
        ("pub use tracing::debug;", "pub 导入"),
        ("pub(crate) use tracing::debug;", "pub(crate) 导入"),
        ("use ::tracing::debug;", "前导 :: 的导入"),
        ("use tracing::{self, debug};", "带 self 的成组导入"),
        (
            "tracing::event!(tracing::Level::DEBUG, \"x\")",
            "显式写出级别",
        ),
        (
            "tracing::level_filters::LevelFilter::DEBUG",
            "级别过滤器",
        ),
    ];
    for (src, why) in cases {
        assert!(
            !find_violations(src).is_empty(),
            "这条写法必须被护栏命中：{why} —— 源码：{src}"
        );
    }
}

/// **规则自测：这些写法**不该**被护栏命中。**
///
/// **为什么要钉住「不命中」**：护栏一旦开始误伤，维护者的第一反应是
/// **把规则改松**——那时比没有护栏更糟（它还在，只是已经不拦人了）。
#[test]
fn 规则自测_这些写法不该命中() {
    let cases: &[(&str, &str)] = &[
        ("use tracing::info;", "info 不是低级别"),
        ("use tracing::debugger;", "debugger 不是 debug"),
        ("use tracing_subscriber::fmt;", "另一个 crate"),
        (
            "use tracing::field::debug;",
            "字段格式化宏，不是低级别事件",
        ),
        (
            "// use tracing::debug;\nfn f() {}",
            "注释里的导入不是导入",
        ),
        (
            "let s = \"tracing::debug!\";",
            "字符串里的写法不是代码",
        ),
        (
            "// tracing::debug! 的事件一行都出不来\nfn f() {}",
            "注释里的写法是说明，不是代码",
        ),
        (
            "// 在 Level::DEBUG 下它一行都出不来\nfn f() {}",
            "注释里的级别常量是说明，不是代码",
        ),
    ];
    for (src, why) in cases {
        assert!(
            find_violations(src).is_empty(),
            "这条写法不该被护栏命中：{why} —— 源码：{src}"
        );
    }
}
