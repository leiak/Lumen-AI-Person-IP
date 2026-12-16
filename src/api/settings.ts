import { invokeApi } from './client'
import type { Settings } from '../types/models'

export const getSettings = () => invokeApi<Settings>('get_settings')

/**
 * 保存设置。后端会做归一化（夹紧非法值），返回的是**实际生效**的那份，
 * 调用方必须用返回值回显，而不是把入参原样塞回表单。
 */
export const saveSettings = (settings: Settings) =>
  invokeApi<Settings>('save_settings', { settings })

export const ping = () => invokeApi<string>('ping')

/**
 * 写入模型密钥。
 *
 * **明文只进系统钥匙串**：不落配置文件、不进日志、**后端不回显**。
 * 后端返回 `null`（Rust 侧的 `()`），所以这里包一层，
 * 让调用方拿到的是「成功 / 失败」而不是 `null`。
 */
export const setApiKey = async (apiKey: string): Promise<boolean> => {
  await invokeApi<null>('set_api_key', { apiKey })
  return true
}

/**
 * 有没有配模型密钥。**只回有没有，绝不回明文**。
 *
 * **钥匙串读不出来也按「没有」算**：没这条记录、钥匙串打不开，
 * 都回「没有」——这里问的是「配没配」，不是「钥匙串健康吗」。
 */
export const hasApiKey = () => invokeApi<boolean>('has_api_key')

/** 删掉密钥。**删不存在的记录也算成功**（后端是幂等删除）。 */
export const deleteApiKey = async (): Promise<boolean> => {
  await invokeApi<null>('delete_api_key')
  return true
}
