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
 * 统一的 invoke 包装：成功返回结果，失败弹一次中文提示并返回 null。
 * 错误处理只写这一处，页面层不再重复 try/catch。
 */
export async function withToast<T>(p: Promise<T>, label: string): Promise<T | null> {
  try {
    return await p
  } catch (e) {
    messageApi().error(`${label}失败：${String(e)}`)
    return null
  }
}

export function invokeApi<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return invoke<T>(cmd, args)
}
