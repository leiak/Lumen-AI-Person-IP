import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { activatePrompt, createPromptVersion, listPromptVersions } from '../api/prompt'
import { withToast } from '../api/client'
import type { PromptVersion } from '../types/models'

export const usePromptStore = defineStore('prompt', () => {
  /** 这个人设下的所有版本（按 id 升序）。 */
  const versions = ref<PromptVersion[]>([])
  /**
   * 「读失败」与「还没有版本」要分开。
   *
   * 读失败时列表可能一条都没读到，界面若还说「还没有版本」，
   * 那是在断言「从来没有过版本」——与 `stores/ip.ts` 的 `failed` 同一口径。
   */
  const failed = ref(false)
  /** 正在读。 */
  const loading = ref(false)

  /**
   * 当前生效的版本。
   *
   * **从列表里找出来的，不是另查一次**：
   * 列表是按 id 升序的，同一个人设下**最多只有一个** `isActive` 为真
   * （后端 `activate` 在事务里保证），所以从列表里找就够。
   */
  const activeVersion = computed<PromptVersion | null>(
    () => versions.value.find((v) => v.isActive) ?? null,
  )

  /** 读这个人设下的所有版本。 */
  async function loadVersions(ipId: number): Promise<void> {
    loading.value = true
    const list = await withToast(listPromptVersions(ipId), '读取提示词版本')
    loading.value = false
    if (list) {
      versions.value = list
      failed.value = false
    } else {
      failed.value = true
    }
  }

  /**
   * 新建一个版本。**不自动启用**——
   * 启用是另一件事（`activate`），由人决定。
   */
  async function createVersion(ipId: number, body: string, spec: string | null): Promise<boolean> {
    const created = await withToast(createPromptVersion(ipId, body, spec), '新建提示词版本')
    if (!created) return false
    // **把新建的塞回列表**：省掉一次读请求，
    // 用户新建完就能在列表里看到它。
    versions.value = [...versions.value, created]
    return true
  }

  /**
   * 启用一个版本（同一个人设下，原来生效的那个自动失效）。
   *
   * **这就是「回滚」**：启用一个旧版本，下一批文章立刻回到那个写法。
   */
  async function activate(id: number): Promise<boolean> {
    const activated = await withToast(activatePrompt(id), '启用提示词版本')
    if (!activated) return false
    // **就地改那一行的 `isActive`**：后端已经把旧的那一个置失效了，
    // 但前端手里的旧行还写着「生效」——不改它的话，
    // 界面会同时显示两个「生效中」。
    versions.value = versions.value.map((v) => ({
      ...v,
      isActive: v.id === activated.id,
    }))
    return true
  }

  return { versions, failed, loading, activeVersion, loadVersions, createVersion, activate }
})
