//! 裸 SQL 护栏：**测试里不许直接写 SQL**。
//!
//! **为什么有这条**：「SQL 只出现在 `domain/**`」是本仓库的硬约定，
//! 而**测试里写 SQL 是那条规定最容易被绕过的地方**——
//! 测试文件不算「业务代码」，于是裸 SQL 一点一点堆到了几十处。
//!
//! **它扫哪几处**：
//! - `src-tauri/tests/**`（整个文件）；
//! - `src-tauri/src/domain/**`（**从 `mod tests {` 那一行往后**——那之后才是测试模块）；
//! - `src-tauri/src/commands/**`（整个文件——命令层一处 SQL 都不许有）。
//!
//! **它不扫哪几处（说真话）**：
//! - `src-tauri/src/infra/db.rs`——它是**迁移层**，测 CHECK 约束**必须**写 SQL；
//! - `src-tauri/src/domain/test_support.rs`——它就是**约定的家**，
//!   而且它**没有 `mod tests {`**（下面那条按「测试模块」扫的规则扫不到它）。
//!
//! **怎么判「这是 SQL」**：只看**引号后面**那个词。
//! SQL 一定出现在字符串字面量里（`conn.execute("SELECT ...")`），
//! 而中文注释里提到「SELECT」不该被算成违规。
//!
//! **它扫不到自己**：本文件里写着 SQL 的开头词（那是判据本身），
//! 扫自己会把自己判成违规。所以本文件被显式跳过。
//!
//! **已知边界**：它只认**十二种**语句开头。`WITH ... SELECT`、
//! `CREATE INDEX`、`REPLACE INTO` 这些写法不会被认出来——
//! 本仓库现在没有这种写法，将来有了这条护栏会漏掉它
//! （**不会误报**，只会漏报）。
//!
//! **头词后面必须跟着一个「SQL 里的字符」**（ASCII 字母/数字/下划线、
//! 引号、反引号，或者语句结束的分号）——
//! 否则中文断言消息（`"UPDATE 要把开关写进去"`）会被**误判成 SQL**。

use std::fs;
use std::path::{Path, PathBuf};

/// SQL 语句的开头词。**末尾的空格是词的一部分**——
/// `UPDATE ` 认的是「UPDATE 后面跟着东西」，不认光秃秃的 `UPDATE`。
///
/// **`BEGIN` / `COMMIT` / `ROLLBACK` 后面不带空格**：
/// 它们后面可能**直接跟分号**（`"COMMIT;"`）。
const SQL_HEADS: [&str; 12] = [
    "INSERT INTO",
    "INSERT OR",
    "UPDATE ",
    "SELECT ",
    "DELETE FROM",
    "CREATE TABLE",
    "ALTER TABLE",
    "DROP TABLE",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "PRAGMA ",
];

/// **本护栏自己**：扫自己会把自己判成违规（判据就写在本文件里）。
const SELF: &str = "no_raw_sql.rs";

/// 仓库根目录。`CARGO_MANIFEST_DIR` 是 `src-tauri` 目录，它的上一级才是根。
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri 目录得有上一级")
        .to_path_buf()
}

/// 引号后面是不是一条 SQL 语句。
///
/// **头词后面必须跟着一个「SQL 里的字符」**：ASCII 字母/数字/下划线、
/// 引号、反引号，或者语句结束的分号。
///
/// **为什么要有这一条**：中文断言消息也可能以 `UPDATE ` 开头
/// （`"UPDATE 要把开关写进去"`）——只看头词会把它**误判成 SQL**，
/// 而一条误报的护栏比没有护栏更糟：它让人以为约定被守着。
fn looks_like_sql(after_quote: &str) -> bool {
    for head in SQL_HEADS {
        let Some(rest) = after_quote.strip_prefix(head) else {
            continue;
        };
        let rest = rest.trim_start();
        match rest.chars().next() {
            Some(c)
                if c.is_ascii_alphanumeric()
                    || c == '_'
                    || c == '"'
                    || c == '`'
                    || c == ';' =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// 一行里有没有「字符串字面量里的 SQL」。
///
/// **只看引号后面**：引号后面紧跟着 SQL 开头词才算。
/// 中文注释里提到「SELECT」不算——它前面没有引号。
fn line_has_sql(line: &str) -> bool {
    let mut rest = line;
    while let Some(pos) = rest.find('"') {
        let after = &rest[pos + 1..];
        if looks_like_sql(after) {
            return true;
        }
        rest = after;
    }
    false
}

/// 收集一个目录下的所有 `.rs` 文件（**递归**）。
fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(rust_files(&p));
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
    out
}

/// 扫一个文件，返回**有 SQL 的行号**（从 1 起）。
///
/// `from_line`：只扫这一行往后（domain 的测试模块边界用它）。
fn scan_file(path: &Path, from_line: usize) -> Vec<usize> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut hits = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if i + 1 < from_line {
            continue;
        }
        if line_has_sql(line) {
            hits.push(i + 1);
        }
    }
    hits
}

/// 是不是本护栏自己。
fn is_self(path: &Path) -> bool {
    path.file_name()
        .map(|n| n.to_string_lossy() == SELF)
        .unwrap_or(false)
}

/// **集成测试里一处 SQL 都不许有。**
///
/// **为什么这条最要紧**：集成测试是**外部 crate**，
/// 它们能用的只有公开 API——而「造数」这件事现在有公开 API 了
/// （`domain::test_support`）。用不上就说明那层没造好。
#[test]
fn integration_tests_have_no_raw_sql() {
    let root = repo_root();
    let dir = root.join("src-tauri").join("tests");
    let mut bad: Vec<String> = Vec::new();
    for f in rust_files(&dir) {
        if is_self(&f) {
            continue;
        }
        for line in scan_file(&f, 1) {
            bad.push(format!("{}:{}", f.display(), line));
        }
    }
    assert!(
        bad.is_empty(),
        "集成测试里不许直接写 SQL，改用 domain::test_support:\n{}",
        bad.join("\n")
    );
}

/// **domain 的测试模块里一处 SQL 都不许有。**
///
/// **边界怎么找**：`mod tests {` 那一行（**顶格**）。
/// 不是 `#[cfg(test)]`——`domain/task_run.rs` 里有一个**受 `#[cfg(test)]`
/// 门控的 domain 函数**（`start_with_id`），它的 SQL 归它自己，
/// 不是测试模块里的造数。
#[test]
fn domain_test_modules_have_no_raw_sql() {
    let root = repo_root();
    let dir = root.join("src-tauri").join("src").join("domain");
    let mut bad: Vec<String> = Vec::new();
    for f in rust_files(&dir) {
        let Ok(text) = fs::read_to_string(&f) else {
            continue;
        };
        // **测试模块的边界**：`mod tests {` 那一行（从 1 起）。
        let Some(pos) = text
            .lines()
            .position(|l| l.starts_with("mod tests {"))
        else {
            continue;
        };
        for line in scan_file(&f, pos + 1) {
            bad.push(format!("{}:{}", f.display(), line));
        }
    }
    assert!(
        bad.is_empty(),
        "domain 的测试模块里不许直接写 SQL，改用 domain::test_support:\n{}",
        bad.join("\n")
    );
}

/// **命令层一处 SQL 都不许有。**
///
/// **为什么也扫命令层**：命令层只做「参数校验与事务编排」，
/// SQL 一旦漏到这一层，查询语句就有了第二个落点——
/// 而分层的价值恰恰是「查询语句有了唯一的落点」。
#[test]
fn command_layer_has_no_raw_sql() {
    let root = repo_root();
    let dir = root.join("src-tauri").join("src").join("commands");
    let mut bad: Vec<String> = Vec::new();
    for f in rust_files(&dir) {
        for line in scan_file(&f, 1) {
            bad.push(format!("{}:{}", f.display(), line));
        }
    }
    assert!(
        bad.is_empty(),
        "命令层不许直接写 SQL，SQL 归 domain:\n{}",
        bad.join("\n")
    );
}
