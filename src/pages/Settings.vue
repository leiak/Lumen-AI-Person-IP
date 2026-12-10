<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { NButton, NCard, NDescriptions, NDescriptionsItem, NSpace, NSpin, NText } from 'naive-ui'
import { getSettings, ping } from '../api/settings'
import { withToast } from '../api/client'
import type { Settings } from '../types/models'

/**
 * S0 阶段这一页只做两件事：**把后端的配置读回来**（验证前后端联通、
 * 归一化后的默认值确实是设计值），以及跑一次健康检查。
 * 真正的设置表单在 S1 之后补。
 */
const settings = ref<Settings | null>(null)
const health = ref('')
const loading = ref(false)
/**
 * 「读失败」与「还没读」要分开：`withToast` 失败时返回 `null`，
 * 与「尚未读到后端配置」无法区分——用户看到的是同一句话，
 * 既不知道是读失败了，还是根本没去读。
 */
const failed = ref(false)

async function load() {
  loading.value = true
  failed.value = false
  const r = await withToast(getSettings(), '读取设置')
  settings.value = r
  failed.value = r === null
  loading.value = false
}

async function check() {
  const r = await withToast(ping(), '健康检查')
  health.value = r ?? ''
}

onMounted(load)
</script>

<template>
  <n-card title="设置" :bordered="false">
    <template #header-extra>
      <n-space>
        <n-button size="small" @click="load">重新读取</n-button>
        <n-button size="small" @click="check">健康检查</n-button>
      </n-space>
    </template>

    <n-spin :show="loading">
      <n-descriptions v-if="settings" label-placement="left" bordered :column="2" size="small">
        <n-descriptions-item label="长文模型">{{ settings.llm.model }}</n-descriptions-item>
        <n-descriptions-item label="轻量模型">{{ settings.llmLight.model }}</n-descriptions-item>
        <n-descriptions-item label="Endpoint">{{ settings.llm.baseUrl }}</n-descriptions-item>
        <n-descriptions-item label="超时（秒）">{{ settings.llm.timeoutSecs }}</n-descriptions-item>
        <n-descriptions-item label="采集间隔（秒）">{{ settings.fetchIntervalSecs }}</n-descriptions-item>
        <n-descriptions-item label="单篇 token 上限">{{ settings.maxTokensPerArticle }}</n-descriptions-item>
        <n-descriptions-item label="单日调用上限">{{ settings.maxCallsPerDay }}</n-descriptions-item>
        <n-descriptions-item label="钥匙串条目">
          <n-text depth="3">{{ settings.llm.keyringUser }} / {{ settings.llmLight.keyringUser }}</n-text>
        </n-descriptions-item>
      </n-descriptions>
      <n-text v-else-if="failed" depth="3">读取后端配置失败，请看上方提示</n-text>
      <n-text v-else depth="3">尚未读到后端配置</n-text>
    </n-spin>

    <n-text v-if="health" depth="3" style="display: block; margin-top: 12px">健康检查：{{ health }}</n-text>
  </n-card>
</template>
