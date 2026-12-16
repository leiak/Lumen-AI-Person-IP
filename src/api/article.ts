import { invokeApi } from './client'
import type {
  Article,
  ArticleReady,
  QualityReport,
  StreamChunk,
  TaskRun,
} from '../types/models'

/** 流式正文事件名。与后端 `commands::article::STREAM_EVENT` 一致。 */
export const STREAM_EVENT = 'task://stream'

/** 生成完成事件名。与后端 `commands::article::READY_EVENT` 一致。 */
export const READY_EVENT = 'task://ready'

/**
 * 列出文章。
 *
 * **参数名是 camelCase**：后端 Rust 侧写的是 `ip_id`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`，
 * 所以这里必须传 `ipId`——传 `ip_id` 会得到 "missing required key"。
 *
 * **`status` 收窄成 `Article['status']`**：后端的列表查询是**参数化查询**，
 * 状态值对不上时它**静默返回空列表、不报错**——
 * 用户看到的只是「没有文章」，一句诊断都没有。
 * 取值范围在前端这一层就钉死，别放出去。
 */
export const listArticles = (
  ipId: number,
  status?: Article['status'] | null,
  limit?: number | null,
) =>
  invokeApi<Article[]>('list_articles', {
    ipId,
    status: status ?? null,
    limit: limit ?? null,
  })

/** 读一篇文章。 */
export const getArticle = (id: number) => invokeApi<Article>('get_article', { id })

/**
 * 保存草稿。
 *
 * **命中禁用词时后端会拒绝**（抛错），错误文案是
 * 「正文包含禁用词: …」。这里**不包 try/catch**——
 * 让错误原样冒到调用方，由 `withToast` 弹一句中文。
 */
export const saveDraft = (id: number, title: string, contentMd: string) =>
  invokeApi<Article>('save_draft', { id, title, contentMd })

/**
 * 发起生成。**立刻返回**任务记录，正文在后台流式产出。
 *
 * `materialId` 传 `null` 表示「不用素材，凭人设写」。
 */
export const generateArticle = (ipId: number, materialId?: number | null) =>
  invokeApi<TaskRun>('generate_article', { ipId, materialId: materialId ?? null })

/**
 * 局部重写。**区间是 UTF-16 下标**（前端原生下标），
 * 后端换算成字节下标再切片——前端**不要**自己换算。
 */
export const regenerateSection = (id: number, start: number, end: number) =>
  invokeApi<TaskRun>('regenerate_section', { id, start, end })

/**
 * 取消生成。
 *
 * **Rust 侧返回 `()`，序列化成 JSON 就是 `null`**——直接透传的话，
 * 调用方拿到的是 `null`，跟 `withToast` 的「失败也返回 `null`」撞在一起，
 * 分不清「取消成功了」和「取消失败了」。这里包一层：成功返回 `true`。
 */
export const cancelGenerate = async (taskId: number): Promise<boolean> => {
  await invokeApi<null>('cancel_generate', { taskId })
  return true
}

/**
 * **重导出三个事件载荷类型**。
 *
 * 生成界面要订阅那两个事件，拿到载荷得先有类型——
 * 所以这三个类型在这一层就拿得到：
 * - `StreamChunk` 是流式正文事件的载荷；
 * - `ArticleReady` 是生成完成事件的载荷；
 * - `QualityReport` 是 `ArticleReady.report` 的类型。
 */
export type { ArticleReady, QualityReport, StreamChunk }
