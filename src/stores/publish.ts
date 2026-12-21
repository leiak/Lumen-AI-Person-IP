import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { listArticles } from '../api/article'
import { listPublishRecords, upsertPublishRecord } from '../api/publish'
import { withToast } from '../api/client'
import type { Article, PublishRecordInput, PublishRecordRow } from '../types/models'

export const usePublishStore = defineStore('publish', () => {
  /** 当前人设 id（发布页切人设时改它）。 */
  const ipId = ref<number | null>(null)
  /** 发布记录（连着文章）。 */
  const records = ref<PublishRecordRow[]>([])
  /** 待发布清单：状态是「已批准」的文章。 */
  const pending = ref<Article[]>([])
  /** 正在拉。 */
  const loading = ref(false)
  /**
   * **上一次读取失败**。
   *
   * **「不知道」不等于「没有」**：读失败时列表可能一条都没读到，
   * 界面若还说「还没有发布记录」，就是在断言「从来没有过发布记录」。
   * 做法与 `src/stores/task.ts` 的 `failed` 同一口径。
   */
  const failed = ref(false)

  /**
   * **在途请求的序号**。
   *
   * 切人设时连点两次，旧的那次响应后到时会把**上一个人设**的记录写进来——
   * 界面看上去完全正常，只是内容错了。只有最后一次请求能写列表。
   */
  let recordsSeq = 0

  /** 界面上要显示的发布记录。 */
  const visibleRecords = computed(() => records.value)

  /**
   * 拉发布记录与待发布清单。
   *
   * **两个请求并发发**：它们互不依赖（一个是记录、一个是文章），
   * 串行发会让用户多等一倍时间。
   *
   * **拉失败时保留旧列表**：清空的话，用户会以为「记录都没了」，
   * 而真相只是这一次刷新失败。
   */
  async function load(id: number): Promise<void> {
    ipId.value = id
    const seq = ++recordsSeq
    loading.value = true
    try {
      const [recs, arts] = await Promise.all([
        withToast(listPublishRecords(id), '读取发布记录'),
        withToast(listArticles(id, 'approved'), '读取待发布清单'),
      ])
      // **只有最后一次请求能写列表**。
      if (seq !== recordsSeq) return
      if (recs) {
        records.value = recs
        failed.value = false
      } else {
        failed.value = true
      }
      if (arts) pending.value = arts
    } finally {
      // 只有最后一次请求结束时才把 `loading` 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === recordsSeq) loading.value = false
    }
  }

  /**
   * 回填发布数据。
   *
   * **成功之后要重拉列表**：回填会把文章标成「已发布」，
   * 待发布清单里那一条要消失；记录列表里的数值也是后端写的
   * （`fetched_at` 之类），前端不该自己拼。
   */
  async function backfill(input: PublishRecordInput): Promise<boolean> {
    const rec = await withToast(upsertPublishRecord(input), '回填发布数据')
    if (!rec) return false
    const id = ipId.value
    if (id != null) await load(id)
    // **待发布清单里去掉那篇**：它已经是「已发布」了。
    //
    // **为什么放在重拉之后**：重拉会把待发布清单**整个换成后端那份**——
    // 过滤放在前面的话，那篇会被后端那份重新带回来
    // （后端在这次请求里可能还没来得及把它算成「已发布」）。
    // 放在后面，这一条是**兜底**：即使后端还把它算成「已批准」，
    // 界面上也不让它留在「能回填」的清单里。
    pending.value = pending.value.filter((a) => a.id !== input.articleId)
    return true
  }

  /**
   * 清空列表。
   *
   * **没人选中人设时必须清**：否则界面上没有任何筛选条件，
   * 内容却还是上一个人设的记录——用户会以为那是自己的。
   */
  function clear(): void {
    ipId.value = null
    records.value = []
    pending.value = []
    failed.value = false
  }

  return {
    ipId, records, pending, loading, failed, visibleRecords,
    load, backfill, clear,
  }
})
