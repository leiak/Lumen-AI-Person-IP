import { invokeApi } from './client'
import type { Article, PublishRecord, PublishRecordInput, PublishRecordRow } from '../types/models'

/**
 * 批准一篇文章（`draft → approved`）。
 *
 * **参数名是 camelCase**：后端 Rust 侧写的是 `article_id`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`，
 * 所以这里必须传 `articleId`——传 `article_id` 会得到
 * "missing required key"（运行期才炸，编译期看不出来）。
 */
export const approveArticle = (articleId: number) =>
  invokeApi<Article>('approve_article', { articleId })

/**
 * 回填发布数据。
 *
 * **入参是一整个 `input` 对象**：后端的命令签名是
 * `upsert_publish_record(input: PublishRecordInput)`，
 * 所以 invoke 的参数键就是 `input`，值是那个对象。
 *
 * **后端返回的是 `PublishRecord`（不是 `PublishRecordRow`）**：
 * 回填这一条命令关心的是「刚写进去的那条」；
 * 要看「连着文章的列表」用 `listPublishRecords`。
 */
export const upsertPublishRecord = (input: PublishRecordInput) =>
  invokeApi<PublishRecord>('upsert_publish_record', { input })

/**
 * 列出某人设下的发布记录（**连文章标题与状态**）。
 */
export const listPublishRecords = (ipId: number, limit?: number | null) =>
  invokeApi<PublishRecordRow[]>('list_publish_records', { ipId, limit: limit ?? null })
