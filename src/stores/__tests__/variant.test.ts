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
  hasChinese: (s: string) => /[一-龥]/.test(s),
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

  it('列表读失败时打开平台不调模型', async () => {
    // **不知道库里有没有缓存时，宁可不去调模型**：
    // 白烧一次模型请求就是白耗一次每日配额。
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockRejectedValue(new Error('读取平台版本失败: 记录不存在'))
    await store.loadVariants(7)

    await store.openPlatform(7, 'wechat')

    expect(api.rewriteArticle).not.toHaveBeenCalled()
  })

  it('列表回来时不会抹掉请求期间生成好的那一版', async () => {
    // **整列覆盖会把那一版抹掉**：它是从完成回执那条通道落进来的，
    // 不在这份列表里。
    const store = useVariantStore()
    let resolveList: (v: PlatformVariant[]) => void = () => {}
    vi.mocked(api.listVariants).mockReturnValue(
      new Promise((res) => {
        resolveList = res
      }) as never,
    )
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 31 } as never)
    // **列表请求在飞**
    const loading = store.loadVariants(7)
    // **另一条通道（完成回执）先落进列表**
    await store.regenerate(7, 'zhihu')
    emit('task://variant_ready', {
      taskId: 31,
      articleId: 7,
      platform: 'zhihu',
      variant: aVariant('zhihu'),
    })
    expect(store.variants).toHaveLength(1)
    // **列表这时才回来**
    resolveList([])
    await loading

    expect(store.variants).toHaveLength(1)
    expect(store.variantOf('zhihu')?.title).toBe('标题')
  })

  it('并发打开两个平台时只订阅一份，也不弹红色错误', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 41 } as never)
    await store.loadVariants(7)

    // **同一个 tick 里点两个平台**（用户连点两下 tab）。
    const p1 = store.openPlatform(7, 'wechat')
    const p2 = store.openPlatform(7, 'zhihu')
    await Promise.all([p1, p2])

    // **只订阅一份**：同一件事只能有一个处理器。
    expect(handlers['task://variant']).toHaveLength(1)
    expect(handlers['task://variant_ready']).toHaveLength(1)
    expect(handlers['task://progress']).toHaveLength(1)
    // **只调一次模型**：第二个平台是**浏览动作**，不该再烧一次配额。
    expect(api.rewriteArticle).toHaveBeenCalledTimes(1)
    // **不弹红色错误**：切 tab 不是「发起请求」，弹错会让人以为出错了。
    expect(toast).not.toHaveBeenCalled()
  })

  it('回执先于 invoke 返回时那一版仍落进列表', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    let resolveTask: (t: { id: number }) => void = () => {}
    vi.mocked(api.rewriteArticle).mockReturnValue(
      new Promise((res) => {
        resolveTask = res
      }) as never,
    )
    await store.loadVariants(7)
    const p = store.openPlatform(7, 'wechat')
    // **回执先到**：invoke 还没回来。
    emit('task://variant_ready', {
      taskId: 55,
      articleId: 7,
      platform: 'wechat',
      variant: aVariant(),
    })
    resolveTask({ id: 55 })
    await p

    expect(store.variants).toHaveLength(1)
    expect(store.variantOf('wechat')?.title).toBe('标题')
    expect(store.rewriting).toBe(false)
  })

  it('invoke 返回前到的流式分片不会丢', async () => {
    // **invoke 还没回来时，任务 id / 文章 id / 平台都还没设好**，
    // 那三个过滤条件一个都对不上——分片会被整段丢掉。
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    let resolveTask: (t: { id: number }) => void = () => {}
    vi.mocked(api.rewriteArticle).mockReturnValue(
      new Promise((res) => {
        resolveTask = res
      }) as never,
    )
    await store.loadVariants(7)
    const p = store.openPlatform(7, 'wechat')
    // **分片先到**
    emit('task://variant', {
      taskId: 66,
      articleId: 7,
      platform: 'wechat',
      delta: '开头',
      done: false,
    })
    resolveTask({ id: 66 })
    await p

    expect(store.streaming).toBe('开头')
  })

  it('迟到的、属于别的文章的回执给中性提示', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 77 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')

    emit('task://variant_ready', {
      taskId: 999,
      articleId: 99,
      platform: 'zhihu',
      variant: aVariant('zhihu'),
    })

    expect(info).toHaveBeenCalledWith('平台版本已在原文章下生成完成，切回原文章就能看到')
    // **不许并进当前列表**：那一版属于别的文章。
    expect(store.variants).toHaveLength(0)
  })

  it('保存正文后在途的那一版作废，不并进列表', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 88 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')

    store.invalidate()

    expect(info).toHaveBeenCalledWith('正文已保存，那一版已作废')
    emit('task://variant_ready', {
      taskId: 88,
      articleId: 7,
      platform: 'wechat',
      variant: aVariant(),
    })
    // **那一版按的是保存前的正文**：并进来就成了过期稿。
    expect(store.variants).toHaveLength(0)
  })

  it('列表读取失败的提示不重复前缀', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockRejectedValue(new Error('读取平台版本失败: 记录不存在'))

    await store.loadVariants(7)

    expect(toast).toHaveBeenCalledTimes(1)
    const msg = toast.mock.calls[0][0] as string
    // **同屏不得出现两段一模一样的前缀**。
    expect(msg).not.toContain('读取平台版本失败: 读取平台版本失败')
    expect(msg.startsWith('平台版本列表失败: ')).toBe(true)
  })

  it('文章被关掉后清空整张卡片', async () => {
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([aVariant()])
    await store.loadVariants(7)
    expect(store.variants).toHaveLength(1)

    store.reset()

    expect(store.variants).toHaveLength(0)
    expect(store.articleId).toBeNull()
  })

  it('文章被关掉后迟到的回执不并进列表', async () => {
    // **那一篇已经没了**：版本不许再摆回卡片上，
    // 否则用户点「复制」复制到的是**已经关掉那篇**的稿子。
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 99 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')

    store.reset()
    emit('task://variant_ready', {
      taskId: 99,
      articleId: 7,
      platform: 'wechat',
      variant: aVariant(),
    })

    expect(store.variants).toHaveLength(0)
  })

  it('关掉文章时在途的那一版作废，转圈停得下来', async () => {
    // **不作废的话 `rewriting` 恒为 true**：
    // 卡片上的按钮永远禁用、头部一直摆「正在生成…版」，
    // 直到那个任务自己跑完（可能几分钟）。
    const store = useVariantStore()
    vi.mocked(api.listVariants).mockResolvedValue([])
    vi.mocked(api.rewriteArticle).mockResolvedValue({ id: 123 } as never)
    await store.loadVariants(7)
    await store.openPlatform(7, 'wechat')
    expect(store.rewriting).toBe(true)

    store.reset()

    expect(store.rewriting).toBe(false)
    // **不弹提示**：正文没保存，只是文章被关掉了——提「那一版作废」是噪音。
    expect(info).not.toHaveBeenCalled()
    emit('task://variant_ready', {
      taskId: 123,
      articleId: 7,
      platform: 'wechat',
      variant: aVariant(),
    })
    // **那一版不并进列表**：它属于一篇用户已经不看的东西。
    expect(store.variants).toHaveLength(0)
  })

  it('用户取消保存对话框时用中性提示收场，不弹红色', async () => {
    const store = useVariantStore()
    vi.mocked(api.exportArticle).mockResolvedValue({ kind: 'cancelled' })
    const done = await store.exportVariant(7, 'wechat')
    expect(done).toBe(false)
    expect(info).toHaveBeenCalledWith('已取消导出')
    expect(toast).not.toHaveBeenCalled()
    expect(ok).not.toHaveBeenCalled()
  })

  it('导出成功时弹成功提示', async () => {
    const store = useVariantStore()
    vi.mocked(api.exportArticle).mockResolvedValue({ kind: 'saved', path: 'D:/导出/公众号版.md' })
    const done = await store.exportVariant(7, 'wechat')
    expect(done).toBe(true)
    expect(ok).toHaveBeenCalledWith('已导出 Markdown 文件')
    // **反向断言**：成功路径上**只**该有那一句成功提示。
    // 多弹一句中性或红色提示，界面就会同时说「好了」和「出问题了」。
    expect(info).not.toHaveBeenCalled()
    expect(toast).not.toHaveBeenCalled()
  })

  it('导出真的失败时弹红色提示', async () => {
    const store = useVariantStore()
    vi.mocked(api.exportArticle).mockRejectedValue(new Error('写入文件失败'))
    const done = await store.exportVariant(7, 'wechat')
    expect(done).toBe(false)
    // **带文案**：光断言「弹了」分不清是**经 `withToast`** 弹的
    // （带 label 前缀）还是代码绕开 `withToast` 直接调了 `toastError`。
    // （文案是 `${label}失败: ${原因}`——label 是「导出 Markdown」，
    // **中间没有空格**。）
    expect(toast).toHaveBeenCalledWith('导出 Markdown失败: 写入文件失败')
  })
})
