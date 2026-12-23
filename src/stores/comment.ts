import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { fetchPublicComments, importComments, listComments, tagComments } from '../api/comment'
import { withToast } from '../api/client'
import type { Comment } from '../types/models'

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
  /** 正在导入 / 抓取 / 打标。 */
  const busy = ref(false)
  /** 上一次操作的结果（成功才写；失败由 `withToast` 弹一句原因）。 */
  const lastResult = ref<string | null>(null)
  /**
   * **在途请求的序号**。
   *
   * 连点两次「刷新」时，旧的那次响应后到会把**上一条记录**的评论写进来——
   * 界面看上去完全正常，只是内容错了。只有最后一次请求能写列表。
   */
  let seq = 0

  /**
   * **还没打标的条数**。
   *
   * **口径与后端一致**：三组标签里缺一组的就算没打标
   * （后端 `domain::comment::count_untagged` 是同一个口径）。
   */
  const untaggedCount = computed(
    () => comments.value.filter((c) => !c.sentiment || !c.intent || !c.topic).length,
  )

  /**
   * 读某条发布记录下的评论。
   *
   * **读失败时保留旧列表**：清空的话，用户会以为「评论都没了」，
   * 而真相只是这一次没读到。
   */
  async function load(id: number): Promise<void> {
    recordId.value = id
    const my = ++seq
    loading.value = true
    try {
      const rows = await withToast(listComments(id, 200), '读取评论')
      // **只有最后一次请求能写列表**。
      if (my !== seq) return
      // **读过了**（成功或失败都算）：界面据此说「正在读取…」还是「没有」。
      loaded.value = true
      if (rows) {
        comments.value = rows
        failed.value = false
      } else {
        failed.value = true
      }
    } finally {
      if (my === seq) loading.value = false
    }
  }

  /**
   * 导入粘贴的评论文本。
   *
   * **成功后要重拉列表**：条数与标签都是后端写的，前端不该自己拼。
   */
  async function importText(id: number, text: string): Promise<boolean> {
    busy.value = true
    try {
      const r = await withToast(importComments(id, text), '导入评论')
      if (!r) return false
      lastResult.value = `导入 ${r.imported} 条（重复 ${r.duplicated} 条）`
      await load(id)
      return true
    } finally {
      busy.value = false
    }
  }

  /**
   * 抓一个公开评论页。
   *
   * **跳过条数要说出来**：取不到平台侧 id 的评论**没入库**——
   * 用户若以为「抽到的都存下了」，就会漏掉那几条。
   */
  async function fetchPage(id: number, url: string, selector?: string | null): Promise<boolean> {
    busy.value = true
    try {
      const r = await withToast(fetchPublicComments(id, url, selector ?? null), '抓取评论')
      if (!r) return false
      // **把实际用的选择器说出来**：内置的那几个命中时，
      // 用户就知道「不用自己填选择器也行」——否则他会一直猜。
      lastResult.value = `抓取 ${r.fetched} 条（用 ${r.selector}），新增 ${r.imported} 条，跳过 ${r.skipped} 条`
      await load(id)
      return true
    } finally {
      busy.value = false
    }
  }

  /**
   * 给还没打标的评论批量打标。
   *
   * **失败（含超限）返回 false**：界面据此说「没打上」，
   * 而不是一个假的「打标完成」。
   */
  async function tag(id: number): Promise<boolean> {
    busy.value = true
    try {
      const r = await withToast(tagComments(id), '打标')
      if (!r) return false
      lastResult.value = `打标 ${r.written} 条（还剩 ${r.remaining} 条没打标）`
      await load(id)
      return true
    } finally {
      busy.value = false
    }
  }

  /** 关掉弹窗：清空一切。 */
  function close(): void {
    recordId.value = null
    comments.value = []
    failed.value = false
    loaded.value = false
    lastResult.value = null
    // **让在途的读取作废**：它回来时会通过 `seq` 检查，
    // 把上一条记录的评论写回这个刚清空的列表——正是本条要防的错位。
    seq += 1
    // 序号作废后，在途请求的 `finally` 不会再把 `loading` 收掉
    // → 转圈永远不停。所以这里要自己收掉。
    loading.value = false
  }

  return {
    recordId, comments, loading, failed, loaded, busy, lastResult, untaggedCount,
    load, importText, fetchPage, tag, close,
  }
})
