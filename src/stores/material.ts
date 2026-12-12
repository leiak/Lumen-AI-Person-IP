import { defineStore } from 'pinia'
import { computed, onScopeDispose, ref } from 'vue'
import {
  addMaterial,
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
import { withToast } from '../api/client'
import type { Material, Progress, SourceConfig, SourceConfigInput, TaskRun } from '../types/models'

export const useMaterialStore = defineStore('material', () => {
  /** 素材列表 */
  const materials = ref<Material[]>([])
  /** 采集源列表 */
  const sources = ref<SourceConfig[]>([])
  /** 最近的任务记录 */
  const tasks = ref<TaskRun[]>([])
  /** 当前分类筛选（null = 不限） */
  const category = ref<string | null>(null)
  /** 当前人设 id。收到终态进度时靠它决定刷新哪个人设的素材。 */
  const currentIpId = ref<number | null>(null)
  /** 最近一条进度（不分任务）。界面上只显示一条。 */
  const progress = ref<Progress | null>(null)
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
  /** 已经收到终态的任务 id。用来处理「终态先于 invoke 返回」的竞态。 */
  const finishedTaskIds = new Set<number>()

  /** 退订进度监听。 */
  function stopListening(): void {
    if (unlisten) {
      unlisten()
      unlisten = null
    }
    listening = null
  }

  // store 被销毁时退订——否则组件卸载后事件还在往一个没人看的 ref 里写。
  onScopeDispose(stopListening)

  /** 处理一条进度事件。 */
  function onProgress(p: Progress): void {
    progress.value = p
    progressByTask.value = { ...progressByTask.value, [p.taskId]: p }
    if (!p.done) return
    finishedTaskIds.add(p.taskId)
    runningTaskIds.value = runningTaskIds.value.filter((id) => id !== p.taskId)
    void loadTasks()
    if (currentIpId.value !== null) void loadMaterials(currentIpId.value)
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
      listening = onEvent<Progress>(PROGRESS_EVENT, onProgress)
        .then((u) => {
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
    currentIpId.value = ipId
    loading.value = true
    try {
      const list = await withToast(
        listMaterials(ipId, category.value),
        '读取素材列表',
      )
      if (list) materials.value = list
    } finally {
      loading.value = false
    }
  }

  /** 切换分类筛选并重新加载。 */
  async function setCategory(ipId: number, value: string | null): Promise<void> {
    category.value = value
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
    currentIpId.value = ipId
    const subscribed = await withToast(ensureListening(), '订阅采集进度')
    if (!subscribed) return
    pendingCollects.value += 1
    try {
      const task = await withToast(collectMaterials(ipId), '触发采集')
      if (!task) return
      // **终态可能比 invoke 返回先到**（后端先起后台任务、再返回任务记录，
      // 一个源都没有时任务瞬间就完成了）。这时不能再把它算成「正在采集」，
      // 否则转圈永远不消失。
      if (!finishedTaskIds.has(task.id)) {
        runningTaskIds.value = [...runningTaskIds.value, task.id]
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
    materials, sources, tasks, category, progress, progressByTask,
    runningTaskIds, collecting, loading,
    loadMaterials, setCategory, add, collect,
    loadSources, saveSource, removeSource, loadTasks,
    stopListening,
  }
})
