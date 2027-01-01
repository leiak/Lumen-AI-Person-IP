import { describe, expect, it } from 'vitest'
import { ipScopedState } from '../scopedState'

describe('scoped state', () => {
  it('没有选中人设时是那一档', () => {
    expect(ipScopedState(false, false, false, false, false, '还没有数据').text).toBe('还没有选中人设')
  })

  /**
   * **读取中排在读取失败前面**。
   *
   * 重读在飞的时候上一轮的 `failed` 可能还是真的，
   * 界面这时应该说「读取中」——说「失败」是**过期**的结论。
   */
  it('读取中排在读取失败前面', () => {
    expect(ipScopedState(true, true, true, false, false, '还没有数据').text).toBe('读取中')
  })

  it('读取失败那一档是标签并带重试提示', () => {
    const s = ipScopedState(true, false, true, false, false, '还没有数据')
    expect(s.kind).toBe('tag')
    expect(s.text).toBe('读取失败')
    expect(s.hint).toContain('重新读取')
  })

  it('还没问过时是正在读取', () => {
    expect(ipScopedState(true, false, false, false, false, '还没有数据').text).toBe('正在读取…')
  })

  it('有数据时不说话', () => {
    // **最后一档是「还没有…」**：有数据时说它就是假话。
    expect(ipScopedState(true, false, false, true, true, '还没有数据').text).toBe('')
  })

  it('没数据时是那一档的文案', () => {
    expect(ipScopedState(true, false, false, true, false, '还没有复盘').text).toBe('还没有复盘')
  })
})
