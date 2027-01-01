/**
 * 看板图表的**统一色板与共用片段**。
 *
 * **规范写在计划书第二节**（`docs/superpowers/plans/2026-12-10-s8-dashboard.md`
 * 的「二、图表规范」）：分类色四个平台各占一个颜色、**跨图不变**；
 * 中性色给文字与线；y 轴从 0 起；只留横向网格线。
 *
 * **为什么颜色要集中在一个文件里**：散在各页面上，迟早两家图上
 * 「公众号」一个是蓝一个是橙——**颜色一乱，图就在骗人**。
 *
 * **这个文件不许 `import` echarts 的运行时**（只 `import type`）：
 * 它被 vitest 的 node 环境用例直接引进来，
 * 运行时依赖会拖进一整个浏览器库。
 */
import type { EChartsCoreOption } from 'echarts/core'
import { PLATFORM_LABELS } from '../types/models'
import type { Platform, PlatformStat, TrendPoint } from '../types/models'

/**
 * 四个平台的分类色（**定性色**：颜色本身带信息）。
 *
 * **跨图不变**：平台对比图里的公众号是蓝的，
 * 别处的公众号也得是蓝的——颜色是**这一栏的标签**，不是装饰。
 *
 * **为什么是这四个色值**：这是一套分类色，相邻两色在色相上分得开，
 * 色盲用户靠明度差也能分辨。**不许按平台名取色**
 * （比如小红书配粉红）——那样颜色就成了装饰，读图时没有信息。
 */
export const PLATFORM_COLORS: Record<Platform, string> = {
  wechat: '#4C78A8',
  xiaohongshu: '#F58518',
  zhihu: '#54A24B',
  toutiao: '#E45756',
}

/** 中性色（文字与线）。 */
export const NEUTRAL = {
  /** 轴标签、次要文字（白底上约 5.9:1，过 4.5:1）。 */
  text: '#5B6470',
  /** 横向网格线（浅灰细线，不抢数据）。 */
  grid: '#E6E8EB',
  /** 坐标轴线、零基线（比网格线深一档）。 */
  axis: '#C8CCD2',
}

/**
 * 趋势线的颜色。
 *
 * **刻意不用四个平台色里的任何一个**：那四个颜色在别处都表示「某个平台」，
 * 趋势线是**所有平台合计**的一条线——借用平台色会让人以为这条线是某个平台的。
 */
export const TREND_COLOR = '#3A424E'

/**
 * 千分位（`10000` 读作 `10,000`）。
 *
 * **阅读数常常上万**：`10000` 与 `10,000` 是同一个数，
 * 后者一眼就能看出「几万」，前者得数零。
 */
export function formatCount(n: number): string {
  return n.toLocaleString('zh-CN')
}

/** 平台色。 */
export function platformColor(p: Platform): string {
  return PLATFORM_COLORS[p]
}

/**
 * 平台对比柱状图。
 *
 * **单系列**：一根柱子一个平台，**不要图例**——x 轴上的平台名就是图例，
 * 图例是多余的。
 *
 * **每根柱子上方标数值**：能直接标在图上的数字，
 * 就不要让用户去网格线之间估。
 *
 * @param metric 画哪个数：`published`（发布条数）或 `views`（阅读数）
 */
export function platformBarOption(
  rows: PlatformStat[],
  metric: 'published' | 'views',
): EChartsCoreOption {
  const metricName = metric === 'published' ? '发布' : '阅读'
  // **tooltip 里要显示那个数**：ECharts 的 formatter 回调拿到的
  // `axisValue` 是**轴上的标签**（平台名），数要从自己这份数据里找回来。
  const byLabel = new Map<string, number>()
  rows.forEach((r) => byLabel.set(PLATFORM_LABELS[r.platform], r[metric]))
  return {
    grid: { left: 8, right: 24, top: 28, bottom: 8, containLabel: true },
    tooltip: {
      trigger: 'axis',
      axisPointer: { type: 'shadow' },
      // **参数要写明类型**：ECharts 的选项类型是开放索引签名，
      // 不写的话 `params` 是隐式 `any`，`strict` 下直接报错。
      formatter: (params: unknown): string => {
        const list = (Array.isArray(params) ? params : [params]) as Array<{
          axisValue?: string
        }>
        const label = list[0]?.axisValue ?? ''
        const v = byLabel.get(label)
        if (v == null) return label
        return `${label}<br/>${metricName} ${formatCount(v)}`
      },
    },
    xAxis: {
      type: 'category',
      data: rows.map((r) => PLATFORM_LABELS[r.platform]),
      axisLine: { lineStyle: { color: NEUTRAL.axis } },
      axisTick: { show: false },
      axisLabel: { color: NEUTRAL.text },
    },
    yAxis: {
      type: 'value',
      // **零基线**：y 轴不从 0 起，一根 100 的柱与一根 110 的柱
      // 会被画成「差了 10 倍」——**图在撒谎**。
      min: 0,
      axisLabel: { color: NEUTRAL.text },
      // **只留横向的网格线**：x 方向的网格线一律关掉。
      splitLine: { lineStyle: { color: NEUTRAL.grid, width: 1 } },
    },
    series: [
      {
        type: 'bar',
        data: rows.map((r) => ({
          value: r[metric],
          itemStyle: { color: platformColor(r.platform) },
        })),
        // **标注优先**：数值直接标在柱子上方。
        label: { show: true, position: 'top', color: NEUTRAL.text },
      },
    ],
  }
}

/**
 * 每日阅读趋势折线图。
 *
 * **只画一条线**（每日阅读数）：阅读（几千）与点赞（几十）差一个数量级，
 * 画在**同一根轴**上，点赞那条线会贴着底走——
 * **两个量级不同的东西不能共用一根轴**。
 *
 * **tooltip 里给全量**：那天的发布 / 阅读 / 点赞三个数
 * （后端 `TrendPoint` 就这三个）。
 *
 * **不逐点标数**：点太密，标了就是一团糊——用 tooltip。
 */
export function trendLineOption(points: TrendPoint[]): EChartsCoreOption {
  const byDate = new Map<string, TrendPoint>()
  points.forEach((p) => byDate.set(p.date, p))
  return {
    grid: { left: 8, right: 24, top: 28, bottom: 8, containLabel: true },
    tooltip: {
      trigger: 'axis',
      // **参数要写明类型**：理由同 `platformBarOption`。
      formatter: (params: unknown): string => {
        const list = (Array.isArray(params) ? params : [params]) as Array<{
          axisValue?: string
        }>
        const date = list[0]?.axisValue ?? ''
        const p = byDate.get(date)
        if (!p) return date
        return [
          date,
          `发布 ${formatCount(p.published)}`,
          `阅读 ${formatCount(p.views)}`,
          `点赞 ${formatCount(p.likes)}`,
        ].join('<br/>')
      },
    },
    xAxis: {
      type: 'category',
      data: points.map((p) => p.date),
      boundaryGap: false,
      axisLine: { lineStyle: { color: NEUTRAL.axis } },
      axisTick: { show: false },
      // **日期多的时候标签会挤成一团**：`hideOverlap` 让 ECharts
      // 自己挑能放下的那些显示。
      axisLabel: { color: NEUTRAL.text, hideOverlap: true },
    },
    yAxis: {
      type: 'value',
      // **零基线**：理由同 `platformBarOption`。
      min: 0,
      axisLabel: { color: NEUTRAL.text },
      splitLine: { lineStyle: { color: NEUTRAL.grid, width: 1 } },
    },
    series: [
      {
        type: 'line',
        name: '每日阅读',
        // **数据项用 `{ value }` 的形状**（不是裸数字）：
        // 柱状与折线共用同一种数据项形状——`series[0].data[i].value`
        // 是这一列的读法，工具与用例都按它来。
        data: points.map((p) => ({ value: p.views })),
        showSymbol: false,
        lineStyle: { color: TREND_COLOR, width: 2 },
        itemStyle: { color: TREND_COLOR },
      },
    ],
  }
}
