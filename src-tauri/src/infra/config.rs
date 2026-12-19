use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// 长文生成模型的默认 endpoint。
pub const DEFAULT_LLM_BASE_URL: &str = "http://192.168.18.14:11434/v1";
/// 钥匙串服务名（Windows 凭据管理器的 target 前缀）。
pub const DEFAULT_KEYRING_SERVICE: &str = "com.lumen.personip";
/// 长文生成模型的默认模型名。
pub const DEFAULT_LLM_MODEL: &str = "qwen3:14b";
/// 轻量任务模型的默认模型名（评论打标、摘要）。
pub const DEFAULT_LLM_LIGHT_MODEL: &str = "qwen2.5:7b-instruct";
/// 长文生成模型在系统钥匙串里的条目名。
pub const DEFAULT_LLM_KEYRING_USER: &str = "llm-primary";
/// 轻量任务模型在系统钥匙串里的条目名。
pub const DEFAULT_LLM_LIGHT_KEYRING_USER: &str = "llm-light";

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
#[serde(rename_all = "camelCase", from = "LlmConfigWire")]
pub struct LlmConfig {
    pub base_url: String,
    pub model: String,
    /// 钥匙串中存放密钥的服务名 + 账号名，前端永远拿不到明文
    pub keyring_service: String,
    pub keyring_user: String,
    pub temperature: f32,
    pub timeout_secs: u64,
}

/// 反序列化用的中间结构。
///
/// 为什么需要它：`model` / `keyring_user` 与「角色」有关（主模型 vs 轻量模型），
/// 两者的默认值不同。若 `LlmConfig` 直接用容器级 `#[serde(default)]`，
/// 缺失字段会填成 `LlmConfig::default()` 的值，于是配置里只写了 `llmLight` 的部分字段时，
/// 剩下的字段会继承**主模型**的值——轻量模型会去读主模型的钥匙串条目（`llm-primary`）。
///
/// 这里让**缺失的 model / keyring_user 一律是空串**（"未指定"），
/// 再由 `Settings::normalize()` 按角色补齐；
/// 同时 `LlmConfig::default()` 保持返回主模型的可用值，可以单独使用。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct LlmConfigWire {
    base_url: String,
    model: String,
    keyring_service: String,
    keyring_user: String,
    temperature: f32,
    timeout_secs: u64,
}

impl Default for LlmConfigWire {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_LLM_BASE_URL.to_string(),
            model: String::new(),
            keyring_service: DEFAULT_KEYRING_SERVICE.to_string(),
            keyring_user: String::new(),
            temperature: 0.7,
            timeout_secs: 300,
        }
    }
}

impl From<LlmConfigWire> for LlmConfig {
    fn from(w: LlmConfigWire) -> Self {
        Self {
            base_url: w.base_url,
            model: w.model,
            keyring_service: w.keyring_service,
            keyring_user: w.keyring_user,
            temperature: w.temperature,
            timeout_secs: w.timeout_secs,
        }
    }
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
            llm: LlmConfig {
                model: DEFAULT_LLM_MODEL.to_string(),
                keyring_user: DEFAULT_LLM_KEYRING_USER.to_string(),
                ..LlmConfig::default()
            },
            // 轻量模型用于评论打标/摘要：小模型 + **独立的钥匙串条目**。
            // 密钥条目必须分开（keyring_user 不同）；
            // endpoint 可以与主模型共用——本项目默认就指向同一台 Ollama。
            llm_light: LlmConfig {
                model: DEFAULT_LLM_LIGHT_MODEL.to_string(),
                keyring_user: DEFAULT_LLM_LIGHT_KEYRING_USER.to_string(),
                ..LlmConfig::default()
            },
            show_reasoning: false,
            max_tokens_per_article: 4096,
            max_calls_per_day: 200,
            fetch_interval_secs: MIN_FETCH_INTERVAL_SECS,
            schedule: ScheduleConfig::default(),
        }
    }
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_LLM_BASE_URL.to_string(),
            // 默认给**主模型**的值：`LlmConfig::default()` 要能单独用。
            // 「部分 llmLight 不继承主模型」由 LlmConfigWire 保证（反序列化缺失 → 空串）。
            model: DEFAULT_LLM_MODEL.to_string(),
            keyring_service: DEFAULT_KEYRING_SERVICE.to_string(),
            keyring_user: DEFAULT_LLM_KEYRING_USER.to_string(),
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

/// 采集请求的最小间隔（秒）。低于此值就是对源站无限速抓取。
pub const MIN_FETCH_INTERVAL_SECS: u64 = 2;
/// 单篇文章 token 上限的最小值。
pub const MIN_TOKENS_PER_ARTICLE: u32 = 512;
/// 单日调用次数上限的最小值。0 意味着一次都调不了。
pub const MIN_CALLS_PER_DAY: u32 = 1;
/// 请求超时（秒）的最小值。0 会让每次请求立刻超时。
pub const MIN_TIMEOUT_SECS: u64 = 10;
/// 采样温度的合法区间。超出此区间的值会被模型服务拒绝。
pub const TEMPERATURE_RANGE: (f32, f32) = (0.0, 2.0);

impl Settings {
    /// 把越界字段拉回合法范围。
    ///
    /// - `fetch_interval_secs` 不得小于 2 秒：采集器按这个间隔节流，设成 0 是无限速抓取源站。
    /// - `max_tokens_per_article` 不得过小：低于 512 会让长文根本写不完。
    /// - `max_calls_per_day` 不得为 0：否则采集器一次都调不了。
    /// - `timeout_secs` 不得为 0：本地大模型冷启动慢，设成 0 会让每次请求立刻超时。
    /// - `temperature` 必须落在 0.0..=2.0：超出区间的值会被模型服务拒绝。
    pub fn normalize(&mut self) {
        if self.fetch_interval_secs < MIN_FETCH_INTERVAL_SECS {
            self.fetch_interval_secs = MIN_FETCH_INTERVAL_SECS;
        }
        if self.max_tokens_per_article < MIN_TOKENS_PER_ARTICLE {
            self.max_tokens_per_article = MIN_TOKENS_PER_ARTICLE;
        }
        if self.max_calls_per_day < MIN_CALLS_PER_DAY {
            self.max_calls_per_day = MIN_CALLS_PER_DAY;
        }
        if self.llm.timeout_secs < MIN_TIMEOUT_SECS {
            self.llm.timeout_secs = MIN_TIMEOUT_SECS;
        }
        if self.llm_light.timeout_secs < MIN_TIMEOUT_SECS {
            self.llm_light.timeout_secs = MIN_TIMEOUT_SECS;
        }
        let (lo, hi) = TEMPERATURE_RANGE;
        self.llm.temperature = self.llm.temperature.clamp(lo, hi);
        self.llm_light.temperature = self.llm_light.temperature.clamp(lo, hi);
        // 角色相关字段的回落：空串 = 未指定。
        // 配置文件里只写了部分字段时，不能让轻量模型继承主模型的模型名/钥匙串条目。
        if self.llm.model.trim().is_empty() {
            self.llm.model = DEFAULT_LLM_MODEL.to_string();
        }
        if self.llm.keyring_user.trim().is_empty() {
            self.llm.keyring_user = DEFAULT_LLM_KEYRING_USER.to_string();
        }
        if self.llm_light.model.trim().is_empty() {
            self.llm_light.model = DEFAULT_LLM_LIGHT_MODEL.to_string();
        }
        if self.llm_light.keyring_user.trim().is_empty() {
            self.llm_light.keyring_user = DEFAULT_LLM_LIGHT_KEYRING_USER.to_string();
        }
    }
}

/// 设置文件读写。文件缺失或损坏时回落到默认值，不让应用起不来。
#[derive(Clone)]
pub struct SettingsStore {
    path: PathBuf,
}

/// 把 IO 错误翻成中文。
///
/// `std::io::Error` 的 `Display` 全是英文——"Access is denied"、
/// "No space left on device"、"The system cannot find the path specified"。
/// `save()` 的返回值会经 `state.save_settings()` **原样**进界面，
/// 英文会直接糊在用户脸上。
///
/// **按 `ErrorKind` 分档**给中文：光说「保存失败」用户没法处理，
/// 得让他知道是权限问题还是磁盘满了。
/// 原始错误（含路径、错误码）只进 `tracing::warn!`。
///
/// **级别是 `warn!` 不是 `debug!`**：`lib.rs` 的 subscriber 钉在
/// `Level::INFO`，`debug!` 的事件**一行都出不来**——
/// 那句「只进日志」就成了一句假话：写盘失败的英文原因在 release 版里
/// **无处可查**（`lib.rs` 那条注释还写着「日志只在 dev 模式可见」，
/// 落盘日志要等 S9）。
///
/// **`pub(crate)`**：导出 `.md` 文件那条路径（`commands/rewrite.rs`）也要用
/// 同一套「哪几种原因对应哪句中文」的映射——裸的 `std::io::Error`
/// 打印出来是英文，用户看不懂。**函数体是契约，不许改**：
/// 改了它，设置读写那条路径上的文案也跟着变。
/// **这里的「不许改」指的是那句 `ErrorKind` → 中文的映射**，
/// 返回给用户的中文字符串必须**逐字不变**；
/// **改日志级别不改映射**——两者是分开的。
pub(crate) fn io_error(action: &str, e: &std::io::Error) -> String {
    tracing::warn!(error = %e, "{}", action);
    let reason = match e.kind() {
        std::io::ErrorKind::PermissionDenied => "没有权限",
        std::io::ErrorKind::NotFound => "路径不存在",
        std::io::ErrorKind::AlreadyExists => "路径已存在",
        std::io::ErrorKind::StorageFull => "磁盘空间不足",
        std::io::ErrorKind::InvalidData => "数据格式不对",
        _ => "系统错误",
    };
    format!("{action}: {reason}")
}

impl SettingsStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// 读设置。文件不存在 → 默认值；读不动或解析失败 → 默认值 + 一条 warn 日志。
    ///
    /// 解析失败必须留痕：某个字段类型写错会让整份配置归零，
    /// 用户改了设置却不知道它没生效，是最难排查的一类问题。
    pub fn load(&self) -> Settings {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
            Err(e) => {
                tracing::warn!("读取设置文件失败 ({}): {e}", self.path.display());
                return Settings::default();
            }
        };
        let mut settings = match serde_json::from_str::<Settings>(&text) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("设置文件解析失败 ({}): {e}", self.path.display());
                Settings::default()
            }
        };
        settings.normalize();
        settings
    }

    /// 写设置。**原子替换**：先写同目录临时文件，再 rename 覆盖。
    ///
    /// 直接 `fs::write` 是原地截断写，进程在截断与写完之间崩溃会留下空文件，
    /// 下次启动整份配置归零。
    ///
    /// 返回**实际写盘的内容**（已归一化）——调用方必须用返回值更新内存状态，
    /// 否则内存里留的是归一化前的旧值（例如采集间隔 0），与磁盘不一致。
    pub fn save(&self, settings: &Settings) -> Result<Settings, String> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| io_error(&format!("创建设置目录失败 ({})", parent.display()), &e))?;
        }
        let mut normalized = settings.clone();
        normalized.normalize();
        let text = serde_json::to_string_pretty(&normalized).map_err(|e| {
            tracing::warn!(error = %e, "序列化设置失败");
            "序列化设置失败: 设置内容格式不对".to_string()
        })?;
        cleanup_stale_tmp_files(&self.path, STALE_TMP_MAX_AGE);
        let tmp = unique_tmp_path(&self.path);
        std::fs::write(&tmp, text)
            .map_err(|e| io_error(&format!("写入临时设置文件失败 ({})", tmp.display()), &e))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            io_error(&format!("替换设置文件失败 ({})", self.path.display()), &e)
        })?;
        Ok(normalized)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// 崩溃残留的临时设置文件的回收阈值：1 小时。
///
/// 小于它的临时文件可能是别的进程正在写的，不能删。
const STALE_TMP_MAX_AGE: Duration = Duration::from_secs(3600);

/// 清理上次崩溃残留的临时设置文件。
///
/// 正常路径下 `save` 会 `remove_file` 掉自己的临时文件；
/// 但进程被强杀/断电时临时文件会残留，而唯一命名让残留只增不减。
///
/// 只删「同目录 +（名字含 `.tmp.` **或**是旧版固定临时名 `{stem}.tmp`）+ 修改时间早于 `max_age`」的，
/// 避免误删其它进程正在写的临时文件。
///
/// `max_age` 以参数注入：生产传 1 小时，测试传 0（秒），
/// 这样测试不必改文件 mtime，也不用引入 `filetime` 之类的依赖。
fn cleanup_stale_tmp_files(path: &Path, max_age: Duration) {
    let Some(dir) = path.parent() else { return };
    if dir.as_os_str().is_empty() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    // 系统时钟异常（早于 UNIX 纪元）时 checked_sub 返回 None —— 宁可不清理，也不能误删。
    let Some(cutoff) = std::time::SystemTime::now().checked_sub(max_age) else {
        return;
    };
    // 老版本（唯一命名改造之前）用的是固定临时名 `{stem}.tmp`，没有 `.tmp.` 后缀。
    // 它同样可能是崩溃残留，一并回收——但用精确相等判断，不放宽成 contains(".tmp")。
    let legacy_tmp_name = path
        .file_name()
        .map(|s| format!("{}.tmp", s.to_string_lossy()))
        .unwrap_or_default();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name != legacy_tmp_name && !name.contains(".tmp.") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else { continue };
        if modified < cutoff {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// 临时文件名的进程内计数器。与 pid + 纳秒时间戳一起保证临时文件名唯一——
/// 固定文件名在并发保存时会互相踩（后写的截断先写的，先写的 rename 走的是后写的内容）。
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_tmp_path(path: &Path) -> PathBuf {
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stem = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "settings".to_string());
    path.with_file_name(format!("{stem}.tmp.{}.{nanos}.{seq}", std::process::id()))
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

    /// 采集间隔不得被写成 0（等于无限速抓取源站）。
    #[test]
    fn fetch_interval_is_clamped_to_minimum() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let store = SettingsStore::new(dir.path().join("settings.json"));
        let s = Settings {
            fetch_interval_secs: 0,
            ..Default::default()
        };
        store.save(&s).expect("保存设置");
        let loaded = store.load();
        assert_eq!(
            loaded.fetch_interval_secs, MIN_FETCH_INTERVAL_SECS,
            "保存时越界值应被夹到最小间隔"
        );

        // 直接手改文件写 0，读回来也必须被夹住。
        let path = store.path().to_path_buf();
        std::fs::write(&path, r#"{"fetchIntervalSecs":0}"#).expect("手写配置");
        let loaded = store.load();
        assert_eq!(
            loaded.fetch_interval_secs, MIN_FETCH_INTERVAL_SECS,
            "读取时越界值也必须被夹住"
        );
    }

    /// 轻量模型与主模型必须分开：不同模型名，不同钥匙串条目。
    #[test]
    fn llm_light_is_separate_from_main_model() {
        let s = Settings::default();
        assert_eq!(s.llm.model, DEFAULT_LLM_MODEL);
        assert_eq!(s.llm_light.model, DEFAULT_LLM_LIGHT_MODEL);
        assert_ne!(s.llm.keyring_user, s.llm_light.keyring_user);
        assert_eq!(s.llm.keyring_user, DEFAULT_LLM_KEYRING_USER);
        assert_eq!(s.llm_light.keyring_user, DEFAULT_LLM_LIGHT_KEYRING_USER);
    }

    /// 配置文件里只写了 llmLight 的部分字段时，剩下的字段**不能**继承主模型的值——
    /// 尤其 keyring_user：继承成 "llm-primary" 会让轻量模型去读主模型的钥匙串条目。
    #[test]
    fn partial_llm_light_object_does_not_inherit_primary_defaults() {
        let s: Settings = serde_json::from_str(r#"{"llmLight":{"model":"x"}}"#).expect("解析");
        let mut s = s;
        s.normalize();
        assert_eq!(s.llm_light.keyring_user, DEFAULT_LLM_LIGHT_KEYRING_USER);
        assert_eq!(s.llm_light.model, "x", "显式指定的值应保留");
        assert_eq!(s.llm.keyring_user, DEFAULT_LLM_KEYRING_USER);
        assert_eq!(s.llm.model, DEFAULT_LLM_MODEL);
    }

    /// 整个 llmLight 对象缺失时，走 Settings::default() 的值。
    #[test]
    fn missing_llm_light_object_uses_light_defaults() {
        let s: Settings = serde_json::from_str("{}").expect("解析");
        assert_eq!(s.llm_light.keyring_user, DEFAULT_LLM_LIGHT_KEYRING_USER);
        assert_eq!(s.llm_light.model, DEFAULT_LLM_LIGHT_MODEL);
    }

    /// `LlmConfig::default()` 要能**单独使用**——model 与 keyring_user 都不能是空串。
    /// 空串只在反序列化「未指定」时出现。
    #[test]
    fn llm_config_default_is_directly_usable() {
        let c = LlmConfig::default();
        assert_eq!(c.model, DEFAULT_LLM_MODEL);
        assert_eq!(c.keyring_user, DEFAULT_LLM_KEYRING_USER);
        assert!(!c.model.is_empty());
        assert!(!c.keyring_user.is_empty());
    }

    /// 崩溃残留的临时文件会被回收。
    ///
    /// 阈值以参数注入：生产调用传 1 小时，测试传 0（秒）。
    /// 这样测试不必改文件 mtime，也不用引入 `filetime` 之类的依赖。
    #[test]
    fn stale_tmp_files_are_cleaned_up_on_save() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("settings.json");
        let store = SettingsStore::new(path.clone());
        // 造一个"很久以前"残留的临时文件（阈值取 0，任何残留都算过期）。
        let stale = dir.path().join("settings.json.tmp.999.1.0");
        std::fs::write(&stale, "{}").expect("写残留文件");
        cleanup_stale_tmp_files(&path, std::time::Duration::from_secs(0));
        assert!(!stale.exists(), "过期残留的临时文件应被清理");
        // 正常保存路径不受影响：不会误删自己的临时文件，落盘后也不留残留。
        store.save(&Settings::default()).expect("保存设置");
        assert!(path.exists(), "保存应成功");
    }

    /// 旧版本（唯一命名改造之前）的固定临时名 `settings.json.tmp` 同样是崩溃残留，
    /// 也必须被回收——它没有 `.tmp.` 后缀，只靠 contains(".tmp.") 匹配不到。
    #[test]
    fn legacy_fixed_name_tmp_file_is_cleaned_up() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("settings.json");
        // 老版本写盘时用的固定临时名（无 `.tmp.` 后缀）。
        let legacy = dir.path().join("settings.json.tmp");
        std::fs::write(&legacy, "{}").expect("写旧版残留文件");
        cleanup_stale_tmp_files(&path, std::time::Duration::from_secs(0));
        assert!(!legacy.exists(), "旧版固定名残留的临时文件应被清理");
    }

    /// 未过期的临时文件**不能**被删——它可能是另一个进程正在写的。
    ///
    /// 现有三个相关测试全部用 `max_age = 0`（删光），也就是说：
    /// 把年龄判断整段删掉，所有测试依然全绿，而生产行为退化成
    /// 「每次保存都删掉同目录所有 `.tmp.` 文件」，包括别人正在写的那个。
    #[test]
    fn fresh_tmp_files_are_kept() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("settings.json");
        let fresh = dir.path().join("settings.json.tmp.123.1.0");
        std::fs::write(&fresh, "{}").expect("写临时文件");
        cleanup_stale_tmp_files(&path, std::time::Duration::from_secs(3600));
        assert!(
            fresh.exists(),
            "未过期的临时文件可能是别的进程正在写的，不能删"
        );
    }

    /// 原子写：保存后不留临时文件，且内容是完整的一份 JSON。
    #[test]
    fn save_is_atomic_and_leaves_no_tmp_file() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("settings.json");
        let store = SettingsStore::new(path.clone());
        store.save(&Settings::default()).expect("保存设置");

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .expect("读目录")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "不应留下临时文件，实际: {leftovers:?}");

        let text = std::fs::read_to_string(&path).expect("读回设置文件");
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("应是完整 JSON");
        assert!(parsed.get("llm").is_some(), "落盘内容应完整，实际: {text}");
    }

    /// 单个字段类型写错不应让整份配置静默归零——文件保持原样，
    /// 读回时退回默认值并留下 warn 日志（这里只断言行为，不抓日志）。
    #[test]
    fn bad_single_field_falls_back_to_defaults_without_data_loss() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("settings.json");
        let store = SettingsStore::new(path.clone());
        let mut s = Settings::default();
        s.llm.model = "m1".to_string();
        store.save(&s).expect("保存设置");

        // 模拟用户手改出一个类型错误的字段。
        let text = std::fs::read_to_string(&path).expect("读设置");
        let broken = text.replace("\"maxTokensPerArticle\": 4096", "\"maxTokensPerArticle\": \"oops\"");
        std::fs::write(&path, broken).expect("写坏字段");

        let loaded = store.load();
        assert_eq!(loaded.llm.model, "qwen3:14b", "解析失败应整体退回默认值");
        // 坏文件不被自动改写，用户还能手工修复。
        let after = std::fs::read_to_string(&path).expect("读设置");
        assert!(after.contains("oops"), "不应擅自改写用户的配置文件");
    }

    /// `normalize()` 的文档承诺"把越界字段拉回合法范围"——
    /// 每个被承诺的字段都要真的被夹住。
    #[test]
    fn normalize_clamps_every_out_of_range_field() {
        let mut s = Settings {
            fetch_interval_secs: 0,
            max_tokens_per_article: 0,
            max_calls_per_day: 0,
            ..Default::default()
        };
        s.llm.timeout_secs = 0;
        s.llm_light.timeout_secs = 0;
        s.llm.temperature = 5.0;
        s.llm_light.temperature = -1.0;
        s.normalize();
        assert_eq!(s.fetch_interval_secs, MIN_FETCH_INTERVAL_SECS);
        assert_eq!(s.max_tokens_per_article, MIN_TOKENS_PER_ARTICLE);
        assert_eq!(s.max_calls_per_day, MIN_CALLS_PER_DAY);
        assert_eq!(s.llm.timeout_secs, MIN_TIMEOUT_SECS);
        assert_eq!(s.llm_light.timeout_secs, MIN_TIMEOUT_SECS);
        assert_eq!(s.llm.temperature, 2.0);
        assert_eq!(s.llm_light.temperature, 0.0);
    }

    /// `save()` 必须返回**实际写盘的那份**（已归一化），
    /// 否则调用方手里的内存状态与磁盘不一致（界面显示 0、实际生效 2）。
    #[test]
    fn save_returns_the_normalized_content_it_wrote() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let store = SettingsStore::new(dir.path().join("settings.json"));
        let s = Settings {
            fetch_interval_secs: 0,
            ..Default::default()
        };
        let written = store.save(&s).expect("保存设置");
        assert_eq!(written.fetch_interval_secs, MIN_FETCH_INTERVAL_SECS);
        // 磁盘上的内容必须与返回值一致
        let loaded = store.load();
        assert_eq!(loaded.fetch_interval_secs, MIN_FETCH_INTERVAL_SECS);
        assert_eq!(loaded, written, "返回值必须与磁盘内容一致");
    }

    /// `Settings` 的序列化键集是**钉死的**：只允许出现下面这 7 个键。
    ///
    /// 守的是头号硬约束：API Key 只能进系统钥匙串，绝不能落到前端或配置文件。
    /// 若有人往 `Settings` 里加 `pub api_key: String`，这条会红——
    /// 否则它会被 `get_settings` 原样送到前端，并被 `save` 明文写进 settings.json，
    /// 而现有测试**全部不会红**。
    #[test]
    fn settings_serialized_keys_are_exactly_the_allowed_set() {
        let v = serde_json::to_value(Settings::default()).expect("序列化");
        let obj = v.as_object().expect("应是对象");
        let mut keys: Vec<&str> = obj.keys().map(|k| k.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "fetchIntervalSecs",
                "llm",
                "llmLight",
                "maxCallsPerDay",
                "maxTokensPerArticle",
                "schedule",
                "showReasoning",
            ],
            "Settings 的字段集被改动：新增字段必须先确认它不是明文密钥"
        );

        // 嵌套的 LlmConfig 同样钉死：只能有钥匙串**引用名**，不能有明文密钥。
        let llm = v.get("llm").expect("llm 字段");
        let lobj = llm.as_object().expect("llm 应是对象");
        let mut lkeys: Vec<&str> = lobj.keys().map(|k| k.as_str()).collect();
        lkeys.sort_unstable();
        assert_eq!(
            lkeys,
            [
                "baseUrl",
                "keyringService",
                "keyringUser",
                "model",
                "temperature",
                "timeoutSecs",
            ],
            "LlmConfig 只能有钥匙串引用名，不能有明文密钥"
        );
    }

    /// 写不进设置目录时，报错必须是**中文**，且不能带英文原文。
    ///
    /// 造法：拿一个**文件**当父目录——`create_dir_all` 必然失败，
    /// 于是 `save()` 走的是真实失败分支（不是 mock）。
    ///
    /// 断言两件事：
    /// 1. 文案里说清了「是哪个动作」；
    /// 2. 文案里**没有** `os error` 这类英文原文
    ///    （`std::io::Error` 的 `Display` 会带 "os error 183"）。
    #[test]
    fn save_to_an_unwritable_path_reports_in_chinese() {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"x").expect("写占位文件");
        // 目标路径的父目录是一个**文件** → create_dir_all 必然失败。
        let store = SettingsStore::new(blocker.join("settings.json"));
        let err = store.save(&Settings::default()).expect_err("写不进去应报错");
        assert!(err.contains("目录"), "文案应说清是哪个动作，实际: {err}");
        assert!(!err.contains("os error"), "英文原文不该漏给用户，实际: {err}");
    }
}
