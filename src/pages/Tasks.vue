<script setup lang="ts">
import { computed, onMounted } from 'vue'
import { NButton, NCard, NEmpty, NSpace, NSwitch, NTag, NText } from 'naive-ui'
import { useTaskStore } from '../stores/task'

const tasks = useTaskStore()

/** 状态标签的颜色。 */
function statusTagType(status: string): 'default' | 'info' | 'success' | 'error' {
  if (status === 'success') return 'success'
  if (status === 'failed') return 'error'
  if (status === 'running') return 'info'
  return 'default'
}

/**
 * 空状态的文案。
 *
 * **原来只有一句「还没有任务记录」**，在两种**可达**的状态下是错的：
 * - **正在加载**：第一次打开页面时列表还没到，界面说「还没有任务记录」——其实有；
 * - **「只看失败」打开着、但一条失败都没有**：界面说「还没有任务记录」——
 *   其实有一堆成功的。
 *
 * 做法照 `src/pages/Materials.vue` 的 `emptyDescription`（本仓库的先例）。
 */
const emptyDescription = computed(() => {
  if (tasks.loading) return '正在读取任务记录…'
  if (tasks.onlyFailed) return '没有失败的任务'
  return '还没有任务记录'
})

onMounted(() => {
  void tasks.loadTasks()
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
      **空状态放在 `n-space` 外面**：让它独占一整行。

      **顺带把 `n-space` 的重复 key 说清楚**：naive-ui 的 `n-space` 给**每一个**
      子元素都包一层 `<div key="1">`，所以同一个 `n-space` 里有**两个以上**子元素时，
      开发模式就会报「Duplicate keys found during update」——
      **跟 `v-if` 无关**，`v-for` 的子元素也一样重复。
      那是**全仓既有的、无害的开发期噪音**，不要为了消它改结构。
    -->
    <n-empty
      v-if="!tasks.loading && tasks.visibleTasks.length === 0"
      :description="emptyDescription"
    />
  </n-card>
</template>
