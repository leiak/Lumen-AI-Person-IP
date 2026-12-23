import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'

/**
 * **必须用 `vi.hoisted`**：`vi.mock` 的工厂函数会被 vitest 提升到文件顶部，
 * 而 `import` 语句又比模块体先执行。若把 `vi.fn()` 写在普通 `const` 里，
 * 工厂在模块体执行**之前**就跑到了 → 变量还在 TDZ。
 */
const { api } = vi.hoisted(() => ({
  api: {
    listPublishRecords: vi.fn(),
    upsertPublishRecord: vi.fn(),
    listArticles: vi.fn(),
  },
}))

vi.mock('../../api/publish', () => ({
  listPublishRecords: api.listPublishRecords,
  upsertPublishRecord: api.upsertPublishRecord,
}))

vi.mock('../../api/article', () => ({
  listArticles: api.listArticles,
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

import { usePublishStore } from '../publish'
import type { Article, PublishRecordRow } from '../../types/models'

/** 一条够用的发布记录。 */
function aRecord(over: Partial<PublishRecordRow> = {}): PublishRecordRow {
  return {
    id: 1,
    articleId: 7,
    articleTitle: '标题',
    articleStatus: 'published',
    platform: 'wechat',
    url: 'https://example.com/a',
    publishedAt: '2026-12-20 10:00:00',
    dataCutoffAt: null,
    views: 10,
    likes: 1,
    saves: 2,
    shares: 3,
    fans: 4,
    fetchedAt: '2026-12-20 10:00:01',
    createdAt: '2026-12-20 10:00:00',
    ...over,
  }
}

/** 一篇够用的文章。 */
function anArticle(over: Partial<Article> = {}): Article {
  return {
    id: 7,
    ipId: 3,
    materialId: null,
    promptId: null,
    title: '标题',
    contentMd: '正文',
    variants: null,
    status: 'approved',
    qualityNote: null,
    contentWords: 2,
    simScore: null,
    createdAt: null,
    updatedAt: null,
    ...over,
  }
}

describe('发布 store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    vi.mocked(api.listPublishRecords).mockReset()
    vi.mocked(api.upsertPublishRecord).mockReset()
    vi.mocked(api.listArticles).mockReset()
    api.listPublishRecords.mockResolvedValue([])
    api.listArticles.mockResolvedValue([])
  })

  it('拉到的记录原样进列表', async () => {
    api.listPublishRecords.mockResolvedValue([aRecord(), aRecord({ id: 2 })])
    const store = usePublishStore()

    await store.load(3)

    expect(store.records).toHaveLength(2)
    expect(store.records[0]?.articleTitle).toBe('标题')
  })

  /**
   * **待发布清单只收「已批准」的文章**。
   *
   * **回填接受「已批准」或「已发布」的文章**（后端 `domain/publish_record.rs`）——
   * 清单里混进草稿，用户点回填只会被后端拒掉。
   */
  it('待发布清单只拉已批准的文章', async () => {
    api.listArticles.mockResolvedValue([anArticle()])
    const store = usePublishStore()

    await store.load(3)

    expect(api.listArticles).toHaveBeenCalledWith(3, 'approved')
    expect(store.pending).toHaveLength(1)
  })

  /**
   * **读失败要单独记一笔**：`failed` 为真。
   *
   * **「不知道」不等于「没有」**：界面靠它说「读取失败」，
   * 而不是「还没有发布记录」。
   */
  it('读失败时记下 failed', async () => {
    api.listPublishRecords.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()

    await store.load(3)

    expect(store.failed).toBe(true)
  })

  /**
   * **同一个人设刷新失败时保留旧列表**：清空的话，用户会以为「记录都没了」，
   * 而真相只是这一次刷新失败。
   */
  it('拉失败时保留旧列表', async () => {
    api.listPublishRecords.mockResolvedValue([aRecord()])
    const store = usePublishStore()
    await store.load(3)

    api.listPublishRecords.mockRejectedValue(new Error('boom'))
    await store.load(3)

    expect(store.records).toHaveLength(1)
  })

  /**
   * **回填成功后，那篇要从待发布清单里消失**——
   * 它已经是「已发布」了，还留在清单里会让人以为回填没生效，
   * 还可能再点一次（后端**放行**「已发布」的文章再回填——
   * 那是「改填错的数」的路，不是「重新发一次」）。
   */
  it('回填成功后那篇从待发布清单里消失', async () => {
    api.listArticles.mockResolvedValue([anArticle()])
    api.upsertPublishRecord.mockResolvedValue({
      id: 1,
      articleId: 7,
      platform: 'wechat',
      url: null,
      publishedAt: null,
      views: 0,
      likes: 0,
      saves: 0,
      shares: 0,
      fans: 0,
      fetchedAt: null,
      createdAt: null,
    })
    const store = usePublishStore()
    await store.load(3)

    const ok = await store.backfill({ articleId: 7, platform: 'wechat' })

    expect(ok).toBe(true)
    expect(store.pending.map((a) => a.id)).toEqual([])
  })

  /**
   * **回填失败时不能说成功**：返回 `false`，
   * 界面据此决定弹不弹「已回填」那句提示。
   */
  it('回填失败时返回 false', async () => {
    api.upsertPublishRecord.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()

    const ok = await store.backfill({ articleId: 7, platform: 'wechat' })

    expect(ok).toBe(false)
  })

  /**
   * **清空**：没人选中人设时，界面上不能还留着上一个人设的记录。
   *
   * **先把两样都读进来再清**：空列表清空后还是空列表——
   * 那条断言就恒真了，说不出任何事。
   */
  it('清空之后列表是空的', async () => {
    api.listPublishRecords.mockResolvedValue([aRecord()])
    api.listArticles.mockResolvedValue([anArticle()])
    const store = usePublishStore()
    await store.load(3)
    expect(store.records).toHaveLength(1)
    expect(store.pending).toHaveLength(1)

    store.clear()

    expect(store.records).toEqual([])
    expect(store.pending).toEqual([])
    expect(store.ipId).toBeNull()
  })

  /**
   * **清空也要带走失败提示**：没人选中人设时，界面不该对着一个空列表
   * 挂「读取失败」——那是上一轮读失败留下的。
   *
   * **得先弄出一次失败**：没有失败可清，那两条断言就是恒真的空话。
   */
  it('清空之后失败提示也清掉', async () => {
    api.listPublishRecords.mockRejectedValue(new Error('boom'))
    api.listArticles.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()
    await store.load(3)
    expect(store.failed).toBe(true)
    expect(store.pendingFailed).toBe(true)

    store.clear()

    expect(store.failed).toBe(false)
    expect(store.pendingFailed).toBe(false)
  })

  /**
   * **只有最后一次请求能写列表**。
   *
   * 切人设时连点两次，旧的那次响应后到时会把**上一个人设**的记录写进来——
   * 界面看上去完全正常，只是内容错了。
   */
  it('只有最后一次请求能写列表', async () => {
    let resolveFirst: (v: PublishRecordRow[]) => void = () => {}
    api.listPublishRecords
      .mockImplementationOnce(() => new Promise<PublishRecordRow[]>((r) => { resolveFirst = r }))
      .mockResolvedValue([aRecord({ id: 2 })])
    const store = usePublishStore()

    const first = store.load(3)
    const second = store.load(4)
    await second

    expect(store.records.map((r) => r.id)).toEqual([2])

    resolveFirst([aRecord({ id: 1 })])
    await first

    expect(store.records.map((r) => r.id)).toEqual([2])
    expect(store.loading).toBe(false)
  })

  /**
   * **清空要让在途的请求作废**。
   *
   * 它回来时会把上一个人设的记录**写回刚清空的列表**——
   * 那正是清空要消灭的错位。
   */
  it('清空后在途的请求回来也不会把记录写回来', async () => {
    let resolveFirst: (v: PublishRecordRow[]) => void = () => {}
    api.listPublishRecords.mockImplementationOnce(
      () => new Promise<PublishRecordRow[]>((r) => { resolveFirst = r }),
    )
    const store = usePublishStore()

    const pendingLoad = store.load(3)
    store.clear()

    resolveFirst([aRecord()])
    await pendingLoad

    expect(store.records).toEqual([])
    expect(store.loading).toBe(false)
  })

  /**
   * **换人设后请求失败，也不许留着上一个人设的记录**。
   *
   * 清空要**趁在请求之前**——请求失败时列表不会更新，
   * 旧行会一直赖着（那正是要防的错位）。
   */
  it('换人设后请求失败也不会留着上一个人设的记录', async () => {
    api.listPublishRecords.mockResolvedValue([aRecord()])
    const store = usePublishStore()
    await store.load(3)
    expect(store.records).toHaveLength(1)

    api.listPublishRecords.mockRejectedValue(new Error('boom'))
    await store.load(4)

    expect(store.records).toEqual([])
    expect(store.failed).toBe(true)
  })

  /**
   * **读成功之后 `failed` 要清掉**：上一次失败留下的提示
   * 不能一直挂在那儿，害得用户以为还在失败。
   */
  it('读成功之后 failed 清掉', async () => {
    api.listPublishRecords.mockRejectedValueOnce(new Error('boom'))
    const store = usePublishStore()

    await store.load(3)
    expect(store.failed).toBe(true)

    api.listPublishRecords.mockResolvedValue([aRecord()])
    await store.load(3)

    expect(store.failed).toBe(false)
  })

  /**
   * **回填失败时清单不许动**：回填没成功，那篇就还是「已批准」，
   * 还该留在清单里让人再试一次。
   */
  it('回填失败时待发布清单不动', async () => {
    api.listArticles.mockResolvedValue([anArticle()])
    api.upsertPublishRecord.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()
    await store.load(3)

    const ok = await store.backfill({ articleId: 7, platform: 'wechat' })

    expect(ok).toBe(false)
    expect(store.pending.map((a) => a.id)).toEqual([7])
  })

  /**
   * **重拉失败时，那篇也要从待发布清单里去掉**。
   *
   * 后端回填是在**一个事务**里把文章标成「已发布」的，
   * 重拉成功回来的清单本来就不含它；重拉失败时 `pending` 还是旧的那份——
   * 不滤掉它，用户会以为回填没生效。
   */
  it('重拉失败时待发布清单里那篇仍被去掉', async () => {
    api.listArticles.mockResolvedValue([anArticle()])
    api.upsertPublishRecord.mockResolvedValue({
      id: 1,
      articleId: 7,
      platform: 'wechat',
      url: null,
      publishedAt: null,
      views: 0,
      likes: 0,
      saves: 0,
      shares: 0,
      fans: 0,
      fetchedAt: null,
      createdAt: null,
    })
    const store = usePublishStore()
    await store.load(3)

    // 重拉清单失败：`pending` 还是旧的那份。
    api.listArticles.mockRejectedValue(new Error('boom'))
    const ok = await store.backfill({ articleId: 7, platform: 'wechat' })

    expect(ok).toBe(true)
    expect(store.pending.map((a) => a.id)).toEqual([])
  })

  /**
   * **待发布清单拉失败要说出来**。
   *
   * **「不知道」不等于「没有」**：清单没拉到时，界面若说
   * 「没有待发布的文章」，那是在断言「真的没有」。
   */
  it('待发布清单拉失败时记下 pendingFailed', async () => {
    api.listArticles.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()

    await store.load(3)

    expect(store.pendingFailed).toBe(true)
    // **与发布记录那一份分开**：记录拉成功了，不许把清单的失败也带过去。
    expect(store.failed).toBe(false)
  })

  /**
   * **清单读成功之后 `pendingFailed` 要清掉**。
   */
  it('待发布清单读成功之后 pendingFailed 清掉', async () => {
    api.listArticles.mockRejectedValueOnce(new Error('boom'))
    const store = usePublishStore()

    await store.load(3)
    expect(store.pendingFailed).toBe(true)

    api.listArticles.mockResolvedValue([anArticle()])
    await store.load(3)

    expect(store.pendingFailed).toBe(false)
  })

  /**
   * **换人设时，上一个人设的失败提示要清掉**：
   * 新人设还没读，界面不该挂着旧人设的「读取失败」。
   */
  it('换人设时把上一个人设的失败提示清掉', async () => {
    api.listPublishRecords.mockRejectedValue(new Error('boom'))
    api.listArticles.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()

    await store.load(3)
    expect(store.failed).toBe(true)
    expect(store.pendingFailed).toBe(true)

    // **不 await**：`load` 的函数体在第一个 `await` 之前**同步**执行，
    // 清空标记发生在发请求之前，所以这里直接断言（不用等微任务）。
    const next = store.load(4)
    expect(store.failed).toBe(false)
    expect(store.pendingFailed).toBe(false)

    await next
  })

  /**
   * **读之前 `loaded` 是 `false`**。
   *
   * **「不知道」不等于「没有」**：界面在第一次请求回来之前说
   * 「还没有发布记录」，那是在断言「从来没有过发布记录」。
   * 这个标记就是用来分开那两种情况的。
   */
  it('读之前 loaded 是 false', () => {
    const store = usePublishStore()

    expect(store.loaded).toBe(false)
  })

  /**
   * **读成功之后 `loaded` 是 `true`**：这时界面可以说「还没有发布记录」了——
   * 它确实读完了，读回来的是空的。
   */
  it('读成功之后 loaded 是 true', async () => {
    api.listPublishRecords.mockResolvedValue([])
    api.listArticles.mockResolvedValue([])
    const store = usePublishStore()

    await store.load(3)

    expect(store.loaded).toBe(true)
  })

  /**
   * **读失败之后 `loaded` 也是 `true`**。
   *
   * **失败也算「读过了」**：不置的话，界面会永远说「正在读取…」——
   * 而那一轮早就结束了，只是失败了。
   * 失败时界面该说的是「读取失败，请点「刷新」重试」（`failed` 那一套）。
   */
  it('读失败之后 loaded 也是 true', async () => {
    api.listPublishRecords.mockRejectedValue(new Error('boom'))
    api.listArticles.mockRejectedValue(new Error('boom'))
    const store = usePublishStore()

    await store.load(3)

    expect(store.loaded).toBe(true)
    expect(store.failed).toBe(true)
  })

  /**
   * **`clear()` 之后 `loaded` 回到 `false`**。
   *
   * 清空 = 「没人选中人设」，这时界面回到「还没读」的状态：
   * 说「还没有发布记录」是在断言「从来没有过」——
   * 而真相只是这一次没读。
   */
  it('清空之后 loaded 回到 false', async () => {
    api.listPublishRecords.mockResolvedValue([aRecord()])
    api.listArticles.mockResolvedValue([anArticle()])
    const store = usePublishStore()
    await store.load(3)
    expect(store.loaded).toBe(true)

    store.clear()

    expect(store.loaded).toBe(false)
  })
})
