import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

/**
 * **必须用 `vi.hoisted`**：`vi.mock` 的工厂函数会被 vitest 提升到文件顶部，
 * 而 `import` 语句又比模块体先执行。若把 `vi.fn()` 写在普通 `const` 里，
 * 工厂在模块体执行**之前**就跑到了 → 变量还在 TDZ。
 */
const { api } = vi.hoisted(() => ({
  api: {
    listComments: vi.fn(),
    importComments: vi.fn(),
    fetchPublicComments: vi.fn(),
    tagComments: vi.fn(),
  },
}))

vi.mock('../../api/comment', () => ({
  listComments: api.listComments,
  importComments: api.importComments,
  fetchPublicComments: api.fetchPublicComments,
  tagComments: api.tagComments,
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
  toastError: vi.fn(),
}))

import { useCommentStore } from '../comment'
import type { Comment } from '../../types/models'

/** 一条够用的评论。 */
function aComment(over: Partial<Comment> = {}): Comment {
  return {
    id: 1,
    recordId: 7,
    externalId: null,
    content: '写得好',
    sentiment: null,
    intent: null,
    topic: null,
    createdAt: '2026-12-20 10:00:00',
    ...over,
  }
}

describe('评论 store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.mocked(api.listComments).mockReset()
    vi.mocked(api.importComments).mockReset()
    vi.mocked(api.fetchPublicComments).mockReset()
    vi.mocked(api.tagComments).mockReset()
    api.listComments.mockResolvedValue([])
    api.importComments.mockResolvedValue({ parsed: 1, imported: 1, duplicated: 0 })
    api.fetchPublicComments.mockResolvedValue({
      fetched: 1,
      imported: 1,
      skipped: 0,
      selector: '.comment',
    })
    api.tagComments.mockResolvedValue({ tagged: 1, written: 1, remaining: 0 })
  })

  it('拉到的评论原样进列表', async () => {
    api.listComments.mockResolvedValue([aComment(), aComment({ id: 2 })])
    const store = useCommentStore()

    await store.load(7)

    expect(store.comments).toHaveLength(2)
    expect(store.comments[0]?.content).toBe('写得好')
    expect(api.listComments).toHaveBeenCalledWith(7, 200)
  })

  /**
   * **读失败要单独记一笔**：`failed` 为真。
   *
   * **「不知道」不等于「没有」**：界面靠它说「读取失败」，
   * 而不是「还没有评论」。
   */
  it('读失败时记下 failed', async () => {
    api.listComments.mockRejectedValue(new Error('boom'))
    const store = useCommentStore()

    await store.load(7)

    expect(store.failed).toBe(true)
    expect(store.loaded).toBe(true)
  })

  /**
   * **读失败时保留旧列表**。
   *
   * 清空的话，用户会以为「评论都没了」，而真相只是这一次没读到。
   */
  it('读失败时保留旧列表', async () => {
    api.listComments.mockResolvedValue([aComment()])
    const store = useCommentStore()
    await store.load(7)

    api.listComments.mockRejectedValue(new Error('boom'))
    await store.load(7)

    expect(store.comments).toHaveLength(1)
    expect(store.failed).toBe(true)
  })

  /**
   * **连点两次刷新时，旧的那次响应不许写列表**。
   *
   * 旧响应后到，会把**上一条记录**的评论写进来——
   * 界面看上去完全正常，只是内容错了。
   */
  it('后到的旧请求不写列表', async () => {
    const store = useCommentStore()
    let resolveFirst: (rows: Comment[]) => void = () => {}
    api.listComments
      .mockImplementationOnce(
        () =>
          new Promise<Comment[]>((res) => {
            resolveFirst = res
          }),
      )
      .mockResolvedValueOnce([aComment({ id: 9 })])

    // **两次读取同时在途**：先发的那个后回来。
    const first = store.load(7)
    const second = store.load(8)
    await second
    resolveFirst([aComment({ id: 1 })])
    await first

    expect(store.comments.map((c) => c.id)).toEqual([9])
  })

  /**
   * **换记录时清空旧列表**。
   *
   * 清空要**趁在请求之前**：请求失败时列表不会被写入，
   * 旧行会一直赖着——那正是要防的错位
   * （上一条记录的评论挂在这一条的标题下）。
   *
   * **上一条的失败标记也不能带过来**：换记录后界面还在读，
   * 若还拿着上一条的「读取失败」，界面就会说错话。
   */
  it('换记录时清空旧列表', async () => {
    api.listComments.mockResolvedValue([aComment()])
    const store = useCommentStore()
    await store.load(7)
    expect(store.comments).toHaveLength(1)

    // **同一条记录读失败**：失败标记留在 store 里，
    // 旧列表还在（刷新失败要保留旧列表）。
    api.listComments.mockRejectedValue(new Error('boom'))
    await store.load(7)
    expect(store.failed).toBe(true)
    expect(store.comments).toHaveLength(1)

    // **换到另一条记录**：请求还在飞，状态已经是新记录的了。
    let resolveSecond: (rows: Comment[]) => void = () => {}
    api.listComments.mockImplementationOnce(
      () =>
        new Promise<Comment[]>((res) => {
          resolveSecond = res
        }),
    )
    const p = store.load(8)
    expect(store.comments).toHaveLength(0)
    expect(store.failed).toBe(false)
    expect(store.loaded).toBe(false)
    resolveSecond([])
    await p
  })

  /**
   * **导入成功后要重拉列表**：条数是后端写的，前端不该自己拼。
   */
  it('导入成功后重拉列表', async () => {
    api.listComments.mockResolvedValue([aComment()])
    const store = useCommentStore()

    const ok = await store.importText(7, '写得好')

    expect(ok).toBe(true)
    expect(api.importComments).toHaveBeenCalledWith(7, '写得好')
    expect(api.listComments).toHaveBeenCalledTimes(1)
    expect(store.comments).toHaveLength(1)
    expect(store.lastResult).toContain('1')
  })

  /**
   * **导入失败返回 false**，而且**不重拉**——
   * 重拉会把「上一次的内容」当成「这次的结果」显示一遍。
   */
  it('导入失败时返回 false 且不重拉', async () => {
    api.importComments.mockRejectedValue(new Error('boom'))
    const store = useCommentStore()

    const ok = await store.importText(7, '写得好')

    expect(ok).toBe(false)
    expect(api.listComments).not.toHaveBeenCalled()
    expect(store.busy).toBe(false)
  })

  /**
   * **抓取成功后重拉列表**，并且**跳过条数要说出来**。
   *
   * 取不到平台侧 id 的评论**没入库**——用户若以为「抽到的都存下了」，
   * 就会漏掉那几条。
   */
  it('抓取成功后重拉列表并报出跳过条数', async () => {
    api.fetchPublicComments.mockResolvedValue({
      fetched: 5,
      imported: 3,
      skipped: 2,
      selector: '.comment',
    })
    api.listComments.mockResolvedValue([aComment()])
    const store = useCommentStore()

    const ok = await store.fetchPage(7, 'https://example.com/a', null)

    expect(ok).toBe(true)
    expect(api.fetchPublicComments).toHaveBeenCalledWith(7, 'https://example.com/a', null)
    expect(api.listComments).toHaveBeenCalledTimes(1)
    expect(api.listComments).toHaveBeenCalledWith(7, 200)
    expect(store.comments).toHaveLength(1)
    expect(store.lastResult).toContain('跳过 2 条')
  })

  /**
   * **抓取失败返回 false**，而且**不重拉**。
   *
   * 失败时若去 `await load(id)`，界面会把「上一次的内容」
   * 当成「这次的结果」显示一遍——那是在断言「抓到了」，
   * 而真相是这一次没抓到。
   */
  it('抓取失败时返回 false 且不重拉', async () => {
    api.fetchPublicComments.mockRejectedValue(new Error('boom'))
    const store = useCommentStore()

    const ok = await store.fetchPage(7, 'https://example.com/a', null)

    expect(ok).toBe(false)
    expect(api.listComments).not.toHaveBeenCalled()
    expect(store.busy).toBe(false)
  })

  /**
   * **打标成功后重拉列表**——标签是后端写进库的，
   * 前端不重拉的话，界面上还是那几条没标签的评论。
   */
  it('打标成功后重拉列表', async () => {
    api.tagComments.mockResolvedValue({ tagged: 3, written: 3, remaining: 0 })
    const store = useCommentStore()

    const ok = await store.tag(7)

    expect(ok).toBe(true)
    expect(api.tagComments).toHaveBeenCalledWith(7)
    expect(api.listComments).toHaveBeenCalledTimes(1)
    expect(store.lastResult).toContain('打标 3 条')
  })

  /**
   * **打标失败返回 false**（超限也走这条路）。
   *
   * 界面据此说「没打上」，而不是一个假的「打标完成」。
   */
  it('打标失败时返回 false', async () => {
    api.tagComments.mockRejectedValue(new Error('今日模型调用次数已达上限'))
    const store = useCommentStore()

    const ok = await store.tag(7)

    expect(ok).toBe(false)
    expect(store.busy).toBe(false)
  })

  /**
   * **还没打标的条数数得准**：三组标签里缺一组的就算没打标。
   */
  it('还没打标的条数数得准', async () => {
    api.listComments.mockResolvedValue([
      aComment({ id: 1, sentiment: 'positive', intent: '无', topic: '干货' }),
      aComment({ id: 2, sentiment: 'positive', intent: null, topic: null }),
      aComment({ id: 3, sentiment: null, intent: null, topic: null }),
    ])
    const store = useCommentStore()

    await store.load(7)

    expect(store.untaggedCount).toBe(2)
  })

  /**
   * **关掉时清空**：不然下次打开会先闪出上一个人设的评论。
   */
  it('关掉时清空列表', async () => {
    api.listComments.mockResolvedValue([aComment()])
    const store = useCommentStore()
    await store.load(7)

    // **做一次成功的操作**：`lastResult` 才有东西可清。
    await store.importText(7, '写得好')
    expect(store.lastResult).not.toBeNull()

    // **同一条记录读失败**：失败标记留在 store 里。
    api.listComments.mockRejectedValue(new Error('boom'))
    await store.load(7)
    expect(store.failed).toBe(true)

    store.close()

    expect(store.comments).toHaveLength(0)
    expect(store.recordId).toBeNull()
    expect(store.loaded).toBe(false)
    expect(store.failed).toBe(false)
    expect(store.lastResult).toBeNull()
  })
})
