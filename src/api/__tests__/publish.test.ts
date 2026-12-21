import { describe, expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 这里替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { invoke } from '@tauri-apps/api/core'
import { approveArticle, listPublishRecords, upsertPublishRecord } from '../publish'

/**
 * IPC 契约护栏：命令名与参数键不得漂移。
 *
 * 后端 Rust 侧写的是 `article_id` / `ip_id`，但 tauri-macros 默认
 * `argument_case = ArgumentCase::Camel`——前端必须发 `articleId` / `ipId`。
 * 后端侧的对应用例在 `src-tauri/tests/publish_commands.rs`。
 */
describe('api/publish 命令契约', () => {
  /** 依次调用全部命令，返回 invoke 的调用记录。 */
  async function callAll() {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)
    await approveArticle(7)
    await upsertPublishRecord({ articleId: 7, platform: 'wechat', views: 10 })
    await listPublishRecords(3)
    return vi.mocked(invoke).mock.calls
  }

  it('命令名不得漂移', async () => {
    const calls = await callAll()

    expect(calls.map((c) => c[0])).toEqual([
      'approve_article',
      'upsert_publish_record',
      'list_publish_records',
    ])
  })

  /**
   * 参数键必须是 **camelCase**。
   *
   * 传 `article_id` 会得到 "missing required key"——**运行期才炸**，
   * 编译期一点提示都没有。
   */
  it('参数键是 camelCase，不是 snake_case', async () => {
    const calls = await callAll()

    expect(calls[0]?.[1]).toEqual({ articleId: 7 })
    expect(calls[1]?.[1]).toEqual({ input: { articleId: 7, platform: 'wechat', views: 10 } })
    expect(calls[2]?.[1]).toEqual({ ipId: 3, limit: null })
  })

  /**
   * **回填的载荷必须整个包在 `input` 里**。
   *
   * 后端的命令签名是 `upsert_publish_record(input: PublishRecordInput)`——
   * 平铺成 `articleId` / `platform` 会得到 "missing required key `input`"。
   */
  it('回填的载荷整个包在 input 里', async () => {
    const calls = await callAll()

    expect(Object.keys(calls[1]?.[1] as object)).toEqual(['input'])
  })
})
