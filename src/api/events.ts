import { listen } from '@tauri-apps/api/event'
import type { UnlistenFn } from '@tauri-apps/api/event'

/**
 * 订阅后端事件。
 *
 * **为什么要包一层**：测试里要能替换事件源。
 * 直接在 store 里 `import { listen } from '@tauri-apps/api/event'`，
 * 测试就得去 mock 整个 Tauri 包；包一层之后 mock 自己的一行就行。
 *
 * **订阅失败不许把英文原文抛出去**：框架产的异常是英文，
 * 直接冒到界面上就是英文。这里换成一句**纯中文**抛出去，
 * 原始异常只进控制台；调用方用 `withToast` 包一层就能弹中文提示。
 */
export async function onEvent<T>(name: string, handler: (payload: T) => void): Promise<UnlistenFn> {
  try {
    return await listen<T>(name, (e) => handler(e.payload))
  } catch (e) {
    console.error(`[事件订阅] ${name} 订阅失败`, e)
    throw new Error('无法订阅事件')
  }
}
