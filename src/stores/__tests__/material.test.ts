import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

/**
 * **必须用 `vi.hoisted`**：`vi.mock` 的工厂函数会被 vitest 提升到文件顶部，
 * 而 `import` 语句又比模块体先执行。若把 `vi.fn()` 写在普通 `const` 里，
 * 工厂在模块体执行**之前**就跑到了 → 变量还在 TDZ →
 * `ReferenceError: Cannot access 'api' before initialization`，
 * 整个测试文件直接崩。
 *
 * 参考 `src/stores/__tests__/ip.test.ts` 的写法。
 */
const { api, unlisten } = vi.hoisted(() => ({
  api: {
    listMaterials: vi.fn(),
    addMaterial: vi.fn(),
    collectMaterials: vi.fn(),
    listSources: vi.fn(),
    saveSource: vi.fn(),
    deleteSource: vi.fn(),
    listTaskRuns: vi.fn(),
  },
  unlisten: vi.fn(),
}))

vi.mock('../../api/material', () => ({
  PROGRESS_EVENT: 'task://progress',
  listMaterials: api.listMaterials,
  addMaterial: api.addMaterial,
  collectMaterials: api.collectMaterials,
  listSources: api.listSources,
  saveSource: api.saveSource,
  deleteSource: api.deleteSource,
  listTaskRuns: api.listTaskRuns,
}))

/** 捕获事件订阅的处理器，测试里手动触发。 */
let handler: ((p: { job: string; taskId: number; pct: number; msg: string; done: boolean }) => void) | null = null

vi.mock('../../api/events', () => ({
  onEvent: vi.fn(async (_name: string, h: typeof handler) => {
    handler = h
    return unlisten
  }),
}))

/**
 * 必须 mock 掉 `api/client`：`client.ts` 在模块顶层 import 了 naive-ui 的
 * `createDiscreteApi`，而本机 vitest 是 `environment: 'node'`（没有 DOM），
 * 不 mock 的话整个 naive-ui 会被拖进来。
 *
 * **语义要跟真的 `withToast` 一致**：失败时返回 `null`（不是把异常抛出去）。
 * 真的那个会把英文的原始异常换成一句中文提示再返回 `null`。
 * mock 只写 `async (p) => p` 的话，失败路径会**把异常抛出去**——
 * 与生产行为对不上（生产是「返回 null，由调用方自己判」）。
 *
 * 参考 `src/stores/__tests__/ip.test.ts` 的写法。
 */
vi.mock('../../api/client', () => ({
  withToast: async (p: Promise<unknown>) => {
    try {
      return await p
    } catch {
      return null
    }
  },
}))

import { useMaterialStore } from '../material'
import { onEvent } from '../../api/events'

describe('素材 store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.clearAllMocks()
    handler = null
    api.listMaterials.mockResolvedValue([
      { id: 1, ipId: 1, source: 'rss', sourceId: 1, url: null, title: '甲', summary: null, content: null, category: '干货素材', hotScore: 1.5, usedCount: 0, fingerprint: 'fp', publishedAt: null, createdAt: null },
    ])
    api.listSources.mockResolvedValue([])
    api.listTaskRuns.mockResolvedValue([])
    api.collectMaterials.mockResolvedValue({ id: 9, job: 'collect_materials', status: 'queued', message: null, attempt: 0, startedAt: null, endedAt: null })
    api.saveSource.mockResolvedValue({ id: 3, kind: 'rss', name: '本地源', url: 'https://example.com/feed.xml', category: null, weight: 1, enabled: true, createdAt: null })
    api.deleteSource.mockResolvedValue(true)
  })

  it('加载素材后列表有数据', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    expect(api.listMaterials).toHaveBeenCalledWith(1, null)
    expect(store.materials).toHaveLength(1)
  })

  it('切换分类会把分类传给后端', async () => {
    const store = useMaterialStore()
    await store.setCategory(1, '避雷内容')
    expect(api.listMaterials).toHaveBeenCalledWith(1, '避雷内容')
    expect(store.category).toBe('避雷内容')
  })

  it('触发采集会进入 collecting 状态', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    expect(api.collectMaterials).toHaveBeenCalledWith(1)
    expect(store.collecting).toBe(true)
  })

  it('收到 done 事件后退出 collecting 并刷新列表', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(store.collecting).toBe(false)
    expect(store.progress?.done).toBe(true)
    expect(api.listMaterials).toHaveBeenCalled()
  })

  /**
   * **并发采集要按 `taskId` 分流**：用户连点两次「采集」，
   * 两条进度流的 `job` 一样，只能靠 `taskId` 区分。
   * 第一条流结束**不能**把第二条流也判成结束。
   */
  it('并发采集时按 taskId 分流，两条流互不干扰', async () => {
    const store = useMaterialStore()
    // `mockReset` 把之前用例排队的 `once` 值一并清掉，别串味。
    api.collectMaterials.mockReset()
    api.collectMaterials
      .mockResolvedValueOnce({ id: 9, job: 'collect_materials', status: 'queued', message: null, attempt: 0, startedAt: null, endedAt: null })
      .mockResolvedValueOnce({ id: 10, job: 'collect_materials', status: 'queued', message: null, attempt: 0, startedAt: null, endedAt: null })

    await store.collect(1)
    await store.collect(1)
    expect(store.runningTaskIds).toEqual([9, 10])

    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    // 说明文字挂在 `expect()` 上：`toBe(expected)` 不收第二个参数。
    expect(store.collecting, '第二条流还在跑，不该退出 collecting').toBe(true)
    expect(store.progressByTask[9].msg).toBe('甲完成')

    handler?.({ job: 'collect_materials', taskId: 10, pct: 100, msg: '乙完成', done: true })
    expect(store.collecting, '两条流都结束了才退出 collecting').toBe(false)
  })

  /**
   * 进度监听**只订阅一次**，所有任务共用。
   *
   * 早先的写法是每次 collect 都退订重订——第二次采集会把第一次的监听退掉，
   * 第一条流的 `done` 永远收不到，转圈永远不消失。
   */
  it('多次采集只订阅一次进度事件', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    await store.collect(1)
    expect(onEvent).toHaveBeenCalledTimes(1)
  })

  it('组件卸载后不再监听进度', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    store.stopListening()
    expect(unlisten).toHaveBeenCalled()
  })

  /**
   * 保存采集源必须真的调到底层 API。
   *
   * 这条守的是一个**静默**的坑：store 里的函数名 `saveSource` 与 import
   * 的 `saveSource` 同名时，函数声明提升会遮蔽 import，
   * `saveSource(source)` 调的是自己 → 无限递归 → 栈溢出。
   * 而栈溢出被 `withToast` 的 catch 吞掉，界面上只显示「保存失败」，
   * **一个请求都没发出去**。
   */
  it('保存采集源会调到底层 API 并刷新列表', async () => {
    const store = useMaterialStore()
    // **输入形状**（`SourceConfigInput`）：没有 `createdAt`——
    // 那是服务端自己填的，不该由前端发过去。
    const src = { id: 0, kind: 'rss', name: '本地源', url: 'https://example.com/feed.xml', category: null, weight: 1, enabled: true }
    const ok = await store.saveSource(src)
    expect(api.saveSource).toHaveBeenCalledWith(src)
    expect(ok).toBe(true)
  })

  /**
   * 删除采集源：Rust 侧返回 `()`（JSON `null`），若 API 层不包一层，
   * `withToast` 返回的就是 `null`，`if (!ok)` 会把**成功**判成失败。
   * 这条钉住「删除成功后 store 必须返回 true」。
   */
  it('删除采集源成功时返回 true 并刷新列表', async () => {
    const store = useMaterialStore()
    const ok = await store.removeSource(3)
    expect(api.deleteSource).toHaveBeenCalledWith(3)
    expect(ok).toBe(true)
    expect(api.listSources).toHaveBeenCalled()
  })

  /**
   * **订阅进度失败不许静默**：点「采集」而进度订阅不上，
   * 用户既看不到提示、也看不到转圈停止——按钮像坏了。
   *
   * 订阅失败时**不发起采集**：没有进度事件就不知道任务何时结束，
   * 转圈会永远转下去——比「这次没采成」更糟。
   */
  it('订阅进度失败时不发起采集，也不进 collecting', async () => {
    vi.mocked(onEvent).mockRejectedValueOnce(new Error('无法订阅事件'))
    const store = useMaterialStore()
    await store.collect(1)
    expect(api.collectMaterials).not.toHaveBeenCalled()
    expect(store.collecting).toBe(false)
  })
})
