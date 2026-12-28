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
  /**
   * **已经问过了**（成功、失败、被别的请求顶掉都算）。
   *
   * **用来区分「还没读」与「读了是空的」**：
   * 界面在第一次请求回来之前说「还没有复盘」，
   * 那是在断言「从来没有过复盘」。
   *
   * （先例：`src/stores/publish.ts` 的 `loaded`、
   *   `src/stores/comment.ts` 的 `loaded`。
   *   两个先例都在 `seq` 检查**之后**才置真；
   *   复位口径不一样：`publish.ts` **不复位**（只有 `clear()` 才复位），
   *   `comment.ts` **换记录时复位**。这里跟的是 `publish.ts`：**不复位**。）
   */
  const loaded = ref(false)
  /** 正在跑一次复盘。 */
  const building = ref(false)
  /**
   * **界面上正在看的人设 id。**
   *
   * **复盘是每个人设各自的空间**：把甲的复盘带到乙上，
   * 界面上就是「乙的名下摆着甲的复盘」。
   */
  const viewedIpId = ref<number | null>(null)

  /**
   * **在途请求的序号**。
   *
   * 用途与 `src/stores/material.ts` 的 `materialsSeq` 一样：
   * 只有最后一次请求能写列表、才能收掉 `loading`。
   */
  let digestsSeq = 0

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

  /**
   * 读这个人设下的复盘摘要。
   *
   * **返回这个人设的反馈指令**（读失败、或被别的请求顶掉时给 `null`）：
   * 返回值的口径是「**我这次要的**」，与共享状态无关——
   * `await` 之后、页面去读 store 上的字段之前，
   * 另一个页面的请求可能刚好落地，那时 store 上的指令已经是别人的了。
   */
  async function load(ipId: number): Promise<string | null> {
    // **换人设就换复盘空间**：复盘是每个人设各自的，
    // 把甲的复盘带到乙上，界面上就是「乙的名下摆着甲的复盘」。
    if (viewedIpId.value !== ipId) {
      viewedIpId.value = ipId
      // **换人设立刻清空列表**：清空要**趁在请求之前**——
      // 请求失败时列表不会更新，旧行会一直赖着，那正是本条要防的错位。
      digests.value = []
      // **`failed` 也一起复位**：上一个人设读失败留下的标记，
      // 不能挂到新人设的界面上——那等于在说「乙读失败了」，
      // 而乙**还没读**。（新请求失败时会自己把它置真。）
      failed.value = false
      // **`loaded` 不复位**（跟 `src/stores/publish.ts` 的 `load` 一样**不复位**）：
      // 紧接着就有一次读在飞，那次读会把它置真。
      // 复位它**也不多给信息**——「正在读取…」是 `loading` 负责说的。
      //
      // **正因为不复位，`loaded` 是「store 级」的**：
      // 它回答的是「这个 store 问过没有」，不是「这个人设问过没有」。
      //
      // **界面那套四档顺序**（照 `src/pages/Publish.vue` 的先例）是
      // `loading` → `failed` → `!loaded` → 空：
      // **它靠 `loading` 排在最前才说不错话**——
      // 换人设之后那一次读还在飞，界面显示的是「正在读取…」，
      // 够不着 `!loaded` 那一档。
      // **前提是界面先判 `loading`**——
      // 将来哪个 view 先判 `!loaded`，那个窗口就会显示「还没有复盘」。
      // （**feedback 这边没有破例**：这个 store 里只有读自己的 `finally`
      // 会收 `loading`，不会有人在读还在飞的时候提前收掉它。）
    }
    const seq = ++digestsSeq
    loading.value = true
    try {
      const list = await withToast(listDigests(ipId), '读取复盘摘要')
      // **问过了**（成功、失败、被顶掉都算）：
      // 界面据此说「正在读取…」还是「还没有复盘」。
      //
      // **为什么「被顶掉」也算**：这一条说的是「**问过了**」，
      // 不是「拿到答案了」——顶掉的那次读**确实问过了**，
      // 只是答案被丢弃了。
      //
      // **这一条的置真时机**与 `src/stores/publish.ts` 的 `loaded` 不同
      // （那边是在 `seq` 检查**之后**才置的，被顶掉就不置）：
      // **不是笔误**，是两边回答的问题不同——
      // 本条回答「**问过没有**」，`seq` 检查回答「**这个答案还有效吗**」。
      loaded.value = true
      // **被顶掉了**：别人发起了更新的请求，我的响应作废——
      // 这时返回 `null`，**不要**把 store 上（此刻是别人的）数据当成自己的。
      if (seq !== digestsSeq) return null
      if (!list) {
        failed.value = true
        return null
      }
      digests.value = list
      failed.value = false
      return latestDirectives.value
    } finally {
      // 只有最后一次请求结束时才把 loading 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === digestsSeq) loading.value = false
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
    try {
      const created = await withToast(buildDigest(ipId, period), '生成复盘摘要')
      if (!created) return false
      // **重读也归在 `building` 里**：重读期间按钮要一直转圈、一直禁用——
      // 不然用户能再点一次，而复盘**每次都要过一次日额度闸门**，
      // 多点一次就是多烧一次额度。
      await load(ipId)
      return true
    } finally {
      building.value = false
    }
  }

  return {
    digests, failed, loading, loaded, building, viewedIpId, latest, latestDirectives,
    load, build,
  }
})
