use crate::infra::config::{Settings, SettingsStore};
use crate::infra::db::DbPool;
use std::sync::RwLock;

/// 全局应用状态。数据库连接池无锁共享；设置用 RwLock 以便运行时热更新。
pub struct AppState {
    pub db: DbPool,
    pub settings: RwLock<Settings>,
    pub settings_store: SettingsStore,
}

impl AppState {
    pub fn new(db: DbPool, settings_store: SettingsStore) -> Self {
        let settings = settings_store.load();
        Self { db, settings: RwLock::new(settings), settings_store }
    }

    /// 读设置的快照，避免把 RwLock 借出命令边界。
    pub fn settings(&self) -> Settings {
        self.settings.read().map(|s| s.clone()).unwrap_or_default()
    }

    /// 落盘设置并更新内存状态。
    ///
    /// `save()` 返回**实际写盘的那份**（已归一化）——必须用返回值更新内存状态，
    /// 否则内存里留的是归一化前的旧值（例如采集间隔 0），与磁盘不一致。
    pub fn save_settings(&self, settings: Settings) -> Result<(), String> {
        let normalized = self.settings_store.save(&settings)?;
        self.replace_settings(normalized)
    }

    /// 只更新内存状态（磁盘已写好的前提下）。
    pub fn replace_settings(&self, settings: Settings) -> Result<(), String> {
        let mut guard = self
            .settings
            .write()
            .map_err(|_| "设置锁已损坏".to_string())?;
        *guard = settings;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::config::MIN_FETCH_INTERVAL_SECS;

    /// 造一个带真实数据库池与设置文件的 AppState。
    fn temp_state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("state.db")).expect("打开数据库");
        let store = SettingsStore::new(dir.path().join("settings.json"));
        (dir, AppState::new(pool, store))
    }

    /// `save_settings()` 必须把**归一化后**的值写进内存状态。
    ///
    /// 若内存里留的是归一化前的 0（无限速抓取源站的间隔），界面显示与实际生效值不一致。
    #[test]
    fn save_settings_updates_memory_with_normalized_value() {
        let (_dir, state) = temp_state();
        let s = Settings {
            fetch_interval_secs: 0,
            ..Default::default()
        };
        state.save_settings(s).expect("保存设置");
        assert_eq!(
            state.settings().fetch_interval_secs,
            MIN_FETCH_INTERVAL_SECS,
            "内存里的设置必须是归一化后的值"
        );
        // 磁盘与内存必须一致
        assert_eq!(state.settings(), state.settings_store.load());
    }

    /// `settings()` 返回快照副本——改副本不影响内存状态。
    #[test]
    fn settings_returns_a_snapshot_copy() {
        let (_dir, state) = temp_state();
        let mut snapshot = state.settings();
        snapshot.llm.model = "被篡改的模型".to_string();
        snapshot.fetch_interval_secs = 9999;
        assert_ne!(
            state.settings().llm.model,
            "被篡改的模型",
            "改快照不应影响内存状态"
        );
        assert_eq!(
            state.settings().fetch_interval_secs,
            MIN_FETCH_INTERVAL_SECS,
            "改快照不应影响内存状态"
        );
    }
}
