import { beforeEach, describe, expect, it, vi } from 'vitest'
import { setActivePinia, createPinia } from 'pinia'

const { previewMock, saveMock, listMock } = vi.hoisted(() => ({
  previewMock: vi.fn(),
  saveMock: vi.fn(),
  listMock: vi.fn(),
}))

vi.mock('../../api/ip', () => ({
  listIps: listMock,
  saveIpProfile: saveMock,
  previewPrompt: previewMock,
  getIpProfile: vi.fn(),
}))

vi.mock('../../api/client', () => ({
  withToast: async (p: Promise<unknown>) => p,
}))

import { useIpStore } from '../ip'

describe('ip store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.useFakeTimers()
    previewMock.mockReset()
    saveMock.mockReset()
    listMock.mockReset()
  })

  it('schedulePreview 会防抖：连续调用只发一次请求', async () => {
    previewMock.mockResolvedValue({ system: 's', constraint: 'c', history: 'h', current: 'c2', full: 'f' })
    const store = useIpStore()
    store.schedulePreview()
    store.schedulePreview()
    store.schedulePreview()
    expect(previewMock).not.toHaveBeenCalled()
    vi.advanceTimersByTime(300)
    // 定时器回调里同步调用 previewPrompt，所以推进时间后立刻能断言。
    await Promise.resolve()
    expect(previewMock).toHaveBeenCalledTimes(1)
  })

  it('预览用的是草稿当前状态', async () => {
    previewMock.mockResolvedValue({ system: 's', constraint: 'c', history: 'h', current: 'c2', full: 'f' })
    const store = useIpStore()
    store.draft.name = '老王'
    await store.refreshPreview()
    expect(previewMock).toHaveBeenCalledWith(expect.objectContaining({ name: '老王' }))
  })

  it('保存成功后用落库返回的那份覆盖草稿', async () => {
    saveMock.mockResolvedValue({ id: 7, name: '老王', createdAt: '2026-01-01 00:00:00', updatedAt: '2026-01-01 00:00:00' })
    listMock.mockResolvedValue([])
    const store = useIpStore()
    store.draft.name = '老王'
    const ok = await store.save()
    expect(ok).toBe(true)
    expect(store.draft.id).toBe(7)
    expect(store.currentId).toBe(7)
  })
})
