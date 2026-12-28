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

import { activatePrompt, createPromptVersion, listPromptVersions } from '../prompt'

describe('prompt api', () => {
  it('list_prompt_versions 把 ipId 放进具名参数', async () => {
    invokeMock.mockResolvedValue([])
    await listPromptVersions(7)
    expect(invokeMock).toHaveBeenCalledWith('list_prompt_versions', { ipId: 7 })
  })

  it('create_prompt_version 把 body 与 spec 一起传过去', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    await createPromptVersion(7, '开头直接给结论', '{"wordRange": "1500 字"}')
    expect(invokeMock).toHaveBeenCalledWith('create_prompt_version', {
      ipId: 7,
      body: '开头直接给结论',
      spec: '{"wordRange": "1500 字"}',
    })
  })

  it('create_prompt_version 不给 spec 时传 null', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    await createPromptVersion(7, '开头直接给结论', null)
    expect(invokeMock).toHaveBeenCalledWith('create_prompt_version', {
      ipId: 7,
      body: '开头直接给结论',
      spec: null,
    })
  })

  it('activate_prompt 把 id 放进具名参数', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    await activatePrompt(3)
    expect(invokeMock).toHaveBeenCalledWith('activate_prompt', { id: 3 })
  })
})
