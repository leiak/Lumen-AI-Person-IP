import { invokeApi } from './client'
import type { IpProfile, PromptPreview, PromptVersion } from '../types/models'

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
 * 后端的 `directives` 与 `version` 都是 `Option<...>`——Tauri v2 对缺失的
 * `Option` 键直接给 `None`，所以**不传**与**传 `null`**是一回事。
 * 这里统一传 `null`，让参数对象的**键**每次都在。
 *
 * **`version` 传的是整个版本对象**（不是 id）：后端的
 * `domain::prompt::build` 是**纯函数**、不碰数据库，
 * 版本由前端查好了传过去。**后端不认「只给 id」**——
 * 那会让纯函数去查库，把「提示词拼装」与「数据库」绑在一起。
 */
export const previewPrompt = (
  profile: IpProfile,
  directives?: string | null,
  version?: PromptVersion | null,
) =>
  invokeApi<PromptPreview>('preview_prompt', {
    profile,
    directives: directives ?? null,
    version: version ?? null,
  })
