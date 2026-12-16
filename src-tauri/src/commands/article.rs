use tauri::Emitter;

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use crate::commands::job::{self, ProgressSink};
use crate::domain::{
    article as article_store, generate, ip_profile, material as material_store, prompt, qc,
    task_run,
};
use crate::infra::config::{Settings, DEFAULT_KEYRING_SERVICE};
use crate::infra::db::{conn, DbConn, DbPool};
use crate::infra::keyring;
use crate::infra::llm::{ChunkSink, LlmRequest, OpenAiCompatClient, TextGenerator};
use crate::models::{Article, ArticleReady, IpProfile, Progress, StreamChunk, TaskRun};
use crate::state::AppState;

/// 生成任务名。**局部重写也用这个任务名**——
/// 成本闸门数的是「今天发出去几次模型请求」，两种都得算。
pub const JOB_GENERATE: &str = "generate_article";

/// 流式正文事件名。前端靠它边生成边显示。
pub const STREAM_EVENT: &str = "task://stream";

/// 生成完成事件名。载荷是**整篇回执**（文章 + 质检报告）。
pub const READY_EVENT: &str = "task://ready";

/// **已请求取消的任务**（按任务 id 记）。
///
/// **只存在内存里**：进程重启后集合自然清空——这正是我们要的。
/// 取消标记留在数据库里的话，重启之后那些任务会被永远判成「已取消」。
static CANCELLED: OnceLock<Mutex<HashSet<i64>>> = OnceLock::new();

fn cancelled_tasks() -> &'static Mutex<HashSet<i64>> {
    CANCELLED.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 标记一个任务要取消。
fn mark_cancelled(task_id: i64) {
    let mut set = match cancelled_tasks().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    set.insert(task_id);
}

/// 这个任务是不是被要求取消了。
fn is_cancelled(task_id: i64) -> bool {
    match cancelled_tasks().lock() {
        Ok(set) => set.contains(&task_id),
        Err(poisoned) => poisoned.into_inner().contains(&task_id),
    }
}

/// 任务结束时把取消标记清掉——**集合不能只进不出**，
/// 否则跑久了它会一直涨。
fn clear_cancelled(task_id: i64) {
    let mut set = match cancelled_tasks().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    set.remove(&task_id);
}

/// 完成回执的出口：把「生成完了，文章在这儿」交给调用方。
///
/// **为什么做成注入的 sink**：**顺序**是这个出口存在的全部理由。
/// 成功时必须**先发完成回执、再发终态进度**——
/// 终态进度只说「生成完成」/「生成失败」，**不带详情**（严格口径），
/// 前端只能靠「有没有收到回执」判断成败。
/// 要是先发终态进度，前端会在回执到达之前就把这次生成当成失败，
/// 然后把回执丢掉——用户看到的是「失败了」，可文章其实好好地躺在库里。
///
/// 顺序写在这个函数里（而不是命令里），**才能被单测钉住**。
pub type ReadySink = Arc<dyn Fn(&ArticleReady) + Send + Sync>;

/// 这次生成要做的事。
enum Target {
    /// 整篇生成：产出一篇**新**文章。
    NewArticle {
        /// 用了哪条素材（可选）。
        material_id: Option<i64>,
    },
    /// 局部重写：把现有文章的某个区间改写掉，**回填**原文章。
    Section {
        /// 被改写的文章 id。
        article_id: i64,
        /// UTF-16 起点（含）。
        start: usize,
        /// UTF-16 终点（不含）。
        end: usize,
    },
}

/// 一次生成要用的东西。
///
/// **打包成结构体**：仓库里已有同样的做法（`domain::qc::QcInput`）——
/// 参数一多，签名就变成一长串位置参数，调用处谁也分不清
/// 哪个是「模型」哪个是「出口」。打包之后每个字段自带名字，
/// 函数签名也短到门禁（clippy 的参数个数上限）过得去。
struct GenerateInput {
    /// 连接池。
    pool: DbPool,
    /// 文本生成器（生产是模型客户端，单测是假生成器）。
    generator: Arc<dyn TextGenerator>,
    /// 人设。
    profile: IpProfile,
    /// 提示词请求。
    req: LlmRequest,
    /// 这次要产出什么。
    target: Target,
    /// 任务记录 id。
    task_id: i64,
}

/// 取模型密钥。**取不到不算错**——本地模型往往不需要密钥。
///
/// **服务名用 Rust 侧的常量**，不用 `settings.llm.keyring_service`：
/// 那个字段前端可写，照它取就等于允许 webview 把密钥写进任意凭据条目。
/// 前端只能配**条目名**（`keyring_user`）。
fn api_key(settings: &Settings) -> Option<String> {
    match keyring::get_secret(DEFAULT_KEYRING_SERVICE, &settings.llm.keyring_user) {
        Ok(k) if !k.trim().is_empty() => Some(k),
        Ok(_) => None,
        Err(e) => {
            tracing::debug!(error = %e, "读取模型密钥失败，按「没有密钥」处理");
            None
        }
    }
}

/// 发起一次生成。**立刻返回**任务记录，实际生成在后台跑。
///
/// **单日调用闸门在这里**：超限直接拒绝，**一个请求都不发**。
#[tauri::command]
pub async fn generate_article(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    material_id: Option<i64>,
) -> Result<TaskRun, String> {
    let pool = state.db().clone();
    let settings = state.settings()?;

    // **先确认人设还在**：否则生成会白跑一百多秒，最后什么也没落库。
    let profile = tauri::async_runtime::spawn_blocking({
        let p = pool.clone();
        move || ip_profile::get(&p, ip_id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取人设", &e))??;

    // **单日调用闸门**：数今天已经跑了多少次生成。
    // 计数用的是 `started_at`——排队中的任务不计入（它还没消耗调用）。
    //
    // **闸门在创建任务记录之前**：超限时连一条任务记录都不留，
    // 界面上的任务列表不会多出一条「没跑成」，
    // 用户也不会以为模型被叫过了。
    let max_calls_per_day = settings.max_calls_per_day as i64;
    tauri::async_runtime::spawn_blocking({
        let p = pool.clone();
        move || {
            let c = conn(&p)?;
            task_run::ensure_daily_budget(&c, JOB_GENERATE, "生成", max_calls_per_day)
        }
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("统计今日生成次数", &e))??;

    // 素材（可选）。
    let material = match material_id {
        Some(id) => Some(
            tauri::async_runtime::spawn_blocking({
                let p = pool.clone();
                move || {
                    let c = conn(&p)?;
                    material_store::get(&c, id)
                }
            })
            .await
            .map_err(|e| crate::error::blocked_task_failed("读取素材", &e))??,
        ),
        None => None,
    };

    let options = prompt::PromptOptions {
        directives: None,
        topic: material.as_ref().map(|m| m.title.as_str()),
        material_summary: material
            .as_ref()
            .and_then(|m| m.summary.as_deref().or(m.content.as_deref())),
    };
    let req = generate::build_request(
        &profile,
        &options,
        &settings.llm.model,
        settings.llm.temperature as f64,
        settings.max_tokens_per_article as i64,
    );

    let generator: Arc<dyn TextGenerator> = Arc::new(OpenAiCompatClient::new(
        settings.llm.base_url.clone(),
        api_key(&settings),
        settings.llm.timeout_secs,
    )?);

    // 落一条 queued 任务记录——前端马上就能看到「任务已创建」。
    let task = job::start_task(&pool, JOB_GENERATE, "创建生成任务").await?;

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
                STREAM_EVENT,
                StreamChunk {
                    task_id,
                    article_id: None,
                    delta: delta.to_string(),
                    done: false,
                },
            );
        });
        // 同一个出口克隆一份给守卫用：`ProgressSink` 是 `Arc`，
        // 克隆的是指针，两边发的是同一条通道。
        let panic_sink = sink.clone();
        let guard_pool = work_pool.clone();
        let body_pool = work_pool.clone();
        let body_sink = sink.clone();
        // **完成回执的出口**：流式终态那一块 + 完整回执。
        //
        // **做成注入的 sink**（而不是在命令里直接 emit）是为了让
        // 「ready 先于终态进度」这个**顺序**能被单测钉住——
        // 前端靠这个顺序区分成功与失败（终态进度只说「生成失败」，不带详情）。
        let emit_app3 = app.clone();
        let ready_sink: ReadySink = Arc::new(move |ready: &ArticleReady| {
            let _ = emit_app3.emit(
                STREAM_EVENT,
                StreamChunk {
                    task_id,
                    article_id: Some(ready.article.id),
                    delta: String::new(),
                    done: true,
                },
            );
            let _ = emit_app3.emit(READY_EVENT, ready.clone());
        });
        job::run_guarded(
            guard_pool,
            JOB_GENERATE,
            task_id,
            async move {
                let outcome = run_generate_job(
                    GenerateInput {
                        pool: body_pool.clone(),
                        generator,
                        profile,
                        req,
                        target: Target::NewArticle { material_id },
                        task_id,
                    },
                    body_sink,
                    chunk_sink,
                    ready_sink,
                )
                .await;
                if let Err(e) = outcome {
                    tracing::error!(error = %e, "生成失败");
                }
                clear_cancelled(task_id);
            },
            panic_sink,
        )
        .await;
    });

    Ok(task)
}

/// 局部重写：把文章里选中的一段改写掉，**回填原文章**。
///
/// **区间是 UTF-16 下标**（前端原生下标），后端换算成字节下标再切片。
///
/// **不做成流式**：整篇生成要流式是因为它慢（上百秒）；
/// 局部重写只出一小段，前端一个 loading 就够了，多一套流式协议不值当。
#[tauri::command]
pub async fn regenerate_section(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    id: i64,
    start: usize,
    end: usize,
) -> Result<TaskRun, String> {
    let pool = state.db().clone();
    let settings = state.settings()?;

    if start > end {
        return Err("选区起点不能大于终点".to_string());
    }

    // 把文章、选中的原文、人设一起取出来。
    let (profile, article, selected) =
        tauri::async_runtime::spawn_blocking({
            let p = pool.clone();
            move || {
                let c = conn(&p)?;
                let article = article_store::get(&c, id)?;
                let profile = ip_profile::get(&p, article.ip_id)?;
                // **换算越界要报错，不许 panic**：前端下标与后端正文对不上时，
                // 直接切片会切在字符中间。
                let s = generate::utf16_to_byte_offset(&article.content_md, start)
                    .ok_or_else(|| "选区起点不在正文范围内，请重新选中".to_string())?;
                let e = generate::utf16_to_byte_offset(&article.content_md, end)
                    .ok_or_else(|| "选区终点不在正文范围内，请重新选中".to_string())?;
                let selected = article.content_md[s..e].to_string();
                Ok::<_, String>((profile, article, selected))
            }
        })
        .await
        .map_err(|e| crate::error::blocked_task_failed("读取待改写的文章", &e))??;

    let req = build_rewrite_request(&profile, &article, &selected, &settings);

    let generator: Arc<dyn TextGenerator> = Arc::new(OpenAiCompatClient::new(
        settings.llm.base_url.clone(),
        api_key(&settings),
        settings.llm.timeout_secs,
    )?);

    let task = job::start_task(&pool, JOB_GENERATE, "创建重写任务").await?;

    let work_pool = pool.clone();
    let task_id = task.id;
    let emit_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let sink: ProgressSink = Arc::new(move |p: Progress| {
            let _ = emit_app.emit(job::PROGRESS_EVENT, p);
        });
        let panic_sink = sink.clone();
        let guard_pool = work_pool.clone();
        let body_pool = work_pool.clone();
        let body_sink = sink.clone();
        // **局部重写也发完成回执**：前端靠它把改写后的文章换上去。
        // 不发流式分片——重写只出一小段，前端一个 loading 就够了。
        let emit_app2 = app.clone();
        let ready_sink: ReadySink = Arc::new(move |ready: &ArticleReady| {
            let _ = emit_app2.emit(READY_EVENT, ready.clone());
        });
        job::run_guarded(
            guard_pool,
            JOB_GENERATE,
            task_id,
            async move {
                let outcome = run_generate_job(
                    GenerateInput {
                        pool: body_pool.clone(),
                        generator,
                        profile,
                        req,
                        target: Target::Section {
                            article_id: id,
                            start,
                            end,
                        },
                        task_id,
                    },
                    body_sink,
                    Arc::new(|_: &str| {}),
                    ready_sink,
                )
                .await;
                if let Err(e) = outcome {
                    tracing::error!(error = %e, "局部重写失败");
                }
                clear_cancelled(task_id);
            },
            panic_sink,
        )
        .await;
    });

    Ok(task)
}

/// 取消一次生成。
///
/// **只是打标记**：真正停下来要等模型吐完当前这一块——
/// 一次 `await` 中途强行砍掉 SSE 流会漏掉半个响应，
/// 那种「取消」反而更容易留下半截文章。
#[tauri::command]
pub async fn cancel_generate(task_id: i64) -> Result<(), String> {
    mark_cancelled(task_id);
    Ok(())
}

/// 列出某人设的文章。
#[tauri::command]
pub async fn list_articles(
    state: tauri::State<'_, AppState>,
    ip_id: i64,
    status: Option<String>,
    limit: Option<i64>,
) -> Result<Vec<Article>, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = conn(&pool)?;
        article_store::list(&c, ip_id, status.as_deref(), limit)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取文章列表", &e))?
}

/// 读一篇文章。
#[tauri::command]
pub async fn get_article(state: tauri::State<'_, AppState>, id: i64) -> Result<Article, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = conn(&pool)?;
        article_store::get(&c, id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取文章", &e))?
}

/// 保存草稿。
///
/// **禁用词在这里二次校验并拒绝**：生成时只是**标红**（照常落库），
/// 真正拦住的是保存这一步——「改之前存不进去」。
#[tauri::command]
pub async fn save_draft(
    state: tauri::State<'_, AppState>,
    id: i64,
    title: String,
    content_md: String,
) -> Result<Article, String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let c = conn(&pool)?;
        let article = article_store::get(&c, id)?;
        let profile = ip_profile::get(&pool, article.ip_id)?;

        // **二次校验禁用词**：命中就拒绝保存。
        let hits = qc::banned_hits(&profile, &content_md);
        if !hits.is_empty() {
            return Err(qc::blocked_message(&hits));
        }

        let history = article_store::history_contents(&c, article.ip_id, id, 20)?;
        let report = qc::check(&qc::QcInput {
            profile: &profile,
            title: &title,
            content: &content_md,
            history: &history,
        });
        let note = serde_json::to_string(&report).map_err(|e| {
            tracing::error!(error = %e, "序列化质检报告失败");
            "序列化质检报告失败".to_string()
        })?;
        article_store::update_draft(
            &c,
            id,
            &title,
            &content_md,
            report.words,
            Some(&note),
        )
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("保存草稿", &e))?
}

/// 拼「局部重写」的提示词。
///
/// **只把选中那一段给模型**：整篇给过去，模型会把没选中的地方也重写一遍——
/// 用户选三句话，结果整段被推翻。
fn build_rewrite_request(
    profile: &IpProfile,
    article: &Article,
    selected: &str,
    settings: &Settings,
) -> LlmRequest {
    let user = format!(
        "以下是这篇文章里的一段，请**只重写这一段**，保持人设与语气，不要加标题、不要解释：\n\n{selected}\n\n文章标题：{}\n人设：{}",
        article.title, profile.persona
    );
    LlmRequest {
        system: generate::GENERATE_SYSTEM.to_string(),
        user,
        model: settings.llm.model.clone(),
        temperature: settings.llm.temperature as f64,
        max_tokens: settings.max_tokens_per_article as i64,
    }
}

/// 跑一次生成：标记开始 → 调模型 → 质检 → 落库 → 收尾。
///
/// **不依赖 Tauri**：进度出口与流式出口都是注入的 sink，
/// 所以这段编排能被单测直接驱动。
///
/// **因此这里不许出现 `tauri::` 符号**：需要挪到别的线程上跑就用
/// `tokio::task::spawn_blocking`（`commands::job` 里也是这么约定的）。
async fn run_generate_job(
    input: GenerateInput,
    sink: ProgressSink,
    chunk_sink: ChunkSink,
    on_ready: ReadySink,
) -> Result<ArticleReady, String> {
    let GenerateInput {
        pool,
        generator,
        profile,
        req,
        target,
        task_id,
    } = input;
    // 标记开始执行。**写失败不能吞**：吞了这条任务会一直停在「排队中」。
    if let Err(e) = job::mark_task_running(pool.clone(), task_id).await {
        tracing::error!(error = %e, "标记生成任务开始执行失败");
    }
    sink(Progress {
        job: JOB_GENERATE.to_string(),
        task_id,
        pct: 5,
        msg: "正在生成".to_string(),
        done: false,
    });

    let raw = match generator.generate(req, chunk_sink).await {
        Ok(raw) => raw,
        Err(e) => {
            finish_task(
                &pool,
                task_id,
                task_run::STATUS_FAILED,
                &e,
                "生成失败",
                &sink,
            )
            .await;
            return Err(e);
        }
    };

    // **取消在拿到整篇之后才生效**：一次 `await` 中途砍流会漏掉半个响应。
    if is_cancelled(task_id) {
        let msg = "生成已取消".to_string();
        finish_task(
            &pool,
            task_id,
            task_run::STATUS_FAILED,
            &msg,
            "生成已取消",
            &sink,
        )
        .await;
        return Err(msg);
    }

    // **落库/回填失败也要把任务标成失败**。
    //
    // 少了这一段，这条任务会永远停在「执行中」——任务中心里看得见，
    // 但它既不是成功也不是失败，用户完全没法判断发生了什么。
    let ready = match store_result(&pool, &profile, &target, &raw, task_id).await {
        Ok(r) => r,
        Err(e) => {
            finish_task(
                &pool,
                task_id,
                task_run::STATUS_FAILED,
                &e,
                "生成失败",
                &sink,
            )
            .await;
            return Err(e);
        }
    };

    // **素材的「被用过次数」加一**：素材是消费的原料，
    // 用户要能从这个数看出哪条是主力素材。
    //
    // **加一失败不影响生成结果**：素材已经用过了，
    // 计数只是统计口径问题，不该让整次生成变成失败。
    if let Target::NewArticle {
        material_id: Some(id),
    } = &target
    {
        let _ = tokio::task::spawn_blocking({
            let p = pool.clone();
            let id = *id;
            move || {
                let c = conn(&p)?;
                material_store::bump_used_count(&c, id)
            }
        })
        .await;
    }

    let task_message = if ready.report.blocked {
        format!(
            "生成完成，共 {} 字，正文包含禁用词: {}",
            ready.report.words,
            ready.report.banned_hits.join("、")
        )
    } else {
        format!("生成完成，共 {} 字", ready.report.words)
    };
    // **先写任务行，再发回执，最后发终态进度**——
    // 顺序是有讲究的，见下面 `on_ready` 的说明。
    write_task_result(&pool, task_id, task_run::STATUS_SUCCESS, &task_message).await;
    on_ready(&ready);
    emit_terminal_progress(&sink, task_id, "生成完成");

    Ok(ready)
}

/// 落库或回填。**两种目标走两条路**，但对外是同一个结果形状。
async fn store_result(
    pool: &DbPool,
    profile: &IpProfile,
    target: &Target,
    raw: &str,
    task_id: i64,
) -> Result<ArticleReady, String> {
    match target {
        Target::NewArticle { material_id } => {
            store_new_article(pool, profile, *material_id, raw, task_id).await
        }
        Target::Section {
            article_id,
            start,
            end,
        } => rewrite_section(pool, profile, *article_id, *start, *end, raw, task_id).await,
    }
}

/// 把整篇生成的结果落成一篇新文章。
async fn store_new_article(
    pool: &DbPool,
    profile: &IpProfile,
    material_id: Option<i64>,
    raw: &str,
    task_id: i64,
) -> Result<ArticleReady, String> {
    let (title, content) = generate::split_title_content(raw);
    if title.is_empty() {
        return Err("模型没有输出标题，请重试".to_string());
    }
    if content.is_empty() {
        return Err("模型没有输出正文，请重试".to_string());
    }
    let c = conn(pool)?;
    // **历史正文**用来比相似度：新文章不能跟旧文章长得一模一样。
    let history = article_store::history_contents(&c, profile.id, 0, 20)?;
    let (article, report) =
        generate::store_generated(&c, profile, material_id, &title, &content, &history)?;
    Ok(ArticleReady {
        task_id,
        article,
        report,
    })
}

/// 把局部重写的结果回填到原文章。
async fn rewrite_section(
    pool: &DbPool,
    profile: &IpProfile,
    article_id: i64,
    start: usize,
    end: usize,
    raw: &str,
    task_id: i64,
) -> Result<ArticleReady, String> {
    let replacement = raw.trim();
    if replacement.is_empty() {
        return Err("模型没有输出改写内容，请重试".to_string());
    }
    let c = conn(pool)?;
    let article = article_store::get(&c, article_id)?;
    let new_content = generate::replace_utf16_range(&article.content_md, start, end, replacement)?;

    // **改完要重新质检**：字数、结构、相似度都可能变了。
    let history = article_store::history_contents(&c, article.ip_id, article_id, 20)?;
    let report = qc::check(&qc::QcInput {
        profile,
        title: &article.title,
        content: &new_content,
        history: &history,
    });
    let note = serde_json::to_string(&report).map_err(|e| {
        tracing::error!(error = %e, "序列化质检报告失败");
        "序列化质检报告失败".to_string()
    })?;
    let updated = article_store::update_draft(
        &c,
        article_id,
        &article.title,
        &new_content,
        report.words,
        Some(&note),
    )?;
    Ok(ArticleReady {
        task_id,
        article: updated,
        report,
    })
}

/// 给任务收尾：**失败路径**专用——写任务行 + 发终态进度。
///
/// **任务行**是错误文案（半角「: 」）；**进度文案不嵌错误详情**
/// （原因去任务中心看），所以两句话是分开的两个参数。
///
/// **成功路径不走这里**：成功要先发完成回执再发终态进度，
/// 顺序由 `run_generate_job` 自己排（见那里的说明）。
async fn finish_task(
    pool: &DbPool,
    task_id: i64,
    status: &str,
    task_message: &str,
    progress_message: &str,
    sink: &ProgressSink,
) {
    write_task_result(pool, task_id, status, task_message).await;
    emit_terminal_progress(sink, task_id, progress_message);
}

/// 只写任务行（**不发终态进度**）。
async fn write_task_result(pool: &DbPool, task_id: i64, status: &str, task_message: &str) {
    let st = status.to_string();
    let msg = task_message.to_string();
    let _ = job::write_with_retry(
        pool.clone(),
        "写入任务结果",
        Arc::new(move |c: &DbConn| task_run::finish(c, task_id, &st, Some(msg.as_str()))),
    )
    .await;
}

/// 发终态进度。
fn emit_terminal_progress(sink: &ProgressSink, task_id: i64, progress_message: &str) {
    sink(Progress {
        job: JOB_GENERATE.to_string(),
        task_id,
        pct: 100,
        msg: progress_message.to_string(),
        done: true,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::llm::TextGenerator;
    use std::future::Future;
    use std::pin::Pin;

    /// **假模型**：不联网，按预设的片段吐出正文。
    struct FakeGenerator {
        /// 依次吐出的片段。
        chunks: Vec<String>,
        /// 吐完之后返回的整体正文。
        full: String,
        /// 失败时返回这句话（`None` 表示成功）。
        fail: Option<String>,
    }

    impl FakeGenerator {
        fn ok(full: &str) -> Self {
            Self {
                chunks: vec![full.to_string()],
                full: full.to_string(),
                fail: None,
            }
        }

        fn failing(msg: &str) -> Self {
            Self {
                chunks: vec![],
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
                for c in &self.chunks {
                    on_chunk(c);
                }
                Ok(self.full.clone())
            })
        }
    }

    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let pool = crate::infra::db::open(&dir.path().join("ip.db")).expect("打开数据库");
        (dir, pool)
    }

    fn seed_profile(pool: &DbPool) -> IpProfile {
        let p = IpProfile {
            name: "测试".into(),
            domain: "技术".into(),
            persona: "写技术长文的人".into(),
            catchphrases: Some("一起交流".into()),
            banned_words: Some("最好".into()),
            ..Default::default()
        };
        ip_profile::save(pool, &p).expect("建人设")
    }

    /// 一篇能过质检的正文。
    fn good_body() -> String {
        "小步快跑，才是稳稳的进步。\n### 一、先想清楚问题\n### 二、再动手实现\n### 三、回头复盘\n欢迎在评论区留言，一起交流、共同成长！\n".to_string()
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

        /// 最后一条终态进度的文案。
        fn last_terminal_progress(&self) -> String {
            let entries = self.entries.lock().expect("锁日志");
            let last = entries
                .iter()
                .rfind(|t| t.starts_with("progress-done:"))
                .expect("应有终态进度")
                .clone();
            last.trim_start_matches("progress-done:").to_string()
        }
    }

    /// 造一对出口：回执出口与进度出口，**都记进同一份日志**。
    fn sinks(log: &EventLog) -> (ReadySink, ProgressSink) {
        let l1 = log.clone();
        let ready: ReadySink = Arc::new(move |_r: &ArticleReady| l1.push("ready"));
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

    /// 造一个任务行（`run_generate_job` 不会自己建任务）。
    fn seed_task(pool: &DbPool) -> i64 {
        let c = conn(pool).expect("取连接");
        task_run::start(&c, JOB_GENERATE).expect("创建任务").id
    }

    /// **生成成功**：正文落库、质检报告也落库、任务行记成功。
    #[tokio::test]
    async fn a_successful_generation_stores_the_article_and_the_report() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool);
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok(&format!(
            "幂等设计三问\n\n{}",
            good_body()
        )));

        let req = generate::build_request(
            &p,
            &prompt::PromptOptions::default(),
            "qwen3:14b",
            0.7,
            4096,
        );
        let ready = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p,
                req,
                target: Target::NewArticle { material_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect("生成");

        assert_eq!(ready.article.status, "draft", "生成出来就是草稿");
        assert_eq!(ready.article.title, "幂等设计三问");
        assert!(ready.article.quality_note.is_some(), "应存质检报告");
        assert!(!ready.report.blocked, "不该命中禁用词");

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(row.status, task_run::STATUS_SUCCESS, "任务应成功");
    }

    /// **回执必须先于终态进度**。
    ///
    /// 前端靠「有没有收到回执」判断这次生成是成是败——
    /// 终态进度只说「生成完成」/「生成失败」，**不带详情**。
    /// 要是终态进度先到，前端会在回执到达前就把这次生成判成失败，
    /// 然后把回执丢掉：用户看到「失败了」，可文章其实好好地躺在库里。
    #[tokio::test]
    async fn the_ready_receipt_precedes_the_terminal_progress() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool);
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok(&format!(
            "幂等设计三问\n\n{}",
            good_body()
        )));

        let req = generate::build_request(
            &p,
            &prompt::PromptOptions::default(),
            "qwen3:14b",
            0.7,
            4096,
        );
        run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p,
                req,
                target: Target::NewArticle { material_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect("生成");

        let tags = log.tags();
        let ready_at = tags.iter().position(|t| t == "ready").expect("应有回执");
        let done_at = tags
            .iter()
            .position(|t| t.starts_with("progress-done"))
            .expect("应有终态进度");
        assert!(
            ready_at < done_at,
            "回执必须先于终态进度，实际顺序: {tags:?}"
        );
    }

    /// **终态进度不许嵌错误详情**：失败原因只进任务行。
    #[tokio::test]
    async fn a_failed_generation_keeps_the_reason_in_the_task_row_only() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool);
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::failing("模型服务返回状态码 400"));

        let req = generate::build_request(
            &p,
            &prompt::PromptOptions::default(),
            "qwen3:14b",
            0.7,
            4096,
        );
        let err = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p,
                req,
                target: Target::NewArticle { material_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect_err("应失败");

        assert!(err.contains("400"), "错误本身要如实返回，实际: {err}");

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(row.status, task_run::STATUS_FAILED, "任务应失败");
        let msg = row.message.as_deref().expect("失败任务应有说明");
        assert!(msg.contains("400"), "原因要进任务行，实际: {msg}");

        // **失败时没有回执**：前端据此判定失败。
        assert!(
            !log.tags().iter().any(|t| t == "ready"),
            "失败不该有回执，实际: {:?}",
            log.tags()
        );

        // **终态进度只说「生成失败」，不带详情**。
        let terminal = log.last_terminal_progress();
        assert_eq!(terminal, "生成失败", "进度文案不该嵌错误详情");
        assert!(
            !terminal.contains("400"),
            "原因只进任务行，进度文案里不该有，实际: {terminal}"
        );
    }

    /// **命中禁用词的文章照常落库**，但质检报告标红。
    #[tokio::test]
    async fn a_blocked_article_is_stored_and_flagged() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool);
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok(&format!(
            "标题\n\n这里写了最好两个字\n{}",
            good_body()
        )));

        let req = generate::build_request(
            &p,
            &prompt::PromptOptions::default(),
            "qwen3:14b",
            0.7,
            4096,
        );
        let ready = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p,
                req,
                target: Target::NewArticle { material_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect("生成");

        assert!(ready.report.blocked, "应命中禁用词");
        assert_eq!(ready.article.status, "draft", "仍是草稿");
    }
}
