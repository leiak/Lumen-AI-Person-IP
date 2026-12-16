import { defineStore } from 'pinia'
import { computed, onScopeDispose, ref } from 'vue'
import {
  cancelGenerate,
  generateArticle,
  GENERATE_JOB,
  getArticle,
  listArticles,
  parseQualityReport,
  regenerateSection,
  saveDraft,
  READY_EVENT,
  STREAM_EVENT,
} from '../api/article'
/**
 * 进度事件名**从 api 层 import**，不在这里另抄一份。
 *
 * `api/material.ts` 已经导出了它（后端 `commands::job::PROGRESS_EVENT`），
 * 本地再抄一份就是「同一个字面量抄两遍」：抄的那份会漂移，
 * 而漂移的后果是「前端去订阅后端永远不发的事件」。
 */
import { PROGRESS_EVENT } from '../api/material'
import { onEvent } from '../api/events'
import { toastError, withToast } from '../api/client'
import type { Article, ArticleReady, Progress, QualityReport, StreamChunk } from '../types/models'

/**
 * 「早到事件」缓冲的上限。
 *
 * 缓冲只用来应对「终态先于 invoke 返回」那一种竞态，用完即可丢。
 * 应用长时间开着时它会一直涨，所以留个上限。
 */
const EARLY_EVENTS_MAX = 64

/**
 * 终态进度的文案**不止一种**：有「生成失败」「生成已取消」「任务异常中断」
 * 「生成完成」（后端 `commands/article.rs` 的 `finish_task` 与 `run_generate_job`，
 * 以及 `commands/job.rs` 的 panic 分支）。
 *
 * **「生成失败」只是其中一种**，不是唯一的一种。
 *
 * **失败详情在任务行里**（任务中心看），**进度文案本身不带错误详情**——
 * 「生成失败」只有四个字，不带原因。
 *
 * 这里是**错误文案**（不是进度文案）：冒号用半角「: 」，
 * 与 `save_draft` 的错误文案同一口径；一条消息里不许两种冒号并存。
 */
const GENERATE_FAILED = '生成失败，详情见任务中心'

/**
 * 错误文案里有没有中文。
 *
 * **与 `api/client.ts` 的 `withToast` 同一口径**：英文原文只进控制台，
 * 界面上要么显示后端给的中文原因，要么给一句兜底的中文。
 */
function hasChinese(s: string): boolean {
  return /[一-龥]/.test(s)
}

/**
 * 把终态进度里的文案变成创作台的错误文案。
 *
 * **后端给的中文优先**：用户自己点的取消，后端给的是「生成已取消」——
 * 那就显示「生成已取消」，**不要**改写成「生成失败」（那是倒退：
 * 用户会以为出错了，而他刚刚点的就是取消）。
 * 万一后端哪天给了英文，才退回兜底文案（界面只说中文）。
 */
function failureText(msg: string): string {
  if (msg.includes('生成失败')) return GENERATE_FAILED
  return hasChinese(msg) ? msg : GENERATE_FAILED
}

export const useArticleStore = defineStore('article', () => {
  /** 当前人设 id。创作台围绕一个人设工作。 */
  const ipId = ref<number | null>(null)
  /** 文章列表。 */
  const articles = ref<Article[]>([])
  /** 当前编辑的文章。 */
  const current = ref<Article | null>(null)
  /**
   * **正在流式产出的正文**。
   *
   * 生成过程中它比 `current.contentMd` 新——
   * 界面显示的是它，保存时才写回 `current`。
   */
  const streaming = ref('')
  /**
   * 正在流式生成的任务 id。`null` = 没在生成。
   *
   * **不因 `done = true` 的分片而清空**：那份分片只说「流结束了」，
   * 文章与质检报告要等 `task://ready` 事件才到。
   * 提前清空的话，`onReady` 会因为「不是自己那个任务」而把回执丢掉。
   */
  const streamingTaskId = ref<number | null>(null)
  /** 最近一次质检报告。 */
  const report = ref<QualityReport | null>(null)
  /** 最近一次失败的原因（中文）。 */
  const lastError = ref<string | null>(null)
  /** 已发起但还没拿到任务记录的生成次数。 */
  const pendingGenerates = ref(0)

  /** 是否正在生成。 */
  const generating = computed(
    () => pendingGenerates.value > 0 || streamingTaskId.value !== null,
  )

  /** 各事件的退订函数。 */
  let unlistenStream: (() => void) | null = null
  let unlistenReady: (() => void) | null = null
  let unlistenProgress: (() => void) | null = null
  /**
   * **在途的订阅动作**。用来防止并发时重复订阅。
   *
   * 守卫「已经订上了没有」（`unlistenStream` 等）只看得到**上一次 await 之后**的状态：
   * 两个调用在同一个 tick 里进来时，两边都看到「还没订上」→ **各订一遍** →
   * 同一条流式分片被两个 handler 各拼一次（正文变成双份），
   * 而且第一套订阅的退订函数被第二套覆盖，**第一套永远退不掉**。
   *
   * 缓存在途的 promise，两个调用共用同一个 → 只订一遍。
   */
  let listening: Promise<boolean> | null = null
  /** 订阅的「代」。用来防止并发时重复订阅。 */
  let listenGeneration = 0
  /**
   * **早到的完成回执**：invoke 还没回来，回执就到了。
   *
   * 后端 `generate_article` 的顺序是「建任务行 → 起后台任务 → 立刻返回任务记录」，
   * 所以回执完全可能**先于** invoke 的响应到达前端。
   * 这时还不知道自己的任务 id，回执只能先存着，等任务记录回来再认领。
   */
  const earlyReady = new Map<number, ArticleReady>()
  /**
   * **早到的失败**：invoke 还没回来，终态进度就到了。
   *
   * 后端的失败路径**只发终态进度、不发完成回执**（失败详情在任务行里），
   * 所以这条进度是失败时**唯一**的状态收敛点——丢掉它就永远转圈。
   */
  const earlyFailed = new Map<number, string>()

  /**
   * 记一条早到的事件，并给缓冲封顶。
   *
   * **满了就丢最早的一条**：缓冲用完即可丢，但应用长时间开着时它会一直涨。
   */
  function remember<T>(buf: Map<number, T>, taskId: number, value: T): void {
    buf.set(taskId, value)
    while (buf.size > EARLY_EVENTS_MAX) {
      const oldest = buf.keys().next().value
      if (oldest === undefined) break
      buf.delete(oldest)
    }
  }

  /**
   * 退订所有事件监听，并**复位状态**。
   *
   * 退订 = 这些任务的终态我永远收不到，所以必须复位：
   * 不清 `streamingTaskId` 的话，`generating` 会永久为 true——
   * 用户看到的转圈永远不消失，而且没有任何报错。
   */
  function stopListening(): void {
    listenGeneration += 1
    streamingTaskId.value = null
    streaming.value = ''
    // **缓冲里的回执也作废**：退订之后不会再有新的事件来认领它们，
    // 留着只是白占地方。
    earlyReady.clear()
    earlyFailed.clear()
    if (unlistenStream) {
      unlistenStream()
      unlistenStream = null
    }
    if (unlistenReady) {
      unlistenReady()
      unlistenReady = null
    }
    if (unlistenProgress) {
      unlistenProgress()
      unlistenProgress = null
    }
    // **在途的订阅也不算数了**：它 resolve 时会发现自己过期（`listenGeneration` 变了）
    // 而把自己退掉，所以这里清掉缓存，下次重新订阅。
    listening = null
  }

  onScopeDispose(stopListening)

  /** 处理一块流式正文。 */
  function onChunk(c: StreamChunk): void {
    // **只认自己那个任务**：别的事件（别的任务、别的页面）发来的片段不能拼进来。
    // **本页面一次只支持一个生成**（见 `generate()` 的入口守卫），
    // 所以同一时刻只有一个任务在飞——这里防的是「历史任务的迟到片段」。
    if (c.taskId !== streamingTaskId.value) return
    streaming.value += c.delta
  }

  /**
   * 应用一份完成回执：文章、质检报告、流式正文都到位。
   *
   * **不碰 `streamingTaskId`**：清它由调用方决定——
   * 事件到达时该清，早到的回执在 invoke 返回时**不该**设它
   * （那个任务已经结束了，再设上去就永远收不到它的终态，转圈永不消失）。
   */
  function applyReady(ready: ArticleReady): void {
    current.value = ready.article
    report.value = ready.report
    // **生成成功就把流式正文收进正文**：界面上显示的仍是同一段文字，
    // 用户接着编辑的就是这一份。
    streaming.value = ready.article.contentMd
    // **文章已经落库，左边的列表要跟上**——否则用户看不到刚生成的那篇，
    // 只能靠刷新页面才发现。
    // **刷的是「界面正在看」的那个人设的列表**：`ipId` 是 `loadArticles()` 时记下的，
    // 没加载过列表就不刷（`loadArticles` 也得有个 id 才有意义）。
    if (ipId.value !== null) void loadArticles(ipId.value)
  }

  /** 处理「生成完成」回执。 */
  function onReady(ready: ArticleReady): void {
    if (ready.taskId !== streamingTaskId.value) {
      // **早到**：invoke 还没回来，回执就到了。
      // 只在「正在等任务 id」时才存着——不在等的时候收到的是别的任务的历史回执，
      // 存下来是纯浪费。
      if (pendingGenerates.value > 0) {
        remember(earlyReady, ready.taskId, ready)
      }
      return
    }
    streamingTaskId.value = null
    // **成功回执到了 → 同任务 id 的失败记录作废**：
    // 后端成功时是「先发回执、再发终态进度」，两条事件会先后到。
    earlyFailed.delete(ready.taskId)
    applyReady(ready)
  }

  /**
   * 处理生成任务的进度事件。
   *
   * **只用它收尾**：失败的详情在**任务行**里（任务中心看），
   * 进度文案**本身不带错误详情**（「生成失败」只有四个字）。
   *
   * **成功时这条事件会被忽略**：后端**先发完成回执、再发终态进度**，
   * 回执已经把 `streamingTaskId` 清成 `null`了。
   * 于是「终态进度到达时任务 id 还在」= **这次没成**
   * （终态进度的文案有四种：生成失败 / 生成已取消 / 任务异常中断 / 生成完成）。
   */
  function onProgress(p: Progress): void {
    // **job 名从 api 层 import**（`GENERATE_JOB`），不在这里手抄：
    // 后端一改名，前端就会**静默丢掉所有终态进度**——
    // 永久转圈、没有任何报错，而所有测试照样全绿。
    if (p.job !== GENERATE_JOB) return
    if (!p.done) return
    if (p.taskId !== streamingTaskId.value) {
      // **不是自己那个任务**。
      //
      // **本页面一次只支持一个生成**（见 `generate()` 的入口守卫），
      // 同一时刻只有一个任务在飞。于是这条终态进度只有两种来路：
      // - **成功那次的尾巴**：后端**先发完成回执、再发终态进度**，
      //   回执已经把这次收尾了（`streamingTaskId` 已清空）；
      // - **早到的失败**：invoke 还没回来，终态进度就到了。
      //
      // **尾巴进了失败缓冲也没用**：`consumeEarly()` 先查成功缓冲，
      // 认领回执时会连带删掉**同一个 task id** 的失败记录——
      // 那条陈旧记录永远不会被读到。
      //
      // **早到**：只在「正在等任务 id」时才存着——
      // 不在等的时候收到的是别的任务的历史终态，存下来是纯浪费。
      if (pendingGenerates.value > 0) {
        remember(earlyFailed, p.taskId, p.msg)
      }
      return
    }
    // **还没收到回执就收到终态进度 = 这次失败了**。
    streamingTaskId.value = null
    lastError.value = failureText(p.msg)
  }

  /**
   * 订阅三个事件。
   *
   * **在途的订阅 promise 缓存起来**（`listening`）：两个调用在同一个 tick 里
   * 进来时共用同一个 promise → **只订一遍**。
   *
   * **用 `Promise.allSettled`，不是 `Promise.all`**：
   * `Promise.all` 里只要有一个 reject，另外两个**已经装上的订阅**的退订函数
   * 就被整个丢掉（既没赋值也没被调用）→ 它们继续活着，而 `unlistenStream` 等
   * 仍是 `null` → 下次再订一遍 → 现场好几个监听器，
   * 同一条事件被处理两遍（正文变成双份）。
   *
   * 所以：**任一个订阅失败，就把已经装上的那几个退掉**，返回 `false`。
   *
   * **失败要能重试**：不把失败的 promise 永久缓存住（缓存置回 `null`）。
   */
  async function ensureListening(): Promise<boolean> {
    if (unlistenStream && unlistenReady && unlistenProgress) return true
    if (!listening) {
      const gen = listenGeneration
      listening = (async () => {
        const results = await Promise.allSettled([
          onEvent<StreamChunk>(STREAM_EVENT, onChunk),
          onEvent<ArticleReady>(READY_EVENT, onReady),
          onEvent<Progress>(PROGRESS_EVENT, onProgress),
        ])
        // 已经装上的那几个（`allSettled` 保序，与订阅顺序一致）。
        const unsubs = results.flatMap((r) => (r.status === 'fulfilled' ? [r.value] : []))
        // **任一个订阅失败 → 把已经装上的那几个退掉**：
        // 半装着的监听器会把同一条事件处理两遍。
        if (results.some((r) => r.status === 'rejected')) {
          for (const u of unsubs) u()
          // **失败要能重试**：不能把一个失败的 promise 永久缓存住。
          listening = null
          return false
        }
        // 退订发生在订阅 resolve 之前 → 这次订阅作废，立刻退掉。
        if (gen !== listenGeneration) {
          for (const u of unsubs) u()
          return false
        }
        unlistenStream = unsubs[0]
        unlistenReady = unsubs[1]
        unlistenProgress = unsubs[2]
        return true
      })()
    }
    return await listening
  }

  /** 拉文章列表。 */
  async function loadArticles(id: number): Promise<void> {
    ipId.value = id
    const list = await withToast(listArticles(id), '读取文章列表')
    if (list) articles.value = list
  }

  /** 打开一篇文章。 */
  async function selectArticle(id: number): Promise<void> {
    const a = await withToast(getArticle(id), '读取文章')
    if (!a) return
    current.value = a
    streaming.value = a.contentMd
    // **质检报告要从 `qualityNote` 里读出来**：后端把整份报告以 JSON 原文
    // 存进这一列（不新增列）。不读的话「打开一篇已存文章」时质检面板是空的——
    // 明明这篇文章有报告。解析放在 api 层（`parseQualityReport`），
    // 解析不出来就当「没有报告」。
    report.value = parseQualityReport(a.qualityNote)
    lastError.value = null
  }

  /**
   * 任务记录回来之后，先看有没有**早到**的事件。
   *
   * 有 → 这次生成**已经结束了**：不能再把它算成「正在生成」，
   * 否则转圈永远不消失，而且没有任何报错。
   * 没有 → 走正常流程（这次还在跑）。
   *
   * @returns 是否已经提前收尾（是的话调用方不要再设 `streamingTaskId`）。
   */
  function consumeEarly(taskId: number): boolean {
    const ready = earlyReady.get(taskId)
    if (ready) {
      earlyReady.delete(taskId)
      // 成功回执到了 → 同任务 id 的失败记录作废。
      earlyFailed.delete(taskId)
      applyReady(ready)
      return true
    }
    const failedMsg = earlyFailed.get(taskId)
    if (failedMsg !== undefined) {
      earlyFailed.delete(taskId)
      lastError.value = failureText(failedMsg)
      return true
    }
    return false
  }

  /**
   * 发起生成。**立刻返回**，正文在后台流式产出。
   *
   * **本页面一次只支持一个生成**：已经有生成在进行时，
   * 第二次调用**直接拒绝**（连请求都不发）。
   *
   * **为什么不做成真并发**：`streamingTaskId` 只有一个槽，
   * 第二个任务回来时会把第一个的任务 id 顶掉 → 第一个的回执
   * （`42 !== 43`）会被当成「别人的」丢掉 →
   * **文章已经在后端落库了，界面永远不显示**；
   * 第一个失败时更是**一句报错都没有**。
   * 界面也没法同时显示两篇文档，所以不支持并发。
   *
   * **订阅失败就不发起**：没有流式事件就看不到正文，
   * 界面上会是一片空白——比「这次没生成成」更糟。
   *
   * @param ipId 人设 id（**不是文章 id**）。
   */
  async function generate(ipId: number, materialId: number | null): Promise<void> {
    // 记下发起时的订阅代：退订发生在下面 await 的期间时，
    // 终态事件永远收不到，那时不能再把它算成「正在生成」。
    const gen = listenGeneration
    const subscribed = await withToast(ensureListening(), '订阅生成事件')
    if (!subscribed) {
      // **订阅作废 ≠ 订阅失败**：
      // - 订阅失败是真正的故障，`withToast` 已经弹过一句中文；
      // - 订阅作废是「页面在订阅 resolve 之前就离开了」。
      // 两者都用 `false` 表示，调用方分不清，所以这里补一句中文。
      if (gen !== listenGeneration) toastError('本次生成已取消: 页面已离开')
      return
    }
    // **入口守卫在订阅之后**：已有生成在进行 → 拒绝这次（连请求都不发）。
    //
    // **为什么非得排在订阅后面**：守卫要在**订阅成功之后**才判断，
    // 这样两个并发的调用会**先共用同一次订阅**（这正是 `listening`
    // 那个在途缓存要干的活），订阅完成后两个调用才逐个跑下面的守卫。
    //
    // **并发时只有一个能过，靠的是 promise 续体的执行顺序**：
    // 两个调用 await 的是**同一个** promise（`listening` 缓存保证的），
    // 续体按**注册顺序**执行 → 第一个续体先跑 → 它在下一个 await 之前
    // **同步**把 `pendingGenerates` 加上去 → 第二个续体跑到守卫时
    // `generating` 已经是 true → 被拒绝 → **只有一个 invoke 发得出去**。
    //
    // **守卫放在订阅之前**的话，第二个调用在到达 `ensureListening()`
    // 之前就被挡掉了 → 「两个 `ensureListening()` 并发」这个状态
    // 从公开 API **造不出来** → 订阅去重的效果就**测不到**。
    if (generating.value) {
      toastError('已有生成在进行，请等它结束')
      return
    }
    // **错误文案在守卫之后才清**：被拒绝的那次调用**不该**把
    // 第一次的错误文案清掉。
    lastError.value = null
    // **`pendingGenerates` 的语义是「已发起但还没拿到任务记录」**：
    // 它同时也是早到事件缓冲的判据（`pendingGenerates > 0` = 正在等任务 id）。
    // 守卫之后、invoke 之前加：这时请求还没发出去，
    // 本次任务的任何事件都还不可能到 → 语义是准的。
    pendingGenerates.value += 1
    try {
      const task = await withToast(generateArticle(ipId, materialId), '发起生成')
      if (!task) return
      // **终态可能比 invoke 返回先到**（后端先起后台任务、再返回任务记录）。
      // 先认领早到的事件：认领到了就说明这次已经结束了。
      if (consumeEarly(task.id)) return
      if (gen !== listenGeneration) {
        // 退订发生在请求还在飞的时候 → 终态永远收不到 → 不能算成「正在生成」。
        return
      }
      streamingTaskId.value = task.id
      // **这里清空是对的**：生成的是一篇**新文章**，旧正文本来就不该留着。
      // （局部重写正相反——它改的是同一篇，`rewriteSection()` 里**不能**清空。）
      streaming.value = ''
    } finally {
      pendingGenerates.value -= 1
    }
  }

  /**
   * 保存草稿。
   *
   * **命中禁用词时后端会拒绝**：错误文案原样留在 `lastError` 里，
   * 界面据此标红——不改一个字，因为那是后端给的准确原因。
   */
  async function save(title: string, contentMd: string): Promise<boolean> {
    const a = current.value
    if (!a) {
      lastError.value = '没有正在编辑的文章'
      return false
    }
    try {
      const saved = await saveDraft(a.id, title, contentMd)
      current.value = saved
      streaming.value = saved.contentMd
      // **后端在保存时重算了质检**（`save_draft` 会把新报告写回 `quality_note`），
      // 不重新解析的话，面板显示的还是**保存前**那一份——
      // 面板在说一件与库里不一致的事。
      report.value = parseQualityReport(saved.qualityNote)
      // 标题也可能在保存时被改过 → 列表要跟上（与 `applyReady` 同一个理由）。
      if (ipId.value !== null) void loadArticles(ipId.value)
      lastError.value = null
      return true
    } catch (e) {
      const raw = e instanceof Error ? e.message : String(e)
      // **`lastError` 保留后端原文**：那是最准确的原因，界面据此标红。
      lastError.value = raw
      // **但 toast 那一句要走中文判定**（与 `api/client.ts` 的 `withToast` 同一口径）：
      // 英文原文只进控制台，界面上换成一句兜底的中文。
      console.error('[创作台] 保存草稿失败', e)
      toastError(hasChinese(raw) ? raw : '未知原因')
      return false
    }
  }

  /**
   * 局部重写。
   *
   * **区间是 UTF-16 下标**（`textarea.selectionStart` / `selectionEnd`），
   * 原样传给后端——前端**不换算**。
   *
   * **不清空 `streaming`**：局部重写是**改同一篇文章**
   * （后端 `regenerate_section` 是「回填原文章」），
   * 而且它**不是流式**的——新正文到达之前，编辑框里保持原来那段。
   *
   * 清空的话：界面上正文在**点下按钮那一刻**就没了，
   * 失败时更是**永久停在空白**——用户刚才那段正文在界面上消失了，
   * 他会以为改坏了（其实后端根本没改，原文还在库里）。
   * 新正文到了之后 `applyReady` 会整体换掉它。
   */
  async function rewriteSection(start: number, end: number): Promise<void> {
    const a = current.value
    if (!a) return
    // 记下发起时的订阅代：理由与 `generate()` 一样。
    const gen = listenGeneration
    const subscribed = await withToast(ensureListening(), '订阅生成事件')
    if (!subscribed) {
      // **订阅作废 ≠ 订阅失败**：理由与 `generate()` 一样。
      if (gen !== listenGeneration) toastError('本次重写已取消: 页面已离开')
      return
    }
    // **入口守卫在订阅之后**：与 `generate()` 同一条规矩——**一次只支持一个生成**。
    // 排在订阅之后的理由（并发的续体顺序、`listening` 缓存的可测性）
    // 见 `generate()` 里的说明。
    if (generating.value) {
      toastError('已有生成在进行，请等它结束')
      return
    }
    // **错误文案在守卫之后才清**：被拒绝的那次不该把上次的错误文案清掉。
    lastError.value = null
    // **`pendingGenerates` 在守卫之后、invoke 之前加**：理由与 `generate()` 一样
    // （语义是「已发起但还没拿到任务记录」）。
    pendingGenerates.value += 1
    try {
      const task = await withToast(regenerateSection(a.id, start, end), '发起局部重写')
      if (!task) return
      // 早到的终态（回执或失败）同样要认领——理由与 `generate()` 一样。
      if (consumeEarly(task.id)) return
      if (gen !== listenGeneration) return
      streamingTaskId.value = task.id
    } finally {
      pendingGenerates.value -= 1
    }
  }

  /** 取消生成。 */
  async function cancel(): Promise<void> {
    const id = streamingTaskId.value
    if (id === null) return
    const ok = await withToast(cancelGenerate(id), '取消生成')
    if (!ok) return
    toastError('已请求取消，模型会在当前这一段结束后停下')
  }

  return {
    ipId, articles, current, streaming, streamingTaskId, report, lastError, generating,
    loadArticles, selectArticle, generate, save, rewriteSection, cancel,
    stopListening,
  }
})
