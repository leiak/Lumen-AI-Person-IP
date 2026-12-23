import { invokeApi } from './client'
import type {
  Comment,
  CommentFetchResult,
  CommentImportResult,
  CommentTagResult,
} from '../types/models'

/**
 * 把粘贴的评论文本导入某条发布记录。
 *
 * **参数名是 camelCase**：后端 Rust 侧写的是 `record_id`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`，
 * 所以这里必须传 `recordId`——传 `record_id` 会得到
 * "missing required key"（运行期才炸，编译期看不出来）。
 */
export const importComments = (recordId: number, text: string) =>
  invokeApi<CommentImportResult>('import_comments', { recordId, text })

/**
 * 抓一个公开评论页并入库。
 *
 * **`selector` 可以不填**：不填时后端依次试内置的那几个常见评论区选择器。
 * 填了（`null` 表示不填）就只按用户给的那个 CSS 选择器抽。
 */
export const fetchPublicComments = (recordId: number, url: string, selector?: string | null) =>
  invokeApi<CommentFetchResult>('fetch_public_comments', {
    recordId,
    url,
    selector: selector ?? null,
  })

/**
 * 列出某条发布记录下的评论。
 */
export const listComments = (recordId: number, limit?: number | null) =>
  invokeApi<Comment[]>('list_comments', { recordId, limit: limit ?? null })

/**
 * 用轻量模型给还没打标的评论批量打标。
 *
 * **一次只处理一批**（后端一次最多 30 条），
 * 剩下的留给下一次，用户可以再点一次。
 */
export const tagComments = (recordId: number) =>
  invokeApi<CommentTagResult>('tag_comments', { recordId })
