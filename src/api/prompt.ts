import { invokeApi } from './client'
import type { PromptVersion } from '../types/models'

/**
 * 列出这个人设下的所有提示词版本（按 id 升序）。
 */
export const listPromptVersions = (ipId: number) =>
  invokeApi<PromptVersion[]>('list_prompt_versions', { ipId })

/**
 * 新建一个提示词版本。**不自动启用**——
 * 启用是另一件事（`activatePrompt`），由人决定。
 *
 * `spec` 是**版本参数**的 JSON 文本（形如
 * `{"wordRange": "1500 字", "structure": "标题 + 4 个小节"}`）。
 * 传 `null` 表示「这一版不改参数，用默认的」，**不传也行**（等价于 `null`）。
 *
 * **参数名是 camelCase**：后端 Rust 侧写的是 `ip_id`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`。
 */
export const createPromptVersion = (ipId: number, body: string, spec?: string | null) =>
  invokeApi<PromptVersion>('create_prompt_version', { ipId, body, spec: spec ?? null })

/**
 * 启用一个提示词版本（同一个人设下，原来生效的那个自动失效）。
 *
 * **这就是「回滚」**：启用一个旧版本，下一批文章立刻回到那个写法。
 */
export const activatePrompt = (id: number) =>
  invokeApi<PromptVersion>('activate_prompt', { id })
