use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 应用设置。API Key 不落此处，只存钥匙串里的引用名。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// 长文生成模型配置
    pub llm: LlmConfig,
    /// 轻量任务模型配置（评论打标、摘要）
    pub llm_light: LlmConfig,
    /// 是否让模型输出推理过程（仅调试用）
    pub show_reasoning: bool,
    /// 单篇文章 token 上限
    pub max_tokens_per_article: u32,
    /// 单日调用次数上限
    pub max_calls_per_day: u32,
    /// 采集请求间隔（秒），不得小于 2
    pub fetch_interval_secs: u64,
    /// 各定时任务开关
    pub schedule: ScheduleConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct LlmConfig {
    pub base_url: String,
    pub model: String,
    /// 钥匙串中存放密钥的服务名 + 账号名，前端永远拿不到明文
    pub keyring_service: String,
    pub keyring_user: String,
    pub temperature: f32,
    pub timeout_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ScheduleConfig {
    pub collect_enabled: bool,
    pub fetch_stats_enabled: bool,
    pub digest_enabled: bool,
    pub backup_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            llm: LlmConfig::default(),
            llm_light: LlmConfig::default(),
            show_reasoning: false,
            max_tokens_per_article: 4096,
            max_calls_per_day: 200,
            fetch_interval_secs: 2,
            schedule: ScheduleConfig::default(),
        }
    }
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: "http://192.168.18.14:11434/v1".to_string(),
            model: "qwen3:14b".to_string(),
            keyring_service: "com.lumen.personip".to_string(),
            keyring_user: "llm-primary".to_string(),
            temperature: 0.7,
            timeout_secs: 300,
        }
    }
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self {
            collect_enabled: true,
            fetch_stats_enabled: true,
            digest_enabled: true,
            backup_enabled: true,
        }
    }
}

/// 设置文件读写。文件缺失或损坏时回落到默认值，不让应用起不来。
pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn load(&self) -> Settings {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Settings::default(),
        }
    }

    pub fn save(&self, settings: &Settings) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建设置目录失败: {e}"))?;
        }
        let text = serde_json::to_string_pretty(settings)
            .map_err(|e| format!("序列化设置失败: {e}"))?;
        std::fs::write(&self.path, text).map_err(|e| format!("写入设置失败: {e}"))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_are_sane() {
        let s = Settings::default();
        assert_eq!(s.fetch_interval_secs, 2, "采集间隔不得低于 2 秒");
        assert_eq!(s.llm.timeout_secs, 300, "本地大模型冷启动慢，超时须给足");
        assert!(s.llm.base_url.starts_with("http"));
    }

    #[test]
    fn round_trip_preserves_fields() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let store = SettingsStore::new(dir.path().join("settings.json"));
        let mut s = Settings::default();
        s.llm.model = "qwen3:30b".to_string();
        s.show_reasoning = true;
        store.save(&s).expect("保存设置");
        let loaded = store.load();
        assert_eq!(loaded.llm.model, "qwen3:30b");
        assert!(loaded.show_reasoning);
    }

    #[test]
    fn missing_file_falls_back_to_default() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let store = SettingsStore::new(dir.path().join("none.json"));
        assert_eq!(store.load(), Settings::default());
    }

    #[test]
    fn corrupt_file_falls_back_to_default() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("bad.json");
        std::fs::write(&path, "{ 不是合法 JSON").expect("写坏文件");
        let store = SettingsStore::new(path);
        assert_eq!(store.load(), Settings::default());
    }

    #[test]
    fn serializes_to_camel_case_for_frontend() {
        let text = serde_json::to_string(&Settings::default()).expect("序列化");
        assert!(text.contains("maxTokensPerArticle"), "前端读 camelCase 字段");
        assert!(text.contains("llmLight"));
    }
}
