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

use crate::commands::article::{BUDGET_USAGE_LABEL, JOB_GENERATE};
use crate::commands::job::{
    self, create_generate_task, emit_terminal_progress, finish_task, write_task_result,
    ProgressSink,
};
use crate::commands::settings::api_key;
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
use std::path::PathBuf;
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

/// 平台版本事件要带的三个值：**两个 id + 平台**。
///
/// **为什么两个 id 要用两种类型**：它们**都是 `i64`**——
/// 位置参数写反了编译器不管，运行期的单测也管不着
/// （单测能验的是「出口函数收到什么就发什么」，
/// 验不到「命令把哪个变量塞进了哪个字段」）。
/// 写成**两个不同的类型**之后，**在拼这个结构的调用点上**写反，
/// **编译期**就过不去了。
///
/// **注意护栏的边界**：编译期只挡住**调用点**写反；
/// 两个 sink 与 `variant_ready_with` **内部**取裸值时
/// （`ids.task_id.0` / `ids.article_id.0`）
/// 又都是 `i64`——那里写反编译器照样不管，
/// **靠 `the_chunk_sink_carries_the_ids_it_was_given`、
/// `the_ready_sink_carries_the_ids_it_was_given` 与
/// `the_ready_payload_carries_the_ids_it_was_given` 三条单测钉住**。
///
/// **写反的后果**：平台版本的分片事件带着**别的文章的 id** 发出去，
/// 前端按 `article_id` 分流，这一版就**被拼到别的文章的卡片上**——
/// 而界面**不报任何错**（那一版看起来还挺正常）。
/// 这种 bug 只在真机上前端才看得出来。
#[derive(Clone, Copy)]
pub(crate) struct VariantIds {
    /// 任务 id。**类型与文章 id 不同**——写不反。
    pub(crate) task_id: TaskId,
    /// 文章 id。**类型与任务 id 不同**——写不反。
    pub(crate) article_id: ArticleId,
    /// 目标平台。
    pub(crate) platform: Platform,
}

/// 任务 id。**只用于 [`VariantIds`]**。
#[derive(Clone, Copy)]
pub(crate) struct TaskId(pub i64);

/// 文章 id。**只用于 [`VariantIds`]**。
#[derive(Clone, Copy)]
pub(crate) struct ArticleId(pub i64);

/// 构造平台改写的**分片出口**。
///
/// **抽成函数是为了能单测**：闭包捕获的 `task_id` / `article_id` / `platform`
/// **写错了编译器不管**——它们只是被 move 进去的三个数。
/// 而写错了的后果是「分片事件带着别的文章的 id」——
/// 前端会把这一版拼到**别的文章**的卡片上（那一版看起来还挺正常）。
///
/// **没有护栏的时候，这个 bug 只在真机上前端才看得出来。**
///
/// **id 收成 [`VariantIds`]**：位置参数写反了编译器不管（两个都是 `i64`），
/// 收成具名结构体、且两个 id **各用一种类型**之后，
/// **在拼这个结构的调用点上**写反在**编译期**就过不去了。
///
/// **注意护栏的边界**：编译期只挡住**调用点**写反；
/// 本函数**内部**取裸值时（`ids.task_id.0` / `ids.article_id.0`）
/// 又都是 `i64`——那里写反编译器照样不管，
/// **靠 `the_chunk_sink_carries_the_ids_it_was_given` 一条单测钉住**。
pub(crate) fn variant_chunk_sink(
    ids: VariantIds,
    emit: impl Fn(VariantChunk) + Send + Sync + 'static,
) -> ChunkSink {
    Arc::new(move |delta: &str| {
        emit(variant_chunk(
            // **这里拆回裸 `i64`**：载荷的形状是**线上契约**
            // （`variant_chunk` 的形参是 `i64`，`tests/stream_contract.rs`
            // 的 fixture 钉着）。新类型只在**命令层内部**用来防写反，
            // 到了载荷边界就必须还原成裸值。
            ids.task_id.0,
            ids.article_id.0,
            ids.platform,
            delta,
            false,
        ));
    })
}

/// 构造平台改写的**回执出口**（连同那条终态分片）。
///
/// **为什么要抽**：跟 [`variant_chunk_sink`] 同一个理由——
/// 三个值手写进闭包，写错了编译器不管。
///
/// **终态分片与回执一起发**：前端两条通道**都按 `article_id` 分流**——
/// 哪一条带错了 id，那一版都会被丢掉。
pub(crate) fn variant_ready_sink(
    ids: VariantIds,
    emit: impl Fn(VariantChunk, VariantReady) + Send + Sync + 'static,
) -> VariantReadySink {
    Arc::new(move |ready: &VariantReady| {
        emit(
            // **拆回裸 `i64`**：理由同 `variant_chunk_sink`——
            // 载荷的形状是线上契约，新类型只管命令层内部。
            variant_chunk(ids.task_id.0, ids.article_id.0, ids.platform, "", true),
            ready.clone(),
        );
    })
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

/// 用 [`VariantIds`] 造完成回执。**纯函数**。
///
/// **为什么要有这一层**：回执载荷里的两个 id **原来是在任务体里
/// 拆回裸 `i64` 再手写的**——两个位置参数都是 `i64`，
/// 写反了编译器不管、单测也管不着，
/// 而前端**两条通道都按 `article_id` 分流**：
/// 回执里的 id 对不上，这一版会被**丢掉**（卡片上什么都没有），
/// 界面**不报任何错**。
///
/// **从 `VariantIds` 取**：`VariantIds` 里那两个 id 各自带着自己的类型，
/// 这里只负责把它们**还原成裸值**（载荷的形状是线上契约）——
/// 写反的那一行由 `the_ready_payload_carries_the_ids_it_was_given` 钉住。
fn variant_ready_with(ids: VariantIds, variant: PlatformVariant) -> VariantReady {
    variant_ready(
        // **这里拆回裸 `i64`**：载荷的形状是线上契约，
        // 新类型只管「这两个 id 别写反」，到了载荷边界就得还原。
        ids.task_id.0,
        ids.article_id.0,
        ids.platform,
        variant,
    )
}

/// 跑平台改写的任务体，**panic 也不丢终态进度**。
///
/// **job 名写死在这里**：改写这条流程的进度事件必须带 `JOB_REWRITE`——
/// 带了 `JOB_GENERATE` 的话，前端按 job 名分流，改写界面**收不到**这条终态，
/// 进度条会永远转圈（而且这条终态会被整篇生成的处理器误收）。
///
/// **为什么单独包一层**：调用点只有一个 job 名可写，写错编译器不管；
/// 包一层之后，**调用点没有 job 名参数可写错**。
async fn run_rewrite_guarded(
    pool: DbPool,
    task_id: i64,
    body: impl std::future::Future<Output = ()> + Send + 'static,
    sink: ProgressSink,
) {
    job::run_guarded(pool, JOB_REWRITE, task_id, body, sink).await;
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

    // **快照**：写回前要拿它比——这十几秒里用户若又保存了草稿，
    // 写回去的版本就是**旧正文改出来的**。
    let snapshot = article::ArticleSnapshot {
        title: article.title.clone(),
        content_md: article.content_md.clone(),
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
        // **两个 id 用两种类型**：写反了编译器就报错——
        // 位置参数写反编译器不管，而写反的后果是
        // 「这一版被拼到别的文章的卡片上」，界面不报任何错。
        //
        // **在边界上就转成新类型**（不是等拼 `VariantIds` 时才转）：
        // 转完这两个变量**各自带着自己的类型**，
        // 后面谁想把它们对调——编译器当场就报错。
        // （写成 `TaskId(article_id)` 那种**当场包一层**的写法不行：
        // 包进去的仍然是裸 `i64`，编译器照样放行。）
        let task_id = TaskId(task_id);
        let article_id = ArticleId(article_id);
        let ids = VariantIds {
            task_id,
            article_id,
            platform,
        };
        // **分片出口抽成了函数**：闭包捕获的 id 写错了编译器不管，
        // 抽出来才能单测（见 `variant_chunk_sink` 的注释）。
        let chunk_sink: ChunkSink = variant_chunk_sink(ids, {
            let emit_app2 = app.clone();
            move |chunk: VariantChunk| {
                let _ = emit_app2.emit(VARIANT_EVENT, chunk);
            }
        });
        let ready_sink: VariantReadySink = variant_ready_sink(ids, {
            let emit_app3 = app.clone();
            move |chunk: VariantChunk, ready: VariantReady| {
                let _ = emit_app3.emit(VARIANT_EVENT, chunk);
                let _ = emit_app3.emit(VARIANT_READY_EVENT, ready);
            }
        });
        // 同一个出口克隆一份给守卫用（`ProgressSink` 是 `Arc`，克隆的是指针）。
        let panic_sink = sink.clone();
        let body_pool = work_pool.clone();
        let body_sink = sink.clone();
        run_rewrite_guarded(
            work_pool,
            // **拆回裸 `i64`**：任务体那层的形参是 `i64`，
            // 新类型只管「这两个 id 别写反」，不扩散到别处。
            task_id.0,
            async move {
                let outcome = run_rewrite_job(
                    RewriteInput {
                        pool: body_pool,
                        generator,
                        req,
                        ids,
                        snapshot,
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

/// 保存对话框的结果 → 要写的路径。
///
/// **取消不是错误**：`None` → `Ok(None)`。
/// 界面据此用一句**中性**提示收场，而不是弹一条红色的「导出失败」。
fn picked_path(picked: Option<tauri_plugin_dialog::FilePath>) -> Result<Option<PathBuf>, String> {
    match picked {
        // **用户取消了保存对话框**：这不是错误。
        None => Ok(None),
        Some(p) => p.into_path().map(Some).map_err(|e| {
            // **英文原文只进日志**：用户看到的是中文，细节留给 `tracing`。
            //
            // **级别是 `warn!` 不是 `debug!`**：`lib.rs` 的 subscriber 钉在
            // `Level::INFO`，`debug!` 的事件**一行都出不来**——
            // 那句「细节留在日志里」就成了一句假话。
            // 这条路径是真正的异常（保存位置解析不了），值得 `warn`。
            tracing::warn!(error = %e, "解析保存位置失败");
            "无法解析保存位置".to_string()
        }),
    }
}

/// 导出某个平台的版本为 `.md` 文件。
///
/// **弹保存对话框让用户选位置**——不弹框直接往固定目录写，
/// 用户找不到文件，也不敢让程序替他们决定往哪儿写。
///
/// **返回写成功的绝对路径**。
///
/// **界面不回显它**：Windows 的路径里有盘符冒号（`D:\…`），
/// 那是路径不是标点，但成功提示的口径是「不用半角冒号」——
/// 弹一句「已导出 Markdown 文件」就够，位置保存对话框已经说过了。
///
/// **`Ok(None)` 是「用户取消了保存对话框」，不是错误**：
/// 取消是正常操作，弹一条红色的「导出失败」会让用户以为出了故障。
#[tauri::command]
pub async fn export_article<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    article_id: i64,
    platform: Platform,
) -> Result<Option<String>, String> {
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
        .map_err(|_| "保存对话框没有返回结果".to_string())?;
    // **取消不是错误**：返回 `None`，界面用中性提示收场。
    let Some(path) = picked_path(picked)? else {
        return Ok(None);
    };

    let md = rewrite::to_markdown(&variant);
    // **用 `io_error` 把系统原因映射成中文**：裸的 `std::io::Error`
    // 打印出来是英文（"Access is denied"），用户看不懂。
    //
    // **写文件是阻塞调用**：整体挪进 `spawn_blocking`，
    // 别让它占着异步 worker 的线程。
    let write_path = path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        std::fs::write(&write_path, md.as_bytes()).map_err(|e| io_error("写入文件失败", &e))
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("写入文件", &e))??;
    Ok(Some(path.to_string_lossy().to_string()))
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
    //
    // **级别是 `warn!` 不是 `debug!`**：`lib.rs` 的 subscriber 钉在
    // `Level::INFO`，`debug!` 的事件**一行都出不来**——
    // 那句「细节留在日志里」就成了一句假话。
    // 这条路径是真正的异常（系统剪贴板打不开、写不进去），值得 `warn`。
    //
    // **开剪贴板与写剪贴板都是阻塞调用**：整体挪进 `spawn_blocking`，
    // 别让它占着异步 worker 的线程。
    tauri::async_runtime::spawn_blocking(move || {
        let mut clipboard = arboard::Clipboard::new().map_err(|e| {
            tracing::warn!(error = %e, "打开系统剪贴板失败");
            "打开系统剪贴板失败".to_string()
        })?;
        clipboard.set_text(text).map_err(|e| {
            tracing::warn!(error = %e, "写入系统剪贴板失败");
            "写入系统剪贴板失败".to_string()
        })
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("复制到剪贴板", &e))?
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
    /// **平台版本事件的三个 id**（任务 id / 文章 id / 平台）。
    ///
    /// **为什么打包成一份**：分片事件与回执载荷**都按 `article_id` 分流**，
    /// 两条通道带的 id 必须**是同一对**。分开放三个字段，
    /// 将来改了一处忘了另一处，两条通道就对不上了——
    /// 而界面**不报任何错**，只是卡片上什么都没有。
    ids: VariantIds,
    /// **改写发起时那篇文章的快照**（写回前拿它比）。
    snapshot: article::ArticleSnapshot,
}

/// 平台改写失败的统一出口：标任务失败 + 发终态进度。
///
/// **所有失败路径都必须走它**：漏掉「发终态进度」的话，界面永远转圈。
///
/// **为什么必须收成一个出口**：失败路径本来有四条（模型报错 / 解析失败 /
/// join 失败 / 落库失败），每条自己写一遍「标失败 + 发终态」的话，
/// 漏一条就有一条路径会让界面**永远转圈**——而那种 bug 只在真出那条
/// 路径时才看得见。收成一个出口之后，**漏发在结构上就不可能发生**。
async fn fail_rewrite(pool: &DbPool, task_id: i64, msg: &str, sink: &ProgressSink) -> String {
    finish_task(
        pool,
        JOB_REWRITE,
        task_id,
        task_run::STATUS_FAILED,
        msg,
        "平台改写失败",
        sink,
    )
    .await;
    msg.to_string()
}

/// 平台改写的任务体。
///
/// **顺序**：落库 → 写任务行 → 发回执 → 发终态进度。
/// 「回执先于终态进度」是前端区分成功与失败的依据。
///
/// **失败路径不许有裸 `?`**：裸 `?` 会绕过 `fail_rewrite`，
/// 于是那条路径**不发终态进度、也不写任务行**——界面永远转圈。
///
/// **因此这里不许出现 `tauri::` 符号**：需要挪到别的线程上跑就用
/// `tokio::task::spawn_blocking`（`commands/job` 里也是这么约定的）。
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
        ids,
        snapshot,
    } = input;
    // **从同一份 `ids` 里取裸值**：分片事件与回执载荷带的 id
    // **必须是同一对**（前端两条通道都按 `article_id` 分流）。
    // 载荷的形参是 `i64`（线上契约），所以到了载荷边界拆回裸值。
    let task_id = ids.task_id.0;
    let article_id = ids.article_id.0;
    let platform = ids.platform;
    // 标记开始执行。**写失败只记日志、不上抛**——
    // 它**不致命**：后面的 `write_task_result` 用的 `task_run::finish`
    // 是无守卫的 UPDATE，任务停在「排队中」也会被写成终态。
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
        Err(e) => return Err(fail_rewrite(&pool, task_id, &e, &sink).await),
    };

    let created_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let variant = match rewrite::parse_variant(&raw, platform, &created_at) {
        Ok(v) => v,
        Err(e) => return Err(fail_rewrite(&pool, task_id, &e, &sink).await),
    };

    // **落库**：版本存在 `article.variants` 那一列里。
    // 存不进去就当失败——界面上的「已生成」必须与库里真的有这版对得上。
    //
    // **join 失败也走 `fail_rewrite`**：原来这里是一个裸 `?`，
    // 它会让整条路径**直接返回**——**绕过**下面那段「标失败 + 发终态进度」。
    // 于是 blocking 线程一崩，任务行就停在 running、界面永远转圈。
    //
    // **用 `tokio::task::spawn_blocking`，不碰 `tauri::`**：任务体与
    // `commands/job` 的约定一致——任务主体刻意只用 `tokio::task::spawn_blocking`，
    // `tauri::async_runtime` 只留给**命令层**（那里才有 Tauri 的运行时）。
    let saved = match tokio::task::spawn_blocking({
        let p = pool.clone();
        let v = variant.clone();
        // **快照按值移进闭包**：`move` 闭包按值捕获，
        // 闭包之后 `snapshot` 不再被用——所以直接 move，不 clone
        // （clone 会多拷一份整篇正文）。
        let s = snapshot;
        move || {
            // **`save_variant` 收的是连接池**（它自己开事务：
            // 「比对」与「写入」要在同一把锁下）。
            article::save_variant(&p, article_id, &v, Some(&s))
        }
    })
    .await
    {
        Ok(r) => r,
        Err(e) => {
            let msg = crate::error::blocked_task_failed("保存平台版本", &e);
            return Err(fail_rewrite(&pool, task_id, &msg, &sink).await);
        }
    };
    if let Err(e) = saved {
        return Err(fail_rewrite(&pool, task_id, &e, &sink).await);
    }

    // **先写任务行，再发回执，最后发终态进度**——与整篇生成同一顺序。
    let task_message = format!(
        "平台版本已生成，{} 版共 {} 字",
        platform::display_name(platform),
        variant.word_count
    );
    let written = write_task_result(&pool, task_id, task_run::STATUS_SUCCESS, &task_message).await;
    ready_sink(&variant_ready_with(ids, variant));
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
    use std::path::PathBuf;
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
    /// 条目格式：`ready` / `progress:<文案>` / `progress-done:<job>:<文案>`。
    ///
    /// **终态那一项要记 job 名**：前端靠 `Progress.job` 把「平台改写」的终态
    /// 与「整篇生成」的终态分开——job 名带错了，改写界面**永远转圈**，
    /// 而日志里只看文案**看不出来**。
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
                l2.push(&format!("progress-done:{}:{}", p.job, p.msg))
            } else {
                l2.push(&format!("progress:{}", p.msg))
            }
        });
        (ready, progress)
    }

    /// 造一个**记录进度结构体**的出口。
    ///
    /// **`sinks()` 那份日志只记文案**；要断言 `job` 与 `done` 这些**字段**，
    /// 就得把结构体本身留下来。
    fn progress_recorder() -> (Arc<Mutex<Vec<Progress>>>, ProgressSink) {
        let seen = Arc::new(Mutex::new(Vec::<Progress>::new()));
        let s = seen.clone();
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            s.lock().expect("锁进度").push(p);
        });
        (seen, sink)
    }

    /// 造一个**记录分片文本**的出口。
    ///
    /// **为什么要单独记**：分片通道（`task://variant`）与进度通道
    /// （`task://progress`）是**两条独立的通道**——
    /// 记进同一份日志就分不出「这条内容走的是哪条通道」了。
    fn chunk_recorder() -> (Arc<Mutex<Vec<String>>>, ChunkSink) {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let s = seen.clone();
        let sink: ChunkSink = Arc::new(move |delta: &str| {
            s.lock().expect("锁分片").push(delta.to_string());
        });
        (seen, sink)
    }

    /// 造一个临时库。
    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    /// 造人设、文章与一条任务，**连同那篇文章的快照**一起返回。
    ///
    /// **为什么把快照一起给**：快照**必须与库里那篇一致**——
    /// 手写一份会与 `seed` 里的标题/正文对不上，
    /// 而对不上就等于**每次改写都被守卫挡掉**（守卫会报「文章已修改」）。
    ///
    /// **`run_rewrite_job` 不会自己建任务行**：没有它的话
    /// `write_task_result` 写不进去，进度文案会变成
    /// 「（任务结果未能写入数据库）」。
    fn seed(pool: &DbPool) -> (i64, i64, article::ArticleSnapshot) {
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
        // **这个 id 不能与 `commands/article.rs` 的 `NEXT_TEST_TASK_ID` 撞号**
        // ——取消标记是进程级全局集合，撞号会让两个用例互相串味。
        let task_id = task_run::start_with_id(&c, 19101, JOB_GENERATE)
            .expect("建任务")
            .id;
        // **快照从库里取**，不手写：手写的会与上面那篇对不上。
        let snapshot = crate::domain::article::snapshot_of(&c, article.id).expect("取快照");
        (article.id, task_id, snapshot)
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
        let (article_id, task_id, snapshot) = seed(&pool);
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::ok("知乎版标题\n\n知乎版正文"));

        run_rewrite_job(
            RewriteInput {
                pool: pool.clone(),
                generator,
                req: fake_request(),
                ids: VariantIds {
                    task_id: TaskId(task_id),
                    article_id: ArticleId(article_id),
                    platform: Platform::Zhihu,
                },
                snapshot,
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

        // **任务行落成 success**，而且带上说明。
        //
        // **为什么这条也要断言**：任务中心读的是任务行，不是版本表——
        // 任务行停在 running 或 failed，用户看到的是「这次改写没成」，
        // 而界面上版本其实已经生成好了。
        let rows = task_run::list(&c, Some(100)).expect("列任务");
        let Some(row) = rows.iter().find(|t| t.id == task_id) else {
            panic!("应有任务行，实际: {rows:?}");
        };
        assert_eq!(
            row.status,
            task_run::STATUS_SUCCESS,
            "任务行应标成成功，实际: {row:?}"
        );
        let task_message = row.message.as_deref().unwrap_or_default();
        assert!(
            task_message.contains("平台版本已生成"),
            "任务行说明应说版本已生成，实际: {task_message}"
        );

        // **回执先于终态进度**。
        let tags = log.tags();
        let ready_at = tags.iter().position(|t| t == "ready");
        let done_at = tags.iter().position(|t| t.starts_with("progress-done:"));
        assert!(
            matches!((ready_at, done_at), (Some(r), Some(d)) if r < d),
            "回执必须先于终态进度（前端靠这个顺序分成功与失败），实际: {tags:?}"
        );

        // **终态进度的 job 名必须是改写那个**：前端按 `p.job` 分流，
        // 带错了的话改写界面**收不到**这条终态——永远转圈。
        let Some(done_tag) = tags.iter().find(|t| t.starts_with("progress-done:")) else {
            panic!("应有终态进度，实际: {tags:?}");
        };
        assert!(
            done_tag.starts_with(&format!("progress-done:{JOB_REWRITE}:")),
            "终态进度的 job 名必须是改写那个，实际: {done_tag}"
        );
    }

    /// **分片通道**：模型输出的内容**原样**送到分片出口。
    ///
    /// **这条断言守着什么**：平台版本的流式片段走的是**独立通道**
    /// （`task://variant`），前端拿它把内容一段段显示在「平台版本」那一栏。
    /// 通道里传错内容（转成空串、截断、拿别的内容顶替）时，
    /// 界面上的平台版本会**一片空白**或者**串稿**——
    /// 而那种问题只有真机上看原文才能发现。
    ///
    /// **为什么不用 `EventLog` 记**：分片与进度是**两条通道**，
    /// 记进同一份日志就分不出「这条内容走的是哪条通道」了。
    #[tokio::test]
    async fn the_model_output_reaches_the_chunk_sink_verbatim() {
        let (_dir, pool) = temp_pool();
        let (article_id, task_id, snapshot) = seed(&pool);
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let (chunks, chunk_sink) = chunk_recorder();
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::ok("知乎版标题\n\n知乎版正文"));

        run_rewrite_job(
            RewriteInput {
                pool: pool.clone(),
                generator,
                req: fake_request(),
                ids: VariantIds {
                    task_id: TaskId(task_id),
                    article_id: ArticleId(article_id),
                    platform: Platform::Zhihu,
                },
                snapshot,
            },
            sink,
            chunk_sink,
            ready_sink,
        )
        .await
        .expect("改写");

        // **分片里就是模型输出的原文**：拼起来与输出一字不差。
        let chunks = chunks.lock().expect("锁分片").clone();
        assert!(!chunks.is_empty(), "分片通道不该是空的，实际: {chunks:?}");
        assert_eq!(
            chunks.concat(),
            "知乎版标题\n\n知乎版正文",
            "分片通道必须收到模型输出的原文（平台版本是**流式**显示的，内容对不上界面就是空的），实际分片: {chunks:?}"
        );
    }

    /// **失败路径**：**不发回执**，但**必须发终态进度**。
    ///
    /// 少了「必须发终态进度」那条，失败路径漏发时**界面会永远转圈**——
    /// 用户看不到任何报错，只看到进度条一直在走。
    #[tokio::test]
    async fn a_failed_rewrite_emits_no_receipt_but_still_a_terminal_progress() {
        let (_dir, pool) = temp_pool();
        let (article_id, task_id, snapshot) = seed(&pool);
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::failing("模型服务返回状态码 400"));

        let outcome = run_rewrite_job(
            RewriteInput {
                pool: pool.clone(),
                generator,
                req: fake_request(),
                ids: VariantIds {
                    task_id: TaskId(task_id),
                    article_id: ArticleId(article_id),
                    platform: Platform::Zhihu,
                },
                snapshot,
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

        // **终态进度的 job 名必须是改写那个**：
        // 前端按 `p.job` 分流——带成整篇生成的名字的话，
        // 改写界面**收不到**这条终态（永远转圈），
        // 而整篇生成的处理器反而会收到（污染生成流程）。
        let Some(done_tag) = tags.iter().find(|t| t.starts_with("progress-done:")) else {
            panic!("应有终态进度，实际: {tags:?}");
        };
        assert!(
            done_tag.starts_with(&format!("progress-done:{JOB_REWRITE}:")),
            "终态进度的 job 名必须是改写那个，实际: {done_tag}"
        );

        // **失败不该留下版本**：库里存了一版，界面却说失败，两边对不上。
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let variants = article::get_variants(&c, article_id).expect("读版本");
        assert!(variants.is_empty(), "失败不该留下版本，实际: {:?}", variants);
    }

    /// **panic 路径的终态进度也要带改写的 job 名**。
    ///
    /// **测试输出里会看到一行 panic 打印——那是预期的**：
    /// `run_rewrite_guarded` 把 panic 接成 `JoinError` 吞掉，
    /// 测试本身**不该失败**。那一行是 tokio 打印的崩溃现场。
    ///
    /// **为什么这条要紧**：守卫发的终态进度带着 `job` 名，
    /// 前端按 `p.job` 分流。带成整篇生成的名字的话，改写界面**收不到**
    /// 这条终态——**永远转圈**；而整篇生成的处理器反而会收到，
    /// 把一个外来任务 id 记进缓冲，**污染生成流程**。
    ///
    /// **为什么要有这个封装**：调用点只有一个 job 名可写，写错编译器不管。
    /// 包一层之后，**调用点没有 job 名参数可写错**——
    /// 而这条测试正是那个封装的护栏。
    #[tokio::test]
    async fn a_panicking_rewrite_emits_a_terminal_progress_with_the_rewrite_job_name() {
        let (_dir, pool) = temp_pool();
        let (_article_id, task_id, _snapshot) = seed(&pool);
        let (seen, sink) = progress_recorder();

        run_rewrite_guarded(
            pool.clone(),
            task_id,
            async {
                panic!("测试用的崩溃");
            },
            sink,
        )
        .await;

        // **终态进度**：带改写的 job 名、带 done、文案说明是异常中断。
        let seen = seen.lock().expect("锁进度").clone();
        let Some(terminal) = seen.iter().find(|p| p.done) else {
            panic!("应有终态进度，实际: {seen:?}");
        };
        assert_eq!(
            terminal.job, JOB_REWRITE,
            "panic 的终态进度必须带改写的 job 名（带错了改写界面永远转圈）"
        );
        assert!(terminal.done, "终态进度必须带 done");
        assert_eq!(terminal.msg, "任务异常中断", "文案应说明是异常中断");

        // **任务行也要落到 failed**：panic 之后不能停在 running，
        // 否则任务中心里那条任务永远转圈、也没有报错。
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(100)).expect("列任务");
        let Some(row) = rows.iter().find(|t| t.id == task_id) else {
            panic!("应有任务行，实际: {rows:?}");
        };
        assert_eq!(row.status, task_run::STATUS_FAILED, "任务行应标成失败");
    }

    /// **`fail_rewrite` 的契约**：标任务失败 + 发终态进度。
    ///
    /// 四条失败路径（模型报错 / 解析失败 / join 失败 / 落库失败）**全都走它**，
    /// 所以这条测的就是「所有失败路径的共同出口」。
    ///
    /// **少了「发终态进度」那一半**：界面永远转圈——
    /// 而且那条路径只在真出那条故障时才看得见。
    /// **少了「标任务失败」那一半**：任务行停在 running，任务中心没有报错。
    #[tokio::test]
    async fn fail_rewrite_marks_the_task_failed_and_emits_a_terminal_progress() {
        let (_dir, pool) = temp_pool();
        let (_article_id, task_id, _snapshot) = seed(&pool);
        let (seen, sink) = progress_recorder();

        let msg = fail_rewrite(&pool, task_id, "模型服务返回状态码 400", &sink).await;
        assert_eq!(msg, "模型服务返回状态码 400", "返回的应是错误原文");

        // **发了终态进度**，而且带的是**改写那个** job 名。
        let seen = seen.lock().expect("锁进度").clone();
        let Some(terminal) = seen.iter().find(|p| p.done) else {
            panic!("应有终态进度，实际: {seen:?}");
        };
        assert_eq!(terminal.job, JOB_REWRITE, "终态进度的 job 名要是改写那个");
        assert_eq!(
            terminal.msg, "平台改写失败",
            "进度文案不该嵌错误详情（原因只进任务行）"
        );
        assert!(
            !terminal.msg.contains("400"),
            "错误详情只进任务行，进度文案里不该有，实际: {}",
            terminal.msg
        );

        // **任务行落到 failed**，原因写在任务行里（错误文案，半角口径）。
        let c = crate::infra::db::conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(100)).expect("列任务");
        let Some(row) = rows.iter().find(|t| t.id == task_id) else {
            panic!("应有任务行，实际: {rows:?}");
        };
        assert_eq!(row.status, task_run::STATUS_FAILED, "任务行应标成失败");
        let task_message = row.message.as_deref().unwrap_or_default();
        assert!(
            task_message.contains("400"),
            "原因要进任务行，实际: {task_message}"
        );
    }

    /// **出口拿到的 id 原样发出去**。
    ///
    /// **为什么要这条**：闭包捕获的三个数写错了编译器不管，
    /// 而前端**靠 id 分流**——id 错了，那一版会被拼到**别的文章**的卡片上，
    /// 看起来还挺正常，界面不会报任何错。
    ///
    /// **这条守的是哪一段**：出口**拿到什么就发什么**。
    /// 「命令那一步把哪个变量塞进哪个字段」**不在这一条的射程里**——
    /// 那一段由**编译期**（两个 id 各用一种类型）守着
    /// **拼 `VariantIds` 字面量那一步**；
    /// 边界上那次「裸 `i64` → 新类型」的转换**只挡得住两个同时对调**，
    /// 已登记在计划书推迟项表的**缺口 (二)**。
    #[test]
    fn the_chunk_sink_carries_the_ids_it_was_given() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<VariantChunk>::new()));
        let sink = variant_chunk_sink(
            VariantIds {
                task_id: TaskId(11),
                article_id: ArticleId(7),
                platform: Platform::Zhihu,
            },
            {
                let seen = seen.clone();
                move |c: VariantChunk| seen.lock().expect("锁").push(c)
            },
        );

        sink("片段");

        let chunks = seen.lock().expect("锁").clone();
        assert_eq!(chunks.len(), 1, "应该只有一片: {chunks:?}");
        assert_eq!(chunks[0].task_id, 11, "task id 必须是出口拿到的那个");
        assert_eq!(chunks[0].article_id, 7, "文章 id 必须是出口拿到的那个");
        assert_eq!(chunks[0].platform, Platform::Zhihu, "平台必须是出口拿到的那个");
        assert_eq!(chunks[0].delta, "片段");
        assert!(!chunks[0].done, "中间的分片不是最后一片");
    }

    /// **出口拿到的 id 原样发出去**。
    ///
    /// **为什么要这条**：前端**两条通道都按 `article_id` 分流**
    /// ——中途分片对不上就丢弃，回执对不上就把这一版丢掉。
    /// id 写错了，界面**不报任何错**，只是卡片上什么都没有。
    ///
    /// **这条守的是哪一段**：出口**拿到什么就发什么**。
    /// 「命令那一步把哪个变量塞进哪个字段」**不在这一条的射程里**——
    /// 那一段由**编译期**（两个 id 各用一种类型）守着
    /// **拼 `VariantIds` 字面量那一步**；
    /// 边界上那次「裸 `i64` → 新类型」的转换**只挡得住两个同时对调**，
    /// 已登记在计划书推迟项表的**缺口 (二)**。
    #[test]
    fn the_ready_sink_carries_the_ids_it_was_given() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(VariantChunk, VariantReady)>::new()));
        let sink = variant_ready_sink(
            VariantIds {
                task_id: TaskId(11),
                article_id: ArticleId(7),
                platform: Platform::Zhihu,
            },
            {
                let seen = seen.clone();
                move |c: VariantChunk, r: VariantReady| seen.lock().expect("锁").push((c, r))
            },
        );

        // **载荷带的是另一对 id 与另一个平台**——
        // 出口若偷偷按自己的 `ids` 重造载荷，下面那几条断言就会红。
        let v = PlatformVariant {
            platform: Platform::Wechat,
            title: "标题".into(),
            content_md: "正文".into(),
            word_count: 2,
            created_at: "2026-12-14 10:00:00".into(),
        };
        sink(&variant_ready(99, 88, Platform::Wechat, v));

        let all = seen.lock().expect("锁").clone();
        assert_eq!(all.len(), 1, "应该只有一次回执: {all:?}");
        let (chunk, ready) = &all[0];
        assert_eq!(chunk.task_id, 11, "终态分片带的是出口拿到的那个");
        assert_eq!(chunk.article_id, 7, "终态分片带的是出口拿到的那个");
        assert_eq!(chunk.platform, Platform::Zhihu, "终态分片带的是出口拿到的那个");
        assert!(chunk.done, "这条是终态分片");
        assert_eq!(ready.task_id, 99, "载荷要原样透传，不许被出口按自己的 ids 改写");
        assert_eq!(ready.article_id, 88, "载荷要原样透传，不许被出口按自己的 ids 改写");
        assert_eq!(ready.platform, Platform::Wechat, "载荷要原样透传，不许被出口按自己的 ids 改写");
        assert_eq!(ready.variant.content_md, "正文", "载荷内容也要原样透传");
    }

    /// **回执载荷里的 id 必须就是出口拿到的那个**。
    ///
    /// **为什么要这条**：回执载荷原来是在任务体里拆成裸 `i64` 手写的，
    /// 写反了编译器不管——而前端**按 `article_id` 分流**，
    /// id 对不上就把这一版丢掉，界面**不报任何错**。
    #[test]
    fn the_ready_payload_carries_the_ids_it_was_given() {
        let ids = VariantIds {
            task_id: TaskId(11),
            article_id: ArticleId(7),
            platform: Platform::Zhihu,
        };
        let v = PlatformVariant {
            platform: Platform::Zhihu,
            title: "标题".into(),
            content_md: "正文".into(),
            word_count: 2,
            created_at: "2026-12-14 10:00:00".into(),
        };

        let r = variant_ready_with(ids, v.clone());

        assert_eq!(r.task_id, 11, "task id 必须是出口拿到的那个");
        assert_eq!(r.article_id, 7, "文章 id 必须是出口拿到的那个");
        assert_eq!(r.platform, Platform::Zhihu, "平台必须是出口拿到的那个");
        assert_eq!(r.variant, v, "版本内容要原样带上");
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
        assert_eq!(r.task_id, 12, "task id 必须如实带上");
        assert_eq!(r.article_id, 7, "文章 id 必须如实带上");
        assert_eq!(r.platform, Platform::Zhihu, "平台必须如实带上");
        let obj = serde_json::to_value(&r).expect("应能序列化");
        assert_eq!(obj.get("platform").unwrap(), "zhihu");
        assert_eq!(
            obj.get("variant").unwrap().get("contentMd").unwrap(),
            "正文"
        );
    }

    /// **用户取消保存对话框不是错误**：返回 `Ok(None)`。
    ///
    /// **为什么这条要钉**：取消被当成错误的话，界面会弹一条红色的
    /// 「导出失败: 没有选择保存位置」——用户以为出了故障。
    #[test]
    fn a_cancelled_save_dialog_is_not_an_error() {
        let out = picked_path(None);
        assert!(
            matches!(out, Ok(None)),
            "取消应返回 Ok(None)，实际: {out:?}"
        );
    }

    /// 选中了路径 → 返回那个路径。
    #[test]
    fn a_picked_path_is_returned() {
        let picked = tauri_plugin_dialog::FilePath::Path(PathBuf::from("D:/导出/公众号版.md"));
        match picked_path(Some(picked)) {
            Ok(Some(p)) => assert_eq!(p.to_string_lossy(), "D:/导出/公众号版.md"),
            other => panic!("应返回选中的那个路径，实际: {other:?}"),
        }
    }

    /// 位置解析不了 → 一句**中文**错误，不许把英文原文透给用户。
    ///
    /// **这一支是可达的**：`FilePath::Url` 的 scheme 不是 `file` 时
    /// （Android 的 `content://` 就是这种），`into_path()` 返回 `Err`。
    #[test]
    fn an_unparsable_picked_path_is_a_chinese_error() {
        // `FilePath` 实现了 `FromStr`：`content://x/y` 的 scheme 长度不为 1
        // → 落到 `Url` 变体 → `into_path()` 解不出来。
        let picked: tauri_plugin_dialog::FilePath = "content://x/y".parse().expect("应能解析成 FilePath");
        match picked_path(Some(picked)) {
            Err(msg) => assert_eq!(msg, "无法解析保存位置"),
            other => panic!("应返回一句中文错误，实际: {other:?}"),
        }
    }
}
