import { beforeEach, describe, expect, it, vi } from 'vitest'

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
  beforeEach(() => {
    // **先重置 mock**：否则上一条用例的调用会混进这一条的断言里。
    invokeMock.mockReset()
  })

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

  /**
   * **省略 `spec` 也发 `null`**：参数对象每次都一样，
   * 后端拿到的永远是「有 `spec` 键」，不是「键时有时无」。
   */
  it('create_prompt_version 不传 spec 时也发 null', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    await createPromptVersion(7, '开头直接给结论')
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

  /**
   * **返回值原样透传**：封装不许吞掉后端的结果，
   * 也不许把它换成别的东西。
   */
  it('invoke 的返回值原样透传给调用方', async () => {
    const versions = [
      {
        id: 1,
        ipId: 7,
        version: 'v1',
        body: '开头直接给结论',
        spec: null,
        isActive: true,
        createdAt: null,
      },
    ]
    invokeMock.mockResolvedValue(versions)
    const list = await listPromptVersions(7)
    expect(list).toEqual(versions)
  })
})
