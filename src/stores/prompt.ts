import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { activatePrompt, createPromptVersion, listPromptVersions } from '../api/prompt'
import { withToast } from '../api/client'
import type { PromptVersion } from '../types/models'

export const usePromptStore = defineStore('prompt', () => {
  /** 这个人设下的所有版本（按 id 升序）。 */
  const versions = ref<PromptVersion[]>([])
  /**
   * 「读失败」与「还没有版本」要分开。
   *
   * 读失败时列表可能一条都没读到，界面若还说「还没有版本」，
   * 那是在断言「从来没有过版本」——与 `stores/ip.ts` 的 `failed` 同一口径。
   */
  const failed = ref(false)
  /** 正在读。 */
  const loading = ref(false)
  /**
   * **已经问过了**（成功、失败、被别的请求顶掉都算）。
   *
   * **用来区分「还没读」与「读了是空的」**：
   * 界面在第一次请求回来之前说「还没有版本」，
   * 那是在断言「从来没有过版本」。
   *
   * **它是「store 级」的**：回答的是「**这个 store 问过没有**」，
   * 不是「当前这个人设问过没有」——一旦置真就**再也不复位**，
   * 换人设也不复位（见下面「换人设」那一支）。
   *
   * （先例：`src/stores/publish.ts` 的 `loaded`、
   *   `src/stores/comment.ts` 的 `loaded`。
   *   两个先例都在 `seq` 检查**之后**才置真；
   *   复位口径不一样：`publish.ts` **不复位**（只有 `clear()` 才复位），
   *   `comment.ts` **换记录时复位**（`close()` 时也复位）。
   *   这里跟的是 `publish.ts`：**不复位**。）
   *
   * **界面那套四档顺序**是 `loading` → `failed` → `!loaded` → 空。
   * **Task 9 要在设置页加的两张卡（复盘摘要、提示词版本）就是这个顺序**，
   * **文案是**：`loading` 那一档「读取中」、
   * `failed` 那一档「读取失败」、
   * `!loaded` 那一档「正在读取…」、
   * 最后一档「还没有版本」（复盘摘要那张卡是「还没有复盘」）。
   *
   * **先例要分清是哪一张卡**：`src/pages/Publish.vue` 的**发布记录**那张卡
   * 是这个顺序；**同一个文件里的评论那张卡**是 `!loaded` 排第一。
   * （那两张卡**只借顺序、文案不是这几句**：
   * 发布记录那张卡是「正在读取发布记录…」/「还没有发布记录」，
   * 评论那张卡是「正在读取…」/「还没有评论」。）
   *
   * **真正吃紧的是 `loading` 排在 `failed` 前面**：
   * 重读在飞的时候上一轮的 `failed` 可能还是真的，
   * 界面这时应该说「读取中」——说「失败」是**过期**的结论。
   *
   * **`!loaded` 排在 `loading` 前面也不会说错话**：
   * 界面发起读之后、`loaded` 还为假的时候确实有读在飞
   * （请求回来才置真），那一档说「正在读取…」是真话；
   * `loaded` 已经为真时那一档直接跳过，
   * 那时两种排法显示的一样。
   *
   * **「还没有版本」是第四档**（轮到它时 `loaded` 已经为真）。
   *
   * **Task 9 做出来之后，那两张卡的状态行在四档前面还多一档**：
   * 「还没有选中人设」。
   *
   * **那一档是页面才知道的事**：有没有选中人设，store 不知道
   * （人设的选中状态住在 `stores/ip.ts` 里），所以它自己判不了。
   *
   * **为什么必须有那一档**：没有选中人设 ⇒ **一个读都发不出去**
   * （设置页在读之前先看有没有选中人设，没有就不读）
   * ⇒ `loaded` 永远是假
   * ⇒ 第三档的「正在读取…」会**一直**停在屏幕上，
   * 而**什么也没在读**——那句话此时是假的。
   *
   * **四档本身一个字都没改**（顺序与文案都一样），
   * 只是前面多了这一档。
   *
   * **前瞻**：Task 9 那两张卡的 `!loaded` 档也必须是「正在读取…」——
   * 换成「还没有版本」，`createVersion` 那里的结论当场翻案。
   *
   * （**新建版本把那次读作废时会破例**，见 `createVersion` 那一支。）
   */
  const loaded = ref(false)
  /**
   * **界面上正在看的人设 id。**
   *
   * **版本是每个人设各自的空间**：把甲的版本带到乙上，
   * 界面上就是「乙的名下摆着甲的版本」。
   */
  const viewedIpId = ref<number | null>(null)

  /**
   * **在途请求的序号**。
   *
   * 用途与 `src/stores/material.ts` 的 `materialsSeq` 一样：
   * 只有最后一次请求能写列表、才能收掉 `loading`。
   */
  let versionsSeq = 0

  /**
   * 当前生效的版本。
   *
   * **从列表里找出来的，不是另查一次**：
   * 列表是按 id 升序的，同一个人设下**最多只有一个** `isActive` 为真
   * （后端 `activate` 在事务里保证），所以从列表里找就够。
   */
  const activeVersion = computed<PromptVersion | null>(
    () => versions.value.find((v) => v.isActive) ?? null,
  )

  /**
   * 读这个人设下的所有版本。
   *
   * **返回这个人设的生效版本**（读失败、或被别的请求顶掉时给 `null`）：
   * 返回值的口径是「**我这次要的**」，与共享状态无关——
   * `await` 之后、页面去读 store 上的字段之前，
   * 另一个页面的请求可能刚好落地，那时 store 上的 `activeVersion` 已经是别人的了。
   */
  async function loadVersions(ipId: number): Promise<PromptVersion | null> {
    // **换人设就换版本空间**：版本是每个人设各自的，
    // 把甲的版本带到乙上，界面上就是「乙的名下摆着甲的版本」。
    if (viewedIpId.value !== ipId) {
      viewedIpId.value = ipId
      // **换人设立刻清空列表**：清空要**趁在请求之前**——
      // 请求失败时列表不会更新，旧行会一直赖着，那正是本条要防的错位。
      versions.value = []
      // **`failed` 也一起复位**：上一个人设读失败留下的标记，
      // 不能挂到新人设的界面上——那等于在说「乙读失败了」，
      // 而乙**还没读**。（新请求失败时会自己把它置真。）
      failed.value = false
      // **`loaded` 不复位**（跟 `src/stores/publish.ts` 的 `load` 一样**不复位**）：
      // 紧接着就有一次读在飞，那次读会把它置真。
      // 复位它**也不多给信息**——读还在飞的时候，`loading` 那一档已经在说了。
      //
      // **正因为不复位，`loaded` 是「store 级」的**：
      // 它回答的是「这个 store 问过没有」，不是「这个人设问过没有」。
      //
      // **换人设之后那一次读还在飞**（`loading` 为真），
      // 界面显示的是 `loading` 那一档的文案（**读取中**），
      // **够不着 `!loaded` 那一档**；
      // 「还没有版本」是**第四档**（轮到它时 `loaded` 已经为真），
      // 所以那个窗口**也够不着它**。
      // **如果**界面先判 `loading`（现在的顺序）——
      // **要是有 view 先判 `!loaded`**：
      // `loaded` 还为假时（**还没有任何一次读回来过**）显示的是
      // `!loaded` 那一档自己的文案（「正在读取…」）；
      // **`loaded` 一旦为真就再也不复位**：
      // **只要有任何一次读回来过，它就是为真的**
      // （**哪怕那次读被顶掉了**——`loaded.value = true` 写在 `seq` 检查**之前**），
      // 那一档**直接跳过**，显示的是 `loading` 那一档的「读取中」。
      // **两种排法都不会显示「还没有版本」**。
      // （`src/pages/Publish.vue` 的**评论**那张卡**现在就是** `!loaded` 排第一。）
      // （**新建版本把那次读作废时会破例**，见 `createVersion` 那一支。）
    }
    const seq = ++versionsSeq
    loading.value = true
    try {
      const list = await withToast(listPromptVersions(ipId), '读取提示词版本')
      // **问过了**（成功、失败、被顶掉都算）：
      // 界面据此说「正在读取…」还是「还没有版本」。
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
      if (seq !== versionsSeq) return null
      if (!list) {
        failed.value = true
        return null
      }
      versions.value = list
      failed.value = false
      return activeVersion.value
    } finally {
      // 只有最后一次请求结束时才把 loading 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === versionsSeq) loading.value = false
    }
  }

  /**
   * 新建一个版本。**不自动启用**——
   * 启用是另一件事（`activate`），由人决定。
   *
   * **返回 `true` 只说明「后端建成了」**——
   * **不保证**它出现在当前列表里：列表是**正在看的那个人设**的空间，
   * 给别的人设建版本时不会塞进来（塞进来就是串了）。
   */
  async function createVersion(ipId: number, body: string, spec: string | null): Promise<boolean> {
    const created = await withToast(createPromptVersion(ipId, body, spec), '新建提示词版本')
    if (!created) return false
    // **塞回列表前先核对归属**：列表是**正在看的那个人设**的空间，
    // 把别人空间的版本塞进来，界面上就串了。
    // （`viewedIpId` 为 null = 还没读过任何人设的版本，
    // 这时以**这次请求的 ipId** 为准。）
    if (viewedIpId.value === null) viewedIpId.value = ipId
    if (viewedIpId.value !== ipId || created.ipId !== ipId) return true
    // **把新建的塞回列表**：省掉一次读请求，
    // 用户新建完就能在列表里看到它。
    versions.value = [...versions.value, created]
    // **作废在途的读请求**：那个请求是在**这个版本还不存在**的时候发出去的，
    // 它的响应会把整份列表覆盖掉，刚新建的版本就凭空消失了。
    //
    // **代价**：被作废的那次读**带回来的其它行也一起丢了**——
    // 本地列表会变成「旧列表 + 新建这一条」，
    // 要等下一次读才补得齐（界面上就是**少了几行旧版本**）。
    // **全程没有任何报错**：界面看上去一切正常，只是少了几行。
    //
    // **窗口很窄**：新建版本要先打字，那次首次读通常早完了，
    // 所以这条代价在正常使用下几乎遇不到——
    // 但它**确实存在**（读很慢、用户手快的时候）。
    versionsSeq += 1
    // 被作废的那个请求回来时也不会收 `loading`（它的序号已经落后），
    // 所以这里自己收掉。
    loading.value = false
    // **收掉 `loading` 的这一刻有一个窗口**——
    // **只在「这次读还没回来过」时才有**：
    // `loaded` 还没置真（被作废的那次读要等它自己回来才置），
    // `loading` 已经是 `false`——
    // **`loading` 不再挡着四档顺序**了（`failed` 为真时会先停在 `failed` 那一档）。
    // 落到 `!loaded` 那一档时，**那一档说的是「正在读取…」**
    // （`loading` 那一档是「读取中」，**别混**），
    // 而**确实还有一个读在飞**（被作废的那次），所以不算说错话——
    // 只是那句话不完整：**那个读的结果会被丢弃**，
    // 列表要等下一次读才补齐（上面已经写了这份代价）。
    //
    // **另一种情况（之前已有读回来过）**：
    // `loaded` 早就是真，`!loaded` 那一档就够不着——
    // `failed` 为假时轮到的是**最后一档**，
    // 而刚新建的那一条**已经塞进当前列表**（走到这里说明归属校验过了），
    // ⇒ Task 9 的**提示词版本**那张卡**标题栏那四个档位一个都不显示**。
    return true
  }

  /**
   * 启用一个版本（同一个人设下，原来生效的那个自动失效）。
   *
   * **这就是「回滚」**：启用一个旧版本，下一批文章立刻回到那个写法。
   */
  async function activate(id: number): Promise<boolean> {
    const activated = await withToast(activatePrompt(id), '启用提示词版本')
    if (!activated) return false
    // **归属校验**：列表是「正在看的那个人设」的空间。
    // 激活了别人人设的版本，却把**当前列表的每一行**都置失效——
    // 界面显示「暂无生效版本」，而库里其实有生效版本。
    //
    // **列表还没归属任何人时**（还没读过任何人设的版本，
    // 界面直接点了「启用」）：就以**这次激活的版本**为准——
    // 那一次激活既然成功了，列表就该落到那个人设名下。
    if (viewedIpId.value === null) viewedIpId.value = activated.ipId
    // **返回 `true` 是对的**：后端**确实**激活了，只是那不属于当前列表。
    if (activated.ipId !== viewedIpId.value) return true
    // **列表里没有那一行就把它补进去**：列表可能还没加载，
    // 只 `map` 的话本地会变成「一个生效的都没有」，
    // 界面显示「暂无生效版本」——**而后端确实有一个生效版本**。
    const known = versions.value.some((v) => v.id === activated.id)
    const rows = known ? versions.value : [...versions.value, activated]
    // **就地改那一行的 `isActive`**：后端已经把旧的那一个置失效了，
    // 但前端手里的旧行还写着「生效」——不改它的话，
    // 界面会同时显示两个「生效中」。
    versions.value = rows.map((v) => ({
      ...v,
      isActive: v.id === activated.id,
    }))
    return true
  }

  return {
    versions, failed, loading, loaded, viewedIpId, activeVersion,
    loadVersions, createVersion, activate,
  }
})
