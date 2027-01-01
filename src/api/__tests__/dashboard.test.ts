import { beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 这里替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { invoke } from '@tauri-apps/api/core'
import { getDashboard } from '../dashboard'

describe('dashboard api', () => {
  beforeEach(() => {
    // **先重置 mock**：否则上一条用例的调用会混进这一条的断言里。
    vi.mocked(invoke).mockReset()
  })

  it('get_dashboard 把 ipId 放进具名参数', async () => {
    vi.mocked(invoke).mockResolvedValue({} as never)
    await getDashboard(7)
    expect(vi.mocked(invoke)).toHaveBeenCalledWith('get_dashboard', { ipId: 7, period: null })
  })

  it('get_dashboard 带周期时把周期传过去', async () => {
    vi.mocked(invoke).mockResolvedValue({} as never)
    await getDashboard(7, '2026-12-18~2026-12-24')
    expect(vi.mocked(invoke)).toHaveBeenCalledWith('get_dashboard', {
      ipId: 7,
      period: '2026-12-18~2026-12-24',
    })
  })

  /**
   * **返回值原样透传**：封装不许吞掉后端的结果，
   * 也不许把它换成别的东西。
   */
  it('invoke 的返回值原样透传给调用方', async () => {
    const dashboard = {
      ipId: 7,
      period: '2026-12-18~2026-12-24',
      startDate: '2026-12-18',
      endDate: '2026-12-24',
      totals: {
        published: 1,
        views: 100,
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
    vi.mocked(invoke).mockResolvedValue(dashboard as never)
    const got = await getDashboard(7)
    expect(got).toEqual(dashboard)
  })
})
