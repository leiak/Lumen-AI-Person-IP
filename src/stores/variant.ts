import { defineStore } from 'pinia'
import { computed, onScopeDispose, ref } from 'vue'
import {
  copyToClipboard,
  exportArticle,
  listVariants,
  REWRITE_JOB,
  rewriteArticle,
  VARIANT_EVENT,
  VARIANT_READY_EVENT,
} from '../api/article'
import { PROGRESS_EVENT } from '../api/material'
import { onEvent } from '../api/events'
import { hasChinese, toastError, toastInfo, toastSuccess, withToast } from '../api/client'
import type {
  Platform,
  PlatformVariant,
  Progress,
  VariantChunk,
  VariantReady,
} from '../types/models'

/**
 * 「早到事件」缓冲的上限。
 *
 * 缓冲只用来应对「终态先于 invoke 返回」那一种竞态，用完即可丢。
 * 应用长时间开着时它会一直涨，所以留个上限。
 */
const EARLY_EVENTS_MAX = 64

/**
 * 平台改写失败时的兜底文案。
 *
 * **错误文案**：冒号用半角「: 」，一条消息里不许两种冒号并存。
 * 这一句**不带原因**（原因在任务行里，去任务中心看），所以它没有冒号。
 */
const REWRITE_FAILED = '平台改写失败，详情见任务中心'

/**
 * 后端在「任务行没写进去」时给终态进度加的后缀。
 *
 * **这个后缀必须留着**：它说明**任务行没写进去** → 任务中心里**没有**详情
 * → **不许**说「详情见任务中心」。
 */
const TASK_RESULT_NOT_SAVED = '任务结果未能写入数据库'

/**
 * 把终态进度里的文案变成创作台上的错误文案。
 *
 * **统一口径：后端给的中文原文一律原样保留**（含「（任务结果未能写入数据库）」这类后缀）。
 *
 * **只有一种例外**：不带后缀的「平台改写失败」——那种情况下任务行**写进去了**，
 * 失败详情在任务行里（任务中心看），所以补一句「详情见任务中心」。
 */
function failureText(msg: string): string {
  if (!hasChinese(msg)) return REWRITE_FAILED
  // 带「结果没记上」的后缀 → 任务行**没**写进去 → 任务中心里没有详情 →
  // **不许**说「详情见任务中心」。后端原文原样保留。
  if (msg.includes(TASK_RESULT_NOT_SAVED)) return msg
  // 不带后缀的「平台改写失败」：任务行写进去了 → 详情在任务中心。
  if (msg.includes('平台改写失败')) return REWRITE_FAILED
  return msg
}

export const useVariantStore = defineStore('variant', () => {
  /** 已缓存的平台版本。 */
  const variants = ref<PlatformVariant[]>([])
  /** 这些版本属于哪篇文章。`null` = 还没加载过。 */
  const articleId = ref<number | null>(null)
  /**
   * **列表读到的是哪篇文章**。`null` = 还没读到（或者读失败了）。
   *
   * **为什么不能拿 `articleId` 当「读到了」的凭据**：
   * `articleId` 是在**请求发出之前**就同步写下的，
   * 所以「正在读列表」与「列表已经读到了」在它身上分不开。
   * 分不开的代价是：列表请求还在飞的时候点某个平台，
   * 前端会拿**空列表**去判缓存 → 判成「没有缓存」→ **调模型**——
   * 而库里其实有那一版，用户白白多烧一次模型请求、多耗一次每日配额。
   */
  const loadedArticleId = ref<number | null>(null)
  /** 正在流式产出的正文。 */
  const streaming = ref('')
  /** 正在流式产出的版本属于哪篇文章。 */
  const streamingArticleId = ref<number | null>(null)
  /** 正在流式产出的版本属于哪个平台。 */
  const streamingPlatform = ref<Platform | null>(null)
  /** 正在进行的改写任务 id。`null` = 没在改写。 */
  const taskId = ref<number | null>(null)
  /** 最近一次失败的原因（中文）。 */
  const lastError = ref<string | null>(null)
  /** 已发起但还没拿到任务记录的改写次数。 */
  const pending = ref(0)

  /**
   * 是否正在改写。
   *
   * **两条流程各自一套**：整篇生成看 `article` store 的 `generating`，
   * 平台改写看这个——它们**可以同时在跑**（一个写 `content_md`，一个写 `variants`）。
   */
  const rewriting = computed(() => taskId.value !== null || pending.value > 0)

  /** 各事件的退订函数。 */
  let unlistenVariant: (() => void) | null = null
  let unlistenReady: (() => void) | null = null
  let unlistenProgress: (() => void) | null = null
  /**
   * **在途的订阅动作**。用来防止并发时重复订阅。
   *
   * 守卫「已经订上了没有」只看得到**上一次 await 之后**的状态：
   * 两个调用在同一个 tick 里进来时，两边都看到「还没订上」→ **各订一遍** →
   * 同一条分片被两个 handler 各拼一次（版本正文变成双份），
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
   * 后端 `rewrite_article` 的顺序是「建任务行 → 起后台任务 → 立刻返回任务记录」，
   * 所以回执完全可能**先于** invoke 的响应到达前端。
   * 这时还不知道自己的任务 id，回执只能先存着，等任务记录回来再认领。
   */
  const earlyReady = new Map<number, VariantReady>()
  /**
   * **早到的失败**：invoke 还没回来，终态进度就到了。
   *
   * 后端的失败路径**只发终态进度、不发完成回执**（失败详情在任务行里），
   * 所以这条进度是失败时**唯一**的状态收敛点——丢掉它就永远转圈。
   */
  const earlyFailed = new Map<number, string>()
  /**
   * **早到的流式分片**：invoke 还没回来，分片就到了。
   *
   * invoke 返回之前前端**还不知道任务 id**，
   * 于是 `onChunk` 那三个过滤条件（任务 id / 文章 id / 平台）一个都对不上——
   * 分片被**整段丢掉**，流式预览缺一截开头。
   *
   * 所以在还不知道任务 id 的时候，先按任务 id 把分片存着，
   * 等任务 id 回来再按任务 id 认领。
   */
  const earlyChunks = new Map<number, string>()
  /**
   * **作废的任务 id**：在飞的那次改写一律作废。
   *
   * **两种作废理由**：
   * - **正文改了**（`invalidate()`）：那一版是按**保存前**的正文生成的，
   *   并进列表的话，用户会把它当成「当前正文的那一版」，复制出去就是过期稿；
   * - **文章被关掉了**（`reset()`）：那一版属于一篇用户已经不看的东西。
   *
   * 两种情况下它的回执到了都**静默丢弃**（不并进列表）。
   */
  const voidedTasks = new Map<number, boolean>()
  /**
   * **在途的那次改写已经作废，但任务 id 还没回来**。
   *
   * 任务 id 一到就把它记进 `voidedTasks`。
   */
  let voidedPending = false
  /**
   * **在途的列表请求**。用来防止并发时重复读列表。
   *
   * **只跟一份**：同时只关心当前这一篇的文章。
   * 同一篇文章的并发调用共用这一份 promise，
   * 不然两个调用各读一次列表，还可能各调一次模型。
   */
  let inflight: { id: number; p: Promise<void> } | null = null

  /**
   * 取某个平台已缓存的版本。**没有就是 `undefined`**——
   * 调用方要区分「有那一版」与「没有那一版」，不能用空串顶替。
   */
  function variantOf(platform: Platform): PlatformVariant | undefined {
    return variants.value.find((v) => v.platform === platform)
  }

  /**
   * 把一个版本并进列表（**同平台覆盖旧版**，别的平台留着）。
   */
  function upsert(variant: PlatformVariant): void {
    variants.value = [
      ...variants.value.filter((v) => v.platform !== variant.platform),
      variant,
    ]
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
   * 处理一块流式分片。
   *
   * **只认自己那个任务**：别的事件（别的任务、别的页面）发来的片段不能拼进来。
   *
   * **还不知道任务 id 时先存着**：invoke 还没回来的那段窗口里，
   * 下面那三个过滤条件一个都对不上——直接丢会缺开头一截。
   */
  function onChunk(c: VariantChunk): void {
    // **终态分片不带正文**（`delta` 是空的、`done` 是 true）：
    // 它只说「流结束了」，真正的那一版由 `task://variant_ready` 送来。
    if (c.done) return
    // **还不知道任务 id**（invoke 还没回来）：先按任务 id 存着。
    // 这时候下面那三个过滤条件一个都对不上（任务 id、文章 id、平台都还没设好），
    // 分片会被**整段丢掉**——流式预览就缺了开头那一截。
    if (taskId.value === null) {
      remember(earlyChunks, c.taskId, (earlyChunks.get(c.taskId) ?? '') + c.delta)
      return
    }
    if (c.taskId !== taskId.value) return
    if (c.articleId !== streamingArticleId.value) return
    if (c.platform !== streamingPlatform.value) return
    streaming.value += c.delta
  }

  /**
   * 应用一份完成回执：那一版落进列表，流式正文清掉。
   *
   * **回执属于别的文章时不许落进当前列表**：改写期间用户可能切到另一篇，
   * 或者那一篇已经被关掉了。
   * 这时把版本摆到界面上，用户点「复制」复制到的是**另一篇**的稿子。
   *
   * 那份稿子**已经落库了**（后端写的），切回原文章就能看到。
   */
  function applyReady(ready: VariantReady): void {
    if (articleId.value === null || ready.articleId !== articleId.value) {
      // **这不是错误**：版本已经生成成功了，只是它属于另一篇文章（或那篇已被关掉）。
      // 所以用**中性**提示（不是红色错误条），也不用半角冒号。
      toastInfo('平台版本已在原文章下生成完成，切回原文章就能看到')
      return
    }
    upsert(ready.variant)
    streaming.value = ''
    streamingArticleId.value = null
    streamingPlatform.value = null
    lastError.value = null
  }

  /** 处理「平台版本已生成」回执。 */
  function onReady(ready: VariantReady): void {
    // **作废的那一版不并进列表**：正文已经改了，
    // 它按的是**旧正文**，并进来用户会当成「当前正文的那一版」。
    if (voidedTasks.has(ready.taskId)) {
      voidedTasks.delete(ready.taskId)
      return
    }
    if (ready.taskId !== taskId.value) {
      // **早到**：invoke 还没回来，回执就到了。
      // 只在「正在等任务 id」时才存着——不在等的时候收到的是别的任务的历史回执。
      if (pending.value > 0) {
        remember(earlyReady, ready.taskId, ready)
        return
      }
      // **迟到的回执**（那个任务早就收尾了）：它不会再被任何任务 id 认领。
      // 属于**别的文章**时给一句中性提示——版本确实生成好了，
      // 只是它落在另一篇下面，用户切回去就能看到。
      // **不许静默扔**：用户什么都不知道，只以为「点了没反应」。
      if (articleId.value !== null && ready.articleId !== articleId.value) {
        toastInfo('平台版本已在原文章下生成完成，切回原文章就能看到')
      }
      return
    }
    taskId.value = null
    // **成功回执到了 → 同任务 id 的失败记录作废**：
    // 后端成功时是「先发回执、再发终态进度」，两条事件会先后到。
    earlyFailed.delete(ready.taskId)
    applyReady(ready)
  }

  /**
   * 处理平台改写的进度事件。
   *
   * **只用它收尾**：失败的详情在**任务行**里（任务中心看），
   * 进度文案**本身不带错误详情**。
   *
   * **成功时这条事件会被忽略**：后端**先发完成回执、再发终态进度**，
   * 回执已经把 `taskId` 清成 `null` 了。
   * 于是「终态进度到达时任务 id 还在」= **这次没成**。
   */
  function onProgress(p: Progress): void {
    // **job 名从 api 层 import**（`REWRITE_JOB`），不在这里手抄：
    // 后端一改名，前端就会**静默丢掉所有终态进度**——
    // 永久转圈、没有任何报错，而所有测试照样全绿。
    if (p.job !== REWRITE_JOB) return
    if (!p.done) return
    if (p.taskId !== taskId.value) {
      // **不是自己那个任务**。
      //
      // 同一时刻只有一次改写在飞，于是这条终态进度只有两种来路：
      // - **成功那次的尾巴**：后端**先发完成回执、再发终态进度**，
      //   回执已经把这次收尾了；
      // - **早到的失败**：invoke 还没回来，终态进度就到了。
      if (pending.value > 0) {
        remember(earlyFailed, p.taskId, p.msg)
      }
      return
    }
    // **还没收到回执就收到终态进度 = 这次失败了**。
    taskId.value = null
    lastError.value = failureText(p.msg)
    streaming.value = ''
    streamingArticleId.value = null
    streamingPlatform.value = null
  }

  /**
   * 退订所有事件监听，并**复位状态**。
   *
   * 退订 = 这些任务的终态我永远收不到，所以必须复位：
   * 不清 `taskId` 的话，`rewriting` 会永久为 true——
   * 用户看到的转圈永远不消失，而且没有任何报错。
   */
  function stopListening(): void {
    // **bump 必须与 `listening = null` 成对**：作废分支不再兜底
    // （终审 P2-17 已把那行恒假的守卫删了）——
    // 只 bump 不清缓存、且**若 bump 时那次订阅还在途**的话，
    // `listening` 里会留着一个已经 resolve(false) 的 promise，
    // 之后每次 `ensureListening()` 都 `await` 它、恒返回 false，
    // 用户再点「改写」**什么也不发生、连报错都没有**。
    listenGeneration += 1
    taskId.value = null
    streaming.value = ''
    streamingArticleId.value = null
    streamingPlatform.value = null
    // **缓冲里的回执也作废**：退订之后不会再有新的事件来认领它们。
    earlyReady.clear()
    earlyFailed.clear()
    earlyChunks.clear()
    voidedTasks.clear()
    voidedPending = false
    if (unlistenVariant) {
      unlistenVariant()
      unlistenVariant = null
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

  /**
   * 订阅三个事件。
   *
   * **用 `Promise.allSettled`，不是 `Promise.all`**：
   * `Promise.all` 里只要有一个 reject，另外两个**已经装上的订阅**的退订函数
   * 就被整个丢掉 → 它们继续活着，而退订函数仍是 `null` →
   * 下次再订一遍 → 现场好几个监听器，同一条事件被处理两遍。
   *
   * **订阅失败要抛出去**：调用方用 `withToast` 包着，会弹一句**中文**。
   * 静悄悄返回的话，用户点了「生成」界面毫无动静，像按钮坏了。
   */
  async function ensureListening(): Promise<boolean> {
    if (unlistenVariant && unlistenReady && unlistenProgress) return true
    if (!listening) {
      const gen = listenGeneration
      /**
       * **这一次订阅的身份**：失败时用它判断「缓存里装的还是不是我」。
       */
      let mine: Promise<boolean> | null = null
      mine = (async () => {
        const results = await Promise.allSettled([
          onEvent<VariantChunk>(VARIANT_EVENT, onChunk),
          onEvent<VariantReady>(VARIANT_READY_EVENT, onReady),
          onEvent<Progress>(PROGRESS_EVENT, onProgress),
        ])
        // 已经装上的那几个（`allSettled` 保序，与订阅顺序一致）。
        const unsubs = results.flatMap((r) => (r.status === 'fulfilled' ? [r.value] : []))
        // **先判「作废」**：退订发生在订阅 resolve 之前 → 这次订阅作废。
        if (gen !== listenGeneration) {
          for (const u of unsubs) u()
          // **这里不需要清 `listening`**：与 `stores/article.ts` 同一道理——
          // `listenGeneration` 只在 `stopListening()` 里 bump，而那里末尾会把
          // `listening` 清成 null；此刻它要么是 **null**（清掉之后还没人重订），
          // 要么是**后来那次**的 promise，两种情况都不是自己那个。
          // 所以原先那行 `listening === mine` 恒为 false（终审 P2-17）。
          return false
        }
        // **任一个订阅失败 → 把已经装上的那几个退掉**：
        // 半装着的监听器会把同一条事件处理两遍。
        if (results.some((r) => r.status === 'rejected')) {
          for (const u of unsubs) u()
          if (listening === mine) listening = null
          // **失败抛出去**：由调用方的 `withToast` 弹一句中文。
          throw new Error('无法订阅事件')
        }
        unlistenVariant = unsubs[0]
        unlistenReady = unsubs[1]
        unlistenProgress = unsubs[2]
        return true
      })()
      listening = mine
    }
    return await listening
  }

  /**
   * 读某篇文章已缓存的平台版本。
   *
   * **换文章就换列表空间**（先例见 `stores/material.ts` 的 `loadMaterials()`）：
   * 换文章时把版本列表、流式正文、任务 id **一起清空**。
   *
   * **清空要趁在请求之前**：请求失败时列表不会更新，旧行会一直赖着。
   *
   * **在途请求守卫**：快速切文章时，甲的请求比乙慢、甲的响应后到 →
   * 列表里是**甲**的版本，而界面在看**乙**。不看文章 id 的话，
   * 这个错位**没有任何报错**。
   *
   * **只有「真的读到了」才算缓存已知**：`loadedArticleId` 在读成功之后才置上。
   * 读失败时它保持 `null`——此时**不知道**库里有没有那一版，
   * `openPlatform` 就宁可不去调模型（见那里的守卫）。
   */
  async function loadVariants(id: number): Promise<void> {
    if (articleId.value !== id) {
      articleId.value = id
      // **这一篇的缓存状态是未知的**：还没读到列表。
      // 不置 `null` 的话，`openPlatform` 会拿**空列表**当「没有缓存」→ 白烧一次模型。
      loadedArticleId.value = null
      variants.value = []
      streaming.value = ''
      streamingArticleId.value = null
      streamingPlatform.value = null
      // **这次改写的归属作废**：它属于上一篇，继续转圈只会让用户
      // 以为当前这篇还在生成。迟到的分片也**拼不进**当前的正文
      // （`taskId` 已清空，分片只会进「早到分片」缓冲等着认领）。
      taskId.value = null
      lastError.value = null
    }
    const p = (async () => {
      const list = await withToast(listVariants(id), '平台版本列表')
      if (!list) return
      // **在途请求守卫**：晚到的旧响应会发现自己过期。
      if (articleId.value !== id) return
      // **逐个并进去，不整列覆盖**：请求发出之后才生成好的那一版
      // （从完成回执那条通道落进来的）不能被这一列**旧数据**抹掉。
      mergeVariants(list)
      // **读到了才算数**：从这一刻起，「有没有缓存」才有答案。
      loadedArticleId.value = id
    })()
    // **登记在途请求**：同一篇文章的并发调用共用这一份 promise，
    // 不然它们各读一次列表，还可能各调一次模型。
    inflight = { id, p }
    try {
      await p
    } finally {
      // **只注销自己那一条**：后来的请求不能被前一次误删。
      if (inflight && inflight.p === p) inflight = null
    }
  }

  /**
   * 把读回来的列表**并进**当前列表（**逐个并，不整列覆盖**）。
   *
   * **为什么不能整列覆盖**：列表请求发出之后，另一条通道（完成回执）
   * 可能又生成好了一版。整列覆盖会把那一版**抹掉**——
   * 用户看到的是「这一版没了」，而它明明已经落库了。
   *
   * **本地更新时不让旧数据盖回来**：两边的 `createdAt` 都是后端给的
   * （`%Y-%m-%d %H:%M:%S`，字典序即时间序），
   * 本地那份更新就不该被盖回旧的。
   */
  function mergeVariants(list: PlatformVariant[]): void {
    for (const v of list) {
      const local = variantOf(v.platform)
      if (local && local.createdAt > v.createdAt) continue
      upsert(v)
    }
  }

  /**
   * **正文改了，旧的平台版本就是过期稿**——把它们清掉。
   *
   * **什么时候调**：保存草稿成功后（后端 `save_draft` 也会清库里的那一列）。
   * 不清的话，界面显示的还是旧正文改出来的那几版，
   * 用户一点「复制」复制到的是**已经不对了**的稿子。
   *
   * **与 `reset()` 的区别**：
   * - `invalidate()` = 「正文变了，这一篇还在」→ 列表作废，
   *   在途的那一版按的是**旧正文**，**不要了** → **弹一句中性提示**
   *   （用户刚保存过，得知道那一版没了）；
   * - `reset()` = 「这篇文章被关掉了」→ 列表清空，
   *   在途的那一版**照样作废**（它属于一篇用户已经不看的东西）→
   *   **不弹提示**（正文没保存，只是文章被关掉了，提「那一版作废」是噪音）。
   *
   * **两者的 `articleId` 处理也不同**：
   * `invalidate()` 保持 `articleId` / `loadedArticleId` **不变**
   * （后端已经清空那一列，本地这份空列表是权威的：
   * 再去读一次也是空的，不如信本地这份）；
   * `reset()` 连 `articleId` / `loadedArticleId` 一起清（这篇文章没了）。
   */
  function invalidate(): void {
    variants.value = []
    streaming.value = ''
    streamingArticleId.value = null
    streamingPlatform.value = null
    lastError.value = null
    // **在途的改写也作废**：它按的是**保存前**的正文，
    // 生成出来也是过期稿——并进列表的话，用户会把它
    // 当成「当前正文的那一版」。
    const running = taskId.value
    if (running !== null) {
      // **任务 id 已经回来了**：记下它，回执到了不许并进列表。
      taskId.value = null
      remember(voidedTasks, running, true)
      toastInfo('正文已保存，那一版已作废')
    } else if (pending.value > 0) {
      // **任务 id 还没回来**：记一个「在途的那次已作废」，
      // 任务 id 一到就把它记进 `voidedTasks`。
      voidedPending = true
      toastInfo('正文已保存，那一版已作废')
    }
  }

  /**
   * **文章被关掉时**清空整张卡片。
   *
   * **什么时候调**：换人设、关掉文章——`art.current` 变成 `null` 的时候。
   * 不清的话，卡片继续显示上一篇（另一个人设）的稿子，
   * 用户点「复制」复制到的是**另一个人设那篇**的东西，且全程没有报错。
   *
   * **与 `invalidate()` 的区别**：
   * - `invalidate()` = 「正文变了，这一篇还在」→ 列表作废 +
   *   在途的那一版**不要了**（它按的是旧正文）→ **弹一句中性提示**；
   * - `reset()` = 「这篇文章被关掉了」→ 列表清空 +
   *   在途的那一版**照样作废**（它属于一篇用户已经不看的东西）→
   *   **不弹提示**（正文没保存，提「那一版作废」是噪音）。
   *
   * **为什么也要作废在途的那一版**：不作废的话 `rewriting` 恒为 true →
   * 卡片上的按钮永远禁用、头部一直摆「正在生成…版」，
   * 直到那个任务自己跑完（可能几分钟）。
   * 回执到了之后**静默丢弃**（不并进列表）：
   * invoke 先回来的话走 `voidedTasks` 那条分支被丢掉；
   * invoke 还没回来就到的那份回执停在 `earlyReady` 缓冲里，
   * 等任务 id 一到就被 `voidedPending` 那一支截住，同样不并进去。
   * 用户切回那篇时会从库里读到那一版（它已经落库了）。
   */
  function reset(): void {
    variants.value = []
    streaming.value = ''
    streamingArticleId.value = null
    streamingPlatform.value = null
    lastError.value = null
    articleId.value = null
    loadedArticleId.value = null
    // **在途的改写作废**（与 `invalidate()` 同一套处理，只是**不弹提示**）。
    const running = taskId.value
    if (running !== null) {
      // **任务 id 已经回来了**：记下它，回执到了不许并进列表。
      taskId.value = null
      remember(voidedTasks, running, true)
    } else if (pending.value > 0) {
      // **任务 id 还没回来**：记一个「在途的那次已作废」，
      // 任务 id 一到就把它记进 `voidedTasks`。
      voidedPending = true
    }
  }

  /**
   * 任务记录回来之后，先看有没有**早到**的事件。
   *
   * 有 → 这次改写**已经结束了**：不能再把它算成「正在改写」，
   * 否则转圈永远不消失，而且没有任何报错。
   *
   * @returns 是否已经提前收尾（是的话调用方不要再设 `taskId`）。
   */
  function consumeEarly(id: number): boolean {
    const ready = earlyReady.get(id)
    if (ready) {
      earlyReady.delete(id)
      // 成功回执到了 → 同任务 id 的失败记录作废。
      earlyFailed.delete(id)
      // **这一版已经完整了**：早到的分片用不上（正文由回执带来）。
      earlyChunks.delete(id)
      applyReady(ready)
      return true
    }
    const failedMsg = earlyFailed.get(id)
    if (failedMsg !== undefined) {
      earlyFailed.delete(id)
      lastError.value = failureText(failedMsg)
      return true
    }
    return false
  }

  /**
   * 发起一次平台改写（**内部用**）。
   *
   * **订阅失败就不发起**：没有流式事件就看不到正文，
   * 界面上会是一片空白——比「这次没生成成」更糟。
   */
  async function startRewrite(id: number, platform: Platform): Promise<void> {
    // 记下发起时的订阅代：退订发生在下面 await 的期间时，
    // 终态事件永远收不到，那时不能再把它算成「正在改写」。
    const gen = listenGeneration
    // **进来之前就有人在改写**（另一个平台还在跑）。
    // 自己刚占的那一份不算——所以这里先记下来，订阅之后再判。
    const busyBefore = taskId.value !== null || pending.value > 0
    // **占用标记要同步置位**：`pending += 1` 必须在第一个 await **之前**。
    // 否则「点第二个平台」时 `rewriting` 还是 false →
    // 它会走进下面那个守卫 → 弹**红色**错误「已有平台版本在生成中」，
    // 而用户只是切了个 tab（切 tab 是浏览动作，弹错误会让人以为出错了）。
    //
    // **提前置位的副作用是好的**：`pending > 0` 同时是
    // 「正在等任务 id」的判据（早到事件缓冲靠它），
    // 窗口变大 → 早到的事件本来就不该丢。
    pending.value += 1
    try {
      const subscribed = await withToast(ensureListening(), '订阅平台版本事件')
      if (!subscribed) {
        // **订阅作废 ≠ 订阅失败**：
        // - 订阅失败是真正的故障（`ensureListening()` 把失败**抛出去**，
        //   `withToast` 已经弹过一句中文）；
        // - 订阅作废是「页面在订阅 resolve 之前就离开了」，那**不是错误**。
        //
        // **这是中性提示，不是错误**：页面走了，这次改写本来就没跑起来，
        // 没有谁做错了什么。所以用 `toastInfo`，也不用半角冒号。
        if (gen !== listenGeneration) toastInfo('本次平台改写已取消，页面已离开')
        return
      }
      // **入口守卫在订阅之后**：理由与 `stores/article.ts` 的 `generate()` 一样。
      // 判的是「除了自己之外还有没有别的改写在飞」——
      // 自己占的那一份已经在 `pending` 里，不算。
      if (busyBefore || taskId.value !== null) {
        toastError('已有平台版本在生成中，请等它结束')
        return
      }
      // **错误文案在守卫之后才清**：被拒绝的那次不该把上次的错误文案清掉。
      lastError.value = null
      const task = await withToast(rewriteArticle(id, platform), '发起平台改写')
      if (!task) {
        // **这次没起来**：没什么可作废的，清掉标记（别殃及下一次）。
        voidedPending = false
        return
      }
      // **正文在这期间被改了**：这一版作废（它按的是旧正文）。
      if (voidedPending) {
        voidedPending = false
        remember(voidedTasks, task.id, true)
        return
      }
      // **终态可能比 invoke 返回先到**（后端先起后台任务、再返回任务记录）。
      if (consumeEarly(task.id)) return
      if (gen !== listenGeneration) return
      taskId.value = task.id
      streamingArticleId.value = id
      streamingPlatform.value = platform
      streaming.value = ''
      // **早到的分片**：invoke 还没回来时就到的那几块。
      // 必须在 `streaming.value = ''` **之后**再拼——顺序反了就成了「先清后补」，
      // 开头那一截还是会被清掉。
      const buffered = earlyChunks.get(task.id)
      if (buffered !== undefined) {
        earlyChunks.delete(task.id)
        streaming.value = buffered
      }
    } finally {
      // **所有提前 return 的路径都要把占用标记还回去**：
      // 不还的话 `rewriting` 会永远为 true（转圈永远不消失，且没有报错）。
      pending.value -= 1
    }
  }

  /**
   * 打开某个平台的版本（**有缓存就不调模型**）。
   *
   * **这是「按需生成 + 缓存复用」的前一半**：用户点开小红书这一版就是要它；
   * 已经有了（用户已经付过一次钱了）→ 直接显示，**不再花钱**。
   *
   * **已经在生成时静默跳过**：切 tab 是一个**浏览动作**，不是「发起请求」。
   * 弹一句「已有平台版本在生成中」会让用户以为出错了。
   * （`startRewrite` 一进来就把占用标记同步置上了，
   * 所以这里判 `rewriting` 时，那次改写**已经**算「在生成」——
   * 第二个平台会在这里被静默挡掉，不会走到 `startRewrite` 的守卫去弹红色错误。）
   */
  async function openPlatform(id: number, platform: Platform): Promise<void> {
    if (loadedArticleId.value !== id) {
      // **列表还没读到**：先等在途的那一次（同一个 tick 里点两个 tab
      // 也只读一次列表），没有在途的就自己读一次。
      if (inflight && inflight.id === id) await inflight.p
      else await loadVariants(id)
      // **列表没读到 → 不调模型**：这时候**不知道**库里有没有那一版，
      // 宁可让用户再点一次（列表读到了就会复用），
      // 也不要白烧一次模型请求、再耗一次每日配额。
      if (loadedArticleId.value !== id) return
    }
    // **有缓存 → 直接复用，不调模型**。
    if (variantOf(platform)) return
    // **已经在生成 → 静默跳过**（另一个平台还在跑）。
    if (rewriting.value) return
    await startRewrite(id, platform)
  }

  /**
   * 重新生成某个平台的版本（**总是调模型**）。
   *
   * **与 `openPlatform` 的区别就在这一条**：用户明确点了「重新生成」，
   * 那就是要一版新的——有旧版也要重跑。
   *
   * **已经在生成时要说一句**：点按钮没反应会让人以为按钮坏了。
   */
  async function regenerate(id: number, platform: Platform): Promise<void> {
    if (rewriting.value) {
      toastError('已有平台版本在生成中，请等它结束')
      return
    }
    await startRewrite(id, platform)
  }

  /**
   * 复制某个平台的版本到系统剪贴板。
   *
   * **复制的是「标题 + 空行 + 正文」**：导出的 `.md` 文件也是这个形状，
   * 复制出来的东西可以直接贴到发布平台上。
   */
  async function copyVariant(platform: Platform): Promise<boolean> {
    const v = variantOf(platform)
    if (!v) {
      toastError('这个平台还没有版本')
      return false
    }
    const md = `${v.title}\n\n${v.contentMd}`
    const ok = await withToast(copyToClipboard(md), '复制到剪贴板')
    if (!ok) return false
    // **成功提示不用半角冒号**。
    toastSuccess('已复制到剪贴板')
    return true
  }

  /**
   * 导出某个平台的版本为 `.md` 文件。
   *
   * **后端会弹保存对话框**让用户选位置。
   *
   * **取消不是失败**：用户点「取消」是正常操作——
   * 用中性提示收场，不弹红色。
   */
  async function exportVariant(id: number, platform: Platform): Promise<boolean> {
    // **`withToast` 把「出错」变成 `null`**；
    // 「取消」在后端是**成功返回**（`Ok(None)`），
    // 翻译成 `{ kind: 'cancelled' }` —— 两者**不会撞在一起**。
    const outcome = await withToast(exportArticle(id, platform), '导出 Markdown')
    if (!outcome) return false
    if (outcome.kind === 'cancelled') {
      toastInfo('已取消导出')
      return false
    }
    // **不回显路径**：Windows 的路径里有盘符冒号（`D:\…`），
    // 那是路径不是标点，但成功提示的口径是「不用半角冒号」——
    // 弹一句「已导出 Markdown 文件」就够，位置保存对话框已经说过了。
    toastSuccess('已导出 Markdown 文件')
    return true
  }

  return {
    variants,
    articleId,
    streaming,
    streamingArticleId,
    streamingPlatform,
    taskId,
    lastError,
    pending,
    rewriting,
    variantOf,
    loadVariants,
    invalidate,
    reset,
    openPlatform,
    regenerate,
    copyVariant,
    exportVariant,
    stopListening,
  }
})
