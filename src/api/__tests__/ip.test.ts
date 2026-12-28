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

import { getIpProfile, listIps, previewPrompt, saveIpProfile } from '../ip'
import type { IpProfile, PromptVersion } from '../../types/models'

/** 完整的人设草稿。键名与 `src/stores/ip.ts::emptyProfile()` 逐字一致。 */
const DRAFT: IpProfile = {
  id: 0,
  name: '老王',
  domain: '后端架构',
  persona: '十年后端',
  tone: null,
  audience: null,
  fixedViews: null,
  catchphrases: null,
  endingTpl: null,
  bannedTopics: null,
  bannedWords: null,
  endingMarkers: null,
  bannedWholeWord: false,
  createdAt: null,
  updatedAt: null,
}

describe('ip api', () => {
  beforeEach(() => {
    // **先重置 mock**：否则上一条用例的调用会混进这一条的断言里。
    invokeMock.mockReset()
  })

  it('list_ips 调用 list_ips 命令且不带参数', async () => {
    invokeMock.mockResolvedValue([])
    await listIps()
    expect(invokeMock).toHaveBeenCalledWith('list_ips', undefined)
  })

  it('get_ip_profile 把 id 放进具名参数', async () => {
    invokeMock.mockResolvedValue({ id: 7 })
    await getIpProfile(7)
    expect(invokeMock).toHaveBeenCalledWith('get_ip_profile', { id: 7 })
  })

  it('save_ip_profile 把 profile 放进具名参数', async () => {
    invokeMock.mockResolvedValue({ id: 1 })
    await saveIpProfile(DRAFT)
    expect(invokeMock).toHaveBeenCalledWith('save_ip_profile', { profile: DRAFT })
  })

  it('preview_prompt 把表单当前状态与版本一起传过去', async () => {
    invokeMock.mockResolvedValue({ system: 's' })
    const version: PromptVersion = {
      id: 3,
      ipId: 1,
      version: 'v1',
      body: '开头直接给结论',
      spec: null,
      isActive: true,
      createdAt: null,
    }
    await previewPrompt(DRAFT, '多用反例', version)
    expect(invokeMock).toHaveBeenCalledWith('preview_prompt', {
      profile: DRAFT,
      directives: '多用反例',
      version,
    })
  })

  it('preview_prompt 不传版本与指令时给 null', async () => {
    invokeMock.mockResolvedValue({ system: 's' })
    await previewPrompt(DRAFT)
    expect(invokeMock).toHaveBeenCalledWith('preview_prompt', {
      profile: DRAFT,
      directives: null,
      version: null,
    })
  })
})
