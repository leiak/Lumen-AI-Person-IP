import { describe, expect, it, vi } from 'vitest'

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }))

vi.mock('@tauri-apps/api/core', () => ({
  invoke: invokeMock,
}))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 与 settings.test.ts 同样替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { listIps, saveIpProfile, previewPrompt } from '../ip'

describe('ip api', () => {
  it('list_ips 调用 list_ips 命令且不带参数', async () => {
    invokeMock.mockResolvedValue([])
    await listIps()
    expect(invokeMock).toHaveBeenCalledWith('list_ips', undefined)
  })

  it('save_ip_profile 把 profile 放进具名参数', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    const profile = { id: 0, name: '老王' } as never
    await saveIpProfile(profile)
    expect(invokeMock).toHaveBeenCalledWith('save_ip_profile', { profile })
  })

  it('preview_prompt 把表单当前状态传过去', async () => {
    invokeMock.mockResolvedValue({ system: 's' })
    const profile = { id: 0, name: '老王' } as never
    await previewPrompt(profile)
    expect(invokeMock).toHaveBeenCalledWith('preview_prompt', { profile })
  })
})
