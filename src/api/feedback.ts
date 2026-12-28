import { invokeApi } from './client'
import type { FeedbackDigest } from '../types/models'

/**
 * 跑一次复盘：把周期内的发布数据与评论标签交给模型解读，结果存进库。
 *
 * `period` 不传就是**最近 7 天**（含今天）。
 */
export const buildDigest = (ipId: number, period?: string | null) =>
  invokeApi<FeedbackDigest>('build_digest', { ipId, period: period ?? null })

/**
 * 列出这个人设下的复盘摘要（**按周期倒序**：最近的在前）。
 */
export const listDigests = (ipId: number, limit?: number | null) =>
  invokeApi<FeedbackDigest[]>('list_digests', { ipId, limit: limit ?? null })
