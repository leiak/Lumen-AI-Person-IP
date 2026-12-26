use crate::domain::ip_profile;
use crate::domain::prompt::{self, PromptOptions, PromptPreview};
use crate::domain::prompt_version;
use crate::models::{IpProfile, PromptVersion};
use crate::state::AppState;

/// 列出全部人设。
#[tauri::command]
pub async fn list_ips(state: tauri::State<'_, AppState>) -> Result<Vec<IpProfile>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || ip_profile::list(&pool))
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取人设列表", &e))?
}

/// 读取单个人设。
#[tauri::command]
pub async fn get_ip_profile(
    state: tauri::State<'_, AppState>,
    id: i64,
) -> Result<IpProfile, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || ip_profile::get(&pool, id))
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取人设", &e))?
}

/// 新建或更新人设。返回**落库后**的那份（含 id 与数据库填的时间戳）。
#[tauri::command]
pub async fn save_ip_profile(
    state: tauri::State<'_, AppState>,
    profile: IpProfile,
) -> Result<IpProfile, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || ip_profile::save(&pool, &profile))
        .await
        .map_err(|e| crate::error::blocked_task_failed("保存人设", &e))?
}

/// 预览四段提示词。
///
/// 入参是**前端表单当前状态**——可以还没保存。
/// 这样「改一个字，右侧立刻变」不需要先落盘。
///
/// **同步命令在主线程上跑**（Tauri v2 只有 `async fn` 命令才会被挪到异步运行时）。
/// 这里敢用同步，是因为它是**纯计算**：不碰数据库、不碰文件、不等 IO，
/// 耗时在微秒级，不会卡住 UI。
/// 若将来往这里加慢操作（例如读文件、查库），必须改成
/// `async fn` + `tauri::async_runtime::spawn_blocking`。
#[tauri::command]
pub fn preview_prompt(
    profile: IpProfile,
    directives: Option<String>,
    version: Option<PromptVersion>,
) -> Result<PromptPreview, String> {
    // **版本由前端传进来**：领域层的 `prompt::build` 是**纯函数**，
    // 不碰数据库——这里也不查库。
    //
    // **参数坏了就报错**：静默退回默认值的话，
    // 用户改了版本却看不到任何变化，且没有任何测试会红。
    let spec = match version.as_ref() {
        Some(v) => Some(prompt_version::parse_spec(v.spec.as_deref())?),
        None => None,
    };
    Ok(prompt::build(
        &profile,
        &PromptOptions {
            directives: directives.as_deref(),
            topic: None,
            material_summary: None,
            version_body: version.as_ref().map(|v| v.body.as_str()),
            word_range: spec.as_ref().and_then(|s| s.word_range.as_deref()),
            structure: spec.as_ref().and_then(|s| s.structure.as_deref()),
        },
    ))
}
