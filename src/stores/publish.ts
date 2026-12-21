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
   * **上一次读取「发布记录」失败**。
   *
   * **「不知道」不等于「没有」**：读失败时列表可能一条都没读到，
   * 界面若还说「还没有发布记录」，就是在断言「从来没有过发布记录」。
   * 做法与 `src/stores/task.ts` 的 `failed` 同一口径。
   */
  const failed = ref(false)
  /**
   * **上一次读取「待发布清单」失败**。
   *
   * **与 `failed` 分开**：两者是两份数据，界面要分别说。
   * 混成一个的话，清单拉失败时界面会说「还没有发布记录」——
   * 那是在断言「从来没有过发布记录」，而真相只是这一次没拉到。
   */
  const pendingFailed = ref(false)
  /**
   * **已经完整跑过一次读取**（成功或失败都算）。
   *
   * **用来区分「还没读」与「读了是空的」**：
   * 界面在第一次请求回来之前说「还没有发布记录」，
   * 那是在断言「从来没有过发布记录」。
   */
  const loaded = ref(false)

  /**
   * **在途请求的序号**。
   *
   * 切人设时连点两次，旧的那次响应后到时会把**上一个人设**的记录写进来——
   * 界面看上去完全正常，只是内容错了。只有最后一次请求能写列表。
   */
  let recordsSeq = 0

  /**
   * 界面上要显示的发布记录。
   *
   * **现在它与 `records` 等价**（还没有筛选条件）。
   * 保留这一层是为了将来在 store 里做筛选（按平台、按时间），
   * 页面只管读——与 `src/stores/task.ts` 的 `visibleTasks` 同一做法。
   */
  const visibleRecords = computed(() => records.value)

  /**
   * 拉发布记录与待发布清单。
   *
   * **两个请求并发发**：它们互不依赖（一个是记录、一个是文章），
   * 串行发会让用户多等一倍时间。
   *
   * **同一个人设刷新失败时保留旧列表**：清空的话，用户会以为「记录都没了」，
   * 而真相只是这一次刷新失败。
   * **换人设时先清空**（见下面那段）——那是「筛选条件变了、内容还是旧的」。
   */
  async function load(id: number): Promise<void> {
    // **换人设就清空列表**：清空要**趁在请求之前**——
    // 请求失败时列表不会更新，旧行会一直赖着（那正是要防的错位）。
    // （先例：`src/stores/article.ts` 的 `loadArticles`、
    //   `src/stores/material.ts` 的 `loadMaterials`）
    // **同一个人设重复加载不清**：那是刷新失败要保留旧列表的那种情况。
    if (ipId.value !== id) {
      records.value = []
      pending.value = []
      failed.value = false
      pendingFailed.value = false
    }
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
      // **读过了**（成功或失败都算）：界面据此说「正在读取…」还是「没有」。
      loaded.value = true
      if (recs) {
        records.value = recs
        failed.value = false
      } else {
        failed.value = true
      }
      if (arts) {
        pending.value = arts
        pendingFailed.value = false
      } else {
        // **不许静默跳过**：没拉到就说没拉到，
        // 否则界面会说「没有待发布的文章」——那是断言「真的没有」。
        pendingFailed.value = true
      }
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
    // **为什么放在重拉之后**：后端回填是在**一个事务**里改的状态，
    // 重拉回来的那份「已批准」清单本来就不含它——
    // 所以在**重拉成功**时，这一行是冗余的。
    // 它真正的用处是**重拉失败**那条路：`pending` 还是旧的那份。
    // **留着它，用户会以为回填没生效**，还可能再点一次
    // （后端**放行**「已发布」的文章再回填——那是「改填错的数」的路，
    //   不是「重新发一次」；再点一次会把刚填的数覆盖掉、还会刷新 `fetched_at`）。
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
    pendingFailed.value = false
    // **「读过」也要复位**：清空之后界面回到「还没读」的状态。
    loaded.value = false
    // **让在途的列表请求作废**：它回来时会通过 `seq` 检查，
    // 把上一个人设的记录**写回这个刚清空的列表**——正是本条要防的错位。
    // （先例：`src/stores/material.ts` 的 `clearMaterials()`）
    recordsSeq += 1
    // 序号作废后，在途请求的 `finally` 不会再把 `loading` 收掉
    // → 转圈永远不停。所以这里要自己收掉。
    loading.value = false
  }

  return {
    ipId, records, pending, loading, failed, pendingFailed, loaded, visibleRecords,
    load, backfill, clear,
  }
})
