import { describe, expect, it } from 'vitest'
import { recentPeriod } from '../period'

/** 今天的 `YYYY-MM-DD`（本地时区）。 */
function today(): string {
  const d = new Date()
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
}

/** 把 `YYYY-MM-DD` 变成 UTC 毫秒数（用来算天数差）。 */
function dayNumber(text: string): number {
  const [y, m, d] = text.split('-').map(Number)
  return Date.UTC(y, m - 1, d)
}

describe('period util', () => {
  /**
   * **前后各取一次**：只取一次的话，跨过午夜的那一瞬间
   * 「取到的今天」与「算出来的今天」会差一天，测试假红。
   */
  it('最近 7 天含今天', () => {
    const before = today()
    const p = recentPeriod(7)
    const after = today()
    const [start, end] = p.split('~')
    expect([before, after], '周期要含今天').toContain(end)
    expect(
      (dayNumber(end!) - dayNumber(start!)) / 86400000,
      '7 天（含今天）是 6 天跨度',
    ).toBe(6)
  })

  it('最近 1 天就是今天', () => {
    const before = today()
    const p = recentPeriod(1)
    const after = today()
    const [start, end] = p.split('~')
    expect(start).toBe(end)
    expect([before, after]).toContain(end)
  })

  it('0 天按 1 天算', () => {
    // **不然起始日晚于结束日**，周期文本成了「倒着的一段」。
    const [start, end] = recentPeriod(0).split('~')
    expect(start).toBe(end)
  })

  /**
   * **负数天数也按 1 天算。**
   *
   * 口径与后端 `src-tauri/src/domain/period.rs` 的 `recent_period` 一致：
   * **天数小于 1 一律按 1 天算**——不然起始日晚于结束日，
   * 周期文本成了「倒着的一段」。
   *
   * **顺带钉住 `Math.floor` 的取整口径**：小数天数**向下取整**，
   * 不是四舍五入（7.9 天按 7 天算）；负的小数也一样取整后再按 1 天算。
   */
  it('负数天数按 1 天算', () => {
    const [start, end] = recentPeriod(-3).split('~')
    expect(start, '-3 天按 1 天算').toBe(end)

    const [negStart, negEnd] = recentPeriod(-3.9).split('~')
    expect(negStart, '负的小数天数也按 1 天算').toBe(negEnd)

    const [fracStart, fracEnd] = recentPeriod(7.9).split('~')
    expect(
      (dayNumber(fracEnd!) - dayNumber(fracStart!)) / 86400000,
      '7.9 天向下取整成 7 天（含今天是 6 天跨度）',
    ).toBe(6)
  })

  /**
   * **周期文本是定宽的**（整串断言）。
   *
   * **两半都要定宽**，而且**中间那个 `~` 不能少**：
   * 后端 `parse_period` 对 `~` 两边的格式是硬要求——
   * `2026-1-2`（月份与日期不补零）过不了位宽检查，会被拒掉。
   */
  it('周期文本是定宽的', () => {
    const period = recentPeriod(30)
    expect(period).toMatch(/^\d{4}-\d{2}-\d{2}~\d{4}-\d{2}-\d{2}$/)
  })
})
