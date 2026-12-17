<script setup lang="ts">
import { computed } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { NLayout, NLayoutHeader, NLayoutSider, NLayoutContent, NMenu, NText } from 'naive-ui'
import type { MenuOption } from 'naive-ui'

const route = useRoute()
const router = useRouter()

/**
 * Naive UI 的 NMenu 不做路由跳转——必须在 update:value 里自己 push。
 * 路径放进 key（不是 option 上写 path，那个字段无效）。
 */
const menuOptions: MenuOption[] = [
  { label: '人设配置', key: '/ip' },
  { label: '素材库', key: '/materials' },
  { label: '创作台', key: '/studio' },
  { label: '任务中心', key: '/tasks' },
  { label: '发布管理', key: '/publish' },
  { label: '数据看板', key: '/dashboard' },
  { label: '设置', key: '/settings' },
]

const activeKey = computed(() => route.path)

function handleUpdateValue(key: string | number | null | undefined) {
  if (typeof key === 'string') {
    router.push(key)
  }
}
</script>

<template>
  <n-layout position="absolute">
    <n-layout-header bordered style="padding: 0 20px; display: flex; align-items: center; gap: 12px">
      <n-text strong style="font-size: 16px">个人IP内容闭环系统</n-text>
      <n-text depth="3" style="font-size: 12px">数据驱动创作 · 闭环持续迭代</n-text>
    </n-layout-header>
    <n-layout has-sider style="position: absolute; top: 64px; bottom: 0; left: 0; right: 0">
      <n-layout-sider bordered collapse-mode="width" :collapsed-width="48" :width="168" show-trigger>
        <n-menu :options="menuOptions" :value="activeKey" @update:value="handleUpdateValue" />
      </n-layout-sider>
      <n-layout-content style="padding: 16px; overflow: auto">
        <router-view />
      </n-layout-content>
    </n-layout>
  </n-layout>
</template>
