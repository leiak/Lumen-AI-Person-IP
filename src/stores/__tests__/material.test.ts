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
const { api, unlisten, toast, info } = vi.hoisted(() => ({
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
  toast: vi.fn(),
  /**
   * **中性提示的出口，要与 `toastError` 分开**：
   * 复用同一个 mock 就分不清「弹的是哪种提示」，
   * 「已取消」这类**不是错误**的提示会被红色错误条吞掉。
   */
  info: vi.fn(),
}))

vi.mock('../../api/material', () => ({
  PROGRESS_EVENT: 'task://progress',
  /**
   * **必须补上 `COLLECT_JOB`**：store 用它做 job 过滤。
   * 不 mock 它的话，store import 到的是 `undefined` →
   * 过滤条件恒为真 → 正常的采集进度也被挡掉（正例会红）。
   */
  COLLECT_JOB: 'collect_materials',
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
 * `toastError` 是 store 直接弹提示的出口，也得 mock 掉，
 * 否则测试环境里会真的去碰 naive-ui。
 *
 * **`toastInfo` 也要 mock，而且要与 `toastError` 分开**：
 * 「本次采集已取消」是**中性提示**，不是错误——
 * 复用同一个 mock 就分不清「弹的是哪种提示」。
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
  toastError: toast,
  toastInfo: info,
}))

import { useMaterialStore } from '../material'
import { onEvent } from '../../api/events'

/**
 * 让挂起的 promise 有机会推进。
 *
 * 用 `await Promise.resolve()` 只能推进微任务；`collect()` 里
 * 「订阅 → 发请求」隔着两层 await，**必须**给一个宏任务。
 */
function tick(): Promise<void> {
  return new Promise((r) => setTimeout(r, 0))
}

/** 一条最小可用的素材。 */
function row(id: number, ipId: number, title: string, category: string | null = null) {
  return {
    id, ipId, source: 'rss', sourceId: 1, url: null, title, summary: null,
    content: null, category, hotScore: 1, usedCount: 0,
    fingerprint: `fp${id}`, publishedAt: null, createdAt: null,
  }
}

/** 一条最小可用的任务记录。 */
function taskRow(id: number) {
  return {
    id, job: 'collect_materials', status: 'queued', message: null,
    attempt: 0, startedAt: null, endedAt: null,
  }
}

describe('素材 store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.clearAllMocks()
    handler = null
    api.listMaterials.mockResolvedValue([row(1, 1, '甲')])
    api.listSources.mockResolvedValue([])
    api.listTaskRuns.mockResolvedValue([])
    api.collectMaterials.mockResolvedValue(taskRow(9))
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

  /**
   * **「已发起但还没拿到任务记录」这段窗口也要有转圈**。
   *
   * `pendingCollects` 负责这段：用户点了采集、任务记录还没回来时，
   * `runningTaskIds` 还是空的——没有它，转圈要等任务记录回来才出现。
   */
  it('任务记录还没回来时就已经在转圈', async () => {
    const store = useMaterialStore()
    let resolveCollect: (t: unknown) => void = () => {}
    api.collectMaterials.mockReset()
    api.collectMaterials.mockImplementationOnce(
      () => new Promise((r) => { resolveCollect = r }),
    )
    const p = store.collect(1)
    await tick()
    // 任务记录还没回来，但用户已经点了采集 → 该在转圈
    expect(store.collecting, '请求在途期间就该在转圈').toBe(true)
    resolveCollect(taskRow(9))
    await p
    expect(store.runningTaskIds).toEqual([9])
    expect(store.collecting).toBe(true)
  })

  it('收到 done 事件后退出 collecting 并刷新列表', async () => {
    const store = useMaterialStore()
    // 真实流程：页面先加载列表，用户才可能点采集。
    // 没有这一步，`viewedIpId` 还是 null，终态到达时守卫不成立、
    // 列表不会刷新——而生产里根本走不到「没加载过列表就点采集」。
    await store.loadMaterials(1)
    // **必须 clear**：不清的话下面那句 `toHaveBeenCalled()` 会因为
    // 前面那次 `loadMaterials(1)` 而**空过**，这条用例等于没守任何东西。
    api.listMaterials.mockClear()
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
    api.collectMaterials.mockReset()
    api.collectMaterials.mockResolvedValueOnce(taskRow(9)).mockResolvedValueOnce(taskRow(10))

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
   *
   * **作废不能是静默的**（F5）：用户点了「采集」却什么都没发生，
   * 按钮像坏了。要给一句中文。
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
    // 作废不是静默的：要给用户一句中文
    // **这是中性提示，不是错误**：用 `toastInfo`，也不用半角冒号。
    expect(info).toHaveBeenCalledWith('本次采集已取消，页面已离开')
    expect(toast, '取消不是错误，不该用错误提示').not.toHaveBeenCalled()
    // 订阅没装上 → 不该发起采集
    expect(api.collectMaterials).not.toHaveBeenCalled()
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
      .mockResolvedValueOnce([row(2, 1, '乙', '避雷内容')])
    const store = useMaterialStore()
    const p1 = store.setCategory(1, '干货素材')
    const p2 = store.setCategory(1, '避雷内容')
    // 第二次先返回
    await p2
    expect(store.materials[0].title).toBe('乙')
    // 第一次这时才返回（过期）
    resolveFirst([row(1, 1, '甲', '干货素材')])
    await p1
    expect(store.materials[0].title).toBe('乙')
    expect(store.category).toBe('避雷内容')
  })

  /**
   * **结束的任务不属于当前人设时不刷新列表**：
   * 后端按 ipId 加锁，「并发两条流」必然是两个人设。
   * 人设甲的任务结束时用户可能正在看人设乙——这时把甲的素材
   * 写进列表，界面上就是「筛选条件是乙、内容是甲」。
   *
   * **前提是「界面正在看谁」**：所以先 `loadMaterials(2)`，
   * 再说「甲的任务结束了」。
   */
  it('结束的任务不属于当前人设时，不刷新列表', async () => {
    const store = useMaterialStore()
    api.collectMaterials.mockReset()
    api.collectMaterials.mockResolvedValueOnce(taskRow(9)).mockResolvedValueOnce(taskRow(10))

    // 界面正在看的是乙
    await store.loadMaterials(2)
    api.listMaterials.mockClear()
    await store.collect(1)
    await store.collect(2)
    // 甲的任务结束，但当前看的是乙
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    expect(api.listMaterials).not.toHaveBeenCalled()
    // 乙的任务结束 → 刷新
    handler?.({ job: 'collect_materials', taskId: 10, pct: 100, msg: '乙完成', done: true })
    expect(api.listMaterials).toHaveBeenCalled()
  })

  /**
   * **F1：采集不能改变「界面上在看谁」。**
   *
   * 早先 `collect()` 会把 `currentIpId` 改成采集目标，于是
   * 「在乙的页面上对甲发起采集」→ 甲的任务结束时守卫 `ip === currentIpId`
   * 成立 → **把甲的素材写进乙的视图**。
   *
   * 「这次采集属于谁」与「界面在看谁」必须是两个量。
   */
  it('在乙的页面上采集甲，结束时不会把甲的素材写进乙的视图', async () => {
    const store = useMaterialStore()
    // 界面正在看的是乙
    await store.loadMaterials(2)
    api.listMaterials.mockClear()
    // 但发起的是甲的采集
    await store.collect(1)
    // 甲的任务结束
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    expect(api.listMaterials, '不能按甲去刷列表').not.toHaveBeenCalled()
  })

  /**
   * **严格守卫必须有人钉住**。
   *
   * 「界面还没加载过任何列表」时，终态到达**不**该刷新列表。
   * 守卫一旦被放宽成 `ip === viewedIpId.value || viewedIpId.value === null`，
   * 「界面在看谁」就变成由**先结束的那个采集任务**决定——
   * 正是 F1 的病根换方向再犯一次。
   *
   * 这条用例验的是**守卫的形状**，不是用户流程
   * （生产里页面一定先 `loadMaterials`，走不到这个状态）。
   */
  it('从未加载过列表时，终态到达不会触发列表加载', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    api.listMaterials.mockClear()
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(api.listMaterials).not.toHaveBeenCalled()
  })

  /**
   * **F2：`loading` 的复位守卫必须有人守着。**
   *
   * 两个请求都在飞时，旧的那个先返回——转圈**不能**提前消失，
   * 否则界面上「没有列表在加载了」而实际还有一个请求在飞。
   */
  it('旧列表请求先返回时，转圈不会提前消失', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    let resolveSecond: (v: unknown) => void = () => {}
    // **两个请求都得是挂起的**：只有这样「旧请求先返回」才成立。
    // 第二个若直接 `mockResolvedValueOnce`（已 resolve），它会**先**完成——
    // 于是「转圈还在」这个断言验的就不是「旧请求先返回」了。
    const first = new Promise((r) => { resolveFirst = r })
    const second = new Promise((r) => { resolveSecond = r })
    api.listMaterials.mockReset()
    api.listMaterials
      .mockImplementationOnce(() => first)
      .mockImplementationOnce(() => second)
    const store = useMaterialStore()
    const p1 = store.loadMaterials(1)
    const p2 = store.loadMaterials(2)
    expect(store.loading).toBe(true)
    // 旧请求先返回
    resolveFirst([row(1, 1, '甲')])
    await p1
    expect(store.loading, '还有一个请求在飞，转圈不该提前消失').toBe(true)
    // 最新的请求也返回了
    resolveSecond([row(2, 2, '乙')])
    await p2
    expect(store.loading).toBe(false)
  })

  /**
   * **F3-a：终态可能比 invoke 的返回还早。**
   *
   * 后端先起后台任务、再返回任务记录；一个源都没有时任务瞬间就完成，
   * 于是 `done` 事件比 `collect_materials` 的 resolve 更早到。
   * 这时若还把它算成「正在采集」，转圈就永远不消失。
   */
  it('终态先于任务记录返回时，不卡在正在采集', async () => {
    let resolveCollect: (t: unknown) => void = () => {}
    api.collectMaterials.mockReset()
    api.collectMaterials.mockImplementationOnce(
      () => new Promise((r) => { resolveCollect = r }),
    )
    const store = useMaterialStore()
    // 界面正在看的就是甲
    await store.loadMaterials(1)
    api.listMaterials.mockClear()

    const p = store.collect(1)
    // 等订阅装上、请求发出
    await tick()
    // 终态先到
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    resolveCollect(taskRow(9))
    await p

    expect(store.runningTaskIds, '终态已经来过，不能再算成正在采集').toEqual([])
    expect(store.collecting).toBe(false)
    // 任务可能已经把素材收进来了，列表要刷一次
    expect(api.listMaterials).toHaveBeenCalled()
  })

  /**
   * **F3-b：退订发生在采集请求还在飞的时候。**
   *
   * 收不到终态 → 不能算成「正在采集」；
   * 同时那条「任务→人设」的映射也成了**孤儿**，永远删不掉。
   */
  it('退订发生在采集请求期间时，不把任务算成正在采集', async () => {
    let resolveCollect: (t: unknown) => void = () => {}
    api.collectMaterials.mockReset()
    api.collectMaterials.mockImplementationOnce(
      () => new Promise((r) => { resolveCollect = r }),
    )
    const store = useMaterialStore()
    await store.loadMaterials(1)
    api.listMaterials.mockClear()

    const p = store.collect(1)
    await tick()
    // 退订发生在请求还在飞的时候 → 终态永远收不到
    store.stopListening()
    resolveCollect(taskRow(9))
    await p

    expect(store.runningTaskIds, '收不到终态就不能算成正在采集').toEqual([])
    expect(store.collecting).toBe(false)
    // 孤儿映射不该留着：即便后来收到一条滞留的终态，也不该刷列表
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(api.listMaterials, '孤儿映射不该再刷列表').not.toHaveBeenCalled()
  })

  /**
   * **F4：退订之后，任务→人设的映射要一起清掉。**
   *
   * 退订 = 终态永远收不到 → 那些映射全是孤儿。
   * 不清的话，退订一次就多一批永远删不掉的条目。
   */
  it('退订后不会再因为旧任务刷新列表', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    await store.collect(1)
    api.listMaterials.mockClear()
    store.stopListening()
    // 退订之后不该再收到事件；即便收到（后端重复发终态），
    // 也不该因为那条孤儿映射去刷列表。
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(api.listMaterials).not.toHaveBeenCalled()
  })

  /**
   * **F6：换人设就换分类空间。**
   *
   * 每个人设的分类是各自定义的。把甲的分类带到乙上，
   * 乙的列表会带着一个自己那边不存在的筛选条件去过滤
   * （后端按 category 过滤 → 列表空掉，界面还显示着甲的分类）。
   */
  it('换人设时清掉上一个的分类筛选', async () => {
    const store = useMaterialStore()
    await store.setCategory(1, '干货素材')
    expect(store.category).toBe('干货素材')
    // 切到另一个人设
    await store.loadMaterials(2)
    expect(store.category, '换人设不该带着上一个的分类').toBe(null)
    expect(api.listMaterials).toHaveBeenLastCalledWith(2, null)
  })

  /**
   * **F2：换人设时旧素材立刻清空。**
   *
   * 请求还没回来的时候，列表里若还留着上一个人设的素材，
   * 而下拉已经切到新人设——界面上就是「筛选条件是乙、内容是甲」。
   * 清空必须**趁在请求之前**：请求失败时列表不会更新，
   * 旧行会一直赖着。
   */
  it('换人设时旧素材立刻清空', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    expect(store.materials).toHaveLength(1)
    let resolveSecond: (v: unknown) => void = () => {}
    const second = new Promise((r) => { resolveSecond = r })
    api.listMaterials.mockReset()
    api.listMaterials.mockImplementationOnce(() => second)
    const p = store.loadMaterials(2)
    // 响应还没回来，列表里已经没有甲的行了
    expect(store.materials, '换人设后旧素材必须立刻清掉').toHaveLength(0)
    resolveSecond([row(2, 2, '乙')])
    await p
    expect(store.materials[0].title).toBe('乙')
  })

  /**
   * **F2：换人设且加载失败时，旧素材不能残留。**
   *
   * 采集正写库时 `SQLITE_BUSY` 是常态，请求失败很平常。
   * 失败时列表不会被新数据覆盖——若不清空，界面上就一直是
   * 上一个人设的素材，而下拉已经切到新人设。
   */
  it('换人设且加载失败时，列表里不残留上一个人设的素材', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    expect(store.materials).toHaveLength(1)
    api.listMaterials.mockReset()
    api.listMaterials.mockRejectedValue(new Error('database is locked'))
    await store.loadMaterials(2)
    expect(store.materials, '切人设失败时不能留着上一个人设的素材').toHaveLength(0)
  })

  /**
   * **F2：同一个人设加载失败时，旧列表保留；换了分类则立刻清空。**
   *
   * 没换人设就没换筛选条件，列表里的内容**仍然对得上**当前的筛选条件，
   * 这时把它清掉只会让用户「明明有素材却看到空列表」。
   *
   * 反过来，**分类真的变了**就必须清空：筛选条件已经变了，
   * 列表里留着上一个筛选条件的行，界面上就是「筛选条件与内容对不上」。
   * 两条合在一起，钉住 `setCategory` 里「只有筛选条件真的变了才清空」
   * 那条守卫的两个方向。
   */
  it('同一个人设加载失败时保留旧列表；换了分类则立刻清空', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    expect(store.materials).toHaveLength(1)

    // （1）同一个人设加载失败 → 旧列表保留
    api.listMaterials.mockReset()
    api.listMaterials.mockRejectedValue(new Error('database is locked'))
    await store.loadMaterials(1)
    expect(store.materials, '同一个人设加载失败不该清空列表').toHaveLength(1)
    expect(store.materials[0].title).toBe('甲')
    // 分类没变（仍是 null）也算「没换筛选条件」→ 仍保留
    await store.setCategory(1, null)
    expect(store.materials, '筛选条件没变时不该清空列表').toHaveLength(1)
    expect(store.materials[0].title).toBe('甲')

    // （2）换了分类 → 旧行必须**趁在请求之前**清掉
    let resolveCat: (v: unknown) => void = () => {}
    const pending = new Promise((r) => { resolveCat = r })
    api.listMaterials.mockReset()
    api.listMaterials.mockImplementationOnce(() => pending)
    const p = store.setCategory(1, '干货素材')
    expect(store.materials, '换分类必须立刻清空旧行').toHaveLength(0)
    resolveCat([row(2, 1, '乙')])
    await p
    expect(store.materials[0].title).toBe('乙')
  })

  /**
   * **F3：退订后进度必须复位。**
   *
   * 退订 = 这些任务的终态**永远收不到**。留着 `progress` 就是留着一条
   * 「正在采集：XXX」的中间态——页面上的进度条会**永远转下去**
   * （`:processing="!progress.done"`），那轮的汇总数字也永远看不到，
   * 而且**没有任何报错**。
   */
  it('退订后进度被复位', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 50, msg: '抓取中', done: false })
    expect(store.progress, '先要有一条进行中的进度').not.toBeNull()
    store.stopListening()
    expect(store.progress, '退订后进度必须复位').toBeNull()
  })

  /**
   * **F5：新一轮采集开始时，上一轮的进度要清掉。**
   *
   * 不清的话，第二次点「采集」之后、第一条新事件到达之前，
   * 进度条一直显示上一轮的 100% 成功态——看着像已经采完了。
   */
  it('新一轮采集开始时上一轮的进度被清掉', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    expect(store.progress?.done).toBe(true)
    await store.collect(1)
    expect(store.progress, '新一轮采集开始时上一轮的进度必须清掉').toBeNull()
  })

  /**
   * **F5：进度是全局的一个槽位，必须记住它属于哪个人设。**
   *
   * 切到别的人设后，上一轮采集的进度条还留在屏幕上，
   * 与下面的列表对不上。记下归属，页面就能标出「这是别人的人设在采」。
   */
  it('进度事件记下它属于哪个人设', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 50, msg: '抓取中', done: false })
    expect(store.progressIpId).toBe(1)
  })

  /**
   * **终态事件的归属也要钉住。**
   *
   * 早先那条只发了**非终态**事件，钉不住顺序：若把归属的赋值挪到
   * `taskIpById.delete(p.taskId)` **之后**，终态那条就查不到归属了——
   * 汇总会**静默丢掉人设前缀**，没有任何测试会发现。
   */
  it('终态事件的归属也被钉住', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '甲完成', done: true })
    expect(store.progressIpId, '终态也要带着归属，不能静默丢掉人设前缀').toBe(1)
  })

  /**
   * **跑完的那一轮是「汇总」，退订不能把它一起丢掉。**
   *
   * 采集完成后进度条显示 100% 成功态与「处理 N 个源，抓到 M 条」——
   * 那是用户离开页面之前唯一能拿到的结果。退订时把它清掉，
   * 用户切回页面就什么都看不到（等于 F3 的「汇总永远看不到」换了个形式）。
   * 只有**没跑完**的那条是中间态，才需要复位。
   */
  it('跑完的进度不被退订清掉', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '处理 3 个源，抓到 5 条', done: true })
    expect(store.progress?.done).toBe(true)
    store.stopListening()
    expect(store.progress, '跑完的汇总要留着，用户切回页面还能看到结果').not.toBeNull()
    expect(store.progress?.msg).toBe('处理 3 个源，抓到 5 条')
  })

  /**
   * **没人被选中时，列表要连同「正在看的人设」一起清空。**
   *
   * 界面上**没有任何筛选条件**、内容却还是上一个人设的素材时，
   * 用户会以为那是自己的——这比空列表危险得多。
   *
   * **为什么连 `viewedIpId` 一起清**：它是「正在看的人设」。
   * 没人被选中时就没有人在看；留着它，上一个人设的采集任务结束时
   * 会把它的素材**重新灌回**这个空列表（`onProgress` 靠它决定要不要刷新）。
   */
  it('没人被选中时清空列表，也清掉「正在看的人设」', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    expect(store.materials).toHaveLength(1)
    expect(store.viewedIpId).toBe(1)

    store.clearMaterials()

    expect(store.materials, '没人被选中时列表必须清空').toHaveLength(0)
    expect(store.viewedIpId, '没人被选中时就没有人在看').toBeNull()
  })

  /**
   * **清空之后，上一个人设的采集结束时，素材不能被灌回这个空列表。**
   *
   * 上面那条是**白盒**断言（直接查 `viewedIpId` 是 null），
   * 抓不到一个具体的复活：守卫一旦被放宽成
   * `ip === viewedIpId.value || viewedIpId.value === null`
   * （Task 11c 里被明确否决过的那个形式），
   * `viewedIpId` **照样是 null**、上面那条**照样是绿的**，
   * 但「没人被选中时，上一个人设的采集任务结束会把素材重新灌回空列表」
   * 这个 bug 就回来了。
   *
   * 所以要有一条**行为**用例：断言**结果**（列表仍然是空的），
   * 不是断言实现（`listMaterials` 有没有被调用）。
   *
   * `api.listMaterials` 默认就返回 `[row(1, 1, '甲')]`——
   * 守卫一旦放宽，列表会被**重新填上甲的行**，这条用例立刻变红。
   */
  it('清空之后，上一个人设的采集结束时不会把素材灌回这个空列表', async () => {
    const store = useMaterialStore()
    await store.loadMaterials(1)
    expect(store.materials).toHaveLength(1)
    // 任务 9 属于 ip 1
    await store.collect(1)

    // 没人被选中：列表清空、「正在看的人设」也清空
    store.clearMaterials()
    expect(store.materials).toHaveLength(0)
    // **这里不断言 `viewedIpId`**：那是白盒，由上一条（⑮）守着。
    // 这条只钉**行为**：列表不能被灌回来。

    // 上一个人设的采集任务结束
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '完成', done: true })
    // **必须等一等**：守卫一旦被放宽，这里会**异步**去刷列表，
    // 同步断言会「空过」，这条用例就等于没守任何东西。
    await tick()

    expect(store.materials, '空列表不该被别的任务的素材灌回来').toEqual([])
  })

  /**
   * **请求被拒时，上一轮的汇总要留着。**
   *
   * `collect()` 开头会把上一轮的进度清掉（否则进度条一直显示上一轮的
   * 100% 成功态，看着像已经采完了）。但后端**拒收**这次采集时
   * （同一个人设已经有采集在跑），这次压根没开始——
   * 用户看到的应该是**上一轮的汇总**，而不是一片空白。
   */
  it('collect() 请求被拒时，上一轮的汇总还在', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '处理 3 个源，抓到 5 条', done: true })
    expect(store.progress?.done).toBe(true)

    // 后端拒收这次采集
    api.collectMaterials.mockReset()
    api.collectMaterials.mockRejectedValue(new Error('collect slot busy'))
    await store.collect(1)

    expect(store.progress, '请求失败时该看到上一轮的汇总，而不是一片空白').not.toBeNull()
    expect(store.progress?.msg).toBe('处理 3 个源，抓到 5 条')
  })

  /**
   * **「不把更新的进度盖掉」这个守卫必须有人守。**
   *
   * `collect()` 失败回填的守卫是 `progress.value === null`：
   * 只有「我们清空的那一格到现在还空着」才把上一轮的汇总放回去。
   * 把守卫放宽成 `if (prevProgress)` 也「说得通」——
   * 于是这个守卫**一条用例都没守**，改掉它全部用例照样全绿。
   *
   * 守卫失效时的后果：用户对甲发起采集（还在跑）→ 切到乙点「采集」→
   * 在途期间甲的进度事件到达 → 乙的请求被拒 → 旧代码把甲的**中间态**
   * 盖成上一轮的**旧汇总** → 进度条从「正在采集：源2」
   * 跳回「完成 3 个源，抓到 5 条」。
   *
   * 所以这条要**在请求在途期间**送一条**新**的进度事件，
   * 再让请求失败，断言 `progress` 仍是那条**新**事件。
   */
  it('请求失败时不会用旧的汇总盖掉更新的进度', async () => {
    const store = useMaterialStore()
    // 先跑完一轮，拿到一条**旧**的汇总
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '处理 3 个源，抓到 5 条', done: true })
    expect(store.progress?.msg).toBe('处理 3 个源，抓到 5 条')

    // 第二次采集的请求**在途**（不立刻返回）
    let rejectCollect: (e: unknown) => void = () => {}
    const pending = new Promise((_r, rej) => { rejectCollect = rej })
    api.collectMaterials.mockReset()
    api.collectMaterials.mockImplementationOnce(() => pending)

    const p = store.collect(1)
    // 等它走到「请求在途」那一步
    await tick()

    // **在请求返回之前**，来了一条**新**的中间态进度
    handler?.({ job: 'collect_materials', taskId: 9, pct: 50, msg: '正在采集：源2', done: false })
    expect(store.progress?.msg, '新事件应该已经写进 progress').toBe('正在采集：源2')

    // 然后请求失败
    rejectCollect(new Error('collect slot busy'))
    await p

    expect(store.progress?.msg, '更新的进度不能被旧的汇总盖掉').toBe('正在采集：源2')
  })

  /**
   * **订阅失败那条出口也要回填上一轮的汇总。**
   *
   * 「这次压根没开始」有**两条**出口：订阅失败、请求被拒。
   * 只补后一条的话，订阅失败（已弹中文提示）→ `collect()` 直接 return →
   * 进度区一片空白，上一轮的汇总白丢——与「请求被拒」是**同一个**缺陷。
   *
   * 「页面已离开」（`gen !== listenGeneration`）那种**不回填**：
   * 页面都没了，`stopListening()` 已经把状态复位过。
   */
  it('订阅失败时上一轮的汇总还在', async () => {
    const store = useMaterialStore()
    // 先跑完一轮，拿到一条旧的汇总
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 9, pct: 100, msg: '处理 3 个源，抓到 5 条', done: true })
    expect(store.progress?.msg).toBe('处理 3 个源，抓到 5 条')
    // 退订：下一次 collect 要重新订阅
    store.stopListening()
    // **必须 clear**：第一轮 collect 也调过它，不清的话下面那条
    // 「订阅失败就不该发起采集」会因为上一轮而**空过**。
    api.collectMaterials.mockClear()

    // 订阅不上
    vi.mocked(onEvent).mockRejectedValueOnce(new Error('无法订阅事件'))
    await store.collect(1)

    expect(api.collectMaterials, '订阅失败就不该发起采集').not.toHaveBeenCalled()
    expect(store.progress, '订阅失败时该看到上一轮的汇总，而不是一片空白').not.toBeNull()
    expect(store.progress?.msg).toBe('处理 3 个源，抓到 5 条')
  })

  /**
   * **清空之后，在途的列表请求不能把行写回刚清空的列表。**
   *
   * `clearMaterials()` 只清 `materials` 的话，在途的响应回来时
   * **照样通过 `seq` 检查**，把行写回这个刚清空的列表——
   * 正是本轮要消灭的那个错位（「没有任何筛选条件、内容却是别人的素材」）。
   *
   * **转圈也必须收掉**：序号作废后，在途请求的 `finally` 不会再把
   * `loading` 收掉（`seq !== materialsSeq`）→ 转圈永远不停。
   * 所以 `clearMaterials()` 要自己收。
   *
   * **分类也必须复位**：分类是**每个人设各自**的空间，
   * 没人被选中时却留着上一个的分类 → 筛选栏挂着「避雷内容」、列表却是空的。
   */
  it('清空之后，在途的列表请求不会把行写回', async () => {
    const store = useMaterialStore()
    let resolveList: (v: unknown) => void = () => {}
    const pending = new Promise((r) => { resolveList = r })
    api.listMaterials.mockReset()
    api.listMaterials.mockImplementationOnce(() => pending)

    const p = store.loadMaterials(1)
    expect(store.loading).toBe(true)
    // 分类是每个人设各自的空间：没人被选中时它也要被复位
    store.category = '避雷内容'

    store.clearMaterials()
    expect(store.materials, '清空之后列表是空的').toHaveLength(0)
    expect(store.category, '没人被选中时分类要复位').toBeNull()

    // 在途的响应放回来
    resolveList([row(1, 1, '甲')])
    await p

    expect(store.materials, '在途的响应不该把行写回刚清空的列表').toHaveLength(0)
    expect(store.loading, '序号作废后转圈必须收掉').toBe(false)
  })

  /**
   * **「已收到终态」的那个集合有上限，超出后丢最早的那几个。**
   *
   * 这个集合（`finishedTaskIds`）只用来应对「终态先于 invoke 返回」那一种竞态，
   * 用完即可丢；但应用长时间开着时它会一直涨，所以留了个上限。
   *
   * **断言落在可观察的行为上**，不直接断言那个常量：
   * 集合里还留着某个任务 id ⇔ `collect()` 拿到那条任务记录时
   * **不会**把它算成「正在采集」（转圈会立刻消失）；
   * 集合里已经把它丢了 ⇔ `collect()` 会把它算成「正在采集」。
   *
   * 所以这里发 100 条终态事件（把集合撑爆），然后拿三条任务记录去试：
   * - **最新那条**：必须还被记得 → 不该算成正在采集；
   * - **次新那条**：也必须还被记得（上限留的是「最近若干条」，
   *   不是「只有一条」）→ 不该算成正在采集；
   * - **最早那条**：已经被裁掉 → 会被算成正在采集。
   *
   * **把上限改成 1，第二条立刻变红**——那时集合里只剩最新那一条。
   */
  it('终态集合有上限：超出后丢最早的，留着最新的', async () => {
    const store = useMaterialStore()
    // **先订阅**：进度事件是**订阅之后**才送得到的，
    // 连一次采集都不做的话，后面的事件根本没人接。
    api.collectMaterials.mockResolvedValue(taskRow(9))
    await store.collect(1)

    // 100 条终态事件，task id 递增。
    for (let id = 1; id <= 100; id++) {
      handler?.({ job: 'collect_materials', taskId: id, pct: 100, msg: `完成 ${id}`, done: true })
    }
    // 任务 9 的终态也在这批里 → 它已被从「正在采集」里摘掉。
    expect(store.runningTaskIds).toEqual([])

    // 最新那条：还在集合里 → 不会被算成「正在采集」。
    api.collectMaterials.mockResolvedValue(taskRow(100))
    await store.collect(1)
    expect(store.runningTaskIds, '最新那条的终态应还被记得').toEqual([])

    // 次新那条：也在「最近若干条」里 → 同样不会被算成「正在采集」。
    api.collectMaterials.mockResolvedValue(taskRow(99))
    await store.collect(1)
    expect(store.runningTaskIds, '次新那条的终态应还被记得').toEqual([])

    // 最早那条：已经被裁掉 → 会被算成「正在采集」（转圈会一直转）。
    api.collectMaterials.mockResolvedValue(taskRow(1))
    await store.collect(1)
    expect(store.runningTaskIds, '最早的终态应已被裁掉').toEqual([1])
  })

  /**
   * **`progressByTask` 与 `progress` 必须是同一个口径。**
   *
   * `progress`（最近一条）在退订时只清「还没跑完」的——跑完的那条是**汇总**，
   * 留着它用户切回页面还能看到结果。而 `progressByTask` 早先被**无条件清空**，
   * 两个口径不一致：同一件事，两份数据两个说法。
   *
   * 没跑完的那条是中间态（正在采集：XXX）——退订之后它的终态永远收不到，
   * 留着它，界面上会永远显示「正在采集：XXX」。
   */
  it('stopListening() 与 progress 同一个口径：只清「还没跑完」的进度条目', async () => {
    const store = useMaterialStore()
    await store.collect(1)
    handler?.({ job: 'collect_materials', taskId: 1, pct: 50, msg: '抓取中', done: false })
    handler?.({ job: 'collect_materials', taskId: 2, pct: 100, msg: '甲完成', done: true })
    handler?.({ job: 'collect_materials', taskId: 3, pct: 100, msg: '乙完成', done: true })
    expect(Object.keys(store.progressByTask).sort()).toEqual(['1', '2', '3'])

    store.stopListening()

    expect(store.progressByTask[1], '没跑完的那条要清掉（终态永远收不到）').toBeUndefined()
    expect(store.progressByTask[2]?.msg, '跑完的汇总要留着').toBe('甲完成')
    expect(store.progressByTask[3]?.msg, '跑完的汇总要留着').toBe('乙完成')
  })

  /**
   * **别的 job 的进度不许写进素材 store。**
   *
   * 素材 store 与创作台 store 订阅**同一个** `task://progress` 事件。
   * 不过滤的话，在创作台点「生成」→ 切到素材库页 →
   * 后端发一条 job 是 `generate_article` 的进度 →
   * 素材库顶部出现一条写着「生成完成，共 1234 字」的进度条，
   * 连「谁的人设在采」的前缀也没了（`progressIpId` 变成 null）。
   */
  it('别的 job 的进度不写进素材 store', async () => {
    const store = useMaterialStore()
    await store.collect(1)

    handler?.({
      job: 'generate_article',
      taskId: 9,
      pct: 100,
      msg: '生成完成，共 1234 字',
      done: true,
    })

    expect(store.progress, '别的 job 的进度不许覆盖素材进度').toBeNull()
    expect(store.progressByTask[9], '别的 job 的任务不许进表').toBeUndefined()
    expect(store.progressIpId, '别的 job 不许带出人设前缀').toBeNull()
  })

  /**
   * **正例**：正常的采集进度**照常**写进来。
   *
   * 过滤条件写错（job 名与后端对不上、或恒为真）时，
   * 上面的反例照样绿——所以必须有一条正例钉住「过滤没把正常进度也挡掉」。
   */
  it('采集任务的进度照常写进素材 store', async () => {
    const store = useMaterialStore()
    await store.collect(1)

    handler?.({
      job: 'collect_materials',
      taskId: 9,
      pct: 50,
      msg: '正在采集：源1',
      done: false,
    })

    expect(store.progress?.msg, '正常的采集进度要进来').toBe('正在采集：源1')
    expect(store.progressByTask[9]?.msg, '正常的采集进度要进表').toBe('正在采集：源1')
    expect(store.progressIpId).toBe(1)
  })
})
