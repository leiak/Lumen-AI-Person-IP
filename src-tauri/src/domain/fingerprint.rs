use sha2::{Digest, Sha256};

/// 指纹原文的分隔符。
///
/// 用 `\x1f`（单元分隔符）而不是 `\n`/`|`：这些字符可能出现在标题里，
/// 分隔符被内容包含就会让不同的三元组拼出同一个原文——
/// `("12", "a", "b\nc")` 与 `("12\na", "", "b\nc")` 之类。
const SEP: char = '\x1f';

/// 计算素材指纹。
///
/// 公式见 `migrations/001_init.sql` 第 64 行的规格：
/// `sha256(source_id || '\x1f' || (url ?? '') || '\x1f' || title)`
///
/// **NULL 一律按空串处理**：`source_id` 为 `None` → 空串，不是 `"0"`。
pub fn compute(source_id: Option<i64>, url: Option<&str>, title: &str) -> String {
    let sid = source_id.map(|v| v.to_string()).unwrap_or_default();
    let u = url.unwrap_or_default();
    sha256_hex(&format!("{sid}{SEP}{u}{SEP}{title}"))
}

/// SHA-256 的十六进制小写表示。
///
/// **不能写 `format!("{:x}", out)`**——`sha2` 0.11 的输出类型是
/// `hybrid_array::Array`，它没有实现 `LowerHex`，编译不过。
pub fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let out = hasher.finalize();
    out.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SHA-256("abc") 的标准值。用它锁住哈希实现本身。
    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn sha256_hex_is_lowercase_and_64_chars() {
        let h = sha256_hex("任意输入");
        assert_eq!(h.len(), 64, "SHA-256 十六进制应为 64 字符，实际: {h}");
        assert!(h.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }

    /// 指纹原文必须严格是 `source_id \x1f url \x1f title`。
    #[test]
    fn fingerprint_input_matches_spec() {
        let expected = sha256_hex("12\u{1f}https://a.com/p\u{1f}标题");
        assert_eq!(
            compute(Some(12), Some("https://a.com/p"), "标题"),
            expected,
            "指纹原文必须是 source_id \\x1f url \\x1f title"
        );
    }

    /// `source_id` 为 NULL 时按**空串**处理，不是 "0"。
    ///
    /// 这条最容易写错：`Option<i64>` 的 `unwrap_or_default()` 得到 `0`，
    /// 拼进字符串就是 `"0"`——于是「无源素材」和「来源 id 为 0 的素材」
    /// 撞成同一个指纹，后者会把前者静默覆盖掉。
    #[test]
    fn null_source_id_is_not_zero() {
        assert_ne!(
            compute(None, None, "标题"),
            compute(Some(0), None, "标题"),
            "None 与 Some(0) 必须产生不同指纹"
        );
        assert_eq!(
            compute(None, Some("https://a.com/p"), "标题"),
            sha256_hex("\u{1f}https://a.com/p\u{1f}标题"),
            "source_id 为 NULL 时应拼空串"
        );
    }

    #[test]
    fn null_url_is_empty_string() {
        assert_eq!(
            compute(None, None, "标题"),
            sha256_hex("\u{1f}\u{1f}标题"),
            "url 为 NULL 时应拼空串"
        );
    }

    /// 不同来源的同标题素材不能撞指纹——否则一个源的采集会覆盖另一个源的。
    #[test]
    fn different_sources_do_not_collide() {
        assert_ne!(compute(Some(1), None, "标题"), compute(Some(2), None, "标题"));
    }

    /// 同一组输入必须永远得到同一个指纹（去重依赖这一点）。
    #[test]
    fn fingerprint_is_deterministic() {
        assert_eq!(
            compute(Some(7), Some("https://a.com/p"), "标题"),
            compute(Some(7), Some("https://a.com/p"), "标题")
        );
    }
}
