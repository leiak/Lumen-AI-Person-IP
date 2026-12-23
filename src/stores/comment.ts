import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { fetchPublicComments, importComments, listComments, tagComments } from '../api/comment'
import { withToast } from '../api/client'
import type { Comment } from '../types/models'

/**
 * 一次读多少条评论。
 *
 * **与后端 `domain::comment::DEFAULT_LIMIT` 一致**。
 */
const COMMENT_LIMIT = 200

export const useCommentStore = defineStore('comment', () => {
  /** 当前打开的那条发布记录 id（`null` = 弹窗关着）。 */
  const recordId = ref<number | null>(null)
  /** 这条记录下的评论。 */
  const comments = ref<Comment[]>([])
  /** 正在读。 */
  const loading = ref(false)
  /**
   * **上一次读取失败**。
   *
   * **「不知道」不等于「没有」**：读失败时界面若说「还没有评论」，
   * 那是在断言「从来没有过评论」。
   * 做法与 `src/stores/publish.ts` 的 `failed` 同一口径。
   */
  const failed = ref(false)
  /**
   * **已经完整跑过一次读取**（成功或失败都算）。
   *
   * **用来区分「还没读」与「读了是空的」**：
   * 界面在第一次请求回来之前说「还没有评论」，
   * 那是在断言「从来没有过评论」。
   */
  const loaded = ref(false)
  /**
   * **正在导入 / 抓取 / 打标**。
   *
   * **由 `busyCount` 推出**：`busy` 是布尔，但**开关是 `busyCount`**——
   * 两个写并发时，先结束的那个**不许**把另一个的转圈关掉。
   */
  const busy = ref(false)
  /** 上一次操作的结果（成功才写；失败由 `withToast` 弹一句原因）。 */
  const lastResult = ref<string | null>(null)
  /**
   * **在途的写操作数**（**不是布尔**）。
   *
   * 两个写并发时，先结束的那个**不许**把另一个的转圈关掉——
   * 关早了用户能再点一次「打标」→ 多吃一次当日模型调用额度。
   */
  let busyCount = 0
  /**
   * **在途请求的序号**。
   *
   * 连点两次「刷新」时，旧的那次响应后到会把**上一条记录**的评论写进来——
   * 界面看上去完全正常，只是内容错了。只有最后一次请求能写列表。
   */
  let commentsSeq = 0

  /**
   * **还没打标的条数**。
   *
   * **口径与后端一致**：三组标签里缺一组的就算没打标
   * （后端 `domain::comment::count_untagged` 是同一个口径）。
   *
   * **只数已加载的这一页**：后端的 `count_untagged` 数的是全量，
   * 评论超过一页时两者可能对不上。
   */
  const untaggedCount = computed(
    () => comments.value.filter((c) => !c.sentiment || !c.intent || !c.topic).length,
  )

  /**
   * **「还剩几条」这个数准不准**。
   *
   * **只数了已加载的这一页**（`COMMENT_LIMIT` 条）。本页没装满 ⇒
   * 这一页就是全部 ⇒ 数是准的；装满了 ⇒ 后面可能还有 ⇒ 数只是本页的。
   *
   * **为什么页面需要这个**：评论超过一页时，
   * 「还剩 0 条」不等于「没有要打标的」——那会让按钮**永久灰死**，
   * 后面那批评论永远打不上标。
   */
  const untaggedExact = computed(() => comments.value.length < COMMENT_LIMIT)

  /**
   * 读某条发布记录下的评论。
   *
   * **读失败时保留旧列表**：清空的话，用户会以为「评论都没了」，
   * 而真相只是这一次没读到。
   *
   * **`recordId` 只由 `load` 设成某条记录**（`close()` 把它置回 `null`）——
   * 写操作（导入 / 抓取 / 打标）都拿它当「用户此刻还在看的那条记录」来比对，
   * 迟到的写操作不许把它抢走。
   */
  async function load(id: number): Promise<void> {
    // **换记录就清空列表**：清空要**趁在请求之前**——
    // 请求失败时列表不会更新，旧行会一直赖着（那正是要防的错位）。
    // （先例：`src/stores/publish.ts` 的 `load`）
    // **同一条记录重复加载不清**：那是刷新失败要保留旧列表的那种情况。
    //
    // **`lastResult` 不清**：写操作是**先写 `lastResult`、再 `await load(id)`**，
    // 首次操作时 `recordId` 还是 `null` → 会走这一段 → 清了它，
    // 刚写的结果文案当场就被抹掉。
    if (recordId.value !== id) {
      comments.value = []
      failed.value = false
      loaded.value = false
    }
    recordId.value = id
    const seq = ++commentsSeq
    loading.value = true
    try {
      const rows = await withToast(listComments(id, COMMENT_LIMIT), '读取评论')
      // **只有最后一次请求能写列表**。
      if (seq !== commentsSeq) return
      // **读过了**（成功或失败都算）：界面据此说「正在读取…」还是「没有」。
      loaded.value = true
      if (rows) {
        comments.value = rows
        failed.value = false
      } else {
        failed.value = true
      }
    } finally {
      if (seq === commentsSeq) loading.value = false
    }
  }

  /**
   * 导入粘贴的评论文本。
   *
   * **成功后要重拉列表**：条数与标签都是后端写的，前端不该自己拼。
   *
   * **返回 `false` 有两种含义**：操作失败，或**结果已经过时**
   * （用户已经不看这条记录了）——两种都不该让界面改动作。
   */
  async function importText(id: number, text: string): Promise<boolean> {
    busyCount += 1
    busy.value = busyCount > 0
    try {
      const r = await withToast(importComments(id, text), '导入评论')
      if (!r) return false
      // **只给「用户此刻还在看的那条记录」报结果并重拉**：
      // 迟到的写操作若把**别的记录**的评论摆到当前标题下，
      // 界面看上去完全正常，只是内容错了。
      //
      // **门要卡在写 `lastResult` 之前**：结果文案同样属于某一条记录，
      // 挂在别的记录下也是错的。
      //
      // **门卡在发请求之后**：请求发出去了才知道结果过时。
      //
      // **门挡住时返回 `false`**：后端那步其实成功了，但界面上什么都没变
      // （没重拉、没文案）→ 对界面而言「这次操作没生效」。
      if (recordId.value !== id) return false
      lastResult.value = `导入 ${r.imported} 条（重复 ${r.duplicated} 条）`
      await load(id)
      return true
    } finally {
      busyCount -= 1
      busy.value = busyCount > 0
    }
  }

  /**
   * 抓一个公开评论页。
   *
   * **跳过条数要说出来**：取不到平台侧 id 的评论**没入库**——
   * 用户若以为「抽到的都存下了」，就会漏掉那几条。
   *
   * **返回 `false` 有两种含义**：操作失败，或**结果已经过时**
   * （用户已经不看这条记录了）——两种都不该让界面改动作。
   */
  async function fetchPage(id: number, url: string, selector?: string | null): Promise<boolean> {
    busyCount += 1
    busy.value = busyCount > 0
    try {
      const r = await withToast(fetchPublicComments(id, url, selector ?? null), '抓取评论')
      if (!r) return false
      // **只给「用户此刻还在看的那条记录」报结果并重拉**：
      // 迟到的写操作若把**别的记录**的评论摆到当前标题下，
      // 界面看上去完全正常，只是内容错了。
      //
      // **门要卡在写 `lastResult` 之前**：结果文案同样属于某一条记录，
      // 挂在别的记录下也是错的。
      //
      // **门卡在发请求之后**：请求发出去了才知道结果过时。
      //
      // **门挡住时返回 `false`**：后端那步其实成功了，但界面上什么都没变
      // （没重拉、没文案）→ 对界面而言「这次操作没生效」。
      if (recordId.value !== id) return false
      // **把实际用的选择器说出来**：内置的那几个命中时，
      // 用户就知道「不用自己填选择器也行」——否则他会一直猜。
      lastResult.value = `抓取 ${r.fetched} 条（用 ${r.selector}），新增 ${r.imported} 条，跳过 ${r.skipped} 条`
      await load(id)
      return true
    } finally {
      busyCount -= 1
      busy.value = busyCount > 0
    }
  }

  /**
   * 给还没打标的评论批量打标。
   *
   * **失败（含超限）返回 false**：界面据此说「没打上」，
   * 而不是一个假的「打标完成」。
   *
   * **返回 `false` 有两种含义**：操作失败，或**结果已经过时**
   * （用户已经不看这条记录了）——两种都不该让界面改动作。
   */
  async function tag(id: number): Promise<boolean> {
    busyCount += 1
    busy.value = busyCount > 0
    try {
      const r = await withToast(tagComments(id), '打标')
      if (!r) return false
      // **只给「用户此刻还在看的那条记录」报结果并重拉**：
      // 迟到的写操作若把**别的记录**的评论摆到当前标题下，
      // 界面看上去完全正常，只是内容错了。
      //
      // **门要卡在写 `lastResult` 之前**：结果文案同样属于某一条记录，
      // 挂在别的记录下也是错的。
      //
      // **门卡在发请求之后**：请求发出去了才知道结果过时。
      //
      // **门挡住时返回 `false`**：后端那步其实成功了，但界面上什么都没变
      // （没重拉、没文案）→ 对界面而言「这次操作没生效」。
      if (recordId.value !== id) return false
      // **「还剩」这两个字要标口径**：这个数是**后端的全库口径**
      // （`count_untagged` 统计这条记录的**全部**评论），
      // 而按钮上的「还剩 N 条」是**本页**口径——评论超过一页时两个数**不相等**。
      // 不标口径，屏幕上会同时挂着两个说法不同的「还剩 N 条」。
      lastResult.value = `打标 ${r.written} 条（还剩 ${r.remaining} 条没打标，全库）`
      await load(id)
      return true
    } finally {
      busyCount -= 1
      busy.value = busyCount > 0
    }
  }

  /**
   * 关掉弹窗：清空界面上的东西。
   *
   * **`busy` 不清**：在途的写还没结束，清了会让用户再点一次。
   * **`busyCount` 更不能清零**：在途的写结束时还会 `-= 1`——
   * 计数会变成负数，下一次写的转圈就提前关掉了（那正是计数器要防的错）。
   */
  function close(): void {
    recordId.value = null
    comments.value = []
    failed.value = false
    loaded.value = false
    lastResult.value = null
    // **让在途的读取作废**：它回来时会通过 `seq` 检查，
    // 把上一条记录的评论写回这个刚清空的列表——正是本条要防的错位。
    commentsSeq += 1
    // 序号作废后，在途请求的 `finally` 不会再把 `loading` 收掉
    // → 转圈永远不停。所以这里要自己收掉。
    loading.value = false
  }

  return {
    recordId, comments, loading, failed, loaded, busy, lastResult, untaggedCount, untaggedExact,
    load, importText, fetchPage, tag, close,
  }
})
