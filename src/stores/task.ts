import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { listTaskRuns } from '../api/material'
import { withToast } from '../api/client'
import type { TaskRun } from '../types/models'

/**
 * 任务列表的**拉取上限**：后端一次最多给这么多条。
 *
 * **不是「只留 100 条」**：它是一个**请求参数**（传给后端当 limit 用），
 * 界面上有多少条取决于库里有多少条——库里只有 7 条就只显示 7 条。
 */
const TASK_LIMIT = 100

/**
 * 任务类型的中文名。
 *
 * **后端存的是机器名**（`collect_materials` / `generate_article`），
 * 界面上要给人看——这里做一次映射。
 */
export const JOB_LABELS: Record<string, string> = {
  collect_materials: '采集素材',
  generate_article: '生成文章',
}

/** 任务状态的中文名。 */
export const STATUS_LABELS: Record<string, string> = {
  queued: '排队中',
  running: '执行中',
  success: '成功',
  failed: '失败',
  /**
   * **取消不是失败**（终审 P1-9）。
   *
   * 早先后端把取消写成 `failed` ——用户在任务中心看到一条红色「失败」，
   * 以为出了故障，而那是他自己点的取消。
   */
  cancelled: '已取消',
}

export const useTaskStore = defineStore('task', () => {
  /** 任务记录。 */
  const tasks = ref<TaskRun[]>([])
  /** 正在拉列表。 */
  const loading = ref(false)
  /**
   * **上一次读取失败**。
   *
   * **「不知道」不等于「没有」**：读失败时列表可能一条都没读到，
   * 界面若还说「还没有任务记录」，就是在断言「从来没有过任务记录」。
   * 分法照 `src/pages/Settings.vue` 的 `failed`（本仓库的先例）。
   */
  const failed = ref(false)
  /** 只看失败的任务。 */
  const onlyFailed = ref(false)

  /**
   * **在途请求的序号**。
   *
   * 用途与 `src/stores/material.ts` 的 `materialsSeq` 一样：
   * 只有最后一次请求能写列表、才能收掉 `loading`。
   */
  let tasksSeq = 0

  /** 界面上要显示的任务。 */
  const visibleTasks = computed(() =>
    onlyFailed.value ? tasks.value.filter((t) => t.status === 'failed') : tasks.value,
  )

  /**
   * 拉任务列表。
   *
   * **拉失败时保留旧列表**：清空的话，用户会以为「任务都没了」，
   * 而真相只是这一次刷新失败。
   *
   * **失败要单独记一笔**：读失败时列表可能一条都没读到，
   * 界面得能说「读取失败」而不是「还没有任务记录」。
   *
   * **在途保护**：只有最后一次请求能写列表、才能收掉 `loading`——
   * 与 `src/stores/material.ts` 的 `materialsSeq` 同一做法。
   */
  async function loadTasks(): Promise<void> {
    const seq = ++tasksSeq
    loading.value = true
    try {
      const list = await withToast(listTaskRuns(TASK_LIMIT), '读取任务记录')
      if (seq !== tasksSeq) return
      if (list) {
        tasks.value = list
        failed.value = false
      } else {
        failed.value = true
      }
    } finally {
      // 只有最后一次请求结束时才把 `loading` 收掉，
      // 否则第二个请求还在飞、转圈却已经消失。
      if (seq === tasksSeq) loading.value = false
    }
  }

  /** 任务类型的中文名。 */
  function jobLabel(job: string): string {
    return JOB_LABELS[job] ?? job
  }

  /** 任务状态的中文名。 */
  function statusLabel(status: string): string {
    return STATUS_LABELS[status] ?? status
  }

  return {
    tasks,
    loading,
    failed,
    onlyFailed,
    visibleTasks,
    loadTasks,
    jobLabel,
    statusLabel,
  }
})
