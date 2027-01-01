import { describe, expect, it } from 'vitest'
import { PLATFORM_COLORS, formatCount, platformBarOption, trendLineOption } from '../theme'
import type { PlatformStat, TrendPoint } from '../../types/models'

/**
 * 从 option 里读要断言的那几个字段。
 *
 * **为什么要转一次**：`EChartsCoreOption` 的字段类型是开放的
 * （ECharts 用的是索引签名，字段值是 `unknown`），
 * 不转一下就没法读 `series[0].data[0].value`。
 */
function shape(option: unknown) {
  return option as {
    yAxis: { min: number }
    series: Array<{
      type: string
      data: Array<{ value: number; itemStyle: { color: string } }>
      label: { show: boolean; position: string }
    }>
  }
}

/** 造四个平台的合计（数字随便给，测试只关心形状与颜色）。 */
function platformRows(): PlatformStat[] {
  return [
    { platform: 'wechat', published: 3, views: 300, likes: 30, saves: 0, shares: 0, fans: 0, comments: 5 },
    { platform: 'xiaohongshu', published: 2, views: 200, likes: 20, saves: 0, shares: 0, fans: 0, comments: 4 },
    { platform: 'zhihu', published: 1, views: 100, likes: 10, saves: 0, shares: 0, fans: 0, comments: 0 },
    { platform: 'toutiao', published: 0, views: 0, likes: 0, saves: 0, shares: 0, fans: 0, comments: 0 },
  ]
}

describe('chart theme', () => {
  it('大数字给千分位', () => {
    expect(formatCount(12345)).toBe('12,345')
    expect(formatCount(0)).toBe('0')
  })

  it('四个平台四个颜色，且两两不同', () => {
    const colors = Object.values(PLATFORM_COLORS)
    expect(colors).toHaveLength(4)
    // **撞色就分不出是哪个平台了**——四个平台是四个色，不能少。
    expect(new Set(colors).size, '两个平台撞色就分不出是哪个了').toBe(4)
  })

  it('柱状图的四根柱子对得上数据，颜色是各平台的颜色', () => {
    const opt = shape(platformBarOption(platformRows(), 'views'))
    expect(opt.series).toHaveLength(1)
    expect(opt.series[0].type).toBe('bar')
    expect(opt.series[0].data.map((d) => d.value)).toEqual([300, 200, 100, 0])
    expect(opt.series[0].data.map((d) => d.itemStyle.color)).toEqual([
      PLATFORM_COLORS.wechat,
      PLATFORM_COLORS.xiaohongshu,
      PLATFORM_COLORS.zhihu,
      PLATFORM_COLORS.toutiao,
    ])
  })

  it('柱状图从零起，数值标在柱子上方', () => {
    // **y 轴不从 0 起，图就在撒谎**——100 与 110 会被画成差了十倍。
    const opt = shape(platformBarOption(platformRows(), 'published'))
    expect(opt.yAxis.min).toBe(0)
    expect(opt.series[0].label.show).toBe(true)
    expect(opt.series[0].label.position).toBe('top')
  })

  it('趋势图只画一条线，线上是每天的阅读数', () => {
    const points: TrendPoint[] = [
      { date: '2026-12-18', published: 1, views: 100, likes: 10 },
      { date: '2026-12-19', published: 0, views: 0, likes: 0 },
    ]
    const opt = shape(trendLineOption(points))
    // **只画一条**：阅读与点赞差一个数量级，共用一根轴会让点赞那条贴着底走。
    expect(opt.series).toHaveLength(1)
    expect(opt.series[0].type).toBe('line')
    expect(opt.series[0].data.map((d) => d.value)).toEqual([100, 0])
    expect(opt.yAxis.min).toBe(0)
  })
})
