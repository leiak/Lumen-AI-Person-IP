import { beforeEach, describe, expect, it, vi } from 'vitest'
import { setActivePinia, createPinia } from 'pinia'

const { listMock, buildMock } = vi.hoisted(() => ({
  listMock: vi.fn(),
  buildMock: vi.fn(),
}))

vi.mock('../../api/feedback', () => ({
  listDigests: listMock,
  buildDigest: buildMock,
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

import { useFeedbackStore } from '../feedback'

/** 造一条复盘摘要。 */
function digest(id: number, period: string, directives: string) {
  return {
    id,
    ipId: 1,
    period,
    summary: '整体还行',
    directives,
    topTopics: ['反例'],
    badTopics: [],
    createdAt: null,
  }
}

describe('feedback store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    listMock.mockReset()
    buildMock.mockReset()
  })

  it('读到的第一条就是最近那个周期', async () => {
    listMock.mockResolvedValue([
      digest(2, '2026-12-18~2026-12-24', '新指令'),
      digest(1, '2026-12-01~2026-12-07', '老指令'),
    ])
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.latest?.period).toBe('2026-12-18~2026-12-24')
    expect(store.latestDirectives).toBe('新指令')
  })

  it('没有复盘时反馈指令是 null', async () => {
    listMock.mockResolvedValue([])
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.latest).toBeNull()
    expect(store.latestDirectives, '没有复盘是正常状态，不是错误').toBeNull()
  })

  it('读失败时 failed 是 true', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.failed).toBe(true)
  })

  it('跑完复盘要重读列表', async () => {
    listMock.mockResolvedValue([])
    buildMock.mockResolvedValue(digest(1, '2026-12-18~2026-12-24', '新指令'))
    const store = useFeedbackStore()
    const ok = await store.build(1, null)
    expect(ok).toBe(true)
    // **重读**：同一个周期重跑是覆盖，库里还是那一行但内容换了。
    expect(listMock).toHaveBeenCalledTimes(1)
  })

  it('复盘失败时返回 false', async () => {
    buildMock.mockRejectedValue(new Error('boom'))
    const store = useFeedbackStore()
    const ok = await store.build(1, null)
    expect(ok).toBe(false)
  })
})
