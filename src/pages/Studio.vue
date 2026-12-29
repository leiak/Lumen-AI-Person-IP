<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { NAlert, NButton, NCard, NEmpty, NInput, NSpace, NTabPane, NTabs, NTag, NText } from 'naive-ui'
import { useArticleStore } from '../stores/article'
import { useIpStore } from '../stores/ip'
import { useMaterialStore } from '../stores/material'
import { usePromptStore } from '../stores/prompt'
import { useVariantStore } from '../stores/variant'
import { PLATFORMS } from '../api/article'
import { ARTICLE_STATUS_LABELS, articleStatusTagType, PLATFORM_LABELS } from '../types/models'
import type { Platform } from '../types/models'
import { toastError } from '../api/client'

const ip = useIpStore()
const mat = useMaterialStore()
const art = useArticleStore()
const varStore = useVariantStore()
const promptStore = usePromptStore()

/**
 * 正文编辑框的 DOM 引用。
 *
 * **用原生 `<textarea>` 而不是 `NInput`**：局部重写要拿选区下标
 * （`selectionStart` / `selectionEnd`），naive-ui 的 `NInput` 不把
 * 这个作为稳定接口暴露出来，跨版本就可能取不到。
 * 原生 textarea 的选区下标是浏览器标准行为，
 * 而且**正好是 UTF-16 code unit 下标**——后端要的就是这个。
 */
const bodyEl = ref<HTMLTextAreaElement | null>(null)

/**
 * **标题草稿。草稿在 store 里**，这里只是它的读写口。
 *
 * **为什么不能是页面本地的 ref**：草稿放页面里时，切换路由会把组件销毁，
 * 那个 ref 跟着没了 → 用户刚敲的字**静默丢失**，没有任何提示。
 * store 是**跨路由存活**的，草稿跟着它走 →
 * 离开页面再回来，编辑框里还是刚才那段。
 */
const draftTitle = computed({
  get: () => art.draftTitle,
  set: (v: string) => { art.draftTitle = v },
})
/**
 * **正文草稿。草稿在 store 里**（理由同 `draftTitle`）。
 *
 * 生成期间它装的是**正在流式产出的正文**。
 */
const draftBody = computed({
  get: () => art.draftBody,
  set: (v: string) => { art.draftBody = v },
})
/** 选中的素材 id；`null` = 不带素材生成。 */
const materialId = ref<number | null>(null)
/** 正在保存。 */
const saving = ref(false)

/** 当前人设 id。 */
const ipId = computed(() => ip.currentId)
/**
 * 当前这篇文章用的是哪个提示词版本（**只显示版本名**）。
 *
 * **`null` = 当时没有生效版本**：那篇文章是**没有版本**的时候生成的，
 * 显示成「无」比显示成空标签更清楚。
 *
 * **找不到就显示 `#id`**：版本列表没加载出来时（用户直接进了创作台）
 * 至少还能看出是哪一条，而不是一片空白。
 *
 * **归属校验（现在要这一层）**：版本列表住在**共享的** store 里，
 * 它属于**最后一次读的那个人设**（`viewedIpId`）——
 * 别人读过的列表会顶掉当前人设的那份。
 * 归属凭据就是 `viewedIpId`：它不等于当前人设时，
 * 手上那份列表**不是**这篇文章所在人设的，
 * 拿它当答案就是串人设 ⇒ 那一档按「没有生效版本」处理。
 */
const promptVersionLabel = computed(() => {
  const id = art.current?.promptId
  if (!id) return '无'
  if (promptStore.viewedIpId !== ipId.value) return '无'
  return promptStore.versions.find((v) => v.id === id)?.version ?? `#${id}`
})
/** 创作台只看前 20 条素材，够用又不至于把左栏撑爆。 */
const usableMaterials = computed(() => mat.materials.slice(0, 20))
/**
 * 顶部那条提示的文案。
 *
 * **「没有人」与「没选中」是两回事**：
 * - **正在新建**（`ip.isDraftingNew`）：人设**已经在建了**，只是还没存下来；
 * - **没选中**：可能是压根没人设，也可能是没选。
 *
 * **创作台分不清这两种**：人设列表只在「人设配置」页与「素材」页拉过
 * （`src/stores/ip.ts` 的 `loadIps()`），创作台**没拉过**——
 * 所以这里**只说「没选中」**，把「人设配置」指过去，
 * **不替用户断言「还没有人设」**：
 * 那是拿「不知道」说成「没有」，与 `src/pages/Settings.vue` 的 `failed` 同一类错。
 *
 * **但也不能指一条死路**：一个人设都还没有的用户看到「选一个」是选不着的，
 * 所以文案里带上「一个都还没有就新建一个」——
 * 那是**指引**，不是**断言**（没有说「现在一个都没有」）。
 */
const ipHint = computed(() => {
  if (ip.isDraftingNew) {
    return '正在新建人设：先到「人设配置」把新建的这个存下来，再回来生成'
  }
  return '还没有选中人设：先到「人设配置」挑一个（一个都还没有就新建一个），再回来生成'
})

/** 质检面板每一行的三种状态。 */
type QcState = 'ok' | 'warn' | 'info'

/**
 * 质检面板的五行。
 *
 * **相似度一行不判对错**：阈值是后端的 `similarity::SIMILARITY_THRESHOLD`，
 * 前端再抄一份就会漂移——抄的值一旦过期，界面显示「合格」而实际偏高，
 * 是比不显示更糟的错。判定结论由后端写在 `notes` 里，前端原样显示。
 *
 * **字数一行判对错**：结论由后端算好放在 `wordsOk` 里，
 * 前端不自己比区间（比了也会漂移）。
 */
const qcRows = computed<{ label: string; state: QcState; detail: string }[]>(() => {
  const r = art.report
  if (!r) return []
  return [
    { label: '字数', state: r.wordsOk ? 'ok' : 'warn', detail: `${r.words} 字` },
    {
      label: '禁用词',
      state: r.blocked ? 'warn' : 'ok',
      detail: r.blocked ? `命中 ${r.bannedHits.join('、')}` : '未命中',
    },
    { label: '结构', state: r.structureOk ? 'ok' : 'warn', detail: r.structureOk ? '完整' : '不完整' },
    {
      label: '相似度',
      state: 'info',
      detail:
        r.simScore === null ? '没有可比的历史文章' : `最高 ${(r.simScore * 100).toFixed(0)}%`,
    },
    {
      label: '人设',
      state: r.personaChecked ? (r.personaOk ? 'ok' : 'warn') : 'info',
      detail: r.personaChecked ? (r.personaOk ? '一致' : '跑偏') : '未检查',
    },
  ]
})

/**
 * 质检面板右上角那个标签。
 *
 * **它原先在说假话**：只看「有没有禁用词」，
 * 字数不够、结构不完整、人设跑偏时它照样说「通过」。
 *
 * **按 `qcRows` 算**：
 * - 有禁用词 → `error` / 「有禁用词」；
 * - 别的行有 `warn` → `warning` / 「需确认」；
 * - **没有 `warn` 行** → `success` / 「通过」。
 *
 * **相似度那一行恒为 `info`**，不算 `warn`（它不判对错）；
 * 人设那一行在「未检查」时也是 `info`——
 * **「没查过」不算「没通过」**，所以标签这时仍显示「通过」
 * （**这是已登记的推迟项**，本切片不改 `qcTag` 的行为）。
 */
const qcTag = computed<{ type: 'error' | 'warning' | 'success'; text: string }>(() => {
  if (art.report?.blocked) return { type: 'error', text: '有禁用词' }
  if (qcRows.value.some((r) => r.state === 'warn')) return { type: 'warning', text: '需确认' }
  return { type: 'success', text: '通过' }
})

/** 当前选中的平台。 */
const activePlatform = ref<Platform>('wechat')

/**
 * 正在生成的那个平台的显示名（**没有在生成时是空串**）。
 *
 * **为什么在脚本里算**：模板里写
 * `PLATFORM_LABELS[varStore.streamingPlatform]` 要先判空再取下标，
 * 而 `varStore.streamingPlatform` 是 `Platform | null`——
 * 判空与取下标分成两次属性访问，类型收窄不一定认。
 */
const streamingLabel = computed(() =>
  varStore.streamingPlatform ? PLATFORM_LABELS[varStore.streamingPlatform] : '',
)

/**
 * 四个平台各自的展示数据。
 *
 * **为什么预先拼好**：模板里直接写 `varStore.variantOf(p)!.title` 会带
 * 非空断言（`!`），而模板表达式里的 `!` 靠的是 TS 的编译期处理，
 * 不如在脚本里算干净。**模板里只读普通字段。**
 */
const platformCards = computed(() =>
  PLATFORMS.map((p) => {
    const v = varStore.variantOf(p)
    return {
      platform: p,
      label: PLATFORM_LABELS[p],
      /** 这一版已经生成好了。 */
      hasVersion: v !== undefined,
      title: v?.title ?? '',
      contentMd: v?.contentMd ?? '',
      wordCount: v?.wordCount ?? 0,
      /** 这一版正在流式产出。 */
      streaming: varStore.streamingPlatform === p,
      streamingText: varStore.streamingPlatform === p ? varStore.streaming : '',
    }
  }),
)

/**
 * 当前编辑框里的内容与库里那篇**是不是不一样**。
 *
 * **为什么要它**：局部重写的选区下标是**编辑器内容**里的位置，
 * 而后端把它当成**库里已保存的正文**里的位置去换算
 * （`regenerate_section` 用的是 `article.content_md`）。
 * 两者不一样时，后端改的是**另一段**；
 * 而重写成功后 store 会把编辑框整体换成后端返回的那篇——
 * 用户没保存的改动就这样**被静默丢掉**。
 *
 * **标题也算**：重写成功后 `applyReady` 会换掉 `current`，
 * 编辑框里的标题草稿也会跟着回到库里的那个。
 *
 * **没有正在编辑的文章时不算脏**：没有东西可丢。
 *
 * **生成中也不算脏**：那时编辑框里装的是**正在生成的正文**，
 * 不是用户改出来的东西——拿它跟库里那篇比，比出来的差异是假的。
 */
const dirty = computed(() => {
  const a = art.current
  if (!a) return false
  // **生成中不算脏**：那时编辑框里装的是**正在生成的正文**，
  // 不是用户改出来的东西——拿它跟库里那篇比，比出来的差异是假的。
  if (art.generating) return false
  return draftTitle.value !== a.title || draftBody.value !== a.contentMd
})
/**
 * **未保存改动的统一提示**。
 *
 * **两个通道用同一个字符串**：红条上写什么，弹出来就是什么。
 * （`src/stores/article.ts` 里是同一处做法。）
 *
 * **半角冒号**：这是错误文案，冒号用「: 」。
 */
const DIRTY_HINT = '正文有未保存的改动: 先保存，再生成或重写选中段'

/**
 * 本地「正在发起生成」。
 *
 * **`art.generating` 要等 `ensureListening()` 那次 await 结束才为真**：
 * store 里 `pendingGenerates` 是在 `await ensureListening()` **之后**才加的
 * （`src/stores/article.ts`），而 `ensureListening()` 首次可能要等一次真实 IPC。
 * 那段窗口里 `art.generating` 还是 false，编辑框能敲字，
 * 而生成结束时整篇换掉 → 那几毫秒里敲进去的字会丢。
 * 这个 ref 从**点按钮那一刻**起就把编辑框锁上。
 */
const starting = ref(false)

/**
 * 质检面板底下那行说明。
 *
 * **面板显示的是最近一次「生成 / 重写 / 保存」时的报告**：编辑正文不重算——
 * 后端只在**保存**、**生成**与**重写**时算质检，前端不自己算
 * （自己算会与后端漂移）。
 *
 * **界面必须说明这一点**：不然用户把正文删到 50 字，
 * 面板还写着「1200 字 / 通过」，与编辑框里的内容对不上。
 */
const qcNote = computed(() => {
  if (!art.report) return ''
  if (dirty.value) {
    return '这份报告是最近一次生成、重写或保存时算的；正文改过还没保存，保存后才会重算。'
  }
  return '这份报告是最近一次生成、重写或保存时算的。'
})

/**
 * 人设切换时重新拉文章与素材。
 *
 * `immediate: true` 覆盖「打开页面时人设已经选好了」这一种
 * （`currentId` 是异步加载的，首帧可能是 `null`）。
 */
watch(
  () => ip.currentId,
  async (id) => {
    if (id == null) return
    // **换人设就把上一个人设的素材收回来**：`materialId` 是素材的 id，
    // 而素材**属于某一个人设**——换过人设后它还留在那儿，
    // 点「生成」会被后端拒掉（后端校验素材归属，`load_material_for`）。
    materialId.value = null
    // **两次拉取并行**：互不依赖，串行只是白等一轮。
    await Promise.all([art.loadArticles(id), mat.loadMaterials(id)])
  },
  { immediate: true },
)

/**
 * **版本名要靠列表才拿得到**：直接进创作台时列表是空的，
 * 标签会退化成「#12」——切人设时顺手读一次版本列表。
 */
watch(
  () => ipId.value,
  (id) => {
    if (id) void promptStore.loadVersions(id)
  },
  { immediate: true },
)

/**
 * **草稿的生命周期归 store 管**，页面这边**不再 watch** `art.streaming`
 * 与 `art.current`。
 *
 * - 「`current` 变 null 就清空编辑框」由 store 的 `loadArticles()`
 *   （换人设 → `syncDraft(null)`）承担；
 * - 「`current` 变了就换成那篇的标题正文」由 store 的 `selectArticle()`
 *   与 `applyReady()`（→ `syncDraft(那篇)`）承担；
 * - 「流式正文实时灌进编辑框」由 store 的 `onChunk()` 承担。
 *
 * **删掉 watch 之后，「切回创作台时编辑框是空的」这个老问题不会回来**：
 * 草稿在 store 里，store 跨路由存活，编辑框的内容跟着 store 走。
 */

/**
 * 发起生成。
 *
 * **有未保存的改动就不许生成**：生成出来的是**新的一篇**，
 * 生成结束时 `current` 被整体换掉 → 编辑框里没保存的改动**被静默丢掉**。
 *
 * **按钮不置灰**：置灰了用户只当按钮坏了；这里开口说话，
 * 告诉他「先保存」（与「重写选中段」同一个口径）。
 */
async function onGenerate() {
  const id = ipId.value
  if (id == null) {
    toastError('先在「人设配置」里选一个人设')
    return
  }
  if (art.generating) return
  if (dirty.value) {
    toastError(DIRTY_HINT)
    return
  }
  // **从点按钮那一刻就把编辑框锁上**（见 `starting` 的注释）。
  starting.value = true
  try {
    await art.generate(id, materialId.value)
  } finally {
    starting.value = false
  }
}

/** 取消生成。 */
async function onCancel() {
  await art.cancel()
}

/** 保存草稿。 */
async function onSave() {
  if (!art.current) {
    toastError('还没有可保存的文章')
    return
  }
  // **记下正在保存的是哪一篇**：保存是异步的，期间用户可能换文章。
  // 保存成功后只有**仍是同一篇**才作废版本 —— 否则会把**另一篇**的版本
  // 从界面上抹掉（库里还在，界面忘了 → 之后会白调一次模型）。
  const savingId = art.current.id
  saving.value = true
  try {
    const ok = await art.save(draftTitle.value, draftBody.value)
    // **保存成功 → 旧的平台版本作废**：
    // 后端 `save_draft` 会清掉 `article.variants` 那一列（正文变了，
    // 旧稿就是过期稿）。前端不清的话，界面显示的还是旧正文改出来的那几版，
    // 用户一点「复制」复制到的是**已经不对了**的稿子。
    if (ok && art.current?.id === savingId) varStore.invalidate()
  } finally {
    saving.value = false
  }
}

/**
 * 重写选中的那一段。
 *
 * 选区下标是 **UTF-16 code unit**，**原样**传给后端——
 * 前端不换算，后端换算成字节偏移（`generate::utf16_to_byte_offset`）。
 */
async function onRewrite() {
  const el = bodyEl.value
  if (!el) return
  if (!art.current) {
    toastError('先打开一篇文章')
    return
  }
  // **有未保存的改动就不许重写**：选区下标是**编辑器内容**里的位置，
  // 后端却按**库里那篇**的正文去换算 → 改错段；
  // 而且重写成功后编辑框会被整体换掉，用户没保存的改动**被静默丢掉**。
  //
  // 按钮已经置灰，这里再自保一道（函数本身也要经得起直接调用）。
  if (dirty.value) {
    toastError(DIRTY_HINT)
    return
  }
  const start = el.selectionStart
  const end = el.selectionEnd
  if (start === end) {
    toastError('先选中要重写的一段')
    return
  }
  await art.rewriteSection(start, end)
}

/**
 * 打开某个平台的版本（**有缓存就不调模型**）。
 *
 * **切 tab 就调它**：产品决定是「点哪个平台才调一次模型」——
 * 用户点开小红书这一版就是要它。**有缓存就直接复用**（不再花钱）。
 *
 * **没打开文章就说一句**：这个按钮在没选文章时也摆着，
 * 点了不吭声的话，用户只会当按钮坏了。
 * （与 `onRegenerate` / `onExport` 同一口径。）
 */
async function openFor(p: Platform): Promise<void> {
  const id = art.current?.id
  if (id == null) {
    toastError('先打开一篇文章')
    return
  }
  await varStore.openPlatform(id, p)
}

/**
 * tab 切换。
 *
 * **不用 `v-model:value`**：`n-tabs` 的值类型是 `string | number`，
 * 而平台是四个字面量的联合类型——用 `v-model` 的话，
 * 更新事件给回来的是 `string`，赋给 `Ref<Platform>` 过不了类型检查。
 * 这里改成 `:value` + `@update:value`，并且**只认那四个平台**
 * （别的值直接忽略，不去硬转）。
 */
function onTabChange(v: string): void {
  const p = PLATFORMS.find((x) => x === v)
  if (!p) return
  activePlatform.value = p
  void openFor(p)
}

/** 重新生成某个平台的版本（**总是调模型**）。 */
async function onRegenerate(p: Platform): Promise<void> {
  const id = art.current?.id
  if (id == null) {
    toastError('先打开一篇文章')
    return
  }
  await varStore.regenerate(id, p)
}

/** 复制某个平台的版本。 */
async function onCopy(p: Platform): Promise<void> {
  await varStore.copyVariant(p)
}

/** 导出某个平台的版本为 `.md` 文件。 */
async function onExport(p: Platform): Promise<void> {
  const id = art.current?.id
  if (id == null) {
    toastError('先打开一篇文章')
    return
  }
  await varStore.exportVariant(id, p)
}

/**
 * 打开文章时读它已缓存的平台版本；**文章被关掉时清空整张卡片**。
 *
 * **为什么读缓存**：点某个平台时如果已经有那一版，**直接显示**，
 * 不重复调模型（用户已经付过一次钱了）。
 *
 * **为什么 `id == null` 要清空**：换人设时 `art.current` 会被清成 `null`
 * （`stores/article.ts` 的 `loadArticles`）。不清的话，卡片继续显示
 * 上一篇（**另一个人设**）的稿子，用户点「复制」复制到的是那篇的东西，
 * 且全程没有任何报错。
 */
watch(
  () => art.current?.id,
  (id) => {
    if (id == null) {
      varStore.reset()
      return
    }
    void varStore.loadVariants(id)
  },
  { immediate: true },
)
</script>

<template>
  <!--
    **这一层用普通 flex 容器，是布局的需要**：创作台要三栏
    （素材与文章 / 正文 / 质检），中间那栏要能伸展（`flex: 1`），
    `n-space` 给不了这种控制。

    **顺带把 `n-space` 的重复 key 说清楚**：naive-ui 的 `n-space` 给**每一个**
    子元素都包一层 `<div key="1">`——所有壳子的 key 都一样。
    Vue 的重复键检查**只在「keyed diff」那条分支上跑**：
    头尾两次同步把子元素配平了，剩下的就直接挂载，**不查**重复键；
    只有剩下**两个以上**壳子落进那条分支，才会报
    「Duplicate keys found during update」。
    **条件渲染（`v-if`）的子元素是元凶**：它变成 Comment，
    会把头尾同步打断，让中间的壳子落进那条分支。
    本页的 `n-space` 里条件渲染的子元素**一个都没有** → 不会报。
  -->
  <div style="display: flex; flex-direction: column; gap: 16px">
    <n-alert v-if="art.lastError" type="error" :show-icon="false">
      {{ art.lastError }}
    </n-alert>
    <!--
      **没选人设时要看得见**：不然用户点「生成」只得到一句弹窗，
      页面看上去一切正常，像按钮坏了。
    -->
    <n-alert v-if="ipId === null" type="warning" :show-icon="false">
      {{ ipHint }}
    </n-alert>

    <div style="display: flex; gap: 16px; align-items: flex-start">
      <n-space vertical size="medium" style="width: 300px; flex: none">
        <n-card title="素材" size="small">
          <n-space vertical size="small">
            <n-button
              size="small"
              :type="materialId === null ? 'primary' : 'default'"
              @click="materialId = null"
            >
              不带素材
            </n-button>
            <n-button
              v-for="m in usableMaterials"
              :key="m.id"
              size="small"
              :type="materialId === m.id ? 'primary' : 'default'"
              style="text-align: left"
              @click="materialId = m.id"
            >
              {{ m.title }}
            </n-button>
          </n-space>
          <!--
            **空状态放在 `n-space` 外面**：让它独占一整行。
            （`n-space` 的重复 key 警告是全仓既有的开发期噪音，与这里无关。）
          -->
          <n-empty v-if="usableMaterials.length === 0" description="素材库还是空的" size="small" />
        </n-card>

        <n-card title="文章" size="small">
          <n-space vertical size="small">
            <!--
              **生成中不许换文章**：`selectArticle` 里已经有一道守卫会开口说话，
              这里再置灰一道，是为了让「不能点」这件事**看得见**——
              按钮亮着却点不动，用户只会当它坏了。

              **`starting` 也算**：从点「生成」到 `ensureListening()` 返回之间，
              列表还能点就会让用户「刚选中的那篇」被生成结果顶掉——
              那个选择被静默覆盖，界面还不提示。
            -->
            <n-button
              v-for="a in art.articles"
              :key="a.id"
              size="small"
              :type="art.current?.id === a.id ? 'primary' : 'default'"
              :disabled="art.generating || starting"
              style="text-align: left"
              @click="art.selectArticle(a.id)"
            >
              <!--
                **状态标签**：文章在哪一步（草稿 / 已批准 / 已发布），
                用户不点进去是看不到的——而「能不能回填」就取决于它。
              -->
              <n-tag :type="articleStatusTagType(a.status)" size="small" style="margin-right: 6px">
                {{ ARTICLE_STATUS_LABELS[a.status] }}
              </n-tag>
              {{ a.title }}
            </n-button>
          </n-space>
          <!-- **空状态放在 `n-space` 外面**，理由同上（独占一整行）。 -->
          <n-empty v-if="art.articles.length === 0" description="还没有文章" size="small" />
        </n-card>
      </n-space>

      <n-space vertical size="medium" style="flex: 1; min-width: 0">
        <n-card title="正文" size="small">
          <template #header-extra>
            <n-space>
              <n-button
                size="small"
                type="primary"
                :loading="art.generating || starting"
                @click="onGenerate"
              >
                生成
              </n-button>
              <!--
                **只有草稿才能点「批准」**：状态机是
                `draft → approved → published`，一步只走一格。
                「已批准」的文章再点一次批准，后端是**幂等**的
                （`domain/article.rs` 的 `approve()` 对已批准的返回那一份，
                不报错，也**不会推进状态**）——那只是一次没用的点击，
                与其让人以为「批准了但没反应」，不如**把按钮置灰**。
              -->
              <n-button
                size="small"
                :disabled="!art.current || art.current.status !== 'draft' || art.generating || starting"
                @click="art.approveCurrent()"
              >
                批准
              </n-button>
              <n-button size="small" :disabled="!art.generating" @click="onCancel">取消</n-button>
              <!--
                **生成中不许保存**：`save()` 里也有守卫（会弹一句中文），
                同样在这里置灰一道。

                **`starting` 也算**：那几十毫秒里能点保存，
                「生成期间不许保存」这条不变量就有洞。
              -->
              <n-button
                size="small"
                :loading="saving"
                :disabled="!art.current || art.generating || starting"
                @click="onSave"
              >
                保存
              </n-button>
              <!--
                **有未保存的改动就不许重写**：选区下标是编辑器内容里的位置，
                后端却按库里那篇的正文去换算——改错段；
                而且重写成功后编辑框会被整体换掉，
                用户没保存的改动**被静默丢掉**。
              -->
              <n-button
                size="small"
                :disabled="!art.current || art.generating || starting || dirty"
                @click="onRewrite"
              >
                重写选中段
              </n-button>
            </n-space>
          </template>

          <!--
            **这里用普通 div**：标题、正文、提示这三块要自己控制间距（`gap: 8px`）。
            （`n-space` 的重复 key 警告是全仓既有的开发期噪音，与这里无关。）
          -->
          <div style="display: flex; flex-direction: column; gap: 8px">
            <n-input
              v-model:value="draftTitle"
              placeholder="标题"
              size="small"
              :disabled="art.generating || starting"
            />
            <textarea
              ref="bodyEl"
              v-model="draftBody"
              placeholder="生成后在这里继续编辑"
              :disabled="art.generating || starting"
              style="
                width: 100%;
                min-height: 420px;
                padding: 12px;
                font-family: inherit;
                font-size: 14px;
                line-height: 1.7;
                border: 1px solid rgb(224, 224, 230);
                border-radius: 3px;
                resize: vertical;
              "
            ></textarea>
            <!--
              **不许说「正文已保存」**：后端命中禁用词时**拒绝保存**，
              那句话对当前编辑框里的文本是假的（界面会同时说「禁用词」与
              「正文已保存」两条自相矛盾的话）。
              这一句只说两件**真的**事：这份报告是**最近一次**算的，
              以及**保存时会重新校验**、命中就拒绝。
            -->
            <n-alert v-if="art.report?.blocked" type="error" :show-icon="false">
              最近一次质检命中禁用词「{{ art.report.bannedHits.join('」「') }}」。保存时会重新校验，命中就拒绝。
            </n-alert>
            <n-alert v-if="dirty" type="warning" :show-icon="false">
              {{ DIRTY_HINT }}
            </n-alert>
          </div>
        </n-card>

        <!--
          **没有文章就不显示这一行**：「无」本来只该说「这篇文章当时没有生效版本」，
          没有打开任何文章时它会被读成另一件事——
          那是**拿一件事说成另一件**。
          （下面那张「质检」卡自己有「还没有质检报告」，够了。）
        -->
        <n-space v-if="art.current" align="center" style="margin-bottom: 8px">
          <n-tag size="small" type="info">提示词版本：{{ promptVersionLabel }}</n-tag>
        </n-space>

        <n-card title="质检" size="small">
          <template #header-extra>
            <n-tag v-if="art.report" :type="qcTag.type" size="small">
              {{ qcTag.text }}
            </n-tag>
          </template>
          <n-space v-if="art.report" vertical size="small">
            <div
              v-for="row in qcRows"
              :key="row.label"
              style="display: flex; gap: 8px; align-items: center"
            >
              <n-tag
                :type="row.state === 'warn' ? 'error' : row.state === 'ok' ? 'success' : 'default'"
                size="small"
              >
                {{ row.label }}
              </n-tag>
              <n-text :depth="row.state === 'warn' ? 1 : 3">{{ row.detail }}</n-text>
            </div>
            <n-text v-for="(note, i) in art.report.notes" :key="i" depth="3" style="display: block">
              · {{ note }}
            </n-text>
            <!--
              **说明这份报告是什么时候算的**：面板显示的是最近一次生成、重写或保存时的报告，
              编辑正文不重算——不说明的话，用户把正文删到 50 字，
              面板还写着「1200 字 / 通过」，与编辑框里的内容对不上。
            -->
            <n-text depth="3" style="display: block">{{ qcNote }}</n-text>
          </n-space>
          <n-text v-else depth="3">还没有质检报告</n-text>
        </n-card>

        <n-card title="平台版本" size="small">
          <template #header-extra>
            <n-text v-if="varStore.rewriting" depth="3" style="font-size: 12px">
              {{ streamingLabel ? `正在生成${streamingLabel}版` : '正在生成…' }}
            </n-text>
          </template>

          <n-tabs
            :value="activePlatform"
            type="line"
            size="small"
            @update:value="onTabChange"
          >
            <n-tab-pane
              v-for="c in platformCards"
              :key="c.platform"
              :name="c.platform"
              :tab="c.label"
            >
              <!--
                **这里用普通 div，不用 `n-space`**：与本页「正文」卡片里的三块同一个理由——
                自己控制间距（`gap: 8px`）。
                （`n-space` 的重复 key 警告是全仓既有的开发期噪音，与这里无关。）
              -->
              <div style="display: flex; flex-direction: column; gap: 8px">
                <!--
                  **正在流式产出这一版**（**放在「已经有那一版」前面**）：
                  重新生成时旧稿还在列表里（回执到了才替换），
                  旧稿分支会把流式分支挡住 —— 用户只看到旧稿和卡片头部的
                  「正在生成…」，看不到新稿在写。
                -->
                <template v-if="c.streaming">
                  <n-text depth="3" style="white-space: pre-wrap">{{ c.streamingText }}</n-text>
                  <n-text depth="3">正在生成…</n-text>
                </template>

                <!-- **已经有那一版** -->
                <template v-else-if="c.hasVersion">
                  <div style="display: flex; gap: 8px; align-items: center">
                    <n-text strong>{{ c.title }}</n-text>
                    <n-tag size="small">{{ c.wordCount }} 字</n-tag>
                  </div>
                  <n-text
                    depth="3"
                    style="white-space: pre-wrap; max-height: 320px; overflow: auto"
                  >{{ c.contentMd }}</n-text>
                  <div style="display: flex; gap: 8px">
                    <n-button size="small" @click="onCopy(c.platform)">复制</n-button>
                    <n-button size="small" @click="onExport(c.platform)">导出 MD</n-button>
                    <n-button
                      size="small"
                      :loading="varStore.rewriting && varStore.streamingPlatform === c.platform"
                      @click="onRegenerate(c.platform)"
                    >
                      重新生成
                    </n-button>
                  </div>
                </template>

                <!-- **这一版还没有** -->
                <template v-else>
                  <n-text depth="3">这个平台还没有版本</n-text>
                  <n-button
                    size="small"
                    type="primary"
                    :disabled="varStore.rewriting"
                    @click="openFor(c.platform)"
                  >
                    生成{{ c.label }}版
                  </n-button>
                </template>
              </div>
            </n-tab-pane>
          </n-tabs>

          <n-alert v-if="varStore.lastError" type="error" :show-icon="false">
            {{ varStore.lastError }}
          </n-alert>
        </n-card>
      </n-space>
    </div>
  </div>
</template>
