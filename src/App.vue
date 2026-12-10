<script setup lang="ts">
import { NConfigProvider, NMessageProvider, NDialogProvider, NNotificationProvider, zhCN, dateZhCN } from 'naive-ui'
import AppShell from './layouts/AppShell.vue'
</script>

<template>
  <n-config-provider :locale="zhCN" :date-locale="dateZhCN">
    <n-dialog-provider>
      <!--
        这里的 NMessageProvider 目前**没有调用方**：
        全项目唯一的提示通道是 `src/api/client.ts` 里的 `createDiscreteApi`
        （离树 provider，与树内 provider 不是同一个实例）。
        保留它是为了将来在组件里用 `useMessage()`；
        但请注意两者状态不共享，页面里要用 `useMessage()` 时不要再依赖 client.ts 的提示。
      -->
      <n-message-provider>
        <n-notification-provider>
          <app-shell />
        </n-notification-provider>
      </n-message-provider>
    </n-dialog-provider>
  </n-config-provider>
</template>
