import { beforeEach, describe, expect, it, vi } from 'vitest'

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }))

vi.mock('@tauri-apps/api/core', () => ({
  invoke: invokeMock,
}))

vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { buildDigest, listDigests } from '../feedback'

describe('feedback api', () => {
  beforeEach(() => {
    // **先重置 mock**：否则上一条用例的调用会混进这一条的断言里。
    invokeMock.mockReset()
  })

  it('build_digest 把 ipId 放进具名参数', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    await buildDigest(7)
    expect(invokeMock).toHaveBeenCalledWith('build_digest', { ipId: 7, period: null })
  })

  it('build_digest 带周期时把周期传过去', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    await buildDigest(7, '2026-12-18~2026-12-24')
    expect(invokeMock).toHaveBeenCalledWith('build_digest', {
      ipId: 7,
      period: '2026-12-18~2026-12-24',
    })
  })

  it('list_digests 把 ipId 与 limit 一起传过去', async () => {
    invokeMock.mockResolvedValue([])
    await listDigests(7, 20)
    expect(invokeMock).toHaveBeenCalledWith('list_digests', { ipId: 7, limit: 20 })
  })

  it('list_digests 不给 limit 时传 null', async () => {
    invokeMock.mockResolvedValue([])
    await listDigests(7)
    expect(invokeMock).toHaveBeenCalledWith('list_digests', { ipId: 7, limit: null })
  })

  /**
   * **返回值原样透传**：封装不许吞掉后端的结果，
   * 也不许把它换成别的东西。
   */
  it('invoke 的返回值原样透传给调用方', async () => {
    const digest = {
      id: 1,
      ipId: 7,
      period: '2026-12-18~2026-12-24',
      summary: '整体还行',
      directives: '新指令',
      topTopics: ['反例'],
      badTopics: [],
      createdAt: null,
    }
    invokeMock.mockResolvedValue(digest)
    const got = await buildDigest(7)
    expect(got).toEqual(digest)
  })
})
