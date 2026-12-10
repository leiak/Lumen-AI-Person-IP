import { defineStore } from 'pinia'
import { ref } from 'vue'
import { getIpProfile, listIps, saveIpProfile, previewPrompt } from '../api/ip'
import { withToast } from '../api/client'
import type { IpProfile, PromptPreview } from '../types/models'

/** 空白人设草稿。新建时用这个。 */
export function emptyProfile(): IpProfile {
  return {
    id: 0,
    name: '',
    domain: '',
    persona: '',
    tone: null,
    audience: null,
    fixedViews: null,
    catchphrases: null,
    endingTpl: null,
    bannedTopics: null,
    bannedWords: null,
    createdAt: null,
    updatedAt: null,
  }
}

/** 预览的防抖间隔（毫秒）。 */
const PREVIEW_DEBOUNCE_MS = 300

export const useIpStore = defineStore('ip', () => {
  /** 已保存的人设列表 */
  const ips = ref<IpProfile[]>([])
  /** 表单当前草稿（可能未保存） */
  const draft = ref<IpProfile>(emptyProfile())
  /** 当前选中的人设 id */
  const currentId = ref<number | null>(null)
  /** 四段提示词预览 */
  const preview = ref<PromptPreview | null>(null)

  let timer: ReturnType<typeof setTimeout> | null = null

  /** 拉取人设列表。 */
  async function loadIps(): Promise<void> {
    const list = await withToast(listIps(), '读取人设列表')
    if (list) ips.value = list
  }

  /** 选中一个人设并载入草稿。 */
  async function select(id: number): Promise<void> {
    const p = await withToast(getIpProfile(id), '读取人设')
    if (p) {
      currentId.value = p.id
      draft.value = { ...p }
      schedulePreview()
    }
  }

  /** 新建空白草稿。 */
  function createNew(): void {
    currentId.value = null
    draft.value = emptyProfile()
    preview.value = null
  }

  /** 保存草稿。成功后用**落库后**的那份覆盖草稿。 */
  async function save(): Promise<boolean> {
    const saved = await withToast(saveIpProfile(draft.value), '保存人设')
    if (!saved) return false
    draft.value = { ...saved }
    currentId.value = saved.id
    await loadIps()
    schedulePreview()
    return true
  }

  /** 防抖地刷新预览——每次输入都调后端太吵。 */
  function schedulePreview(): void {
    if (timer) clearTimeout(timer)
    timer = setTimeout(() => {
      timer = null
      void refreshPreview()
    }, PREVIEW_DEBOUNCE_MS)
  }

  /** 立即刷新预览。 */
  async function refreshPreview(): Promise<void> {
    const p = await withToast(previewPrompt(draft.value), '生成提示词预览')
    if (p) preview.value = p
  }

  /** 取消待触发的防抖预览。组件卸载时调用，避免离开页面后还打一次请求。 */
  function cancelPreview(): void {
    if (timer) {
      clearTimeout(timer)
      timer = null
    }
  }

  return { ips, draft, currentId, preview, loadIps, select, createNew, save, schedulePreview, refreshPreview, cancelPreview }
})
