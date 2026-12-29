<script setup lang="ts">
import { computed, onMounted, onUnmounted, watch } from 'vue'
import {
  NButton, NCard, NForm, NFormItem,
  NInput, NSelect, NSpace, NSpin, NSwitch, NTag, NText,
} from 'naive-ui'
import { useIpStore } from '../stores/ip'
import { usePromptStore } from '../stores/prompt'
import { useFeedbackStore } from '../stores/feedback'

const store = useIpStore()
const promptStore = usePromptStore()
const feedbackStore = useFeedbackStore()

/**
 * **读取上下文时的在途序号**（页面本地）。
 *
 * 只有**最后一次**读取允许把结果写回 `ip` store。
 * 理由见 `loadPromptContext` 的注释——
 * store 里的序号守不住「自己那次晚到」这一种。
 */
let contextSeq = 0

/** 人设下拉项。 */
const options = computed(() =>
  store.ips.map((p) => ({ label: p.name || `未命名 #${p.id}`, value: p.id })),
)

/**
 * 表单字段 → 草稿字段的映射。
 *
 * 这里只管展示：字段名、文案、控件类型、占位符。
 * 「空串存成 null」这条业务规则归 store（`setField`）管——
 * 页面层一旦自己判断可空性，迟早会把必填字段也置成 null。
 */
const FIELDS = [
  { key: 'name', label: '人设名称', type: 'input', placeholder: '例：老王聊后端' },
  { key: 'domain', label: '领域', type: 'input', placeholder: '例：后端架构与工程效率' },
  { key: 'persona', label: '人设描述', type: 'textarea', placeholder: '你是谁、做过什么、读者为什么信你' },
  { key: 'tone', label: '语气', type: 'input', placeholder: '例：冷静、克制、爱举反例' },
  { key: 'audience', label: '读者', type: 'input', placeholder: '例：工作 3-8 年的后端工程师' },
  { key: 'fixedViews', label: '固定观点', type: 'textarea', placeholder: '例：不为了追求新而重写老系统' },
  { key: 'catchphrases', label: '口头禅', type: 'input', placeholder: '例：先说结论' },
  { key: 'endingTpl', label: '结尾模板', type: 'input', placeholder: '例：评论区聊聊你踩过的坑' },
  { key: 'bannedTopics', label: '禁用话题', type: 'input', placeholder: '逗号分隔，例：政治, 娱乐八卦' },
  { key: 'bannedWords', label: '禁用词', type: 'input', placeholder: '逗号或空格分隔，例：最, 第一' },
  {
    key: 'endingMarkers',
    label: '结尾标志词',
    type: 'input',
    placeholder: '留空用默认（欢迎、留言、评论…）；逗号分隔，例：评论区见, 欢迎留言',
  },
] as const

type Field = (typeof FIELDS)[number]

function onFieldInput(f: Field, value: string) {
  store.setField(f.key, value)
}

/**
 * 把「生效版本」与「最近一条复盘的指令」递给 `ip` store。
 *
 * **预览要用它们**：`[约束]` 段用版本的字数区间与结构，
 * `[历史]` 段用版本的指令与复盘的指令。
 *
 * **用返回值，不要回头读 store 上的字段**：
 * `await` 之后、读字段之前，别的页面的请求可能刚好落地——
 * 那时 store 上的版本已经是**另一个人设**的了。
 * 返回值的口径是「**我这次要的**」，与共享状态无关。
 *
 * **页面自己的请求序号**（`contextSeq`）：
 * 上面的返回值只挡得住「**store 上别人的字段**」，
 * 挡不住「**我自己那次读晚到了**」——
 * 用户快速切人设 A → B 时，A 那次读若后到，
 * 会把 B 的上下文覆盖成 A 的（或 `(null, null)`），
 * 界面**不报错**，也不会自愈（预览里的「[约束]」「[历史]」
 * 悄悄退回默认）。所以这里还要自己排一次序号。
 */
async function loadPromptContext() {
  const ipId = store.draft.id
  // **序号先取**：哪怕这次没有 id（新建草稿），
  // 也要把**上一次**那次读作废掉——否则它晚到时会把
  // 新草稿的上下文写成旧人设的。
  const seq = ++contextSeq
  if (!ipId) {
    store.setPromptContext(null, null)
    return
  }
  const [version, directives] = await Promise.all([
    promptStore.loadVersions(ipId),
    feedbackStore.load(ipId),
  ])
  // **两道检查，缺一不可**：
  // 1. `seq !== contextSeq`——**页面自己那次读晚到了**：
  //    用户已经切到别的人设，后一次读已经在飞。
  //    **store 里的序号守卫也管着这一种**：它把晚到的那次
  //    判成「被顶掉」，返回 `null`（不把旧数据塞进 store）。
  //    但**返回值分不清**「被顶掉」与「本来就没有」——
  //    页面分不出来，照样会把这个 `null` 写回，
  //    把**新人设**的上下文清空。所以页面要自己再排一次序号。
  if (seq !== contextSeq) return
  // 2. `store.draft.id !== ipId`——**人设已经变了**
  //    （草稿被换掉，而那次换没有带新的读取）。
  if (store.draft.id !== ipId) return
  // **读失败与被顶掉是两回事**：
  // 两个 store 的 `loadVersions` / `load` 在「读失败」与
  // 「被别的请求顶掉」时都返回 `null`——
  // 但**失败**是 store 暴露出来的（`promptStore.failed` /
  // `feedbackStore.failed`），**被顶掉**不是。
  // 所以**返回值本身说不清**是哪一种。
  //
  // **失败时照样清空上下文**（写回的就是 `null`）：
  // 旧上下文属于**上一个人设**，留着就是串。
  // 界面那一档不在这里管——`versionHeader` 按 store 的 `failed`
  // 显示「读取失败」，**不对用户说「暂无」**。
  //
  // **`failed` 为假而返回值是 `null`**：要么这个人设
  // **确实没有生效版本**（正常状态），要么这次读被顶掉了——
  // 两种情况写回 `null` 都是对的。
  store.setPromptContext(version, directives)
  // **重排一次预览**：版本变了，预览的四段也要跟着变。
  store.schedulePreview()
}

/**
 * 预览卡头部那一行（**五档**）。
 *
 * **档位与文案照设置页那两张卡的口径**
 * （`src/pages/Settings.vue` 的 `ipScopedState`）：
 * 读取中 / 读取失败 / 正在读取… / 生效版本：{版本号} / 生效版本：暂无。
 *
 * **为什么不加「还没有选中人设」那一档**：那一档是**页面级**的
 * （有没有选中人设 store 不知道），而预览卡只出现在
 * 正在编辑的某个人设的表单里——**新建草稿**（`draft.id` 为 0）
 * 另算一档（那时压根没有读可发）。
 */
const versionHeader = computed<{ kind: 'tag' | 'text'; text: string; type?: 'warning' }>(() => {
  const draftId = store.draft.id
  // **新建草稿还没有 id**：没有读可发，也没有生效版本可显示。
  if (!draftId) return { kind: 'text', text: '生效版本：暂无' }
  // **归属校验**：版本是每个人设各自的空间，归属凭据是 `viewedIpId`。
  // store 上的那份状态**不是**这个草稿的，就不许拿它当答案
  // （切人设时那一下，旧人设的版本会挂在新人设的表单上）。
  if (promptStore.viewedIpId !== draftId) return { kind: 'text', text: '生效版本：暂无' }
  if (promptStore.loading) return { kind: 'text', text: '读取中' }
  // **读失败不许说「暂无」**：库里其实可能有版本，
  // 说「暂无」是在断言「从来没有过生效版本」——用户会误以为版本丢了。
  if (promptStore.failed) return { kind: 'tag', text: '读取失败', type: 'warning' }
  if (!promptStore.loaded) return { kind: 'text', text: '正在读取…' }
  if (store.activeVersion) {
    return { kind: 'text', text: `生效版本：${store.activeVersion.version}` }
  }
  return { kind: 'text', text: '生效版本：暂无' }
})

/**
 * NSelect 的 `update:value` 回调签名是 `(value: string | number | null, option: SelectOption | null) => void`。
 *
 * 直接写 `@update:value="onSelect"` 且 `onSelect(id: number)` 会被 vue-tsc 拦下
 * （回调参数类型不兼容，strictFunctionTypes 下是逆变检查）。
 * 所以这里让 onSelect 收下**同样宽**的类型，再自己转。
 */
function onSelect(value: string | number | null) {
  if (value == null) return
  void store.select(Number(value)).then(loadPromptContext)
}

async function onSave() {
  const ok = await store.save()
  // **存下来之后要重载上下文**：新建的人设是**新 id**，
  // 而上下文里可能还揣着**上一个人设**的版本与指令——
  // 预览会用错的那一份。
  if (ok) await loadPromptContext()
}

function onCreate() {
  store.createNew()
  // **新建时上下文要清空**：草稿的 id 是 0（还没存），
  // 但上下文里还揣着**上一个人设**的版本——
  // 新人设的预览会用错的那一份。
  // （`loadPromptContext` 看到 `draft.id` 为 0，就会递 `(null, null)`。）
  void loadPromptContext()
}

// 切换人设后重新拉预览（select 内部已排期，这里兜底初始加载）
onMounted(async () => {
  await store.loadIps()
  // **不要无条件选默认人设**（理由同 `stores/ip.ts` 的 `ensureSelected` 注释）：
  // 那样会把用户切回最早建的那个人设，并冲掉**没保存的草稿**。
  await store.ensureSelected()
  await loadPromptContext()
})

// 草稿里的关键字段变了就重排预览（表单 onInput 已经调 schedulePreview，
// 这里覆盖「载入草稿」这条路径）
watch(() => store.draft.id, () => store.schedulePreview())

// 组件卸载时清掉待触发的防抖定时器，
// 否则离开页面后还会打一次 preview_prompt 请求
onUnmounted(() => store.cancelPreview())
</script>

<template>
  <n-space vertical size="large">
    <n-card title="人设配置" :bordered="false">
      <template #header-extra>
        <n-space>
          <n-text v-if="store.isDraftingNew && options.length" depth="3" style="font-size: 12px">
            未保存的新草稿：选别的人设会丢弃它
          </n-text>
          <n-select
            v-if="options.length"
            :value="store.draft.id || null"
            :options="options"
            placeholder="选择人设"
            style="width: 220px"
            @update:value="onSelect"
          />
          <n-button size="small" @click="onCreate">新建</n-button>
          <n-button size="small" type="primary" @click="onSave">保存</n-button>
        </n-space>
      </template>

      <n-form label-placement="top">
        <div style="display: grid; grid-template-columns: 1fr 1fr; gap: 0 24px">
          <n-form-item v-for="f in FIELDS" :key="f.key" :label="f.label">
            <n-input
              v-if="f.type === 'input'"
              :value="store.fieldValue(f.key)"
              :placeholder="f.placeholder"
              @update:value="(v: string) => onFieldInput(f, v)"
            />
            <n-input
              v-else
              type="textarea"
              :value="store.fieldValue(f.key)"
              :placeholder="f.placeholder"
              @update:value="(v: string) => onFieldInput(f, v)"
            />
          </n-form-item>
          <!--
            「禁用词按整词匹配」是**开关**，不是文本框，所以**不能**塞进上面的 FIELDS 数组：
            那组字段的取值一律走 `fieldValue` / `setField`，它们处理的是**字符串**，
            而开关要的是布尔值。硬塞进去的话，空串→null 那条规则会把它变成 null，
            后端的 `banned_whole_word: bool` 反序列化直接失败。

            它是这个网格里的**最后一项**：网格是两列，「禁用词」在倒数第二行的右列，
            于是开关正好落在它**正下方**的那一格里——开关管的就是禁用词，
            离得远就成了两件不相干的事。
          -->
          <!--
            **这里不加额外的上边距**：这个网格的行间距是 0（`gap: 0 24px` 只给了列间距），
            naive-ui 的 `.n-form-item` 自己也没有下边距——所以表单里每一行都是紧挨着的。
            给这一格单独加 8px，会让它的标签比同一行左边的「结尾标志词」低 8px，
            同一行的两个标签基线就对不齐了。
            开关是药丸状的控件、旁边还跟着一行灰色说明文字，不会被误认成上面那个输入框。
          -->
          <n-form-item label="禁用词按整词匹配">
            <n-switch v-model:value="store.draft.bannedWholeWord" />
            <n-text depth="3" style="margin-left: 8px">
              开启后按词匹配，「第一」不会命中「第一步」；词表里可以写 第一* 这样的通配（单独的 * 不生效）。多个禁用词之间用逗号隔开，空格也会分隔——「AI 时代」会被切成「AI」和「时代」两个词。
            </n-text>
          </n-form-item>
        </div>
      </n-form>

      <n-space v-if="store.draft.id" size="small">
        <n-tag size="small" type="info">#{{ store.draft.id }}</n-tag>
        <n-text depth="3" style="font-size: 12px">
          创建于 {{ store.draft.createdAt ?? '—' }} · 更新于 {{ store.draft.updatedAt ?? '—' }}
        </n-text>
      </n-space>
    </n-card>

    <n-card title="提示词实时预览（四段）" :bordered="false">
      <template #header-extra>
        <!--
          **五档**：读取中 / 读取失败 / 正在读取… / 生效版本：{版本号} / 生效版本：暂无。
          （口径见 `versionHeader` 的注释。）
          「读取失败」那一档**不说「暂无」**——库里其实可能有版本，
          而这一页没有刷新按钮，所以也不许诺一个不存在的按钮。
        -->
        <n-tag
          v-if="versionHeader.kind === 'tag'"
          :type="versionHeader.type ?? 'default'"
          size="small"
        >
          {{ versionHeader.text }}
        </n-tag>
        <n-text v-else depth="3" style="font-size: 12px">{{ versionHeader.text }}</n-text>
      </template>
      <n-spin :show="!store.preview">
        <n-space v-if="store.preview" vertical size="medium">
          <n-card size="small" title="[系统] 人设与风格" :bordered="true">
            <n-text style="white-space: pre-wrap">{{ store.preview.system }}</n-text>
          </n-card>
          <n-card size="small" title="[约束] 边界与格式" :bordered="true">
            <n-text style="white-space: pre-wrap">{{ store.preview.constraint }}</n-text>
          </n-card>
          <n-card size="small" title="[历史] 上一周期反馈" :bordered="true">
            <n-text style="white-space: pre-wrap">{{ store.preview.history }}</n-text>
          </n-card>
          <n-card size="small" title="[本次] 选题与素材" :bordered="true">
            <n-text style="white-space: pre-wrap">{{ store.preview.current }}</n-text>
          </n-card>
          <n-card size="small" title="完整提示词" :bordered="true">
            <n-text style="white-space: pre-wrap">{{ store.preview.full }}</n-text>
          </n-card>
        </n-space>
        <n-text v-else depth="3">填写左侧表单即可看到提示词变化</n-text>
      </n-spin>
    </n-card>
  </n-space>
</template>
