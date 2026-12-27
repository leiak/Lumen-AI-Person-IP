use tauri::Emitter;

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use crate::commands::job::{
    self, create_generate_task, emit_terminal_progress, finish_task, write_task_result,
    ProgressSink,
};
use crate::commands::settings::api_key;
use crate::domain::{
    article as article_store, feedback, generate, ip_profile, material as material_store, prompt,
    prompt_version, qc, task_run,
};
use crate::infra::config::Settings;
use crate::infra::db::{conn, DbConn, DbPool};
use crate::infra::llm::{ChunkSink, LlmRequest, OpenAiCompatClient, TextGenerator};
use crate::models::{
    Article, ArticleReady, IpProfile, Material, Progress, PromptVersion, QualityReport, StreamChunk,
    TaskRun,
};
use crate::state::AppState;

/// 生成任务名。**局部重写也用这个任务名**——
/// 成本闸门数的是「今天发出去几次模型请求」，两种都得算。
pub const JOB_GENERATE: &str = "generate_article";

/// 闸门文案里的**用途名**。
///
/// **为什么是「模型调用」**：这个计数桶里装的是**所有**发出去的模型请求——
/// 整篇生成、平台改写、评论打标都往里算。
/// 名字写成「生成与重写」的话，用户明明在打标、看到的却是
/// 「今日生成与重写次数已达上限」，会以为打标另有额度。
pub const BUDGET_USAGE_LABEL: &str = "模型调用";

/// 流式正文事件名。前端靠它边生成边显示。
pub const STREAM_EVENT: &str = "task://stream";

/// 生成完成事件名。载荷是**整篇回执**（文章 + 质检报告）。
pub const READY_EVENT: &str = "task://ready";

/// 取消这条路的**固定文案**（模块级常量）。
///
/// **为什么用常量而不是各写各的**：分类时要认「这次失败是不是取消造成的」，
/// 认法就是比对这句话——**两边共用同一个常量**，
/// 改文案时只改这一处，比对不会失配。
///
/// **注意与另一处的区别**：「用户有没有点过取消」靠**取消标记**认
/// （标记不会变）；这里判断的是「**这次失败是不是取消造成的**」，
/// 是另一件事——所以才看取消出口返回的那句话。
const CANCELLED_MESSAGE: &str = "生成已取消";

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

/// **取消标记的清理守卫**。`Drop` 时把那个 id 从集合里拿掉。
///
/// **为什么要有它**：取消标记是**别的命令**（`cancel_generate`）插进去的，
/// 而任务体**不知道**自己什么时候被取消。于是标记有两种泄漏方式：
/// - 任务体**正常跑完**（原先靠一句手写的 `clear_cancelled`）；
/// - 任务体 **panic**（栈展开时那句手写的清理**根本跑不到**）。
///
/// 改成守卫之后，任务体只要**持有**它，标记就在任务体结束时（含 panic 展开）
/// 自动清掉——**不靠任务体记得清理**。
///
/// **为什么有「武装」这个开关**：守卫有两种用法——
/// - **任务体持有它**：任务体结束时（含 panic 展开）标记自动清掉；
/// - **取消命令持有它**：取消**失败**时标记必须清掉（没有任务体会来清它），
///   取消**成功**时标记要**留下**（留给任务体去消费）。
///
/// 「武装」= 析构时清标记；[`CancelMark::disarm`] = 解除武装，析构时**不动**标记。
///
/// **锁中毒也要把锁拿回来**（照 `commands::material` 的 `CollectSlot`）：
/// 临界区里只有 `HashSet::remove`，不会 panic、也不会把集合弄坏。
struct CancelMark {
    /// 被标记的任务 id。
    task_id: i64,
    /// 是否还「武装」。**武装状态下 `Drop` 会清标记**。
    armed: bool,
}

impl CancelMark {
    /// 造一个**武装着**的守卫：析构时会把标记清掉。
    fn new(task_id: i64) -> Self {
        Self {
            task_id,
            armed: true,
        }
    }

    /// **解除武装**：这次取消**成功**，标记要留给任务体去消费。
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CancelMark {
    fn drop(&mut self) {
        // **已解除武装**：标记要留给任务体消费，**不许**清。
        if !self.armed {
            return;
        }
        // **毒化也要把锁拿回来**：否则这个任务的取消标记**永久泄漏**。
        let mut set = match cancelled_tasks().lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                // 锁中毒：把锁拿回来继续用（临界区里只做集合增删，不会写坏），
                // 但**要留痕**——否则将来真出事时，这里是零痕迹的。
                tracing::warn!("取消状态锁中毒，已取回锁继续使用");
                poisoned.into_inner()
            }
        };
        set.remove(&self.task_id);
    }
}

/// 清掉一个取消标记（**只用于「刚插进去就要拿掉」的场景**）。
///
/// 任务体那边的清理由 [`CancelMark`] 负责（那是主路径）；
/// 取消命令那边的清理由**守卫**负责（`cancel_task_with` 里那个武装着的
/// [`CancelMark`]）——它顺带守着「第二次读失败」那条错误路径。
///
/// **只给测试用**（`#[cfg(test)]`）：生产路径已经不需要它了，
/// 而留着不用的私有函数会被 clippy 的 `dead_code` 拦下。
#[cfg(test)]
fn clear_cancelled(task_id: i64) {
    drop(CancelMark::new(task_id));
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
        /// 用了哪个提示词版本（**记进 `article.prompt_id`**）。
        ///
        /// `None` = 当时没有生效版本。
        /// **局部重写没有这一项**：改写走的是**另一条提示词**
        /// （`REWRITE_SYSTEM`，只把选中那一段给模型），
        /// 既不经过版本、也不新建文章，
        /// 就没有「这一篇是哪个版本产的」可记。
        prompt_id: Option<i64>,
    },
    /// 局部重写：把现有文章的某个区间改写掉，**回填**原文章。
    Section(SectionEdit),
}

/// 局部重写要改的那一段。
///
/// **打包成结构体**：参数一多，函数签名就变成一长串位置参数——
/// 仓库里已有同样的做法（`GenerateInput` / `domain::qc::QcInput`）。
struct SectionEdit {
    /// 被改写的文章 id。
    article_id: i64,
    /// UTF-16 起点（含）。
    start: usize,
    /// UTF-16 终点（不含）。
    end: usize,
    /// **命令阶段算出来的选区原文**。
    ///
    /// **为什么带着它**：命令阶段用**当时**的正文把 UTF-16 下标换算成字节偏移，
    /// 任务阶段却**重读文章**、再用同一组下标换算。这十几秒里用户若又保存了草稿，
    /// 被替换的就是**另一段文字**，而提示词里给的还是旧选区。
    ///
    /// 任务阶段拿**新选区文本**与它比对，不一致就拒绝重写（见 `rewrite_section`）。
    selected: String,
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

/// 读素材（可选）并**校验归属**。
///
/// **为什么校验归属**：不校验的话，用户可以拿 B 人设的素材去生成 A 人设的文章——
/// 落库的 `article.ip_id` 是 A、`material_id` 却指向 B，
/// 素材的「被用过次数」也算到 B 头上。
///
/// **为什么在这里（而不是落库时）校验**：在这里报错**一个模型请求都不发**。
/// 放到落库那一步的话，用户已经等了一百多秒，最后只换来一句「素材不属于该人设」。
///
/// **抽成独立函数是为了能单测**（命令要 `AppHandle`）。
async fn load_material_for(
    pool: &DbPool,
    ip_id: i64,
    material_id: Option<i64>,
) -> Result<Option<Material>, String> {
    let Some(id) = material_id else {
        return Ok(None);
    };
    let p = pool.clone();
    let material = tokio::task::spawn_blocking(move || {
        let c = conn(&p)?;
        material_store::get(&c, id)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取素材", &e))??;
    if material.ip_id != ip_id {
        return Err("素材不属于该人设".to_string());
    }
    Ok(Some(material))
}

/// 选出这次生成要用哪一版提示词。
///
/// **不传 id 就用这个人生效的那一版**；没有生效版本 → `None`（**不是错误**）。
/// **传了 id 就用那一版**，但**必须是这个人设的**——
/// 别人人设的版本要报错，不许拿它去生成。
///
/// **抽成自由函数是为了能单测**：命令要 `AppHandle`，测不了。
fn select_version(
    conn: &DbConn,
    ip_id: i64,
    prompt_id: Option<i64>,
) -> Result<Option<PromptVersion>, String> {
    match prompt_id {
        Some(id) => {
            let v = prompt_version::get(conn, id)?;
            if v.ip_id != ip_id {
                return Err("提示词版本不属于该人设".to_string());
            }
            Ok(Some(v))
        }
        None => Ok(prompt_version::active(conn, ip_id)?),
    }
}

/// 取一篇文章**实际用的**字数区间。
///
/// **为什么按文章的 `prompt_id` 取**：质检报告里的「区间是 x-y 字」
/// 是一句**对提示词要求的断言**——文章是用哪一版产的，
/// 就该按哪一版的区间判，不然用户看到的是一句假话。
///
/// **文章没有 `prompt_id`（S7 之前生成的）→ `None`**：
/// 那时候只有默认区间，按默认的判。
///
/// **版本读不出来就报错**：宁可让用户看见「版本读不到」，
/// 也不要拿默认区间去判一篇按别的区间写出来的文章。
///
/// **不做归属校验**：`article.prompt_id` 是**这篇文章自己的**版本 id
/// （写入前 `select_version` 已经校验过人设归属），这里按「调用方保证」处理。
fn word_range_of(conn: &DbConn, prompt_id: Option<i64>) -> Result<Option<String>, String> {
    let Some(id) = prompt_id else {
        return Ok(None);
    };
    let v = prompt_version::get(conn, id)?;
    let spec = prompt_version::parse_spec(v.spec.as_deref())?;
    Ok(spec.word_range)
}

/// 给一篇文章算质检报告（**按它自己用的那一份版本**判字数区间）。
///
/// **存草稿与局部重写共用**：两处少一处，就有一处的「字数不合格」是假的。
///
/// **区间按文章的 `prompt_id` 反查**（见 [`word_range_of`]）：
/// 文章是用哪一版产的，就按哪一版的区间判。
fn quality_report(
    conn: &DbConn,
    profile: &IpProfile,
    prompt_id: Option<i64>,
    title: &str,
    content: &str,
    history: &[String],
) -> Result<QualityReport, String> {
    let word_range = word_range_of(conn, prompt_id)?;
    Ok(qc::check(&qc::QcInput {
        profile,
        title,
        content,
        history,
        word_range: word_range.as_deref(),
    }))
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
    prompt_id: Option<i64>,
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

    // 素材（可选）——**顺带校验归属**（不是这个人设的素材直接拒绝）。
    let material = load_material_for(&pool, ip_id, material_id).await?;

    // **版本与反馈指令先查出来**：
    // - 版本：**不传就用这个人生效的那个**；
    // - 反馈指令：最近一条复盘的 `directives`（**没有也不影响**）。
    //
    // **版本参数坏了就报错**：静默退回默认值的话，
    // 用户改了版本却看不到任何变化。
    let (version, directives) = tauri::async_runtime::spawn_blocking({
        let p = pool.clone();
        move || {
            let c = conn(&p)?;
            let version = select_version(&c, ip_id, prompt_id)?;
            let directives = feedback::latest_directives(&c, ip_id)?;
            Ok::<_, String>((version, directives))
        }
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("读取提示词版本", &e))??;

    let spec = match version.as_ref() {
        Some(v) => prompt_version::parse_spec(v.spec.as_deref())?,
        None => prompt_version::PromptSpec::default(),
    };

    let options = prompt::PromptOptions {
        directives: directives.as_deref(),
        topic: material.as_ref().map(|m| m.title.as_str()),
        material_summary: material
            .as_ref()
            .and_then(|m| m.summary.as_deref().or(m.content.as_deref())),
        // **空白与「没给」是同一件事**：`domain::prompt` 的 `fallback_text`
        // 会把空白当「没给」处理，所以这里**不用**再过滤一次
        // （`commands::ip::preview_prompt` 走的也是同一条路）。
        version_body: version.as_ref().map(|v| v.body.as_str()),
        word_range: spec.word_range.as_deref(),
        structure: spec.structure.as_deref(),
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

    // **闸门 + 建任务记录**（顺序由这个函数保证）。
    let task = create_generate_task(
        &pool,
        JOB_GENERATE,
        "创建生成任务",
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
                STREAM_EVENT,
                stream_chunk(task_id, None, delta, false),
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
                stream_chunk(task_id, Some(ready.article.id), "", true),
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
                        target: Target::NewArticle {
                            material_id,
                            // **用哪一版就记哪一版**：文章表那一列是「这篇是哪个版本产的」，
                            // 将来回看时才知道它为什么长那样。
                            prompt_id: version.as_ref().map(|v| v.id),
                        },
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

    // **闸门 + 建任务记录**（顺序由这个函数保证）。
    //
    // **局部重写也要问闸门**：它同样是一次真实的上百秒模型请求。
    // 不问的话，用户可以无限次点「重写这一段」，而闸门一次都不拦；
    // 每点一次反而把「今日生成次数」推高，把**后续的整篇生成**挡在门外。
    let task = create_generate_task(
        &pool,
        JOB_GENERATE,
        "创建重写任务",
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
                        target: Target::Section(SectionEdit {
                            article_id: id,
                            start,
                            end,
                            selected,
                        }),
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
///
/// **要校验**：取消一个**不存在**的任务、或一个**已经结束**的任务，
/// 都是没意义的操作——而且若照单全收地打上标记，那个标记会**永远留在集合里**
/// （没有任务体会来清它）。
///
/// **前端参数不变**：只传 `{ taskId }`；`state` 由 Tauri 注入。
#[tauri::command]
pub async fn cancel_generate(
    state: tauri::State<'_, AppState>,
    task_id: i64,
) -> Result<(), String> {
    let pool = state.db().clone();
    tauri::async_runtime::spawn_blocking(move || cancel_task(&pool, task_id))
        .await
        .map_err(|e| crate::error::blocked_task_failed("取消任务", &e))?
}

/// 校验并打上取消标记。**收 `DbPool`**（不是 `AppState`）是为了能单测。
fn cancel_task(pool: &DbPool, task_id: i64) -> Result<(), String> {
    cancel_task_with(pool, task_id, task_run::get)
}

/// 取消的实现。**「读任务行」这一步是可注入的**。
///
/// **为什么要能注入**：第二道终态校验守的是**竞态**——
/// 「第一次读时任务还在跑，插标记的这几毫秒里它跑完了」。
/// 那个场景在真实时间线上**没法稳定复现**（跑得慢一点、慢一点就过去了），
/// 只能靠**注入一个每次返回不同结果的 reader**（第一次 `running`、
/// 第二次 `success`）来钉死。
/// 仓库里已有同样的做法（`job::TaskResultWriter` / `real_task_result_writer()`）。
///
/// **三步，顺序有讲究**：
/// 1. 读任务行。不存在 → 拒绝（用户点错了一个任务）。
/// 2. 状态已是终态（`success` / `failed` / `cancelled`）→ 拒绝（它已经跑完了，取消没有意义）。
///    终态清单来自 `task_run::TERMINAL_STATUSES`（**不自己抄一份**，见 `is_terminal_status`）。
/// 3. 打上取消标记；**再读一次**任务行——任务可能刚好在这两步之间跑完了。
///    这时把标记**拿掉**并拒绝：标记留着的话，没有任务体会来清它。
fn cancel_task_with(
    pool: &DbPool,
    task_id: i64,
    read: impl Fn(&DbConn, i64) -> Result<TaskRun, String>,
) -> Result<(), String> {
    let c = conn(pool)?;
    let row = read(&c, task_id).map_err(map_task_read_error)?;
    if is_terminal_status(&row.status) {
        return Err("任务已经结束，无需取消".to_string());
    }

    mark_cancelled(task_id);
    // **守卫是武装着的**：下面**任何一条**退出路径（读失败、任务已结束）
    // 都会在析构时把标记清掉——没有任务体会来清它（它可能已经结束了），
    // 留着就是**永久泄漏**（集合只进不出）。
    let mut guard = CancelMark::new(task_id);

    // **再读一次**：任务可能刚好在这两步之间跑完了。
    let again = read(&c, task_id).map_err(map_task_read_error)?;
    if is_terminal_status(&again.status) {
        // 守卫析构 → 标记被清掉（不用手写 `clear_cancelled`）。
        return Err("任务已经结束，无需取消".to_string());
    }
    // **取消成功**：标记要**留给任务体**去消费——解除武装，析构时不清。
    guard.disarm();
    Ok(())
}

/// 把「读任务行」的失败翻成用户可见文案。
///
/// **「不存在」与「数据库正忙」必须分开**：前者是用户点错了，
/// 后者是数据库的问题——混成一句话会让用户去查错方向。
///
/// **⚠ 依赖 `task_run::ERR_NOT_FOUND` 的文案**：domain 层改了那个常量，
/// 这里就会**静默地不再匹配**——于是「任务不存在」原样透给用户
/// （而不是「任务不存在或已被清理」），而且**没有任何测试会红**。
/// **两处必须一起改**：`domain/task_run.rs` 的 `ERR_NOT_FOUND` 与这里的比对。
fn map_task_read_error(msg: String) -> String {
    if msg == task_run::ERR_NOT_FOUND {
        "任务不存在或已被清理".to_string()
    } else {
        msg
    }
}

/// 这个状态是不是**终态**（跑完了，再取消没有意义）。
///
/// **用 domain 的白名单，不在这里自己抄一份**：
/// 抄一份的话，domain 那边一加状态（比如加过 `cancelled`），
/// 这里就会漏——漏掉的后果是「已取消的任务再点取消时**不报**
/// 『任务已经结束，无需取消』」，于是取消标记被插进去后**没人清**
/// （没有任务体会来消费它），进程全局集合里的标记**永久泄漏**。
fn is_terminal_status(status: &str) -> bool {
    task_run::TERMINAL_STATUSES.contains(&status)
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
    save_draft_inner(&pool, id, title, content_md).await
}

/// 保存草稿的正文（**命令体与测试共用**）。
///
/// **命令层只做一件事**：把 `State` 里的连接池取出来，
/// 剩下的活儿都在这里——这样单测不用造 `AppHandle`。
async fn save_draft_inner(
    pool: &DbPool,
    id: i64,
    title: String,
    content_md: String,
) -> Result<Article, String> {
    let pool = pool.clone();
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
        // **按这篇文章用的那一份版本取字数区间**：
        // 质检报告里的「区间是 x-y 字」是对提示词要求的断言，
        // 文章是用哪一版产的，就按哪一版的区间判。
        let report = quality_report(
            &c,
            &profile,
            article.prompt_id,
            &title,
            &content_md,
            &history,
        )?;
        let note = serde_json::to_string(&report).map_err(|e| {
            tracing::error!(error = %e, "序列化质检报告失败");
            "序列化质检报告失败".to_string()
        })?;
        let mut article = article_store::update_draft(
            &c,
            id,
            &title,
            &content_md,
            report.words,
            Some(&note),
            report.sim_score,
        )?;
        // 正文改了，旧的平台版本就是过期稿——留着会让用户以为那几版还是当前这篇的。
        //
        // **只有正文真的存成功了才清**：`update_draft` 失败时上面那个 `?`
        // 直接返回，旧版本保持原样——那是当前这篇的版本，还没过期。
        //
        // **清版本失败要说清「草稿已保存」**：草稿这时**已经存进去了**
        // （`update_draft` 已提交），报「保存草稿失败」会让用户以为没保存而重试——
        // 重试一遍只会再存一次，用户白忙一场。
        //
        // **只说一遍**：`msg` 已经是「清空平台版本失败: 数据库操作失败」，
        // 再补一句「清理旧的平台版本失败」就是把同一句话说两遍。
        if let Err(msg) = article_store::clear_variants(&c, id) {
            return Err(format!("草稿已保存，但{msg}"));
        }
        // **返回值里的 `variants` 要与库里一致**：库里的版本刚被清空，
        // 返回值却还带着旧的 JSON——界面拿到的与库里存的不是一回事。
        article.variants = None;
        // **`updated_at` 与库里的值差一截，这里不管**：上面 `clear_variants`
        // 在返回前又写了一次 `updated_at`（版本被清空也是一次改动），
        // 而返回值里的是**草稿保存那一刻**的时间。
        // 差一截（同一秒内通常是同一个值）是可接受的：
        // 界面拿它显示「最近修改于」，差几百毫秒没人看得出来；
        // 为了对齐它而多查一次库，反而多一处可能出错的地方。
        Ok(article)
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("保存草稿", &e))?
}

/// 拼「局部重写」的提示词。
///
/// **只把选中那一段给模型**：整篇给过去，模型会把没选中的地方也重写一遍——
/// 用户选三句话，结果整段被推翻。
///
/// **系统段用的是 `REWRITE_SYSTEM` 而不是 `GENERATE_SYSTEM`**：
/// 后者说的是「只输出标题与正文」，与这里要的「只输出这一段正文」**打架**——
/// 模型有一半的可能会听系统段的话多吐一行标题，
/// 而那一行标题会被原样插进文章正文里。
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
        system: generate::REWRITE_SYSTEM.to_string(),
        user,
        model: settings.llm.model.clone(),
        temperature: settings.llm.temperature as f64,
        max_tokens: settings.max_tokens_per_article as i64,
    }
}

/// 跑一次生成（**不带测试缝**）：生产路径与绝大多数测试走这里。
///
/// **薄包装**：真正的活儿在 [`run_generate_job_with`]——
/// 生产路径没有「在落库前插手」的需求，所以这条缝传 `None`。
async fn run_generate_job(
    input: GenerateInput,
    sink: ProgressSink,
    chunk_sink: ChunkSink,
    on_ready: ReadySink,
) -> Result<ArticleReady, String> {
    run_generate_job_with(input, sink, chunk_sink, on_ready, None).await
}

/// 跑一次生成：标记开始 → 调模型 → 质检 → 落库 → 收尾。
///
/// **不依赖 Tauri**：进度出口与流式出口都是注入的 sink，
/// 所以这段编排能被单测直接驱动。
///
/// **因此这里不许出现 `tauri::` 符号**：需要挪到别的线程上跑就用
/// `tokio::task::spawn_blocking`（`commands::job` 里也是这么约定的）。
///
/// **`before_store`**：在「拿到整篇之后」那道取消检查**之后**、
/// 「开始落库」**之前**调用一次（没有就是 `None`）。
///
/// **为什么要有这个缝**：终审要求「取消被受理后不保结果」，
/// 而「取消在「拿到整篇之后」那道检查**之后**、落库**之前**被受理、
/// 紧接着落库又失败」这个场景在真实时间线上**没法稳定复现**——
/// 得掐准那几十毫秒。
/// 仓库里已有同样的做法（`cancel_task_with` 的可注入 reader）。
///
/// **生产路径传 `None`**：没有生产场景需要在这里插手。
async fn run_generate_job_with(
    input: GenerateInput,
    sink: ProgressSink,
    chunk_sink: ChunkSink,
    on_ready: ReadySink,
    before_store: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Result<ArticleReady, String> {
    let GenerateInput {
        pool,
        generator,
        profile,
        req,
        target,
        task_id,
    } = input;
    // **取消标记的清理守卫**：任务体结束（**含 panic 展开**）时自动清掉。
    //
    // **为什么放在这里而不是命令的闭包里**：那个闭包要 `AppHandle` 驱不动，
    // 测试**碰不到**——守卫放在这里，创建它的这条路径**才测得到**
    // （把这一行删掉，现在有的测试就会红）。
    let _cancel_mark = CancelMark::new(task_id);
    // 标记开始执行。**写失败只记日志、不上抛**——
    // 它**不致命**：后面的 `write_task_result` 用的 `task_run::finish`
    // 是无守卫的 UPDATE，任务停在「排队中」也会被写成终态。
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
            // **取消标记在场 → 写 `cancelled`，不是 `failed`**（终审 P1-9）：
            // 用户是自己点的取消，模型这一次的错（超时／5xx／断流）**只进日志**——
            // 结果本来就要丢弃，给用户显示红色「失败」是误导。
            //
            // **错误不许凭空消失**：它进 `tracing`（英文原文只进日志），
            // 用户可见的文案只说「生成已取消」。
            if is_cancelled(task_id) {
                tracing::warn!(error = %e, "取消期间模型报错");
                let msg = CANCELLED_MESSAGE.to_string();
                finish_task(
                    &pool,
                    JOB_GENERATE,
                    task_id,
                    task_run::STATUS_CANCELLED,
                    &msg,
                    "生成已取消",
                    &sink,
                )
                .await;
                return Err(msg);
            }
            finish_task(
                &pool,
                JOB_GENERATE,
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

    // **分界线就落在下面这道检查**：
    // - **生成阶段**（模型调用 → 这道检查）：取消标记在场 → 一律 `cancelled`，
    //   模型的错只进 `tracing`——用户点了取消，后面的落库压根不发生；
    // - **落库阶段**（这道检查之后）：取消出口返回的那句话 → `cancelled`，
    //   别的真实错误 → `failed` + **原错误文案如实进任务行**。
    //
    // **取消在拿到整篇之后才生效**：一次 `await` 中途砍流会漏掉半个响应。
    if is_cancelled(task_id) {
        let msg = CANCELLED_MESSAGE.to_string();
        finish_task(
            &pool,
            JOB_GENERATE,
            task_id,
            task_run::STATUS_CANCELLED,
            &msg,
            "生成已取消",
            &sink,
        )
        .await;
        return Err(msg);
    }

    // **测试缝**：在「拿到整篇之后」那道检查**之后**、落库**之前**插一下。
    // 生产路径是 `None`（见 [`run_generate_job`]）。
    if let Some(f) = &before_store {
        f();
    }

    // **落库/回填失败也要把任务标成失败**。
    //
    // 少了这一段，这条任务会永远停在「执行中」——任务中心里看得见，
    // 但它既不是成功也不是失败，用户完全没法判断发生了什么。
    let ready = match store_result(&pool, &profile, &target, &raw, task_id).await {
        Ok(r) => r,
        Err(e) => {
            // **这里是落库阶段**：取消标记可能在「拿到整篇之后」那道检查
            // **之后**才被受理（用户点了取消，而那一刻已经过了那道检查）。
            //
            // **按「这次失败是不是取消造成的」分**：
            // - 取消检查那条路返回的 → `cancelled`（用户自己点的取消）；
            // - 别的错误（数据库出错／素材归属不符／质检失败）→ `failed`，
            //   **原错误文案如实进任务行**——原因不许被「生成已取消」吃掉。
            //
            // **为什么不能只看取消标记**：标记只说明「用户点过取消」，
            // 不说明「这次失败是取消造成的」。用户点了取消、
            // 同一时刻数据库又出了错——那是**一次真实的失败**，
            // 记成「已取消」会让原因彻底消失。
            let cancelled = e == CANCELLED_MESSAGE;
            if !cancelled && is_cancelled(task_id) {
                tracing::warn!(error = %e, "用户取消期间仍发生一次真实失败，按真实原因记");
            }
            let status = if cancelled {
                task_run::STATUS_CANCELLED
            } else {
                task_run::STATUS_FAILED
            };
            let msg = if cancelled { CANCELLED_MESSAGE.to_string() } else { e };
            let progress_message = if cancelled { "生成已取消" } else { "生成失败" };
            finish_task(
                &pool,
                JOB_GENERATE,
                task_id,
                status,
                &msg,
                progress_message,
                &sink,
            )
            .await;
            return Err(msg);
        }
    };

    // **素材的「被用过次数」加一**：素材是消费的原料，
    // 用户要能从这个数看出哪条是主力素材。
    //
    // **加一失败不影响生成结果**：素材已经用过了，
    // 计数只是统计口径问题，不该让整次生成变成失败。
    if let Target::NewArticle {
        material_id: Some(id),
        ..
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
    let written = write_task_result(&pool, task_id, task_run::STATUS_SUCCESS, &task_message).await;
    on_ready(&ready);
    // **写库失败时进度文案要带上「结果没记上」**——
    // 不能还报喜（用户会以为一切正常，而任务行其实停在 failed）。
    let progress_message = if written {
        "生成完成".to_string()
    } else {
        "生成完成（任务结果未能写入数据库）".to_string()
    };
    emit_terminal_progress(&sink, JOB_GENERATE, task_id, &progress_message);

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
        Target::NewArticle {
            material_id,
            prompt_id,
        } => {
            store_new_article(pool, profile, *material_id, *prompt_id, raw, task_id).await
        }
        Target::Section(edit) => rewrite_section(pool, profile, edit, raw, task_id).await,
    }
}

/// 把整篇生成的结果落成一篇新文章。
///
/// **同步的数据库调用整体搬进 `spawn_blocking`**：
/// 库被写锁占住时（`busy_timeout` 是 5 秒），直接跑在 tokio worker 线程上
/// 会**阻塞一个 worker 最长 5 秒**——那一段时间里这个 worker 什么也干不了。
async fn store_new_article(
    pool: &DbPool,
    profile: &IpProfile,
    material_id: Option<i64>,
    prompt_id: Option<i64>,
    raw: &str,
    task_id: i64,
) -> Result<ArticleReady, String> {
    let (title, content) = generate::split_title_content(raw);
    if title.is_empty() {
        return Err("模型没有输出标题，请重试".to_string());
    }
    // **正文判空用 `trim()`**：判的是「有没有真正的内容」，
    // 不是「字符串长度是不是零」——正文只含空白时也要拒绝。
    if content.trim().is_empty() {
        return Err("模型没有输出正文，请重试".to_string());
    }
    let p = pool.clone();
    let profile = profile.clone();
    let title = title.clone();
    let content = content.clone();
    let (article, report) = tokio::task::spawn_blocking(move || {
        let c = conn(&p)?;
        // **素材归属再校验一次**（命令层已经校验过一遍）：
        // 这一层是**兜底**——将来别的入口调到这里时，不会把别人的素材挂到别人的人设上。
        if let Some(mid) = material_id {
            let m = material_store::get(&c, mid)?;
            if m.ip_id != profile.id {
                return Err("素材不属于该人设".to_string());
            }
        }
        // **历史正文**用来比相似度：新文章不能跟旧文章长得一模一样。
        let history = article_store::history_contents(&c, profile.id, 0, 20)?;

        // **按这篇文章用的那一份版本取字数区间**（理由同 `save_draft`）。
        let word_range = word_range_of(&c, prompt_id)?;
        // **先算，不写**：质检与相似度比对要几十到几百毫秒——
        // 那段时间里用户可能点了取消。
        let (mut draft, report) = generate::build_draft(
            &profile,
            material_id,
            &title,
            &content,
            &history,
            word_range.as_deref(),
        )?;
        // **记下这篇是哪个提示词版本产的**。
        //
        // **在落库前写**：落库之后 article 行就有了 id，
        // 那时再改就得再 UPDATE 一遍。
        draft.prompt_id = prompt_id;

        // **落库前再问一次取消**（终审 P1-7）。
        //
        // **这是整条路上唯一的一道取消检查**：问得太早（比如拿到整篇就问），
        // 问与写之间还隔着质检——那个窗口里取消会被受理、结果却照样落库；
        // 而在这里问，问与写之间**只剩一次 INSERT**。
        //
        // **插库之后还有一个窄窗口**：从插库到任务行变成终态
        // （`write_task_result(SUCCESS)`）之间，任务行还是「执行中」——
        // 那段时间里取消仍会被受理，而文章已经落库了（已登记为推迟项）。
        //
        // **返回的是那个模块级常量**：命令层要靠比对这句话
        // 认出「这次失败是不是取消造成的」（见 `run_generate_job`）。
        if is_cancelled(task_id) {
            return Err(CANCELLED_MESSAGE.to_string());
        }

        // **最后才写**。
        let article = article_store::insert(&c, &draft)?;
        Ok((article, report))
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("落库生成的文章", &e))??;
    Ok(ArticleReady {
        task_id,
        article,
        report,
    })
}

/// 把局部重写的结果回填到原文章。
///
/// **同步的数据库调用整体搬进 `spawn_blocking`**（理由同 `store_new_article`）。
///
/// **重读文章 → 重新换算偏移 → 比对选区原文**：
/// 命令阶段用的是**当时**的正文，这十几秒里用户若又保存了草稿，
/// 被替换的就是**另一段文字**，而提示词里给的还是旧选区。
/// 比对的是**选区文本**（不是整篇正文、也不是长度）——精确、开销小。
async fn rewrite_section(
    pool: &DbPool,
    profile: &IpProfile,
    edit: &SectionEdit,
    raw: &str,
    task_id: i64,
) -> Result<ArticleReady, String> {
    // **解析模型输出**：优先按分隔符协议取正文，取不到才走保守的兜底。
    // **绝不「丢掉第一行」**——改写结果本来就常是一两行短句，
    // 那一行是内容，不是标题（详见 `generate::extract_rewrite_body`）。
    let replacement = generate::extract_rewrite_body(raw);
    if replacement.is_empty() {
        return Err("模型没有输出改写内容，请重试".to_string());
    }
    let p = pool.clone();
    let profile = profile.clone();
    let article_id = edit.article_id;
    let start = edit.start;
    let end = edit.end;
    let selected = edit.selected.clone();
    let replacement = replacement.clone();
    let (updated, report) = tokio::task::spawn_blocking(move || {
        let c = conn(&p)?;
        let article = article_store::get(&c, article_id)?;

        // **选区陈旧比对**：重读文章后重新换算偏移，再比文本。
        // 换算失败也是「文章被改过了」——正文变短了，原来的下标已经越界。
        let stale = || "文章已被修改，请重新选择要重写的段落".to_string();
        let s = generate::utf16_to_byte_offset(&article.content_md, start).ok_or_else(stale)?;
        let e = generate::utf16_to_byte_offset(&article.content_md, end).ok_or_else(stale)?;
        let current = &article.content_md[s..e];
        if current != selected {
            return Err(stale());
        }

        let new_content = generate::replace_utf16_range(&article.content_md, start, end, &replacement)?;

        // **改完要重新质检**：字数、结构、相似度都可能变了。
        let history = article_store::history_contents(&c, article.ip_id, article_id, 20)?;
        // **按这篇文章用的那一份版本取字数区间**（理由同 `save_draft`）。
        let report = quality_report(
            &c,
            &profile,
            article.prompt_id,
            &article.title,
            &new_content,
            &history,
        )?;
        let note = serde_json::to_string(&report).map_err(|e| {
            tracing::error!(error = %e, "序列化质检报告失败");
            "序列化质检报告失败".to_string()
        })?;
        // **写回前再问一次取消**（终审 P1-7）：与整篇生成同一道理。
        // **返回的是那个模块级常量**：命令层要靠比对这句话
        // 认出「这次失败是不是取消造成的」（见 `run_generate_job`）。
        if is_cancelled(task_id) {
            return Err(CANCELLED_MESSAGE.to_string());
        }

        let updated = article_store::update_draft(
            &c,
            article_id,
            &article.title,
            &new_content,
            report.words,
            Some(&note),
            report.sim_score,
        )?;
        Ok::<_, String>((updated, report))
    })
    .await
    .map_err(|e| crate::error::blocked_task_failed("回填改写结果", &e))??;
    Ok(ArticleReady {
        task_id,
        article: updated,
        report,
    })
}

/// 构造正文流式分片。**纯函数**：载荷的形状在这里定死。
///
/// **为什么要抽成纯函数**：这个中继段（模型输出 → 事件载荷）原先散在命令里，
/// **没有任何断言**——键名写错、字段漏掉，要等真机上前端才发现。
/// 抽成纯函数后，跨语言契约 fixture 能对着它断言（见 `tests/stream_contract.rs`）。
pub fn stream_chunk(
    task_id: i64,
    article_id: Option<i64>,
    delta: &str,
    done: bool,
) -> StreamChunk {
    StreamChunk {
        task_id,
        article_id,
        delta: delta.to_string(),
        done,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::llm::TextGenerator;
    use std::future::Future;
    use std::pin::Pin;
    // **名字是 `Ordering`，不是 `AtomicOrdering`**——标准库里没有后者。
    use std::sync::atomic::{AtomicI64, Ordering};

    /// **测试用的任务 id 发放器**。
    ///
    /// **从 9101 开始、全局递增**——保证同一个进程里任何两个测试拿到的 id
    /// 都不相同。
    ///
    /// **为什么必须唯一**：取消标记（`cancelled_tasks`）是**进程全局**的、
    /// 按 task id 索引；而每个测试的临时库都**从 1 开始编号**。
    /// 撞号时，A 测试插进去的取消标记会让 B 测试的作业**提前收场**
    /// （报「生成已取消」而不是本来该报的错），测试于是变成 **flaky** 的。
    ///
    /// **实测**：不修的时候，连跑 50 次会偶发失败（见补丁包 F 的汇报）。
    static NEXT_TEST_TASK_ID: AtomicI64 = AtomicI64::new(9101);

    /// 领一个**全局唯一**的任务 id。
    fn next_test_task_id() -> i64 {
        NEXT_TEST_TASK_ID.fetch_add(1, Ordering::SeqCst)
    }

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
    ///
    /// **id 必须由调用方指定**：见 [`next_test_task_id`] 的说明——
    /// 每个测试的临时库都从 1 开始编号，而取消标记是**进程全局**的、
    /// 按 task id 索引，撞号会让测试变成 flaky 的。
    fn seed_task(pool: &DbPool, id: i64) -> i64 {
        let c = conn(pool).expect("取连接");
        task_run::start_with_id(&c, id, JOB_GENERATE).expect("创建任务").id
    }

    /// **生成成功**：正文落库、质检报告也落库、任务行记成功。
    #[tokio::test]
    async fn a_successful_generation_stores_the_article_and_the_report() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool, next_test_task_id());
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
                target: Target::NewArticle { material_id: None, prompt_id: None },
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
        let task_id = seed_task(&pool, next_test_task_id());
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
                target: Target::NewArticle { material_id: None, prompt_id: None },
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
        let task_id = seed_task(&pool, next_test_task_id());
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
                target: Target::NewArticle { material_id: None, prompt_id: None },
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
        let task_id = seed_task(&pool, next_test_task_id());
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
                target: Target::NewArticle { material_id: None, prompt_id: None },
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

    // ------------------------------------------------------------------
    // 以下是 Task 9 代码质量审查（补丁包 E）带进来的用例。
    // ------------------------------------------------------------------

    /// **闸门超限时，不许留下任何任务记录**。
    ///
    /// **这条守的是「闸门与建任务记录的顺序」**：闸门放在建任务之后的话，
    /// 界面上会多出一条「没跑成」的任务，用户以为模型被叫了、其实没有，
    /// 白白心疼一次配额。
    ///
    /// **为什么现有 4 条用例都杀不掉这个变异**：它们全都跑在「此刻」——
    /// 额度没被用尽，闸门永远放行。把闸门与建任务**对调**，
    /// 这 4 条照样全绿。只有「额度用尽」这一条能把差别显出来。
    #[tokio::test]
    async fn the_daily_budget_blocks_before_a_task_record_is_created() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        // 额度 1 次，先用掉它（`mark_running` 之后才开始计数）。
        let used = task_run::start(&c, JOB_GENERATE).expect("创建任务");
        task_run::mark_running(&c, used.id).expect("标记运行");
        let before = task_run::list(&c, Some(100)).expect("列任务").len();

        let err = create_generate_task(&pool, JOB_GENERATE, "创建生成任务", 1, BUDGET_USAGE_LABEL)
            .await
            .expect_err("额度用尽时应该被拦住");
        assert!(
            err.contains("今日模型调用次数已达上限"),
            "错误文案应说清是今日次数超限，实际: {err}"
        );

        let after = task_run::list(&c, Some(100)).expect("列任务").len();
        assert_eq!(
            after, before,
            "超限时不该留下任务记录（闸门必须在建任务记录之前）"
        );
    }

    /// **闸门放行时，任务记录照常建**（对照上一条）。
    ///
    /// 只钉「拦住」那一侧的话，把闸门改成「永远拒绝」也能过——
    /// 那会让生成功能整个不能用。
    #[tokio::test]
    async fn a_task_record_is_created_when_the_budget_allows_it() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let before = task_run::list(&c, Some(100)).expect("列任务").len();

        let task = create_generate_task(&pool, JOB_GENERATE, "创建生成任务", 5, BUDGET_USAGE_LABEL)
            .await
            .expect("额度够时应该放行");
        assert_eq!(task.status, task_run::STATUS_QUEUED, "新任务是排队中");

        let after = task_run::list(&c, Some(100)).expect("列任务").len();
        assert_eq!(after, before + 1, "放行时应该建一条任务记录");
    }

    /// **局部重写也要问闸门**。
    ///
    /// 局部重写同样是一次真实的上百秒模型请求——不问闸门的话，
    /// 用户可以无限次点「重写这一段」，而闸门一次都不拦。
    ///
    /// **文案里说的是「模型调用」**：两条路径共用 `generate_article`
    /// 这一个计数桶（评论打标也在里头），用户看到的额度就是那一个。
    #[tokio::test]
    async fn a_section_rewrite_also_asks_the_daily_budget() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let used = task_run::start(&c, JOB_GENERATE).expect("创建任务");
        task_run::mark_running(&c, used.id).expect("标记运行");
        let before = task_run::list(&c, Some(100)).expect("列任务").len();

        let err = create_generate_task(&pool, JOB_GENERATE, "创建重写任务", 1, BUDGET_USAGE_LABEL)
            .await
            .expect_err("额度用尽时重写也应该被拦住");
        assert!(
            err.contains("今日模型调用次数已达上限"),
            "错误文案应说清是今日次数超限，实际: {err}"
        );
        let after = task_run::list(&c, Some(100)).expect("列任务").len();
        assert_eq!(after, before, "重写被拦住时也不该留下任务记录");
    }

    /// **取消标记在任务体结束后必须被清掉**。
    ///
    /// **集合不能只进不出**：标记留着的话，集合单调增长，
    /// 而且那个 id 会被**永远**判成「已取消」。
    ///
    /// **这条守的是「守卫活到任务体结束」**：以前清标记靠任务体里一句手写的
    /// `clear_cancelled`——任务体 **panic** 时那句话根本跑不到，
    /// 标记就永远留下了。
    #[tokio::test]
    async fn the_cancel_mark_is_cleared_when_the_task_body_finishes() {
        // **用专门的 id 段（8001）**：这些用例在同一个进程里**并行**跑，
        // 共用同一个全局集合——共用 id 会互相干扰。
        // **不许用 9101 那一段**：那是 `next_test_task_id` 的号段，
        // 别的用例的作业正跑在那些 id 上。
        let task_id = 8001i64;
        mark_cancelled(task_id);
        assert!(is_cancelled(task_id), "取消标记应已插入");

        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_GENERATE).expect("创建任务");
        let sink: ProgressSink = Arc::new(|_| {});
        // 记录任务体运行期间标记的状态——**不能在里面写 assert**：
        // `run_guarded` 会把 panic 接成 `JoinError` 吞掉，断言失败没人看得见。
        let seen_inside = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen2 = seen_inside.clone();

        job::run_guarded(
            pool.clone(),
            JOB_GENERATE,
            task.id,
            async move {
                let _cancel_mark = CancelMark::new(task_id);
                seen2.store(is_cancelled(task_id), std::sync::atomic::Ordering::SeqCst);
            },
            sink,
        )
        .await;

        assert!(
            seen_inside.load(std::sync::atomic::Ordering::SeqCst),
            "前提：任务体运行期间取消标记还在"
        );
        assert!(
            !is_cancelled(task_id),
            "任务体结束后取消标记必须被清掉（集合不能只进不出）"
        );
    }

    /// **任务体 panic 时，取消标记也必须被清掉**。
    ///
    /// 这正是「守卫」相对「手写清理」的全部价值：
    /// panic 时栈展开会跑 `Drop`，而手写的那句清理**跑不到**。
    #[tokio::test]
    async fn the_cancel_mark_is_cleared_even_when_the_task_body_panics() {
        // **专用 id 段（8002）**：理由同上面那条。
        let task_id = 8002i64;
        mark_cancelled(task_id);
        assert!(is_cancelled(task_id), "取消标记应已插入");

        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task = task_run::start(&c, JOB_GENERATE).expect("创建任务");
        let sink: ProgressSink = Arc::new(|_| {});

        job::run_guarded(
            pool.clone(),
            JOB_GENERATE,
            task.id,
            async move {
                let _cancel_mark = CancelMark::new(task_id);
                panic!("任务体炸了");
            },
            sink,
        )
        .await;

        assert!(
            !is_cancelled(task_id),
            "任务体 panic 之后取消标记也必须被清掉"
        );
    }

    /// **取消一个不存在的任务要报错**。
    ///
    /// 以前 `cancel_generate` 不做任何校验：取消一个不存在的 id 也会
    /// **成功返回**，还往集合里塞了一个永远不会被清掉的标记。
    ///
    /// **断言的是确切的那句文案**：命令层拿 `task_run::ERR_NOT_FOUND`
    /// 做**字符串比对**，把「任务不存在」翻成「任务不存在或已被清理」。
    /// 只断 `contains` 的话，domain 那边改了文案也照样绿——
    /// 那样用户会看到「任务不存在」而不是更完整的说法。
    #[test]
    fn cancelling_a_missing_task_is_refused() {
        let (_dir, pool) = temp_pool();
        let err = cancel_task(&pool, 9999).expect_err("不存在的任务不该能取消");
        assert_eq!(
            err, "任务不存在或已被清理",
            "「任务不存在」必须被翻成更完整的说法（domain 的 ERR_NOT_FOUND 与命令层的比对要一起改）"
        );
    }

    /// **取消一个已经结束的任务要报错，而且不许留下取消标记**。
    ///
    /// 「已经结束」的任务没有任务体会来清标记——标记插进去就永远留下了。
    #[test]
    fn cancelling_a_finished_task_is_refused_and_leaves_no_mark() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        // **多建几条**：这些用例在同一个进程里并行跑，而取消标记是**全局**的、
        // 按 task id 索引——**id 必须全局唯一**（见 `next_test_task_id`）。
        let mut ids = Vec::new();
        for _ in 0..5 {
            ids.push(seed_task(&pool, next_test_task_id()));
        }
        let task_id = *ids.last().expect("应有任务");
        task_run::mark_running(&c, task_id).expect("标记运行");
        task_run::finish(&c, task_id, task_run::STATUS_SUCCESS, Some("生成完成，共 12 字"))
            .expect("写成功");

        let err = cancel_task(&pool, task_id).expect_err("已结束的任务不该能取消");
        assert!(
            err.contains("任务已经结束"),
            "应说明任务已经结束，实际: {err}"
        );
        assert!(
            !is_cancelled(task_id),
            "拒绝取消时不该留下取消标记（没有任务体会来清它）"
        );
    }

    /// **正在跑的任务可以取消**（取消标记确实被插进去了）。
    ///
    /// 与上面那条成对：只钉「拒绝」那一侧的话，把 `cancel_task`
    /// 改成「永远拒绝」也能过——那会让取消功能整个不能用。
    #[test]
    fn cancelling_a_running_task_inserts_the_cancel_mark() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task_id = seed_task(&pool, next_test_task_id());
        task_run::mark_running(&c, task_id).expect("标记运行");

        cancel_task(&pool, task_id).expect("正在跑的任务应该能取消");
        assert!(is_cancelled(task_id), "取消标记应已插入");

        // 收尾：清掉标记，别留给别的用例（全局集合是共用的）。
        clear_cancelled(task_id);
    }

    /// **任务在「插标记」与「再读一次」之间跑完了** → 必须拒绝，而且**不许留下标记**。
    ///
    /// 这就是 `cancel_task` 的**第二道**终态校验守的场景：
    /// 第一次读时任务还在跑，插标记的这几毫秒里它跑完了。
    /// - 有第二道校验 → 报「任务已经结束，无需取消」；
    /// - 没有 → **返回 `Ok` 谎报取消成功**，而且取消标记插进去就
    ///   **永远没人清**（任务体早就退出了）。
    ///
    /// **怎么造出这个竞态**：真实时间线上没法稳定复现，所以**注入**一个
    /// 「第一次返回 `running`、第二次返回 `success`」的 reader。
    #[test]
    fn a_task_that_finished_while_the_mark_was_inserted_is_refused() {
        let (_dir, pool) = temp_pool();
        let task_id = next_test_task_id();
        let calls = std::cell::Cell::new(0u32);
        let reader = |_c: &DbConn, _id: i64| -> Result<TaskRun, String> {
            let n = calls.get() + 1;
            calls.set(n);
            let status = if n == 1 {
                task_run::STATUS_RUNNING
            } else {
                task_run::STATUS_SUCCESS
            };
            Ok(TaskRun {
                id: task_id,
                job: JOB_GENERATE.to_string(),
                status: status.to_string(),
                message: None,
                attempt: 1,
                started_at: None,
                ended_at: None,
            })
        };

        let err = cancel_task_with(&pool, task_id, reader)
            .expect_err("任务已经结束，不该报取消成功");
        assert!(
            err.contains("任务已经结束，无需取消"),
            "应说明任务已经结束，实际: {err}"
        );
        assert!(
            !is_cancelled(task_id),
            "拒绝取消时不该留下取消标记（没有任务体会来清它）"
        );
    }

    /// **第二次读失败时，取消标记不许留在集合里**。
    ///
    /// 原来那条错误路径是 `?` 直接返回——**标记留在集合里**。
    /// 行被删（`ERR_NOT_FOUND`）时，那个 id 的标记**永久留在全局集合里**，
    /// 与本模块「集合不能只进不出」的设计前提**直接冲突**。
    #[test]
    fn a_failed_second_read_does_not_leak_the_cancel_mark() {
        let (_dir, pool) = temp_pool();
        let task_id = next_test_task_id();
        let calls = std::cell::Cell::new(0u32);
        let reader = |_c: &DbConn, _id: i64| -> Result<TaskRun, String> {
            let n = calls.get() + 1;
            calls.set(n);
            if n == 1 {
                return Ok(TaskRun {
                    id: task_id,
                    job: JOB_GENERATE.to_string(),
                    status: task_run::STATUS_RUNNING.to_string(),
                    message: None,
                    attempt: 1,
                    started_at: None,
                    ended_at: None,
                });
            }
            Err(task_run::ERR_NOT_FOUND.to_string())
        };

        let err = cancel_task_with(&pool, task_id, reader).expect_err("第二次读失败应报错");
        assert_eq!(
            err, "任务不存在或已被清理",
            "读不到任务时该说的是「任务不存在或已被清理」，实际: {err}"
        );
        assert!(
            !is_cancelled(task_id),
            "读失败时取消标记不许留在集合里（集合不能只进不出）"
        );
    }

    /// **别人的素材不能拿来生成**。
    ///
    /// 不校验归属的话：落库的 `article.ip_id` 是 A、`material_id` 却指向 B，
    /// 素材的「被用过次数」也算到 B 头上。
    #[tokio::test]
    async fn a_material_of_another_persona_is_refused() {
        let (_dir, pool) = temp_pool();
        let a = seed_profile(&pool);
        let b = seed_profile(&pool);
        let material = material_store::add_manual(
            &pool,
            b.id,
            "别人的素材",
            Some("素材正文"),
            None,
            None,
        )
        .expect("录入素材");

        // **命令阶段就该拒绝**（一个模型请求都不发）。
        let err = load_material_for(&pool, a.id, Some(material.id))
            .await
            .expect_err("不该接受别人人设的素材");
        assert!(
            err.contains("素材不属于该人设"),
            "应说明素材不属于该人设，实际: {err}"
        );

        // **落库那一步也要兜住**（命令层之外的入口）。
        let task_id = seed_task(&pool, next_test_task_id());
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok("标题\n\n正文"));
        let err = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: a.clone(),
                req: generate::build_request(
                    &a,
                    &prompt::PromptOptions::default(),
                    "qwen3:14b",
                    0.7,
                    4096,
                ),
                target: Target::NewArticle {
                    material_id: Some(material.id),
                    prompt_id: None,
                },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect_err("落库时也要拦住别人人设的素材");
        assert!(
            err.contains("素材不属于该人设"),
            "应说明素材不属于该人设，实际: {err}"
        );

        // **一条文章都不许落**。
        let c = conn(&pool).expect("取连接");
        assert!(
            article_store::list(&c, a.id, None, None)
                .expect("列文章")
                .is_empty(),
            "素材归属不对时不该落任何文章"
        );

        // **任务行也要写 `failed`**：分类矩阵的另一半——
        // 「落库失败**且没有**取消标记」→ 任务行写 `failed`，原因如实进任务行。
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(
            row.status,
            task_run::STATUS_FAILED,
            "没有取消标记时的落库失败就该写 failed，实际: {}",
            row.status
        );
        let msg = row.message.as_deref().expect("失败的任务行应有说明");
        assert!(
            msg.contains("素材不属于该人设"),
            "真实失败的原因要如实进任务行，实际: {msg}"
        );
        assert!(
            !msg.contains("生成已取消"),
            "没有取消标记时不该被写成取消，实际: {msg}"
        );
    }

    /// **文章在任务跑之前被改过 → 拒绝重写，且原文不被替换**。
    ///
    /// 命令阶段用**当时**的正文把 UTF-16 下标换算成字节偏移；
    /// 任务阶段**重读文章**、再用同一组下标换算。这十几秒里用户若又保存了
    /// 草稿，被替换的就是**另一段文字**，而提示词里给的还是旧选区。
    #[tokio::test]
    async fn a_rewrite_is_refused_when_the_article_changed_in_the_meantime() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let c = conn(&pool).expect("取连接");
        let article = article_store::insert(
            &c,
            &Article {
                ip_id: p.id,
                title: "标题".into(),
                content_md: "第一段原文\n第二段原文".into(),
                content_words: 8,
                ..Default::default()
            },
        )
        .expect("写入文章");

        // **命令阶段算出来的选区**（UTF-16 下标 0..5 → 「第一段原文」）。
        let start = 0usize;
        let end = 5usize;
        let selected = "第一段原文".to_string();

        // 用户在这十几秒里又保存了草稿：正文变了。
        let changed = "改过的第一段\n第二段原文";
        article_store::update_draft(&c, article.id, "标题", changed, 8, None, None).expect("改稿");

        let task_id = seed_task(&pool, next_test_task_id());
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok("改写后的内容"));
        let err = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p.clone(),
                req: build_rewrite_request(
                    &p,
                    &article,
                    &selected,
                    &Settings::default(),
                ),
                target: Target::Section(SectionEdit {
                    article_id: article.id,
                    start,
                    end,
                    selected,
                }),
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect_err("文章被改过之后不该重写");
        assert!(
            err.contains("文章已被修改"),
            "应说明文章已被修改，实际: {err}"
        );

        let after = article_store::get(&c, article.id).expect("读文章");
        assert_eq!(
            after.content_md, changed,
            "原文不该被替换掉——被替换的会是另一段文字"
        );
    }

    /// **模型多吐的标题行不许进正文**。
    ///
    /// 局部重写用的系统段已经换成「只输出这一段正文」，
    /// 可模型未必听话——它若照整篇生成那样多吐一行标题，
    /// 那一行标题会**原样插进文章正文里**。
    #[tokio::test]
    async fn a_rewrite_does_not_put_a_title_into_the_article_body() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let c = conn(&pool).expect("取连接");
        let article = article_store::insert(
            &c,
            &Article {
                ip_id: p.id,
                title: "标题".into(),
                content_md: "第一段原文\n第二段原文".into(),
                content_words: 8,
                ..Default::default()
            },
        )
        .expect("写入文章");

        let start = 0usize;
        let end = 5usize;
        let selected = "第一段原文".to_string();

        let task_id = seed_task(&pool, next_test_task_id());
        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        // **模型不听话**：先吐一行 markdown 标题，再吐正文。
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::ok("## 模型吐的标题\n\n改写后的正文"));
        let ready = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p.clone(),
                req: build_rewrite_request(
                    &p,
                    &article,
                    &selected,
                    &Settings::default(),
                ),
                target: Target::Section(SectionEdit {
                    article_id: article.id,
                    start,
                    end,
                    selected,
                }),
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect("重写");

        assert!(
            !ready.article.content_md.contains("模型吐的标题"),
            "标题不该混进正文，实际: {}",
            ready.article.content_md
        );
        assert!(
            ready.article.content_md.contains("改写后的正文"),
            "改写后的正文应该在，实际: {}",
            ready.article.content_md
        );
        // 被替换掉的确实就是用户选中的那一段。
        assert!(
            ready.article.content_md.contains("第二段原文"),
            "没选中的部分不该被动，实际: {}",
            ready.article.content_md
        );
    }

    // ------------------------------------------------------------------
    // 以下是补丁包 F（代码质量复审）带进来的用例。
    // ------------------------------------------------------------------

    /// **生产路径上真的挂着取消标记的清理守卫**。
    ///
    /// **这条守的是「守卫挂在哪儿」**：守卫原来挂在命令的 async 闭包里——
    /// 那个闭包要 `AppHandle` 驱不动，测试**碰不到**，
    /// 于是把守卫的创建删掉，现在有的测试**照样全绿**。
    /// 守卫下沉到 `run_generate_job` 开头之后，这条路径才**测得到**。
    ///
    /// **顺带钉住「取消标记会被作业消费」**：作业跑完时看到自己被取消了，
    /// 于是报「生成已取消」——而守卫随即把标记清掉（集合不能只进不出）。
    #[tokio::test]
    async fn the_production_path_clears_the_cancel_mark_when_the_job_finishes() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool, next_test_task_id());
        // 先插取消标记：作业跑起来时就会看到自己被取消了。
        mark_cancelled(task_id);
        assert!(is_cancelled(task_id), "前提：取消标记应已插入");

        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> =
            Arc::new(FakeGenerator::ok(&format!("标题\n\n{}", good_body())));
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
                target: Target::NewArticle { material_id: None, prompt_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect_err("被取消的作业应该报「生成已取消」");
        assert!(
            err.contains("生成已取消"),
            "被取消的作业应报「生成已取消」，实际: {err}"
        );

        assert!(
            !is_cancelled(task_id),
            "作业结束后取消标记必须被清掉（守卫挂在生产路径上，集合不能只进不出）"
        );
    }

    /// **进度文案的后缀不该嵌错误详情**。
    ///
    /// **失败原因只进任务行**：进度文案只说「生成失败」。
    /// 任务行是**错误文案**（分句冒号半角），进度文案**不嵌错误详情**——
    /// 两者不在同一条消息里，冒号也就不会混。
    ///
    /// **写库失败时进度文案要补一句「结果没记上」**——
    /// 但那**不是错误详情**：它不带原因，只带一个固定的括号后缀。
    #[tokio::test]
    async fn the_terminal_progress_suffix_does_not_embed_the_error_details() {
        let (_dir, pool) = temp_pool();
        let log = EventLog::new();
        let (_ready_sink, sink) = sinks(&log);

        // **任务行不存在** → 写不进去 → 进度文案要补上那个后缀。
        finish_task(
            &pool,
            JOB_GENERATE,
            987654,
            task_run::STATUS_FAILED,
            "模型服务返回状态码 400",
            "生成失败",
            &sink,
        )
        .await;

        let msg = log.last_terminal_progress();
        assert!(
            msg.contains("生成失败"),
            "进度文案该说清是生成失败，实际: {msg}"
        );
        assert!(
            !msg.contains("400"),
            "错误详情只进任务行，进度文案里不该有，实际: {msg}"
        );
        let suffix = msg.rsplit_once('（').map(|(_, s)| s).unwrap_or("");
        assert_eq!(
            suffix, "任务结果未能写入数据库）",
            "进度文案的后缀不该嵌错误详情（详情只在任务行里），实际: {msg}"
        );
    }

    /// **事件名常量不许漂移**。
    ///
    /// 前端 `src/api/article.ts` 里有一份**手工抄写**的副本
    /// （`STREAM_EVENT` / `READY_EVENT`）——两侧都没有断言这个字面量，
    /// 任一侧漂移，前端就会去订阅**后端永远不发**的事件：
    /// 生成界面一直转圈，而所有测试全绿。
    ///
    /// **两边各钉一半**：前端侧也有一条断言同名常量的测试，
    /// 合起来才抓得住单侧漂移。**只钉一边没有用**——
    /// 另一边改了字面量，照样全绿。
    #[test]
    fn the_event_names_are_pinned() {
        assert_eq!(STREAM_EVENT, "task://stream", "流式正文事件名不许漂移");
        assert_eq!(READY_EVENT, "task://ready", "生成完成事件名不许漂移");
    }

    /// **生成任务的 job 名不许漂移**。
    ///
    /// 进度事件带着 `job` 名，前端要靠它把「生成」的终态与「采集」的终态分开
    /// （前端 `src/api/article.ts` 里有一份**手工抄写**的 `GENERATE_JOB` 副本）。
    ///
    /// 任一侧漂移，前端就会**静默丢掉所有终态进度**——
    /// 界面一直转圈、没有任何报错，而所有测试全绿。
    ///
    /// **两边各钉一半**：前端侧也有一条断言同名常量的测试。
    #[test]
    fn the_job_name_is_pinned() {
        assert_eq!(JOB_GENERATE, "generate_article", "生成任务名不许漂移");
    }

    /// **生产路径要自己去取历史**——新文章必须跟**库里已有**的文章比相似度。
    ///
    /// **为什么这条不能省**：`generate_pipeline.rs` 里那条相似度用例
    /// **自己**调 `history_contents` 再**手传**给 `generate::store_generated`——
    /// 那是**测试路径**。生产路径是 `store_new_article` **自己**取历史，
    /// 再交给 `generate::build_draft`（落库是它**之后**的一步）——
    /// 那条接线一旦断掉（历史取空），**全仓库没有一条断言会红**。
    ///
    /// **所以这条走的是生产入口**：`store_new_article` 两次，
    /// 第二篇必须拿到相似度——历史是它**自己**取的。
    #[tokio::test]
    async fn the_production_path_scores_a_new_article_against_the_stored_ones() {
        let (_dir, pool) = temp_pool();
        let profile = seed_profile(&pool);
        let body = "小步快跑，才是稳稳的进步。\n### 一、先想清楚问题\n### 二、再动手实现\n### 三、回头复盘\n欢迎在评论区留言，一起交流、共同成长！\n";

        // 第一篇：库里还没有别的东西可比。
        let first = store_new_article(
            &pool,
            &profile,
            None,
            None,
            &format!("第一篇\n\n{body}"),
            next_test_task_id(),
        )
        .await
        .expect("第一篇应落库");
        assert!(
            first.article.sim_score.is_none(),
            "库里还没有别的文章，第一篇不该有相似度"
        );

        // 第二篇：正文几乎一样，**生产路径自己**去取历史比。
        let second = store_new_article(
            &pool,
            &profile,
            None,
            None,
            &format!("第二篇\n\n{body}"),
            next_test_task_id(),
        )
        .await
        .expect("第二篇应落库");
        let s = second
            .article
            .sim_score
            .expect("生产路径该自己去取历史比相似度");
        assert!(s > 0.9, "两篇几乎一样，相似度该很高，实际: {s}");
        assert!(
            second.report.notes.iter().any(|n| n.contains("偏高")),
            "应提示相似度偏高，实际: {:?}",
            second.report.notes
        );
    }

    /// **取消过的生成，任务行写 `cancelled` 而不是 `failed`**。
    ///
    /// 用户是自己点的取消——任务中心给它显示红色「失败」是误导（终审 P1-9）。
    ///
    /// **怎么造出「取消过」**：先 `mark_cancelled` 再跑作业。
    /// 作业体跑到「拿到整篇之后」那道检查时会看到标记，走取消那条路。
    #[tokio::test]
    async fn a_cancelled_generation_marks_the_task_cancelled_not_failed() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let ip_id = p.id;
        let task_id = seed_task(&pool, next_test_task_id());
        // **先打上取消标记**：模拟用户在模型吐字期间点了取消。
        mark_cancelled(task_id);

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
        let err = run_generate_job(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p,
                req,
                target: Target::NewArticle { material_id: None, prompt_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect_err("取消过的生成该失败");

        assert_eq!(err, CANCELLED_MESSAGE, "错误文案应是取消: {err}");

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(
            row.status,
            task_run::STATUS_CANCELLED,
            "用户自己点的取消，任务行不该写成失败"
        );

        // **取消没有回执**：前端据此判定这次生成没成。
        assert!(
            !log.tags().iter().any(|t| t == "ready"),
            "取消不该有回执，实际: {:?}",
            log.tags()
        );

        // **取消也不该落库**：正文是取消之后才吐出来的。
        let articles = article_store::list(&c, ip_id, None, None).expect("列文章");
        assert!(
            articles.is_empty(),
            "取消过的生成不该留下文章: {articles:?}"
        );
    }

    /// **落库前要再问一次取消**（终审 P1-7）。
    ///
    /// **为什么这道检查不能省**：拿到整篇之后已经查过一次取消，
    /// 但从那次查问到**真正插库**之间还隔着质检与相似度比对
    /// （几十到几百毫秒）。用户在这个窗口里点取消，取消**被受理**了，
    /// 结果却照样落库——用户看到的是一篇凭空出现的文章。
    ///
    /// **为什么直接测 `store_new_article`**：那正是「查取消 → 插库」
    /// 这一段代码所在的地方；它收 `task_id`，标记在就拒绝。
    #[tokio::test]
    async fn a_cancelled_task_does_not_store_the_article() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = next_test_task_id();
        // **先打上取消标记**：模拟用户在质检的那段时间里点了取消。
        mark_cancelled(task_id);

        let raw = format!("幂等设计三问\n\n{}", good_body());
        let err = store_new_article(&pool, &p, None, None, &raw, task_id)
            .await
            .expect_err("取消过就不该落库");
        assert_eq!(err, CANCELLED_MESSAGE, "错误文案应是取消: {err}");

        let c = conn(&pool).expect("取连接");
        let articles = article_store::list(&c, p.id, None, None).expect("列文章");
        assert!(
            articles.is_empty(),
            "取消过的生成不该留下文章: {articles:?}"
        );

        // **收尾**：取消标记是进程全局的，测完要清掉（别留给别的用例）。
        clear_cancelled(task_id);
    }

    /// **取消过的任务不该被取消第二次**。
    ///
    /// `cancelled` 也是**终态**：取消过的任务再点一次取消，既没意义，
    /// 又会留下一个**永远没人清**的取消标记（没有任务体会来清它）。
    ///
    /// **这条守的是终态清单**：命令层以前自己写了一份 `success` / `failed`，
    /// 漏掉 `cancelled`——domain 那边一加状态，这里就会漏。
    #[test]
    fn cancelling_an_already_cancelled_task_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let task_id = seed_task(&pool, next_test_task_id());
        task_run::mark_running(&c, task_id).expect("标记运行");
        task_run::finish(&c, task_id, task_run::STATUS_CANCELLED, Some("生成已取消"))
            .expect("写取消");

        let err = cancel_task(&pool, task_id).expect_err("取消过的任务不该能取消第二次");
        assert!(
            err.contains("任务已经结束"),
            "应说明任务已经结束，实际: {err}"
        );
        assert!(
            !is_cancelled(task_id),
            "拒绝取消时不该留下取消标记（没有任务体会来清它）"
        );
    }

    /// **取消过、而模型又报错 → 任务行写 `cancelled`，不是 `failed`**。
    ///
    /// **失败场景**：生成中用户点了取消 → 取消被受理、标记入库 →
    /// 但模型客户端没有中断能力，请求继续跑 → 随后它超时／5xx／断流。
    /// 那时用户**已经不要这个结果了**，给他显示红色「失败」是误导
    /// （终审 P1-9）——而且同一个用户动作会因为「模型恰好有没有报错」
    /// 而落到 `cancelled` 或 `failed` 两个状态。
    ///
    /// **错误不许凭空消失**：模型那一次的原始报错进 `tracing`，
    /// 用户可见的文案只说「生成已取消」。
    ///
    /// **为什么现有用例抓不住**：它们都走 `FakeGenerator::ok`（成功分支）。
    #[tokio::test]
    async fn a_cancelled_generation_with_a_failing_model_is_still_cancelled() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool, next_test_task_id());
        // **先打上取消标记**：模拟用户在模型请求还在跑的时候点了取消。
        mark_cancelled(task_id);

        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        // **模型又报错**：取消被受理之后，请求并没有真的停掉。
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
                target: Target::NewArticle { material_id: None, prompt_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect_err("模型报错该失败");

        assert_eq!(
            err, CANCELLED_MESSAGE,
            "取消期间模型报错，错误文案应是取消: {err}"
        );

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(
            row.status,
            task_run::STATUS_CANCELLED,
            "用户自己点的取消，任务行不该写成失败（哪怕模型恰好又报错了）"
        );
        // **模型那一次的报错不许出现在任务行里**：结果本来就要丢弃。
        let msg = row.message.as_deref().expect("取消的任务行应有说明");
        assert!(
            !msg.contains("400"),
            "取消之后不该把模型的原始报错当成失败原因，实际: {msg}"
        );

        // **取消没有回执**：前端据此判定这次生成没成。
        assert!(
            !log.tags().iter().any(|t| t == "ready"),
            "取消不该有回执，实际: {:?}",
            log.tags()
        );

        // **终态进度只说「生成已取消」**（不带模型的原始报错）。
        assert_eq!(
            log.last_terminal_progress(),
            "生成已取消",
            "取消的终态进度该说生成已取消"
        );

        // **收尾**：取消标记是进程全局的，测完要清掉（别留给别的用例）。
        clear_cancelled(task_id);
    }

    /// **一次真实的失败不许被「用户点过取消」吃掉**。
    ///
    /// **失败场景**：用户在「拿到整篇之后」那道检查**之后**点了取消
    /// （标记在场），同一时刻素材归属校验又失败了（数据库出错／
    /// 素材不属于该人设／质检序列化失败……）。那是**一次真实的失败**——
    /// 记成「已取消」的话，原因就彻底消失了，用户只能看到一句
    /// 「生成已取消」，完全不知道出了什么事。
    ///
    /// **所以按「这次失败是不是取消造成的」分**，不按「有没有标记」一刀切：
    /// - 取消检查那条路返回的 → `cancelled`；
    /// - 别的错误 → `failed`，**原错误文案如实进任务行**。
    ///
    /// **怎么造出「取消在那道检查之后被受理」**：真实时间线上掐不准那几十毫秒，
    /// 所以用**测试缝**——它在「拿到整篇之后」那道检查之后、落库之前调用一次，
    /// 缝里把取消标记打上（见 [`run_generate_job_with`]）。
    ///
    /// **怎么造出「这次失败」**：给 A 人设用 B 人设的素材——
    /// `store_new_article` 里的归属兜底会报「素材不属于该人设」。
    /// 那是**系统自己的毛病**，与取消无关。
    ///
    /// **注意归属校验在质检之前**：`store_new_article` 的第一步就是它，
    /// 所以这条失败发生时**质检压根没开始**。
    #[tokio::test]
    async fn a_real_storage_failure_is_not_hidden_by_a_cancellation() {
        let (_dir, pool) = temp_pool();
        let a = seed_profile(&pool);
        let b = seed_profile(&pool);
        // **B 人设的素材**：拿它去生成 A 人设的文章 → 归属兜底会拦住。
        let material = material_store::add_manual(
            &pool,
            b.id,
            "别人的素材",
            Some("素材正文"),
            None,
            None,
        )
        .expect("录入素材");

        let task_id = seed_task(&pool, next_test_task_id());

        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok("标题\n\n正文"));

        // **取消在「拿到整篇之后」那道检查之后被受理**：测试缝在落库前把标记打上。
        let hook: Arc<dyn Fn() + Send + Sync> = Arc::new(move || mark_cancelled(task_id));

        let err = run_generate_job_with(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: a.clone(),
                req: generate::build_request(
                    &a,
                    &prompt::PromptOptions::default(),
                    "qwen3:14b",
                    0.7,
                    4096,
                ),
                target: Target::NewArticle {
                    material_id: Some(material.id),
                    prompt_id: None,
                },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
            Some(hook),
        )
        .await
        .expect_err("素材归属不对就该失败");

        assert!(
            err.contains("素材不属于该人设"),
            "真实失败的原因要如实返回，实际: {err}"
        );

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(
            row.status,
            task_run::STATUS_FAILED,
            "真实失败就该写 failed（不是被「用户点过取消」吃掉）"
        );
        let msg = row.message.as_deref().expect("失败的任务行应有说明");
        assert!(
            msg.contains("素材不属于该人设"),
            "真实失败的原因要如实进任务行，实际: {msg}"
        );
        assert!(
            !msg.contains("生成已取消"),
            "真实失败不该被写成取消，实际: {msg}"
        );

        // **收尾**：取消标记是进程全局的，测完要清掉（别留给别的用例）。
        clear_cancelled(task_id);
    }

    /// **取消过、而模型的输出还不合法 → 任务行写 `cancelled`，不是 `failed`**。
    ///
    /// **失败场景**：生成中用户点了取消 → 取消被受理 → 模型吐回来的东西
    /// 还没有标题（`split_title_content` 拿不到标题）→ 那条路会报
    /// 「模型没有输出标题，请重试」。
    ///
    /// **用户点了取消，任务中心就不该显示红色「失败」**（终审 P1-9）——
    /// 这条用例**钉住「拿到整篇之后」那道检查的存在**：
    /// 没有它，模型输出的毛病会在落库阶段冒出来，
    /// 按「按原因分类」写成 `failed`——P1-9 只是换了个地方冒出来。
    #[tokio::test]
    async fn a_cancelled_generation_with_a_bad_model_output_is_still_cancelled() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let task_id = seed_task(&pool, next_test_task_id());
        // **先打上取消标记**：模拟用户在模型吐字期间点了取消。
        mark_cancelled(task_id);

        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        // **模型输出没有标题**：第一行是空行 → 标题拿不到。
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok("\n只有正文没有标题"));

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
                target: Target::NewArticle { material_id: None, prompt_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
        )
        .await
        .expect_err("取消过就该失败");

        assert_eq!(
            err, CANCELLED_MESSAGE,
            "取消期间模型输出不合法，错误文案应是取消: {err}"
        );

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(
            row.status,
            task_run::STATUS_CANCELLED,
            "用户自己点的取消，任务行不该写成失败"
        );
        let msg = row.message.as_deref().expect("取消的任务行应有说明");
        assert_eq!(
            msg, CANCELLED_MESSAGE,
            "任务行文案该是取消，不是模型输出的毛病，实际: {msg}"
        );
        assert!(
            !msg.contains("模型没有输出标题"),
            "取消之后不该显示模型的毛病，实际: {msg}"
        );

        // **取消没有回执**：前端据此判定这次生成没成。
        assert!(
            !log.tags().iter().any(|t| t == "ready"),
            "取消不该有回执，实际: {:?}",
            log.tags()
        );

        // **收尾**：取消标记是进程全局的，测完要清掉（别留给别的用例）。
        clear_cancelled(task_id);
    }

    /// **取消在模型答完之后被受理 → 什么也不许落库**。
    ///
    /// **失败场景**：用户点取消 → 取消被受理、标记入库 → 模型照旧把整篇吐完 →
    /// 落库阶段那道取消检查（质检之后、插库之前）把它拦下——
    /// 结果不许出现在库里（终审 P1-7）。
    ///
    /// **取消是在「拿到整篇之后」那道检查之后被受理的**：那道检查已经放行，
    /// 取消是在它之后才被受理的；而它是在**质检之后、插库之前**那道检查
    /// 被拦下的——所以结果不许落库。
    ///
    /// **怎么造出「取消在那道检查之后被受理」**：真实时间线上掐不准那几十毫秒，
    /// 所以用**测试缝**——它在「拿到整篇之后」那道检查之后、落库之前调用一次，
    /// 缝里把取消标记打上（见 [`run_generate_job_with`]）。
    #[tokio::test]
    async fn a_cancellation_accepted_after_the_model_answered_stores_nothing() {
        let (_dir, pool) = temp_pool();
        let p = seed_profile(&pool);
        let ip_id = p.id;
        let task_id = seed_task(&pool, next_test_task_id());

        let log = EventLog::new();
        let (ready_sink, sink) = sinks(&log);
        let generator: Arc<dyn TextGenerator> = Arc::new(FakeGenerator::ok(&format!(
            "幂等设计三问\n\n{}",
            good_body()
        )));

        // **取消在「拿到整篇之后」那道检查之后被受理**：测试缝在落库前把标记打上。
        let hook: Arc<dyn Fn() + Send + Sync> = Arc::new(move || mark_cancelled(task_id));

        let req = generate::build_request(
            &p,
            &prompt::PromptOptions::default(),
            "qwen3:14b",
            0.7,
            4096,
        );
        let err = run_generate_job_with(
            GenerateInput {
                pool: pool.clone(),
                generator,
                profile: p,
                req,
                target: Target::NewArticle { material_id: None, prompt_id: None },
                task_id,
            },
            sink,
            Arc::new(|_: &str| {}),
            ready_sink,
            Some(hook),
        )
        .await
        .expect_err("取消过就不该落库");

        assert_eq!(err, CANCELLED_MESSAGE, "错误文案应是取消: {err}");

        let c = conn(&pool).expect("取连接");
        let rows = task_run::list(&c, Some(10)).expect("列任务");
        let row = rows.iter().find(|t| t.id == task_id).expect("任务行");
        assert_eq!(
            row.status,
            task_run::STATUS_CANCELLED,
            "取消的任务行该写 cancelled"
        );

        // **库里没有文章**：取消被受理后不保结果。
        let articles = article_store::list(&c, ip_id, None, None).expect("列文章");
        assert!(
            articles.is_empty(),
            "取消过的生成不该留下文章: {articles:?}"
        );

        // **没有回执**：前端据此判定这次生成没成。
        assert!(
            !log.tags().iter().any(|t| t == "ready"),
            "取消不该有回执，实际: {:?}",
            log.tags()
        );

        // **收尾**：取消标记是进程全局的，测完要清掉（别留给别的用例）。
        clear_cancelled(task_id);
    }

    /// **生成用的是生效版本，且文章记下了用的是哪一版**。
    ///
    /// **这是整个 S7 的验收点**：版本存进库里只是存着，
    /// 生成时不用它就等于没做。
    #[tokio::test]
    async fn the_generated_article_records_the_active_prompt_version() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        // **这个文件里的造人设 helper 叫 `seed_profile`**（不是 `seed_ip`），
        // 而且它**直接返回 `IpProfile`**（不是 `Result`）——不要多写 `.expect(...)`。
        let p = seed_profile(&pool);
        // **建一个并启用的版本**。
        let v = prompt_version::create(&c, p.id, "开头直接给结论", None)
            .expect("建版本");
        prompt_version::activate(&c, v.id).expect("启用");

        let raw = "标题\n\n正文内容";
        let ready = store_new_article(&pool, &p, None, Some(v.id), raw, next_test_task_id())
            .await
            .expect("落库");
        assert_eq!(
            ready.article.prompt_id,
            Some(v.id),
            "文章必须记下用的是哪个提示词版本"
        );
    }

    /// **不传 id 就用这个人生效的那一版**。
    #[test]
    fn without_an_id_the_active_version_is_selected() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let p = seed_profile(&pool);
        let v = prompt_version::create(&c, p.id, "开头直接给结论", None).expect("建版本");
        prompt_version::activate(&c, v.id).expect("启用");

        let got = select_version(&c, p.id, None).expect("选版本");
        assert_eq!(
            got.map(|x| x.id),
            Some(v.id),
            "不传 id 时选中的就是生效的那一版"
        );
    }

    /// **没有生效版本不算错**：返回 `None`。
    #[test]
    fn without_an_active_version_nothing_is_selected() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let p = seed_profile(&pool);

        let got = select_version(&c, p.id, None).expect("选版本");
        assert_eq!(
            got.map(|x| x.id),
            None,
            "没有生效版本时是「没有」，不是错误"
        );
    }

    /// **别人人设的版本要报错**：不许拿它去生成。
    #[test]
    fn a_version_of_another_profile_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let p = seed_profile(&pool);
        let other = seed_profile(&pool);
        let v = prompt_version::create(&c, other.id, "开头直接给结论", None).expect("建版本");

        let err = select_version(&c, p.id, Some(v.id)).expect_err("别人人设的版本要报错");
        assert!(err.contains("提示词版本不属于该人设"), "实际: {err}");
    }

    /// **文章用的字数区间按版本参数取**。
    #[test]
    fn the_word_range_of_an_article_comes_from_its_version() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let p = seed_profile(&pool);
        let v = prompt_version::create(
            &c,
            p.id,
            "开头直接给结论",
            Some(r#"{"wordRange":"5-10 字"}"#),
        )
        .expect("建版本");

        assert_eq!(
            word_range_of(&c, Some(v.id)).expect("取字数区间").as_deref(),
            Some("5-10 字"),
            "版本参数里的字数区间要能被读出来"
        );
        assert_eq!(
            word_range_of(&c, None).expect("取字数区间"),
            None,
            "没有版本就没有自定义区间"
        );
    }

    /// **质检报告按「这篇用的那一份」字数区间判**。
    ///
    /// 整条链：版本参数 → 文章的 `prompt_id` → 质检用的区间。
    #[tokio::test]
    async fn the_report_uses_the_word_range_of_the_version_that_made_the_article() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let p = seed_profile(&pool);
        let v = prompt_version::create(
            &c,
            p.id,
            "开头直接给结论",
            Some(r#"{"wordRange":"5-10 字"}"#),
        )
        .expect("建版本");
        prompt_version::activate(&c, v.id).expect("启用");

        let raw = format!("标题\n\n{}", good_body());
        let ready = store_new_article(&pool, &p, None, Some(v.id), &raw, next_test_task_id())
            .await
            .expect("落库");
        assert!(
            !ready.report.words_ok,
            "正文远超出 5-10 字，不该判合格"
        );
        assert!(
            ready.report.notes.iter().any(|n| n.contains("区间是 5-10 字")),
            "备注里要写明用的是哪一份区间，实际: {:?}",
            ready.report.notes
        );
    }

    /// **存草稿时按「这篇文章用的那一份」版本判字数区间**。
    ///
    /// **为什么这条要有**：存草稿是**另一条**质检入口——
    /// 少接一次，用户在这里看到的「字数不合格」就是假的。
    #[tokio::test]
    async fn the_report_of_a_saved_draft_uses_the_word_range_of_the_version_that_made_the_article() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let p = seed_profile(&pool);
        let v = prompt_version::create(
            &c,
            p.id,
            "开头直接给结论",
            Some(r#"{"wordRange":"5-10 字"}"#),
        )
        .expect("建版本");
        prompt_version::activate(&c, v.id).expect("启用");

        let raw = format!("标题\n\n{}", good_body());
        let ready = store_new_article(&pool, &p, None, Some(v.id), &raw, next_test_task_id())
            .await
            .expect("落库");

        // **存一份与生成时不同的正文**：
        // 生成时落库的是 `split_title_content` 切出来的**正文部分**（不含标题），
        // 这里存的是「标题 + 空行 + 正文」——**字数不一样**。
        // 报告里那个字数就能区分「存草稿时重算了一遍」与「沿用了生成时那份备注」。
        let content = format!("标题\n\n{}", good_body());
        let saved = save_draft_inner(
            &pool,
            ready.article.id,
            "标题".to_string(),
            content.clone(),
        )
        .await
        .expect("存草稿");
        let note = saved.quality_note.unwrap_or_default();
        assert!(
            note.contains("区间是 5-10 字"),
            "存草稿的质检报告要按文章那一版的区间判，实际: {note}"
        );
        // **报告里的字数要跟着刚存的正文走**：
        // 沿用生成时那份备注的话，这里会是生成时的字数（正文部分，不含标题）。
        let words = qc::count_words(&content);
        assert!(
            note.contains(&format!("字数 {words} 高于上限，区间是 5-10 字")),
            "存草稿时要重算一遍质检：报告里的字数要跟着刚存的正文走（{words} 字），实际: {note}"
        );
    }

    /// **局部重写时按「这篇文章用的那一份」版本判字数区间**。
    ///
    /// **为什么这条要有**：局部重写是**第三条**质检入口——
    /// 少接一次，用户在这里看到的「字数不合格」就是假的。
    #[tokio::test]
    async fn the_report_of_a_rewritten_section_uses_the_word_range_of_the_version_that_made_the_article()
    {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let p = seed_profile(&pool);
        let v = prompt_version::create(
            &c,
            p.id,
            "开头直接给结论",
            Some(r#"{"wordRange":"5-10 字"}"#),
        )
        .expect("建版本");
        prompt_version::activate(&c, v.id).expect("启用");

        // **这篇文章是用那一版产的**：`prompt_id` 记在文章行上。
        let article = article_store::insert(
            &c,
            &Article {
                ip_id: p.id,
                prompt_id: Some(v.id),
                title: "标题".into(),
                content_md: "第一段原文\n第二段原文".into(),
                content_words: 8,
                ..Default::default()
            },
        )
        .expect("写入文章");

        // **命令阶段算出来的选区**（UTF-16 下标 0..5 → 「第一段原文」）。
        let ready = rewrite_section(
            &pool,
            &p,
            &SectionEdit {
                article_id: article.id,
                start: 0,
                end: 5,
                selected: "第一段原文".to_string(),
            },
            "改写后的内容",
            next_test_task_id(),
        )
        .await
        .expect("局部重写");

        assert!(
            ready.report.notes.iter().any(|n| n.contains("区间是 5-10 字")),
            "局部重写的质检报告要按文章那一版的区间判，实际: {:?}",
            ready.report.notes
        );
    }
}
