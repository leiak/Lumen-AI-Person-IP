import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { getDashboard } from '../api/dashboard'
import { withToast } from '../api/client'
import type { Dashboard } from '../types/models'

export const useDashboardStore = defineStore('dashboard', () => {
  /** 看板数据（**null = 还没有数据**，不是「读到了空」）。 */
  const dashboard = ref<Dashboard | null>(null)
  /** 「读失败」与「还没有数据」要分开。 */
  const failed = ref(false)
  /** 正在读。 */
  const loading = ref(false)
  /**
   * **已经问过了**（成功、失败、被别的请求顶掉都算）。
   *
   * **用来区分「还没读」与「读了是空的」**：
   * 界面在第一次请求回来之前说「这段时间里没有发布记录」，
   * 那是在断言「从来没有过发布记录」。
   *
   * **它是「store 级」的**：回答的是「**这个 store 问过没有**」，
   * 不是「当前这个人设问过没有」——一旦置真就**再也不复位**。
   * （口径与 `src/stores/feedback.ts` 一致，先例在那边。）
   */
  const loaded = ref(false)
  /**
   * **界面上正在看的人设 id。**
   *
   * **看板是每个人设各自的空间**：把甲的数据带到乙上，
   * 界面上就是「乙的名下摆着甲的数」。
   *
   * **它和 `viewedPeriod` 是一对**：看板是「人设 × 周期」两个维度的空间。
   */
  const viewedIpId = ref<number | null>(null)
  /**
   * **界面上正在看的周期文本。**
   *
   * **它和 `viewedIpId` 是一对**：看板是「**人设 × 周期**」两个维度的空间——
   * 换了人设是**换了一个空间**，换了周期是**同一个空间里的另一段时间**，
   * 但两种换法都得**清空旧数据**。
   *
   * **不清空就是在骗人**：读在飞时页面上还摆着上一周期的合计与图表，
   * 而输入框里已经是新周期；读失败时更糟——「读取失败」的标签旁边
   * 还挂着一整屏上一周期的数字。
   *
   * **`null` = 用后端默认**（最近 30 天）。
   */
  const viewedPeriod = ref<string | null>(null)

  /**
   * **在途请求的序号**。
   *
   * 用途与 `src/stores/feedback.ts` 的 `digestsSeq` 一样：
   * 只有最后一次请求能写数据、才能收掉 `loading`。
   */
  let dashSeq = 0

  /** 这段时间的合计（还没读到时是 `null`）。 */
  const totals = computed(() => dashboard.value?.totals ?? null)

  /**
   * 读这个人设的看板数据。
   *
   * **`period` 不传就是最近 30 天**（后端的默认）。
   *
   * **换人设或换周期就换看板空间**：旧数据会**立刻**清空（趁在请求之前）。
   *
   * **返回「读到没有」**：读失败或被别的请求顶掉时给 `false`。
   */
  async function load(ipId: number, period?: string | null): Promise<boolean> {
    // **周期文本就是「用后端默认」的写法**：`undefined` 与 `null` 一视同仁。
    const key = period ?? null
    // **换人设或换周期就换看板空间**：看板是「人设 × 周期」两个维度的空间，
    // 把甲的数据带到乙上，界面上就是「乙的名下摆着甲的数」；
    // 把上一周期的数带到新周期上，界面上就是「新周期里摆着上一周期的数」。
    if (viewedIpId.value !== ipId || viewedPeriod.value !== key) {
      viewedIpId.value = ipId
      viewedPeriod.value = key
      // **换人设或换周期立刻清空数据**：清空要**趁在请求之前**——
      // 请求失败时数据不会更新，旧数据会一直赖着，那正是本条要防的错位。
      dashboard.value = null
      // **`failed` 也一起复位**：上一次读失败留下的标记，
      // 不能挂到新的人设或新周期的界面上——那等于在说「这一屏读失败了」，
      // 而它**还没读**。
      failed.value = false
      // **`loaded` 不复位**（口径与 `src/stores/feedback.ts` 一致）：
      // 紧接着就有一次读在飞，那次读会把它置真。
    }
    const seq = ++dashSeq
    loading.value = true
    try {
      const data = await withToast(getDashboard(ipId, period), '读取看板数据')
      // **问过了**（成功、失败、被顶掉都算）：
      // 界面据此说「正在读取…」还是「这段时间里没有发布记录」。
      //
      // **置真写在序号检查之前**：被顶掉的那次读**确实问过了**，
      // 只是答案被丢弃了——「问过了」与「拿到答案了」是两件事。
      // （先例与理由见 `src/stores/feedback.ts` 里 `loaded` 的那段注释。）
      loaded.value = true
      // **被顶掉了**：别人发起了更新的请求，我的响应作废——
      // 这时返回 `false`，**不要**把 store 上（此刻是别人的）数据当成自己的。
      if (seq !== dashSeq) return false
      if (!data) {
        failed.value = true
        return false
      }
      dashboard.value = data
      failed.value = false
      return true
    } finally {
      // 只有最后一次请求结束时才把 loading 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === dashSeq) loading.value = false
    }
  }

  return {
    dashboard, failed, loading, loaded, viewedIpId, viewedPeriod, totals, load,
  }
})
