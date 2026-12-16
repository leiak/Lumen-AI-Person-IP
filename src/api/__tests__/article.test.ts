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
  READY_EVENT,
  regenerateSection,
  saveDraft,
  STREAM_EVENT,
} from '../article'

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

  it('可选参数的非 null 值必须原样传给后端', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)

    await listArticles(7, 'draft', 20)
    await generateArticle(7, 42)

    // **为什么单独钉这一档**：上面那条只验了「不传」的那一档（全是 null）。
    // 把 `materialId: materialId ?? null` 改成写死的 `materialId: null`，
    // 「用素材生成」这条路就被悄悄掐掉了，而上面那条**照样全绿**。
    const calls = vi.mocked(invoke).mock.calls
    expect(calls[0][1]).toEqual({ ipId: 7, status: 'draft', limit: 20 })
    expect(calls[1][1]).toEqual({ ipId: 7, materialId: 42 })
  })

  it('取消命令成功时回 true 而不是 null', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue(null as never)

    await expect(cancelGenerate(9)).resolves.toBe(true)
  })
})

/**
 * 事件名不许漂移。
 *
 * 前端这两个常量是后端 `commands::article` 里那两个常量的**手工抄写**副本，
 * 两侧之前都没有断言这个字面量。任一侧漂移，前端就会去订阅
 * **后端永远不发**的事件——生成界面一直转圈，而所有测试全绿。
 *
 * **Rust 侧也有一条断言同名常量的测试**：两边各钉一半，
 * 合起来才抓得住单侧漂移（只钉一边的话，另一边改了照样全绿）。
 */
describe('api/article 事件名', () => {
  it('流式正文与生成完成的事件名不得漂移', () => {
    expect(STREAM_EVENT).toBe('task://stream')
    expect(READY_EVENT).toBe('task://ready')
  })
})
