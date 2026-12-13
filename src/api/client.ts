import { invoke } from '@tauri-apps/api/core'
import { createDiscreteApi } from 'naive-ui'
import type { MessageApi } from 'naive-ui'

/**
 * naive-ui 2.45.3 的根入口**没有**导出独立的 `message`——
 * 它只导出 `useMessage`（必须在组件 setup 里调用）与 `createDiscreteApi`。
 * `import { message } from 'naive-ui'` 在本版本编译不过（TS2614）。
 *
 * 这里用官方的 discrete API：它自己挂一个脱离组件树的 Provider，
 * 于是 `withToast` 这种非组件里的函数也能弹提示。
 *
 * **懒创建**：模块被 import 时不产生副作用（不挂 DOM），
 * 第一次真的需要弹提示时才创建。
 */
let discrete: { message: MessageApi } | null = null

function messageApi(): MessageApi {
  if (!discrete) {
    discrete = createDiscreteApi(['message'])
  }
  return discrete.message
}

/**
 * 错误文案里有没有中文。
 *
 * 后端 `domain/**` 与 `commands/**` 给用户的都是中文，
 * Tauri 框架自己产生的错误（参数键不对、命令找不到）是英文。
 */
function hasChinese(s: string): boolean {
  return /[一-龥]/.test(s)
}

/**
 * 统一的 invoke 包装：成功返回结果，失败弹一次中文提示并返回 null。
 * 错误处理只写这一处，页面层不再重复 try/catch。
 *
 * **英文原文只进控制台**：界面上要么显示后端给的中文原因，
 * 要么给一句兜底的中文，绝不把英文原文弹给用户。
 *
 * **冒号用半角「: 」**：这是**错误文案**（「动作: 原因」），
 * 与后端文案口径一致——同屏上不会半角全角混用（M10）。
 */
export async function withToast<T>(p: Promise<T>, label: string): Promise<T | null> {
  try {
    return await p
  } catch (e) {
    // `Error` 只取 `message`：`String(e)` 会带上 `Error: ` 前缀，
    // 那是英文，会混进中文提示里。
    const raw = e instanceof Error ? e.message : String(e)
    console.error(`[${label}] 调用失败`, e)
    messageApi().error(`${label}失败: ${hasChinese(raw) ? raw : '未知原因'}`)
    return null
  }
}

/**
 * 直接弹一条中文提示（不经 invoke）。
 *
 * `withToast` 只包 invoke 的 promise；「订阅在途时被退订」这种
 * **不是错误、但也不能静默**的情况，需要自己说一句话。
 */
export function toastError(message: string): void {
  messageApi().error(message)
}

export function invokeApi<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return invoke<T>(cmd, args)
}
