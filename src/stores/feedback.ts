import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { buildDigest, listDigests } from '../api/feedback'
import { withToast } from '../api/client'
import type { FeedbackDigest } from '../types/models'

export const useFeedbackStore = defineStore('feedback', () => {
  /** 复盘摘要列表（**按周期倒序**：最近的在前）。 */
  const digests = ref<FeedbackDigest[]>([])
  /** 「读失败」与「还没有复盘」要分开。 */
  const failed = ref(false)
  /** 正在读。 */
  const loading = ref(false)
  /** 正在跑一次复盘。 */
  const building = ref(false)

  /**
   * 最近一条复盘。
   *
   * **列表是按周期倒序的**，第一条就是最近的那个周期。
   */
  const latest = computed<FeedbackDigest | null>(() => digests.value[0] ?? null)

  /**
   * 最近一条复盘的**反馈指令**（给下一轮提示词用）。
   *
   * **`null` = 没有复盘**：那是「第一次生成」的正常状态，不是错误。
   */
  const latestDirectives = computed<string | null>(() => latest.value?.directives ?? null)

  /** 读这个人设下的复盘摘要。 */
  async function load(ipId: number): Promise<void> {
    loading.value = true
    const list = await withToast(listDigests(ipId), '读取复盘摘要')
    loading.value = false
    if (list) {
      digests.value = list
      failed.value = false
    } else {
      failed.value = true
    }
  }

  /**
   * 跑一次复盘。
   *
   * **跑完要重新读列表**：同一个周期重跑是**覆盖**，
   * 库里还是那一行，但内容换了——不重读的话界面显示的还是旧结论。
   */
  async function build(ipId: number, period: string | null): Promise<boolean> {
    building.value = true
    const created = await withToast(buildDigest(ipId, period), '生成复盘摘要')
    building.value = false
    if (!created) return false
    await load(ipId)
    return true
  }

  return { digests, failed, loading, building, latest, latestDirectives, load, build }
})
