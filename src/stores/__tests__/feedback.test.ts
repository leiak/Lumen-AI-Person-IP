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

/**
 * 造一条复盘摘要。
 *
 * **`ipId` 是参数**：复盘属于某一个人设，把 `ipId` 硬编码成 1，
 * 那些「归属」相关的代码在测试里就成了死代码。
 */
function digest(id: number, period: string, directives: string, ipId = 1) {
  return {
    id,
    ipId,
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
    // **重读回来的就是新内容**：库里那一行被覆盖了。
    listMock.mockResolvedValueOnce([digest(1, '2026-12-18~2026-12-24', '新指令')])
    buildMock.mockResolvedValue(digest(1, '2026-12-18~2026-12-24', '新指令'))
    const store = useFeedbackStore()
    const ok = await store.build(1, null)
    expect(ok).toBe(true)
    // **重读**：同一个周期重跑是覆盖，库里还是那一行但内容换了。
    expect(listMock).toHaveBeenCalledTimes(1)
    // **重读用的是同一个人设**：读别人的人设就串了。
    expect(listMock).toHaveBeenCalledWith(1)
    // **重读之后 store 里的数据真的换掉了**。
    expect(store.digests).toHaveLength(1)
    expect(store.latestDirectives).toBe('新指令')
  })

  it('复盘失败时返回 false', async () => {
    buildMock.mockRejectedValue(new Error('boom'))
    const store = useFeedbackStore()
    const ok = await store.build(1, null)
    expect(ok).toBe(false)
  })

  /**
   * **换人设立刻清空复盘列表。**
   *
   * 复盘是每个人设各自的空间：甲的复盘赖在乙的列表里，
   * 界面上就是「乙的名下摆着甲的复盘」。
   * 清空必须**趁在请求之前**——请求失败时列表不会更新，旧行会一直赖着。
   */
  it('换人设立刻清空复盘列表', async () => {
    listMock.mockResolvedValue([digest(1, '2026-12-18~2026-12-24', '新指令')])
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.digests).toHaveLength(1)

    // **第二个请求还没回来**，列表就已经空了。
    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const p = store.load(2)
    expect(store.digests, '换人设后旧复盘的行不该还赖着').toEqual([])

    release([digest(2, '2026-12-18~2026-12-24', '别人的指令', 2)])
    await p
    expect(store.digests).toHaveLength(1)
  })

  /**
   * **慢的旧请求回来不覆盖新请求的结果。**
   *
   * 连点两个人设时两个请求都在飞，先发的可能后到。
   * 不看序号的话，界面上的复盘会是**上一次那个人设的**。
   */
  it('慢的旧请求回来不覆盖新请求的结果', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
    const store = useFeedbackStore()
    const p1 = store.load(1)

    listMock.mockResolvedValue([digest(2, '2026-12-18~2026-12-24', '新指令', 2)])
    await store.load(2)
    expect(store.latestDirectives).toBe('新指令')

    // 旧请求这时才回来。
    releaseFirst([digest(1, '2026-12-01~2026-12-07', '老指令')])
    const r1 = await p1
    expect(store.latestDirectives, '旧请求的结果不该覆盖新的').toBe('新指令')
    // **被顶掉的请求返回 null**：不要把 store 上（此刻是别人的）数据当成自己的。
    expect(r1, '被顶掉的请求不该返回别人的数据').toBeNull()
  })

  /**
   * **旧请求先回来时，转圈不能停。**
   *
   * 这条防的是**另一个顺序**：旧请求先回来、新的还在飞。
   * 那时若把 `loading` 收掉，界面上的转圈就消失了，
   * 而请求其实还在跑——用户以为读完了，列表却是空的。
   */
  it('旧请求先回来时 loading 仍是 true', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    let releaseSecond: (v: unknown) => void = () => {}
    listMock
      .mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
      .mockImplementationOnce(() => new Promise((r) => { releaseSecond = r }))
    const store = useFeedbackStore()
    const p1 = store.load(1)
    const p2 = store.load(2)

    // **第一个请求先回来**：第二个还在飞，转圈不能停。
    releaseFirst([digest(1, '2026-12-01~2026-12-07', '老指令')])
    await p1
    expect(store.loading, '还有一个请求在飞就不该停转圈').toBe(true)

    releaseSecond([digest(2, '2026-12-18~2026-12-24', '新指令', 2)])
    await p2
    expect(store.loading, '都回来了才停转圈').toBe(false)
  })

  it('读复盘时 loading 是 true，读完是 false', async () => {
    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const store = useFeedbackStore()
    const p = store.load(1)
    expect(store.loading, '读的时候要转圈').toBe(true)
    release([digest(1, '2026-12-18~2026-12-24', '新指令')])
    await p
    expect(store.loading, '读完就不该再转圈').toBe(false)
  })

  /**
   * **读之前不能说「还没有复盘」。**
   *
   * 第一次请求回来之前，界面只**知道「还没读」**——
   * 说「还没有复盘」是在断言「从来没有过复盘」。
   * （先例：`src/stores/publish.ts` 与 `src/stores/comment.ts` 的 `loaded`。）
   */
  it('读之前 loaded 是 false', () => {
    const store = useFeedbackStore()
    expect(store.loaded, '还没读就不能说「读过了」').toBe(false)
  })

  it('读成功之后 loaded 是 true', async () => {
    listMock.mockResolvedValue([digest(1, '2026-12-18~2026-12-24', '新指令')])
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.loaded, '问过了就该说「读过了」').toBe(true)
  })

  /**
   * **读失败之后也算问过了。**
   *
   * 问过了，只是没拿到答案——那是 `failed` 负责说的话，
   * 不是「还没有复盘」。
   */
  it('读失败之后 loaded 也是 true', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.failed).toBe(true)
    expect(store.loaded, '问过了就是问过了，哪怕没拿到答案').toBe(true)
  })

  /**
   * **被别的请求顶掉之后也算问过了。**
   *
   * 被顶掉的那次读**确实问过了**，只是答案被丢弃了——
   * 「问过了」与「拿到答案了」是两件事。
   */
  it('被别的请求顶掉之后 loaded 也是 true', async () => {
    let releaseFirst: (v: unknown) => void = () => {}
    let releaseSecond: (v: unknown) => void = () => {}
    listMock
      .mockImplementationOnce(() => new Promise((r) => { releaseFirst = r }))
      .mockImplementationOnce(() => new Promise((r) => { releaseSecond = r }))
    const store = useFeedbackStore()
    const p1 = store.load(1)
    // 第二个请求把第一个顶掉了。
    const p2 = store.load(2)

    // **被顶掉的那个先回来**：它的答案被丢弃了，但**问过了**。
    releaseFirst([digest(1, '2026-12-18~2026-12-24', '老指令')])
    await p1
    expect(store.loaded, '被顶掉的那次读也是问过了').toBe(true)

    releaseSecond([digest(2, '2026-12-18~2026-12-24', '新指令', 2)])
    await p2
    expect(store.loaded).toBe(true)
  })

  it('跑复盘时 building 是 true，跑完是 false', async () => {
    let release: (v: unknown) => void = () => {}
    buildMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    listMock.mockResolvedValue([])
    const store = useFeedbackStore()
    const p = store.build(1, null)
    expect(store.building, '跑复盘的时候要转圈').toBe(true)
    release(digest(1, '2026-12-18~2026-12-24', '新指令'))
    await p
    expect(store.building, '跑完就不该再转圈').toBe(false)
  })

  /**
   * **重读期间 `building` 仍要是 true。**
   *
   * 设置页的模板：「生成复盘」那个按钮是
   * `:loading="feedbackStore.building"`——**转圈期间点不动**
   * （naive-ui 的 `loading` 自己就不派发点击），
   * 它**旁边那个周期输入框**才是 `:disabled="feedbackStore.building"`。
   * 重读期间按钮要一直转圈、一直点不动，
   * 不然用户能再点一次，而复盘**每次都要过一次日额度闸门**，
   * 多点一次就是多烧一次额度。
   */
  it('重读期间 building 仍是 true', async () => {
    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    buildMock.mockResolvedValue(digest(1, '2026-12-18~2026-12-24', '新指令'))
    const store = useFeedbackStore()
    const p = store.build(1, null)
    // 等到重读请求真的发出去了。
    await new Promise((r) => setTimeout(r, 0))
    expect(listMock, '重读请求该发出去了').toHaveBeenCalled()
    expect(store.building, '重读期间按钮要一直转圈、一直禁用').toBe(true)

    release([])
    await p
    expect(store.building, '全跑完才停转圈').toBe(false)
  })

  /**
   * **读失败之后再读成功要清掉 failed。**
   *
   * 上一次失败不代表现在还失败——否则界面会一直停在「读取失败」上。
   */
  it('读失败之后再读成功要清掉 failed', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.failed).toBe(true)

    listMock.mockResolvedValue([digest(1, '2026-12-18~2026-12-24', '新指令')])
    await store.load(1)
    expect(store.failed).toBe(false)
    expect(store.digests).toHaveLength(1)
  })

  /**
   * **换人设时 `failed` 要复位。**
   *
   * 上一个人设读失败留下的标记，不能挂到新人设的界面上——
   * 那等于在说「乙读失败了」，而乙**还没读**。
   */
  it('换人设时 failed 复位', async () => {
    listMock.mockRejectedValue(new Error('boom'))
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.failed).toBe(true)

    let release: (v: unknown) => void = () => {}
    listMock.mockImplementationOnce(() => new Promise((r) => { release = r }))
    const p = store.load(2)
    // **新请求还没回来**：这时就不该再挂着上一个人设的失败。
    expect(store.failed, '换人设后不该还挂着上一个人设的失败').toBe(false)

    release([digest(2, '2026-12-18~2026-12-24', '别人的指令', 2)])
    await p
    expect(store.failed).toBe(false)
  })

  /**
   * **load 返回「这个人设」的反馈指令。**
   *
   * 返回值的口径是「我这次要的」，与共享状态无关——
   * `await` 之后、页面去读 store 上的字段之前，
   * 另一个页面的请求可能刚好落地，那时 store 上的指令已经是别人的了。
   */
  it('load 返回这个人设的反馈指令', async () => {
    listMock.mockResolvedValue([digest(1, '2026-12-18~2026-12-24', '新指令')])
    const store = useFeedbackStore()
    const directives = await store.load(1)
    expect(directives).toBe('新指令')
  })

  it('viewedIpId 记着这份列表属于谁', async () => {
    listMock.mockResolvedValue([digest(1, '2026-12-18~2026-12-24', '新指令')])
    const store = useFeedbackStore()
    await store.load(1)
    expect(store.viewedIpId).toBe(1)
  })
})
