<script setup lang="ts">
import { onMounted } from 'vue'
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
      **空状态放在 `n-space` 外面**：naive-ui 的 `n-space` 给每个子元素包一层
      `<div key="1">`，条件渲染的子元素会让 Vue 的 keyed diff 报
      「Duplicate keys found during update」。
    -->
    <n-empty v-if="tasks.visibleTasks.length === 0" description="还没有任务记录" />
  </n-card>
</template>
