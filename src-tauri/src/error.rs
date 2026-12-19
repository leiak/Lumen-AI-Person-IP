//! 用户可见错误的**统一措辞**。
//!
//! 只放「把底层错误翻译成一句能直接给用户看的中文」这类函数，
//! 不放业务逻辑，也**不碰 Tauri**——`domain/**` 与 `commands/**` 都要用它。

/// 把阻塞任务的错误换成一句中文。
///
/// **底层错误的类型有两种**，但原文都是英文：
/// - `tauri::async_runtime::spawn_blocking(...).await` → `Err(tauri::Error)`，
///   它的 `JoinError` 变体是 `#[error(transparent)]`，`Display` 就是 tokio 那个；
/// - `tokio::task::spawn_blocking(...).await` → `Err(tokio::task::JoinError)`。
///
/// 两者原文都是 `"task 3 panicked with message \"...\""` / `"task join failed"`，
/// 直接插进用户可见文案就是把英文糊到用户脸上。
/// 原始信息只进日志（`tracing::warn!`），用户看到的是「{ctx}的任务失败」。
///
/// **级别是 `warn!` 不是 `debug!`**：`lib.rs` 的 subscriber 钉在
/// `Level::INFO`，`debug!` 的事件**一行都出不来**——
/// 那句「只进日志」就成了一句假话。
///
/// `ctx` 写**动作**（「读取素材列表」），不写主语——
/// 主语由调用方那层补（「读取素材列表的任务失败」）。
///
/// 泛型参数只要求 `Display`——两种错误类型都能传进来。
pub fn blocked_task_failed<E: std::fmt::Display>(ctx: &str, e: &E) -> String {
    tracing::warn!(error = %e, "{}", ctx);
    format!("{ctx}的任务失败")
}
