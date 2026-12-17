import { defineStore } from 'pinia'
import { computed, onScopeDispose, ref } from 'vue'
import {
  addMaterial,
  COLLECT_JOB,
  collectMaterials,
  deleteSource,
  listMaterials,
  listSources,
  listTaskRuns,
  PROGRESS_EVENT,
  // **必须改名**：`saveSource` 若与下面 store 里的同名函数重名，
  // 函数声明会被提升到 setup 作用域、遮蔽掉模块作用域的 import，
  // 于是 `saveSource(source)` 调的是**自己** → 无限递归 → 栈溢出。
  // 而且这种递归是**静默**的：没有请求发出，界面只是「保存失败」。
  saveSource as saveSourceApi,
} from '../api/material'
import { onEvent } from '../api/events'
import { toastInfo, withToast } from '../api/client'
import type { Material, Progress, SourceConfig, SourceConfigInput, TaskRun } from '../types/models'

/**
 * `progressByTask` 保留的条目数上限。
 *
 * 跑完的条目会一直留着（见 `stopListening()`），长时间开着应用、
 * 采集了很多次的话，这张表不能无限涨。
 */
const PROGRESS_BY_TASK_MAX = 64

export const useMaterialStore = defineStore('material', () => {
  /** 素材列表 */
  const materials = ref<Material[]>([])
  /** 采集源列表 */
  const sources = ref<SourceConfig[]>([])
  /** 最近的任务记录 */
  const tasks = ref<TaskRun[]>([])
  /** 当前分类筛选（null = 不限） */
  const category = ref<string | null>(null)
  /**
   * **界面上正在看的人设 id。**
   *
   * 三个写者：`loadMaterials()`、`setCategory()`、以及 `clearMaterials()`
   * （没人被选中时清空「正在看的人设」）。**`collect()` 不写**。
   *
   * **为什么不能和「这次采集属于谁」混成一个量**：
   * 早先只有一个 `currentIpId`，`collect()` 也会写它。于是
   * 「在乙的页面上对甲发起采集」会把 `currentIpId` 改成 1；
   * 甲的任务结束时守卫 `ip === currentIpId` 成立 → 把**甲的素材**
   * 写进**乙的视图**——筛选条件是乙、内容是甲。
   * 「界面在看谁」与「这次采集属于谁」是两个量，必须分开。
   */
  const viewedIpId = ref<number | null>(null)
  /** 最近一条进度（不分任务）。界面上只显示一条。 */
  const progress = ref<Progress | null>(null)
  /**
   * 当前这条进度**属于哪个人设**。
   *
   * `progress` 只有一个槽位、不分人设：切到别的人设后，
   * 上一轮采集的进度条还留在屏幕上，与下面的列表对不上。
   * 记下归属，页面就能标出「这是别人的人设在采」。
   */
  const progressIpId = ref<number | null>(null)
  /** 每个任务的最近一条进度。 */
  const progressByTask = ref<Record<number, Progress>>({})
  /** 正在采集的任务 id。用户可以连点两次采集，所以是列表不是布尔。 */
  const runningTaskIds = ref<number[]>([])
  /** 已发起但还没拿到任务记录的采集次数。 */
  const pendingCollects = ref(0)
  /** 是否正在加载素材列表 */
  const loading = ref(false)

  /**
   * 是否正在采集。
   *
   * **不是**一个布尔量：用户可能同时跑两个采集任务，
   * 只要还有一个在跑就该是 true。
   */
  const collecting = computed(() => pendingCollects.value > 0 || runningTaskIds.value.length > 0)

  /** 进度事件的退订函数。 */
  let unlisten: (() => void) | null = null
  /** 正在进行的订阅动作。用来防止并发时重复订阅。 */
  let listening: Promise<boolean> | null = null
  /**
   * 订阅的「代」。
   *
   * `listen()` 是异步的：`ensureListening()` 发出订阅后、它 resolve 之前，
   * 调 `stopListening()` 是**退不掉的**——那一刻 `unlisten` 还是 `null`，
   * 退订被静默丢弃，随后订阅照样装上。
   *
   * 退订时把代 +1；在途的订阅 resolve 后发现自己过期，就**立刻退掉**
   * 并报告「没订上」。
   */
  let listenGeneration = 0
  /** 已经收到终态的任务 id。用来处理「终态先于 invoke 返回」的竞态。 */
  const finishedTaskIds = new Set<number>()
  /** `finishedTaskIds` 的上限：超过就把最早的那个丢掉，防止无限增长。 */
  const FINISHED_TASK_IDS_MAX = 64
  /** 任务 id → 那次采集属于哪个人设。终态到来时靠它决定刷哪份列表。 */
  const taskIpById = new Map<number, number>()
  /** 素材列表的请求序号：只有最后一次请求的响应才允许写入列表。 */
  let materialsSeq = 0

  /**
   * 退订进度监听。
   *
   * **退订 = 这些任务的终态我永远收不到**，所以必须**复位状态**：
   * 不清 `runningTaskIds` 的话，`collecting` 会永久为 true——
   * 用户看到的转圈永远不消失，而且没有任何报错。
   */
  function stopListening(): void {
    listenGeneration += 1
    runningTaskIds.value = []
    // **只复位「还没跑完」的进度**：跑完的那条是**汇总**
    // （处理几个源、抓到几条），留着它，用户切回页面还能看到结果。
    // 没跑完的那条是中间态（正在采集：XXX）——退订之后它的终态永远收不到，
    // 留着它，页面上的进度条会**永远转下去**，而且那轮的汇总永远看不到。
    if (progress.value && !progress.value.done) {
      progress.value = null
      progressIpId.value = null
    }
    // **`progressByTask` 与 `progress` 同一个口径**：也只清「还没跑完」的。
    // 跑完的那条是**结果**（处理几个源、抓到几条），留着它——
    // 不然同一件「跑完了」，两个口径给出两个说法。
    // 没跑完的那条是中间态（正在采集：XXX）——退订之后它的终态永远收不到，
    // 留着它，界面上会永远显示「正在采集：XXX」。
    const keptProgress: Record<number, Progress> = {}
    for (const [id, p] of Object.entries(progressByTask.value)) {
      if (p.done) keptProgress[Number(id)] = p
    }
    progressByTask.value = keptProgress
    // 退订 = 这些任务的终态我永远收不到 → 「任务→人设」的映射也全是孤儿。
    // 不清掉的话，每退订一次就多一批永远删不掉的条目。
    taskIpById.clear()
    if (unlisten) {
      unlisten()
      unlisten = null
    }
    listening = null
  }

  /**
   * store 被 `$dispose()` 时退订。
   *
   * **注意**：本应用的 pinia 从不被 dispose（`main.ts` 只 `app.use(createPinia())`，
   * 没有人调 `pinia.dispose()` 或 `$dispose()`），所以**组件卸载走不到这里**。
   * 页面卸载要靠页面侧 `onUnmounted(() => store.stopListening())`（下一轮做）。
   * 这里留着是给「store 真的被销毁」兜底。
   */
  onScopeDispose(stopListening)

  /** 处理一条进度事件。 */
  function onProgress(p: Progress): void {
    // **按 job 过滤**：素材 store 与创作台 store 订阅**同一个** `task://progress` 事件。
    // 不过滤的话，创作台的生成进度会串进素材页——素材库顶部出现一条
    // 写着「生成完成，共 1234 字」的进度条，连「谁的人设在采」的前缀也没了。
    //
    // **job 名从 api 层 import**（`COLLECT_JOB`），不在这里手抄：
    // 抄的那份会与后端漂移，而后端一改名，正常的采集进度会被**全部挡掉**——
    // 进度条永远不出现，而且没有任何报错。
    if (p.job !== COLLECT_JOB) return
    progress.value = p
    // **记下这条进度属于哪个人设**（任务→人设的映射在终态之前一直留着，
    // 终态那条事件才把它删掉）。拿不到就是「不知道」——
    // 终态先于 invoke 返回时就会这样。
    progressIpId.value = taskIpById.get(p.taskId) ?? null
    progressByTask.value = { ...progressByTask.value, [p.taskId]: p }
    // **只留最近的若干条**：跑完的条目会一直留着（见 `stopListening()`），
    // 长时间开着应用、采集了很多次的话，这张表不能无限涨。
    // **这里依赖「task id 单调递增」**：task id 来自 SQLite 自增，
    // 所以「id 最大的 64 条」≈「最近收到的 64 条」。
    // **代价**：一个**老任务迟到的**终态事件会被立刻裁掉——
    // 它的 id 太小，进来就掉出去了（那条汇总本来也是旧的，丢掉可接受）。
    const ids = Object.keys(progressByTask.value)
    if (ids.length > PROGRESS_BY_TASK_MAX) {
      const keep = new Set(ids.slice(-PROGRESS_BY_TASK_MAX))
      const kept: Record<number, Progress> = {}
      for (const [id, pr] of Object.entries(progressByTask.value)) {
        if (keep.has(id)) kept[Number(id)] = pr
      }
      progressByTask.value = kept
    }
    if (!p.done) return
    finishedTaskIds.add(p.taskId)
    // 这个集合只用来应对「终态先于 invoke 返回」那一种竞态，用完即可丢。
    // 应用长时间开着时它会一直涨，所以留个上限：超过就把最早的丢掉。
    while (finishedTaskIds.size > FINISHED_TASK_IDS_MAX) {
      const oldest = finishedTaskIds.values().next().value
      if (oldest === undefined) break
      finishedTaskIds.delete(oldest)
    }
    runningTaskIds.value = runningTaskIds.value.filter((id) => id !== p.taskId)
    void loadTasks()
    // **按这个任务自己的 ip 刷**，不是按「界面上正在看的人设」：
    // 后端按 ipId 加锁（`acquire_collect_slot`），所以「并发两条流」
    // 必然是**两个人设**。人设 A 的任务结束时，用户可能正在看人设 B——
    // 这时把 A 的素材写进列表，界面上就会出现「筛选条件是 B、内容是 A」。
    // 只有「结束的任务就是界面正在看的人设」时才刷新列表。
    const ip = taskIpById.get(p.taskId)
    taskIpById.delete(p.taskId)
    if (ip !== undefined && ip === viewedIpId.value) void loadMaterials(ip)
  }

  /**
   * **只订阅一次**，所有任务共用这一个监听器。
   *
   * 早先的写法是每次 collect 都先退订再订阅：用户连点两次采集时，
   * 第二次会把第一次的监听退掉——第一条流的 `done = true` 永远收不到，
   * 于是「正在采集」的转圈永远不消失。
   * 改成「一个监听器 + 按 `taskId` 路由」之后，两条流互不干扰。
   *
   * **返回是否订阅成功**；订阅失败时**抛异常**（原始英文异常只进控制台），
   * 由调用方用 `withToast` 弹一句**中文**提示。
   */
  async function ensureListening(): Promise<boolean> {
    if (unlisten) return true
    if (!listening) {
      const gen = listenGeneration
      listening = onEvent<Progress>(PROGRESS_EVENT, onProgress)
        .then((u) => {
          // 退订发生在订阅 resolve 之前 → 这次订阅作废，立刻退掉。
          // 返回 false：没有订阅就没有终态，采集必须放弃（否则转圈永远不消失）。
          if (gen !== listenGeneration) {
            u()
            return false
          }
          unlisten = u
          return true
        })
        .catch((e) => {
          // 订阅失败要能重试，不能把一个 rejected 的 promise 永久缓存住。
          listening = null
          throw e
        })
    }
    return await listening
  }

  /** 拉素材列表。 */
  async function loadMaterials(ipId: number): Promise<void> {
    // **换人设就换分类空间**：每个人设的分类是各自定义的，
    // 把甲的分类带到乙上，乙的列表会带着一个自己那边不存在的筛选条件
    // 去过滤（后端按 category 过滤 → 列表空掉，界面还显示着甲的分类）。
    if (viewedIpId.value !== ipId) {
      viewedIpId.value = ipId
      category.value = null
      // **换人设立刻清空列表**：列表里若还留着上一个人设的素材，
      // 而下拉已经切到新人设，界面上就是「筛选条件是乙、内容是甲」。
      // 清空要**趁在请求之前**：请求失败时列表不会更新，
      // 旧行会一直赖着——那正是本条要防的错位。
      materials.value = []
    }
    // **in-flight 保护**：快速切分类时两个请求都在飞，先发的可能后到。
    // 不看序号的话，列表会被**旧筛选条件**的结果覆盖——界面上
    // 筛选条件与列表内容对不上，而且没有任何报错。
    // （仓库里 `stores/ip.ts` 的 `selectSeq` 是同一类问题的先例。）
    const seq = ++materialsSeq
    loading.value = true
    try {
      const list = await withToast(
        listMaterials(ipId, category.value),
        '读取素材列表',
      )
      if (seq !== materialsSeq) return
      if (list) materials.value = list
    } finally {
      // 同理：只有最后一次请求结束时才把 loading 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === materialsSeq) loading.value = false
    }
  }

  /**
   * 清空素材列表，并把「正在看的人设」也置空。
   *
   * **什么时候用**：界面上**没有人设被选中**的时候（比如正在「新建」一个人设）。
   * 此时列表里若还留着上一个人设的行，界面上就是「没有任何筛选条件、
   * 内容却是别人的素材」——用户会以为那是自己的。
   *
   * **为什么连 `viewedIpId` 一起清**：它是「正在看的人设」。
   * 没人被选中时就没有人在看——留着它，上一个人设的采集任务结束时
   * 会把它的素材**重新灌回**这个空列表（`onProgress` 里靠它决定要不要刷新）。
   */
  function clearMaterials(): void {
    materials.value = []
    viewedIpId.value = null
    // **分类是每个人设各自的空间**：没人被选中时却留着上一个的分类，
    // 界面上筛选栏挂着「避雷内容」、列表却是空的——和 `loadMaterials()`
    // 「换人设就清分类」是同一个口径。
    category.value = null
    // **让在途的列表请求作废**：它回来时会通过 `seq` 检查，
    // 把行**写回这个刚清空的列表**——正是本轮要消灭的那个错位。
    materialsSeq += 1
    // 序号作废后，在途请求的 `finally` 不会再把 `loading` 收掉
    // → 转圈永远不停。所以这里要自己收掉。
    loading.value = false
  }

  /** 切换分类筛选并重新加载。 */
  async function setCategory(ipId: number, value: string | null): Promise<void> {
    const changed = category.value !== value
    // 先把「正在看的人设」对齐：否则 `loadMaterials` 会以为换了人设，
    // 把刚设好的分类又清掉。
    viewedIpId.value = ipId
    category.value = value
    // **换分类也清空列表**：筛选条件已经变了，列表里留着上一个
    // 筛选条件的行，界面上就是「筛选条件与内容对不上」。
    if (changed) materials.value = []
    await loadMaterials(ipId)
  }

  /** 手动录入一条素材。返回是否成功。 */
  async function add(
    ipId: number,
    payload: { title: string; content?: string | null; url?: string | null; category?: string | null },
  ): Promise<boolean> {
    const saved = await withToast(
      addMaterial({ ipId, ...payload }),
      '录入素材',
    )
    if (!saved) return false
    await loadMaterials(ipId)
    return true
  }

  /**
   * 触发采集。
   *
   * **监听不能在这里就退订**：命令立刻返回，真正的抓取还在后台跑，
   * 进度事件会在这之后陆续到达。此处退订 = 前端一个进度都收不到。
   * 正确的时机是收到 `done = true` 那一条——而那条事件属于**哪个任务**
   * 要靠 `taskId` 判断，所以监听是全局的、不是每次采集一份。
   *
   * **订阅失败就不采集**：没有进度事件就不知道任务什么时候结束，
   * 转圈会永远转下去——比「这次没采成」更糟。
   * `withToast` 会把英文的原始异常换成一句**中文**提示。
   */
  async function collect(ipId: number): Promise<void> {
    // **新一轮采集开始：把上一轮留下的进度清掉**。
    // 不清的话，第二次点「采集」之后、第一条新事件到达之前，
    // 进度条一直显示上一轮的 100% 成功态——看着像已经采完了。
    // **先把旧的那条存下来**：后端拒收这次采集时（同一个人设已经有采集在跑），
    // 上面这次采集压根没开始，用户看到的就该是**上一轮的汇总**，不是一片空白。
    //
    // **这里只清 `progress`、不清 `progressByTask`**：两者**粒度不同**——
    // `progress` 是界面上那**一个**槽位（不分任务），`progressByTask` 是
    // **每个任务各自**的表。每个任务的进度是**事实**（跑完了就该留着），
    // 而那一个槽位是「界面此刻显示哪一条」。
    const prevProgress = progress.value
    progress.value = null
    // **不改 `viewedIpId`**：「这次采集属于谁」和「界面在看谁」是两件事。
    // 记下「发起时的订阅代」：退订发生在下面 await 的期间时，
    // 我们就再也收不到这个任务的终态了，那时不能再把它算成「正在采集」。
    const gen = listenGeneration
    const subscribed = await withToast(ensureListening(), '订阅采集进度')
    if (!subscribed) {
      // **订阅作废 ≠ 订阅失败**：
      // - 订阅失败是真正的故障，`withToast` 已经弹过一句中文；
      // - 订阅作废是「页面在订阅 resolve 之前就离开了」。
      // 两者都用 false/null 表示，调用方分不清，所以这里补一句中文。
      if (gen !== listenGeneration) {
        // **页面已经走了**：状态由 `stopListening()` 复位，这里不用管。
        // **这是中性提示，不是错误**：页面走了，这次采集本来就没跑起来，
        // 没有谁做错了什么。所以用 `toastInfo`，也不用半角冒号。
        toastInfo('本次采集已取消，页面已离开')
      } else if (progress.value === null && prevProgress) {
        // **订阅失败 = 这次采集压根没开始**：用户看到的应该是**上一轮的汇总**，
        // 不是一片空白。跟下面「请求被拒」是同一个缺陷的另一个出口。
        progress.value = prevProgress
      }
      return
    }
    pendingCollects.value += 1
    try {
      const task = await withToast(collectMaterials(ipId), '触发采集')
      if (!task) {
        // **请求失败 → 把上一轮的进度放回去**。
        // 只在「我们清空的那一格到现在还空着」时才放回去：
        // 这期间若来了新事件（上一轮任务的终态），那才是更新的信息，不能盖掉。
        if (progress.value === null && prevProgress) progress.value = prevProgress
        return
      }
      // 记下这次采集属于哪个人设——终态到来时按它决定刷哪份列表。
      taskIpById.set(task.id, ipId)
      if (finishedTaskIds.has(task.id)) {
        // **终态可能比 invoke 返回先到**（后端先起后台任务、再返回任务记录，
        // 一个源都没有时任务瞬间就完成了）。这时不能再把它算成「正在采集」，
        // 否则转圈永远不消失；反过来要把列表刷一次（任务可能已经收进素材了）。
        finishedTaskIds.delete(task.id)
        taskIpById.delete(task.id)
        if (ipId === viewedIpId.value) void loadMaterials(ipId)
      } else if (gen === listenGeneration) {
        runningTaskIds.value = [...runningTaskIds.value, task.id]
      } else {
        // 退订发生在 await 期间 → 终态永远收不到 → 这条映射是孤儿，
        // 留着就再也删不掉。
        taskIpById.delete(task.id)
      }
      await loadTasks()
    } finally {
      pendingCollects.value -= 1
    }
  }

  /** 拉采集源列表。 */
  async function loadSources(): Promise<void> {
    const list = await withToast(listSources(), '读取采集源')
    if (list) sources.value = list
  }

  /**
   * 新建或更新采集源。返回是否成功。
   *
   * **收 `SourceConfigInput` 而不是 `SourceConfig`**：
   * 输入类型里**没传的字段 = 不改它**。
   * 若拿列表里的完整实体去改名字，缺字段会被后端补成默认值——
   * 用户刚停用的源会**默默变回启用**。
   */
  async function saveSource(source: SourceConfigInput): Promise<boolean> {
    const saved = await withToast(saveSourceApi(source), '保存采集源')
    if (!saved) return false
    await loadSources()
    return true
  }

  /** 删除采集源。返回是否成功。 */
  async function removeSource(id: number): Promise<boolean> {
    // `deleteSource` 成功时返回 `true`（见 `api/material.ts` 的说明），
    // 不能用 `if (!ok)` 判断——Rust 侧的 `()` 序列化成 `null`，会被误判成失败。
    const ok = await withToast(deleteSource(id), '删除采集源')
    if (!ok) return false
    await loadSources()
    return true
  }

  /** 拉最近的任务记录。 */
  async function loadTasks(): Promise<void> {
    const list = await withToast(listTaskRuns(), '读取任务记录')
    if (list) tasks.value = list
  }

  return {
    materials, sources, tasks, category, progress, progressIpId, progressByTask,
    runningTaskIds, collecting, loading, viewedIpId,
    loadMaterials, clearMaterials, setCategory, add, collect,
    loadSources, saveSource, removeSource, loadTasks,
    stopListening,
  }
})
