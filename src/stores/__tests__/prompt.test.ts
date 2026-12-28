import { beforeEach, describe, expect, it, vi } from 'vitest'
import { setActivePinia, createPinia } from 'pinia'

const { listMock, createMock, activateMock } = vi.hoisted(() => ({
  listMock: vi.fn(),
  createMock: vi.fn(),
  activateMock: vi.fn(),
}))

vi.mock('../../api/prompt', () => ({
  listPromptVersions: listMock,
  createPromptVersion: createMock,
  activatePrompt: activateMock,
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
}))

import { usePromptStore } from '../prompt'

/** 造一个版本。 */
function version(id: number, active: boolean) {
  return {
    id,
    ipId: 1,
    version: `v${id}`,
    body: `第 ${id} 版`,
    spec: null,
    isActive: active,
    createdAt: null,
  }
}

describe('prompt store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    listMock.mockReset()
    createMock.mockReset()
    activateMock.mockReset()
  })

  it('读版本成功后 failed 是 false', async () => {
    listMock.mockResolvedValue([version(1, true), version(2, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.failed).toBe(false)
    expect(store.versions).toHaveLength(2)
  })

  it('读版本失败时 failed 是 true', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.failed, '「不知道」不等于「没有」').toBe(true)
    expect(store.versions).toEqual([])
  })

  it('生效版本是从列表里找出来的那个', async () => {
    listMock.mockResolvedValue([version(1, false), version(2, true), version(3, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.activeVersion?.id).toBe(2)
  })

  it('没有生效版本时是 null', async () => {
    listMock.mockResolvedValue([version(1, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.activeVersion).toBeNull()
  })

  it('新建版本后列表里就有它了', async () => {
    listMock.mockResolvedValue([])
    createMock.mockResolvedValue(version(1, false))
    const store = usePromptStore()
    const ok = await store.createVersion(1, '开头直接给结论', null)
    expect(ok).toBe(true)
    expect(store.versions).toHaveLength(1)
    expect(store.activeVersion, '新建的版本不自动生效').toBeNull()
  })

  it('新建失败时返回 false', async () => {
    createMock.mockRejectedValue(new Error('boom'))
    const store = usePromptStore()
    const ok = await store.createVersion(1, '', null)
    expect(ok).toBe(false)
  })

  /**
   * **启用一个版本后，列表里只有它是「生效」的。**
   *
   * 后端在事务里把旧的那个置失效了，但**前端手里的旧行还写着「生效」**——
   * 不就地改的话，界面会同时显示两个「生效中」，
   * 而用户看到两个生效版本时，根本不知道该信哪个。
   */
  it('启用一个版本后只有它是生效的', async () => {
    listMock.mockResolvedValue([version(1, true), version(2, false)])
    activateMock.mockResolvedValue({ ...version(2, true) })
    const store = usePromptStore()
    await store.loadVersions(1)
    await store.activate(2)
    expect(store.activeVersion?.id).toBe(2)
    expect(store.versions.filter((v) => v.isActive)).toHaveLength(1)
  })
})
