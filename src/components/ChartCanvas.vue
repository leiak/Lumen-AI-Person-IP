<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, watch } from 'vue'
import * as echarts from 'echarts/core'
import { BarChart, LineChart } from 'echarts/charts'
import { GridComponent, LegendComponent, TooltipComponent } from 'echarts/components'
import { CanvasRenderer } from 'echarts/renderers'
import type { EChartsCoreOption } from 'echarts/core'

/**
 * ECharts 的薄封装。
 *
 * **只注册用得到的**：`echarts/core` 的按需注册让包里只打进柱状图与折线图，
 * 饼图、地图那些统统不进来。
 *
 * **`TooltipComponent` 自带轴指示器**：它的 `install` 里会顺带装上
 * `axisPointer`，所以 `trigger: 'axis'` 不用另外注册组件。
 */
echarts.use([
  BarChart,
  LineChart,
  GridComponent,
  LegendComponent,
  TooltipComponent,
  CanvasRenderer,
])

const props = withDefaults(
  defineProps<{
    /** 图表配置（由 `src/charts/theme.ts` 拼出来）。 */
    option: EChartsCoreOption
    /** 画布高度（像素）。 */
    height?: number
  }>(),
  { height: 260 },
)

/** 画布的容器元素。 */
const el = ref<HTMLDivElement | null>(null)
/** ECharts 实例。 */
let chart: echarts.ECharts | null = null
/** 尺寸变化的观察者（窗口缩放、侧边栏折叠都会改画布宽高）。 */
let observer: ResizeObserver | null = null

onMounted(() => {
  if (!el.value) return
  chart = echarts.init(el.value)
  chart.setOption(props.option)
  observer = new ResizeObserver(() => chart?.resize())
  observer.observe(el.value)
})

watch(
  () => props.option,
  (option) => {
    // **整体替换，不合并**：上一张图的系列（比如换周期后平台数变了）
    // 留在新图里就是**幽灵数据**。
    chart?.setOption(option, true)
  },
)

onBeforeUnmount(() => {
  observer?.disconnect()
  observer = null
  // **必须 dispose**：不销毁的话画布与事件监听会一直留着，
  // 反复进出这个页面会越堆越多。
  chart?.dispose()
  chart = null
})
</script>

<template>
  <!--
    **高度用行内样式**：仓库里没有 `<style>` 块（一条都没有），
    这里跟着仓库的约定走，不新开一个样式文件。
  -->
  <div ref="el" :style="{ height: `${props.height}px`, width: '100%' }" />
</template>
