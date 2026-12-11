import { beforeEach, describe, expect, it, vi } from 'vitest'
import { setActivePinia, createPinia } from 'pinia'

const { previewMock, saveMock, listMock, getMock } = vi.hoisted(() => ({
  previewMock: vi.fn(),
  saveMock: vi.fn(),
  listMock: vi.fn(),
  getMock: vi.fn(),
}))

vi.mock('../../api/ip', () => ({
  listIps: listMock,
  saveIpProfile: saveMock,
  previewPrompt: previewMock,
  getIpProfile: getMock,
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
    getMock.mockReset()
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

  it('select 会按 id 取回人设并载入草稿', async () => {
    getMock.mockResolvedValue({ id: 5, name: '老李', domain: '前端', persona: '十年前端' })
    const store = useIpStore()
    await store.select(5)
    expect(getMock).toHaveBeenCalledWith(5)
    expect(store.currentId).toBe(5)
    expect(store.draft.name).toBe('老李')
  })

  it('setField：可空字段空串存成 null，必填字段留空串', () => {
    const store = useIpStore()
    store.setField('tone', '')
    expect(store.draft.tone).toBeNull()
    // 必填字段有**三个**，必须逐个覆盖——只测 name 的话，
    // 有人把 domain 加进 OPTIONAL_FIELDS 不会被任何测试发现：
    // 那会让 domain 变 null，而后端 IpProfile.domain 是 String（非 Option），
    // serde 直接报 "invalid type: null, expected a string"，且报错看不出是哪个字段。
    // Rust 侧 IpProfile 新增必填字段时，同步更新这个列表。
    for (const key of ['name', 'domain', 'persona'] as const) {
      store.setField(key, '')
      expect(store.draft[key], `必填字段 ${key} 的空串不应存成 null`).toBe('')
    }
  })

  it('setField 会排期一次预览', async () => {
    previewMock.mockResolvedValue({ system: 's', constraint: 'c', history: 'h', current: 'c2', full: 'f' })
    const store = useIpStore()
    store.setField('tone', '冷静')
    expect(previewMock).not.toHaveBeenCalled()
    vi.advanceTimersByTime(300)
    await Promise.resolve()
    expect(previewMock).toHaveBeenCalledTimes(1)
  })

  it('select：后发先至的响应会被丢弃，不会把草稿跳回旧的那条', async () => {
    // 第一次请求慢、第二次请求快：让「旧」的响应最后才到
    let resolveFirst: (v: unknown) => void = () => {}
    const first = new Promise((r) => { resolveFirst = r })
    getMock.mockImplementationOnce(() => first).mockResolvedValueOnce({ id: 9, name: '新的' })

    const store = useIpStore()
    const p1 = store.select(1)
    const p2 = store.select(2)
    // 第二次先返回
    await p2
    expect(store.draft.name).toBe('新的')
    // 第一次这时才返回（过期）
    resolveFirst({ id: 1, name: '旧的' })
    await p1
    expect(store.draft.name).toBe('新的')
    expect(store.currentId).toBe(9)
  })

  it('createNew 清空草稿与预览', async () => {
    const store = useIpStore()
    store.draft.name = '老王'
    store.preview = { system: 's', constraint: 'c', history: 'h', current: 'c2', full: 'f' }
    store.createNew()
    expect(store.currentId).toBeNull()
    expect(store.draft.name).toBe('')
    expect(store.preview).toBeNull()
  })
})
