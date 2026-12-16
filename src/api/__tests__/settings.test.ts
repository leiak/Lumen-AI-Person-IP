import { describe, expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 这里替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { invoke } from '@tauri-apps/api/core'
import { deleteApiKey, getSettings, hasApiKey, saveSettings, ping, setApiKey } from '../settings'

/**
 * IPC 契约护栏：命令名与参数键不得漂移。
 *
 * Rust 侧命令改名 / 参数改名时，前端单测全绿、运行时才报 "command not found"。
 * 这条测试把契约钉死。
 */
describe('api/settings 命令契约', () => {
  it('get_settings / ping / save_settings 的命令名与参数键不得漂移', async () => {
    vi.mocked(invoke).mockResolvedValue({} as never)
    await getSettings()
    await ping()
    await saveSettings({} as never)

    // invokeApi(cmd, args?) 在 args 为 undefined 时调的是 invoke<T>(cmd, undefined)，
    // 所以前两个调用的第二个实参是 undefined，而不是 {}。
    expect(vi.mocked(invoke).mock.calls.map((c) => c[0])).toEqual([
      'get_settings',
      'ping',
      'save_settings',
    ])
    expect(vi.mocked(invoke).mock.calls[0][1]).toBeUndefined()
    expect(vi.mocked(invoke).mock.calls[1][1]).toBeUndefined()
    expect(vi.mocked(invoke).mock.calls[2][1]).toEqual({ settings: {} })
  })
})

/**
 * 密钥三命令的契约。
 *
 * **明文只进系统钥匙串**：后端不回显，前端也拿不到。
 */
describe('api/settings 密钥命令契约', () => {
  it('命令名与参数键不得漂移', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue(null as never)

    await setApiKey('sk-test')
    await hasApiKey()
    await deleteApiKey()

    const calls = vi.mocked(invoke).mock.calls
    expect(calls.map((c) => c[0])).toEqual(['set_api_key', 'has_api_key', 'delete_api_key'])
    expect(calls[0][1]).toEqual({ apiKey: 'sk-test' })
    // **没有参数**：少传一个键后端会当成缺参数。
    expect(calls[1][1]).toBeUndefined()
    expect(calls[2][1]).toBeUndefined()
  })

  it('写入与删除成功时回 true 而不是 null', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue(null as never)

    await expect(setApiKey('sk-test')).resolves.toBe(true)
    await expect(deleteApiKey()).resolves.toBe(true)
  })
})
