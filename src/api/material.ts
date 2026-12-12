import { invokeApi } from './client'
import type {
  Material,
  Progress,
  SourceConfig,
  SourceConfigInput,
  TaskRun,
} from '../types/models'

/** 进度事件名。与后端 `commands::material::PROGRESS_EVENT` 一致。 */
export const PROGRESS_EVENT = 'task://progress'

/**
 * 列出素材。
 *
 * **参数名是 camelCase**：后端 Rust 侧写的是 `ip_id`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`，
 * 所以这里必须传 `ipId`——传 `ip_id` 会得到 "missing required key"。
 *
 * 可选参数传 `null` 而不是省略：`Option<T>` 缺失时后端给 `None`，
 * 两种写法等价，传 `null` 更直白。
 */
export const listMaterials = (
  ipId: number,
  category?: string | null,
  limit?: number | null,
) => invokeApi<Material[]>('list_materials', { ipId, category: category ?? null, limit: limit ?? null })

/** 手动录入一条素材。 */
export const addMaterial = (payload: {
  ipId: number
  title: string
  content?: string | null
  url?: string | null
  category?: string | null
}) =>
  invokeApi<Material>('add_material', {
    ipId: payload.ipId,
    title: payload.title,
    content: payload.content ?? null,
    url: payload.url ?? null,
    category: payload.category ?? null,
  })

/** 触发采集。**立刻返回**任务记录，实际抓取在后台跑。 */
export const collectMaterials = (ipId: number) => invokeApi<TaskRun>('collect_materials', { ipId })

export const listSources = () => invokeApi<SourceConfig[]>('list_sources')

/**
 * 新建或更新采集源。
 *
 * **收的是 `SourceConfigInput`（不是 `SourceConfig`）**：
 * 后端的输入类型字段全是可选的，**没传 = 不改它**。
 * 若直接发 `SourceConfig`，缺字段会被后端补成默认值——
 * 用户刚停用的源会**默默变回启用**（静默的数据损坏）。
 */
export const saveSource = (source: SourceConfigInput) =>
  invokeApi<SourceConfig>('save_source', { source })

/**
 * 删除采集源。
 *
 * **Rust 侧返回 `()`，序列化成 JSON 就是 `null`**——直接透传的话，
 * 调用方拿到的是 `null`，跟 `withToast` 的「失败也返回 `null`」撞在一起，
 * 分不清「删成功了」和「删失败了」。这里包一层：成功返回 `true`，
 * 失败由 `invoke` 抛异常，交给 `withToast` 处理。
 */
export const deleteSource = async (id: number): Promise<boolean> => {
  await invokeApi<null>('delete_source', { id })
  return true
}

export const listTaskRuns = (limit?: number | null) =>
  invokeApi<TaskRun[]>('list_task_runs', { limit: limit ?? null })

/**
 * **只重导出 `Progress`**：`CollectReport` **不重导出**——
 * 目前没有任何命令返回它（采集结果只落在 `task_run.message` 这一句中文里），
 * 在这一层导出它会让人以为「API 能拿到结构化的采集统计」。
 * 它留在 `types/models.ts` 当后端镜像即可。
 */
export type { Progress }
