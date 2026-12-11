use keyring::Entry;

/// 把钥匙串错误翻成中文。
///
/// `keyring::Error` 的 `Display` 全是英文——"No matching credential found"、
/// "Couldn't access platform storage: …"、"Platform failure: …"。
/// 直接插值就会把英文弹给用户。
///
/// **按变体分档**：不同变体对应完全不同的用户动作
/// （没这条记录 vs 系统钥匙串打不开 vs 内容坏了），
/// 混成一句话用户没法处理。
/// 原始错误只进 `tracing::debug!`。
fn keyring_error(action: &str, e: &keyring::Error) -> String {
    tracing::debug!(error = %e, "{}", action);
    match e {
        keyring::Error::NoEntry => format!("{action}: 钥匙串里没有这条记录"),
        keyring::Error::NoStorageAccess(_) => format!("{action}: 系统钥匙串不可访问（可能已锁定）"),
        keyring::Error::PlatformFailure(_) => format!("{action}: 系统钥匙串出错了"),
        keyring::Error::BadEncoding(_) => format!("{action}: 钥匙串里的内容不是合法文本"),
        keyring::Error::BadDataFormat(_, _) => format!("{action}: 钥匙串里的内容格式不对"),
        keyring::Error::BadStoreFormat(_) => format!("{action}: 系统钥匙串的存储格式不对"),
        keyring::Error::TooLong(_, _) => format!("{action}: 内容太长，钥匙串存不下"),
        keyring::Error::Invalid(_, _) => format!("{action}: 钥匙串条目参数不合法"),
        keyring::Error::Ambiguous(_) => format!("{action}: 钥匙串里有不止一条同名记录"),
        keyring::Error::NoDefaultStore => format!("{action}: 系统没有可用的钥匙串"),
        keyring::Error::NotSupportedByStore(_) => format!("{action}: 系统钥匙串不支持这个操作"),
        // `keyring::Error` 是 `#[non_exhaustive]`——将来加新变体时这一臂
        // 保证编译不炸。落到这里说明是个没预料到的错误，给出动作本身即可
        // （原始信息在 debug 日志里）。
        _ => action.to_string(),
    }
}

/// 系统钥匙串读写。密钥明文只存在于钥匙串，配置文件里只留服务名与账号名。
pub fn set_secret(service: &str, user: &str, secret: &str) -> Result<(), String> {
    Entry::new(service, user)
        .map_err(|e| keyring_error("打开钥匙串条目失败", &e))?
        .set_password(secret)
        .map_err(|e| keyring_error("写入钥匙串失败", &e))
}

pub fn get_secret(service: &str, user: &str) -> Result<String, String> {
    Entry::new(service, user)
        .map_err(|e| keyring_error("打开钥匙串条目失败", &e))?
        .get_password()
        .map_err(|e| keyring_error("读取钥匙串失败", &e))
}

pub fn delete_secret(service: &str, user: &str) -> Result<(), String> {
    Entry::new(service, user)
        .map_err(|e| keyring_error("打开钥匙串条目失败", &e))?
        .delete_credential()
        .map_err(|e| keyring_error("删除钥匙串条目失败", &e))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 钥匙串依赖操作系统凭据库，在 CI / 无头环境可能不可用，
    /// 故只做不依赖系统能力的健全性检查，实际读写在应用内手工验证。
    #[test]
    fn error_messages_are_human_readable() {
        let err = get_secret("com.lumen.personip.test", "nonexistent-entry-xyz")
            .unwrap_err();
        assert!(err.contains("钥匙串"), "错误文案须含「钥匙串」，实际: {err}");
        // **英文原文不许外泄**：`keyring::Error` 的 `Display` 是
        // "No matching credential found"。只断言「含钥匙串」不够——
        // 改之前那句文案正是「读取钥匙串失败: No matching credential found」，
        // 它照样含「钥匙串」，照样通过。
        for leaked in [
            "No matching credential",
            "Couldn't access platform storage",
            "Platform failure",
        ] {
            assert!(!err.contains(leaked), "英文原文不该漏给用户，实际: {err}");
        }
    }

    /// `keyring_error` 的每个变体都要给出**不同的中文说法**。
    ///
    /// 这条不碰真实钥匙串——直接造 `keyring::Error` 的值，
    /// 于是 CI / 无头环境也能跑。
    #[test]
    fn keyring_error_maps_every_variant_to_chinese() {
        let cases: Vec<(&str, keyring::Error)> = vec![
            ("没有这条记录", keyring::Error::NoEntry),
            ("没有可用的钥匙串", keyring::Error::NoDefaultStore),
            (
                "参数不合法",
                keyring::Error::Invalid("service".into(), "空串".into()),
            ),
            ("存储格式不对", keyring::Error::BadStoreFormat("x".into())),
            ("内容太长", keyring::Error::TooLong("service".into(), 32)),
            ("不支持这个操作", keyring::Error::NotSupportedByStore("x".into())),
            ("不是合法文本", keyring::Error::BadEncoding(vec![0xff])),
        ];
        for (expect, e) in cases {
            let msg = keyring_error("读取钥匙串失败", &e);
            assert!(msg.contains(expect), "变体 {e:?} 应给出「{expect}」，实际: {msg}");
            assert!(msg.starts_with("读取钥匙串失败"), "应保留动作前缀，实际: {msg}");
        }
    }

    /// 钥匙串往返：写入 → 读出 → 删除 → 读不到。
    /// 用专用测试条目名，不碰任何真实凭据。
    #[test]
    fn set_get_delete_round_trip() {
        let service = "com.lumen.personip.test";
        let user = "round-trip-test";
        let secret = "test-secret-value";
        let _ = delete_secret(service, user); // 清掉可能的残留
        set_secret(service, user, secret).expect("写入钥匙串");
        let got = get_secret(service, user).expect("读取钥匙串");
        assert_eq!(got, secret, "读出的密钥应与写入一致");
        delete_secret(service, user).expect("删除钥匙串");
        assert!(get_secret(service, user).is_err(), "删除后应读不到");
    }
}
