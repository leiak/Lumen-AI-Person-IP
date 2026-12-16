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
