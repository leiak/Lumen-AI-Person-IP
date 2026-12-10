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
