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
import { approveArticle } from '../api/publish'
/**
 * 进度事件名**从 api 层 import**，不在这里另抄一份。
 *
 * `api/material.ts` 已经导出了它（后端 `commands::job::PROGRESS_EVENT`），
 * 本地再抄一份就是「同一个字面量抄两遍」：抄的那份会漂移，
 * 而漂移的后果是「前端去订阅后端永远不发的事件」。
 */
import { PROGRESS_EVENT } from '../api/material'
import { onEvent } from '../api/events'
import { hasChinese, toastError, toastInfo, toastSuccess, withToast } from '../api/client'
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
 * 这里是**错误文案**（不是进度文案）：一条消息里不许两种冒号并存。
 *
 * **这一句文案本身不含冒号**：半角「: 」的冒号口径是给**带原因**的
 * 错误文案用的（「动作: 原因」），而这一句只有一句结论、没有原因
 * （原因在任务行里，去任务中心看）。
 */
const GENERATE_FAILED = '生成失败，详情见任务中心'

/**
 * 后端在「任务行没写进去」时给终态进度加的后缀。
 *
 * 后端 `commands/article.rs` 的 `finish_task` 里：写任务行失败时，
 * 进度文案变成 `{progress_message}（任务结果未能写入数据库）`。
 * 于是「生成失败（任务结果未能写入数据库）」
 * 「生成已取消（任务结果未能写入数据库）」都可能出现。
 *
 * **这个后缀必须留着**：它说明**任务行没写进去** →
 * 任务中心里**没有**详情 → **不许**说「详情见任务中心」。
 */
const TASK_RESULT_NOT_SAVED = '任务结果未能写入数据库'

/**
 * 保存草稿失败、且**异常是英文**时的兜底文案。
 *
 * **要自带上下文**：光一个「未知原因」用户不知道是什么失败——
 * 红条上写着「未知原因」、弹出来的也是「未知原因」，两边都只有四个字。
 * 这一句说的是**哪个动作**失败了。
 *
 * **错误文案**：冒号用半角「: 」，一条消息里不许两种冒号并存。
 *
 * **只用于英文兜底**：后端给了中文就**原样**上屏与弹出，不拼前缀
 * （后端给的中文原文一律原样保留，见 `failureText` 的说明）。
 */
const SAVE_FAILED_UNKNOWN = '保存草稿失败: 未知原因'

/**
 * 把终态进度里的文案变成创作台的错误文案。
 *
 * **统一口径：后端给的中文原文一律原样保留**（含「（任务结果未能写入数据库）」这类后缀）。
 * 早先的写法对「生成失败」一律改写成兜底文案，**把后缀丢了**；
 * 而「生成已取消（任务结果未能写入数据库）」却留着整个后缀——
 * 同一类后缀，一种丢一种留。现在**两种都留**。
 *
 * **只有一种例外**：不带后缀的「生成失败」——那种情况下任务行**写进去了**，
 * 失败详情在任务行里（任务中心看），所以补一句「详情见任务中心」。
 *
 * **带后缀的绝不能补这句指引**：恰恰是任务行没写进去的时候，
 * 任务中心里**没有**详情，指过去是死路。
 *
 * **后端给的中文优先**：用户自己点的取消，后端给的是「生成已取消」——
 * 那就显示「生成已取消」，**不要**改写成「生成失败」（那是倒退：
 * 用户会以为出错了，而他刚刚点的就是取消）。
 * 万一后端哪天给了英文，才退回兜底文案（界面只说中文）。
 *
 * **「生成完成」为什么走不到这里**：后端成功时是「**先发完成回执、
 * 再发终态进度**」，回执已经把这次收尾了（`streamingTaskId` 已清成 null），
 * 于是「生成完成」到达时走的是「不是自己那个任务」的分支，被**忽略**。
 * 这个顺序在 Rust 侧**有单测钉着**（后端 `commands/article.rs`）。
 *
 * **万一它真的走到了这里**（`streamingTaskId` 还指着这个任务），
 * 意味着**完成回执丢了**——那这次生成没有文章落到界面上，
 * 只有一句「生成完成」。那是另一个缺陷，不该由这个函数来补。
 */
function failureText(msg: string): string {
  if (!hasChinese(msg)) return GENERATE_FAILED
  // 带「结果没记上」的后缀 → 任务行**没**写进去 → 任务中心里没有详情 →
  // **不许**说「详情见任务中心」。后端原文原样保留。
  if (msg.includes(TASK_RESULT_NOT_SAVED)) return msg
  // 不带后缀的「生成失败」：任务行写进去了 → 详情在任务中心。
  if (msg.includes('生成失败')) return GENERATE_FAILED
  return msg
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

  /**
   * **标题草稿。草稿归 store 管。**
   *
   * **为什么不能放在页面里**：草稿放页面本地时，切换路由会把组件销毁，
   * 两个 ref 跟着没了 → 用户刚敲的字**静默丢失**，没有任何提示。
   * 而 store 是**跨路由存活**的，草稿跟着它走 →
   * 离开页面再回来，编辑框里还是刚才那段。
   */
  const draftTitle = ref('')
  /**
   * **正文草稿。草稿归 store 管**（理由同 `draftTitle`）。
   *
   * 生成期间它装的是**正在流式产出的正文**。
   */
  const draftBody = ref('')
  /**
   * **这次生成/重写是给哪个人设做的。**
   *
   * `null` = **还不知道**（还没开始生成，或已经收尾）。
   *
   * **为什么要它**：生成期间用户可能切到别的人设。那时
   * A 人设的半截正文会出现在 B 的编辑框里——界面在 B 的名下，
   * 内容是 A 的，存也存不进、删也删不掉。
   */
  const streamingIpId = ref<number | null>(null)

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
   * 文章列表的**请求序号**：只有最后一次请求的响应才允许写入列表。
   *
   * **在途请求序号守卫**（先例见 `stores/material.ts` 的 `materialsSeq`
   * 与 `stores/ip.ts` 的 `selectSeq`）。
   *
   * 快速切人设时，甲的请求比乙慢、甲的响应后到 → 列表里是**甲**的文章，
   * 而界面在看**乙**。不看序号的话，这个错位**没有任何报错**。
   */
  let articlesSeq = 0
  /**
   * **「打开单篇」的请求序号**：只有最后一次请求的响应才允许写入编辑态。
   *
   * **在途请求序号守卫**（先例见 `stores/ip.ts` 的 `selectSeq`
   * 与 `stores/material.ts` 的 `materialsSeq`）。
   *
   * 文章列表里点 A、隔几百毫秒点 B → `getArticle(A)` 后到 →
   * `current` = A、编辑框 = A 的正文、列表高亮 A ——
   * 而用户最后点的是 B，被**静默回退**，无报错、无提示。
   */
  let selectSeq = 0

  /**
   * 把草稿与某篇文章对齐。
   *
   * **草稿的生命周期归 store 管**：草稿存在 store 里，跨路由存活，
   * 所以「离开页面再回来」不会把用户没保存的字弄丢。
   *
   * @param a 文章；`null` 表示**没有正在编辑的文章**（草稿清空）。
   */
  function syncDraft(a: Article | null): void {
    if (a == null) {
      draftTitle.value = ''
      draftBody.value = ''
      return
    }
    draftTitle.value = a.title
    draftBody.value = a.contentMd
  }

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
   *
   * **草稿的口径：只回退正文，不动标题**——理由见下面那段注释。
   */
  function stopListening(): void {
    // **bump 必须与 `listening = null` 成对**：作废分支不再兜底
    // （终审 P2-17 已把那行恒假的守卫删了）——
    // 只 bump 不清缓存、且**若 bump 时那次订阅还在途**的话，
    // `listening` 里会留着一个已经 resolve(false) 的 promise，
    // 之后每次 `ensureListening()` 都 `await` 它、恒返回 false，
    // 用户再点「生成」／「重写」**什么也不发生、连报错都没有**。
    listenGeneration += 1
    streamingTaskId.value = null
    // **正文回到当前文章的正文**（与生成失败那条路径同口径）：
    // 退订之后半截正文**永远收不到后续分片**，
    // 留着它就是一段**残缺**的文章摆在编辑框里。
    streaming.value = current.value?.contentMd ?? ''
    // **草稿正文跟 `streaming` 同一口径**：生成期间草稿里装的是**流式正文**，
    // 退订后那半截再也收不到后续分片 → 回退到当前文章的正文。
    //
    // **这不丢用户的东西**：用户自己敲的字在**生成开始时**就已经被清掉了
    // （见 `generate()` 里的 `syncDraft(null)`），草稿里此时装的是流式正文。
    draftBody.value = streaming.value
    // **标题原样保留**：那是用户自己敲的字，**退订事件没有资格销毁它**。
    //
    // **为什么不能在退订时清草稿**：`stopListening` 是**对外导出**的，
    // 将来页面在 `onUnmounted` 里调它时，
    // 清草稿会把 P0-1 刚修好的「切页丢字」重新引进来。
    // **这次生成也作废了**：归属不明的分片不许再拼进来。
    streamingIpId.value = null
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
    // **别人人设的分片不许拼进来**：生成期间用户可能切到别的人设。
    // 那样的话，甲人设的半截正文会出现在乙的编辑框里——
    // 界面在乙的名下，内容是甲的，存也存不进、删也删不掉。
    //
    // **`ipId` 为 null 是「还不知道在看谁」→ 放行**，
    // 与 `applyReady` 的既有口径一致。
    if (
      streamingIpId.value !== null &&
      ipId.value !== null &&
      streamingIpId.value !== ipId.value
    ) {
      return
    }
    streaming.value += c.delta
    // **草稿跟着流式正文走**：生成期间编辑框显示的就是这段正文。
    // 这样离开页面再回来时，编辑框里是**正在生成的那一段**，
    // 而不是上一段。
    draftBody.value = streaming.value
  }

  /**
   * 应用一份完成回执：文章、质检报告、流式正文都到位。
   *
   * **不碰 `streamingTaskId`**：清它由调用方决定——
   * 事件到达时该清，早到的回执在 invoke 返回时**不该**设它
   * （那个任务已经结束了，再设上去就永远收不到它的终态，转圈永不消失）。
   *
   * **回执属于别的人设时不许落进编辑态**：生成期间用户可能切到别的人设。
   * 这时把回执写进编辑框，界面上会出现「一篇属于别人人设的文章」，
   * 而左栏列表是当前人设的——用户改一改点保存，就会写回**原来那个人设**名下。
   *
   * 文章**已经落库**了（后端写的），切回原人设就能在列表里看到。
   */
  function applyReady(ready: ArticleReady): void {
    if (ipId.value !== null && ready.article.ipId !== ipId.value) {
      // **这不是错误**：文章已经生成成功了，只是它属于别的人设。
      // 所以用**中性**提示（不是红色错误条），也不用半角冒号。
      toastInfo('文章已在原人设下生成完成，切回原人设就能看到')
      // **拒收时要把流式正文清掉**：编辑框里那段是**别人人设**的内容，
      // 留着它就是在当前人设的名下显示别人的半截文章——
      // 存也存不进、删也删不掉。
      streaming.value = current.value?.contentMd ?? ''
      draftBody.value = streaming.value
      // **这次生成已经收尾了**：归属作废，迟到的分片不许再拼进来。
      streamingIpId.value = null
      return
    }
    current.value = ready.article
    report.value = ready.report
    // **生成成功就把流式正文收进正文**：界面上显示的仍是同一段文字，
    // 用户接着编辑的就是这一份。
    streaming.value = ready.article.contentMd
    // **草稿与库里那篇对齐**：编辑框里显示的正文要跟着换过去。
    syncDraft(ready.article)
    // **文章已经落库，左边的列表要跟上**——否则用户看不到刚生成的那篇，
    // 只能靠刷新页面才发现。
    // **刷的是「界面正在看」那个人设的列表**：`ipId` 是 `loadArticles()` 时记下的，
    // 没加载过列表就不刷（`loadArticles` 也得有个 id 才有意义）。
    if (ipId.value !== null) void loadArticles(ipId.value)
    // **这次生成收尾了**：归属作废，迟到的分片不许再拼进来。
    streamingIpId.value = null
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
    // **把编辑框拉回当前文章**：流式吐出来的半截正文**不属于任何一篇**
    // （生成的是**新**文章，`current` 还是上一篇）。
    // 不清掉的话，编辑框里留的是半截正文，用户一点「保存」
    // 就把它写进**上一篇**——已保存的原文被覆盖。
    streaming.value = current.value?.contentMd ?? ''
    // **草稿跟着一起回到当前文章的正文**（与 `streaming` 同一口径）。
    draftBody.value = streaming.value
    // **这次生成收尾了**：归属作废，迟到的分片不许再拼进来。
    streamingIpId.value = null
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
   * 所以：**任一个订阅失败，就把已经装上的那几个退掉**，并**把失败抛出去**。
   *
   * **订阅失败要抛出去**（与 `stores/material.ts` 的 `ensureListening` 同一口径）：
   * 调用方用 `withToast` 包着，会弹一句**中文**（「订阅生成事件失败: …」）。
   * 静悄悄返回的话，用户点了「生成」界面毫无动静，像按钮坏了。
   * **「订阅作废」（页面在 resolve 之前就走了）不是错误**：那一条返回 `false`，
   * 由调用方单独说一句「本次生成已取消」。
   *
   * **失败要能重试**：不把失败的 promise 永久缓存住（缓存置回 `null`）。
   */
  async function ensureListening(): Promise<boolean> {
    if (unlistenStream && unlistenReady && unlistenProgress) return true
    if (!listening) {
      const gen = listenGeneration
      /**
       * **这一次订阅的身份**：失败时用它判断「缓存里装的还是不是我」。
       *
       * 写成 `let` + 先给 `null`：闭包里读它时它已经赋值了
       * （闭包在第一个 `await` 之后才继续跑，而赋值在那之前就完成了）。
       */
      let mine: Promise<boolean> | null = null
      mine = (async () => {
        const results = await Promise.allSettled([
          onEvent<StreamChunk>(STREAM_EVENT, onChunk),
          onEvent<ArticleReady>(READY_EVENT, onReady),
          onEvent<Progress>(PROGRESS_EVENT, onProgress),
        ])
        // 已经装上的那几个（`allSettled` 保序，与订阅顺序一致）。
        const unsubs = results.flatMap((r) => (r.status === 'fulfilled' ? [r.value] : []))
        // **先判「作废」**：退订发生在订阅 resolve 之前 → 这次订阅作废。
        //
        // **作废要排在「失败」前面**：订阅**既失败又被退订作废**时，
        // 「订阅失败」那句话**没有接收者**（页面已经走了），
        // 而「本次生成已取消」才是用户该看到的那一句。
        // 故障不会丢——`stopListening()` 已经把 `listening` 缓存清掉，
        // 下一次进页面重订阅时会重新报失败。
        if (gen !== listenGeneration) {
          for (const u of unsubs) u()
          // **这里不需要清 `listening`**：作废分支只可能在 `stopListening()`
          // 之后到达（`listenGeneration` 只在那里 bump），而 `stopListening()`
          // 末尾已经把 `listening` 清成 null 了——
          // 此刻它要么是 **null**（清掉之后还没人重订），要么是**后来那次**的
          // promise；两种情况都不是自己那个。
          // 所以原先那行 `listening === mine` 恒为 false，是**恒假的死代码**（终审 P2-17）。
          return false
        }
        // **任一个订阅失败 → 把已经装上的那几个退掉**：
        // 半装着的监听器会把同一条事件处理两遍。
        if (results.some((r) => r.status === 'rejected')) {
          for (const u of unsubs) u()
          // **只有自己仍是当前那一次**才清缓存：
          // 不然会把后来那次订阅的缓存冲掉 → 下次再订一遍 → 重复订阅 → 正文双份。
          // （中途发生过 `stopListening()` 说明那次已经把缓存清了，轮不到这里再清。）
          if (listening === mine) listening = null
          // **失败抛出去**：由调用方的 `withToast` 弹一句中文。
          throw new Error('无法订阅事件')
        }
        unlistenStream = unsubs[0]
        unlistenReady = unsubs[1]
        unlistenProgress = unsubs[2]
        return true
      })()
      listening = mine
    }
    return await listening
  }

  /**
   * 拉文章列表。
   *
   * **换人设就换列表空间**（先例见 `stores/material.ts` 的 `loadMaterials()`）：
   * 换人设时把列表、当前文章、质检报告、流式正文**一起清空**。
   *
   * **为什么编辑态也要清**：编辑框里若还留着上一个人设那篇的正文，
   * 用户改一改点保存 → **写回上一个人设名下**。用户以为在写新人设的东西。
   *
   * **清空要趁在请求之前**：请求失败时列表不会更新，旧行会一直赖着——
   * 那正是本条要防的错位。
   *
   * **同一个人设重复加载不清**：`applyReady()` 刷列表走的就是这条路，
   * 清了会把用户正在看的东西抹掉。
   *
   * **在途请求序号守卫**：快速切人设时，甲的请求比乙慢、甲的响应后到 →
   * 列表里是甲的文章，而界面在看乙。看序号的话，这个错位**没有任何报错**。
   * 守卫**只管请求回填**——上面那段清空是**同步**的（在 await 之前），
   * 不受守卫影响。
   */
  async function loadArticles(id: number): Promise<void> {
    if (ipId.value !== id) {
      ipId.value = id
      articles.value = []
      current.value = null
      report.value = null
      streaming.value = ''
      // **草稿也要清**：编辑框里若还留着上一个人设的正文，
      // 用户改一改点保存 → **写回上一个人设名下**。用户以为在写新人设的东西。
      syncDraft(null)
      // **让在途的「打开某一篇」作废**：切换人设之后，
      // 之前那次打开文章的响应回来时若无条件写回编辑态，
      // 就会把**上一个人设**的文章摆到新人设的界面上。
      //
      // **同一个人设的列表刷新不要 bump**：那是 `applyReady()` 走的路，
      // bump 了会把用户正在看的那篇的在途请求作废。
      selectSeq += 1
    }
    // **序号在请求发出之前取**：晚到的旧响应会发现自己过期（`seq !== articlesSeq`），
    // 于是**不许**写回列表。
    const seq = ++articlesSeq
    const list = await withToast(listArticles(id), '读取文章列表')
    if (seq !== articlesSeq) return
    if (list) articles.value = list
  }

  /**
   * 打开一篇文章。
   *
   * **生成进行中不许换文章**：`streaming` 是**流式正文缓冲区**，
   * 而 `onChunk` 只按 `taskId` 放行、**不看** `streaming` 里装的是谁的内容。
   * 中途换文章 → 下一片分片会**拼在别篇文章的正文后面** →
   * 点「保存」把混合文本写进那篇文章，那篇文章被覆盖。
   */
  async function selectArticle(id: number): Promise<void> {
    if (generating.value) {
      // **不静默**：用户点了没反应，只当是按钮坏了。
      toastError('已有生成在进行，请等它结束')
      return
    }
    // **序号在请求发出之前取**：晚到的旧响应会发现自己过期。
    const seq = ++selectSeq
    const a = await withToast(getArticle(id), '读取文章')
    // **在途请求序号守卫**：后到的旧响应会发现自己过期（`seq !== selectSeq`），
    // 于是**不许**写回编辑态——用户最后点的是哪篇，界面上就该是哪篇。
    if (seq !== selectSeq) return
    if (!a) return
    current.value = a
    streaming.value = a.contentMd
    // **草稿与这篇文章对齐**（草稿归 store 管，跨路由存活）。
    syncDraft(a)
    // **质检报告要从 `qualityNote` 里读出来**：后端把整份报告以 JSON 原文
    // 存进这一列（不新增列）。不读的话「打开一篇已存文章」时质检面板是空的——
    // 明明这篇文章有报告。解析放在 api 层（`parseQualityReport`），
    // 解析不出来就当「没有报告」。
    report.value = parseQualityReport(a.qualityNote)
    lastError.value = null
  }

  /**
   * **批准当前这篇文章**（`draft → approved`）。
   *
   * **成功后要换掉当前那篇与列表里那一条**：状态变了，
   * 界面上的状态标签与「批准」按钮的显示都靠它——
   * 不换的话按钮还在，用户会再点一次（那是一次没用的点击——
   * 后端对「已批准」的文章是**幂等**的，不报错，但也不会推进状态）。
   *
   * **不改草稿**：批准不改标题与正文，编辑框里的内容**一个字都不该动**。
   */
  async function approveCurrent(): Promise<boolean> {
    const a = current.value
    if (!a) return false
    const updated = await withToast(approveArticle(a.id), '批准文章')
    if (!updated) return false
    current.value = updated
    articles.value = articles.value.map((x) => (x.id === updated.id ? updated : x))
    toastSuccess('已批准')
    return true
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
   * @param personaId 人设 id（**不是文章 id**）。
   *
   * **与 store 里的 `ipId` ref 不是一回事**：
   * - `ipId`（ref）= **界面正在看的人设**（`loadArticles()` 记下的那个）；
   * - `personaId`（形参）= **这次给谁生成**。
   *
   * 早先形参也叫 `ipId`，把 store 里那个 ref **遮蔽**了——
   * 函数体里一写 `ipId.value` 拿到的就是形参（一个 number），不是 ref。
   * 眼下没出事只是因为函数体里没用到 `ipId.value`；改名把这个坑填掉。
   */
  async function generate(personaId: number, materialId: number | null): Promise<void> {
    // 记下发起时的订阅代：退订发生在下面 await 的期间时，
    // 终态事件永远收不到，那时不能再把它算成「正在生成」。
    const gen = listenGeneration
    const subscribed = await withToast(ensureListening(), '订阅生成事件')
    if (!subscribed) {
      // **订阅作废 ≠ 订阅失败**：
      // - 订阅失败是真正的故障：`ensureListening()` 把失败**抛出去**，
      //   `withToast` 已经弹过一句中文（「订阅生成事件失败: …」）；
      // - 订阅作废是「页面在订阅 resolve 之前就离开了」，那**不是错误**，
      //   返回 `false`，不弹「失败」。
      // 两者都会走到这里，所以要分清：**只有作废那一种才由这里说话**。
      //
      // **这是中性提示，不是错误**：页面走了，这次生成本来就没跑起来，
      // 没有谁做错了什么。所以用 `toastInfo`，也不用半角冒号。
      if (gen !== listenGeneration) toastInfo('本次生成已取消，页面已离开')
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
    // **上一次那份质检报告这时已经过期了**：它说的是**上一篇**，
    // 而屏幕上现在**什么都没有**——留着它就是在说一件不存在的事。
    report.value = null
    // **`pendingGenerates` 的语义是「已发起但还没拿到任务记录」**：
    // 它同时也是早到事件缓冲的判据（`pendingGenerates > 0` = 正在等任务 id）。
    // 守卫之后、invoke 之前加：这时请求还没发出去，
    // 本次任务的任何事件都还不可能到 → 语义是准的。
    pendingGenerates.value += 1
    try {
      const task = await withToast(generateArticle(personaId, materialId), '发起生成')
      if (!task) return
      // **终态可能比 invoke 返回先到**（后端先起后台任务、再返回任务记录）。
      // 先认领早到的事件：认领到了就说明这次已经结束了。
      if (consumeEarly(task.id)) return
      if (gen !== listenGeneration) {
        // 退订发生在请求还在飞的时候 → 终态永远收不到 → 不能算成「正在生成」。
        return
      }
      streamingTaskId.value = task.id
      // **记下这次生成是给谁做的**：生成期间用户可能切到别的人设，
      // 那时迟到的分片不许拼进当前人设的编辑框（见 `onChunk`）。
      streamingIpId.value = personaId
      // **这里清空是对的**：生成的是一篇**新文章**，旧正文本来就不该留着。
      // （局部重写正相反——它改的是同一篇，`rewriteSection()` 里**不能**清空。）
      streaming.value = ''
      // **草稿（标题与正文）一起清**：生成的是一篇**新文章**，
      // 旧正文本来就不该留着；**标题也一起清**——
      // 否则「当前没有文章」时用户敲的标题会**留在标题框里**，
      // 而正文框是空的，一屏自相矛盾。
      //
      // **这不会丢用户的字**：`Studio.vue` 的 `onGenerate` 里有 `dirty` 守卫，
      // 有未保存的改动时那次生成**根本发不出去**。
      // 所以能走到这里时，标题草稿要么等于当前文章的标题、要么压根没有当前文章。
      syncDraft(null)
    } finally {
      pendingGenerates.value -= 1
    }
  }

  /**
   * 保存草稿。
   *
   * **命中禁用词时后端会拒绝**：错误文案原样留在 `lastError` 里，
   * 界面据此标红——不改一个字，因为那是后端给的准确原因。
   *
   * **生成进行中不许保存**：生成期间 `current` 仍然是**上一篇打开的文章**，
   * 而页面传给这里的正文跟着 `art.streaming` 走 →
   * 保存下来的是那段**正在生成的正文**，写进了上一篇。
   * 而且生成期间保存的语义本来就不成立：回执一到，正文会被整体换掉。
   *
   * **响应落地前先判身份**：保存期间 `generating` 一直是 false，
   * 所以「点保存 → 立刻点另一篇文章」是**可达**的。
   * 那时 `current` 已经被换成 B，保存响应回来若无条件写回 →
   * 用户选 B 的动作被**静默回滚**、B 里刚敲的字被覆盖。跨人设更糟。
   *
   * 身份判定分**三层**看：
   * - **还是同一篇吗**（`current.value?.id === a.id`）？
   *   「换了人设还留着上一篇」这种情况**这一条就拦住了**——
   *   `loadArticles` 在换人设时会把 `current` 清成 null。
   * - **还没加载过人设列表**（`ipId.value === null`）？
   *   这是「**还不知道在看谁**」，**不是**「换了人设」→ **不拦**。
   *   这时候根本没有「换了人设」这回事。
   * - **还在同一个人设下**（`ipId.value === a.ipId`）？
   *   这一条是**多一道**的纵深检查。
   *
   * **列表刷新与错误文案清空照旧**：保存确实成功了，列表要跟上。
   */
  async function save(title: string, contentMd: string): Promise<boolean> {
    if (generating.value) {
      lastError.value = '生成正在进行，暂时不能保存'
      toastError('生成正在进行，暂时不能保存')
      return false
    }
    const a = current.value
    if (!a) {
      lastError.value = '没有正在编辑的文章'
      return false
    }
    try {
      const saved = await saveDraft(a.id, title, contentMd)
      // **判身份**：还是同一篇 **且**（还没加载过人设列表 **或** 还在同一个人设下）。
      const sameArticle = current.value?.id === a.id
      // **`ipId` 为 null 不拦**：那是「还不知道在看谁的人设」，不是「换了人设」。
      const samePersona = ipId.value === null || ipId.value === a.ipId
      if (sameArticle && samePersona) {
        current.value = saved
        streaming.value = saved.contentMd
        // **草稿要跟库里那篇对齐**。
        //
        // **必须**：用户可能输入了带首尾空白的标题，服务端会 trim；
        // 不同步的话，保存成功后草稿仍与库里那篇不一致 →
        // 界面还在说「有未保存的改动」，而正文明明已经存进去了。
        syncDraft(saved)
        // **后端在保存时重算了质检**（`save_draft` 会把新报告写回 `quality_note`），
        // 不重新解析的话，面板显示的还是**保存前**那一份——
        // 面板在说一件与库里不一致的事。
        report.value = parseQualityReport(saved.qualityNote)
      }
      // 标题也可能在保存时被改过 → 列表要跟上（与 `applyReady` 同一个理由）。
      if (ipId.value !== null) void loadArticles(ipId.value)
      lastError.value = null
      return true
    } catch (e) {
      const raw = e instanceof Error ? e.message : String(e)
      // **`lastError` 走中文判定**（与 `api/client.ts` 的 `withToast` 同一口径）：
      // 页面是 `<n-alert>{{ art.lastError }}</n-alert>`，**原样上屏**。
      // Tauri 框架级的错误（参数键不对、命令找不到）是英文，
      // 直接糊在红条上就成了「英文原文进界面」——
      // 英文原文只进控制台，界面上换成一句兜底的中文。
      //
      // **后端给的中文一律原样保留**（不拼前缀）：那是后端给的准确原因，
      // 改写它就丢信息了（与 `failureText` 的「后端给的中文优先」同一口径）。
      // **只有英文兜底才由我们自己拼**：这一句要**自带上下文**——
      // 光一个「未知原因」用户不知道是什么失败（红条与 toast 都只有四个字）。
      lastError.value = hasChinese(raw) ? raw : SAVE_FAILED_UNKNOWN
      console.error('[创作台] 保存草稿失败', e)
      // **两个通道用同一个字符串**：红条上写什么，弹出来就是什么。
      toastError(hasChinese(raw) ? raw : SAVE_FAILED_UNKNOWN)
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
    if (!a) {
      // **与 `save()` 同一口径**（那里也是写 `lastError`）：
      // 同一情形下两套口径不齐，是「这个按钮怎么没反应」的来源。
      //
      // **不弹 toast**：页面的 `onRewrite` 自己已经有一道守卫会弹
      // 「先打开一篇文章」，store 再弹一句就是**两条**。
      lastError.value = '没有正在编辑的文章'
      return
    }
    // 记下发起时的订阅代：理由与 `generate()` 一样。
    const gen = listenGeneration
    const subscribed = await withToast(ensureListening(), '订阅生成事件')
    if (!subscribed) {
      // **订阅作废 ≠ 订阅失败**：理由与 `generate()` 一样。
      // **这是中性提示，不是错误**：与「本次生成已取消」同一口径。
      if (gen !== listenGeneration) toastInfo('本次重写已取消，页面已离开')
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
      // **局部重写改的是当前文章**，它属于当前人设——
      // 归属就是当前文章归属的那个人设。
      streamingIpId.value = a.ipId
    } finally {
      pendingGenerates.value -= 1
    }
  }

  /**
   * 取消生成。
   *
   * **取消不是「立刻停下」**：后端 `commands/article.rs` 里，
   * 取消标记只在**整篇返回之后**才检查（一次 `await` 中途砍流会漏掉半个响应），
   * 所以模型会把这一篇跑完，token 与当日次数闸门照扣，最后结果被丢弃、
   * 任务标成「生成已取消」。**这一轮等于白跑**，文案必须说清楚。
   *
   * **没有可取消的任务时不静默**：invoke 还没返回的窗口里
   * `streamingTaskId` 还是 null，用户点「取消」毫无反应，像按钮坏了。
   */
  async function cancel(): Promise<void> {
    const id = streamingTaskId.value
    if (id === null) {
      toastError(
        generating.value
          ? '生成还在发起中，暂时不能取消'
          : '当前没有正在进行的生成',
      )
      return
    }
    const ok = await withToast(cancelGenerate(id), '取消生成')
    if (!ok) return
    toastInfo('已请求取消，模型会把这一篇跑完才作废，这次的结果不会保留')
  }

  return {
    ipId, articles, current, streaming, streamingTaskId, report, lastError, generating,
    draftTitle, draftBody, streamingIpId,
    loadArticles, selectArticle, generate, save, rewriteSection, cancel, approveCurrent,
    stopListening,
  }
})
