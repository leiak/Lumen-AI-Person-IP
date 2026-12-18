//! 平台改写的命令层。
//!
//! **四个命令**：
//! - `rewrite_article`：发起改写（后台跑，流式回分片与回执）；
//! - `get_variants`：读已缓存的版本（复用时直接读库，不调模型）；
//! - `export_article`：弹保存对话框，把某个平台的版本写成 `.md` 文件；
//! - `copy_to_clipboard`：把文本复制到系统剪贴板。
//!
//! **为什么单独一条流式通道**：平台版本的流式片段**不能**混进正文那条通道。
//! 正文通道的分片是往编辑框里追加的，平台版本的片段往那儿一跑，
//! 用户正在编辑的正文就被平台的稿子冲掉了。

use crate::commands::article::{
    api_key, create_generate_task, emit_terminal_progress, finish_task, write_task_result,
    BUDGET_USAGE_LABEL, JOB_GENERATE,
};
use crate::commands::job::{self, ProgressSink};
use crate::domain::article;
use crate::domain::ip_profile;
use crate::domain::platform;
use crate::domain::rewrite;
use crate::domain::task_run;
use crate::infra::config::io_error;
use crate::infra::db::DbPool;
use crate::infra::llm::{ChunkSink, LlmRequest, OpenAiCompatClient, TextGenerator};
use crate::models::{Platform, PlatformVariant, Progress, TaskRun, VariantChunk, VariantReady};
use crate::state::AppState;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Runtime, State};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

/// 平台版本的流式分片事件。
pub const VARIANT_EVENT: &str = "task://variant";

/// 平台版本完成的回执事件。
pub const VARIANT_READY_EVENT: &str = "task://variant_ready";

/// 平台改写的 **进度事件 job 名**。
///
/// **与任务行里的 job 名不同**：任务行用 `JOB_GENERATE`
/// （与整篇生成、局部重写**共用同一个每日计数桶**——它们都是模型请求，
/// 用户设的那一个「每日次数」是同一个；这也与 `regenerate_section`
/// 的既有做法一致）。
///
/// **进度事件用独立名字**：前端要靠 `Progress.job` 把两条流程分开。
/// 共用一个名字的话，平台改写的终态进度会落进整篇生成的处理器，
/// 被当成「不是自己那个任务」丢掉——**平台改写失败时界面永远转圈**。
///
/// **两条流程可以同时在跑**：平台改写写的是 `article.variants` 那一列，
/// 不碰正文；整篇生成改的是 `article.content_md`。所以它们**不能共用
/// 同一个 task id 槽位**，必须各有各的。
pub const JOB_REWRITE: &str = "rewrite_article";

/// 完成回执的出口。**做成注入的 sink**：这样「先落库、再发回执」的顺序能测。
pub type VariantReadySink = Arc<dyn Fn(&VariantReady) + Send + Sync>;

/// 构造平台版本的流式分片。**纯函数**：载荷的形状在这里定死。
///
/// 跨语言契约 fixture 断言的就是它（见 `tests/stream_contract.rs`）。
pub fn variant_chunk(
    task_id: i64,
    article_id: i64,
    platform: Platform,
    delta: &str,
    done: bool,
) -> VariantChunk {
    VariantChunk {
        task_id,
        article_id,
        platform,
        delta: delta.to_string(),
        done,
    }
}

/// 构造平台版本的完成回执。**纯函数**。
pub fn variant_ready(
    task_id: i64,
    article_id: i64,
    platform: Platform,
    variant: PlatformVariant,
) -> VariantReady {
    VariantReady {
        task_id,
        article_id,
        platform,
        variant,
    }
}

/// 发起一次平台改写。**立刻返回**任务记录，改写在后台跑。
///
/// **改写依据是库里那篇的正文**，不是编辑框里未保存的草稿——
/// 未保存的草稿随时可能被丢掉，拿它去调模型等于白花钱。
///
/// **命令对运行时泛型**（`R: Runtime`）：这样它能进 Tauri 的 mock runtime
/// 做 IPC 契约测试（`tests/ipc_contract.rs`）——
/// `AppHandle<Wry>` 在 mock runtime 下不是 `CommandArg`，进不了测试。
#[tauri::command]
pub async fn rewrite_article<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    article_id: i64,
    platform: Platform,
) -> Result<TaskRun, String> {
    let pool = state.db().clone();
    let settings = state.settings()?;

    // **先读文章**：文章不存在就直接拒绝，别白建任务、白调模型。
    let article = {
        let p = pool.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let c = crate::infra::db::conn(&p)?;
            article::get(&c, article_id)
        })
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取文章", &e))??
    };

    let profile = {
        let p = pool.clone();
        let ip_id = article.ip_id;
        tauri::async_runtime::spawn_blocking(move || {
            // **`ip_profile::get` 收的是连接池**（`fn get(pool: &DbPool, id: i64)`），
            // 不是连接——传连接过去编译不过。
            ip_profile::get(&p, ip_id)
        })
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取人设", &e))??
    };

    let req = rewrite::build_request(
        &profile,
        &article.title,
        &article.content_md,
        platform,
        &settings.llm.model,
        settings.llm.temperature as f64,
        settings.max_tokens_per_article as i64,
    );

    let generator: Arc<dyn TextGenerator> = Arc::new(OpenAiCompatClient::new(
        settings.llm.base_url.clone(),
        api_key(&settings),
        settings.llm.timeout_secs,
    )?);

    // **闸门 + 建任务记录**：与整篇生成**共用同一个计数桶**
    // （闸门数的是「今天发出去几次模型请求」，改写也是模型请求）。
    //
    // **任务行的 job 名用 `JOB_GENERATE`，进度事件的 job 名用 `JOB_REWRITE`**：
    // 前者决定**配额算进哪个桶**（同一个桶），后者决定**前端把进度发给谁**
    // （两条流程同时在跑，不能混）。见 `JOB_REWRITE` 的注释。
    let task = create_generate_task(
        &pool,
        JOB_GENERATE,
        "创建平台改写任务",
        settings.max_calls_per_day as i64,
        BUDGET_USAGE_LABEL,
    )
    .await?;

    let work_pool = pool.clone();
    let task_id = task.id;
    let emit_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            let _ = emit_app.emit(job::PROGRESS_EVENT, p);
        });
        let emit_app2 = app.clone();
        let chunk_sink: ChunkSink = Arc::new(move |delta: &str| {
            let _ = emit_app2.emit(
                VARIANT_EVENT,
                variant_chunk(task_id, article_id, platform, delta, false),
            );
        });
        let emit_app3 = app.clone();
        let ready_sink: VariantReadySink = Arc::new(move |ready: &VariantReady| {
            let _ = emit_app3.emit(
                VARIANT_EVENT,
                variant_chunk(task_id, article_id, platform, "", true),
            );
            let _ = emit_app3.emit(VARIANT_READY_EVENT, ready.clone());
        });
        // 同一个出口克隆一份给守卫用（`ProgressSink` 是 `Arc`，克隆的是指针）。
        let panic_sink = sink.clone();
        let body_pool = work_pool.clone();
        let body_sink = sink.clone();
        job::run_guarded(
            work_pool,
            JOB_GENERATE,
            task_id,
            async move {
                let outcome = run_rewrite_job(
                    RewriteInput {
                        pool: body_pool,
                        generator,
                        req,
                        article_id,
                        platform,
                        task_id,
                    },
                    body_sink,
                    chunk_sink,
                    ready_sink,
                )
                .await;
                if let Err(e) = outcome {
                    tracing::error!(error = %e, "平台改写失败");
                }
            },
            panic_sink,
        )
        .await;
    });

    Ok(task)
}

/// 读某篇文章已缓存的平台版本。
///
/// **按需生成的另一半**：用户点「生成公众号版」时，前端先调它——
/// 有就直接显示（**不重复调模型**），没有才发起改写。
#[tauri::command]
pub async fn get_variants(
    state: State<'_, AppState>,
    article_id: i64,
) -> Result<Vec<PlatformVariant>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = crate::infra::db::conn(&pool)?;
        article::get_variants(&c, article_id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取平台版本", &e))?
}

/// 导出某个平台的版本为 `.md` 文件。
///
/// **弹保存对话框让用户选位置**——不弹框直接往固定目录写，
/// 用户找不到文件，也不敢让程序替他们决定往哪儿写。
///
/// **返回写成功的绝对路径**（界面要回显给用户）。
#[tauri::command]
pub async fn export_article<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    article_id: i64,
    platform: Platform,
) -> Result<String, String> {
    let pool = state.db().clone();
    let variant = {
        let p = pool.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let c = crate::infra::db::conn(&p)?;
            let variants = article::get_variants(&c, article_id)?;
            variants
                .into_iter()
                .find(|v| v.platform == platform)
                .ok_or_else(|| "这篇文章还没有这个平台的版本".to_string())
        })
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取平台版本", &e))??
    };

    let default_name = format!("{}.md", platform::display_name(platform));

    // **回调式对话框 + oneshot**：
    // 阻塞式的那版（`blocking_save_file`）在主线程上会 panic，
    // 而且会把异步运行时的一个 worker 堵住直到用户选完文件。
    // 回调式的是非阻塞的，等回调时用 oneshot 交接。
    let (tx, rx) = oneshot::channel::<Option<tauri_plugin_dialog::FilePath>>();
    app.dialog()
        .file()
        .add_filter("Markdown", &["md"])
        .set_file_name(default_name)
        .save_file(move |picked| {
            let _ = tx.send(picked);
        });
    let picked = rx
        .await
        .map_err(|_| "保存对话框没有返回结果".to_string())?
        .ok_or_else(|| "没有选择保存位置".to_string())?;
    let path = picked.into_path().map_err(|e| {
        // **英文原文只进日志**：用户看到的是中文，细节留在 `tracing` 里。
        tracing::debug!(error = %e, "解析保存位置失败");
        "无法解析保存位置".to_string()
    })?;

    let md = rewrite::to_markdown(&variant);
    // **用 `io_error` 把系统原因映射成中文**：裸的 `std::io::Error`
    // 打印出来是英文（"Access is denied"），用户看不懂。
    std::fs::write(&path, md.as_bytes()).map_err(|e| io_error("写入文件失败", &e))?;
    Ok(path.to_string_lossy().to_string())
}

/// 把文本复制到系统剪贴板。
///
/// **空文本直接拒绝**：复制一段空白没有任何意义，用户多半是误点了按钮。
#[tauri::command]
pub async fn copy_to_clipboard(text: String) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("要复制的内容不能为空".to_string());
    }
    // **英文原文只进日志**：`arboard` 的错误是英文，
    // 用户看到的是中文，细节留在 `tracing` 里。
    let mut clipboard = arboard::Clipboard::new().map_err(|e| {
        tracing::debug!(error = %e, "打开系统剪贴板失败");
        "打开系统剪贴板失败".to_string()
    })?;
    clipboard.set_text(text).map_err(|e| {
        tracing::debug!(error = %e, "写入系统剪贴板失败");
        "写入系统剪贴板失败".to_string()
    })?;
    Ok(())
}

/// 一次平台改写要用的东西。
///
/// **打包成结构体**：参数一多，函数签名就变成一长串位置参数——
/// 仓库里已有同样的做法（`commands/article.rs` 的 `GenerateInput`）。
/// 这里不打散成位置参数，是为了让**参数个数守在 clippy 的上限之内**
/// （`too_many_arguments` 的阈值是 7）。
struct RewriteInput {
    /// 连接池。
    pool: DbPool,
    /// 文本生成器（生产是模型客户端，单测是假生成器）。
    generator: Arc<dyn TextGenerator>,
    /// 提示词请求（**人设已经在外面组装进提示词了**，这里不再带人设）。
    req: LlmRequest,
    /// 被改写的文章 id。
    article_id: i64,
    /// 改写成哪个平台。
    platform: Platform,
    /// 任务记录 id。
    task_id: i64,
}

/// 平台改写的任务体。
///
/// **顺序**：落库 → 写任务行 → 发回执 → 发终态进度。
/// 「回执先于终态进度」是前端区分成功与失败的依据。
async fn run_rewrite_job(
    input: RewriteInput,
    sink: ProgressSink,
    chunk_sink: ChunkSink,
    ready_sink: VariantReadySink,
) -> Result<(), String> {
    let RewriteInput {
        pool,
        generator,
        req,
        article_id,
        platform,
        task_id,
    } = input;
    // 标记开始执行。**写失败不能吞**：吞了这条任务会一直停在「排队中」。
    if let Err(e) = job::mark_task_running(pool.clone(), task_id).await {
        tracing::error!(error = %e, "标记平台改写任务开始执行失败");
    }
    sink(Progress {
        job: JOB_REWRITE.to_string(),
        task_id,
        pct: 5,
        msg: "正在改写".to_string(),
        done: false,
    });

    let raw = match generator.generate(req, chunk_sink).await {
        Ok(raw) => raw,
        Err(e) => {
            finish_task(
                &pool,
                JOB_REWRITE,
                task_id,
                task_run::STATUS_FAILED,
                &e,
                "平台改写失败",
                &sink,
            )
            .await;
            return Err(e);
        }
    };

    let created_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let variant = match rewrite::parse_variant(&raw, platform, &created_at) {
        Ok(v) => v,
        Err(e) => {
            finish_task(
                &pool,
                JOB_REWRITE,
                task_id,
                task_run::STATUS_FAILED,
                &e,
                "平台改写失败",
                &sink,
            )
            .await;
            return Err(e);
        }
    };

    // **落库**：版本存在 `article.variants` 那一列里。
    // 存不进去就当失败——界面上的「已生成」必须与库里真的有这版对得上。
    let saved = tauri::async_runtime::spawn_blocking({
        let p = pool.clone();
        let v = variant.clone();
        move || {
            // **`save_variant` 收的是连接池**（它自己开事务：
            // 读-改-写必须放进同一条 IMMEDIATE 事务，否则并发改写会丢版本）。
            article::save_variant(&p, article_id, &v)
        }
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("保存平台版本", &e))?;
    if let Err(e) = saved {
        finish_task(
            &pool,
            JOB_REWRITE,
            task_id,
            task_run::STATUS_FAILED,
            &e,
            "平台改写失败",
            &sink,
        )
        .await;
        return Err(e);
    }

    // **先写任务行，再发回执，最后发终态进度**——与整篇生成同一顺序。
    let task_message = format!(
        "平台版本已生成，{} 版共 {} 字",
        platform::display_name(platform),
        variant.word_count
    );
    let written = write_task_result(&pool, task_id, task_run::STATUS_SUCCESS, &task_message).await;
    ready_sink(&variant_ready(task_id, article_id, platform, variant));
    let progress_message = if written {
        "平台版本已生成".to_string()
    } else {
        "平台版本已生成（任务结果未能写入数据库）".to_string()
    };
    emit_terminal_progress(&sink, JOB_REWRITE, task_id, &progress_message);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::models::{Article, IpProfile};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;

    /// **假模型**：不联网；要么吐一段固定文本，要么直接失败。
    struct FakeGenerator {
        /// 成功时返回的整体输出。
        full: String,
        /// 失败时返回这句话（`None` 表示成功）。
        fail: Option<String>,
    }

    impl FakeGenerator {
        fn ok(full: &str) -> Self {
            Self {
                full: full.to_string(),
                fail: None,
            }
        }

        fn failing(msg: &str) -> Self {
            Self {
                full: String::new(),
                fail: Some(msg.to_string()),
            }
        }
    }

    impl TextGenerator for FakeGenerator {
        fn generate(
            &self,
            _req: LlmRequest,
            on_chunk: ChunkSink,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
            Box::pin(async move {
                if let Some(msg) = &self.fail {
                    return Err(msg.clone());
                }
                on_chunk(&self.full);
                Ok(self.full.clone())
            })
        }
    }

    /// 事件日志：把「回执」与「进度」按**发生顺序**记在一起。
    ///
    /// **顺序本身就是被测的东西**：成功时必须**先回执、后终态进度**。
    /// 前端靠这个顺序区分成功与失败（终态进度不带详情）。
    ///
    /// 条目格式：`ready` / `progress:<文案>` / `progress-done:<文案>`。
    #[derive(Clone)]
    struct EventLog {
        entries: Arc<Mutex<Vec<String>>>,
    }

    impl EventLog {
        fn new() -> Self {
            Self {
                entries: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn push(&self, tag: &str) {
            self.entries.lock().expect("锁日志").push(tag.to_string());
        }

        fn tags(&self) -> Vec<String> {
            self.entries.lock().expect("锁日志").clone()
        }
    }

    /// 造一对出口：回执出口与进度出口，**都记进同一份日志**。
    fn sinks(log: &EventLog) -> (VariantReadySink, ProgressSink) {
        let l1 = log.clone();
        let ready: VariantReadySink = Arc::new(move |_r: &VariantReady| l1.push("ready"));
        let l2 = log.clone();
        let progress: ProgressSink = Arc::new(move |p: Progress| {
            if p.done {
                l2.push(&format!("progress-done:{}", p.msg))
            } else {
                l2.push(&format!("progress:{}", p.msg))
            }
        });
        (ready, progress)
    }

    /// 造一个临时库。
    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造人设、文章与任务行，返回 `(文章 id, 任务 id)`。
    ///
    /// **`run_rewrite_job` 不会自己建任务行**：没有它的话
    /// `write_task_result` 写不进去，进度文案会变成
    /// 「（任务结果未能写入数据库）」。
    fn seed(pool: &DbPool) -> (i64, i64) {
        let c = crate::infra::db::conn(pool).expect("取连接");
        let profile = ip_profile::save(
            pool,
            &IpProfile {
                name: "测试".into(),
                domain: "技术".into(),
                persona: "写技术长文的人".into(),
                ..Default::default()
            },
        )
        .expect("建人设");
        let article = article::insert(
            &c,
            &Article {
                ip_id: profile.id,
                title: "原稿标题".into(),
                content_md: "原稿正文".into(),
                ..Default::default()
            },
        )
        .expect("建文章");
        let task_id = task_run::start_with_id(&c, 9101, JOB_GENERATE)
            .expect("建任务")
            .id;
        (article.id, task_id)
    }

    /// 造一条提示词请求。**内容无所谓**：这条路径不真调模型。
    fn fake_request() -> LlmRequest {
        LlmRequest {
            system: "系统段".into(),
            user: "用户段".into(),
            model: "qwen3:14b".into(),
            temperature: 0.7,
            max_tokens: 4096,
        }
    }

    /// **成功路径**：版本真的落库了，且**回执先于终态进度**。
    ///
    /// 两条断言各守一件会咬人的事：
    /// - 「界面说已生成、库里没有」是最坏的那种不一致；
    /// - 回执晚于终态进度的话，前端会在回执到达前就把这次改写判成失败，
    ///   然后把回执丢掉（终态进度不带详情）。
    #[tokio::test]
    async fn a_successful_rewrite_stores_the_variant_and_receipt_precedes_progress() {
        let (_dir, pool) = temp_pool();
        let (article_id, task_id) = seed(&pool);
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::ok("知乎版标题\n\n知乎版正文"));

        run_rewrite_job(
            RewriteInput {
                pool: pool.clone(),
                generator,
                req: fake_request(),
                article_id,
                platform: Platform::Zhihu,
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect("改写");

        // **版本真的落库了**。
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let variants = article::get_variants(&c, article_id).expect("读版本");
        assert_eq!(variants.len(), 1, "库里应有一版，实际: {:?}", variants);
        assert_eq!(variants[0].platform, Platform::Zhihu, "平台要对得上");
        assert_eq!(variants[0].title, "知乎版标题", "标题要对得上");
        assert_eq!(variants[0].content_md, "知乎版正文", "正文要对得上");
        assert!(variants[0].word_count > 0, "字数该算出来");

        // **回执先于终态进度**。
        let tags = log.tags();
        let ready_at = tags
            .iter()
            .position(|t| t == "ready")
            .expect("应有回执");
        let done_at = tags
            .iter()
            .position(|t| t.starts_with("progress-done:"))
            .expect("应有终态进度");
        assert!(
            ready_at < done_at,
            "回执必须先于终态进度（前端靠这个顺序分成功与失败），实际: {tags:?}"
        );
    }

    /// **失败路径**：**不发回执**，但**必须发终态进度**。
    ///
    /// 少了「必须发终态进度」那条，失败路径漏发时**界面会永远转圈**——
    /// 用户看不到任何报错，只看到进度条一直在走。
    #[tokio::test]
    async fn a_failed_rewrite_emits_no_receipt_but_still_a_terminal_progress() {
        let (_dir, pool) = temp_pool();
        let (article_id, task_id) = seed(&pool);
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::failing("模型服务返回状态码 400"));

        let outcome = run_rewrite_job(
            RewriteInput {
                pool: pool.clone(),
                generator,
                req: fake_request(),
                article_id,
                platform: Platform::Zhihu,
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await;

        assert!(outcome.is_err(), "失败路径该报错");
        let tags = log.tags();
        assert!(
            !tags.iter().any(|t| t == "ready"),
            "失败路径不该发回执（回执只表示成功），实际: {tags:?}"
        );
        assert!(
            tags.iter().any(|t| t.starts_with("progress-done:")),
            "失败路径必须发终态进度，否则界面永远转圈，实际: {tags:?}"
        );

        // **失败不该留下版本**：库里存了一版，界面却说失败，两边对不上。
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let variants = article::get_variants(&c, article_id).expect("读版本");
        assert!(variants.is_empty(), "失败不该留下版本，实际: {:?}", variants);
    }

    #[test]
    fn the_variant_chunk_has_the_expected_shape() {
        // **平台用 `Zhihu`**：下面那条变异要靠它抓——
        // 把平台写死成 `Wechat`（看着像那么回事，实际全错），
        // 用 `Wechat` 当期望值就抓不住了。
        let c = variant_chunk(12, 7, Platform::Zhihu, "片段", false);
        assert_eq!(c.task_id, 12);
        assert_eq!(c.article_id, 7);
        assert_eq!(c.platform, Platform::Zhihu);
        assert_eq!(c.delta, "片段");
        assert!(!c.done);
    }

    #[test]
    fn the_variant_chunk_serializes_with_camel_case_keys() {
        let c = variant_chunk(12, 7, Platform::Wechat, "片段", false);
        let v = serde_json::to_value(&c).expect("应能序列化");
        let obj = v.as_object().expect("应是对象");
        let mut keys: Vec<&str> = obj.keys().map(|k| k.as_str()).collect();
        keys.sort();
        assert_eq!(
            keys,
            vec!["articleId", "delta", "done", "platform", "taskId"]
        );
        assert_eq!(obj.get("platform").unwrap(), "wechat");
    }

    #[test]
    fn the_ready_payload_carries_the_whole_variant() {
        let v = PlatformVariant {
            platform: Platform::Zhihu,
            title: "标题".into(),
            content_md: "正文".into(),
            word_count: 2,
            created_at: "2026-12-14 10:00:00".into(),
        };
        let r = variant_ready(12, 7, Platform::Zhihu, v.clone());
        assert_eq!(r.variant, v);
        let obj = serde_json::to_value(&r).expect("应能序列化");
        assert_eq!(obj.get("platform").unwrap(), "zhihu");
        assert_eq!(
            obj.get("variant").unwrap().get("contentMd").unwrap(),
            "正文"
        );
    }
}
