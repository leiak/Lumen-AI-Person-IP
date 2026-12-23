import { describe, expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 这里替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { invoke } from '@tauri-apps/api/core'
import { fetchPublicComments, importComments, listComments, tagComments } from '../comment'

/**
 * IPC 契约护栏：命令名与参数键不得漂移。
 *
 * 后端 Rust 侧写的是 `record_id`，但 tauri-macros 默认
 * `argument_case = ArgumentCase::Camel`——前端必须发 `recordId`。
 * 后端侧的对应用例在 `src-tauri/tests/comment_commands.rs`。
 */
describe('api/comment 命令契约', () => {
  /** 依次调用全部命令，返回 invoke 的调用记录。 */
  async function callAll() {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)
    await importComments(7, '第一条')
    await fetchPublicComments(7, 'https://example.com/a')
    await listComments(7, 50)
    await tagComments(7)
    return vi.mocked(invoke).mock.calls
  }

  it('命令名不得漂移', async () => {
    const calls = await callAll()

    expect(calls.map((c) => c[0])).toEqual([
      'import_comments',
      'fetch_public_comments',
      'list_comments',
      'tag_comments',
    ])
  })

  /**
   * 参数键必须是 **camelCase**。
   *
   * 传 `record_id` 会得到 "missing required key"——**运行期才炸**，
   * 编译期一点提示都没有。
   */
  it('参数键是 camelCase，不是 snake_case', async () => {
    const calls = await callAll()

    expect(calls[0]?.[1]).toEqual({ recordId: 7, text: '第一条' })
    expect(calls[1]?.[1]).toEqual({
      recordId: 7,
      url: 'https://example.com/a',
      selector: null,
    })
    expect(calls[2]?.[1]).toEqual({ recordId: 7, limit: 50 })
    expect(calls[3]?.[1]).toEqual({ recordId: 7 })
  })

  /**
   * **可选参数的非 null 值必须原样传给后端**。
   *
   * 上面那条只钉了「不传」的那一档（`selector: null`）。
   * 把 `selector: selector ?? null` 改成写死的 `selector: null`，
   * 「用户自己填的 CSS 选择器」这条路就被悄悄掐掉了，
   * 而上面那条**照样全绿**。
   */
  it('可选参数的非 null 值必须原样传给后端', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)

    await fetchPublicComments(7, 'https://example.com/a', '.comment-list')

    expect(vi.mocked(invoke).mock.calls[0]?.[1]).toEqual({
      recordId: 7,
      url: 'https://example.com/a',
      selector: '.comment-list',
    })
  })

  it('不传 limit 时退化成 null 而不是 undefined', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)

    await listComments(7)

    // **`limit: undefined` 会被 JSON.stringify 丢掉整个键**，
    // 断言里必须写 `null` 才钉得住这一档。
    expect(vi.mocked(invoke).mock.calls[0]?.[1]).toEqual({ recordId: 7, limit: null })
  })

  /**
   * **返回值原样透传**：封装不许吞掉后端的结果，
   * 也不许把它换成别的东西。
   */
  it('invoke 的返回值原样透传给调用方', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue({ parsed: 1, imported: 1, duplicated: 0 } as never)

    const r = await importComments(7, '第一条')

    expect(r).toEqual({ parsed: 1, imported: 1, duplicated: 0 })
  })
})
