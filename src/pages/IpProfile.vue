<script setup lang="ts">
import { computed, onMounted, onUnmounted, watch } from 'vue'
import {
  NButton, NCard, NForm, NFormItem,
  NInput, NSelect, NSpace, NSpin, NTag, NText,
} from 'naive-ui'
import { useIpStore } from '../stores/ip'

const store = useIpStore()

/** 人设下拉项。 */
const options = computed(() =>
  store.ips.map((p) => ({ label: p.name || `未命名 #${p.id}`, value: p.id })),
)

/**
 * 表单字段 → 草稿字段的映射。
 *
 * `optional: true` 的字段在 Rust 侧是 `Option<String>`，
 * 空串要存成 `null`（读回来时才能区分「没填」和「填了空」）。
 *
 * **必填三字段（name / domain / persona）在 Rust 侧是 `String` 而不是 `Option<String>`**——
 * 存 `null` 会让后端反序列化直接失败。所以必填字段的空串就是空串，
 * 由后端的 `validate()` 拦下并给出中文错误。
 */
const FIELDS = [
  { key: 'name', label: '人设名称', type: 'input', optional: false, placeholder: '例：老王聊后端' },
  { key: 'domain', label: '领域', type: 'input', optional: false, placeholder: '例：后端架构与工程效率' },
  { key: 'persona', label: '人设描述', type: 'textarea', optional: false, placeholder: '你是谁、做过什么、读者为什么信你' },
  { key: 'tone', label: '语气', type: 'input', optional: true, placeholder: '例：冷静、克制、爱举反例' },
  { key: 'audience', label: '读者', type: 'input', optional: true, placeholder: '例：工作 3-8 年的后端工程师' },
  { key: 'fixedViews', label: '固定观点', type: 'textarea', optional: true, placeholder: '例：不为了追求新而重写老系统' },
  { key: 'catchphrases', label: '口头禅', type: 'input', optional: true, placeholder: '例：先说结论' },
  { key: 'endingTpl', label: '结尾模板', type: 'input', optional: true, placeholder: '例：评论区聊聊你踩过的坑' },
  { key: 'bannedTopics', label: '禁用话题', type: 'input', optional: true, placeholder: '逗号分隔，例：政治, 娱乐八卦' },
  { key: 'bannedWords', label: '禁用词', type: 'input', optional: true, placeholder: '逗号分隔，例：最, 第一' },
] as const

type Field = (typeof FIELDS)[number]
type FieldKey = Field['key']

/**
 * 读草稿里的某个字段值（统一成字符串，空值给空串）。
 *
 * `IpProfile` 是 `interface`，**没有索引签名**，直接 `as Record<string, unknown>`
 * 会被 TS2352 拦下（"Conversion of type 'IpProfile' to type 'Record<string, unknown>'
 * may be a mistake"）。必须经 `unknown` 过渡一次。
 */
function fieldValue(key: FieldKey): string {
  const v = (store.draft as unknown as Record<string, unknown>)[key]
  return typeof v === 'string' ? v : ''
}

function onFieldInput(f: Field, value: string) {
  // 只有可选字段才把空串转成 null；必填字段是 String，存 null 会让后端反序列化失败
  const next = value === '' && f.optional ? null : value
  ;(store.draft as unknown as Record<string, unknown>)[f.key] = next
  store.schedulePreview()
}

/**
 * NSelect 的 `update:value` 回调签名是 `(value: string | number | null, option: SelectOption | null) => void`。
 *
 * 直接写 `@update:value="onSelect"` 且 `onSelect(id: number)` 会被 vue-tsc 拦下
 * （回调参数类型不兼容，strictFunctionTypes 下是逆变检查）。
 * 所以这里让 onSelect 收下**同样宽**的类型，再自己转。
 */
function onSelect(value: string | number | null) {
  if (value == null) return
  void store.select(Number(value))
}

async function onSave() {
  await store.save()
}

function onCreate() {
  store.createNew()
}

// 切换人设后重新拉预览（select 内部已排期，这里兜底初始加载）
onMounted(async () => {
  await store.loadIps()
  if (store.ips.length > 0) {
    await store.select(store.ips[0].id)
  }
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
          <n-select
            v-if="options.length"
            :value="store.currentId"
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
              :value="fieldValue(f.key)"
              :placeholder="f.placeholder"
              @update:value="(v: string) => onFieldInput(f, v)"
            />
            <n-input
              v-else
              type="textarea"
              :value="fieldValue(f.key)"
              :placeholder="f.placeholder"
              @update:value="(v: string) => onFieldInput(f, v)"
            />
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
