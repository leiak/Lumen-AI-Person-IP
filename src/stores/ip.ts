import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { getIpProfile, listIps, saveIpProfile, previewPrompt } from '../api/ip'
import { withToast } from '../api/client'
import type { IpProfile, PromptPreview, PromptVersion } from '../types/models'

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
    endingMarkers: null,
    bannedWholeWord: false,
    createdAt: null,
    updatedAt: null,
  }
}

/** 预览的防抖间隔（毫秒）。 */
const PREVIEW_DEBOUNCE_MS = 300

/**
 * 可空字段（Rust 侧是 `Option<String>`）的键集合。
 *
 * 其余字段（name / domain / persona）在 Rust 侧是 `String`，
 * 空串就是空串，由后端的 `validate()` 拦下并给出中文错误。
 */
const OPTIONAL_FIELDS = new Set([
  'tone',
  'audience',
  'fixedViews',
  'catchphrases',
  'endingTpl',
  'bannedTopics',
  'bannedWords',
  'endingMarkers',
])

export const useIpStore = defineStore('ip', () => {
  /** 已保存的人设列表 */
  const ips = ref<IpProfile[]>([])
  /**
   * **上一次读取人设列表失败**。
   *
   * **「不知道」不等于「没有」**：读失败时列表可能一条都没读到，
   * 界面若还说「还没有人设」，那是在断言「从来没有过人设」。
   * 做法与 `src/stores/task.ts` 的 `failed` 同一口径。
   */
  const failed = ref(false)
  /** 表单当前草稿（可能未保存） */
  const draft = ref<IpProfile>(emptyProfile())
  /** 当前选中的人设 id */
  const currentId = ref<number | null>(null)
  /**
   * 用户正在**新建**一个人设（草稿还没保存）。
   *
   * **为什么不能靠 `currentId == null` 判断**：「从未选中过」也是 null，
   * 但那时**没有草稿可丢**；而「新建中」的草稿是用户刚敲的字。
   * 两者得分开，否则「切到别的页面再回来」就把新草稿冲掉了。
   */
  const draftingNew = ref(false)
  /**
   * 「正在新建」的**只读**出口。
   *
   * 改它只能走 `createNew()` / `select()` / `save()`——
   * 所以对外只给读，不给写。
   * 页面用它把「正在新建」和「还没选人设」两种情况分开说清楚
   * （`currentId` 是 null 时，这两者光看 `currentId` 分不开）。
   */
  const isDraftingNew = computed(() => draftingNew.value)
  /** 四段提示词预览 */
  const preview = ref<PromptPreview | null>(null)
  /** 页面递过来的生效版本（内部）。 */
  const contextVersion = ref<PromptVersion | null>(null)
  /** 页面递过来的反馈指令（内部）。 */
  const contextDirectives = ref<string | null>(null)
  /**
   * 当前生效的提示词版本。
   *
   * **由页面塞进来**，不由这个 store 去查——
   * 版本状态归 `stores/prompt.ts` 管，`ip.ts` 只保存**快照**：
   * 页面把两个 store 都拿到手、再调 `setPromptContext` 递过来。
   *
   * **为什么不直接 import `stores/prompt.ts`**：版本属于**某一个人设**，
   * 而人设页正在编辑的**草稿**未必是「当前选中的人设」——
   * `stores/ip.ts` 的 `view()` 只改 `currentId`、不动草稿，两者会分叉。
   * 直接 import 会取到 prompt store 里**另一个人设**的版本。
   * 页面递过来，才能保证版本与**正在编辑的那份草稿**是同一个人的。
   *
   * （真要互调，就在 **action 里**调 `usePromptStore()`；
   * **别在 setup 体里读它的 state**——Pinia 是**先注册 store、后跑 setup**，
   * 那一刻对方的 state 还没挂上，读到的是 `undefined`，而且不报错。）
   *
   * **只读**：改它只能走 `setPromptContext()`——所以对外只给读，不给写。
   */
  const activeVersion = computed(() => contextVersion.value)
  /**
   * 最近一条复盘的反馈指令。
   *
   * 同上：由页面塞进来。
   */
  const latestDirectives = computed(() => contextDirectives.value)

  let timer: ReturnType<typeof setTimeout> | null = null

  /** select 的请求序号：只有最后一次 select 的响应才允许写入草稿。 */
  let selectSeq = 0

  /** 拉取人设列表。 */
  async function loadIps(): Promise<void> {
    const list = await withToast(listIps(), '读取人设列表')
    if (list) {
      ips.value = list
      failed.value = false
    } else {
      failed.value = true
    }
  }

  /**
   * 选中一个人设并载入草稿。
   *
   * **in-flight 保护**：连点两个人设时，先发的请求可能后到。
   * 不看序号的话，界面会跳回上一次选中的那一条——
   * 用户选了 B，屏幕却显示 A，且没有任何报错。
   */
  async function select(id: number): Promise<void> {
    const seq = ++selectSeq
    const p = await withToast(getIpProfile(id), '读取人设')
    if (seq !== selectSeq) return
    if (p) {
      currentId.value = p.id
      draft.value = { ...p }
      // **草稿真的被换掉了**，「新建中」才算结束。
      // 放在这个 `if` 里面：请求失败时草稿原样留着，
      // 那时若把标记清掉，后来的 `ensureSelected()` 就会去选别人、
      // 把用户刚敲的新草稿冲掉。
      draftingNew.value = false
      schedulePreview()
    }
  }

  /**
   * **只看**某个人设：只改「现在在看谁」，**不动草稿**。
   *
   * **为什么要有它**：`select()` 的语义是「我要**编辑**这个人设」——
   * 它会写 `draft`、清掉「新建中」的标记，还排一次预览请求。
   * 而素材库页换人设的语义只是「我要**看**这个人设的素材」，
   * 跟人设配置页正在编辑的那份草稿**没有关系**。
   *
   * 早先两边共用 `select()`，于是**在素材库页换个人设**，
   * 人设配置页里**没保存的草稿**就被冲掉了——包括刚敲了一半的「新建」草稿。
   * 而素材库页的空状态文案还在教用户「去上面选个人设」，
   * 等于**界面在教用户丢数据**。
   *
   * **`currentId` 是「当前选中的人设」，它在 store 内部有 4 个写者**：`select()`（编辑意图，
   * 连草稿一起改）、`save()`、`createNew()`（置 null）、以及 `view()`。
   * **`view()` 是新增的一种写法**，只改 `currentId`、不动草稿；
   * `select()` 才是「我要编辑它」。两者都是「选中一个人设」，
   * 区别只在**要不要载入草稿**。
   *
   * **别把 `view()` 用到人设配置页**：那一页的选中是要**编辑**，
   * 用 `view()` 会导致选中人设却不载入草稿，表单一直显示上一个人设或空草稿。
   */
  function view(id: number): void {
    currentId.value = id
  }

  /**
   * 确保当前有一个人设被选中。
   *
   * **已有合法选中就什么都不做。**
   *
   * 早先两个页面都在 `onMounted` 里无条件 `select(ips[0].id)`——
   * `ips` 是按 id 升序排的，`ips[0]` 是**最早建的那个**。于是：
   * - 用户刚在「人设配置」页建好第 2 个人设并保存（`save()` 把
   *   `currentId` 设成新 id），再打开「素材库」，人设却切回了第 1 个；
   * - 更糟的是**采集也跟着落到第 1 个人设名下**——素材串到别人的人设下；
   * - 而 `select()` 还会写 `draft` 并触发一次预览请求，
   *   所以「人设配置」页里**没保存的草稿**会被冲掉。
   *
   * 所以：**只有「一个都没选」或「选中的那个人设已经不在了」才挑默认项。**
   */
  async function ensureSelected(): Promise<void> {
    // **新建中的草稿不能被冲掉**：用户点「新建」后正在填名字，
    // 这时切到别的页面再回来，草稿必须还在。
    if (draftingNew.value) return
    const alive = currentId.value != null && ips.value.some((p) => p.id === currentId.value)
    if (alive) return
    if (ips.value.length > 0) await select(ips.value[0].id)
  }

  /** 新建空白草稿。 */
  function createNew(): void {
    currentId.value = null
    draft.value = emptyProfile()
    preview.value = null
    // 标记「正在新建」：这时切走再回来，草稿不能被默认选中冲掉。
    draftingNew.value = true
  }

  /** 保存草稿。成功后用**落库后**的那份覆盖草稿。 */
  async function save(): Promise<boolean> {
    const saved = await withToast(saveIpProfile(draft.value), '保存人设')
    if (!saved) return false
    draft.value = { ...saved }
    currentId.value = saved.id
    // 存下去了 → 不再是「新建中」。
    draftingNew.value = false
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

  /**
   * 立即刷新预览。
   *
   * **带上生效版本与反馈指令**：不带上，预览里就看不到它们的效果——
   * 用户改了版本，界面上的四段提示词却一点没变。
   */
  async function refreshPreview(): Promise<void> {
    const p = await withToast(
      previewPrompt(draft.value, latestDirectives.value, activeVersion.value),
      '生成提示词预览',
    )
    if (p) preview.value = p
  }

  /** 取消待触发的防抖预览。组件卸载时调用，避免离开页面后还打一次请求。 */
  function cancelPreview(): void {
    if (timer) {
      clearTimeout(timer)
      timer = null
    }
  }

  /**
   * 把「生效版本」与「反馈指令」递给这个 store。
   *
   * **预览要用它们**：提示词的四段里有两段是它们给的——
   * `[约束]` 段用版本的字数区间与结构，`[历史]` 段用版本的指令与复盘的指令。
   * 不递给它，预览里就永远看不到版本与反馈的效果。
   *
   * **调用方要自己重排一次预览**（`schedulePreview()`）——
   * 这里只存值，不排预览。
   */
  function setPromptContext(version: PromptVersion | null, directives: string | null): void {
    contextVersion.value = version
    contextDirectives.value = directives
  }

  /**
   * 读草稿里的某个字段值（统一成字符串，空值给空串）。
   *
   * `IpProfile` 是 `interface`，**没有索引签名**，直接 `as Record<string, unknown>`
   * 会被 TS2352 拦下（"Conversion of type 'IpProfile' to type 'Record<string, unknown>'
   * may be a mistake"）。必须经 `unknown` 过渡一次。
   */
  function fieldValue(key: string): string {
    const v = (draft.value as unknown as Record<string, unknown>)[key]
    return typeof v === 'string' ? v : ''
  }

  /**
   * 写草稿里的某个字段。
   *
   * **空串 → null 只对可空字段成立**：必填三字段（name / domain / persona）
   * 在 Rust 侧是 `String` 而不是 `Option<String>`，存 null 会让后端反序列化直接失败。
   *
   * 这条规则必须留在 store 里：写在页面里，迟早有人把必填字段也置成 null，
   * 而那种错误要等到真机上发请求时才炸——而且报错信息是 serde 的「invalid type: null」，
   * 没人看得出是哪个字段。
   */
  function setField(key: string, value: string): void {
    const next = value === '' && OPTIONAL_FIELDS.has(key) ? null : value
    ;(draft.value as unknown as Record<string, unknown>)[key] = next
    schedulePreview()
  }

  return {
    ips, draft, currentId, preview, isDraftingNew, failed,
    activeVersion, latestDirectives,
    loadIps, select, view, ensureSelected, createNew, save,
    schedulePreview, refreshPreview, cancelPreview,
    fieldValue, setField, setPromptContext,
  }
})
