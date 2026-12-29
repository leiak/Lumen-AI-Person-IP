<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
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
import { toastError, toastSuccess, withToast } from '../api/client'
import { useIpStore } from '../stores/ip'
import { usePromptStore } from '../stores/prompt'
import { useFeedbackStore } from '../stores/feedback'
import type { Settings } from '../types/models'

/**
 * 「设置与密钥」这两块只做两件事：**把后端的配置读回来**（验证前后端联通、
 * 归一化后的默认值确实是设计值），以及跑一次健康检查。
 * 真正的设置表单在 S1 之后补。
 *
 * 这一页另有**复盘摘要**与**提示词版本**两块（都在下面）——
 * 它们是**按人设**分的，与上面那两块互不依赖。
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

const ipStore = useIpStore()
const promptStore = usePromptStore()
const feedbackStore = useFeedbackStore()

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

/**
 * 复盘周期。**空 = 最近 7 天**（后端自己算）。
 */
const digestPeriod = ref('')

/** 跑一次复盘。 */
async function onBuildDigest() {
  const ipId = ipStore.currentId
  if (!ipId) {
    toastError('先在「人设配置」里选中一个人设')
    return
  }
  // **转圈状态用 store 上的 `building`**：页面不再自己维护一份。
  // 两份状态迟早会有一份是旧的——按钮还在转圈，而请求早就结束了。
  await feedbackStore.build(ipId, digestPeriod.value.trim() || null)
}

/** 新建一个提示词版本。 */
const versionBody = ref('')
/**
 * 新建版本的参数（字数区间）。空 = 用默认的。
 *
 * **要写成「下限-上限」**：只给一个数字（`1500 字`）后端**猜不出上下限**，
 * 当作「区间没写清」，质检**不做字数检查**。
 */
const versionWordRange = ref('')
/** 新建版本的参数（结构模板）。空 = 用默认的。 */
const versionStructure = ref('')

/** 新建一个提示词版本（**不自动启用**）。 */
async function onCreateVersion() {
  const ipId = ipStore.currentId
  if (!ipId) {
    toastError('先在「人设配置」里选中一个人设')
    return
  }
  // **参数拼成 JSON 文本**：后端认的是一个 JSON 对象，
  // 两个字段都没填就不给 `spec`（后端会当成「用默认的」）。
  const spec: Record<string, string> = {}
  if (versionWordRange.value.trim()) spec.wordRange = versionWordRange.value.trim()
  if (versionStructure.value.trim()) spec.structure = versionStructure.value.trim()
  const ok = await promptStore.createVersion(
    ipId,
    versionBody.value,
    Object.keys(spec).length > 0 ? JSON.stringify(spec) : null,
  )
  if (!ok) return
  versionBody.value = ''
  versionWordRange.value = ''
  versionStructure.value = ''
  toastSuccess('提示词版本已新建，启用后才会生效')
}

/** 启用一个提示词版本。 */
async function onActivateVersion(id: number) {
  const ok = await promptStore.activate(id)
  if (!ok) return
  toastSuccess('已切换生效版本')
}

/**
 * 这一页要显示的那份复盘（**属于当前选中的人设**的那一份）。
 *
 * **共享状态会串**：复盘摘要住在共享的 store 里，
 * 它属于**最后一次读的那个 id**（`viewedIpId`）。
 * 没人被选中时，store 上挂着的可能是**上一个人设**的复盘——
 * 那是别人的东西，不许显示。
 *
 * **`viewedIpId` 就是归属的凭据**：`load()` 一开始就把 `viewedIpId`
 * 设成它要读的那个 id——**换人设时（`viewedIpId` 变了）先把旧列表清空**，
 * **同一个人设重读时列表先留着**（留着的也是这个人设的旧数据，
 * 不存在「摆着别人家的东西」这回事）。
 * 所以「`viewedIpId` 等于当前人设」时，列表里的就是这个人设的。
 */
const digestOfCurrentIp = computed(() =>
  ipStore.currentId != null && feedbackStore.viewedIpId === ipStore.currentId
    ? feedbackStore.latest
    : null,
)

/**
 * 这一页要列的那些版本（**理由同 `digestOfCurrentIp`**）。
 */
const versionsOfCurrentIp = computed(() =>
  ipStore.currentId != null && promptStore.viewedIpId === ipStore.currentId
    ? promptStore.versions
    : [],
)

onMounted(async () => {
  // **设置与密钥的读互不依赖**：并起来发，别串成两趟。
  await Promise.all([load(), loadKeyState()])
  // **要有人设被选中**：版本与复盘都是**按人设**分的，
  // 没有选中就不知道该列谁的。
  await ipStore.loadIps()
  await ipStore.ensureSelected()
  const ipId = ipStore.currentId
  if (!ipId) return
  await Promise.all([promptStore.loadVersions(ipId), feedbackStore.load(ipId)])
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

    <n-divider style="margin: 16px 0" />

    <n-space vertical size="medium">
      <!--
        **空状态那四档**（`loading` → `failed` → `!loaded` → 空）的前提是
        **有一个读在飞或已经读过**：第三档说的「正在读取…」，
        只有在确实有读在飞的时候才是真话。

        **没人被选中时那个前提不成立**：本页的读是**按人设**发的，
        没有选中就没有读可发（`onMounted` 里 `if (!ipId) return`）——
        这时那一句「正在读取…」会**一直**停在屏幕上，
        而实际上什么也没在读。所以先判这一档。
      -->
      <n-space align="center">
        <n-text strong>复盘摘要</n-text>
        <n-text v-if="!ipStore.currentId" depth="3" style="font-size: 12px">还没有选中人设</n-text>
        <n-text v-else-if="feedbackStore.loading" depth="3" style="font-size: 12px">读取中</n-text>
        <n-tag v-else-if="feedbackStore.failed" type="warning" size="small">读取失败</n-tag>
        <n-text v-else-if="!feedbackStore.loaded" depth="3" style="font-size: 12px">正在读取…</n-text>
        <n-text v-else-if="!digestOfCurrentIp" depth="3" style="font-size: 12px">还没有复盘</n-text>
      </n-space>
      <n-text depth="3">
        复盘把一段时间里的发布数据与评论标签交给模型解读，产出一条给下一轮的写作指令。
        留空周期就是最近 7 天（含今天）。
      </n-text>
      <n-space align="center">
        <n-input
          v-model:value="digestPeriod"
          placeholder="周期，例：2026-12-18~2026-12-24（留空 = 最近 7 天）"
          style="max-width: 320px"
          :disabled="feedbackStore.building"
        />
        <n-button type="primary" :loading="feedbackStore.building" @click="onBuildDigest">生成复盘</n-button>
      </n-space>
      <n-card v-if="digestOfCurrentIp" size="small" :bordered="true">
        <n-space vertical size="small">
          <n-space align="center">
            <n-tag size="small" type="info">{{ digestOfCurrentIp.period }}</n-tag>
            <n-text depth="3" style="font-size: 12px">
              创建于 {{ digestOfCurrentIp.createdAt ?? '—' }}
            </n-text>
          </n-space>
          <n-text style="white-space: pre-wrap">{{ digestOfCurrentIp.summary }}</n-text>
          <n-text depth="2" style="white-space: pre-wrap">下一轮的指令：{{ digestOfCurrentIp.directives }}</n-text>
          <n-space v-if="digestOfCurrentIp.topTopics?.length" align="center">
            <n-text depth="3" style="font-size: 12px">表现好的话题</n-text>
            <n-tag v-for="t in digestOfCurrentIp.topTopics" :key="t" size="small" type="success">{{ t }}</n-tag>
          </n-space>
          <n-space v-if="digestOfCurrentIp.badTopics?.length" align="center">
            <n-text depth="3" style="font-size: 12px">表现差的话题</n-text>
            <n-tag v-for="t in digestOfCurrentIp.badTopics" :key="t" size="small" type="warning">{{ t }}</n-tag>
          </n-space>
        </n-space>
      </n-card>
    </n-space>

    <n-divider style="margin: 16px 0" />

    <n-space vertical size="medium">
      <n-space align="center">
        <n-text strong>提示词版本</n-text>
        <n-text v-if="!ipStore.currentId" depth="3" style="font-size: 12px">还没有选中人设</n-text>
        <n-text v-else-if="promptStore.loading" depth="3" style="font-size: 12px">读取中</n-text>
        <n-tag v-else-if="promptStore.failed" type="warning" size="small">读取失败</n-tag>
        <n-text v-else-if="!promptStore.loaded" depth="3" style="font-size: 12px">正在读取…</n-text>
        <n-text v-else-if="!versionsOfCurrentIp.length" depth="3" style="font-size: 12px">还没有版本</n-text>
      </n-space>
      <n-text depth="3">
        版本里可以写自然语言指令，也可以改字数区间与结构。
        同时只有一个版本生效；启用旧版本就是回滚。版本不能删。
      </n-text>
      <n-card size="small" title="新建版本" :bordered="true">
        <n-space vertical size="small">
          <n-input
            v-model:value="versionBody"
            type="textarea"
            placeholder="自然语言指令，例：开头直接给结论"
            :autosize="{ minRows: 2, maxRows: 6 }"
          />
          <n-space align="center">
            <n-input
              v-model:value="versionWordRange"
              placeholder="字数区间（例 1200-2000，留空用默认）"
              style="max-width: 200px"
            />
            <n-input
              v-model:value="versionStructure"
              placeholder="结构模板（留空用默认）"
              style="max-width: 260px"
            />
          </n-space>
          <n-button type="primary" @click="onCreateVersion">新建版本</n-button>
        </n-space>
      </n-card>
      <n-card v-for="v in versionsOfCurrentIp" :key="v.id" size="small" :bordered="true">
        <n-space vertical size="small">
          <n-space align="center">
            <n-tag size="small" :type="v.isActive ? 'success' : 'default'">{{ v.version }}</n-tag>
            <n-tag v-if="v.isActive" size="small" type="success">生效中</n-tag>
            <n-text depth="3" style="font-size: 12px">
              创建于 {{ v.createdAt ?? '—' }}
            </n-text>
          </n-space>
          <n-text v-if="v.body" style="white-space: pre-wrap">{{ v.body }}</n-text>
          <n-text v-else depth="3" style="font-size: 12px">（没有自然语言指令）</n-text>
          <n-button v-if="!v.isActive" size="small" @click="onActivateVersion(v.id)">启用这个版本</n-button>
        </n-space>
      </n-card>
    </n-space>

    <n-text v-if="health" depth="3" style="display: block; margin-top: 12px">健康检查：{{ health }}</n-text>
  </n-card>
</template>
