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

  it('周期文本是定宽的', () => {
    const [start] = recentPeriod(30).split('~')
    expect(start).toMatch(/^\d{4}-\d{2}-\d{2}$/)
  })
})
