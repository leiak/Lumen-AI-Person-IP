use sha2::{Digest, Sha256};

/// 指纹原文的分隔符。
///
/// 用 `\x1f`（单元分隔符）而不是 `\n`/`|`：这些字符可能出现在标题里，
/// 分隔符被内容包含就会让不同的三元组拼出同一个原文——
/// `("12", "a", "b\nc")` 与 `("12", "a\nb", "c")` 都拼成 `"12\na\nb\nc"`。
///
/// 但这只是**降低**碰撞概率，不是消除：前提是 `source_id`/`url`/`title`
/// 本身不含 `\x1f`（RSS 标题与 URL 实际不会出现）。若真含 `\x1f`，
/// 仍会跨字段碰撞——`compute(Some(12), Some("a"), "b\x1fc")` 与
/// `compute(Some(12), Some("a\x1fb"), "c")` 的原文都是
/// `"12\x1fa\x1fb\x1fc"`，指纹完全相同。
/// 算法已由 `001_init.sql` 冻结，要改必须新开迁移。
const SEP: char = '\x1f';

/// 计算素材指纹。
///
/// 公式见 `migrations/001_init.sql` 第 64 行的规格：
/// `sha256(source_id || '\x1f' || (url ?? '') || '\x1f' || title)`
///
/// **NULL 一律按空串处理**：`source_id` 为 `None` → 空串，不是 `"0"`。
///
/// **`source` 不参与指纹键**：键里只有 `source_id`/`url`/`title`，
/// 不含 `material.source`（`'rss'`/`'manual'`/`'api'`）。因此在同一个
/// `ip_id` 下，`source='manual'`、`source_id=NULL`、`title='X'`、`url=NULL`
/// 的素材与 `source='api'`、`source_id=NULL`、`title='X'`、`url=NULL` 的素材
/// 指纹相同——S2 的 `INSERT ... ON CONFLICT(ip_id, fingerprint) DO UPDATE`
/// 会把先插入的那条**静默覆盖**。只要 `source_id` 非空就没有这个问题
/// （`source_config` 的行 id 全局唯一）。公式由 `001_init.sql` 冻结，
/// 本任务不改——S2 的 upsert 逻辑需知情此前提。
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
    ///
    /// 同时把**值**钉死：只断言「两次调用相等」的话，除非实现里引入了
    /// 随机盐或时间戳，否则恒真——NULL 语义、参数顺序、分隔符换成什么、
    /// hex 丢前导零，这一条全都抓不住。
    ///
    /// 为什么用 `Some(12)` / `Some("https://a.com/p")` / `"标题"` 这组输入：
    /// 它的摘要里含 `05`、`06` 两个**小于 0x10 的字节**。
    /// 上面那条 `sha256_matches_known_vector`（用 `"abc"`）能抓住「hex 丢前导零」
    /// 纯属**运气**——`"abc"` 的摘要恰好也含低位字节；换一个不含低位字节的
    /// 输入，那条测试就再也抓不住这个变异了。而本条 golden 值是**确定性地**
    /// 能抓住的：`05` → `5`、`06` → `6`，长度也从 64 变成 62。
    #[test]
    fn fingerprint_is_deterministic() {
        let a = compute(Some(12), Some("https://a.com/p"), "标题");
        let b = compute(Some(12), Some("https://a.com/p"), "标题");
        assert_eq!(a, b, "同样的入参必须永远算出同样的指纹");
        // 顺带把**值**钉死：只断言 a == b 的话，
        // 将来有人无意中改了公式（换分隔符、调拼接顺序）这条照样绿。
        assert_eq!(
            a,
            "61b1c966bca0b4299ef87959ee9daf23a6fc796d057106c8e6a34a2637a7419f",
            "指纹值必须与规格一致"
        );
    }
}
