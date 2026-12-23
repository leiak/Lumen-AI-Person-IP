use crate::infra::config::{LlmConfig, Settings, DEFAULT_KEYRING_SERVICE};
use crate::infra::keyring;
use crate::state::AppState;

/// 读取应用设置。API Key 不在此返回——它只在系统钥匙串里。
///
/// **async**：Tauri v2 里同步命令跑在**主线程**上。同文件的 `save_settings`/`ping`
/// 是 async，这里保持一致——下一个给本命令加数据库查询的人不会踩到
/// 「主线程上跑 rusqlite 阻塞调用」的坑（`infra/db.rs` 里明确警告过这一点）。
#[tauri::command]
pub async fn get_settings(state: tauri::State<'_, AppState>) -> Result<Settings, String> {
    state.settings()
}

/// 保存应用设置并落盘。
///
/// 写盘是阻塞操作，整个「写盘 + 更新内存」放进 `spawn_blocking`——
/// 直接在 async 命令里调 `std::fs::write` 会占住 tokio worker。
///
/// 返回**归一化后**的设置：用户填了非法值（如采集间隔 0）时，
/// 后端会夹到合法值，前端据此回显，避免界面显示 0 而实际按 2 秒跑。
#[tauri::command]
pub async fn save_settings(
    state: tauri::State<'_, AppState>,
    settings: Settings,
) -> Result<Settings, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.save_settings(settings))
        .await
        .map_err(|e| crate::error::blocked_task_failed("保存设置", &e))?
}

/// 健康检查：确认数据库连接可用，且**已应用的迁移集合 == 期望集合**。
#[tauri::command]
pub async fn ping(state: tauri::State<'_, AppState>) -> Result<String, String> {
    let db = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = crate::infra::db::conn(&db)?;
        let applied = crate::infra::db::applied_versions_sorted(&conn)?;
        let expected = crate::infra::db::expected_versions();
        if applied != expected {
            tracing::warn!("迁移版本不一致: 已应用 {applied:?}, 期望 {expected:?}");
            // 版本号集合不含本机路径，可以安全地展示给用户。
            let msg = if applied.len() < expected.len() {
                format!("数据库迁移版本不完整（已应用 {applied:?}，期望 {expected:?}）")
            } else if applied.len() > expected.len() {
                format!("数据库迁移版本超出预期（已应用 {applied:?}，期望 {expected:?}）")
            } else {
                format!("数据库迁移版本不匹配（已应用 {applied:?}，期望 {expected:?}）")
            };
            return Err(msg);
        }
        let version = applied.last().copied().unwrap_or(0);
        Ok::<String, String>(format!("ok, schema=v{version}"))
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("健康检查", &e))?
}

/// 写入模型密钥。
///
/// **明文只进系统钥匙串**：不落配置文件、不进日志、**不回前端**。
/// 命令返回 `()`——没有任何明文会穿过这条边界。
#[tauri::command]
pub async fn set_api_key(
    state: tauri::State<'_, AppState>,
    api_key: String,
) -> Result<(), String> {
    let settings = state.settings()?;
    tauri::async_runtime::spawn_blocking(move || store_api_key(&settings, &api_key))
        .await
        .map_err(|e| crate::error::blocked_task_failed("保存模型密钥", &e))?
}

/// 查有没有配模型密钥。**只回有没有，绝不回明文**。
///
/// 钥匙串读不出来（没这条记录 / 钥匙串打不开）都算「没有」——
/// 这里问的是「配没配」，不是「钥匙串健康吗」。
///
/// **读钥匙串是阻塞 IO**（它要去问操作系统的凭据管理器），
/// 在 `async` 命令里直接调会占住 tokio 的工作线程——
/// 同文件的另两个命令都走了 `spawn_blocking`，这个也得走。
#[tauri::command]
pub async fn has_api_key(state: tauri::State<'_, AppState>) -> Result<bool, String> {
    let settings = state.settings()?;
    tauri::async_runtime::spawn_blocking(move || api_key_present(&settings))
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取模型密钥状态", &e))
}

/// 删掉模型密钥。**删不存在的记录不算错**。
#[tauri::command]
pub async fn delete_api_key(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let settings = state.settings()?;
    tauri::async_runtime::spawn_blocking(move || clear_api_key(&settings))
        .await
        .map_err(|e| crate::error::blocked_task_failed("删除模型密钥", &e))?
}

/// 把密钥写进钥匙串。
///
/// **服务名用 Rust 侧的常量** `DEFAULT_KEYRING_SERVICE`，
/// **不用** `settings.llm.keyring_service`：后者前端可写，
/// 照它取就等于允许 webview 把密钥写进任意凭据条目。
/// 前端能配的只有**条目名**（`keyring_user`）。
pub fn store_api_key(settings: &Settings, api_key: &str) -> Result<(), String> {
    let secret = api_key.trim();
    if secret.is_empty() {
        return Err("模型密钥不能为空".to_string());
    }
    keyring::set_secret(DEFAULT_KEYRING_SERVICE, &settings.llm.keyring_user, secret)
}

/// 有没有配密钥。**只回有没有**。
///
/// **走 `api_key_for`**：读密钥的规则（服务名用常量、条目名取、空白算没有）
/// **只写这一处**——两处各写一遍，早晚会分叉。
pub fn api_key_present(settings: &Settings) -> bool {
    api_key_for(&settings.llm).is_some()
}

/// 删掉密钥。**没有这条记录也算成功**。
pub fn clear_api_key(settings: &Settings) -> Result<(), String> {
    keyring::delete_secret_if_exists(DEFAULT_KEYRING_SERVICE, &settings.llm.keyring_user)
}

/// 取某个模型配置的密钥。**取不到不算错**——本地模型往往不需要密钥。
///
/// **服务名用 Rust 侧的常量** `DEFAULT_KEYRING_SERVICE`，
/// 不用 `cfg.keyring_service`：那个字段前端可写，
/// 照它取就等于允许 webview 把密钥写进任意凭据条目。
/// 前端能配的只有**条目名**（`keyring_user`）。
pub(crate) fn api_key_for(cfg: &LlmConfig) -> Option<String> {
    match keyring::get_secret(DEFAULT_KEYRING_SERVICE, &cfg.keyring_user) {
        Ok(k) if !k.trim().is_empty() => Some(k),
        Ok(_) => None,
        Err(e) => {
            tracing::warn!(error = %e, "读取模型密钥失败，按「没有密钥」处理");
            None
        }
    }
}

/// 取模型密钥（**主模型那一条**）。
///
/// **薄封装**：主模型与轻量模型的取法必须**只有这一处**——
/// 两处各写一遍，早晚会分叉。
pub(crate) fn api_key(settings: &Settings) -> Option<String> {
    api_key_for(&settings.llm)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一份**只用于测试**的设置：钥匙串条目名带测试前缀，
    /// 不碰用户真实的那条。
    fn test_settings(user: &str) -> Settings {
        let mut s = Settings::default();
        s.llm.keyring_user = user.to_string();
        s
    }

    /// 写入 → 有 → 删除 → 没有。
    ///
    /// **全程不把明文回前端**：`api_key_present` 的返回类型是 `bool`，
    /// 结构上就带不出明文——这是「明文永不回前端」这条硬约束的落点。
    #[test]
    fn api_key_round_trip_never_exposes_the_plaintext() {
        let _guard = crate::infra::keyring::lock_for_test();
        let settings = test_settings("test-api-key-round-trip");
        let secret = "sk-test-1234567890";
        // 清掉可能的残留
        let _ = clear_api_key(&settings);

        store_api_key(&settings, secret).expect("写入密钥");
        assert!(api_key_present(&settings), "写入后应查得到");

        clear_api_key(&settings).expect("删除密钥");
        assert!(!api_key_present(&settings), "删除后应查不到");
    }

    /// 空密钥是**配置错误**，不该写进钥匙串。
    #[test]
    fn an_empty_api_key_is_rejected() {
        let _guard = crate::infra::keyring::lock_for_test();
        let settings = test_settings("test-api-key-empty");
        let err = store_api_key(&settings, "   ").expect_err("空密钥应报错");
        assert!(err.contains("不能为空"), "实际: {err}");
        assert!(!api_key_present(&settings), "空密钥不该写进去");
    }

    /// 钥匙串里存着**空白**密钥时，也算「没配」。
    ///
    /// `store_api_key` 拒收空密钥，但钥匙串里的内容不由本进程独占——
    /// 别的写入方（轻量模型那条条目、手工写进凭据管理器）都可能留下空白值。
    ///
    /// 这一条钉住 `api_key_present` 里「空白 == 没有」那半截判断：
    /// **少了它，把 `!k.trim().is_empty()` 换成 `true` 也能全绿**——
    /// 删掉条目后走的是 `Err` 分支，`Ok` 分支的空白值从来没被触达过。
    #[test]
    fn a_blank_secret_in_the_keyring_counts_as_absent() {
        let _guard = crate::infra::keyring::lock_for_test();
        let settings = test_settings("test-api-key-blank");
        let _ = clear_api_key(&settings);
        // **绕开 `store_api_key`**：它本来就拒收空白密钥。
        // 这里要造的是「钥匙串里已经躺着空白值」这个状态。
        keyring::set_secret(DEFAULT_KEYRING_SERVICE, &settings.llm.keyring_user, "   ")
            .expect("写入空白密钥");
        assert!(!api_key_present(&settings), "空白密钥不该算「已配置」");

        let _ = clear_api_key(&settings);
    }

    /// **读取那侧**也要把「空白 == 没有」。
    ///
    /// `a_blank_secret_in_the_keyring_counts_as_absent` 守的是「有没有配」；
    /// **取密钥**（`api_key_for` 与它的薄封装 `api_key`）也得把空白当没有——
    /// 不然界面上说「没配密钥」，发出去的请求却带着一个空白串。
    ///
    /// **它独立钉住「取密钥」这条路径**：隔壁那条守的是「有没有配」，
    /// 而它现在是**委托**给 `api_key_for` 的——那个变异会让两条**一起**红。
    /// 但**委托本身没有测试守着**（把 `api_key_present` 改回自己实现，没有测试会红），
    /// 所以这条要独立钉住 `api_key_for` 与薄封装 `api_key`：
    /// 哪天委托被拆掉，这条仍然拦得住。
    #[test]
    fn a_blank_secret_counts_as_absent_when_reading_the_key() {
        let _guard = crate::infra::keyring::lock_for_test();
        let settings = test_settings("test-api-key-blank-read");
        let _ = clear_api_key(&settings);
        // **绕开 `store_api_key`**：它本来就拒收空白密钥。
        // 这里要造的是「钥匙串里已经躺着空白值」这个状态。
        keyring::set_secret(DEFAULT_KEYRING_SERVICE, &settings.llm.keyring_user, "   ")
            .expect("写入空白密钥");

        assert!(
            api_key_for(&settings.llm).is_none(),
            "取密钥时空白值不该算有密钥"
        );
        assert!(
            api_key(&settings).is_none(),
            "薄封装取密钥时空白值也算没有"
        );

        let _ = clear_api_key(&settings);
    }

    /// 删一条不存在的记录**不算错**——「清除密钥」按钮点两遍不该报错。
    #[test]
    fn deleting_a_missing_api_key_is_not_an_error() {
        let _guard = crate::infra::keyring::lock_for_test();
        let settings = test_settings("test-api-key-missing");
        let _ = clear_api_key(&settings);
        clear_api_key(&settings).expect("删不存在的记录不该报错");
    }

    /// **服务名必须是 Rust 侧的常量**：前端能改的只有条目名。
    ///
    /// 守的是头号硬约束的前半截——若有人改成读 `settings.llm.keyring_service`
    /// （那个字段前端可写），webview 就能把密钥写进任意凭据条目。
    #[test]
    fn the_keyring_service_name_is_not_user_configurable() {
        let _guard = crate::infra::keyring::lock_for_test();
        let mut settings = test_settings("test-api-key-service-name");
        // 前端把服务名改成了别的。
        settings.llm.keyring_service = "evil-service".to_string();

        let _ = clear_api_key(&settings);
        store_api_key(&settings, "sk-test-9999").expect("写入密钥");

        // 密钥必须落在**常量**那个服务名下：改后的 `keyring_service` 被无视。
        let under_constant =
            keyring::get_secret(DEFAULT_KEYRING_SERVICE, &settings.llm.keyring_user)
                .expect("常量服务名下应能读到");
        assert_eq!(under_constant, "sk-test-9999");
        // 前端指定的那个服务名下**不该有**这条记录。
        let under_evil = keyring::get_secret("evil-service", &settings.llm.keyring_user);
        assert!(under_evil.is_err(), "前端指定的服务名必须被无视");

        let _ = clear_api_key(&settings);
    }

    /// **取密钥要按「条目名」取**，不是按前端可写的「服务名」取。
    ///
    /// **`the_keyring_service_name_is_not_user_configurable` 守的是写入那侧**——
    /// 这一条守的是**读取那侧**：密钥确实落在**条目名**下，
    /// `api_key_for` 与它的薄封装 `api_key` 拿回来的也正是它。
    #[test]
    fn the_api_key_is_read_from_the_entry_name_not_the_service_field() {
        let _guard = crate::infra::keyring::lock_for_test();
        let mut settings = test_settings("test-api-key-entry-name");
        // 前端把服务名改成了别的。
        settings.llm.keyring_service = "evil-service".to_string();
        let _ = clear_api_key(&settings);
        store_api_key(&settings, "sk-test-entry-name").expect("写入密钥");

        let got = api_key_for(&settings.llm);
        assert_eq!(
            got.as_deref(),
            Some("sk-test-entry-name"),
            "取密钥要按条目名取，实际: {got:?}"
        );
        // 薄封装取的是同一个东西。
        assert_eq!(
            api_key(&settings).as_deref(),
            Some("sk-test-entry-name"),
            "薄封装取密钥也要按条目名取"
        );
        // 前端指定的那个「服务名」下**不该有**这条记录。
        assert!(
            keyring::get_secret("evil-service", &settings.llm.keyring_user).is_err(),
            "前端指定的服务名必须被无视"
        );

        let _ = clear_api_key(&settings);
    }
}
