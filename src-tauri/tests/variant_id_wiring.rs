//! 静态守卫：平台改写命令里那个 `VariantIds` 字面量**不能把两个 id 写反**。
//!
//! **为什么要有这道守卫**：`task_id` 与 `article_id` **都是 `i64`**，
//! 写反了**编译器不管**、**运行期的单测也不管**——
//! 单测能验的是「出口函数收到什么就发什么」，
//! 验不到「命令把哪个变量塞进了哪个字段」。
//!
//! **写反的后果**：平台版本的分片事件带着**别的文章的 id** 发出去，
//! 前端按 `article_id` 分流，这一版就**被拼到别的文章的卡片上**——
//! 而界面**不报任何错**（那一版看起来还挺正常）。这种 bug 只在真机上前端才看得出来。
//!
//! **为什么只能是静态扫描**：这条命令**没法在单测里跑通**——
//! 它要真文章、要真模型、要真 Tauri 应用；`tests/ipc_contract.rs` 里那次调用
//! **在「读文章」那一步就失败了**，压根走不到拼 id 的地方。
//! 于是「把 `article_id` 塞进 `task_id` 字段」这种错，
//! **运行期没有任何一道测试会红**——只能靠这道扫描把调用点钉住。
//!
//! **钉的是什么**：每个 `VariantIds` 字面量里，
//! **一个 id 字段的值不许是另一个 id 字段的名字**。
//! （`task_id: task.id` 这种写法是允许的——它不是「另一个 id 字段」。）

use std::path::Path;

/// 被扫的源码文件（相对 `src-tauri`）。
const SCANNED: &str = "src/commands/rewrite.rs";

/// 两个 id 字段名。
const ID_FIELDS: [&str; 2] = ["task_id", "article_id"];

/// 命令里那两个 id **不许对调**。
#[test]
fn the_variant_ids_are_not_wired_to_each_other() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(SCANNED);
    let src = std::fs::read_to_string(&path).expect("读命令层源码");
    let production = strip_line_comments(production_code(&src));

    let literals = find_variant_ids_literals(&production);
    assert!(
        !literals.is_empty(),
        "{SCANNED} 的生产代码里应该有一处 `VariantIds {{ … }}` 字面量\
         （平台改写命令拼 id 的地方）；一处都没有的话，这道守卫扫了个空——\
         护栏形同虚设。"
    );

    for fields in &literals {
        // **两个 id 字段都得在**：少一个就是「拼 id 的地方被改坏了」。
        for name in ID_FIELDS {
            assert!(
                fields.iter().any(|(field, _)| *field == name),
                "{SCANNED} 的 `VariantIds` 字面量里必须有 `{name}` 字段，实际字段: {fields:?}"
            );
        }
        // **不许对调**：一个 id 字段的值不许是另一个 id 字段的名字。
        for (field, value) in fields {
            for other in ID_FIELDS {
                if *field == other {
                    continue;
                }
                assert!(
                    *value != other,
                    "{SCANNED} 的 `VariantIds` 字面量里，`{field}` 字段装了 `{other}` 的值——\
                     两个 id 都是 `i64`，写反了编译器不管、运行期也不报错，\
                     后果是「这一版被拼到别的文章的卡片上」。\
                     字段与值要一一对应。"
                );
            }
        }
    }
}

/// 找出源码里每一处 `VariantIds { … }` 字面量，返回它们的字段。
///
/// **返回的每个字段是「字段名 → 字段值」**：
/// 简写（`task_id,`）的值就是字段名自己（`task_id`）。
fn find_variant_ids_literals(src: &str) -> Vec<Vec<(String, String)>> {
    const MARK: &str = "VariantIds {";
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = src[from..].find(MARK) {
        let at = from + rel;
        let before = &src[..at];
        let after = &src[at + MARK.len()..];
        from = at + MARK.len();
        // **跳过结构体定义本身**（`struct VariantIds {`）。
        if before.trim_end().ends_with("struct") {
            continue;
        }
        // 字段里没有花括号 → 下一个 `}` 就是这个字面量的结尾。
        let end = after.find('}').expect("`VariantIds` 字面量应是闭合的");
        out.push(parse_fields(&after[..end]));
    }
    out
}

/// 解析字面量里的字段：返回「字段名 → 字段值」。
fn parse_fields(inner: &str) -> Vec<(String, String)> {
    inner
        .split(',')
        .map(str::trim)
        .filter(|field| !field.is_empty())
        .map(|field| match field.split_once(':') {
            Some((name, value)) => (name.trim().to_string(), value.trim().to_string()),
            // 简写：`task_id,` → 名字与值都是 `task_id`。
            None => (field.to_string(), field.to_string()),
        })
        .collect()
}

/// 只留**生产代码**：测试模块在文件末尾，截掉它。
///
/// **为什么必须排除测试模块**：测试里会造好几个 `VariantIds` 字面量
/// （值是 `11`、`7` 这种写死的数），把它们算进来就等于**自己拦自己**。
///
/// **顺带验一把「测试模块确实在文件末尾」**——不是的话宁可报错，
/// 也不要悄悄少扫（少扫等于放行它本该拦住的东西）。
fn production_code(src: &str) -> &str {
    const MARK: &str = "\n#[cfg(test)]\nmod tests {";
    let Some(at) = src.find(MARK) else {
        // 没有测试模块：整篇都是生产代码。
        return src;
    };
    let top_level: Vec<&str> = src[at..]
        .lines()
        .filter(|line| !line.chars().next().is_some_and(|c| c.is_whitespace()))
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    assert!(
        top_level.len() <= 3
            && top_level
                .iter()
                .all(|line| line.contains("#[cfg(test)]")
                    || line.contains("mod tests")
                    || *line == "}")
            && top_level.last().is_some_and(|line| *line == "}"),
        "{SCANNED} 的测试模块必须在文件末尾（顶格只允许 `#[cfg(test)]`、`mod tests {{` 与收尾的 `}}`），\
         否则这份扫描会漏掉测试模块之后的生产代码——扫法需要更新。实际顶格行: {top_level:?}"
    );
    &src[..at]
}

/// 去掉行注释（`//` 到行尾）。
///
/// **为什么要去掉**：注释里出现 `VariantIds {` 的话，
/// 会被当成一处真字面量扫出来——那是**注释**，不是代码。
fn strip_line_comments(src: &str) -> String {
    src.lines()
        .map(|line| match line.find("//") {
            Some(at) => &line[..at],
            None => line,
        })
        .collect::<Vec<&str>>()
        .join("\n")
}
