import { describe, expect, it, vi } from 'vitest'

const { errorMock } = vi.hoisted(() => ({ errorMock: vi.fn() }))

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}))

// naive-ui 2.45.3 不导出独立的 `message`，client.ts 走的是 createDiscreteApi。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: errorMock } })),
}))

import { invoke } from '@tauri-apps/api/core'
import { withToast } from '../client'

describe('withToast', () => {
  it('成功时原样返回结果', async () => {
    vi.mocked(invoke).mockResolvedValue({ ok: 1 })
    const r = await withToast(invoke('x'), '加载')
    expect(r).toEqual({ ok: 1 })
    expect(errorMock).not.toHaveBeenCalled()
  })

  it('失败时弹出中文提示并返回 null', async () => {
    vi.mocked(invoke).mockRejectedValue('连接失败')
    const r = await withToast(invoke('x'), '加载')
    expect(r).toBeNull()
    expect(errorMock).toHaveBeenCalledWith('加载失败: 连接失败')
  })

  it('英文错误不原样弹给用户', async () => {
    vi.mocked(invoke).mockRejectedValue('invalid args `source` for command `save_source`: invalid type: string "x", expected i64')
    const r = await withToast(invoke('x'), '保存采集源')
    expect(r).toBeNull()
    expect(errorMock).toHaveBeenCalledWith('保存采集源失败: 未知原因')
  })

  it('Error 对象只取 message，不把 "Error: " 前缀混进提示', async () => {
    vi.mocked(invoke).mockRejectedValue(new Error('无法订阅事件'))
    const r = await withToast(invoke('x'), '订阅采集进度')
    expect(r).toBeNull()
    expect(errorMock).toHaveBeenCalledWith('订阅采集进度失败: 无法订阅事件')
  })
})
