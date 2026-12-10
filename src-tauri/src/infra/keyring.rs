use keyring::Entry;

/// 系统钥匙串读写。密钥明文只存在于钥匙串，配置文件里只留服务名与账号名。
pub fn set_secret(service: &str, user: &str, secret: &str) -> Result<(), String> {
    Entry::new(service, user)
        .map_err(|e| format!("打开钥匙串条目失败: {e}"))?
        .set_password(secret)
        .map_err(|e| format!("写入钥匙串失败: {e}"))
}

pub fn get_secret(service: &str, user: &str) -> Result<String, String> {
    Entry::new(service, user)
        .map_err(|e| format!("打开钥匙串条目失败: {e}"))?
        .get_password()
        .map_err(|e| format!("读取钥匙串失败: {e}"))
}

pub fn delete_secret(service: &str, user: &str) -> Result<(), String> {
    Entry::new(service, user)
        .map_err(|e| format!("打开钥匙串条目失败: {e}"))?
        .delete_credential()
        .map_err(|e| format!("删除钥匙串条目失败: {e}"))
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
    }
}
