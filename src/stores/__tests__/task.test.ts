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
})
