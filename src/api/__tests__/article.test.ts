import { describe, expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 这里替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { invoke } from '@tauri-apps/api/core'
import {
  cancelGenerate,
  generateArticle,
  getArticle,
  listArticles,
  regenerateSection,
  saveDraft,
} from '../article'
import { deleteApiKey, hasApiKey, setApiKey } from '../settings'

/**
 * IPC 契约护栏：命令名与参数键不得漂移。
 *
 * 后端 Rust 侧写的是 `ip_id` / `material_id`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`——
 * 前端必须发 `ipId` / `materialId`。传 snake_case 会得到
 * "missing required key"，而那是**运行期**才炸，编译期看不出来。
 */
describe('api/article 命令契约', () => {
  /** 依次调用全部命令，返回 invoke 的调用记录。 */
  async function callAll() {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)
    await listArticles(7)
    await getArticle(3)
    await saveDraft(3, '标题', '正文')
    await generateArticle(7)
    await regenerateSection(3, 10, 20)
    await cancelGenerate(9)
    return vi.mocked(invoke).mock.calls
  }

  it('命令名不得漂移', async () => {
    const calls = await callAll()

    expect(calls.map((c) => c[0])).toEqual([
      'list_articles',
      'get_article',
      'save_draft',
      'generate_article',
      'regenerate_section',
      'cancel_generate',
    ])
  })

  it('参数键必须是 camelCase', async () => {
    const calls = await callAll()

    expect(calls[0][1]).toEqual({ ipId: 7, status: null, limit: null })
    expect(calls[1][1]).toEqual({ id: 3 })
    expect(calls[2][1]).toEqual({ id: 3, title: '标题', contentMd: '正文' })
    expect(calls[3][1]).toEqual({ ipId: 7, materialId: null })
    // **区间是 UTF-16 下标**：原样传，不在前端换算。
    expect(calls[4][1]).toEqual({ id: 3, start: 10, end: 20 })
    expect(calls[5][1]).toEqual({ taskId: 9 })
  })

  it('取消命令成功时回 true 而不是 null', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue(null as never)

    await expect(cancelGenerate(9)).resolves.toBe(true)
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
