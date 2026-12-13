import { describe, expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 这里替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { invoke } from '@tauri-apps/api/core'
import {
  addMaterial,
  collectMaterials,
  deleteSource,
  listMaterials,
  listSources,
  listTaskRuns,
  saveSource,
} from '../material'

/**
 * IPC 契约护栏：命令名与参数键不得漂移。
 *
 * 后端 Rust 侧写的是 `ip_id`，但 tauri-macros 默认
 * `argument_case = ArgumentCase::Camel`——前端必须发 `ipId`。
 * 这里把命令名与参数键钉死；后端侧的对应用例在
 * `src-tauri/tests/material_commands.rs`。
 */
describe('api/material 命令契约', () => {
  /**
   * 依次调用全部命令，返回 invoke 的调用记录。
   *
   * **每次都调用同一组**：命令名、参数键、载荷都是**成对**的契约，
   * 分开测就看不出「哪条命令配哪份参数」。
   *
   * **先重置 mock**：否则上一条用例的调用会混进这一条的断言里。
   */
  async function callAll() {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)
    await listMaterials(7)
    await addMaterial({ ipId: 7, title: '标题' })
    await collectMaterials(7)
    await listSources()
    await saveSource({ id: 0, name: '源', url: 'https://example.com/feed.xml' })
    await deleteSource(3)
    await listTaskRuns()
    return vi.mocked(invoke).mock.calls
  }

  it('命令名不得漂移', async () => {
    const calls = await callAll()

    expect(calls.map((c) => c[0])).toEqual([
      'list_materials',
      'add_material',
      'collect_materials',
      'list_sources',
      'save_source',
      'delete_source',
      'list_task_runs',
    ])
  })

  it('参数键必须是 camelCase', async () => {
    const calls = await callAll()

    expect(calls[0][1]).toEqual({
      ipId: 7,
      category: null,
      limit: null,
    })
    expect(calls[1][1]).toEqual({
      ipId: 7,
      title: '标题',
      content: null,
      url: null,
      category: null,
    })
    expect(calls[2][1]).toEqual({ ipId: 7 })
    // `list_sources` **不带任何参数**——后端那条命令也没有参数。
    expect(calls[3][1]).toBeUndefined()
    expect(calls[5][1]).toEqual({ id: 3 })
    // `list_task_runs` 的可选参数传 `null`（后端那条命令的 `limit` 也是可选的）。
    expect(calls[6][1]).toEqual({ limit: null })
  })

  /**
   * `save_source` 的载荷必须**原样透传**：
   * 装在 `{ source: ... }` 里的就是调用方给的那一份，
   * 没有被加工，也没有被丢掉任何字段。
   *
   * **为什么不能用空对象占位**：传 `{}` 的话，
   * 这条断言只能证明「外层包装键叫 source」——
   * 载荷被换成 `{}` 转发，后端会拿不到 name 与 url，
   * 用户一个采集源都建不起来，而**没有一条测试会红**。
   */
  it('saveSource 的载荷必须原样透传', async () => {
    const calls = await callAll()

    expect(calls[4][1]).toEqual({
      source: { id: 0, name: '源', url: 'https://example.com/feed.xml' },
    })
  })

  /**
   * `deleteSource` 成功时必须返回 **`true`**，不能把后端的 `null` 透传出去。
   *
   * **后端返回的是 `()`**：Tauri 把它序列化成 JSON `null`。
   * 直接透传的话，调用方拿到的是 `null`——
   * 而 `withToast` 在**失败**时也返回 `null`，
   * 于是「删成功了」与「删失败了」**分不清**，
   * 页面会把「删失败」当成「删成功」来更新列表。
   *
   * **为什么这条断言以前钉不住**：`stores/__tests__/material.test.ts` 里那条
   * 「删除采集源成功时返回 true 并刷新列表」把**整个 api 层 mock 掉了**
   * （`vi.mock('../../api/material')` → `mockResolvedValue(true)`），
   * 真正的包装层根本没被执行；而这个文件里的用例只断言**命令名与参数键**，
   * 从没断言过**返回值**——把 `return true` 去掉，63 条前端测试照样全绿。
   */
  it('deleteSource 成功时必须返回 true（后端的 () 序列化成 null）', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue(null as never)

    await expect(deleteSource(3)).resolves.toBe(true)
  })
})
