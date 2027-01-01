import { beforeEach, describe, expect, it, vi } from 'vitest'
import { setActivePinia, createPinia } from 'pinia'

const { getDashboardMock } = vi.hoisted(() => ({ getDashboardMock: vi.fn() }))

vi.mock('../../api/dashboard', () => ({
  getDashboard: getDashboardMock,
}))

vi.mock('../../api/client', () => ({
  withToast: async (p: Promise<unknown>) => {
    try {
      return await p
    } catch {
      return null
    }
  },
}))

import { useDashboardStore } from '../dashboard'

/**
 * 造一屏看板数据。
 *
 * **`ipId` 是参数**：看板属于某一个人设，把 `ipId` 硬编码成 1，
 * 那些「归属」相关的代码在测试里就成了死代码。
 */
function board(ipId = 1, views = 100) {
  return {
    ipId,
    period: '2026-12-18~2026-12-24',
    startDate: '2026-12-18',
    endDate: '2026-12-24',
    totals: {
      published: 1,
      views,
      likes: 10,
      saves: 0,
      shares: 0,
      fans: 0,
      comments: 0,
    },
    platforms: [],
    trend: [],
    topArticles: [],
    bottomArticles: [],
  }
}

describe('dashboard store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    getDashboardMock.mockReset()
  })

  it('读到的看板就是后端给的那一屏', async () => {
    getDashboardMock.mockResolvedValue(board())
    const store = useDashboardStore()
    await store.load(1)
    expect(store.dashboard?.totals.views).toBe(100)
    expect(store.totals?.published).toBe(1)
  })

  it('读失败时 failed 是 true', async () => {
    getDashboardMock.mockRejectedValue(new Error('boom'))
    const store = useDashboardStore()
    await store.load(1)
    expect(store.failed).toBe(true)
  })

  it('读失败之后 loaded 也是 true', async () => {
    // **问过了，只是没拿到答案**——那是 `failed` 负责说的话。
    getDashboardMock.mockRejectedValue(new Error('boom'))
    const store = useDashboardStore()
    await store.load(1)
    expect(store.loaded).toBe(true)
  })

  it('读之前 loaded 是 false', () => {
    const store = useDashboardStore()
    expect(store.loaded, '还没读就不能说「读过了」').toBe(false)
  })

  it('读的时候 loading 是 true，读完是 false', async () => {
    let release: (v: unknown) => void = () => {}
    getDashboardMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const store = useDashboardStore()
    const p = store.load(1)
    expect(store.loading, '读的时候要转圈').toBe(true)
    release(board())
    await p
    expect(store.loading, '读完就不该再转圈').toBe(false)
  })

  /**
   * **换人设立刻清空数据。**
   *
   * 看板是每个人设各自的空间：甲的数据赖在乙的界面上，
   * 用户看到的就是「乙的名下摆着甲的数」。
   * 清空必须**趁在请求之前**——请求失败时数据不会更新，旧数据会一直赖着。
   */
  it('换人设立刻清空数据', async () => {
    getDashboardMock.mockResolvedValue(board(1))
    const store = useDashboardStore()
    await store.load(1)
    expect(store.dashboard).not.toBeNull()

    let release: (v: unknown) => void = () => {}
    getDashboardMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const p = store.load(2)
    expect(store.dashboard, '换人设后旧数据不该还赖着').toBeNull()

    release(board(2))
    await p
  })

  /**
   * **慢的旧请求回来不覆盖新请求的结果。**
   *
   * 连点两个人设时两个请求都在飞，先发的可能后到。
   */
  it('慢的旧请求回来不覆盖新请求的结果', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    getDashboardMock.mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
    const store = useDashboardStore()
    const p1 = store.load(1)

    getDashboardMock.mockResolvedValue(board(2, 200))
    await store.load(2)
    expect(store.dashboard?.totals.views).toBe(200)

    releaseFirst(board(1, 100))
    const r1 = await p1
    expect(store.dashboard?.totals.views, '旧请求的结果不该覆盖新的').toBe(200)
    expect(r1, '被顶掉的请求不该说「读到了」').toBe(false)
  })

  it('旧请求先回来时 loading 仍是 true', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    let releaseSecond: (v: unknown) => void = () => {}
    getDashboardMock
      .mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
      .mockImplementationOnce(() => new Promise((r) => { releaseSecond = r }))
    const store = useDashboardStore()
    const p1 = store.load(1)
    const p2 = store.load(2)

    releaseFirst(board(1))
    await p1
    expect(store.loading, '还有一个请求在飞就不该停转圈').toBe(true)

    releaseSecond(board(2))
    await p2
    expect(store.loading, '都回来了才停转圈').toBe(false)
  })

  it('换人设时 failed 复位', async () => {
    getDashboardMock.mockRejectedValue(new Error('boom'))
    const store = useDashboardStore()
    await store.load(1)
    expect(store.failed).toBe(true)

    let release: (v: unknown) => void = () => {}
    getDashboardMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const p = store.load(2)
    expect(store.failed, '换人设后不该还挂着上一个人设的失败').toBe(false)

    release(board(2))
    await p
    expect(store.failed).toBe(false)
  })

  it('viewedIpId 记着这份看板属于谁', async () => {
    getDashboardMock.mockResolvedValue(board())
    const store = useDashboardStore()
    await store.load(1)
    expect(store.viewedIpId).toBe(1)
  })
})
