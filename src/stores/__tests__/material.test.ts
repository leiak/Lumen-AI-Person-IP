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
   *
   * **两次采集必须是两个人设**：后端按 ipId 加锁
   * （`acquire_collect_slot`），同一个人设的第二次采集会被直接拒绝。
   * 所以「并发」在生产上必然是**跨人设**的——这条用例按真实场景写。
   */
  it('并发采集时按 taskId 分流，两条流互不干扰', async () => {
    const store = useMaterialStore()
    // `mockReset` 把之前用例排队的 `once` 值一并清掉，别串味。
    api.collectMaterials.mockReset()
    api.collectMaterials
      .mockResolvedValueOnce({ id: 9, job: 'collect_materials', status: 'queued', message: null, attempt: 0, startedAt: null, endedAt: null })
      .mockResolvedValueOnce({ id: 10, job: 'collect_materials', status: 'queued', message: null, attempt: 0, startedAt: null, endedAt: null })

    await store.collect(1)
    await store.collect(2)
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

  /**
   * **退订必须复位状态**：退订之后这些任务的终态永远收不到，
   * 不清 `runningTaskIds` 的话 `collecting` 永久为 true——
   * 转圈永远不消失，而且没有任何报错。
   */
  it('退订后状态要复位，否则转圈永远不消失', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    expect(store.collecting).toBe(true)
    store.stopListening()
    expect(unlisten).toHaveBeenCalled()
    expect(store.runningTaskIds).toEqual([])
    expect(store.collecting).toBe(false)
  })

  /**
   * `onScopeDispose(stopListening)` 那一行必须有人守着。
   *
   * Pinia 的 `$dispose()` 会 `scope.stop()`，从而触发 `onScopeDispose`
   * 里的回调——这是这条注册**唯一**会真正执行的路径
   * （本应用的 pinia 从不被 dispose，组件卸载走不到这里，见 S-3）。
   * 把那行 `onScopeDispose` 删掉，本用例立刻变红。
   */
  it('store 被 dispose 时会退订进度监听', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    store.$dispose()
    expect(unlisten).toHaveBeenCalled()
  })

  /**
   * **订阅在途时退订**：退订发生在 `listen()` resolve 之前时，
   * 那一刻 `unlisten` 还是 null，退订会被**静默丢弃**，
   * 随后订阅照样装上——事件继续往一个没人看的 ref 里写。
   * 用「代」计数器把这次订阅作废。
   */
  it('订阅在途时退订，不会留下监听', async () => {
    let resolveListen: (u: () => void) => void = () => {}
    vi.mocked(onEvent).mockImplementationOnce(
      () => new Promise((r) => { resolveListen = r }),
    )
    const store = useMaterialStore()
    const p = store.collect(1)
    // 订阅还没 resolve 就退订
    store.stopListening()
    resolveListen(unlisten)
    await p
    // 这次订阅已经作废，必须被立刻退掉
    expect(unlisten).toHaveBeenCalled()
    // 收不到终态 → 不能把任务算成「正在采集」，否则转圈永远不消失
    expect(store.collecting).toBe(false)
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

  /**
   * **分类快速切换**：两个请求都在飞，先发的可能后到。
   * 旧筛选条件的响应后到时会把列表覆盖掉——界面上
   * 筛选条件与列表内容对不上，而且没有任何报错。
   */
  it('分类快速切换时只认最后一次响应', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    const first = new Promise((r) => { resolveFirst = r })
    api.listMaterials.mockReset()
    api.listMaterials
      .mockImplementationOnce(() => first)
      .mockResolvedValueOnce([
        { id: 2, ipId: 1, source: 'rss', sourceId: 1, url: null, title: '乙', summary: null, content: null, category: '避雷内容', hotScore: 1, usedCount: 0, fingerprint: 'fp2', publishedAt: null, createdAt: null },
      ])
    const store = useMaterialStore()
    const p1 = store.setCategory(1, '干货素材')
    const p2 = store.setCategory(1, '避雷内容')
    // 第二次先返回
    await p2
    expect(store.materials[0].title).toBe('乙')
    // 第一次这时才返回（过期）
    resolveFirst([
      { id: 1, ipId: 1, source: 'rss', sourceId: 1, url: null, title: '甲', summary: null, content: null, category: '干货素材', hotScore: 1, usedCount: 0, fingerprint: 'fp1', publishedAt: null, createdAt: null },
    ])
    await p1
    expect(store.materials[0].title).toBe('乙')
    expect(store.category).toBe('避雷内容')
  })

  /**
   * **结束的任务不属于当前人设时不刷新列表**：
   * 后端按 ipId 加锁，「并发两条流」必然是两个人设。
   * 人设甲的任务结束时用户可能正在看人设乙——这时把甲的素材
   * 写进列表，界面上就是「筛选条件是乙、内容是甲」。
   */
  it('结束的任务不属于当前人设时，不刷新列表', async () => {
    const store = useMaterialStore()
    api.collectMaterials.mockReset()
    api.collectMaterials
      .mockResolvedValueOnce({ id: 9, job: 'collect_materials', status: 'queued', message: null, attempt: 0, startedAt: null, endedAt: null })
      .mockResolvedValueOnce({ id: 10, job: 'collect_materials', status: 'queued', message: null, attempt: 0, startedAt: null, endedAt: null })

    await store.collect(1)
    await store.collect(2)
    api.listMaterials.mockClear()
    // 甲的任务结束，但当前看的是乙
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    expect(api.listMaterials).not.toHaveBeenCalled()
    // 乙的任务结束 → 刷新
    handler?.({ job: 'collect_materials', taskId: 10, pct: 100, msg: '乙完成', done: true })
    expect(api.listMaterials).toHaveBeenCalled()
  })
})
