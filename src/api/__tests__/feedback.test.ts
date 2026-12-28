import { describe, expect, it, vi } from 'vitest'

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }))

vi.mock('@tauri-apps/api/core', () => ({
  invoke: invokeMock,
}))

vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { buildDigest, listDigests } from '../feedback'

describe('feedback api', () => {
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
})
