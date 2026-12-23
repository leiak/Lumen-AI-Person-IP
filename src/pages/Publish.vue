<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import {
  NAlert,
  NButton,
  NCard,
  NEmpty,
  NInput,
  NInputNumber,
  NModal,
  NSelect,
  NSpace,
  NScrollbar,
  NTag,
  NText,
} from 'naive-ui'
import { useIpStore } from '../stores/ip'
import { usePublishStore } from '../stores/publish'
import { useCommentStore } from '../stores/comment'
import { PLATFORMS } from '../api/article'
import {
  ARTICLE_STATUS_LABELS,
  articleStatusTagType,
  PLATFORM_LABELS,
  SENTIMENT_LABELS,
  sentimentTagType,
} from '../types/models'
import { toastSuccess } from '../api/client'
import type { Platform, PublishRecordRow } from '../types/models'

const ip = useIpStore()
const pub = usePublishStore()
const cm = useCommentStore()

/** 当前人设 id。 */
const currentIpId = computed(() => ip.currentId)

/** 人设下拉框的选项。 */
const ipOptions = computed(() =>
  ip.ips.map((p) => ({ label: p.name || `未命名 #${p.id}`, value: p.id })),
)

/** 平台下拉框的选项。 */
const platformOptions = PLATFORMS.map((p) => ({ label: PLATFORM_LABELS[p], value: p }))

/**
 * 正在回填的那篇文章（`null` = 弹窗关着）。
 *
 * **`existing` 非 null = 「改数」模式**：改的是**已有那条**记录。
 * 其余字段只要 id 与标题：待发布清单里给的是完整的 `Article`，
 * 发布记录那边只有 `articleId` 与 `articleTitle`——
 * 回填表单要的就是这两样，多存整个 `Article` 只是为了省两个字段。
 */
const editing = ref<{ id: number; title: string; existing: PublishRecordRow | null } | null>(null)
/** 正在提交回填。 */
const submitting = ref(false)
/**
 * 回填表单。
 *
 * **五个数值字段是 `number | null`**：naive-ui 的 `n-input-number`
 * 发的就是 `number | null`（用户清空输入框时发 `null`），
 * 写成 `number` 的话 `vue-tsc` 会报
 * 「Type 'number | null' is not assignable to type 'number'」。
 * **提交时 `?? 0`**——没填就是 0（后端侧也是 `#[serde(default)]`）。
 */
const form = ref({
  platform: 'wechat' as Platform,
  url: '',
  publishedAt: '',
  /**
   * 平台上的数据截至时间。
   *
   * **与 `publishedAt` 分开**：发布时间是「这篇什么时候发的」，
   * 数据截至时间是「平台上的数字统计到什么时候」——
   * 后者常常比发布时间晚得多（那篇还在涨）。
   *
   * **后端会校验格式**（填错要被拒），所以这里不自己拦——
   * 拦两份的话，两份的口径迟早分叉。
   */
  dataCutoffAt: '',
  views: null as number | null,
  likes: null as number | null,
  saves: null as number | null,
  shares: null as number | null,
  fans: null as number | null,
})

/**
 * 平台下拉框换值。
 *
 * **不用 `v-model`**：naive-ui 的 `n-select` 发的是 `string | number`，
 * 而 `form.platform` 的类型是 `Platform`（四个字面量的联合）——
 * 直接 `v-model` 的话 `vue-tsc` 会拦下。
 * 这里**收窄一次**再存（与 `src/pages/Materials.vue` 的 `onCategory` 同一做法）。
 */
function onPlatformChange(value: string | number | null): void {
  if (typeof value !== 'string') return
  const p = PLATFORMS.find((x) => x === value)
  if (p) form.value.platform = p
}

/** 弹窗关闭。 */
function onModalShow(show: boolean): void {
  if (!show) editing.value = null
}

/** 「取消」按钮。 */
function closeBackfill(): void {
  editing.value = null
}

/**
 * 人设列表**已经读过一次**（成功或失败都算）。
 *
 * **用来区分「还没读」与「读了是空的」**：
 * 挂载后第一次渲染时人设列表还没到，
 * 那时界面若说「还没有人设」，那是在断言「真的一个人设都没有」。
 */
const ipsLoaded = ref(false)

/**
 * 空状态的文案。
 *
 * **没人设的时候不能还在教用户「去批准」**——没有人设就没有文章，
 * 而批准文章是人设页与创作台的事。
 *
 * **「不知道」不等于「没有」**：读失败时说「还没有发布记录」
 * 是在断言「从来没有过发布记录」。
 */
const emptyDescription = computed(() => {
  if (!ipsLoaded.value) return '正在读取人设列表…'
  if (ip.failed) return '读取人设列表失败，请点「刷新」重试'
  if (ipOptions.value.length === 0) {
    return '还没有人设。先到「人设配置」建一个，才能回填发布数据。'
  }
  if (currentIpId.value == null) {
    return '先在上方选择人设，才能查看与回填发布数据。'
  }
  if (pub.loading) return '正在读取发布记录…'
  if (pub.failed) return '读取失败，请点「刷新」重试'
  // **还没读完**：这时说「还没有发布记录」是在断言「从来没有过」。
  if (!pub.loaded) return '正在读取发布记录…'
  return '还没有发布记录'
})

/**
 * 待发布清单的空状态文案。
 *
 * **「不知道」不等于「没有」**：清单拉失败时界面若还说
 * 「没有待发布的文章」，那是在断言「真的没有待发布的文章」，
 * 而真相只是这一次没拉到。
 *
 * **没人设的时候不能还在教用户「去批准」**——没有人设就没有文章，
 * 而批准文章是人设页与创作台的事。
 */
const pendingEmptyDescription = computed(() => {
  if (!ipsLoaded.value) return '正在读取人设列表…'
  if (ip.failed) return '读取人设列表失败，请点「刷新」重试'
  if (ipOptions.value.length === 0) {
    return '还没有人设。先到「人设配置」建一个，才能回填发布数据。'
  }
  if (currentIpId.value == null) {
    return '先在上方选择人设，才能查看待发布清单。'
  }
  if (pub.loading) return '正在读取…'
  if (pub.pendingFailed) return '读取失败，请点「刷新」重试'
  if (!pub.loaded) return '正在读取…'
  return '没有待发布的文章。先在创作台把文章批准。'
})

/**
 * 打开回填弹窗。
 *
 * **两种模式**：
 * - **新建回填**（待发布清单来的）：平台让用户选，数值留空。
 * - **改数**（发布记录来的，`existing` 有值）：平台**预填**那条记录的，
 *   数值**预填**那条记录的值。
 *
 * **为什么改数要预填平台**：后端的唯一键是 `(article_id, platform)`，
 * 平台对不上就是**插一条新记录**，原来那条一个字都不动——
 * 用户以为改了数，其实多了一条假数据。
 *
 * **为什么数值也要预填**：后端「没填的数值按 0 存」，
 * 留空提交会把点赞/收藏/转发/涨粉**静默清零**。
 *
 * **「已发布」的文章也能开**：回填是**更新**——
 * 用户把上次填错的数字改回来，靠的就是这条路
 * （后端 `domain/publish_record.rs` 明确放行「已发布」的文章，
 * 它的注释里写着「只认「已批准」的话，回填这个功能一辈子只能用一次」）。
 */
function openBackfill(a: { id: number; title: string }, existing?: PublishRecordRow): void {
  editing.value = { id: a.id, title: a.title, existing: existing ?? null }
  if (existing) {
    form.value = {
      platform: existing.platform,
      url: existing.url ?? '',
      publishedAt: existing.publishedAt ?? '',
      dataCutoffAt: existing.dataCutoffAt ?? '',
      views: existing.views,
      likes: existing.likes,
      saves: existing.saves,
      shares: existing.shares,
      fans: existing.fans,
    }
  } else {
    form.value = {
      platform: 'wechat',
      url: '',
      publishedAt: '',
      dataCutoffAt: '',
      views: null,
      likes: null,
      saves: null,
      shares: null,
      fans: null,
    }
  }
}

/** 提交回填。 */
async function submit(): Promise<void> {
  const a = editing.value
  if (!a) return
  submitting.value = true
  try {
    const ok = await pub.backfill({
      articleId: a.id,
      platform: form.value.platform,
      url: form.value.url.trim() === '' ? null : form.value.url.trim(),
      publishedAt: form.value.publishedAt.trim() === '' ? null : form.value.publishedAt.trim(),
      dataCutoffAt:
        form.value.dataCutoffAt.trim() === '' ? null : form.value.dataCutoffAt.trim(),
      views: form.value.views ?? 0,
      likes: form.value.likes ?? 0,
      saves: form.value.saves ?? 0,
      shares: form.value.shares ?? 0,
      fans: form.value.fans ?? 0,
    })
    // **成功才提示**：失败时 `withToast` 已经弹过一句原因了，
    // 再弹一句「已回填」是撒谎。
    if (ok) {
      toastSuccess('已回填发布数据')
      editing.value = null
    }
  } finally {
    submitting.value = false
  }
}

/**
 * 正在看评论的那条发布记录（`null` = 弹窗关着）。
 *
 * **记的是整条记录**（不是只记 id）：弹窗标题要显示
 * 「这是哪一篇的评论」。
 */
const commentTarget = ref<PublishRecordRow | null>(null)
/** 粘贴评论的文本。 */
const pasteText = ref('')
/** 抓取用的地址。 */
const fetchUrl = ref('')
/** 抓取用的 CSS 选择器（**留空 = 用内置的那几个**）。 */
const fetchSelector = ref('')

/**
 * 评论空状态的文案。
 *
 * **「不知道」不等于「没有」**：读失败时界面若还说「还没有评论」，
 * 那是在断言「从来没有过评论」。
 */
const commentEmptyDescription = computed(() => {
  if (!cm.loaded) return '正在读取…'
  // **刷新在飞时先说「正在读取…」**：拿上一轮的结论说现在的话是在说假话。
  if (cm.loading) return '正在读取…'
  if (cm.failed) return '读取失败，请点「刷新」重试'
  return '还没有评论'
})

/**
 * 打标按钮上的文案。
 *
 * **没读过 / 读失败时不能写「还剩 0 条」**——
 * 那是把「不知道」说成「0」。
 */
const untaggedLabel = computed(() => {
  if (!cm.loaded) return '打标（正在读取…）'
  if (cm.failed) return '打标（条数未知）'
  if (!cm.untaggedExact) return `打标（还剩 ${cm.untaggedCount} 条，仅本页）`
  return `打标（还剩 ${cm.untaggedCount} 条）`
})

/** 打开评论弹窗。 */
function openComments(r: PublishRecordRow): void {
  commentTarget.value = r
  void cm.load(r.id)
}

/** 关掉评论弹窗：连同输入框里的东西一起清掉。 */
function closeComments(): void {
  commentTarget.value = null
  cm.close()
  pasteText.value = ''
  fetchUrl.value = ''
  fetchSelector.value = ''
}

/**
 * 弹窗的开关回调。
 *
 * **只在关的时候才收**：naive-ui 的 `n-modal` 平时只发 `false`，
 * 但**万一发了 `true`**，无守卫的 `closeComments` 会把刚打开的弹窗**立刻关掉**——
 * 用户看着是「点开就闪退」。同一个文件里另一个弹窗（`onModalShow`）就是这么写的。
 */
function onCommentShow(show: boolean): void {
  if (!show) closeComments()
}

/** 刷新评论。 */
function reloadComments(): void {
  const r = commentTarget.value
  if (!r) return
  void cm.load(r.id)
}

/** 导入粘贴的评论。 */
async function submitImport(): Promise<void> {
  const r = commentTarget.value
  if (!r) return
  const text = pasteText.value.trim()
  // **空文本不发给后端**：按钮灰着就是「还没粘东西」——
  // 点了也是白点，后端还会拒。
  if (text === '') return
  const ok = await cm.importText(r.id, text)
  // **成功才清空输入框**：失败时内容还在（弹窗还开着时），
  // 用户改完能直接再试。
  if (ok) pasteText.value = ''
}

/** 抓取公开评论页。 */
async function submitFetch(): Promise<void> {
  const r = commentTarget.value
  if (!r) return
  const url = fetchUrl.value.trim()
  if (url === '') return
  const selector = fetchSelector.value.trim()
  await cm.fetchPage(r.id, url, selector === '' ? null : selector)
}

/** 给还没打标的评论批量打标。 */
async function submitTag(): Promise<void> {
  const r = commentTarget.value
  if (!r) return
  await cm.tag(r.id)
}

/** 平台的中文名。 */
function platformName(p: Platform): string {
  return PLATFORM_LABELS[p] ?? p
}

/** 切人设。 */
function onIpChange(value: string | number | null): void {
  if (value == null) return
  // **只改「在看谁」，不动人设配置页的草稿**：
  // 这里换人设是「我要看这个人设的发布记录」，不是「我要编辑它」。
  ip.view(Number(value))
  // **自己拉，不用 watcher**：watcher 在 `ensureSelected()` 改了
  // `currentId` 时也会触发，那就会在挂载时白白发两次请求
  // （store 的序号守卫会让先发的那次作废，结果不会写错，只是白费）。
  // **挂载之后只有这里改 `currentId`**，所以不必 watch。
  void reload()
}

/** 重新拉。 */
async function reload(): Promise<void> {
  if (currentIpId.value == null) {
    // **没人选中就把列表清空**：否则界面上没有任何筛选条件，
    // 内容却还是上一个人设的记录——用户会以为那是自己的。
    pub.clear()
    return
  }
  await pub.load(currentIpId.value)
}

/**
 * 刷新：人设列表与发布数据都重拉。
 *
 * **人设列表也要重拉**：人设列表读失败时，空状态说的是
 * 「读取人设列表失败，请点「刷新」重试」——
 * 那这个「刷新」就必须真的能刷到它。
 */
async function refreshAll(): Promise<void> {
  await ip.loadIps()
  ipsLoaded.value = true
  await reload()
}

onMounted(async () => {
  await ip.loadIps()
  ipsLoaded.value = true
  // **不要无条件选默认人设**：`ips[0]` 是最早建的那个。
  // `ensureSelected()` 只在「一个都没选」或「选中的已不存在」时才挑默认项。
  await ip.ensureSelected()
  await reload()
})
</script>

<template>
  <n-space vertical size="large">
    <n-card title="发布管理" :bordered="false">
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
          <n-button size="small" :loading="pub.loading" @click="refreshAll()">刷新</n-button>
        </n-space>
      </template>

      <n-space vertical size="medium">
        <!--
          **待发布清单**：状态是「已批准」的文章。
          它们是**能回填**的那些——后端接受「已批准」或「已发布」的文章
          （回填是更新，同一篇可以再回填改数），
          草稿回填会被拒（状态机一步只走一格）。
        -->
        <n-card title="待发布" size="small">
          <n-space vertical size="small">
            <n-card
              v-for="a in pub.pending"
              :key="a.id"
              size="small"
              :title="a.title"
            >
              <template #header-extra>
                <n-space align="center">
                  <n-tag type="info" size="small">{{ ARTICLE_STATUS_LABELS[a.status] }}</n-tag>
                  <n-button size="small" type="primary" @click="openBackfill(a)">
                    回填数据
                  </n-button>
                </n-space>
              </template>
            </n-card>
          </n-space>
          <!--
            **刷新失败要说出来**：store 在同一人设刷新失败时会**保留旧列表**，
            所以失败提示不能只挂在空状态上——列表非空时那句「读取失败」
            就看不见了，用户会把过期数据当成最新的。
            **只在列表非空时挂**：列表空的时候，下面那个空状态已经说了
            「读取失败，请点「刷新」重试」，两处都说就重复了。
          -->
          <n-alert
            v-if="pub.pendingFailed && pub.pending.length > 0"
            type="error"
            size="small"
            :show-icon="false"
          >
            待发布清单读取失败，下面这份可能不是最新的，请点「刷新」重试
          </n-alert>
          <n-empty
            v-if="pub.pending.length === 0"
            :description="pendingEmptyDescription"
            size="small"
          />
        </n-card>

        <!--
          **发布记录**：已经回填过的。
          **连着文章标题**——光有 id 没人认得出是哪篇。
        -->
        <n-card title="发布记录" size="small">
          <n-space vertical size="small">
            <n-card
              v-for="r in pub.visibleRecords"
              :key="r.id"
              size="small"
              :title="r.articleTitle"
            >
              <template #header-extra>
                <n-space align="center">
                  <n-tag size="small">{{ platformName(r.platform) }}</n-tag>
                  <n-tag :type="articleStatusTagType(r.articleStatus)" size="small">{{ ARTICLE_STATUS_LABELS[r.articleStatus] }}</n-tag>
                  <!--
                    **「改数」**：填错了要能改。
                    后端 `domain/publish_record.rs` **放行**「已发布」的文章再回填
                    （它自己的注释写着：只认「已批准」的话，
                    回填这个功能一辈子只能用一次）。
                    所以已发布的记录也要能再开一次回填弹窗。
                  -->
                  <n-button
                    size="small"
                    @click="openBackfill({ id: r.articleId, title: r.articleTitle }, r)"
                  >
                    改数
                  </n-button>
                  <!--
                    **评论**：每条发布记录各有一份评论。
                    弹窗而不是内嵌——内嵌会把「发布记录」这条主线撑开。
                  -->
                  <n-button size="small" @click="openComments(r)">评论</n-button>
                </n-space>
              </template>
              <n-space vertical size="small">
                <n-text depth="3" style="font-size: 12px">
                  发布 {{ r.publishedAt ?? '—' }}　数据截至 {{ r.dataCutoffAt ?? '—' }}　抓回 {{ r.fetchedAt ?? '—' }}
                </n-text>
                <n-text style="font-size: 12px">
                  阅读 {{ r.views }}　点赞 {{ r.likes }}　收藏 {{ r.saves }}
                  转发 {{ r.shares }}　涨粉 {{ r.fans }}
                </n-text>
                <n-text v-if="r.url" style="font-size: 12px">
                  {{ r.url }}
                </n-text>
              </n-space>
            </n-card>
          </n-space>
          <!--
            **刷新失败要说出来**（与上面那条同一口径）：
            store 在同一人设刷新失败时**保留旧列表**，
            列表非空时那句「读取失败」就看不见了。
          -->
          <n-alert
            v-if="pub.failed && pub.visibleRecords.length > 0"
            type="error"
            size="small"
            :show-icon="false"
          >
            发布记录读取失败，下面这份可能不是最新的，请点「刷新」重试
          </n-alert>
          <n-empty v-if="pub.visibleRecords.length === 0" :description="emptyDescription" />
        </n-card>
      </n-space>
    </n-card>

    <!--
      **回填表单**。
      **弹窗而不是内嵌表单**：回填是**低频**动作，
      把 8 个字段常驻在页面上会把「发布记录」这条主线挤没了。
    -->
    <n-modal
      :show="editing !== null"
      preset="card"
      :title="editing ? `回填：${editing.title}` : '回填'"
      style="width: 420px"
      @update:show="onModalShow"
    >
      <n-space vertical size="small">
        <!--
          **改数模式要说清两件事**：
          平台是那条记录的标识（后端唯一键是 `(article_id, platform)`），
          换平台就是**另起一条**；
          以及「数值留空按 0 记」——后端就是这么存的。
        -->
        <n-alert v-if="editing?.existing" type="info" size="small" :show-icon="false">
          改的是这一条记录。平台是它的标识，换成别的平台就是另起一条。
        </n-alert>
        <n-text depth="3" style="font-size: 12px">数值没填的按 0 记；数据截至留空会抹成空。</n-text>
        <n-select
          :value="form.platform"
          :options="platformOptions"
          placeholder="平台"
          @update:value="onPlatformChange"
        />
        <n-input v-model:value="form.url" placeholder="平台上的文章链接" size="small" />
        <n-input v-model:value="form.publishedAt" placeholder="发布时间，如 2026-12-20 10:00:00" size="small" />
        <n-input v-model:value="form.dataCutoffAt" placeholder="数据截至，如 2026-12-20 10:00:00（平台上的数字统计到什么时候）" size="small" />
        <n-space>
          <n-input-number v-model:value="form.views" placeholder="阅读" size="small" :min="0" />
          <n-input-number v-model:value="form.likes" placeholder="点赞" size="small" :min="0" />
        </n-space>
        <n-space>
          <n-input-number v-model:value="form.saves" placeholder="收藏" size="small" :min="0" />
          <n-input-number v-model:value="form.shares" placeholder="转发" size="small" :min="0" />
        </n-space>
        <n-input-number v-model:value="form.fans" placeholder="涨粉" size="small" :min="0" />
        <n-space justify="end">
          <n-button size="small" @click="closeBackfill()">取消</n-button>
          <n-button size="small" type="primary" :loading="submitting" @click="submit">
            回填
          </n-button>
        </n-space>
      </n-space>
    </n-modal>

    <!--
      **评论弹窗**。
      **弹窗而不是内嵌**：评论是**每条发布记录各有一份**，
      内嵌到卡片里会把「发布记录」这条主线撑开。
    -->
    <n-modal
      :show="commentTarget !== null"
      preset="card"
      :title="commentTarget ? `评论：${commentTarget.articleTitle}` : '评论'"
      style="width: 640px"
      @update:show="onCommentShow"
    >
      <n-space vertical size="small">
        <n-space align="center">
          <n-button size="small" :loading="cm.loading" @click="reloadComments">刷新</n-button>
          <!--
            **打标按钮的禁用条件里有 `cm.busy`**：一次打标**只吃一次当日额度**，
            而「在途时再点一次」会**再吃一次**。
            `n-button` 在 `loading` 时不派发 click，但那是**第三方内部**的实现；
            `busy` 变成 true 到 Vue 下一次渲染之间还有窗口，
            那一下真的能把第二次请求发出去——所以这道门**自己也要写**。
          -->
          <n-button
            size="small"
            type="primary"
            :loading="cm.busy"
            :disabled="cm.busy || !cm.loaded || cm.failed || (cm.untaggedExact && cm.untaggedCount === 0)"
            @click="submitTag"
          >
            {{ untaggedLabel }}
          </n-button>
        </n-space>

        <!--
          **粘贴导入**：一行一条。
          后端会把重复的评论合并进已有那条，所以重复粘贴不会灌出一堆重复。
        -->
        <n-input
          v-model:value="pasteText"
          type="textarea"
          :rows="3"
          size="small"
          placeholder="把评论粘在这里，一行一条"
        />
        <n-space justify="end">
          <n-button size="small" :loading="cm.busy" :disabled="pasteText.trim() === ''" @click="submitImport">导入</n-button>
        </n-space>

        <!--
          **抓取**：抓一个公开评论页。
          **选择器留空就用内置的那几个**——常见评论区结构多半能命中。
        -->
        <n-input v-model:value="fetchUrl" size="small" placeholder="公开评论页地址" />
        <n-input v-model:value="fetchSelector" size="small" placeholder="CSS 选择器（留空就用内置的那几个）" />
        <n-space justify="end">
          <!--
            **地址没填就把按钮灰掉**：与「导入」同一口径。
            不灰的话点了**什么都不发生**（`submitFetch` 里 `url === ''` 直接返回），
            用户既看不到报错也看不到提示，只觉得「这按钮坏了」。
          -->
          <n-button
            size="small"
            :loading="cm.busy"
            :disabled="fetchUrl.trim() === ''"
            @click="submitFetch"
          >
            抓取
          </n-button>
        </n-space>

        <!--
          **读取失败要说出来**：store 在读失败时**保留旧列表**，
          只挂空状态的话，列表非空时那句「读取失败」就看不见了。
        -->
        <n-alert v-if="cm.failed" type="error" size="small" :show-icon="false">
          读取评论失败，下面这份可能不是最新的，请点「刷新」重试
        </n-alert>

        <n-text v-if="cm.lastResult" depth="3" style="font-size: 12px">
          {{ cm.lastResult }}
        </n-text>

        <!--
          **列表限高**：弹窗的 body 是 `overflow: visible`，而 `blockScroll` 默认
          **锁住页面滚动**——不套滚动条的话，200 条评论会把弹窗撑到远超视口，
          顶部的按钮和底部的列表都够不着。
          **空状态留在滚动条外面**：列表为空时里面没东西，不需要滚。
        -->
        <n-scrollbar style="max-height: 360px">
          <n-space vertical size="small">
            <n-card v-for="c in cm.comments" :key="c.id" size="small">
              <n-space vertical size="small">
                <n-text>{{ c.content }}</n-text>
                <n-space size="small">
                  <n-tag v-if="c.sentiment" size="small" :type="sentimentTagType(c.sentiment)">
                    {{ SENTIMENT_LABELS[c.sentiment] }}
                  </n-tag>
                  <n-tag v-if="c.intent" size="small">{{ c.intent }}</n-tag>
                  <n-tag v-if="c.topic" size="small">{{ c.topic }}</n-tag>
                </n-space>
              </n-space>
            </n-card>
          </n-space>
        </n-scrollbar>
        <n-empty v-if="cm.comments.length === 0" :description="commentEmptyDescription" size="small" />
      </n-space>
    </n-modal>
  </n-space>
</template>
