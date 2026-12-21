<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted } from 'vue'
import { NAlert, NButton, NCard, NEmpty, NSpace, NSwitch, NTag, NText } from 'naive-ui'
import { useTaskStore } from '../stores/task'

const tasks = useTaskStore()

/**
 * 状态标签的颜色。
 *
 * **`cancelled` 用 `warning`（黄）不是 `error`（红）**：
 * 用户是自己点的取消，不是出了故障。
 */
function statusTagType(status: string): 'default' | 'info' | 'success' | 'warning' | 'error' {
  if (status === 'success') return 'success'
  if (status === 'failed') return 'error'
  if (status === 'cancelled') return 'warning'
  if (status === 'running') return 'info'
  return 'default'
}

/**
 * 空状态的文案。
 *
 * **原来只有一句「还没有任务记录」**，在三种**可达**的状态下是错的：
 * - **正在加载**：第一次打开页面时列表还没到，界面说「还没有任务记录」——其实有；
 * - **读取失败**：`withToast` 失败时返回 `null`，列表可能一条都没读到——
 *   这时说「还没有任务记录」是在断言「从来没有过任务记录」；
 *   **「不知道」不等于「没有」**（与 `src/pages/Settings.vue` 的 `failed` 同一道理）；
 * - **「只看失败」打开着、但一条失败都没有**：界面说「还没有任务记录」——
 *   其实有一堆成功的。
 *
 * **「读取失败」排在「只看失败」前面**：读失败时可能压根没读到任何一条，
 * 这时说「没有失败的任务」是在断言「确实没有失败的任务」。
 *
 * 做法照 `src/pages/Materials.vue` 的 `emptyDescription`（本仓库的先例）。
 */
const emptyDescription = computed(() => {
  if (tasks.loading) return '正在读取任务记录…'
  if (tasks.failed) return '读取失败，请点「刷新」重试'
  if (tasks.onlyFailed) return '没有失败的任务'
  return '还没有任务记录'
})

/**
 * 轮询间隔（毫秒）。
 *
 * **5 秒**：任务跑几分钟，5 秒跟得上；又不至于把数据库问爆。
 * **不用更短**：任务的进度是**事件推**的（`task://progress`，
 * 在素材库与创作台消费），本页拿到的只是**终态记录**——
 * 轮询更快也看不到更多进度。
 */
const POLL_MS = 5000

/** 轮询定时器。`null` = 当前没有定时器。 */
let timer: ReturnType<typeof setTimeout> | null = null

/**
 * 页面已卸载。
 *
 * **卸载可能发生在一次请求飞着的当口**：那次回来之后不能再排下一次——
 * 排了也没人清（`onBeforeUnmount` 已经跑过了）。
 */
let stopped = false

/**
 * 轮一轮。
 *
 * **等这次结束再排下一次**：排下一次的动作放在 `await` 之后，
 * 所以慢的时候不会**请求叠请求**（`setInterval` 就会叠）。
 */
async function tick(): Promise<void> {
  // **页面不可见时不拉**：切到别的页面还继续问数据库是白费。
  if (document.visibilityState === 'visible') {
    await tasks.loadTasks()
  }
  // **卸载可能发生在上面那次 await 期间**：那时排下的定时器没人清 → 泄漏。
  if (!stopped) scheduleNext()
}

/** 排下一次轮询。 */
function scheduleNext(): void {
  timer = setTimeout(() => {
    timer = null
    void tick()
  }, POLL_MS)
}

onMounted(() => {
  stopped = false
  // **第一次拉也走 `tick()`**：它「等这次结束再排下一次」，
  // 于是从一开始就没有叠请求的可能。
  void tick()
})

/**
 * 组件卸载时停掉轮询。
 *
 * **为什么必须在页面里做**：本 store 没有 `onScopeDispose` 可挂——
 * 就算挂了，它也只在 `store.$dispose()` 时才触发，
 * 而本应用的 pinia 从不被 dispose
 * （`main.ts` 只 `app.use(createPinia())`）——所以组件卸载走不到那条注册。
 * 不停掉的话，路由切走后定时器还在跑，一直拉到进程结束。
 */
onBeforeUnmount(() => {
  stopped = true
  if (timer) {
    clearTimeout(timer)
    timer = null
  }
})
</script>

<template>
  <n-card title="任务中心" :bordered="false">
    <template #header-extra>
      <n-space align="center">
        <n-switch v-model:value="tasks.onlyFailed" size="small">
          <template #checked>只看失败</template>
          <template #unchecked>全部</template>
        </n-switch>
        <n-button size="small" :loading="tasks.loading" @click="tasks.loadTasks()">刷新</n-button>
      </n-space>
    </template>

    <n-space vertical size="small">
      <n-card
        v-for="t in tasks.visibleTasks"
        :key="t.id"
        size="small"
        :title="`#${t.id} ${tasks.jobLabel(t.job)}`"
      >
        <template #header-extra>
          <n-tag :type="statusTagType(t.status)" size="small">
            {{ tasks.statusLabel(t.status) }}
          </n-tag>
        </template>
        <n-space vertical size="small">
          <n-text v-if="t.message" style="white-space: pre-wrap">{{ t.message }}</n-text>
          <n-text v-else depth="3">没有说明</n-text>
          <n-text depth="3" style="font-size: 12px">
            开始 {{ t.startedAt ?? '—' }}　结束 {{ t.endedAt ?? '—' }}
          </n-text>
        </n-space>
      </n-card>
    </n-space>
    <!--
      **刷新失败要说出来**：store 在刷新失败时**保留旧列表**，
      所以失败提示不能只挂在空状态上——列表非空时那句「读取失败」
      就看不见了，用户会把过期数据当成现在的。
      **轮询每 5 秒来一次**，失败一次完全不可见就更糟。
    -->
    <n-alert
      v-if="tasks.failed && tasks.visibleTasks.length > 0"
      type="error"
      size="small"
      :show-icon="false"
    >
      任务列表读取失败，下面这份可能不是最新的，请点「刷新」重试
    </n-alert>
    <!--
      **空状态放在 `n-space` 外面**：让它独占一整行。

      **顺带把 `n-space` 的重复 key 说清楚**：naive-ui 的 `n-space` 给**每一个**
      子元素都包一层 `<div key="1">`——所有壳子的 key 都一样。
      Vue 的重复键检查**只在「keyed diff」那条分支上跑**：
      头尾两次同步把子元素配平了，剩下的就直接挂载，**不查**重复键；
      只有剩下**两个以上**壳子落进那条分支，才会报
      「Duplicate keys found during update」。
      **条件渲染（`v-if`）的子元素是元凶**：它变成 Comment，
      会把头尾同步打断，让中间的壳子落进那条分支。
      本页的 `n-space` 里条件渲染的子元素**最多只有一个** → 不会报。
    -->
    <n-empty v-if="tasks.visibleTasks.length === 0" :description="emptyDescription" />
  </n-card>
</template>
