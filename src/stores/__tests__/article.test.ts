import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

/**
 * **必须用 `vi.hoisted`**：`vi.mock` 的工厂函数会被 vitest 提升到文件顶部，
 * 而 `import` 语句又比模块体先执行。若把 `vi.fn()` 写在普通 `const` 里，
 * 工厂在模块体执行**之前**就跑到了 → 变量还在 TDZ。
 */
const { api, toast } = vi.hoisted(() => ({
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
}))

vi.mock('../../api/article', () => ({
  STREAM_EVENT: 'task://stream',
  READY_EVENT: 'task://ready',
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

/** 捕获事件订阅的处理器，测试里手动触发。 */
const handlers: Record<string, (p: unknown) => void> = {}

vi.mock('../../api/events', () => ({
  onEvent: vi.fn(async (name: string, h: (p: unknown) => void) => {
    handlers[name] = h
    return vi.fn()
  }),
}))

/**
 * 必须 mock 掉 `api/client`：它在模块顶层 import 了 naive-ui 的
 * `createDiscreteApi`，而本机 vitest 是 `environment: 'node'`（没有 DOM）。
 *
 * **语义要跟真的 `withToast` 一致**：失败时返回 `null`。
 */
vi.mock('../../api/client', () => ({
  withToast: async (p: Promise<unknown>) => {
    try {
      return await p
    } catch {
      return null
    }
  },
  toastError: toast,
}))

import { useArticleStore } from '../article'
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
    for (const fn of Object.values(api)) vi.mocked(fn).mockReset()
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

    handlers['task://stream']?.({ taskId: 42, articleId: null, delta: '第一段', done: false })
    handlers['task://stream']?.({ taskId: 42, articleId: null, delta: '第二段', done: false })

    expect(store.streaming).toBe('第一段第二段')
  })

  it('别人任务的片段不许拼进来', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    handlers['task://stream']?.({ taskId: 999, articleId: null, delta: '别人的', done: false })

    expect(store.streaming).toBe('')
  })

  it('收到完成回执后文章与质检报告都到位', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    handlers['task://ready']?.({ taskId: 42, article: anArticle(5), report: aReport() })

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
    expect(store.lastError).toContain('正文包含禁用词')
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

    handlers['task://progress']?.({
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

    handlers['task://progress']?.({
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

    handlers['task://progress']?.({
      job: 'generate_article',
      taskId: 42,
      pct: 100,
      msg: '任务异常中断',
      done: true,
    })

    expect(store.lastError).toBe('任务异常中断')
    expect(store.generating).toBe(false)
  })

  it('采集任务的进度不影响创作台', async () => {
    const store = useArticleStore()
    await store.generate(7, null)
    await flush()

    handlers['task://progress']?.({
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

    handlers['task://progress']?.({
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
   * **判据是「同一个 task id 的回执已经到过」，不是文案**
   * （不看「生成完成」四个字——那是把后端的措辞抄进前端）。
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
    handlers['task://ready']?.({ taskId: 42, article: anArticle(5), report: aReport() })
    // 成功那次的尾巴：同 task id 的终态进度
    handlers['task://progress']?.({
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
   * **「回执到过」不等于「这条进度是成功那次的尾巴」。**
   *
   * 两个生成同时在飞时：A 的完成回执先到（进缓冲），紧接着 B 的终态失败进度也到了。
   * 若判据写成「**有过回执**就忽略这条进度」，B 的失败就被吞了：
   * B 的任务记录回来时找不到自己的失败记录 → 只能当成「还在跑」→
   * `generating` 永远为 true（界面上一直转圈），而且**没有任何报错**。
   *
   * 正确的判据是「**同一个 task id** 的回执到过」——
   * 必须是同一次生成的尾巴才忽略，别人的回执跟你没关系。
   */
  it('并发两个生成时，别人的回执不会把这次的失败吞掉', async () => {
    // 每次调用挂一个待决的 promise：**按调用顺序**对应两次生成。
    const resolvers: Array<(t: unknown) => void> = []
    api.generateArticle.mockReset()
    api.generateArticle.mockImplementation(
      () => new Promise((r) => { resolvers.push(r as (t: unknown) => void) }),
    )
    const store = useArticleStore()
    const pa = store.generate(7, null)
    const pb = store.generate(7, null)
    await flush()
    expect(resolvers.length, '两个请求都要发出去了').toBe(2)

    // A 的完成回执先到（进缓冲）
    handlers['task://ready']?.({ taskId: 42, article: anArticle(5), report: aReport() })
    // B 的终态失败进度也先到 —— **不能**因为「有回执到过」就被丢掉
    handlers['task://progress']?.({
      job: 'generate_article',
      taskId: 43,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    resolvers[0](aTask(42))
    resolvers[1](aTask(43))
    await pa
    await pb

    expect(store.lastError, 'B 的失败必须被认领到').toContain('生成失败')
    expect(store.generating, 'B 失败了就不该还在转圈').toBe(false)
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
    handlers['task://ready']?.({ taskId: 42, article: anArticle(5), report: aReport() })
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
    handlers['task://progress']?.({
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
})
