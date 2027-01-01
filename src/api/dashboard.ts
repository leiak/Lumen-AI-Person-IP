import { invokeApi } from './client'
import type { Dashboard } from '../types/models'

/**
 * 读一屏看板数据。
 *
 * `period` 不传就是**最近 30 天**（含今天）。
 *
 * **参数名是 camelCase**：后端 `#[tauri::command]` 的形参是 `ip_id` / `period`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`——
 * 发 snake_case 会得到 "missing required key"，**而且那是运行期才炸**。
 */
export const getDashboard = (ipId: number, period?: string | null) =>
  invokeApi<Dashboard>('get_dashboard', { ipId, period: period ?? null })
