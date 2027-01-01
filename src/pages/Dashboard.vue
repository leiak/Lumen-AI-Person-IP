<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import {
  NButton,
  NCard,
  NDivider,
  NInput,
  NSelect,
  NStatistic,
  NTag,
  NText,
} from 'naive-ui'
import { useIpStore } from '../stores/ip'
import { useDashboardStore } from '../stores/dashboard'
import { ipScopedState } from '../utils/scopedState'
import { recentPeriod } from '../utils/period'
import { formatCount, platformBarOption, trendLineOption } from '../charts/theme'
import ChartCanvas from '../components/ChartCanvas.vue'
import type { Dashboard } from '../types/models'

const ipStore = useIpStore()
const dashStore = useDashboardStore()

/** 人设下拉项。看板是按人设分的，所以先要有人设。 */
const ipOptions = computed(() =>
  ipStore.ips.map((p) => ({ label: p.name || `未命名 #${p.id}`, value: p.id })),
)

/**
 * 周期输入框的内容。
 *
 * **默认给「最近 30 天」的实算值**（不是空串）：空串是「用后端默认」，
 * 而后端默认也是最近 30 天——两边一致，但输入框里写着一个用户看得懂的周期
 * 比写着一个空框好。**留空就是用后端的默认**。
 */
const periodText = ref(recentPeriod(30))

/**
 * 这一屏看板数据（**属于当前选中的人设**的那一份）。
 *
 * **共享状态会串**：看板住在共享的 store 里，它属于**最后一次读的那个 id**
 * （`viewedIpId`）。没人被选中时，store 上挂着的可能是**上一个人设**的数据——
 * 那是别人的东西，不许显示。
 */
const board = computed<Dashboard | null>(() =>
  ipStore.currentId != null && dashStore.viewedIpId === ipStore.currentId
    ? dashStore.dashboard
    : null,
)

/** 状态档（五档，顺序与文案见 `src/utils/scopedState.ts`）。 */
const state = computed(() =>
  ipScopedState(
    ipStore.currentId != null,
    dashStore.loading,
    dashStore.failed,
    dashStore.loaded,
    board.value != null,
    '这段时间里没有发布记录',
  ),
)

/** 平台对比：发布条数。 */
const publishedOption = computed(() =>
  platformBarOption(board.value?.platforms ?? [], 'published'),
)
/** 平台对比：阅读数。 */
const viewsOption = computed(() => platformBarOption(board.value?.platforms ?? [], 'views'))
/** 每日阅读趋势。 */
const trendOption = computed(() => trendLineOption(board.value?.trend ?? []))

/** 读这一屏。 */
async function reload() {
  const ipId = ipStore.currentId
  if (ipId == null) return
  // **留空就是用后端的默认周期**（最近 30 天）——
  // 空串是坏文本，传过去会被后端拒掉。
  await dashStore.load(ipId, periodText.value.trim() || null)
}

/**
 * 换人设：换完立刻重读这一屏。
 *
 * **不用 `watch` 盯着 `currentId`**：`onMounted` 里 `ensureSelected()` 也会改它，
 * 盯着就会多发一趟请求——两趟请求回来时，界面上可能是旧的那一趟。
 */
async function onIpChange(value: string | number | null) {
  if (value == null) return
  ipStore.view(Number(value))
  await reload()
}

onMounted(async () => {
  await ipStore.loadIps()
  await ipStore.ensureSelected()
  await reload()
})
</script>

<template>
  <n-card title="数据看板" :bordered="false">
    <template #header-extra>
      <!--
        **用普通 `div` 而不是 `n-space`**：naive-ui 的 `n-space` 给每个子元素
        写死 `key="1"`，条件渲染的子元素会把 Vue 的头尾同步打断，
        扫出重复 key 的警告（先例与解释见 `src/pages/Materials.vue` 里那段注释）。
        这里三个子元素里有两个是条件渲染的，所以不用 `n-space`。
      -->
      <div style="display: flex; align-items: center; gap: 8px">
        <n-select
          v-if="ipOptions.length"
          :value="ipStore.currentId"
          :options="ipOptions"
          placeholder="选择人设"
          style="width: 200px"
          @update:value="onIpChange"
        />
        <n-input
          v-model:value="periodText"
          placeholder="周期，例：2026-12-18~2026-12-24（留空 = 最近 30 天）"
          style="width: 320px"
        />
        <n-button type="primary" :loading="dashStore.loading" @click="reload">
          重新读取
        </n-button>
      </div>
    </template>

    <!--
      **状态档（五档）**：档位顺序与文案见 `src/utils/scopedState.ts`。
      「读取失败」那一档**旁边补一句小字**告诉用户怎么重试——
      这一页的入口是**页面右上角**那个「重新读取」。
      （按钮名与设置页那个同名：`ipScopedState` 里那句重试提示
      在两页上都成立，一句文案不许只在一页为真。）
    -->
    <div style="display: flex; align-items: center; gap: 8px">
      <n-tag v-if="state.kind === 'tag'" :type="state.type ?? 'default'" size="small">
        {{ state.text }}
      </n-tag>
      <n-text v-else-if="state.text" depth="3" style="font-size: 12px">
        {{ state.text }}
      </n-text>
      <n-text v-if="state.hint" depth="3" style="font-size: 12px">
        {{ state.hint }}
      </n-text>
    </div>

    <!-- **有数据才画**：空的那一档在上面已经说过了。 -->
    <template v-if="board">
      <!--
        **合计区是四个数字格，不画比例条**：阅读与点赞差一个数量级，
        按比例画条形，点赞与评论那两条会被压成看不见的一条线——**那图在骗人**。
        **也不标转化率**：数据不支持的时候说出来就是谎。
      -->
      <div
        style="display: grid; grid-template-columns: repeat(4, 1fr); gap: 16px; margin-top: 16px"
      >
        <n-statistic label="发布">{{ formatCount(board.totals.published) }}</n-statistic>
        <n-statistic label="阅读">{{ formatCount(board.totals.views) }}</n-statistic>
        <n-statistic label="点赞">{{ formatCount(board.totals.likes) }}</n-statistic>
        <n-statistic label="评论">{{ formatCount(board.totals.comments) }}</n-statistic>
      </div>

      <n-divider style="margin: 16px 0" />

      <div style="display: grid; grid-template-columns: 1fr 1fr; gap: 16px">
        <div>
          <n-text strong>各平台发布条数</n-text>
          <chart-canvas :option="publishedOption" :height="240" />
        </div>
        <div>
          <n-text strong>各平台阅读数</n-text>
          <chart-canvas :option="viewsOption" :height="240" />
        </div>
      </div>

      <n-divider style="margin: 16px 0" />

      <n-text strong>每日阅读趋势</n-text>
      <chart-canvas :option="trendOption" :height="260" />

      <n-divider style="margin: 16px 0" />

      <!--
        **爆款与扑街可以重叠**：区间里只有两三篇文章时，两份清单就是同一批。
        **这不是 bug**——总比为了「不重叠」而少给一条强。
      -->
      <div style="display: grid; grid-template-columns: 1fr 1fr; gap: 16px">
        <div>
          <n-text strong>爆款（阅读最高的五篇）</n-text>
          <div v-if="board.topArticles.length">
            <div
              v-for="a in board.topArticles"
              :key="a.articleId"
              style="display: flex; gap: 12px; padding: 4px 0"
            >
              <span style="flex: 1">{{ a.title }}</span>
              <n-text depth="3" style="font-size: 12px">阅读 {{ formatCount(a.views) }}</n-text>
              <n-text depth="3" style="font-size: 12px">点赞 {{ formatCount(a.likes) }}</n-text>
              <n-text depth="3" style="font-size: 12px">评论 {{ formatCount(a.comments) }}</n-text>
            </div>
          </div>
          <n-text v-else depth="3" style="font-size: 12px">这段时间里没有发布记录</n-text>
        </div>
        <div>
          <n-text strong>扑街（阅读最低的五篇）</n-text>
          <div v-if="board.bottomArticles.length">
            <div
              v-for="a in board.bottomArticles"
              :key="a.articleId"
              style="display: flex; gap: 12px; padding: 4px 0"
            >
              <span style="flex: 1">{{ a.title }}</span>
              <n-text depth="3" style="font-size: 12px">阅读 {{ formatCount(a.views) }}</n-text>
              <n-text depth="3" style="font-size: 12px">点赞 {{ formatCount(a.likes) }}</n-text>
              <n-text depth="3" style="font-size: 12px">评论 {{ formatCount(a.comments) }}</n-text>
            </div>
          </div>
          <n-text v-else depth="3" style="font-size: 12px">这段时间里没有发布记录</n-text>
        </div>
      </div>
    </template>
  </n-card>
</template>
