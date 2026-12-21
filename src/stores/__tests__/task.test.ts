import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

/**
 * **必须用 `vi.hoisted`**：`vi.mock` 的工厂函数会被 vitest 提升到文件顶部，
 * 而 `import` 语句又比模块体先执行。若把 `vi.fn()` 写在普通 `const` 里，
 * 工厂在模块体执行**之前**就跑到了 → 变量还在 TDZ。
 */
const { api } = vi.hoisted(() => ({
  api: { listTaskRuns: vi.fn() },
}))

vi.mock('../../api/material', () => ({
  listTaskRuns: api.listTaskRuns,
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
  toastError: vi.fn(),
}))

import { useTaskStore } from '../task'
import type { TaskRun } from '../../types/models'

/** 让挂起的 promise 有机会推进。 */
const flush = () => new Promise((r) => setTimeout(r, 0))

/** 一条够用的任务记录。 */
function aTask(over: Partial<TaskRun> = {}): TaskRun {
  return {
    id: 1,
    job: 'collect_materials',
    status: 'success',
    message: '处理 2 个源，抓到 5 条',
    attempt: 1,
    startedAt: '2026-12-14 10:00:00',
    endedAt: '2026-12-14 10:00:01',
    ...over,
  }
}

describe('任务中心 store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.mocked(api.listTaskRuns).mockReset()
  })

  it('拉到的任务原样进列表', async () => {
    api.listTaskRuns.mockResolvedValue([aTask(), aTask({ id: 2, job: 'generate_article' })])
    const store = useTaskStore()

    await store.loadTasks()

    expect(store.tasks).toHaveLength(2)
    expect(store.tasks[1]?.job).toBe('generate_article')
  })

  it('只看失败时把别的都滤掉', async () => {
    api.listTaskRuns.mockResolvedValue([
      aTask({ id: 1, status: 'success' }),
      aTask({ id: 2, status: 'failed' }),
      aTask({ id: 3, status: 'running' }),
    ])
    const store = useTaskStore()
    await store.loadTasks()

    store.onlyFailed = true

    expect(store.visibleTasks.map((t) => t.id)).toEqual([2])
  })

  /**
   * **默认（`onlyFailed === false`）时显示的是全部任务。**
   *
   * 早先只测了 `onlyFailed === true` 的那一条分支，
   * 默认那条分支没被测到——把 `visibleTasks` 写成
   * 「永远只留失败的那些」的话，测试照样全绿。
   */
  it('默认显示全部任务', async () => {
    api.listTaskRuns.mockResolvedValue([
      aTask({ id: 1, status: 'success' }),
      aTask({ id: 2, status: 'failed' }),
      aTask({ id: 3, status: 'running' }),
    ])
    const store = useTaskStore()

    expect(store.onlyFailed, '默认不是「只看失败」').toBe(false)
    await store.loadTasks()

    expect(store.visibleTasks.map((t) => t.id)).toEqual([1, 2, 3])
  })

  /**
   * **在途时 `loading` 是 `true`。**
   *
   * 界面靠它显示「正在读取」：请求还没回来时列表是空的，
   * 而这时候**已经有记录了**——不显示「正在读取」就说了一句假话。
   */
  it('拉取还在飞的时候 loading 是 true', async () => {
    let resolveList: (v: unknown) => void = () => {}
    api.listTaskRuns.mockReset()
    api.listTaskRuns.mockImplementationOnce(
      () => new Promise((r) => { resolveList = r }),
    )
    const store = useTaskStore()

    const p = store.loadTasks()
    await flush()

    expect(store.loading, '请求还在飞').toBe(true)

    resolveList([aTask()])
    await p

    expect(store.loading, '请求回来了').toBe(false)
  })

  it('机器名翻成中文', async () => {
    const store = useTaskStore()

    expect(store.jobLabel('collect_materials')).toBe('采集素材')
    expect(store.jobLabel('generate_article')).toBe('生成文章')
    expect(store.statusLabel('failed')).toBe('失败')
    expect(store.statusLabel('running')).toBe('执行中')
  })

  /**
   * **`queued` 与 `success` 的中文名也要测到。**
   *
   * 早先只测了 `failed` 与 `running` 两个状态，
   * 「排队中」与「成功」这两个中文名没人盯着——
   * 映射表里写错了也没人知道。
   */
  it('排队中与成功也翻成中文', () => {
    const store = useTaskStore()

    expect(store.statusLabel('queued')).toBe('排队中')
    expect(store.statusLabel('success')).toBe('成功')
  })

  /**
   * **「已取消」的中文名**：用户自己点的取消**不是失败**——
   * 显示成红色「失败」是误导（终审 P1-9）。
   */
  it('取消翻成「已取消」而不是「失败」', () => {
    const store = useTaskStore()

    expect(store.statusLabel('cancelled')).toBe('已取消')
    expect(store.statusLabel('cancelled')).not.toBe('失败')
  })

  it('没见过的机器名原样返回而不是空串', () => {
    const store = useTaskStore()

    expect(store.jobLabel('some_new_job')).toBe('some_new_job')
    expect(store.statusLabel('weird_status')).toBe('weird_status')
  })

  it('拉失败时保留旧列表', async () => {
    api.listTaskRuns.mockResolvedValue([aTask()])
    const store = useTaskStore()
    await store.loadTasks()

    api.listTaskRuns.mockRejectedValue(new Error('boom'))
    await store.loadTasks()

    expect(store.tasks).toHaveLength(1)
    expect(store.loading).toBe(false)
  })

  /**
   * **读失败要单独记一笔**：`failed` 为真。
   *
   * **「不知道」不等于「没有」**：界面靠它说「读取失败」，
   * 而不是「还没有任务记录」。
   */
  it('读失败时记下 failed', async () => {
    api.listTaskRuns.mockRejectedValue(new Error('boom'))
    const store = useTaskStore()

    await store.loadTasks()

    expect(store.failed).toBe(true)
  })

  /**
   * **读回来了就把 `failed` 清掉**：上一次失败不代表现在还失败。
   */
  it('读成功之后 failed 清掉', async () => {
    api.listTaskRuns.mockRejectedValue(new Error('boom'))
    const store = useTaskStore()
    await store.loadTasks()
    expect(store.failed).toBe(true)

    api.listTaskRuns.mockResolvedValue([aTask()])
    await store.loadTasks()

    expect(store.failed).toBe(false)
    expect(store.tasks).toHaveLength(1)
  })

  /**
   * **请求时带上 100 条的上限**。
   *
   * `TASK_LIMIT` 是**请求参数**（传给后端当 limit 用），
   * 不是「只留 100 条」——库里有多少条就显示多少条。
   * 改这个数字要有测试变红。
   */
  it('请求时带上 100 条的上限', async () => {
    api.listTaskRuns.mockResolvedValue([])
    const store = useTaskStore()

    await store.loadTasks()

    expect(api.listTaskRuns).toHaveBeenCalledWith(100)
  })

  /**
   * **在途保护**：后发起的请求先回来时，**先发起的那个不许写列表**。
   *
   * 做法与 `src/stores/material.ts` 的 `materialsSeq` 一样：
   * 只有最后一次请求能写列表、才能收掉 `loading`。
   */
  it('只有最后一次请求能写列表', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    api.listTaskRuns.mockReset()
    api.listTaskRuns
      .mockImplementationOnce(() => new Promise((r) => { resolveFirst = r }))
      .mockImplementationOnce(() => Promise.resolve([aTask({ id: 2 })]))
    const store = useTaskStore()

    const first = store.loadTasks()
    await flush()
    const second = store.loadTasks()
    await second

    // 第二次先回来：列表是它的。
    expect(store.tasks.map((t) => t.id)).toEqual([2])

    // 第一次后回来：它是过期的，不许覆盖。
    resolveFirst([aTask({ id: 1 })])
    await first

    expect(store.tasks.map((t) => t.id)).toEqual([2])
    expect(store.loading).toBe(false)
  })

  /**
   * **在途保护的另一个方向**：过期的请求**不许收掉 `loading`**。
   *
   * 上一条测的是「过期请求不许写列表」；
   * 这里测的是另一半：**过期的那次先回来、新的那次还在飞**——
   * `loading` 必须仍然是 `true`（界面还在转圈）。
   * 把 `finally` 里的 `if (seq === tasksSeq)` 去掉，这条测试会红：
   * 转圈会在新请求还在飞的时候消失，空状态文案就从
   * 「正在读取任务记录…」跳回「还没有任务记录」。
   */
  it('过期的请求先回来时 loading 仍然是 true', async () => {
    let resolveFirst: (v: unknown) => void = () => {}
    let resolveSecond: (v: unknown) => void = () => {}
    api.listTaskRuns.mockReset()
    api.listTaskRuns
      .mockImplementationOnce(() => new Promise((r) => { resolveFirst = r }))
      .mockImplementationOnce(() => new Promise((r) => { resolveSecond = r }))
    const store = useTaskStore()

    const first = store.loadTasks()
    await flush()
    const second = store.loadTasks()
    await flush()

    // **过期的那次先回来**，新的那次还在飞。
    resolveFirst([aTask({ id: 1 })])
    await first

    expect(store.loading, '新的请求还在飞，转圈不能消失').toBe(true)

    resolveSecond([aTask({ id: 2 })])
    await second

    expect(store.loading, '都回来了才收掉').toBe(false)
    expect(store.tasks.map((t) => t.id)).toEqual([2])
  })
})
