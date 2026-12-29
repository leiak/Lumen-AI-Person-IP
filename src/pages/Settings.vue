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
  const ok = await feedbackStore.build(ipId, digestPeriod.value.trim() || null)
  // **成功要给一句确认**：复盘**每次都要过一次日额度闸门**，
  // 而界面上**不一定看得出变化**——
  // 卡片显示的是 `latest`（`digests[0]`，
  // 后端按 `period DESC` 排的**周期最新**那条）。
  // 填**旧周期**跑复盘时，新跑出来的那条周期更早，
  // **排在周期更晚的那条后面**：**已经有一条周期更晚的**时候，
  // 卡片一个字都没变（没有的话，那条自己就是最新，
  // 卡片显示的是它的**新内容**）。
  // 走**默认周期**（最近 7 天，含今天）时，那条是**周期最新**的
  // （**除非用户填过更晚的周期**），排在最前面，卡片**会**换成新的摘要。
  // 不说话的话，用户只当白扣了一次额度。
  //
  // **失败不用自己弹**：`withToast` 已经弹过错误了。
  //
  // **这句是中性提示**，不带冒号。
  if (ok) toastSuccess('复盘摘要已生成')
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
/**
 * **正在新建或启用版本**（在途保护）。
 *
 * **为什么页面自己维护这一份**：这两个动作**都是写操作**，
 * 而它们的请求**不是幂等的**——版本名是 `v{count+1}` 算出来的，
 * 非原子：连点两下**可能真的建出两条**，而两条还可能撞名。
 * 「生成复盘」有 store 上的 `building` 挡着，这两个没有。
 *
 * **不改 store 的对外契约**：这里只是页面上的在途标记，
 * store 那边不用多一个字段。
 */
const versionSaving = ref(false)

/** 新建一个提示词版本（**不自动启用**）。 */
async function onCreateVersion() {
  const ipId = ipStore.currentId
  if (!ipId) {
    toastError('先在「人设配置」里选中一个人设')
    return
  }
  versionSaving.value = true
  try {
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
  } finally {
    versionSaving.value = false
  }
}

/** 启用一个提示词版本。 */
async function onActivateVersion(id: number) {
  versionSaving.value = true
  try {
    const ok = await promptStore.activate(id)
    if (!ok) return
    toastSuccess('已切换生效版本')
  } finally {
    versionSaving.value = false
  }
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

/**
 * **当前人设的名字**（界面上指认「这是哪个人设的数据」）。
 *
 * **从 `ipStore.ips` 里找，不动 store 的契约**：那份列表是现成的
 * （`loadIps()` 读回来的），当前人设的名字就在里面。
 * 找不到就当没有——**不拿「未知」当「有名字」**。
 */
const currentIpName = computed(() => {
  const id = ipStore.currentId
  if (id == null) return null
  return ipStore.ips.find((p) => p.id === id)?.name ?? null
})

/**
 * 当前人设名下的**其它周期**（不含卡片上正展示的那一条）。
 *
 * **为什么要列出来**：卡片上展示的是 `latest`（= `digests[0]`，
 * 后端按 `period DESC` 排的**周期最新**那条）。
 * 用户填一个**旧周期**跑复盘时，新复盘排在后面——
 * 复盘真跑了、额度也真扣了，而**卡片一个字都没变**。
 * 把其它周期列出来，用户才看得见「刚才那条存在哪儿」。
 *
 * **归属校验一个字都不能少**（理由同 `digestOfCurrentIp`）：
 * `viewedIpId` 不是当前人设时，这份列表**不是**他的。
 */
const otherDigests = computed(() =>
  ipStore.currentId != null && feedbackStore.viewedIpId === ipStore.currentId
    ? feedbackStore.digests.slice(1)
    : [],
)

/**
 * 读**按人设分**的那两份数据（提示词版本、复盘摘要）。
 *
 * **没有选中人设就不读**：这两份数据都是**按人设**分的，
 * 没有选中就不知道该读谁的——发了也是读别人家的。
 * （那一档在界面上是「还没有选中人设」，
 * 详见 `src/stores/prompt.ts` 的 `loaded` 注释里「为什么必须有那一档」。）
 *
 * **`onMounted` 与「重新读取」都走这里**。
 */
async function loadIpScopedData() {
  const ipId = ipStore.currentId
  if (!ipId) return
  await Promise.all([promptStore.loadVersions(ipId), feedbackStore.load(ipId)])
}

/**
 * 「重新读取」：**后端配置**与**按人设的那两份**一起重读。
 *
 * **为什么把按人设的那两份也带上**：设置卡右上角这个按钮
 * 原本只重读后端配置，而版本与复盘挂在下面那两张卡上——
 * 那两张卡读失败时，用户**没有别的入口**，只能整个页面刷新。
 */
async function reloadAll() {
  await Promise.all([load(), loadIpScopedData()])
}

/**
 * 两张卡共用的**状态档**（五档）。
 *
 * **档位顺序一个字都不能改**：
 * 「还没有选中人设」→ 读取中（`loading`）→ 读取失败（`failed`）
 * → 正在读取…（`!loaded`）→ 空。
 * 顺序背后的理由写在 `src/stores/prompt.ts` 与
 * `src/stores/feedback.ts` 的 `loaded` 注释里——**别在这里另讲一套**。
 *
 * **为什么抽成函数**：两个 store 的档位语义**必须完全一致**，
 * 手抄两份迟早漂（顺序或文案差一个字，界面就开始说错话）。
 *
 * **「还没有选中人设」是页面级的那一档**：有没有选中人设
 * store 不知道（人设的选中状态住在 `src/stores/ip.ts` 里）。
 *
 * @param loading    store 正在读
 * @param failed     上一次读失败
 * @param loaded     这个 store 问过了（成功、失败、被顶掉都算）
 * @param hasData    归属校验之后**有没有**数据
 * @param emptyText  没有数据那一档的文案
 */
function ipScopedState(
  loading: boolean,
  failed: boolean,
  loaded: boolean,
  hasData: boolean,
  emptyText: string,
): ScopedState {
  if (!ipStore.currentId) return { kind: 'text', text: '还没有选中人设' }
  if (loading) return { kind: 'text', text: '读取中' }
  if (failed) {
    return {
      kind: 'tag',
      text: '读取失败',
      type: 'warning',
      // **失败那一档要告诉用户怎么重试**：光挂一个标签，
      // 用户没法重试——那两张卡上都没有刷新按钮，
      // 入口是**页面右上角**那个「重新读取」。
      // （**别把这一句塞进标签里**：标签会被撑成好长一串。）
      hint: '点页面右上角的「重新读取」重试',
    }
  }
  if (!loaded) return { kind: 'text', text: '正在读取…' }
  // **有数据就不说话**：最后一档是「还没有…」，
  // 有数据时说它就是**假话**。文本给空串，模板据此不渲染。
  if (hasData) return { kind: 'text', text: '' }
  return { kind: 'text', text: emptyText }
}

/** 两张卡的状态档（形状见 `ipScopedState`）。 */
type ScopedState = {
  /** `tag` 渲染成标签，`text` 渲染成灰色小字。 */
  kind: 'tag' | 'text'
  /** 这一档的文案（空串 = 什么都不说）。 */
  text: string
  /** 标签的颜色（只有 `tag` 那一档用得上）。 */
  type?: 'warning'
  /** 标签旁边的小字（告诉用户怎么重试）。 */
  hint?: string
}

/** 复盘摘要那张卡的状态档。 */
const digestState = computed(() =>
  ipScopedState(
    feedbackStore.loading,
    feedbackStore.failed,
    feedbackStore.loaded,
    digestOfCurrentIp.value != null,
    '还没有复盘',
  ),
)

/** 提示词版本那张卡的状态档。 */
const versionState = computed(() =>
  ipScopedState(
    promptStore.loading,
    promptStore.failed,
    promptStore.loaded,
    versionsOfCurrentIp.value.length > 0,
    '还没有版本',
  ),
)

onMounted(async () => {
  // **设置与密钥的读互不依赖**：并起来发，别串成两趟。
  await Promise.all([load(), loadKeyState()])
  // **要有人设被选中**：版本与复盘都是**按人设**分的，
  // 没有选中就不知道该列谁的。
  await ipStore.loadIps()
  await ipStore.ensureSelected()
  await loadIpScopedData()
})
</script>

<template>
  <n-card title="设置" :bordered="false">
    <template #header-extra>
      <n-space>
        <n-button size="small" @click="reloadAll">重新读取</n-button>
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
        没有选中就没有读可发（`loadIpScopedData` 里 `if (!ipId) return`）——
        这时那一句「正在读取…」会**一直**停在屏幕上，
        而实际上什么也没在读。所以先判这一档。

        **这五档由 `ipScopedState` 统一算**：两张卡共用同一个函数，
        手抄两份迟早漂（理由见那个函数的注释）。
      -->
      <n-space align="center">
        <n-text strong>复盘摘要</n-text>
        <!--
          **指认一下这是谁的数据**：用户有多个人设时，
          界面上原来没有任何东西说这两张卡属于谁。
        -->
        <n-text v-if="currentIpName" depth="3" style="font-size: 12px">
          当前人设：{{ currentIpName }}
        </n-text>
        <!--
          **五档**（`digestState`）：档位顺序与文案见 `ipScopedState` 的注释。
          「读取失败」那一档**旁边补一句小字**告诉用户怎么重试——
          那两张卡上都没有刷新按钮，入口是**页面右上角**那个「重新读取」。
        -->
        <n-tag
          v-if="digestState.kind === 'tag'"
          :type="digestState.type ?? 'default'"
          size="small"
        >{{ digestState.text }}</n-tag>
        <n-text v-else-if="digestState.text" depth="3" style="font-size: 12px">
          {{ digestState.text }}
        </n-text>
        <n-text v-if="digestState.hint" depth="3" style="font-size: 12px">
          {{ digestState.hint }}
        </n-text>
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
      <!--
        **其它周期**：卡片上展示的是**周期最新**的那一条
        （`latest` = `digests[0]`，后端按 `period DESC` 排）。
        用户填一个**旧周期**跑复盘时，新跑出来的那条排在后面——
        复盘真跑了、额度也真扣了，而卡片一个字都没变。
        把其它周期列出来，用户才看得见「刚才那条存在哪儿」。
        （**只列周期文本**，不展开摘要。）
      -->
      <n-space v-if="otherDigests.length" vertical size="small">
        <n-text depth="3" style="font-size: 12px">其它周期</n-text>
        <n-text v-for="d in otherDigests" :key="d.id" depth="3" style="font-size: 12px">
          {{ d.period }}
        </n-text>
      </n-space>
    </n-space>

    <n-divider style="margin: 16px 0" />

    <n-space vertical size="medium">
      <n-space align="center">
        <n-text strong>提示词版本</n-text>
        <!-- **同样指认一下这是谁的数据**（理由同上面那张卡）。 -->
        <n-text v-if="currentIpName" depth="3" style="font-size: 12px">
          当前人设：{{ currentIpName }}
        </n-text>
        <!-- **五档**（`versionState`）：口径与 `digestState` 完全一致。 -->
        <n-tag
          v-if="versionState.kind === 'tag'"
          :type="versionState.type ?? 'default'"
          size="small"
        >{{ versionState.text }}</n-tag>
        <n-text v-else-if="versionState.text" depth="3" style="font-size: 12px">
          {{ versionState.text }}
        </n-text>
        <n-text v-if="versionState.hint" depth="3" style="font-size: 12px">
          {{ versionState.hint }}
        </n-text>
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
          <!--
            **在途保护**：`versionSaving` 期间按钮转圈并禁用——
            连点「新建版本」会**真的建出两条**，而版本名是
            `v{count+1}` 算出来的（非原子），两条还可能撞名。
          -->
          <n-button
            type="primary"
            :loading="versionSaving"
            :disabled="versionSaving"
            @click="onCreateVersion"
          >新建版本</n-button>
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
          <!-- **在途保护**：同「新建版本」（`versionSaving`）。 -->
          <n-button
            v-if="!v.isActive"
            size="small"
            :loading="versionSaving"
            :disabled="versionSaving"
            @click="onActivateVersion(v.id)"
          >启用这个版本</n-button>
        </n-space>
      </n-card>
    </n-space>

    <n-text v-if="health" depth="3" style="display: block; margin-top: 12px">健康检查：{{ health }}</n-text>
  </n-card>
</template>
