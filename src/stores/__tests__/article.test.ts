import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

/**
 * **必须用 `vi.hoisted`**：`vi.mock` 的工厂函数会被 vitest 提升到文件顶部，
 * 而 `import` 语句又比模块体先执行。若把 `vi.fn()` 写在普通 `const` 里，
 * 工厂在模块体执行**之前**就跑到了 → 变量还在 TDZ。
 */
const { api, toast, info } = vi.hoisted(() => ({
  api: {
    listArticles: vi.fn(),
    getArticle: vi.fn(),
    saveDraft: vi.fn(),
    generateArticle: vi.fn(),
    regenerateSection: vi.fn(),
    cancelGenerate: vi.fn(),
    parseQualityReport: vi.fn(),
  },
  toast: vi.fn(),
  /**
   * **中性提示的出口，要与 `toastError` 分开**：
   * 复用同一个 mock 就分不清「弹的是哪种提示」，
   * 「取消已受理」这类**不是错误**的提示会被红色错误条吞掉。
   */
  info: vi.fn(),
}))

vi.mock('../../api/article', () => ({
  STREAM_EVENT: 'task://stream',
  READY_EVENT: 'task://ready',
  GENERATE_JOB: 'generate_article',
  listArticles: api.listArticles,
  getArticle: api.getArticle,
  saveDraft: api.saveDraft,
  generateArticle: api.generateArticle,
  regenerateSection: api.regenerateSection,
  cancelGenerate: api.cancelGenerate,
  parseQualityReport: api.parseQualityReport,
}))

/**
 * 必须 mock 掉 `../../api/material`。
 *
 * store 从 `../api/material` import `PROGRESS_EVENT`（**不在本地重抄一份**：
 * 抄的那份会漂移，而漂移的后果是「前端去订阅后端永远不发的事件」）。
 *
 * 不 mock 的话会加载真的 `api/material.ts`——它 `import { invokeApi } from './client'`，
 * 而 `../../api/client` 被 mock 掉了、`invokeApi` 不存在：
 * 眼下不会立刻炸，但这个隐患不该留着。
 *
 * 参考 `src/stores/__tests__/material.test.ts` 的写法。
 */
vi.mock('../../api/material', () => ({
  PROGRESS_EVENT: 'task://progress',
}))

/**
 * 捕获事件订阅的处理器，测试里手动触发。
 *
 * **累积式**（同一个事件被订阅几次就有几个处理器）：
 * 覆盖式（`handlers[name] = h`）会**天然看不见重复订阅**——
 * 重复订一遍时后一个把前一个盖掉，看起来一切正常，
 * 而实际上同一条事件会被**处理两遍**（正文变成双份）。
 */
const handlers: Record<string, Array<(p: unknown) => void>> = {}

/** 触发一次事件：把它的**所有**处理器都叫一遍。 */
function emit(name: string, payload: unknown): void {
  for (const h of handlers[name] ?? []) h(payload)
}

vi.mock('../../api/events', () => ({
  onEvent: vi.fn(async (name: string, h: (p: unknown) => void) => {
    ;(handlers[name] ??= []).push(h)
    return () => {}
  }),
}))

/**
 * 必须 mock 掉 `api/client`：它在模块顶层 import 了 naive-ui 的
 * `createDiscreteApi`，而本机 vitest 是 `environment: 'node'`（没有 DOM）。
 *
 * **语义要跟真的 `withToast` 一致**：失败时返回 `null`，
 * 而且**弹一句中文**（真的那个是 `${label}失败: ${中文原因}`）。
 *
 * **不照抄这句的后果**：「订阅失败要弹一句中文」那条就测不出来——
 * 真的 `withToast` 会弹，mock 里的不会，两边语义不一样。
 */
vi.mock('../../api/client', () => ({
  withToast: async (p: Promise<unknown>, label: string) => {
    try {
      return await p
    } catch (e) {
      const raw = e instanceof Error ? e.message : String(e)
      toast(`${label}失败: ${/[一-龥]/.test(raw) ? raw : '未知原因'}`)
      return null
    }
  },
  toastError: toast,
  toastInfo: info,
  // **`hasChinese` 必须有**：store 从这里取它了，
  // mock 掉整个模块时少导出的名字是 `undefined`，一调用就抛。
  hasChinese: (s: string) => /[一-龥]/.test(s),
}))

import { useArticleStore } from '../article'
import { onEvent } from '../../api/events'
import type { Article, QualityReport } from '../../types/models'

/** 让挂起的 promise 有机会推进。 */
const flush = () => new Promise((r) => setTimeout(r, 0))

/** 一篇够用的文章。 */
function anArticle(id = 1, ipId = 7): Article {
  return {
    id,
    ipId,
    materialId: null,
    promptId: null,
    title: '标题',
    contentMd: '正文',
    variants: null,
    status: 'draft',
    qualityNote: null,
    contentWords: 2,
    simScore: null,
    createdAt: null,
    updatedAt: null,
  }
}

/** 一份「全绿」的质检报告。 */
function aReport(): QualityReport {
  return {
    words: 2,
    wordsOk: true,
    blocked: false,
    bannedHits: [],
    structureOk: true,
    simScore: null,
    personaOk: true,
    personaChecked: true,
    notes: [],
  }
}

/** 一条任务记录。 */
function aTask(id = 42) {
  return {
    id,
    job: 'generate_article',
    status: 'queued',
    message: null,
    attempt: 0,
    startedAt: null,
    endedAt: null,
  }
}

describe('创作台 store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    for (const k of Object.keys(handlers)) delete handlers[k]
    vi.mocked(toast).mockReset()
    vi.mocked(info).mockReset()
    for (const fn of Object.values(api)) vi.mocked(fn).mockReset()
    // **事件订阅的 mock 也要重置**：否则上一条测试订过的次数会被算到下一条头上，
    // 「只订阅一次」那条断言就成了假阳性。
    vi.mocked(onEvent).mockReset()
    vi.mocked(onEvent).mockImplementation(async (name: string, h: (p: unknown) => void) => {
      ;(handlers[name] ??= []).push(h)
      return () => {}
    })
    api.listArticles.mockResolvedValue([anArticle()])
    api.getArticle.mockResolvedValue(anArticle())
    api.saveDraft.mockResolvedValue(anArticle())
    api.generateArticle.mockResolvedValue(aTask(42))
    api.regenerateSection.mockResolvedValue(aTask(43))
    api.cancelGenerate.mockResolvedValue(true)
    api.parseQualityReport.mockReturnValue(null)
  })

  it('流式片段按到达顺序拼成正文', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://stream', { taskId: 42, articleId: null, delta: '第一段', done: false })
    emit('task://stream', { taskId: 42, articleId: null, delta: '第二段', done: false })

    expect(store.streaming).toBe('第一段第二段')
  })

  it('别人任务的片段不许拼进来', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://stream', { taskId: 999, articleId: null, delta: '别人的', done: false })

    expect(store.streaming).toBe('')
  })

  it('收到完成回执后文章与质检报告都到位', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })

    expect(store.current?.id).toBe(5)
    expect(store.report?.blocked).toBe(false)
    expect(store.generating).toBe(false)
  })

  it('保存命中禁用词时报错并把原因留在界面上', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    api.saveDraft.mockRejectedValue(new Error('正文包含禁用词: 最好'))

    const ok = await store.save('标题', '这里有最好两个字')

    expect(ok).toBe(false)
    expect(store.lastError, '后端给的中文原因原样留在界面上').toBe('正文包含禁用词: 最好')
    expect(toast, '后端给的中文原因原样弹出来').toHaveBeenCalledWith('正文包含禁用词: 最好')
  })

  /**
   * **英文异常不进界面。**
   *
   * `api/client.ts` 的口径是「**英文原文只进控制台**」
   * （`withToast` 里是 `hasChinese(raw) ? raw : '未知原因'`）。
   * `save()` 自己 try/catch 之后弹的那一句也要走同一道检查，
   * 否则 Tauri 框架产的英文异常会直接糊在界面上。
   *
   * **`lastError` 也走同一道检查**：页面是 `<n-alert>{{ art.lastError }}</n-alert>`，
   * **原样上屏**。Tauri 框架级的错误（参数键不对、命令找不到）会把
   * `"invalid args: missing field ..."` 直接糊在红条上——
   * 与「英文原文只进控制台」的口径冲突。
   *
   * **兜底那一句要自带上下文**：光一个「未知原因」用户不知道是什么失败——
   * 红条上写着「未知原因」、弹出来的也是「未知原因」，两边都只有四个字。
   * 所以英文兜底拼成「保存草稿失败: 未知原因」。
   *
   * **两个通道用同一个字符串**：红条上写什么，弹出来就是什么。
   */
  it('保存失败时，英文异常只进控制台，界面上说「保存草稿失败: 未知原因」', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    api.saveDraft.mockRejectedValue(new Error('invalid args: missing field `kind`'))

    const ok = await store.save('标题', '正文')

    expect(ok).toBe(false)
    expect(store.lastError, '英文原文不许上屏').not.toContain('missing field')
    expect(store.lastError, '英文异常给一句自带上下文的兜底中文').toBe('保存草稿失败: 未知原因')
    expect(toast, '英文原文不进界面').toHaveBeenCalledWith('保存草稿失败: 未知原因')
  })

  /**
   * **没有正在编辑的文章时，局部重写也要说一句。**
   *
   * 与 `save()` 同一口径（`save()` 会写 `lastError`）——
   * 同一情形下两套口径不齐，是「这个按钮怎么没反应」的来源。
   *
   * **不弹 toast**：页面的 `onRewrite` 自己已经有一道守卫会弹「先打开一篇文章」，
   * store 再弹一句就是**两条**。
   */
  it('没有正在编辑的文章时，局部重写会说一句', async () => {
    const store = useArticleStore()

    await store.rewriteSection(0, 2)

    expect(store.lastError).toBe('没有正在编辑的文章')
    expect(api.regenerateSection, '没有文章就不该发请求').not.toHaveBeenCalled()
    expect(toast, '页面自己有守卫，store 不再弹一句').not.toHaveBeenCalled()
  })

  /**
   * **还没加载过人设列表时，保存照样要写回编辑态。**
   *
   * `ipId` 为 `null` 的意思是「**还不知道在看谁的人设**」，
   * **不是**「换了人设」——后者是 `ipId.value !== a.ipId`。
   *
   * 把两者混为一谈的话：没加载过列表就用 `selectArticle` 打开一篇、
   * 保存成功后**编辑态不写回**（正文与质检报告都停在保存前那一份），
   * 而保存本身是成功的——用户看不到任何提示。
   */
  it('还没加载过人设列表时，保存照样要写回编辑态', async () => {
    const newNote = '{"words":9}'
    const saved = { ...anArticle(1), contentMd: '新正文', qualityNote: newNote }
    const newReport = aReport()
    api.saveDraft.mockResolvedValue(saved)
    // **按 qualityNote 区分**：打开时那一列是空的 → 没有报告；
    // 保存后后端重算并写回 → 这一列有内容 → 才解析出报告。
    api.parseQualityReport.mockImplementation((note: string | null) =>
      (note === newNote ? newReport : null),
    )
    const store = useArticleStore()
    // **不调 `loadArticles`**：`ipId` 还是 null——「还不知道在看谁」
    await store.selectArticle(1)
    expect(store.report, '打开时还没有报告').toBeNull()

    const ok = await store.save('标题', '新正文')

    expect(ok).toBe(true)
    expect(store.current?.contentMd, '保存后那一份要写回').toBe('新正文')
    expect(store.streaming, '流式正文要写回保存后的新正文').toBe('新正文')
    expect(store.report, '质检报告要重新解析保存后那一份').toEqual(newReport)
  })

  /**
   * **保存响应回来时，不许把编辑态拉回上一篇。**
   *
   * 保存期间 `generating` 一直是 false，所以「点保存 → 立刻点另一篇文章」
   * 是**可达**的：此时 `current` 已经被换成 B，保存响应回来又把编辑态
   * 拉回 A → 用户选 B 的动作被**静默回滚**、B 里刚敲的字被覆盖。
   * 跨人设更糟（会把 A 的正文写进 B 的编辑框）。
   */
  it('保存响应回来时，不许把编辑态拉回上一篇', async () => {
    const articleA = { ...anArticle(1), contentMd: 'A 的正文' }
    const articleB = { ...anArticle(2), contentMd: 'B 的正文' }
    let resolveSave: (v: unknown) => void = () => {}
    api.saveDraft.mockReset()
    api.saveDraft.mockImplementationOnce(
      () => new Promise((r) => { resolveSave = r }),
    )
    const store = useArticleStore()
    // **先加载人设的列表**：这样「还在同一个人设下」这一条是成立的，
    // 落下来时只能由「还是不是同一篇」这一条来判——测的才是这一条。
    await store.loadArticles(7)
    api.getArticle.mockResolvedValueOnce(articleA)
    await store.selectArticle(1)
    expect(store.current?.id).toBe(1)

    // 保存在飞
    const p = store.save('标题', 'A 的正文')
    await flush()

    // 用户在保存还在飞的时候点了另一篇
    api.getArticle.mockResolvedValueOnce(articleB)
    await store.selectArticle(2)
    expect(store.current?.id, '已经切到 B 了').toBe(2)

    // 保存的响应这时才回来
    resolveSave(articleA)
    await p

    expect(store.current?.id, '保存响应不许把编辑态拉回 A').toBe(2)
    expect(store.streaming, 'B 的正文不许被 A 覆盖').toBe('B 的正文')
  })

  /**
   * **文章不属于当前在看的人设时，保存响应不许写回编辑态。**
   *
   * 这是「**还在同一个人设下**」那条纵深检查的护栏：
   * `current` 还是同一篇（`sameArticle` 成立），但这篇文章属于**别的人设**
   * ——写回编辑态就等于把别的人设的文章摆到当前人设的界面里。
   *
   * **换人设通常走 `loadArticles`**，它会**同步**把 `current` 清成 null，
   * 于是「还是不是同一篇」那条先拦住了。这条测的是**那个夹缝**：
   * 文章本身不属于当前人设，而编辑框里还开着它。
   */
  it('文章不属于当前在看的人设时，保存响应不许写回编辑态', async () => {
    const foreign = { ...anArticle(1, 9), contentMd: '原正文' }
    const saved = { ...anArticle(1, 9), contentMd: '保存后的正文', qualityNote: '{"words":9}' }
    const newReport = aReport()
    api.saveDraft.mockResolvedValue(saved)
    // **按 qualityNote 区分**：打开时那列是空的 → 没有报告；
    // 保存后后端写回 → 这一列有内容 → 才解析出报告。
    api.parseQualityReport.mockImplementation((note: string | null) =>
      (note === saved.qualityNote ? newReport : null),
    )
    const store = useArticleStore()
    // **正在看人设 7**
    await store.loadArticles(7)
    // **打开的却是人设 9 的那篇**
    api.getArticle.mockResolvedValueOnce(foreign)
    await store.selectArticle(1)
    expect(store.current?.ipId, '开着的是别的人设的那篇').toBe(9)
    expect(store.report, '打开时还没有报告').toBeNull()

    const ok = await store.save('标题', '保存后的正文')

    expect(ok, '保存本身是成功的（存回这篇文章自己的人设名下）').toBe(true)
    expect(store.current?.contentMd, '编辑态不许被写回').toBe('原正文')
    expect(store.streaming, '流式正文不许被写回').toBe('原正文')
    expect(store.report, '质检报告不许被写回').toBeNull()
  })

  it('取消生成会调后端的取消命令', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    await store.cancel()

    expect(api.cancelGenerate).toHaveBeenCalledWith(42)
  })

  it('收到终态进度却没收到回执 = 这次失败了', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    expect(store.generating).toBe(false)
    expect(store.lastError).toContain('生成失败')
  })

  /**
   * **终态进度的文案有四种**，不是一种。
   *
   * 后端给的是「生成已取消」时，界面就要说「生成已取消」——
   * **不能**改写成「生成失败」：用户自己点的取消，
   * 显示「失败」是倒退（他会以为出错了）。
   */
  it('终态进度是「生成已取消」时就说取消，不说失败', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成已取消',
      done: true,
    })

    expect(store.lastError).toBe('生成已取消')
    expect(store.lastError, '取消不是失败').not.toContain('生成失败')
    expect(store.generating).toBe(false)
  })

  /**
   * 任务体崩了时后端给的是「任务异常中断」——
   * 那句话比笼统的「生成失败」具体，**照原样留着**。
   */
  it('终态进度是「任务异常中断」时保留后端原话', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '任务异常中断',
      done: true,
    })

    expect(store.lastError).toBe('任务异常中断')
    expect(store.generating).toBe(false)
  })

  /**
   * **生成失败后，编辑框里不许留着半截正文。**
   *
   * `onProgress` 收到**终态**进度时只清了 `streamingTaskId` 与 `lastError`，
   * **没动 `streaming`**——而 `streaming` 里此时是**流式吐出来的半截正文**。
   * 创作台的编辑框是 `watch(() => art.streaming, …)` 喂的，
   * 于是那半截正文直接进了编辑框。
   *
   * 此时的 `current` 还是**上一篇**（生成的是**新**文章）→
   * 用户一点「保存」，半截正文就被写进**上一篇**——
   * 上一篇已保存的原文被覆盖。
   *
   * **要恢复的不变量**：`streaming` 永远属于 `current`。
   */
  it('生成失败后，编辑框回到当前文章的正文，不留半截正文', async () => {
    const store = useArticleStore()
    // 先打开一篇：生成的是**新**文章，`current` 仍然是这一篇
    await store.selectArticle(1)
    await store.generate(7, null)
    await flush()

    // 流式吐了几段
    emit('task://stream', { taskId: 42, articleId: null, delta: '半截正文', done: false })
    expect(store.streaming, '流式正文先进来').toBe('半截正文')

    // 收到终态失败进度
    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    expect(store.streaming, '半截正文不许留在编辑框里').toBe(store.current?.contentMd)
    expect(store.streaming, '要回到当前文章的正文').toBe('正文')
    expect(store.lastError, '失败原因要留在界面上').toContain('生成失败')
  })

  it('采集任务的进度不影响创作台', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'collect_materials',
      taskId: 42,
      pct: 100,
      msg: '采集完成',
      done: true,
    })

    expect(store.generating).toBe(true)
    expect(store.lastError).toBeNull()
  })

  /**
   * **生成中的进度（`done = false`）不许被当成终态。**
   *
   * 后端每次生成都会**先发一条 `done = false` 的「正在生成」**，
   * 之后才是分片与终态进度。`onProgress` 里那句 `if (!p.done) return`
   * 就是把非终态挡在外面的闸门。
   *
   * 去掉它，那条「正在生成」会被当成**失败**：转圈立刻停掉、
   * 正文永远不流，而界面上只显示「正在生成」四个字——**一句报错都没有**。
   */
  it('生成中的进度（done 为 false）不改变状态，正文照常流', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 10,
      msg: '正在生成',
      done: false,
    })

    expect(store.generating, '还在生成，不该停').toBe(true)
    expect(store.lastError, '非终态进度不许变成错误文案').toBeNull()

    emit('task://stream', { taskId: 42, articleId: null, delta: '第一段', done: false })
    expect(store.streaming, '正文照常流').toBe('第一段')
  })

  /**
   * **生成新文章时，旧的流式正文要清掉。**
   *
   * `onChunk` 只做 `streaming.value += c.delta`，它**不认得**缓冲区里
   * 原来装的是谁的内容。所以发起生成时必须清空——不然第一片分片会
   * **拼在上一篇的正文后面**，点保存就把这段混合文本写进库里。
   */
  it('生成新文章时，旧的流式正文要清掉', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    expect(store.streaming, '先打开一篇，编辑框里有正文').toBe('正文')

    await store.generate(7, null)

    expect(store.streaming, '生成新文章，旧正文不许留着').toBe('')

    emit('task://stream', { taskId: 42, articleId: null, delta: '第一段', done: false })
    expect(store.streaming, '分片不许拼在旧正文后面').toBe('第一段')
  })

  /**
   * **局部重写不许清空 `streaming`。**
   *
   * 创作台的编辑框是 `watch(() => art.streaming, v => { draftBody.value = v })`
   * 喂的：`streaming` 一清空，编辑框**立刻**就没了——
   * 不是「等重写完了才换」，是**点下按钮那一刻就空了**。
   *
   * 而局部重写要走一次模型调用，可能要几十秒。
   */
  it('局部重写发起后不会清空编辑框里的正文', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    expect(store.streaming).toBe('正文')

    await store.rewriteSection(0, 2)

    expect(store.streaming, '局部重写不是流式的，正文要保持原样').toBe('正文')
    expect(store.generating).toBe(true)
  })

  /**
   * **重写失败时，正文更不能消失。**
   *
   * 早先 `rewriteSection` 里那句 `streaming.value = ''` 会让失败路径
   * 把编辑框**永久停在空白**——用户刚才那段正文在界面上消失了，
   * 他会以为改坏了（其实后端根本没改，原文还在库里）。
   */
  it('局部重写失败时不会把用户的正文清空', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    await store.rewriteSection(0, 2)

    emit('task://progress', {
      job: 'generate_article',
      taskId: 43,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    expect(store.streaming, '失败时也不能把正文清空').toBe('正文')
    expect(store.lastError).toContain('生成失败')
    expect(store.generating).toBe(false)
  })

  /**
   * **成功那次的终态进度不许被当成失败。**
   *
   * 后端保证**先发完成回执、再发终态进度**，所以回执已经进了缓冲时，
   * 同 task id 的终态进度就是成功那次的**尾巴**——
   * 它要是被当成失败记下来，这次生成就会被判成「失败」。
   *
   * **为什么它不会被当成失败**：尾巴进的是失败缓冲，
   * 但 `consumeEarly()` **先查成功缓冲**——认领到回执时，
   * 会连带删掉**同一个 task id** 的那条失败记录。
   */
  it('回执先到之后同 task id 的终态进度不会把这次判成失败', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    // 回执先到（进缓冲）
    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })
    // 成功那次的尾巴：同 task id 的终态进度
    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成完成',
      done: true,
    })
    resolveGen(aTask(42))
    await p

    expect(store.current?.id, '这次是成功的').toBe(5)
    expect(store.lastError, '成功就不该有失败文案').toBeNull()
    expect(store.generating).toBe(false)
  })

  /**
   * **正常顺序下（invoke 先返回），成功那次的尾巴也不该被当成失败。**
   *
   * 这一条与上面那条走的是**不同的路径**：
   * 上面是「回执先到」（尾巴进缓冲，靠 `consumeEarly()` 认领时清掉），
   * 这一条是「invoke 先返回」——回执已经把这次收尾了，
   * 尾巴到达时 `streamingTaskId` 已经是 null，**不是自己那个任务**。
   *
   * **这条真正验证的是**：尾巴**不会**把这次判成失败。
   * 断言只有三条：文章到位（`current.id`）、没有失败文案（`lastError`）、
   * 不再转圈（`generating`）。
   *
   * **它没有验证的**：尾巴到底进没进缓冲。
   * `onProgress` 里 `if (pendingGenerates.value > 0)` 那个判据
   * **在正确性上是观察不到的**（任务 id 唯一，陈旧记录不会被误认领），
   * 它是**内存卫生**（别让陈旧事件占着缓冲、把有用的挤出去）——
   * 那条不变量另有测试盯着（缓冲封顶那两条）。
   */
  it('正常顺序下（任务记录先返回），成功那次的尾巴不会把这次判成失败', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    // 回执到了：这次已经收尾
    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })
    // 后端紧接着补的终态进度（成功那次的尾巴）
    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成完成',
      done: true,
    })

    expect(store.current?.id, '这次是成功的').toBe(5)
    expect(store.lastError, '成功就不该有失败文案').toBeNull()
    expect(store.generating).toBe(false)
  })

  /**
   * **第二次生成被入口守卫拒绝，第一个生成不受影响。**
   *
   * `streamingTaskId` 只有一个槽：第二个任务回来时会把第一个的任务 id 顶掉，
   * 第一个的回执（`42 !== 43`）就被当成「别人的」丢掉 →
   * **文章已经在后端落库了，界面永远不显示**；失败时更是**一句报错都没有**。
   *
   * 所以**本页面一次只支持一个生成**，第二个在**入口**就被拒绝：
   * **连请求都不发**（`generateArticle` 只被调一次）。
   *
   * 这条同时钉住两件事：
   * - **入口守卫还在**：去掉它 → 两个 invoke 都发出去 → `generateArticle` 变两次；
   * - **在途订阅的去重还在**：两个并发调用 await 的是**同一个**订阅 promise，
   *   去掉 `listening` 那个在途缓存 → 两个调用各订一遍 → `onEvent` 变六次 →
   *   重复订阅会把同一条分片处理两遍（正文变成双份）。
   */
  it('并发发起第二次生成时：它被入口守卫拒绝，第一个生成不受影响', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    // **同一个 tick 里的第二次点击**（不等第一个发起完）：
    // 两个调用会 await **同一个**在途订阅 promise（`listening` 缓存保证的），
    // 续体按注册顺序跑 → 第一个先过守卫，第二个看到 `generating` 已被顶高 → 被拒。
    const p = store.generate(7, null)
    const p2 = store.generate(7, null)
    await flush()

    expect(vi.mocked(onEvent), '三个事件只订阅一次').toHaveBeenCalledTimes(3)
    expect(api.generateArticle, '第二个生成不许发 invoke').toHaveBeenCalledTimes(1)
    expect(store.generating, '第一个生成还在进行').toBe(true)
    expect(toast, '要告诉用户为什么没反应').toHaveBeenCalledWith('已有生成在进行，请等它结束')

    // 第一个生成照常收尾
    resolveGen(aTask(42))
    await Promise.all([p, p2])

    // **同一条分片只处理一遍**：重复订阅会让正文变成双份。
    emit('task://stream', { taskId: 42, articleId: null, delta: '第一段', done: false })
    expect(store.streaming, '正文不能是双份').toBe('第一段')

    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })

    expect(store.current?.id, '第一个生成要照常完成').toBe(5)
    expect(store.lastError, '不该有失败文案').toBeNull()
    expect(store.generating).toBe(false)
  })

  /**
   * **生成在进行时，局部重写也被入口守卫拒绝。**
   *
   * 与「第二个生成」同一个道理：一次只支持一个生成，
   * 否则局部重写会把 `streamingTaskId` 顶掉，生成的那篇就再也回不来了。
   */
  it('生成在进行时，局部重写也被入口守卫拒绝', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    // 先打开一篇文章（局部重写得有文章才能改）
    await store.selectArticle(1)
    const p = store.generate(7, null)
    await flush()

    await store.rewriteSection(0, 2)

    expect(api.regenerateSection, '局部重写不许发 invoke').not.toHaveBeenCalled()
    expect(toast, '要告诉用户为什么没反应').toHaveBeenCalledWith('已有生成在进行，请等它结束')

    resolveGen(aTask(42))
    await p
  })

  /**
   * **订阅还没装上就退订了，要说一句话。**
   *
   * `ensureListening()` 返回 `false` 有两种含义：**订阅失败**（真故障，
   * `withToast` 已经弹过中文）与**订阅作废**（页面在订阅 resolve 之前就走了）。
   * 两者都静默吞掉的话，用户点了「生成」却既不转圈也不报错，
   * 像按钮坏了。
   */
  it('订阅还没装上就退订了，要说「本次生成已取消」', async () => {
    // 让订阅卡住：我们自己决定它什么时候装上。
    let release: () => void = () => {}
    const gate = new Promise<void>((r) => { release = r })
    vi.mocked(onEvent).mockImplementation(async (name: string, h: (p: unknown) => void) => {
      await gate
      ;(handlers[name] ??= []).push(h)
      return () => {}
    })
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    // 页面在订阅装上之前就走了
    store.stopListening()
    release()
    await p

    expect(info, '要告诉用户这次没跑起来').toHaveBeenCalledWith('本次生成已取消，页面已离开')
    expect(api.generateArticle, '订阅没成就不该发起生成').not.toHaveBeenCalled()
  })

  /**
   * **重写还没订阅上就退订了，要说「本次重写已取消」。**
   *
   * 与「本次生成已取消」**同一口径**：这是**中性提示**，不是错误——
   * 页面走了，这次重写本来就没跑起来，没有谁做错了什么。
   * 所以用 `toastInfo`，也不用半角冒号。
   */
  it('重写还没订阅上就退订了，要说「本次重写已取消」', async () => {
    // 让订阅卡住：我们自己决定它什么时候装上。
    let release: () => void = () => {}
    const gate = new Promise<void>((r) => { release = r })
    vi.mocked(onEvent).mockImplementation(async (name: string, h: (p: unknown) => void) => {
      await gate
      ;(handlers[name] ??= []).push(h)
      return () => {}
    })
    const store = useArticleStore()
    // **先打开一篇文章**：局部重写得有文章才能改
    await store.selectArticle(1)
    const p = store.rewriteSection(0, 2)
    await flush()

    // 页面在订阅装上之前就走了
    store.stopListening()
    release()
    await p

    expect(info, '要告诉用户这次没跑起来').toHaveBeenCalledWith('本次重写已取消，页面已离开')
    expect(api.regenerateSection, '订阅没成就不该发起重写').not.toHaveBeenCalled()
  })

  /**
   * **订阅失败时，已经装上的那几个监听器要退掉。**
   *
   * 三个事件订阅里只要有一个失败，另两个**已经装上了**：
   * 不退掉的话，它们会继续活着（`unlistenStream` 等仍是 `null`，
   * 下次还会再订一遍）→ 同一条事件被处理两遍（正文变成双份）。
   *
   * **而且失败要能重试**：不能把一个失败的 promise 永久缓存住。
   */
  it('三个事件里有一个订阅失败时，已经装上的那两个要退掉，并且还能重试', async () => {
    const unsubscribed: string[] = []
    vi.mocked(onEvent).mockImplementation(async (name: string, h: (p: unknown) => void) => {
      if (name === 'task://ready') throw new Error('无法订阅事件')
      ;(handlers[name] ??= []).push(h)
      return () => { unsubscribed.push(name) }
    })
    const store = useArticleStore()

    await store.generate(7, null)

    expect(api.generateArticle, '订阅没成功就不该发起生成').not.toHaveBeenCalled()
    expect(
      unsubscribed,
      '半装着的监听器会把同一条事件处理两遍，必须退掉',
    ).toEqual(['task://stream', 'task://progress'])

    // **失败要能重试**：订阅恢复正常后，再发起一次就该成。
    vi.mocked(onEvent).mockImplementation(async (name: string, h: (p: unknown) => void) => {
      ;(handlers[name] ??= []).push(h)
      return () => {}
    })
    await store.generate(7, null)

    expect(api.generateArticle, '重试要真的把请求发出去').toHaveBeenCalledTimes(1)
  })

  /**
   * **完成回执可能早于 invoke 的返回。**
   *
   * 后端 `generate_article` 的顺序是「建任务行 → 起后台任务 → 立刻返回任务记录」，
   * 于是回执完全可能比 invoke 的响应先到前端。
   *
   * 这时**不能**把它当成「别人的回执」丢掉：丢掉的话这次生成就永远收不了尾，
   * `generating` 永远是 true——界面上一直转圈，而且**没有任何报错**。
   *
   * 所以回执要先存进缓冲，等任务记录回来时再认领。
   */
  it('完成回执早于任务记录返回时，文章与报告照样到位', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    // 等订阅装上、请求发出去
    await flush()

    // **回执先到**：invoke 还没回来
    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })
    // 任务记录这时才回来
    resolveGen(aTask(42))
    await p

    expect(store.current?.id, '早到的回执必须被认领').toBe(5)
    expect(store.report, '早到的回执里带着质检报告').not.toBeNull()
    expect(store.generating, '这次已经结束了，不该还在转圈').toBe(false)
  })

  /**
   * **失败也可能早于 invoke 的返回。**
   *
   * 后端的失败路径**只发终态进度、不发完成回执**（失败详情在任务行里），
   * 所以这条进度是失败时**唯一**的状态收敛点。
   *
   * 丢掉它 → `generating` 永远为 true → 界面上一直转圈，而且没有任何报错。
   */
  it('终态进度早于任务记录返回时，不会一直转圈', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    // **失败先到**：invoke 还没回来
    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败',
      done: true,
    })
    resolveGen(aTask(42))
    await p

    expect(store.generating, '失败了就不该还在转圈').toBe(false)
    expect(store.lastError, '失败原因要留在界面上').toContain('生成失败')
  })

  /**
   * **打开一篇已存文章时，质检报告要从 `qualityNote` 里读出来。**
   *
   * 后端把整份报告以 JSON 原文存进这一列；不读的话「打开旧文章」时
   * 质检面板永远是空的——尽管这篇文章明明有报告。
   *
   * 解析放在 api 层（`parseQualityReport`），store 只调它。
   */
  it('打开已存文章时，质检报告从 qualityNote 里解析出来', async () => {
    const report = aReport()
    api.parseQualityReport.mockReturnValue(report)
    const store = useArticleStore()

    await store.selectArticle(1)

    expect(api.parseQualityReport, '要把 qualityNote 交给 api 层解析').toHaveBeenCalledWith(null)
    // **用 `toEqual` 不用 `toBe`**：报告存进 `ref` 之后是响应式代理，
    // 引用已经不是原来那个对象了（内容一样）。
    expect(store.report, '打开的文章要带着它的质检报告').toEqual(report)
  })

  /**
   * **保存成功后，质检面板要显示后端重算的那一份。**
   *
   * 后端 `save_draft` **会重算质检并写回 `quality_note`**，
   * 返回的 `Article` 里带着**新的** `qualityNote`。
   *
   * 不重新解析的话，用户改了正文再保存，面板里的字数、是否合格、相似度
   * 全是**保存前**那一份——**面板在说一件与库里不一致的事**。
   */
  it('保存成功后，质检报告刷新成后端重算的那一份', async () => {
    const store = useArticleStore()
    // 界面上正在看某个人设的列表（保存后要刷它）
    // **顺序与真实界面一致**：先刷列表，再从列表里打开一篇文章。
    await store.loadArticles(7)
    // 再打开一篇没有报告的旧文章
    await store.selectArticle(1)
    expect(store.report, '打开时还没有报告').toBeNull()
    vi.mocked(api.listArticles).mockClear()

    const newReport = aReport()
    const newNote = '{"words":9}'
    api.parseQualityReport.mockReturnValue(newReport)
    api.saveDraft.mockResolvedValue({ ...anArticle(1), contentMd: '新正文', qualityNote: newNote })

    const ok = await store.save('标题', '新正文')

    expect(ok).toBe(true)
    expect(
      api.parseQualityReport,
      '要用保存后返回的那份 qualityNote 重新解析',
    ).toHaveBeenCalledWith(newNote)
    expect(store.report, '面板要显示新报告，不是保存前那一份').toEqual(newReport)
    expect(api.listArticles, '保存后要刷新文章列表').toHaveBeenCalledTimes(1)
  })

  /**
   * **退订之后状态必须复位。**
   *
   * `stopListening()` 是导出的公开 API（页面卸载时调）：
   * 退订 = 这些任务的终态**永远收不到**了，所以转圈必须停、
   * 半截正文也必须清掉——否则用户看到的是「永远在生成」的假象。
   */
  it('退订之后不再转圈，编辑框里的半截正文也清空', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()
    emit('task://stream', { taskId: 42, articleId: null, delta: '半截正文', done: false })
    expect(store.generating).toBe(true)

    store.stopListening()

    expect(store.generating, '退订 = 终态永远收不到，必须复位').toBe(false)
    expect(store.streaming, '半截正文不该留在编辑框里').toBe('')

    // **退订之后还能重新订阅**：在途的订阅缓存要一起清掉，
    // 否则下一次会拿到那个「早就 resolve 过的旧 promise」，
    // 以为还订着（其实监听器已经退掉了）→ 终态永远收不到 → 永远转圈。
    vi.mocked(onEvent).mockClear()
    await store.generate(7, null)
    await flush()
    expect(vi.mocked(onEvent), '退订之后要重新订阅').toHaveBeenCalledTimes(3)
  })

  /**
   * **生成进行中不许换文章。**
   *
   * `streaming` 是**流式正文缓冲区**，而 `onChunk` 只按 `taskId` 放行、
   * **不看** `streaming` 里装的是谁的内容。
   * 中途换文章 → 下一片分片**拼在别篇文章的正文后面** →
   * 点「保存」把混合文本写进那篇文章，那篇文章被覆盖。
   *
   * 所以生成期间**不换文章**，并且要说一句话（不许静默）。
   */
  it('生成进行中不许换文章', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    await store.selectArticle(2)

    expect(api.getArticle, '生成期间不许去取别的文章').not.toHaveBeenCalled()
    expect(store.current, '当前文章不能被换掉').toBeNull()
    expect(toast, '要告诉用户为什么没反应').toHaveBeenCalledWith('已有生成在进行，请等它结束')

    // **分片照常拼进流式缓冲**：守卫不许把正文也弄丢。
    emit('task://stream', { taskId: 42, articleId: null, delta: '第一段', done: false })
    expect(store.streaming).toBe('第一段')
  })

  /**
   * **生成进行中不许保存。**
   *
   * 生成期间 `current` 仍然是**上一篇打开的文章**，而页面传给 `save()` 的正文
   * 跟着 `art.streaming` 走 → 保存下来的是那段**正在生成的正文**，
   * 写进了上一篇。
   *
   * 而且生成期间保存的语义本来就不成立：回执一到，正文会被整体换掉。
   */
  it('生成进行中不许保存', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    await store.generate(7, null)
    await flush()

    const ok = await store.save('标题', '正在生成的正文')

    expect(ok).toBe(false)
    expect(api.saveDraft, '生成期间不许发保存请求').not.toHaveBeenCalled()
    expect(toast, '要告诉用户为什么没反应').toHaveBeenCalledWith('生成正在进行，暂时不能保存')
  })

  /**
   * **早先那次订阅作废时，不许把后来那次的订阅缓存冲掉。**
   *
   * `listening` 缓存的是「在途的订阅动作」。**失败分支**原来**无条件**把它置 null
   * （早先是裸的 `listening = null`，后来才加上「只有自己仍是当前那一次」的守卫），
   * 而它并不知道此刻 `listening` 里装的已经不是自己那个 promise 了。
   * 作废分支里那行 `listening === mine` 是从失败分支抄过来的，
   * 在那边是**活的**、在这边是**恒假的**。
   *
   * 后果：后来那次（在途的）订阅被冲掉 → 再点一次「生成」就**又订一遍** →
   * 两套监听器同时活着 → 同一条流式分片被两个 handler 各拼一次 → **正文变成双份**。
   *
   * **这条用例走的是「作废」分支**：第 0 次订阅在途时页面卸载了
   * （`stopListening()` 先跑，`listenGeneration` 被 bump），
   * 它 resolve 时走的是作废分支——**不是**失败分支。
   * 失败分支（订阅真的抛错）由另一条用例
   * 「三个事件里有一个订阅失败时，已经装上的那两个要退掉，并且还能重试」守着。
   *
   * **断言的是 `onEvent` 的调用次数**：订了几遍是这件事唯一能观测到的后果，
   * 只断言「结果对不对」是**杀不掉**这个变异的。
   */
  it('早先那次订阅作废时，不许把后来那次的订阅缓存冲掉', async () => {
    // **三次订阅尝试**，各自一道闸门。
    // 第 0 次里「ready」那个订阅**故意**失败——这一路同时踩「失败」与「作废」，
    // 但走的是**作废**分支（作废判定排在失败判定前面）。
    const releases: Array<() => void> = []
    const gates: Array<Promise<void>> = []
    for (let i = 0; i < 3; i += 1) {
      let release: () => void = () => {}
      gates.push(new Promise<void>((r) => { release = r }))
      releases.push(release)
    }
    let calls = 0
    vi.mocked(onEvent).mockImplementation(async (name: string, h: (p: unknown) => void) => {
      const attempt = Math.floor(calls / 3)
      calls += 1
      await gates[attempt]
      if (attempt === 0 && name === 'task://ready') throw new Error('无法订阅事件')
      ;(handlers[name] ??= []).push(h)
      return () => {}
    })
    const store = useArticleStore()
    // 第 0 次尝试（在途）
    const p0 = store.generate(7, null)
    await flush()
    // 页面卸载 → 在途的订阅作废，缓存被清掉
    store.stopListening()
    // 第 1 次尝试（**在途**）
    const p1 = store.generate(7, null)
    await flush()
    // 第 0 次这时才 resolve，并且失败
    releases[0]()
    await flush()
    // 第 2 次尝试：缓存被冲掉的话，这里会**多订一遍**
    const p2 = store.generate(7, null)
    await flush()

    expect(
      vi.mocked(onEvent),
      '后来那次订阅的缓存不许被冲掉（不然会重复订阅 → 正文双份）',
    ).toHaveBeenCalledTimes(6)

    releases[1]()
    releases[2]()
    await Promise.all([p0, p1, p2])
  })

  /**
   * **订阅真失败时要说一句中文，不能静悄悄。**
   *
   * `ensureListening()` 把失败**抛出去**，由 `withToast` 弹一句中文。
   * 静悄悄的话，用户点了「生成」，界面毫无动静，像按钮坏了。
   *
   * **「订阅作废」（页面在 resolve 之前就走了）不是错误**：
   * 那一条不弹「失败」，弹的是「本次生成已取消」。
   */
  it('订阅真失败时要说一句中文，不能静悄悄', async () => {
    vi.mocked(onEvent).mockImplementation(async (name: string) => {
      if (name === 'task://ready') throw new Error('无法订阅事件')
      return () => {}
    })
    const store = useArticleStore()

    await store.generate(7, null)

    expect(toast, '订阅失败要说一句中文').toHaveBeenCalledWith('订阅生成事件失败: 无法订阅事件')
    expect(info, '这不是取消，不该说「页面已离开」').not.toHaveBeenCalledWith('本次生成已取消，页面已离开')
    expect(api.generateArticle, '订阅没成功就不该发起生成').not.toHaveBeenCalled()
  })

  /**
   * **订阅失败且页面已经离开时，只说「本次生成已取消」。**
   *
   * 订阅**既失败又被退订作废**时，本来会弹**两条** toast：
   * 「订阅生成事件失败: 无法订阅事件」与「本次生成已取消，页面已离开」。
   *
   * **作废要先判**：页面已经走了，「订阅失败」那句话**没有接收者**；
   * 故障也不会丢——`stopListening()` 已经把 `listening` 缓存清掉，
   * 下一次进页面重订阅时会重新报失败。
   */
  it('订阅失败且页面已经离开时，只说「本次生成已取消」', async () => {
    // 让失败**晚一点**发生：先退订（页面离开），再让它失败。
    let release: () => void = () => {}
    const gate = new Promise<void>((r) => { release = r })
    vi.mocked(onEvent).mockImplementation(async (name: string) => {
      if (name === 'task://ready') {
        await gate
        throw new Error('无法订阅事件')
      }
      return () => {}
    })
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    // 页面在订阅装上之前就走了
    store.stopListening()
    // 这时订阅才失败
    release()
    await p

    expect(info, '要告诉用户这次没跑起来').toHaveBeenCalledWith('本次生成已取消，页面已离开')
    expect(
      toast,
      '页面已经走了，订阅失败那句没有接收者',
    ).not.toHaveBeenCalledWith('订阅生成事件失败: 无法订阅事件')
    expect(api.generateArticle, '订阅没成就不该发起生成').not.toHaveBeenCalled()
  })

  /**
   * **换人设时，上一个人设的编辑态要清掉。**
   *
   * 编辑框里若还留着上一个人设那篇的正文，用户改一改点保存 →
   * **写回上一个人设名下**。用户以为在写新人设的东西。
   *
   * **清空要趁在请求之前**（先例见 `stores/material.ts` 的 `loadMaterials()`）：
   * 请求失败时列表不会更新，旧行会一直赖着。
   */
  it('换人设时，上一个人设的列表与编辑态都要清掉', async () => {
    const store = useArticleStore()
    await store.loadArticles(7)
    await store.selectArticle(1)
    expect(store.current, '先打开一篇').not.toBeNull()
    expect(store.streaming).toBe('正文')

    // **新人设的列表请求失败**：清空必须已经做过了。
    api.listArticles.mockRejectedValueOnce(new Error('读取文章列表失败'))
    await store.loadArticles(8)

    expect(store.articles, '换人设要换列表空间').toEqual([])
    expect(store.current, '编辑态不许留着别人人设的正文').toBeNull()
    expect(store.report, '质检报告也要清').toBeNull()
    expect(store.streaming, '流式正文也要清').toBe('')
  })

  /**
   * **同一个人设重复加载列表**（`applyReady()` 刷列表走的就是这条路）
   * **不许清编辑态**：清了会把用户正在看的东西抹掉。
   */
  it('同一个人设重复加载列表时，不许把正在看的文章抹掉', async () => {
    const store = useArticleStore()
    await store.loadArticles(7)
    await store.selectArticle(1)

    await store.loadArticles(7)

    expect(store.current, '刷列表不该把用户正在看的文章抹掉').not.toBeNull()
    expect(store.streaming).toBe('正文')
  })

  /**
   * **旧的人设列表响应不许覆盖新人设的列表。**
   *
   * 快速切人设时，甲的请求比乙慢、甲的响应后到 → 列表里是**甲**的文章，
   * 而界面在看**乙**——正是 `stores/material.ts` 的 `materialsSeq`
   * 防掉的那一类错位。
   *
   * 序号守卫只管**请求回填**：「换人设要清空列表与编辑态」那段是**同步**的
   * （在 await 之前），早一步做掉。
   */
  it('旧的人设列表响应不许覆盖新人设的列表', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    api.listArticles.mockReset()
    // 第一次（甲）：慢
    api.listArticles.mockImplementationOnce(
      () => new Promise((r) => { resolveFirst = r }),
    )
    // 第二次（乙）：快
    api.listArticles.mockResolvedValueOnce([anArticle(2, 8)])
    const store = useArticleStore()

    const p1 = store.loadArticles(7)
    const p2 = store.loadArticles(8)
    await p2
    expect(store.articles.map((a) => a.id), '新人设的列表先到').toEqual([2])

    // 甲的响应后到
    resolveFirst([anArticle(1, 7)])
    await p1

    expect(
      store.articles.map((a) => a.id),
      '旧响应不许覆盖新列表',
    ).toEqual([2])
  })

  /**
   * **回执属于别的人设时，不许落进编辑态。**
   *
   * 在甲的人设下发起生成 → 生成期间切到乙 → 回执到达 →
   * 编辑框里出现**甲**的那篇新文章，而左栏列表是乙的 →
   * 用户改一改点保存 → **写回甲名下**。
   *
   * 文章**已经落库**了（后端写的），切回原人设就能在列表里看到。
   */
  it('回执属于别的人设时，不许落进编辑态', async () => {
    const store = useArticleStore()
    await store.loadArticles(7)
    await store.generate(7, null)
    await flush()

    // 生成期间切到别的人设
    await store.loadArticles(8)
    // 回执到了：它属于**原来那个人设**
    emit('task://ready', { taskId: 42, article: anArticle(5, 7), report: aReport() })

    expect(store.current, '别人人设的文章不许落进编辑态').toBeNull()
    expect(store.report, '质检报告也不许落进编辑态').toBeNull()
    expect(store.streaming, '流式正文也不许落进编辑态').toBe('')
    // **这不是错误**：文章已经生成成功了，只是它属于别的人设。
    // 所以用**中性**提示，不用红色错误条，也不用半角冒号。
    expect(info, '要告诉用户文章在哪').toHaveBeenCalledWith('文章已在原人设下生成完成，切回原人设就能看到')
    expect(toast, '这不是错误，不该用错误提示').not.toHaveBeenCalled()
  })

  /**
   * **退订时清掉早到事件的缓冲。**
   *
   * 退订之后不会再有新的事件来认领缓冲里的回执/失败，
   * 留着只是白占地方。
   *
   * **不清的后果**：退订之后任务记录才回来 → `consumeEarly()` 认领了
   * 那条早就作废的回执 → 界面显示一篇**根本没在生成**的文章。
   */
  it('退订时清掉早到事件的缓冲', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    // 早到的回执与早到的失败都进了缓冲
    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })
    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    store.stopListening()
    resolveGen(aTask(42))
    await p

    expect(store.current, '退订后早到的回执不许再被认领').toBeNull()
    expect(store.lastError, '退订后早到的失败不许再被认领').toBeNull()
  })

  /**
   * **早到事件的缓冲满了要丢最早的一条。**
   *
   * 缓冲只用来应对「终态先于 invoke 返回」那一种竞态，用完即可丢。
   * 应用长时间开着时它会一直涨，所以留个上限（64 条）。
   *
   * **这里依赖 `Map` 的插入顺序**：最早进来的就是最早该走的。
   */
  it('早到事件的缓冲满了，最早的一条被丢出去', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    // 塞 65 条（上限 64）：最早的那条（task id 1）要被丢出去
    for (let id = 1; id <= 65; id += 1) {
      emit('task://ready', { taskId: id, article: anArticle(id), report: aReport() })
    }
    resolveGen(aTask(1))
    await p

    expect(store.current, '最早的那条已经被丢出去了').toBeNull()
  })

  it('早到事件的缓冲满了，最新的一条还在', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    for (let id = 1; id <= 65; id += 1) {
      emit('task://ready', { taskId: id, article: anArticle(id), report: aReport() })
    }
    resolveGen(aTask(65))
    await p

    expect(store.current, '最新的一条不能被丢').not.toBeNull()
    expect(store.current?.id).toBe(65)
  })

  /**
   * **没有正在编辑的文章时，保存要说一句。**
   */
  it('没有正在编辑的文章时，保存会说一句', async () => {
    const store = useArticleStore()

    const ok = await store.save('标题', '正文')

    expect(ok).toBe(false)
    expect(store.lastError).toBe('没有正在编辑的文章')
    expect(api.saveDraft, '没有文章就不该发请求').not.toHaveBeenCalled()
  })

  /**
   * **生成还在发起中时点「取消」，要说一句话。**
   *
   * invoke 还没返回的窗口里 `streamingTaskId` 还是 null，
   * 用户点「取消」毫无反应，像按钮坏了。
   */
  it('生成还在发起中时点取消，要说一句话', async () => {
    let resolveGen: (t: unknown) => void = () => {}
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGen = r }),
    )
    const store = useArticleStore()
    const p = store.generate(7, null)
    await flush()

    await store.cancel()

    expect(api.cancelGenerate, '还没有任务 id 就不该发取消命令').not.toHaveBeenCalled()
    expect(toast, '要告诉用户为什么没反应').toHaveBeenCalledWith('生成还在发起中，暂时不能取消')

    resolveGen(aTask(42))
    await p
  })

  it('什么都没生成时点取消，也要说一句话', async () => {
    const store = useArticleStore()

    await store.cancel()

    expect(api.cancelGenerate, '没有任务就不该发取消命令').not.toHaveBeenCalled()
    expect(toast, '不许静默').toHaveBeenCalledWith('当前没有正在进行的生成')
  })

  /**
   * **取消的文案要说清「不会立刻停下」。**
   *
   * 后端 `commands/article.rs`：取消标记只在**整篇返回之后**才检查，
   * 所以模型会把这一篇跑完（token 与当日次数闸门照扣），结果被丢弃。
   * 早先的文案写「模型会在当前这一段结束后停下」，与后端实际语义不符。
   */
  it('取消的文案要说清「不会立刻停下」', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    await store.cancel()

    expect(api.cancelGenerate).toHaveBeenCalledWith(42)
    // **取消已受理不是错误**：用**中性**提示，别弹成红色。
    expect(info).toHaveBeenCalledWith('已请求取消，模型会把这一篇跑完才作废，这次的结果不会保留')
    expect(toast, '取消不是错误，不该用错误提示').not.toHaveBeenCalled()
  })

  /**
   * **任务行没写进去时，不许说「详情见任务中心」。**
   *
   * 后端 `finish_task` 在写任务行失败时给进度文案加后缀
   * 「（任务结果未能写入数据库）」。恰恰是这种情况下任务行**没**写进去，
   * 任务中心里**没有**详情——说「详情见任务中心」是把用户指到死路。
   *
   * **后缀要留住**：那是「这次的结果没记上」的唯一线索。
   */
  it('任务行没写进去时，不说「详情见任务中心」，但把后缀留住', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败（任务结果未能写入数据库）',
      done: true,
    })

    expect(store.lastError, '后缀要留住').toContain('任务结果未能写入数据库')
    expect(store.lastError, '任务行没写进去，任务中心里没有详情').not.toContain('详情见任务中心')
  })

  /**
   * **任务行写进去了时说「详情见任务中心」**——那种情况下详情确实在任务行里。
   */
  it('任务行写进去了时说「详情见任务中心」', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    expect(store.lastError).toBe('生成失败，详情见任务中心')
  })

  /**
   * **「生成已取消」带后缀时也保留后缀**——
   * 与「生成失败」带后缀时**同一套口径**（早先是一个丢一个留）。
   */
  it('「生成已取消」带后缀时也保留后缀', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成已取消（任务结果未能写入数据库）',
      done: true,
    })

    expect(store.lastError).toBe('生成已取消（任务结果未能写入数据库）')
    expect(store.lastError).not.toContain('详情见任务中心')
  })

  /**
   * **草稿归 store 管。**
   *
   * 早先草稿是**页面本地的 ref**：切换路由把组件销毁 → 那个 ref 跟着没了 →
   * 用户刚敲的字**静默丢失**，没有任何提示，`dirty` 还变回 false。
   *
   * 现在草稿在 store 里（store 跨路由存活），离开页面再回来时
   * 编辑框里还是刚才那段。
   */
  it('选中一篇文章后，草稿在 store 里，内容就是那篇的标题与正文', async () => {
    const store = useArticleStore()

    await store.selectArticle(1)

    expect(store.draftTitle, '草稿标题就是那篇的标题').toBe('标题')
    expect(store.draftBody, '草稿正文就是那篇的正文').toBe('正文')
  })

  /**
   * **换人设时草稿要跟着清空。**
   *
   * 编辑框里若还留着上一个人设的正文，用户改一改点保存 →
   * **写回上一个人设名下**。用户以为在写新人设的东西。
   */
  it('换人设时草稿要跟着清空', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    store.draftBody = '用户敲的字'

    await store.loadArticles(8)

    expect(store.draftBody, '不许把上一个人设的草稿带过去').toBe('')
    expect(store.draftTitle, '标题草稿也要清').toBe('')
  })

  /**
   * **刷新同一个人的列表不许冲掉草稿。**
   *
   * `applyReady()` 刷列表走的就是 `loadArticles(同一个 id)` 这条路。
   * 清了草稿就把用户正在看的东西抹掉——而生成刚完成时正是走这条路。
   */
  it('刷新同一个人的列表不许冲掉草稿', async () => {
    const store = useArticleStore()
    await store.loadArticles(7)
    await store.selectArticle(1)
    store.draftBody = '用户敲的字'

    await store.loadArticles(7)

    expect(store.draftBody, '列表刷新不许把草稿冲掉').toBe('用户敲的字')
  })

  /**
   * **选中另一篇时草稿换成那篇的。**
   *
   * 否则编辑框里留着上一篇的正文，用户一点保存就把它写进刚打开的那篇。
   */
  it('选中另一篇时草稿换成那篇的', async () => {
    const articleA = { ...anArticle(1), title: '甲的标题', contentMd: '甲的正文' }
    const articleB = { ...anArticle(2), title: '乙的标题', contentMd: '乙的正文' }
    api.getArticle.mockReset()
    api.getArticle.mockResolvedValueOnce(articleA).mockResolvedValueOnce(articleB)
    const store = useArticleStore()

    await store.selectArticle(1)
    store.draftBody = '用户敲的字'
    await store.selectArticle(2)

    expect(store.draftTitle).toBe('乙的标题')
    expect(store.draftBody, '草稿要换成刚选中的那篇').toBe('乙的正文')
  })

  /**
   * **保存成功后不再算脏。**
   *
   * 用户可能输入了带首尾空白的标题，服务端会 trim。
   * 不同步草稿的话，保存成功后草稿仍与库里那篇不一致 →
   * 界面还在说「有未保存的改动」，而正文明明已经存进去了。
   */
  it('保存成功后草稿与库里那篇对齐，不再算脏', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    // **服务端会把标题的首尾空白 trim 掉**
    api.saveDraft.mockReset()
    api.saveDraft.mockImplementation(async (_id: number, title: string) => ({
      ...anArticle(1),
      title: title.trim(),
      contentMd: '新正文',
    }))
    // 用户敲进去的样子
    store.draftTitle = '  标题  '
    store.draftBody = '新正文'

    const ok = await store.save('  标题  ', '新正文')

    expect(ok).toBe(true)
    expect(store.draftTitle, '标题要跟着服务端 trim 过的来').toBe('标题')
    expect(store.draftBody, '正文要跟着服务端存进去的来').toBe('新正文')
    expect(store.draftTitle, '标题不许与库里那篇不一致').toBe(store.current?.title)
    expect(store.draftBody, '正文不许与库里那篇不一致').toBe(store.current?.contentMd)
  })

  /**
   * **生成中编辑框显示的是流式正文。**
   *
   * 这样离开页面再回来时，编辑框里是**正在生成的那一段**，
   * 而不是上一段。
   */
  it('生成中编辑框显示的是流式正文', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://stream', { taskId: 42, articleId: null, delta: '第一段', done: false })
    emit('task://stream', { taskId: 42, articleId: null, delta: '第二段', done: false })

    expect(store.draftBody, '生成中编辑框显示流式正文').toBe('第一段第二段')
  })

  /**
   * **生成新文章时，草稿要跟着旧正文一起清掉。**
   *
   * 生成的是一篇**新文章**，旧正文本来就不该留着。
   */
  it('生成新文章时草稿要跟着旧正文一起清掉', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    expect(store.draftBody, '先打开一篇，草稿里有正文').toBe('正文')

    await store.generate(7, null)

    expect(store.draftBody, '旧正文不许留着').toBe('')
  })

  /**
   * **后到的响应不许把用户的选择改回去。**
   *
   * 文章列表里点甲、隔几百毫秒点乙 → `getArticle(甲)` 后到 →
   * `current` = 甲、编辑框 = 甲的正文、列表高亮甲——
   * 而用户最后点的是乙，被**静默回退**，无报错、无提示。
   */
  it('后到的响应不许把用户的选择改回去', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    const first = new Promise((r) => { resolveFirst = r })
    api.getArticle.mockReset()
    api.getArticle
      // 甲：慢
      .mockImplementationOnce(() => first)
      // 乙：快
      .mockResolvedValueOnce({ ...anArticle(2), title: '第二篇' })
    const store = useArticleStore()

    const p1 = store.selectArticle(1)
    const p2 = store.selectArticle(2)
    await p2

    expect(store.current?.id, '第二篇先到').toBe(2)

    // 甲这时才返回（过期）
    resolveFirst({ ...anArticle(1), title: '第一篇' })
    await p1

    expect(store.current?.id, '后到的响应不许把选择改回去').toBe(2)
    expect(store.draftTitle, '草稿也不许被旧响应换掉').toBe('第二篇')
  })

  /**
   * **生成完成后，草稿要换成刚生成的那篇。**
   *
   * 回执到了之后 `current` 换成了新文章，编辑框要跟着换——
   * 否则用户接着编辑的还是上一篇的正文，一点保存就把新文章覆盖了。
   */
  it('生成完成后，草稿换成刚生成的那篇', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    emit('task://ready', {
      taskId: 42,
      article: { ...anArticle(5), title: '新文章', contentMd: '新正文' },
      report: aReport(),
    })

    expect(store.current?.id).toBe(5)
    expect(store.draftTitle, '草稿标题要换成新文章的').toBe('新文章')
    expect(store.draftBody, '草稿正文要换成新文章的').toBe('新正文')
  })

  /**
   * **别人人设的分片不许拼进来。**
   *
   * 点「生成」→ 生成期间切到别的人设 → 迟到的分片仍被认领 →
   * 编辑框里出现**属于别人人设**的半截文章，而界面在当前人设的名下 →
   * 那段文字**存不进去也删不掉**。
   */
  it('别人人设的分片不许拼进来', async () => {
    const store = useArticleStore()
    await store.loadArticles(7)
    await store.generate(7, null)
    await flush()

    // 生成期间切到别的人设
    await store.loadArticles(8)

    // 甲人设的迟到分片：task id 还是对的那个
    emit('task://stream', { taskId: 42, articleId: null, delta: '甲的半截正文', done: false })

    expect(store.streaming, '别人人设的分片不许拼进来').not.toContain('甲的半截正文')
    expect(store.draftBody, '草稿里也不许有别人人设的分片').not.toContain('甲的半截正文')
  })

  /**
   * **回执属于别人人设时，要把流式正文清掉。**
   *
   * 拒收时编辑框里那段是**别人人设**的内容——
   * 留着它就是在当前人设的名下显示别人的半截文章。
   */
  it('回执属于别人人设时，要把流式正文清掉', async () => {
    const store = useArticleStore()
    await store.loadArticles(7)
    await store.generate(7, null)
    await flush()

    // 甲人设的半截正文已经在流式缓冲区里
    emit('task://stream', { taskId: 42, articleId: null, delta: '甲的半截正文', done: false })
    expect(store.streaming, '半截正文先进来').toBe('甲的半截正文')

    // 回执属于**别人人设**（不是当前在看的人设）→ 拒收
    emit('task://ready', { taskId: 42, article: anArticle(5, 9), report: aReport() })

    expect(store.current, '别人人设的文章不许落进编辑态').toBeNull()
    expect(store.streaming, '别人人设的半截正文必须清掉').toBe('')
    expect(store.draftBody, '草稿也要跟着清').toBe('')
  })

  /**
   * **生成成功后，这次的归属要作废**（`streamingIpId` 归 null）。
   *
   * **不清的后果**：下一次生成的分片可能被误判成「别人人设的」——
   * `onChunk` 的守卫是「`streamingIpId` 不是 null 且与当前人设不同就拒收」，
   * 于是**新生成的那篇**的分片被拒收，正文永远出不来。
   *
   * **前置必须先让它非 null**：否则断言恒真（`null` 本来就是初值）。
   */
  it('生成成功后，这次生成的归属要作废', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()
    expect(store.streamingIpId, '生成中要有归属').toBe(7)

    emit('task://ready', { taskId: 42, article: anArticle(5), report: aReport() })

    expect(store.streamingIpId, '收尾后归属要作废').toBeNull()
  })

  /**
   * **回执属于别人人设时（拒收分支），这次的归属也要作废。**
   *
   * 拒收 = 这次生成已经收尾了（文章落在别的人设名下）。
   * 归属还留着的话，下一次生成的分片会被误判成「别人人设的」。
   */
  it('回执属于别人人设时，这次生成的归属要作废', async () => {
    const store = useArticleStore()
    // **先加载人设的列表**：拒收分支的条件是「当前人设不是 null 且与回执不符」
    await store.loadArticles(7)
    await store.generate(7, null)
    await flush()
    expect(store.streamingIpId, '生成中要有归属').toBe(7)

    // 回执属于**别人人设** → 走拒收分支
    emit('task://ready', { taskId: 42, article: anArticle(5, 9), report: aReport() })

    expect(store.streamingIpId, '拒收后归属要作废').toBeNull()
  })

  /**
   * **生成失败后，这次的归属也要作废。**
   *
   * 失败路径只发终态进度、不发完成回执，那条进度是**唯一**的收尾点——
   * 归属不清的话就没有别的机会清了。
   */
  it('生成失败后，这次生成的归属要作废', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()
    expect(store.streamingIpId, '生成中要有归属').toBe(7)

    emit('task://progress', {
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    expect(store.streamingIpId, '失败收尾后归属要作废').toBeNull()
  })

  /**
   * **刷新同一个人的列表，不许作废在途的「打开某一篇」。**
   *
   * `loadArticles()` 里那句 `selectSeq += 1` 只在**换人设**时该 bump：
   * 同一个人设的列表刷新（`applyReady()` 刷列表走的就是这条路）
   * bump 了会把用户正在看的那篇的在途请求作废 →
   * 请求被作废 → `current` 不变 → **界面像是没反应**（点了文章打不开）。
   */
  it('刷新同一个人的列表，不许作废在途的「打开某一篇」', async () => {
    let resolveGet: (v: unknown) => void = () => {}
    api.getArticle.mockReset()
    api.getArticle.mockImplementationOnce(
      () => new Promise((r) => { resolveGet = r }),
    )
    const store = useArticleStore()
    // **先加载人设的列表**：这样后面那次才是「同一个人设的刷新」，
    // 而不是「换人设」（换人设本来就该作废在途的打开请求）。
    await store.loadArticles(7)

    // 「打开某一篇」在飞（**不要 await**）
    const p = store.selectArticle(1)
    await flush()

    // 同一个人设的列表刷新
    await store.loadArticles(7)

    // 这时才回来
    resolveGet(anArticle(1))
    await p

    expect(store.current?.id, '这次打开没有被打断').toBe(1)
  })

  /**
   * **退订不许销毁用户自己敲的标题草稿。**
   *
   * 草稿是**用户的字**。退订只是一个事件收不到的通知，
   * 它没有资格销毁用户敲的东西。
   *
   * **更不能清整份草稿**：`stopListening` 是**对外导出**的，
   * 将来页面在 `onUnmounted` 里调它时，
   * 清草稿会把 P0-1 刚修好的「切页丢字」重新引进来。
   */
  it('退订不许销毁用户自己敲的标题草稿', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    store.draftTitle = '用户敲的标题'

    store.stopListening()

    expect(store.draftTitle, '退订没有资格销毁用户敲的字').toBe('用户敲的标题')
  })

  /**
   * **退订后正文回到当前文章的正文**，不留半截生成内容。
   *
   * 退订之后半截正文**永远收不到后续分片**，
   * 留着它就是一段**残缺**的文章摆在编辑框里。
   * 回退到当前文章的正文，与「生成失败」那条路径同一口径。
   */
  it('退订后正文回到当前文章的正文，不留半截生成内容', async () => {
    const store = useArticleStore()
    // 先打开一篇：生成的是**新**文章，`current` 仍然是这一篇
    await store.selectArticle(1)
    await store.generate(7, null)
    await flush()

    // 流式吐了几段
    emit('task://stream', { taskId: 42, articleId: null, delta: '半截正文', done: false })
    expect(store.draftBody, '流式正文先进来').toBe('半截正文')

    store.stopListening()

    expect(store.draftBody, '半截正文不许留在编辑框里').toBe(store.current?.contentMd)
    expect(store.draftBody, '要回到当前文章的正文').toBe('正文')
  })

  /**
   * **生成开始时，标题与正文草稿一起清掉。**
   *
   * 生成的是一篇**新文章**：旧正文本来就不该留着，
   * **标题也一起清**——否则「当前没有文章」时用户敲的标题留在标题框里，
   * 而正文框是空的，**一屏自相矛盾**。
   *
   * **这不会丢用户的字**：`Studio.vue` 的 `onGenerate` 里有 `dirty` 守卫，
   * 有未保存的改动时那次生成根本发不出去。
   */
  it('生成开始时，标题与正文草稿一起清掉', async () => {
    const store = useArticleStore()
    await store.selectArticle(1)
    store.draftTitle = '标题草稿'
    store.draftBody = '正文草稿'

    await store.generate(7, null)

    expect(store.draftTitle, '标题草稿不许留着').toBe('')
    expect(store.draftBody, '旧正文不许留着').toBe('')
  })
})
