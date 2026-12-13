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
  it('命令名与参数键不得漂移', async () => {
    vi.mocked(invoke).mockResolvedValue([] as never)

    await listMaterials(7)
    await addMaterial({ ipId: 7, title: '标题' })
    await collectMaterials(7)
    await listSources()
    await saveSource({} as never)
    await deleteSource(3)
    await listTaskRuns()

    expect(vi.mocked(invoke).mock.calls.map((c) => c[0])).toEqual([
      'list_materials',
      'add_material',
      'collect_materials',
      'list_sources',
      'save_source',
      'delete_source',
      'list_task_runs',
    ])

    // 参数键必须是 camelCase
    expect(vi.mocked(invoke).mock.calls[0][1]).toEqual({
      ipId: 7,
      category: null,
      limit: null,
    })
    expect(vi.mocked(invoke).mock.calls[1][1]).toEqual({
      ipId: 7,
      title: '标题',
      content: null,
      url: null,
      category: null,
    })
    expect(vi.mocked(invoke).mock.calls[2][1]).toEqual({ ipId: 7 })
    expect(vi.mocked(invoke).mock.calls[4][1]).toEqual({ source: {} })
    expect(vi.mocked(invoke).mock.calls[5][1]).toEqual({ id: 3 })
  })
})
