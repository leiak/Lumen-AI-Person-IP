import { listen } from '@tauri-apps/api/event'
import type { UnlistenFn } from '@tauri-apps/api/event'

/**
 * 订阅后端事件。
 *
 * **为什么要包一层**：测试里要能替换事件源。
 * 直接在 store 里 `import { listen } from '@tauri-apps/api/event'`，
 * 测试就得去 mock 整个 Tauri 包；包一层之后 mock 自己的一行就行。
 */
export async function onEvent<T>(name: string, handler: (payload: T) => void): Promise<UnlistenFn> {
  return listen<T>(name, (e) => handler(e.payload))
}
