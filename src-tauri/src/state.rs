use crate::infra::config::{Settings, SettingsStore};
use crate::infra::db::DbPool;
use std::sync::{Arc, Mutex, RwLock};

/// 全局应用状态。数据库连接池无锁共享；设置用 RwLock 以便运行时热更新。
///
/// `AppState` 是 `Clone` 的：字段全是 `Arc` / 克隆即引用计数 +1，
/// 命令层要把状态搬进 `spawn_blocking` 的 `'static` 闭包。
#[derive(Clone)]
pub struct AppState {
    db: DbPool,
    settings: Arc<RwLock<Settings>>,
    settings_store: SettingsStore,
    /// 保存串行化锁：把「写盘 + 写内存」放进同一个临界区。
    save_lock: Arc<Mutex<()>>,
}

impl AppState {
    pub fn new(db: DbPool, settings_store: SettingsStore) -> Self {
        let settings = settings_store.load();
        Self {
            db,
            settings: Arc::new(RwLock::new(settings)),
            settings_store,
            save_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn db(&self) -> &DbPool {
        &self.db
    }

    /// 读设置的快照，避免把 RwLock 借出命令边界。
    ///
    /// 锁中毒（某个持写锁的调用 panic 了）时**返回错误**，不静默回落默认值——
    /// 静默回落会让界面看起来"配置全丢了"，而用户重填保存时又会收到
    /// "设置锁已损坏"而无法恢复。
    pub fn settings(&self) -> Result<Settings, String> {
        self.settings
            .read()
            .map(|s| s.clone())
            .map_err(|_| "设置锁已损坏，无法读取配置".to_string())
    }

    /// 落盘设置并更新内存状态。**保存串行化**：并发保存会互相踩。
    ///
    /// 「写盘 + 更新内存」在 `save_lock` 临界区内完成，内存与磁盘不会分叉。
    ///
    /// 返回**实际写盘的那份**（已归一化）——调用方拿它回显，
    /// 否则界面显示的是归一化前的旧值（例如采集间隔 0），与实际生效值不一致。
    pub fn save_settings(&self, settings: Settings) -> Result<Settings, String> {
        // 持锁到「写盘 + 写内存」都完成为止。
        let _guard = self.save_lock.lock().map_err(|_| "保存锁已损坏".to_string())?;
        let normalized = self.settings_store.save(&settings)?;
        self.replace_settings(normalized.clone())?;
        Ok(normalized)
    }

    /// 只更新内存状态（磁盘已写好的前提下）。
    ///
    /// **私有**：外部调用方必须走 `save_settings`（它持 `save_lock` 临界区），
    /// 否则会绕过串行化，造成内存/磁盘分叉。
    fn replace_settings(&self, settings: Settings) -> Result<(), String> {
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
        let returned = state.save_settings(s).expect("保存设置");
        assert_eq!(
            returned.fetch_interval_secs,
            MIN_FETCH_INTERVAL_SECS,
            "返回值必须是归一化后的值——命令层把它原样回传给前端，\
             否则界面显示 0 而实际按 2 秒跑"
        );
        assert_eq!(
            state.settings().expect("读取设置").fetch_interval_secs,
            MIN_FETCH_INTERVAL_SECS,
            "内存里的设置必须是归一化后的值"
        );
        // 磁盘与内存必须一致
        assert_eq!(
            state.settings().expect("读取设置"),
            state.settings_store.load()
        );
    }

    /// 并发保存必须串行化：内存里的最终内容与磁盘上的最终内容必须来自**同一次**保存。
    ///
    /// `save_lock` 的存在理由就是「并发保存会互相踩」。若把它删掉（或把
    /// `replace_settings` 挪到临界区外），可能出现「内存被 A 更新、磁盘被 B 覆盖」的分叉——
    /// 而这条断言在单线程下**测不出来**，删掉锁也不会让任何现有测试变红。
    ///
    /// **为什么跑 20 轮**：单轮并发是有**竞态**的——实测删掉锁后单轮只有约 7 成
    /// 概率暴露分叉，也就是说这条护栏本身会「时灵时不灵」，给出虚假的安心感。
    /// 跑满 20 轮后，删锁几乎必红；而**有锁时每轮都必然一致**（写盘与写内存
    /// 在同一临界区内串行），所以这条测试是确定性的，不会 flaky。
    #[test]
    fn concurrent_saves_keep_memory_and_disk_in_sync() {
        const ROUNDS: usize = 20;
        const THREADS: usize = 8;
        let (_dir, state) = temp_state();
        for round in 0..ROUNDS {
            let handles: Vec<_> = (0..THREADS)
                .map(|i| {
                    let state = state.clone();
                    std::thread::spawn(move || {
                        let mut s = Settings::default();
                        s.llm.model = format!("model-{i}");
                        state.save_settings(s).expect("保存设置");
                    })
                })
                .collect();
            for h in handles {
                h.join().expect("线程不应 panic");
            }
            let mem = state.settings().expect("读设置");
            let disk = state.settings_store.load();
            assert_eq!(
                mem, disk,
                "第 {round} 轮：内存与磁盘必须来自同一次保存（并发保存未被串行化）"
            );
        }
    }

    /// `settings()` 返回快照副本——改副本不影响内存状态。
    #[test]
    fn settings_returns_a_snapshot_copy() {
        let (_dir, state) = temp_state();
        let mut snapshot = state.settings().expect("读取设置");
        snapshot.llm.model = "被篡改的模型".to_string();
        snapshot.fetch_interval_secs = 9999;
        assert_ne!(
            state.settings().expect("读取设置").llm.model,
            "被篡改的模型",
            "改快照不应影响内存状态"
        );
        assert_eq!(
            state.settings().expect("读取设置").fetch_interval_secs,
            MIN_FETCH_INTERVAL_SECS,
            "改快照不应影响内存状态"
        );
    }
}
