<script setup lang="ts">
import { computed, h, onMounted, onUnmounted, ref, watch } from 'vue'
import {
  NButton, NCard, NDataTable, NEmpty, NForm, NFormItem, NInput,
  // **NInputNumber 不能漏**：模板里用了 `<n-input-number>`（权重输入）。
  // `<script setup>` 里没 import 的组件，Vue 会当成**未知原生标签**处理——
  // 不报错、也不渲染，页面上那一栏是空的，而 `vue-tsc` **不会**报这个错。
  NInputNumber,
  NPopconfirm, NProgress, NSelect, NSpace, NSpin, NSwitch, NTag, NText,
} from 'naive-ui'
import type { DataTableColumns } from 'naive-ui'
import { useIpStore } from '../stores/ip'
import { useMaterialStore } from '../stores/material'
import { MATERIAL_CATEGORIES } from '../types/models'
import type { Material, SourceConfig } from '../types/models'

const ip = useIpStore()
const mat = useMaterialStore()

/** 人设下拉项。素材是挂在人设下面的，所以先要有人设。 */
const ipOptions = computed(() =>
  ip.ips.map((p) => ({ label: p.name || `未命名 #${p.id}`, value: p.id })),
)

/** 分类筛选项：「全部」+ 五个桶。 */
const categoryOptions = computed(() => [
  { label: '全部分类', value: '' },
  ...MATERIAL_CATEGORIES.map((c) => ({ label: c, value: c })),
])

/** 手动录入的表单草稿。 */
const draft = ref({ title: '', content: '', url: '', category: null as string | null })

/**
 * 新采集源的表单草稿。
 *
 * **权重是 `number | null` 而不是 `number`**：naive-ui 的 `NInputNumber`
 * 的 `onUpdateValue` 签名是 `(value: number | null) => void`（用户清空输入框
 * 时给 `null`）。`v-model` 会把这个值原样写回草稿，类型写成 `number`
 * 的话 `vue-tsc` 会报「`number | null` 不能赋给 `number`」。
 * 落库前用 `?? 1.0` 兜回默认值。
 */
const sourceDraft = ref<{ name: string; url: string; weight: number | null }>({
  name: '',
  url: '',
  weight: 1.0,
})

/** 分类 → NTag 的颜色。 */
function categoryType(c: string | null): 'default' | 'info' | 'success' | 'warning' | 'error' {
  switch (c) {
    case '避雷内容':
      return 'error'
    case '用户痛点':
      return 'warning'
    case '争议话题':
      return 'info'
    case '热点选题':
      return 'success'
    default:
      return 'default'
  }
}

const columns: DataTableColumns<Material> = [
  { title: '标题', key: 'title', minWidth: 260, ellipsis: { tooltip: true } },
  {
    title: '分类',
    key: 'category',
    width: 110,
    render: (row) =>
      h(
        NTag,
        { size: 'small', type: categoryType(row.category), bordered: false },
        { default: () => row.category ?? '未分类' },
      ),
  },
  {
    title: '热度',
    key: 'hotScore',
    width: 90,
    // 未打分 ≠ 0 分，要区分显示
    render: (row) => (row.hotScore == null ? '未打分' : row.hotScore.toFixed(2)),
  },
  {
    title: '来源',
    key: 'source',
    width: 80,
    render: (row) =>
      row.source === 'rss' ? 'RSS' : row.source === 'manual' ? '手动' : row.source,
  },
  {
    title: '发布时间',
    key: 'publishedAt',
    width: 160,
    render: (row) => row.publishedAt ?? '—',
  },
  {
    title: '地址',
    key: 'url',
    minWidth: 200,
    // 纯文本显示，不做成可点链接——见本任务的说明
    render: (row) => (row.url ? row.url.slice(0, 80) : '—'),
  },
]

/** 当前人设 id。有人设才谈得上素材。 */
const currentIpId = computed(() => ip.currentId)

/**
 * 进度文案。
 *
 * **进度是全局的一个槽位、不分人设**：切到别的人设后，
 * 上一轮采集的进度还留在屏幕上。这里标出它是**谁的人设**在采，
 * 免得与下面的列表对不上。
 */
const progressText = computed(() => {
  const p = mat.progress
  if (!p) return ''
  const owner = mat.progressIpId
  if (owner == null || owner === currentIpId.value) return p.msg
  const name = ipOptions.value.find((o) => o.value === owner)?.label
  return name ? `${name}：${p.msg}` : p.msg
})

/**
 * 空状态的文案。
 *
 * **没人设的时候不能还在教用户「点采集」**——采集与录入都要有人设，
 * 没有的话点了**什么都不会发生**（函数直接 return）。
 */
const emptyDescription = computed(() => {
  if (ipOptions.value.length === 0) {
    return '还没有人设。先到「人设配置」建一个，才能采集与录入素材。'
  }
  // **有人设但当前没选中**。分两种情况说清楚：
  // - 「正在新建」：草稿还没存下来。这时候在上面选一个人设**不会**冲掉那份草稿
  //   （素材库页换人设只改「在看谁」），但新建的这个自己还没有素材。
  // - 只是没选：老老实实让人先选一个。
  if (currentIpId.value == null) {
    if (ip.isDraftingNew) {
      return '正在新建人设：可以先在上方选一个人设看它的素材，或回「人设配置」把新建的这个存下来。'
    }
    return '先在上方选择人设，才能查看与采集素材。'
  }
  return '还没有素材。点「采集」从订阅源抓，或在下方手动录入。'
})

/** 重新拉素材。 */
async function reload() {
  if (currentIpId.value == null) {
    // **没人选中就把列表清空**：否则界面上没有任何筛选条件，
    // 内容却还是上一个人设的素材——用户会以为那是自己的。
    mat.clearMaterials()
    return
  }
  await mat.loadMaterials(currentIpId.value)
}

/** 切换分类筛选。 */
async function onCategory(value: string | number | null) {
  if (currentIpId.value == null) return
  await mat.setCategory(currentIpId.value, value === '' || value == null ? null : String(value))
}

/** 切换人设。 */
function onIpChange(value: string | number | null) {
  if (value == null) return
  // **只改「在看谁」，不动人设配置页的草稿**：
  // 这里换人设是「我要看这个人设的素材」，不是「我要编辑它」。
  ip.view(Number(value))
}

/** 手动录入。 */
async function onAdd() {
  if (currentIpId.value == null) return
  const ok = await mat.add(currentIpId.value, {
    title: draft.value.title,
    content: draft.value.content || null,
    url: draft.value.url || null,
    category: draft.value.category,
  })
  if (ok) {
    draft.value = { title: '', content: '', url: '', category: null }
  }
}

/** 触发采集。 */
async function onCollect() {
  if (currentIpId.value == null) return
  await mat.collect(currentIpId.value)
}

/** 新建采集源。 */
async function onAddSource() {
  // **权重兜底**：`NaN` 经 `JSON.stringify` 会变成 `null`，
  // 后端 `Option<f64>` 收到 `null` = 「没传」→ 落库用默认值，
  // 用户填的权重被**静默**丢掉。非有限的数一律按 1.0 处理。
  const w = sourceDraft.value.weight
  const weight = w != null && Number.isFinite(w) ? w : 1.0
  const ok = await mat.saveSource({
    id: 0,
    kind: 'rss',
    name: sourceDraft.value.name,
    url: sourceDraft.value.url,
    category: null,
    weight,
    enabled: true,
  })
  if (ok) {
    sourceDraft.value = { name: '', url: '', weight: 1.0 }
  }
}

/**
 * 切换采集源的启用状态（= 一键停用）。
 *
 * **只发 `id` 与 `enabled`**——后端的输入类型是「没传的字段 = 不改它」。
 * 若把列表里的整行实体发过去（`{ ...row, enabled }`），
 * 后端会把**缺省字段补成默认值**——用户刚停用的源会默默变回启用。
 */
async function onToggleSource(row: SourceConfig, enabled: boolean) {
  await mat.saveSource({ id: row.id, enabled })
}

/** 删除采集源。 */
async function onDeleteSource(row: SourceConfig) {
  await mat.removeSource(row.id)
}

onMounted(async () => {
  await ip.loadIps()
  // **不要无条件选默认人设**：`ips[0]` 是最早建的那个。
  // 用户刚建好第 2 个人设、回到本页却被打回第 1 个 →
  // 采集落进别人的人设名下，那边没保存的草稿也被冲掉。
  // `ensureSelected()` 只在「一个都没选」或「选中的已不存在」时才挑默认项。
  await ip.ensureSelected()
  await mat.loadSources()
  await reload()
})

// 切换人设后重新拉素材
watch(currentIpId, () => void reload())

/**
 * 页面卸载时退订进度监听。
 *
 * **为什么必须在这里做**：store 里的 `onScopeDispose` 只在 `store.$dispose()`
 * 时才触发，而本应用的 pinia 从不被 dispose（`main.ts` 只
 * `app.use(createPinia())`，没有人调 `pinia.dispose()` 或 `$dispose()`）——
 * 所以**组件卸载走不到那条注册**。真正的卸载清理只有页面能做。
 *
 * `stopListening()` 会一并复位 `runningTaskIds`：退订之后那些任务的终态
 * 永远收不到，不复位的话转圈会永远转下去。
 *
 * 重新进页面时不用管订阅：下一次点「采集」会由 store 里的
 * `ensureListening()` 重新订阅（`unlisten` 已经是 null）。
 */
onUnmounted(() => mat.stopListening())
</script>

<template>
  <n-space vertical size="large">
    <n-card title="素材库" :bordered="false">
      <template #header-extra>
        <n-space align="center">
          <n-select
            v-if="ipOptions.length"
            :value="ip.currentId"
            :options="ipOptions"
            placeholder="选择人设"
            style="width: 200px"
            @update:value="onIpChange"
          />
          <n-select
            :value="mat.category ?? ''"
            :options="categoryOptions"
            :disabled="currentIpId == null"
            style="width: 140px"
            @update:value="onCategory"
          />
          <n-button
            size="small"
            type="primary"
            :loading="mat.collecting"
            :disabled="currentIpId == null"
            @click="onCollect"
          >
            采集
          </n-button>
        </n-space>
      </template>

      <n-space vertical size="medium">
        <!--
          **用 `v-show` 而不是 `v-if`**：naive-ui 的 `n-space` 给每个子元素
          写死 `key="1"`，而 `v-if` 为假时留下的是一个**注释节点**——
          它会把 Vue 的头尾同步打断，让中间的壳子落进 keyed diff，
          扫出一堆重复的 key，报 `[Vue warn]: Duplicate keys found during update: 1`。
          `v-show` 让子元素**数量恒定**，那条分支就走不到了。

          **这个 `n-space` 里有**两个**条件渲染的子元素**（进度条与进度文案），
          所以这两个必须**一起**改成 `v-show`——只改一个，剩下那个还会断同步。

          **`v-show` 的元素一直挂在那儿**，所以绑定要**空值安全**：
          `mat.progress` 为 `null` 时也得能渲染。
        -->
        <n-progress
          v-show="mat.progress != null"
          type="line"
          :percentage="mat.progress?.pct ?? 0"
          :status="mat.progress?.done ? 'success' : 'default'"
          :processing="mat.progress != null && !mat.progress.done"
        />
        <n-text v-show="mat.progress != null" depth="3">{{ progressText }}</n-text>

        <n-spin :show="mat.loading">
          <n-data-table
            v-if="mat.materials.length"
            :columns="columns"
            :data="mat.materials"
            :row-key="(row: Material) => row.id"
            size="small"
            :max-height="420"
          />
          <n-empty v-else :description="emptyDescription" />
        </n-spin>
      </n-space>
    </n-card>

    <n-card title="手动录入素材" :bordered="false">
      <n-form label-placement="top">
        <div style="display: grid; grid-template-columns: 1fr 1fr; gap: 0 24px">
          <n-form-item label="标题">
            <n-input
              v-model:value="draft.title"
              placeholder="例：一次线上故障的复盘"
            />
          </n-form-item>
          <n-form-item label="分类（留空则自动判定）">
            <n-select
              v-model:value="draft.category"
              :options="categoryOptions.slice(1)"
              clearable
              placeholder="自动判定"
            />
          </n-form-item>
          <n-form-item label="原文地址（可留空）">
            <n-input v-model:value="draft.url" placeholder="https://" />
          </n-form-item>
          <n-form-item label="正文 / 摘要">
            <n-input
              v-model:value="draft.content"
              type="textarea"
              :autosize="{ minRows: 2, maxRows: 6 }"
              placeholder="素材内容"
            />
          </n-form-item>
        </div>
        <n-button type="primary" :disabled="!draft.title.trim() || currentIpId == null" @click="onAdd">
          录入
        </n-button>
      </n-form>
    </n-card>

    <n-card title="采集源" :bordered="false">
      <n-form inline label-placement="left">
        <n-form-item label="名称">
          <n-input v-model:value="sourceDraft.name" placeholder="例：阮一峰周刊" style="width: 180px" />
        </n-form-item>
        <n-form-item label="地址">
          <n-input v-model:value="sourceDraft.url" placeholder="https://example.com/feed.xml" style="width: 300px" />
        </n-form-item>
        <n-form-item label="权重">
          <n-input-number v-model:value="sourceDraft.weight" :min="0.1" :max="3" :step="0.1" />
        </n-form-item>
        <n-form-item>
          <n-button
            type="primary"
            :disabled="!sourceDraft.name.trim() || !sourceDraft.url.trim()"
            @click="onAddSource"
          >
            添加
          </n-button>
        </n-form-item>
      </n-form>

      <n-space vertical size="small">
        <n-space v-if="mat.sources.length === 0" align="center">
          <n-text depth="3">还没有采集源</n-text>
        </n-space>
        <n-space v-for="s in mat.sources" :key="s.id" align="center" size="small">
          <n-text>{{ s.name }}</n-text>
          <n-text depth="3" style="font-size: 12px">{{ s.url }}</n-text>
          <n-tag size="small" :bordered="false">权重 {{ s.weight.toFixed(1) }}</n-tag>
          <n-switch
            :value="s.enabled"
            size="small"
            @update:value="(v: boolean) => onToggleSource(s, v)"
          />
          <n-popconfirm @positive-click="onDeleteSource(s)">
            <template #trigger>
              <n-button size="small" quaternary type="error">删除</n-button>
            </template>
            删除采集源「{{ s.name }}」？
          </n-popconfirm>
        </n-space>
      </n-space>
    </n-card>
  </n-space>
</template>
