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
    const created = version(1, false)
    createMock.mockResolvedValue(created)
    const store = usePromptStore()
    const ok = await store.createVersion(1, '开头直接给结论', null)
    expect(ok).toBe(true)
    expect(store.versions).toHaveLength(1)
    // **追加进去的「就是」新建的那一条**：只断言长度的话，
    // 追加错对象（别的 id、别的正文）都抓不住。
    expect(store.versions[0], '追加进去的就是新建的那一条').toEqual(created)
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

  /**
   * **换人设立刻清空版本列表。**
   *
   * 版本是每个人设各自的空间：甲的版本赖在乙的列表里，
   * 界面上就是「乙的名下摆着甲的版本」。
   * 清空必须**趁在请求之前**——请求失败时列表不会更新，
   * 旧行会一直赖着。
   */
  it('换人设立刻清空版本列表', async () => {
    listMock.mockResolvedValue([version(1, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.versions).toHaveLength(1)

    // **第二个请求还没回来**，列表就已经空了。
    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const p = store.loadVersions(2)
    expect(store.versions, '换人设后旧版本的行不该还赖着').toEqual([])

    release([version(2, false)])
    await p
    expect(store.versions).toHaveLength(1)
  })

  /**
   * **慢的旧请求回来不覆盖新请求的结果。**
   *
   * 连点两个人设时两个请求都在飞，先发的可能后到。
   * 不看序号的话，界面上的版本列表会是**上一次那个人设的**。
   */
  it('慢的旧请求回来不覆盖新请求的结果', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
    const store = usePromptStore()
    const p1 = store.loadVersions(1)

    listMock.mockResolvedValue([version(2, false)])
    await store.loadVersions(2)
    expect(store.versions[0].id).toBe(2)

    // 旧请求这时才回来。
    releaseFirst([version(1, false)])
    const r1 = await p1
    expect(store.versions[0].id, '旧请求的结果不该覆盖新的').toBe(2)
    // **被顶掉的请求返回 null**：不要把 store 上（此刻是别人的）数据当成自己的。
    expect(r1, '被顶掉的请求不该返回别人的数据').toBeNull()
  })

  /**
   * **读失败时列表保持原样。**
   *
   * 读失败时把列表清掉，用户会以为「版本都没了」，
   * 而真相只是这一次刷新失败（与 `src/stores/task.ts` 同一做法）。
   */
  it('读版本失败时列表保持原样', async () => {
    // **列表里带一个生效版本**：读失败时若把「生效版本」当返回值吐出来，
    // 页面就会拿一个**旧人设的**版本去生成文章。
    listMock.mockResolvedValue([version(1, true)])
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.versions).toHaveLength(1)

    listMock.mockRejectedValue(new Error('boom'))
    const r = await store.loadVersions(1)
    expect(store.failed).toBe(true)
    expect(store.versions, '读失败不该把旧列表清掉').toHaveLength(1)
    expect(r, '读失败时返回 null').toBeNull()
  })

  /**
   * **读失败之后再读成功要清掉 failed。**
   *
   * 上一次失败不代表现在还失败——否则界面会一直停在「读取失败」上。
   */
  it('读失败之后再读成功要清掉 failed', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = usePromptStore()
    await store.loadVersions(1)
    expect(store.failed).toBe(true)

    listMock.mockResolvedValue([version(1, false)])
    await store.loadVersions(1)
    expect(store.failed).toBe(false)
    expect(store.versions).toHaveLength(1)
  })

  it('读版本时 loading 是 true，读完是 false', async () => {
    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const store = usePromptStore()
    const p = store.loadVersions(1)
    expect(store.loading, '读的时候要转圈').toBe(true)
    release([version(1, false)])
    await p
    expect(store.loading, '读完就不该再转圈').toBe(false)
  })

  it('新建失败时列表不变', async () => {
    listMock.mockResolvedValue([version(1, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    createMock.mockRejectedValue(new Error('boom'))
    const ok = await store.createVersion(1, '开头直接给结论', null)
    expect(ok).toBe(false)
    expect(store.versions, '新建失败不该动列表').toHaveLength(1)
  })

  it('启用失败时生效状态不变', async () => {
    listMock.mockResolvedValue([version(1, true), version(2, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    activateMock.mockRejectedValue(new Error('boom'))
    const ok = await store.activate(2)
    expect(ok).toBe(false)
    expect(store.activeVersion?.id, '启用失败不该改生效状态').toBe(1)
    expect(store.versions.filter((v) => v.isActive)).toHaveLength(1)
  })

  /**
   * **列表里没有那一行时，启用它也能生效。**
   *
   * 列表可能还没加载、或那一行属于别人设：只 `map` 的话本地会变成
   * 「一个生效的都没有」，界面显示「暂无生效版本」——
   * **而后端确实有一个生效版本**。
   */
  it('列表里没有那一行时启用它也能生效', async () => {
    listMock.mockResolvedValue([version(1, false)])
    const store = usePromptStore()
    await store.loadVersions(1)
    activateMock.mockResolvedValue({ ...version(2, true) })
    const ok = await store.activate(2)
    expect(ok).toBe(true)
    expect(store.activeVersion?.id).toBe(2)
    expect(store.versions.filter((v) => v.isActive)).toHaveLength(1)
  })

  /**
   * **loadVersions 返回「这个人设」的生效版本。**
   *
   * 返回值的口径是「我这次要的」，与共享状态无关——
   * `await` 之后、页面去读 store 上的字段之前，
   * 另一个页面的请求可能刚好落地，那时 store 上的 `activeVersion` 已经是别人的了。
   */
  it('loadVersions 返回这个人设的生效版本', async () => {
    listMock.mockResolvedValue([version(1, false), version(2, true)])
    const store = usePromptStore()
    const v = await store.loadVersions(1)
    expect(v?.id).toBe(2)
  })
})
