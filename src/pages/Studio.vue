<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { NAlert, NButton, NCard, NEmpty, NInput, NSpace, NTag, NText } from 'naive-ui'
import { useArticleStore } from '../stores/article'
import { useIpStore } from '../stores/ip'
import { useMaterialStore } from '../stores/material'
import { toastError } from '../api/client'

const ip = useIpStore()
const mat = useMaterialStore()
const art = useArticleStore()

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

/** 标题草稿。 */
const draftTitle = ref('')
/** 正文草稿。 */
const draftBody = ref('')
/** 选中的素材 id；`null` = 不带素材生成。 */
const materialId = ref<number | null>(null)
/** 正在保存。 */
const saving = ref(false)

/** 当前人设 id。 */
const ipId = computed(() => ip.currentId)
/** 创作台只看前 20 条素材，够用又不至于把左栏撑爆。 */
const usableMaterials = computed(() => mat.materials.slice(0, 20))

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
    { label: '人设', state: r.personaOk ? 'ok' : 'warn', detail: r.personaOk ? '一致' : '跑偏' },
  ]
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
    await art.loadArticles(id)
    await mat.loadMaterials(id)
  },
  { immediate: true },
)

/**
 * 生成中的正文实时灌进编辑框。
 *
 * 生成期间编辑框是**禁用**的（见模板里的 `:disabled`），
 * 所以这里的覆盖不会吃掉用户刚敲的字。
 */
watch(
  () => art.streaming,
  (v) => {
    draftBody.value = v
  },
)

/**
 * 换一篇文章时，标题与正文一起换。
 *
 * **`current` 变成 `null` 时要把编辑框清空**：换人设、关掉文章之后，
 * 编辑框里还留着上一篇的正文——用户会以为那还是当前这篇，
 * 一保存就把旧文写进新文章。
 *
 * **`immediate: true`**：store 是**跨路由存活**的。
 * 从别的页面回到创作台时，`current` 里**已经有**文章了，
 * 而 watch 是**注册之后**才触发的——不 immediate 的话，
 * 编辑框会是空的，而左边列表里明明高亮着一篇。
 */
watch(
  () => art.current,
  (a) => {
    if (!a) {
      draftTitle.value = ''
      draftBody.value = ''
      return
    }
    draftTitle.value = a.title
    draftBody.value = a.contentMd
  },
  { immediate: true },
)

/** 发起生成。 */
async function onGenerate() {
  const id = ipId.value
  if (id == null) {
    toastError('先在「人设配置」里选一个人设')
    return
  }
  if (art.generating) return
  await art.generate(id, materialId.value)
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
  saving.value = true
  try {
    await art.save(draftTitle.value, draftBody.value)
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
  const start = el.selectionStart
  const end = el.selectionEnd
  if (start === end) {
    toastError('先选中要重写的一段')
    return
  }
  await art.rewriteSection(start, end)
}
</script>

<template>
  <!--
    **这一层不用 `n-space`**：naive-ui 的 `n-space` 给**每一个**子元素包一层
    `<div key="1">`——同一个 `n-space` 里有多个子元素时，它们的 key 全是 1。
    子元素里只要有一个是 `v-if` 条件渲染的，它「不渲染」时是个**注释节点**
    （naive-ui 不给注释节点包 div），新旧子元素的类型便对不上，
    Vue 的 keyed diff 就会报「Duplicate keys found during update」。
    普通 flex 容器没有这层 key 包裹，`v-if` 可以照常用。
  -->
  <div style="display: flex; flex-direction: column; gap: 16px">
    <n-alert v-if="art.lastError" type="error" :show-icon="false">
      {{ art.lastError }}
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
            **空状态放在 `n-space` 外面**：`n-space` 里带 `v-if` 的子元素
            会让 naive-ui 的 key 包裹与 Vue 的 keyed diff 打架
            （见本文件开头那段说明）。
          -->
          <n-empty v-if="usableMaterials.length === 0" description="素材库还是空的" size="small" />
        </n-card>

        <n-card title="文章" size="small">
          <n-space vertical size="small">
            <!--
              **生成中不许换文章**：`selectArticle` 里已经有一道守卫会开口说话，
              这里再置灰一道，是为了让「不能点」这件事**看得见**——
              按钮亮着却点不动，用户只会当它坏了。
            -->
            <n-button
              v-for="a in art.articles"
              :key="a.id"
              size="small"
              :type="art.current?.id === a.id ? 'primary' : 'default'"
              :disabled="art.generating"
              style="text-align: left"
              @click="art.selectArticle(a.id)"
            >
              {{ a.title }}
            </n-button>
          </n-space>
          <!-- **空状态放在 `n-space` 外面**，理由同上。 -->
          <n-empty v-if="art.articles.length === 0" description="还没有文章" size="small" />
        </n-card>
      </n-space>

      <n-space vertical size="medium" style="flex: 1; min-width: 0">
        <n-card title="正文" size="small">
          <template #header-extra>
            <n-space>
              <n-button size="small" type="primary" :loading="art.generating" @click="onGenerate">
                生成
              </n-button>
              <n-button size="small" :disabled="!art.generating" @click="onCancel">取消</n-button>
              <!--
                **生成中不许保存**：`save()` 里也有守卫（会弹一句中文），
                同样在这里置灰一道。
              -->
              <n-button
                size="small"
                :loading="saving"
                :disabled="!art.current || art.generating"
                @click="onSave"
              >
                保存
              </n-button>
              <n-button
                size="small"
                :disabled="!art.current || art.generating"
                @click="onRewrite"
              >
                重写选中段
              </n-button>
            </n-space>
          </template>

          <!-- **不用 `n-space`**：里面有一个 `v-if` 的子元素（见开头那段说明）。 -->
          <div style="display: flex; flex-direction: column; gap: 8px">
            <n-input
              v-model:value="draftTitle"
              placeholder="标题"
              size="small"
              :disabled="art.generating"
            />
            <textarea
              ref="bodyEl"
              v-model="draftBody"
              placeholder="生成后在这里继续编辑"
              :disabled="art.generating"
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
            <n-alert v-if="art.report?.blocked" type="error" :show-icon="false">
              命中禁用词「{{ art.report.bannedHits.join('」「') }}」，正文已保存，修改后再发布。
            </n-alert>
          </div>
        </n-card>

        <n-card title="质检" size="small">
          <template #header-extra>
            <n-tag v-if="art.report" :type="art.report.blocked ? 'error' : 'success'" size="small">
              {{ art.report.blocked ? '有禁用词' : '通过' }}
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
          </n-space>
          <n-text v-else depth="3">还没有质检报告</n-text>
        </n-card>
      </n-space>
    </div>
  </div>
</template>
