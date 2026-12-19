import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

/**
 * **必须用 `vi.hoisted`**：`vi.mock` 的工厂函数会被 vitest 提升到文件顶部，
 * 而 `import` 语句又比模块体先执行。若把 `vi.fn()` 写在普通 `const` 里，
 * 工厂在模块体执行**之前**就跑到了 → 变量还在 TDZ。
 */
const { api, toast, info, ok } = vi.hoisted(() => ({
  api: {
    listVariants: vi.fn(),
    rewriteArticle: vi.fn(),
    exportArticle: vi.fn(),
    copyToClipboard: vi.fn(),
  },
  toast: vi.fn(),
  /**
   * **中性提示的出口，要与 `toastError` 分开**：
   * 复用同一个 mock 就分不清「弹的是哪种提示」。
   */
  info: vi.fn(),
  /** 成功提示的出口。 */
  ok: vi.fn(),
}))

vi.mock('../../api/article', () => ({
  VARIANT_EVENT: 'task://variant',
  VARIANT_READY_EVENT: 'task://variant_ready',
  REWRITE_JOB: 'rewrite_article',
  listVariants: api.listVariants,
  rewriteArticle: api.rewriteArticle,
  exportArticle: api.exportArticle,
  copyToClipboard: api.copyToClipboard,
}))

/**
 * 必须 mock 掉 `../../api/material`。
 *
 * store 从 `../api/material` import `PROGRESS_EVENT`（**不在本地重抄一份**：
 * 抄的那份会漂移，而漂移的后果是「前端去订阅后端永远不发的事件」）。
 */
vi.mock('../../api/material', () => ({
  PROGRESS_EVENT: 'task://progress',
}))

/**
 * 捕获事件订阅的处理器，测试里手动触发。
 *
 * **累积式**（同一个事件被订阅几次就有几个处理器）：
 * 覆盖式会**天然看不见重复订阅**。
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
 * 而且**弹一句中文**。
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
  toastSuccess: ok,
}))

import { useVariantStore } from '../variant'
import type { PlatformVariant } from '../../types/models'

/** 一个够用的版本。 */
function aVariant(platform: PlatformVariant['platform'] = 'wechat'): PlatformVariant {
  return {
    platform,
    title: '标题',
    contentMd: '正文',
    wordCount: 2,
    createdAt: '2026-12-14 10:00:00',
  }
}

describe('平台版本 store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    for (const k of Object.keys(handlers)) delete handlers[k]
    vi.mocked(api.listVariants).mockReset()
    vi.mocked(api.rewriteArticle).mockReset()
    vi.mocked(api.exportArticle).mockReset()
    vi.mocked(api.copyToClipboard).mockReset()
    toast.mockReset()
    info.mockReset()
    ok.mockReset()
  })

  it('有缓存时打开平台不调模型', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([aVariant()])
    await store.loadVariants(7)
    vi.mocked(api.rewriteArticle).mockClear()

    await store.openPlatform(7, 'wechat')

    expect(api.rewriteArticle).not.toHaveBeenCalled()
  })

  it('没有缓存时打开平台会调模型', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 12 } as never)
    await store.loadVariants(7)

    await store.openPlatform(7, 'wechat')

    expect(api.rewriteArticle).toHaveBeenCalledTimes(1)
    expect(api.rewriteArticle).toHaveBeenCalledWith(7, 'wechat')
  })

  it('重新生成总是调模型，即使已经有那一版', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([aVariant()])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 13 } as never)
    await store.loadVariants(7)

    await store.regenerate(7, 'wechat')

    expect(api.rewriteArticle).toHaveBeenCalledTimes(1)
  })

  it('流式分片追加到 streaming', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 12 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')

    emit('task://variant', {
      taskId: 12,
      articleId: 7,
      platform: 'wechat',
      delta: '第一段',
      done: false,
    })
    emit('task://variant', {
      taskId: 12,
      articleId: 7,
      platform: 'wechat',
      delta: '第二段',
      done: false,
    })

    expect(store.streaming).toBe('第一段第二段')
  })

  it('完成回执把版本并进列表并清掉 streaming', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 12 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')
    emit('task://variant', {
      taskId: 12,
      articleId: 7,
      platform: 'wechat',
      delta: '半截',
      done: false,
    })

    emit('task://variant_ready', {
      taskId: 12,
      articleId: 7,
      platform: 'wechat',
      variant: aVariant(),
    })

    expect(store.variants).toHaveLength(1)
    expect(store.variantOf('wechat')?.title).toBe('标题')
    expect(store.streaming).toBe('')
    expect(store.rewriting).toBe(false)
  })

  it('平台改写的终态进度记成失败', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 12 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')

    emit('task://progress', {
      job: 'rewrite_article',
      taskId: 12,
      pct: 100,
      msg: '平台改写失败',
      done: true,
    })

    expect(store.lastError).toBe('平台改写失败，详情见任务中心')
    expect(store.rewriting).toBe(false)
  })

  it('别的 job 的进度一律忽略', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 12 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')

    emit('task://progress', {
      job: 'generate_article',
      taskId: 12,
      pct: 100,
      msg: '生成失败',
      done: true,
    })

    expect(store.lastError).toBeNull()
    expect(store.rewriting).toBe(true)
  })

  it('保存正文后旧版本要作废', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([aVariant()])
    await store.loadVariants(7)
    expect(store.variants).toHaveLength(1)

    store.invalidate()

    expect(store.variants).toHaveLength(0)
  })
})
