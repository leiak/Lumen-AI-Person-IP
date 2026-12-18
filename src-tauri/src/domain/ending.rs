//! 结尾互动段的标志词：从哪来、怎么生效。
//!
//! **为什么单独一个文件**：`domain/prompt.rs`（把人设变成提示词）与
//! `domain/qc.rs`（检查正文）**都要用同一份标志词**——
//! 提示词要告诉模型「结尾用这些词」，质检要按同一份词表判「有没有互动段」。
//! 两边用同一份真相，模型写出来的结尾与质检的判据才不会对不上。
//!
//! **放在 `prompt.rs` 或 `qc.rs` 里都会形成循环依赖**：
//! `qc.rs` 已经依赖 `prompt.rs`（取默认字数区间），
//! `prompt.rs` 若反过来依赖 `qc.rs`，就成了环。
//! 单独一个只依赖 `models` 的叶子模块，两边都往下指。
//!
//! **两条规则**：
//! 1. **用户填了就只用用户填的**（替换，不是追加）——
//!    默认那 6 个词太通用（「欢迎」「留言」在**文章末尾 120 字里**出现一次就算命中），
//!    用户既然自己定了，就说明他要的就是那一份；
//!    追加的话，用户永远也关不掉那些误杀的默认词。
//! 2. **留空（`None` 或只有空白）= 用默认那 6 个。**

use crate::models::IpProfile;

/// **默认**的结尾互动段标志词（用户可在人设里替换，见 `markers()`）。
///
/// **为什么用标志词而不是「必须以问号结尾」**：实测模型的结尾互动段是
/// 「欢迎在评论区留言，一起交流、共同成长！」——以感叹号收尾。
/// 只认问号会把正常的稿子全判成结构残缺。
pub const DEFAULT_MARKERS: [&str; 6] = ["欢迎", "留言", "评论", "一起交流", "你怎么看", "求评论"];

/// 用户自定义的标志词。`None` = **没自定义**，用 `DEFAULT_MARKERS` 那 6 个。
///
/// **分隔符**：换行、逗号（中英文）、顿号、分号（中英文）。
///
/// **空白项不算**：词表里多写的逗号与空格不会变成一个空标志词——
/// 空标志词会命中正文的**每一个位置**（那等于「每一篇都算有互动段」）。
pub fn custom_markers(profile: &IpProfile) -> Option<Vec<String>> {
    let raw = profile.ending_markers.as_deref()?;
    let list: Vec<String> = raw
        .split(['\n', '\r', ',', '，', '、', ';', '；'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if list.is_empty() {
        None
    } else {
        Some(list)
    }
}

/// **生效中**的标志词：用户自定义优先，否则默认那 6 个。
pub fn markers(profile: &IpProfile) -> Vec<String> {
    match custom_markers(profile) {
        Some(list) => list,
        None => DEFAULT_MARKERS.iter().map(|s| s.to_string()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> IpProfile {
        IpProfile {
            ending_markers: None,
            ..Default::default()
        }
    }

    /// **用户填了就替换默认那 6 个**，不是追加。
    ///
    /// 追加的话，用户永远也关不掉那些误杀的默认词——
    /// 那这份设置就等于没用。
    #[test]
    fn a_custom_list_replaces_the_defaults() {
        let mut p = profile();
        p.ending_markers = Some("评论区见".into());
        assert_eq!(markers(&p), vec!["评论区见".to_string()]);
        assert_eq!(custom_markers(&p), Some(vec!["评论区见".to_string()]));
    }

    /// **列表要按分隔符切**——界面上的占位符写的是「逗号分隔」，
    /// 那是主用法（一次写好几个词），不是边角。
    #[test]
    fn a_list_is_split_on_separators() {
        // 界面上占位符写的是「逗号分隔」——这是主路径，必须钉住。
        let mut p = profile();
        p.ending_markers = Some("评论区见, 欢迎留言".into());
        assert_eq!(
            markers(&p),
            vec!["评论区见".to_string(), "欢迎留言".to_string()]
        );
    }

    /// **中文标点也在分隔符集合里**——中文输入法下用户最可能打的就是「，」，
    /// 只测英文逗号的话，把「，」「、」「；」从集合里去掉都不会有人发现。
    #[test]
    fn a_list_is_split_on_chinese_punctuation() {
        let mut p = profile();
        p.ending_markers = Some("评论区见，欢迎留言；求评论".into());
        assert_eq!(
            markers(&p),
            vec![
                "评论区见".to_string(),
                "欢迎留言".to_string(),
                "求评论".to_string()
            ]
        );
    }

    /// **全是分隔符 → 回落到默认**。
    ///
    /// 不回落的话，空列表会让 `any()` 恒为 false——
    /// 于是**每一篇**都被判成「结构不完整：缺少结尾互动段」。
    #[test]
    fn only_separators_fall_back_to_the_defaults() {
        let mut p = profile();
        p.ending_markers = Some(",,,".into());
        assert!(custom_markers(&p).is_none());
        assert_eq!(markers(&p).len(), DEFAULT_MARKERS.len());
    }

    /// **全是空白 → 回落到默认**（与没填一样）。
    #[test]
    fn a_blank_list_falls_back_to_the_defaults() {
        let mut p = profile();
        p.ending_markers = Some("   ".into());
        assert!(custom_markers(&p).is_none());
        assert_eq!(markers(&p).len(), DEFAULT_MARKERS.len());
    }

    /// **没填 → 用默认那 6 个**。
    #[test]
    fn no_custom_list_uses_the_defaults() {
        let p = profile();
        assert!(custom_markers(&p).is_none());
        assert_eq!(markers(&p).len(), DEFAULT_MARKERS.len());
    }
}
