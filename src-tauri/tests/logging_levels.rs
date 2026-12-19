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
//! - **成组导入后裸调**：`use tracing::{debug, warn};` 之后正文里裸写
//!   `debug!(...)`——花括号里的 `debug` **不紧跟** `tracing::`，
//!   按前缀匹配**抓不到**，整条放行；
//! - **带别名的导入**：`use tracing::{debug as d};`——被导入的名字仍是低级别的；
//! - **显式写出级别**：`tracing::event!` 里手工写低级别的 `Level::` 常量
//!   ——绕开了宏名，扫宏名**扫不到它**，而它在 `Level::INFO` 下同样**一行都出不来**。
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
/// **为什么用拼接构造**：本文件自己也不能出现那个字面量——
/// 哪天有人把扫描范围扩到 `tests/`，这个文件就会把自己当成违规者。
/// （本文件在 `tests/` 下，扫的目录是 `src/`，本来扫不到自己；但拼接更稳。）
///
/// **为什么把「显式写出级别」也列进来**：它绕开了宏名——
/// 只扫宏名的写法漏掉它，而它在钉死 `Level::INFO` 的 subscriber 下
/// 同样**一行都出不来**，于是那句「英文原文只进日志」又成了一句假话。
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
    ]
}

/// **低级别的名字**：导入行里出现它们就算违规。
///
/// **为什么单列一份**：导入的检查是**逐行扫**的（见 [`scan_low_level_imports`]），
/// 它按**标识符**切分，不按子串——`use tracing::debugger;` 不是低级别宏。
fn low_level_names() -> [&'static str; 2] {
    ["debug", "trace"]
}

/// **导入前缀**：`use tracing::` 开头的行才归这条管。
///
/// **只认 `tracing::`**：`tracing_subscriber::...` 是**另一个 crate**，
/// 不归这条管（它反而是 `lib.rs` 里装 subscriber 的那条路）。
fn import_prefix() -> String {
    format!("use {}::", "tracing")
}

/// **这段导入文本里有没有这个名字**（按**标识符**切，不按子串）。
///
/// `use tracing::{debug as d};` 里 `debug` 是个被导入的名字 → 命中；
/// `use tracing::info;` 里没有 → 不命中。
fn imported_contains_name(imported: &str, name: &str) -> bool {
    imported
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|token| token == name)
}

/// **逐行扫**：`use tracing::` 开头的行里，导入的名字有没有低级别的。
///
/// **为什么不按前缀匹配**：成组导入里，`debug` 前面是 `{` 而不是 `tracing::`——
/// 按前缀匹配抓不到，于是「导入低级别宏 + 裸写 `debug!(...)`」整条放行。
/// 而 `debug!` 的事件在 `Level::INFO` 下**一行都出不来**。
///
/// **带别名的也算**：`use tracing::{debug as d};`——`debug` 仍是被导入的名字。
///
/// **返回的行号是 1 起**（与 [`line_of`] 一个口径）。
fn scan_low_level_imports(raw: &str) -> Vec<(usize, &'static str)> {
    let prefix = import_prefix();
    let mut out = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        let Some(imported) = trimmed.strip_prefix(prefix.as_str()) else {
            continue;
        };
        for name in low_level_names() {
            if imported_contains_name(imported, name) {
                out.push((idx + 1, name));
                break;
            }
        }
    }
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

    let literals = forbidden_literals();
    let mut violations: Vec<String> = Vec::new();
    for path in &files {
        let raw = std::fs::read_to_string(path).expect("读 Rust 源文件");
        let rel_path = path
            .strip_prefix(root)
            .unwrap_or(path.as_path())
            .to_string_lossy()
            .into_owned();

        // **写法一：直接调用低级别的宏**（`tracing::` + `debug!` / `trace!`），
        // 以及**写法四：显式写出低级别的级别常量**。
        for (label, literal) in &literals {
            let mut from = 0usize;
            while let Some(rel) = raw[from..].find(literal.as_str()) {
                let at = from + rel;
                violations.push(format!(
                    "{rel_path}:{} ({label})",
                    line_of(&raw, at)
                ));
                from = at + literal.len();
            }
        }

        // **写法二与写法三：成组导入 / 带别名导入低级别的宏**。
        // 按前缀匹配抓不到它们（花括号里的名字不紧跟 `tracing::`），
        // 所以这一条是**逐行扫**出来的。
        for (line, name) in scan_low_level_imports(&raw) {
            violations.push(format!("{rel_path}:{line} (导入了低级别宏 {name})"));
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
