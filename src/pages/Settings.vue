<script setup lang="ts">
import { onMounted, ref } from 'vue'
import {
  NButton,
  NCard,
  NDescriptions,
  NDescriptionsItem,
  NDivider,
  NInput,
  NSpace,
  NSpin,
  NTag,
  NText,
} from 'naive-ui'
import { deleteApiKey, getSettings, hasApiKey, ping, setApiKey } from '../api/settings'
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

/**
 * 密钥输入框的内容。**不回显**——
 * 后端只回答「有没有」，明文不回前端，界面也不留。
 */
const keyInput = ref('')
/**
 * 密钥的状态。**三态**，不是布尔：
 * - `true` = 已配置；
 * - `false` = 确认没有；
 * - `null` = **还没问到**（还没读，或读失败了）。
 *
 * **为什么不能是布尔**：查询失败时后端给的是「不知道」，
 * 界面却显示「未配置」——那是**假话**，用户会去重新粘一遍密钥。
 * 与本文件里的 `failed` 约定同一个道理。
 */
const keyPresent = ref<boolean | null>(null)
/** 读密钥状态失败。 */
const keyFailed = ref(false)
/** 正在保存密钥。 */
const keySaving = ref(false)

/** 读密钥的存在状态。 */
async function loadKeyState() {
  keyFailed.value = false
  const r = await withToast(hasApiKey(), '查询模型密钥')
  // **读失败时保留原值**：不知道就是不知道，
  // 不能把「不知道」写成「没有」。
  if (r === null) {
    keyFailed.value = true
    return
  }
  keyPresent.value = r
}

/** 保存密钥。 */
async function onSaveKey() {
  keySaving.value = true
  try {
    const ok = await withToast(setApiKey(keyInput.value), '保存模型密钥')
    if (!ok) return
    keyInput.value = ''
    await loadKeyState()
  } finally {
    keySaving.value = false
  }
}

/** 删除密钥。 */
async function onDeleteKey() {
  const ok = await withToast(deleteApiKey(), '删除模型密钥')
  if (!ok) return
  await loadKeyState()
}

onMounted(() => {
  void load()
  void loadKeyState()
})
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

    <n-divider style="margin: 16px 0" />
    <n-space vertical size="small">
      <n-space align="center">
        <n-text strong>模型密钥</n-text>
        <n-tag v-if="keyFailed" type="warning" size="small">读取失败</n-tag>
        <n-tag v-else-if="keyPresent === true" type="success" size="small">已配置</n-tag>
        <n-tag v-else-if="keyPresent === false" type="default" size="small">未配置</n-tag>
        <n-tag v-else type="default" size="small">尚未查询</n-tag>
      </n-space>
      <n-text depth="3">
        密钥只写进系统钥匙串，不落库、不回显。删掉之后需要在模型服务方重新取一次。
      </n-text>
      <n-space align="center">
        <n-input
          v-model:value="keyInput"
          type="password"
          show-password-on="click"
          placeholder="粘贴模型服务的密钥"
          style="max-width: 480px"
          :disabled="keySaving"
        />
        <n-button type="primary" :loading="keySaving" :disabled="keyInput === ''" @click="onSaveKey">
          保存
        </n-button>
        <n-button :disabled="keyPresent !== true || keySaving" @click="onDeleteKey">删除</n-button>
      </n-space>
    </n-space>
    <n-text v-if="health" depth="3" style="display: block; margin-top: 12px">健康检查：{{ health }}</n-text>
  </n-card>
</template>
