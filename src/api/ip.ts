import { invokeApi } from './client'
import type { IpProfile, PromptPreview } from '../types/models'

export const listIps = () => invokeApi<IpProfile[]>('list_ips')

export const getIpProfile = (id: number) => invokeApi<IpProfile>('get_ip_profile', { id })

/**
 * 新建或更新人设。返回**落库后**的那份（含 id 与数据库填的时间戳），
 * 调用方必须用返回值覆盖草稿——否则界面上的 id 还是 0。
 */
export const saveIpProfile = (profile: IpProfile) =>
  invokeApi<IpProfile>('save_ip_profile', { profile })

/**
 * 预览四段提示词。入参是表单当前状态，可以还没保存。
 *
 * 后端的 `directives` 参数是 `Option<String>`——Tauri v2 对缺失的 `Option` 键
 * 直接给 `None`，所以这里**不传** `directives` 不会报错。
 */
export const previewPrompt = (profile: IpProfile) =>
  invokeApi<PromptPreview>('preview_prompt', { profile })
