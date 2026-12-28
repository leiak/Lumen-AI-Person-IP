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

/**
 * 必须 mock 掉 `api/client`：它在模块顶层 import 了 naive-ui 的
 * `createDiscreteApi`，而本机 vitest 是 `environment: 'node'`（没有 DOM）。
 *
 * **语义要跟真的 `withToast` 一致**：失败时返回 `null`。
 * （早先这里写的是 `async (p) => p`——失败时整个 promise 直接 reject，
 * 于是「读失败」那条路根本走不到，`failed` 无从测起。）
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
    expect(previewMock).toHaveBeenCalledWith(
      expect.objectContaining({ name: '老王' }),
      null,
      null,
    )
  })

  /**
   * **预览要带上生效版本与反馈指令。**
   *
   * 不带的话，用户改了提示词版本，界面上的四段提示词却一点没变——
   * 「版本真的起作用」在界面上就无从验证。
   */
  it('预览带上生效版本与反馈指令', async () => {
    previewMock.mockResolvedValue({ system: 's', constraint: 'c', history: 'h', current: 'c2', full: 'f' })
    const store = useIpStore()
    const version = {
      id: 3,
      ipId: 1,
      version: 'v1',
      body: '开头直接给结论',
      spec: null,
      isActive: true,
      createdAt: null,
    }
    store.setPromptContext(version, '多用反例')
    await store.refreshPreview()
    expect(previewMock).toHaveBeenCalledWith(
      expect.anything(),
      '多用反例',
      version,
    )
  })

  /**
   * **生效版本是只读的，写不进去。**
   *
   * `activeVersion` 与 `latestDirectives` 是 computed：
   * 改它们只能走 `setPromptContext()`。页面若能直接赋值，
   * 「两个一起设」的约定就被绕过了。
   */
  it('生效版本是只读的，写不进去', () => {
    const store = useIpStore()
    store.setPromptContext(
      {
        id: 1,
        ipId: 1,
        version: 'v1',
        body: '开头直接给结论',
        spec: null,
        isActive: true,
        createdAt: null,
      },
      '多用反例',
    )
    // **写不进去**：Pinia 把 computed 暴露成 getter，
    // 赋值被 Vue 的 reactive 层拒掉（dev 下会有一条警告）。
    try {
      ;(store as unknown as { activeVersion: unknown }).activeVersion = { id: 999 }
    } catch {
      // **兜底**：按现在这一层（Vue 3.5 的 getter-only computed 带
      // `__v_isReadonly = true`）**赋值不会抛异常**——
      // 写入走 reactive 的 set trap，dev 下 warn 一条就 `return true`，
      // 赋值被**静默丢弃**（实测：`threw = NO`，值没变）。
      // 这个 catch 只是**防将来哪一层改成抛异常**。
    }
    expect(store.activeVersion?.id).toBe(1)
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

  /**
   * **两个质检可配项要原样发给后端。**
   *
   * `endingMarkers` 与 `bannedWholeWord` 是 S4 新加的字段：
   * 前端如果漏发，后端反序列化会缺字段报错；
   * 更糟的是「漏发了但后端给了默认值」——用户在界面上开的开关被悄悄丢掉，
   * 质检还按默认判，界面却显示「已开启」。
   */
  it('保存时两个质检可配项原样发给后端', async () => {
    saveMock.mockResolvedValue({
      id: 8,
      name: '老王',
      endingMarkers: '欢迎留言',
      bannedWholeWord: true,
    })
    listMock.mockResolvedValue([])
    const store = useIpStore()
    store.draft.endingMarkers = '欢迎留言'
    store.draft.bannedWholeWord = true
    await store.save()
    expect(saveMock).toHaveBeenCalledWith(
      expect.objectContaining({ endingMarkers: '欢迎留言', bannedWholeWord: true }),
    )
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
    // `endingMarkers` 也要逐个覆盖：它若被人从 OPTIONAL_FIELDS 里删掉，
    // 行为会从「空串 → null」变成「空串 → 空串」，
    // 而后端的 opt() 会把空串也归一成 NULL —— **连运行期都不炸**，
    // 只是语义错了：前端把「没填」发成空串，读回来却是 NULL，
    // 中间那一步没人说得清。这种「不炸但语义错了」最需要护栏。
    store.setField('endingMarkers', '')
    expect(store.draft.endingMarkers, 'endingMarkers 是可空字段，空串应存成 null').toBeNull()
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

  /**
   * **ensureSelected：已有合法选中就什么都不做。**
   *
   * 早先两个页面都在 `onMounted` 里无条件 `select(ips[0].id)`——
   * `ips` 按 id 升序排，`ips[0]` 是**最早建**的那个人设。于是用户刚建好
   * 第 2 个人设、再打开别的页面，人设却被打回第 1 个，采集也跟着落到
   * 第 1 个人设名下，而没保存的草稿被冲掉。
   *
   * 所以这条钉住「**不重选**」：连请求都不该发。
   */
  it('ensureSelected：当前选中的人设还在时，什么都不做', async () => {
    listMock.mockResolvedValue([{ id: 1, name: '甲' }, { id: 2, name: '乙' }])
    getMock.mockResolvedValue({ id: 2, name: '乙' })
    const store = useIpStore()
    await store.loadIps()
    await store.select(2)
    getMock.mockClear()
    await store.ensureSelected()
    expect(getMock, '已有合法选中就不该再发请求').not.toHaveBeenCalled()
    expect(store.currentId).toBe(2)
  })

  /**
   * **ensureSelected：一个都没选时挑第一个。**
   *
   * 全新安装时 `currentId` 是 null——这时**必须**有个人设被选中，
   * 否则素材库页的采集与录入全是「点了没反应」。
   */
  it('ensureSelected：一个都没选时选中第一个', async () => {
    listMock.mockResolvedValue([{ id: 1, name: '甲' }, { id: 2, name: '乙' }])
    getMock.mockResolvedValue({ id: 1, name: '甲' })
    const store = useIpStore()
    await store.loadIps()
    expect(store.currentId).toBeNull()
    await store.ensureSelected()
    expect(store.currentId).toBe(1)
    expect(store.draft.name).toBe('甲')
  })

  /**
   * **ensureSelected：选中的那个人设已经不在了（被删）时挑第一个。**
   *
   * `currentId` 指向一个 `ips` 里没有的 id → 那是个**失效的选中**：
   * 界面看着「选中了某人」，实际那个人的数据早就没了。
   * 这时必须重选，否则素材页会一直拿一个不存在的 id 去请求。
   */
  it('ensureSelected：选中的已不存在时选中第一个', async () => {
    listMock.mockResolvedValue([{ id: 1, name: '甲' }, { id: 2, name: '乙' }])
    getMock.mockResolvedValue({ id: 1, name: '甲' })
    const store = useIpStore()
    await store.loadIps()
    store.currentId = 99
    await store.ensureSelected()
    expect(store.currentId).toBe(1)
    expect(getMock).toHaveBeenCalledWith(1)
  })

  /**
   * **新建中的草稿不能被 `ensureSelected()` 冲掉。**
   *
   * 「新建」时 `currentId` 是 null，而「从未选中过」也是 null——
   * 光看 `currentId` 分不出两者。若把 null 一律当成「一个都没选过」，
   * 用户点「新建」→ 敲名字 → 切去别的页面 → 再回来时草稿就没了。
   */
  it('ensureSelected：新建中的草稿不会被冲掉', async () => {
    listMock.mockResolvedValue([{ id: 1, name: '甲' }, { id: 2, name: '乙' }])
    getMock.mockResolvedValue({ id: 1, name: '甲' })
    const store = useIpStore()
    await store.loadIps()
    store.createNew()
    store.draft.name = '新名字'
    getMock.mockClear()
    await store.ensureSelected()
    expect(store.draft.name, '新建中的草稿不能被冲掉').toBe('新名字')
    expect(store.currentId, '新建中不该去选别人').toBeNull()
    expect(getMock, '新建中不该发「读人设」请求').not.toHaveBeenCalled()
  })

  /**
   * **`view()` 只改「在看谁」，不动「在编辑谁」。**
   *
   * 素材库页换人设的语义是「我要**看**这个人设的素材」，
   * 跟人设配置页正在编辑的那份草稿**没有关系**。
   * 早先两边共用 `select()`——而 `select()` 的语义是「我要**编辑**它」，
   * 于是在素材库页换个人设，人设配置页里**没保存的草稿**就被冲掉了，
   * 而素材库页的空状态文案还在教用户「去上面选个人设」。
   *
   * 「在看谁」（`currentId`）与「在编辑谁」（`draft`）必须是**两个量**。
   * 这条钉住 `view()` 是**纯本地**操作：不发请求、不排预览。
   */
  it('view() 只改「在看谁」，不动「在编辑谁」', async () => {
    previewMock.mockResolvedValue({ system: 's', constraint: 'c', history: 'h', current: 'c2', full: 'f' })
    getMock.mockResolvedValueOnce({ id: 1, name: '甲' })
    const store = useIpStore()
    await store.select(1)
    expect(store.draft.id).toBe(1)
    // 把 select 自己排的那次预览放掉，之后只盯着 view 有没有再排
    await vi.advanceTimersByTimeAsync(300)
    getMock.mockClear()
    previewMock.mockClear()
    // **之后任何一次「读人设」都会把草稿换成乙**：这样 `view()` 若误用
    // `select()`，草稿被换掉这件事就能被下面的断言逮住。
    getMock.mockResolvedValue({ id: 2, name: '乙' })

    store.view(2)
    // **必须等一等再断言**：`view()` 若误用 `select()`，
    // 草稿要等到那个「读人设」请求 resolve 之后才会被换掉——
    // 同步断言会「空过」，这条用例就等于没守任何东西。
    await vi.advanceTimersByTimeAsync(0)

    expect(store.currentId, '「在看谁」应该换了').toBe(2)
    expect(store.draft.id, '「在编辑谁」不该被改').toBe(1)
    expect(store.draft.name).toBe('甲')
    expect(getMock, 'view 是纯本地操作，不该发请求').not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(300)
    expect(previewMock, 'view 不该排预览').not.toHaveBeenCalled()
  })

  /**
   * **`createNew()` 之后 `view()` 不能动那份草稿、也不能清掉「新建中」的标记。**
   *
   * 「新建中」时 `currentId` 是 null，用户正拿着一份**没保存**的草稿。
   * 素材库页换个人设若顺手把标记清了（或把草稿换掉），
   * 用户敲了一半的新人设就没了，而且**没有任何报错**。
   */
  it('createNew() 之后 view() 不动草稿、也不清掉「新建中」的标记', async () => {
    const store = useIpStore()
    store.createNew()
    store.draft.name = '新名字'
    expect(store.isDraftingNew).toBe(true)

    store.view(1)
    await vi.advanceTimersByTimeAsync(0)

    expect(store.draft.name, '新建中的草稿不能被 view 动掉').toBe('新名字')
    expect(store.isDraftingNew, '「新建中」的标记不能被 view 清掉').toBe(true)
    expect(store.currentId, 'view 只改「在看谁」').toBe(1)
  })

  /**
   * **读人设列表失败要单独记一笔**：`failed` 为真。
   *
   * **「不知道」不等于「没有」**：读失败时列表可能一条都没读到，
   * 界面若还说「还没有人设」，那是在断言「从来没有过人设」。
   * 做法与 `src/stores/task.ts` 的 `failed` 同一口径。
   */
  it('读人设列表失败时 failed 是 true', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = useIpStore()

    await store.loadIps()

    expect(store.failed).toBe(true)
    expect(store.ips).toEqual([])
  })

  /**
   * **读成功之后 `failed` 要清掉**：上一次失败不代表现在还失败。
   */
  it('读成功之后 failed 清掉', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = useIpStore()
    await store.loadIps()
    expect(store.failed).toBe(true)

    listMock.mockResolvedValue([{ id: 1, name: '甲' }])
    await store.loadIps()

    expect(store.failed).toBe(false)
    expect(store.ips).toHaveLength(1)
  })
})
