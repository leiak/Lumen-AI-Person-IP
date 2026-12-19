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
import { toastError, toastInfo, toastSuccess, withToast } from '../api/client'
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
 * 错误文案里有没有中文。
 *
 * **与 `api/client.ts` 的 `withToast` 同一口径**：英文原文只进控制台，
 * 界面上要么显示后端给的中文原因，要么给一句兜底的中文。
 */
function hasChinese(s: string): boolean {
  return /[一-龥]/.test(s)
}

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
   */
  function onChunk(c: VariantChunk): void {
    if (c.taskId !== taskId.value) return
    if (c.articleId !== streamingArticleId.value) return
    if (c.platform !== streamingPlatform.value) return
    // **终态分片不带正文**（`delta` 是空的、`done` 是 true）：
    // 它只说「流结束了」，真正的那一版由 `task://variant_ready` 送来。
    if (c.done) return
    streaming.value += c.delta
  }

  /**
   * 应用一份完成回执：那一版落进列表，流式正文清掉。
   *
   * **回执属于别的文章时不许落进当前列表**：改写期间用户可能切到另一篇。
   * 这时把版本摆到界面上，用户点「复制」复制到的是**另一篇**的稿子。
   *
   * 那份稿子**已经落库了**（后端写的），切回原文章就能看到。
   */
  function applyReady(ready: VariantReady): void {
    if (articleId.value !== null && ready.articleId !== articleId.value) {
      // **这不是错误**：版本已经生成成功了，只是它属于另一篇文章。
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
    if (ready.taskId !== taskId.value) {
      // **早到**：invoke 还没回来，回执就到了。
      // 只在「正在等任务 id」时才存着——不在等的时候收到的是别的任务的历史回执。
      if (pending.value > 0) {
        remember(earlyReady, ready.taskId, ready)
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
    listenGeneration += 1
    taskId.value = null
    streaming.value = ''
    streamingArticleId.value = null
    streamingPlatform.value = null
    // **缓冲里的回执也作废**：退订之后不会再有新的事件来认领它们。
    earlyReady.clear()
    earlyFailed.clear()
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
          if (listening === mine) listening = null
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
   */
  async function loadVariants(id: number): Promise<void> {
    if (articleId.value !== id) {
      articleId.value = id
      variants.value = []
      streaming.value = ''
      streamingArticleId.value = null
      streamingPlatform.value = null
      // **这次改写的归属作废**：它属于上一篇，继续转圈只会让用户
      // 以为当前这篇还在生成。迟到的分片也拼不进来了
      // （`onChunk` 要 `articleId` 与 `streamingArticleId` 都对上）。
      taskId.value = null
      lastError.value = null
    }
    const list = await withToast(listVariants(id), '读取平台版本')
    if (!list) return
    // **在途请求守卫**：晚到的旧响应会发现自己过期。
    if (articleId.value !== id) return
    variants.value = list
  }

  /**
   * **正文改了，旧的平台版本就是过期稿**——把它们清掉。
   *
   * **什么时候调**：保存草稿成功后（后端 `save_draft` 也会清库里的那一列）。
   * 不清的话，界面显示的还是旧正文改出来的那几版，
   * 用户一点「复制」复制到的是**已经不对了**的稿子。
   */
  function invalidate(): void {
    variants.value = []
    streaming.value = ''
    streamingArticleId.value = null
    streamingPlatform.value = null
    lastError.value = null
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
    if (rewriting.value) {
      toastError('已有平台版本在生成中，请等它结束')
      return
    }
    // **错误文案在守卫之后才清**：被拒绝的那次不该把上次的错误文案清掉。
    lastError.value = null
    // **`pending` 的语义是「已发起但还没拿到任务记录」**：
    // 它同时也是早到事件缓冲的判据（`pending > 0` = 正在等任务 id）。
    pending.value += 1
    try {
      const task = await withToast(rewriteArticle(id, platform), '发起平台改写')
      if (!task) return
      // **终态可能比 invoke 返回先到**（后端先起后台任务、再返回任务记录）。
      if (consumeEarly(task.id)) return
      if (gen !== listenGeneration) return
      taskId.value = task.id
      streamingArticleId.value = id
      streamingPlatform.value = platform
      streaming.value = ''
    } finally {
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
   */
  async function openPlatform(id: number, platform: Platform): Promise<void> {
    if (articleId.value !== id) {
      await loadVariants(id)
      if (articleId.value !== id) return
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
   */
  async function exportVariant(id: number, platform: Platform): Promise<boolean> {
    const path = await withToast(exportArticle(id, platform), '导出 Markdown')
    if (!path) return false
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
    openPlatform,
    regenerate,
    copyVariant,
    exportVariant,
    stopListening,
  }
})
