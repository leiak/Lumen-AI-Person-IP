import { invokeApi } from './client'
import type {
  Article,
  ArticleReady,
  Platform,
  PlatformVariant,
  QualityReport,
  StreamChunk,
  TaskRun,
} from '../types/models'

/** 流式正文事件名。与后端 `commands::article::STREAM_EVENT` 一致。 */
export const STREAM_EVENT = 'task://stream'

/** 生成完成事件名。与后端 `commands::article::READY_EVENT` 一致。 */
export const READY_EVENT = 'task://ready'

/**
 * 生成任务的 job 名。与后端 `commands::article::JOB_GENERATE` 一致。
 *
 * **进度事件带着 job 名**，前端要靠它把「生成」的进度与「采集」的进度分开。
 * 这里手抄一份的话，后端一改名，前端就会**静默丢掉所有终态进度**——
 * 界面一直转圈、没有任何报错，而**所有测试照样全绿**。
 *
 * **两边各钉一半**：Rust 侧有一条断言这个字面量的测试，
 * 前端侧也有一条（`src/api/__tests__/article.test.ts`）。
 */
export const GENERATE_JOB = 'generate_article'

/** 平台版本的流式分片事件名。与后端 `commands::rewrite::VARIANT_EVENT` 一致。 */
export const VARIANT_EVENT = 'task://variant'

/** 平台版本完成的回执事件名。与后端 `commands::rewrite::VARIANT_READY_EVENT` 一致。 */
export const VARIANT_READY_EVENT = 'task://variant_ready'

/**
 * 平台改写的进度事件 job 名。与后端 `commands::rewrite::JOB_REWRITE` 一致。
 *
 * **与 `GENERATE_JOB` 分开**：两条流程**可以同时在跑**
 * （平台改写写的是 `article.variants` 那一列，不碰正文），
 * 前端要靠 job 名把两条流程的进度分开。
 */
export const REWRITE_JOB = 'rewrite_article'

/**
 * 四个发布平台。
 *
 * **顺序即界面上的顺序**：创作台的「平台版本」卡片按这个顺序排四个 tab。
 * 后端的 `Platform::ALL` 是同一个顺序（`src-tauri/src/models.rs`）。
 *
 * **`as const`**：导出的是**只读**的元组，导出后谁也改不了它。
 * 之前写成 `Platform[]` 的话，拿到这个数组的人 `push` 一下就改了全局状态。
 */
export const PLATFORMS = ['wechat', 'xiaohongshu', 'zhihu', 'toutiao'] as const

/**
 * 列出文章。
 *
 * **参数名是 camelCase**：后端 Rust 侧写的是 `ip_id`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`，
 * 所以这里必须传 `ipId`——传 `ip_id` 会得到 "missing required key"。
 *
 * **`status` 收窄成 `Article['status']`**：后端的列表查询是**参数化查询**，
 * 状态值对不上时它**静默返回空列表、不报错**——
 * 用户看到的只是「没有文章」，一句诊断都没有。
 * 取值范围在前端这一层就钉死，别放出去。
 */
export const listArticles = (
  ipId: number,
  status?: Article['status'] | null,
  limit?: number | null,
) =>
  invokeApi<Article[]>('list_articles', {
    ipId,
    status: status ?? null,
    limit: limit ?? null,
  })

/** 读一篇文章。 */
export const getArticle = (id: number) => invokeApi<Article>('get_article', { id })

/**
 * 保存草稿。
 *
 * **命中禁用词时后端会拒绝**（抛错），错误文案是
 * 「正文包含禁用词: …」。这里**不包 try/catch**——
 * 让错误原样冒到调用方，由 `withToast` 弹一句中文。
 */
export const saveDraft = (id: number, title: string, contentMd: string) =>
  invokeApi<Article>('save_draft', { id, title, contentMd })

/**
 * 发起生成。**立刻返回**任务记录，正文在后台流式产出。
 *
 * `materialId` 传 `null` 表示「不用素材，凭人设写」。
 */
export const generateArticle = (ipId: number, materialId?: number | null) =>
  invokeApi<TaskRun>('generate_article', { ipId, materialId: materialId ?? null })

/**
 * 局部重写。**区间是 UTF-16 下标**（前端原生下标），
 * 后端换算成字节下标再切片——前端**不要**自己换算。
 */
export const regenerateSection = (id: number, start: number, end: number) =>
  invokeApi<TaskRun>('regenerate_section', { id, start, end })

/**
 * 取消生成。
 *
 * **Rust 侧返回 `()`，序列化成 JSON 就是 `null`**——直接透传的话，
 * 调用方拿到的是 `null`，跟 `withToast` 的「失败也返回 `null`」撞在一起，
 * 分不清「取消成功了」和「取消失败了」。这里包一层：成功返回 `true`。
 */
export const cancelGenerate = async (taskId: number): Promise<boolean> => {
  await invokeApi<null>('cancel_generate', { taskId })
  return true
}

/**
 * 读某篇文章已缓存的平台版本。
 *
 * **参数名是 camelCase**：Rust 侧形参是 `article_id`，
 * tauri-macros 默认 `argument_case = ArgumentCase::Camel`，
 * 所以这里必须传 `articleId`——传 `article_id` 会得到
 * "missing required key"（运行期才炸，编译期看不出来）。
 */
export const listVariants = (articleId: number) =>
  invokeApi<PlatformVariant[]>('get_variants', { articleId })

/**
 * 发起平台改写。**立刻返回**任务记录，改写在后台流式产出。
 *
 * **改写依据是库里那篇的正文**，不是编辑框里未保存的草稿——
 * 未保存的草稿随时可能被丢掉，拿它去调模型等于白花钱。
 */
export const rewriteArticle = (articleId: number, platform: Platform) =>
  invokeApi<TaskRun>('rewrite_article', { articleId, platform })

/**
 * 导出的结果：**写成功了**，还是**用户取消了**。
 *
 * **取消不是错误**：用户点保存对话框的「取消」是正常操作，
 * 弹一条红色的「导出失败」会让用户以为出了故障。
 */
export type ExportOutcome =
  | { kind: 'saved'; path: string }
  | { kind: 'cancelled' }

/**
 * 导出某个平台的版本为 `.md` 文件。
 *
 * **后端在用户取消保存对话框时返回 `null`**——
 * 那是「取消」，不是失败。这里把它翻译成 `{ kind: 'cancelled' }`，
 * 与真正的失败（抛错）分开。
 */
export const exportArticle = async (
  articleId: number,
  platform: Platform,
): Promise<ExportOutcome> => {
  const path = await invokeApi<string | null>('export_article', { articleId, platform })
  // **宽松等号**：后端回 `null`（取消）——但万一 IPC 那层哪天回 `undefined`，
  // 严格等号会**静默**走进 `saved` 分支，界面弹一句「已导出 Markdown 文件」
  // 而文件根本没写出去——那是**撒谎的成功提示**，最坏的失败形态。
  // `== null` 一次兜住 `null` 与 `undefined`，代价为零。
  return path == null ? { kind: 'cancelled' } : { kind: 'saved', path }
}

/**
 * 把文本复制到系统剪贴板。
 *
 * **Rust 侧返回 `()`，序列化成 JSON 就是 `null`**——直接透传的话，
 * 调用方拿到的是 `null`，与「调用失败」撞在一起，分不清
 * 「复制成功了」和「复制失败了」。这里包一层：成功返回 `true`。
 */
export const copyToClipboard = async (text: string): Promise<boolean> => {
  await invokeApi<null>('copy_to_clipboard', { text })
  return true
}

/**
 * 把 `article.qualityNote` 里的 JSON 原文解析成质检报告。
 *
 * **解析失败返回 `null`，不抛错**：这一列是自由文本，
 * 旧行里可能躺着别的内容——解析不出来就当「没有报告」，
 * 不该让打开文章这件事整个失败。
 *
 * **必填字段每一个都要验**（`personaChecked` 除外）：
 * 报告的类型有**九个**必填字段
 * （`words` / `wordsOk` / `blocked` / `bannedHits` / `structureOk` /
 * `simScore` / `personaOk` / `personaChecked` / `notes`），
 * 其中 **`personaChecked` 是唯一可缺省的一个**（见下面那段）。
 * **少验一个，那一个字段就是
 * `undefined`**——类型上却会被当成 `boolean` / `number | null`，
 * 那是**类型撒谎**。创作台的质检面板会照样渲染它：
 * 「字数合格」显示成不合格、「人设一致」显示成不一致、
 * `simScore` 渲染出「最高 undefined%」。**那比没有报告更糟**——
 * 用户会以为质检真的判了不合格。
 *
 * **所以少一个字段就返回 `null`**（当「没有报告」），
 * 而不是塞一个半份的报告进去。
 *
 * **`simScore` 的 `null` 是合法值**：它表示「没有可比的历史文章」
 * （这个人设下的第一篇），**不是**「字段缺失」——两者要分清。
 *
 * **`personaChecked` 是唯一的例外**：它是后加的字段，旧报告里没有，
 * 缺省按「未检查」处理（见下面那行推定）。
 * **它的值类型不对时按「缺失」处理，不是返回 `null`**——
 * 它是后加的字段，类型不对的旧数据当「没有这个键」推定即可，
 * 不该因此把整份报告判成「没有报告」。
 */
export const parseQualityReport = (
  note: string | null | undefined,
): QualityReport | null => {
  // **`note == null` 同时挡 `null` 与 `undefined`**：
  // 只挡 `null` 的话，`undefined` 会走到 `.trim()` 上抛 TypeError——
  // 那与「解析失败返回 null，不抛错」的承诺相悖。
  if (note == null || note.trim() === '') return null
  let parsed: unknown
  try {
    parsed = JSON.parse(note)
  } catch {
    return null
  }
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return null
  const v = parsed as Record<string, unknown>
  const { words, wordsOk, blocked, bannedHits, structureOk, simScore, personaOk, notes } = v
  if (typeof words !== 'number') return null
  if (typeof wordsOk !== 'boolean') return null
  if (typeof blocked !== 'boolean') return null
  if (!Array.isArray(bannedHits)) return null
  if (typeof structureOk !== 'boolean') return null
  // **`null` 合法**（没有可比的历史文章）；**键整个缺失不合法**。
  if (typeof simScore !== 'number' && simScore !== null) return null
  if (typeof personaOk !== 'boolean') return null
  if (!Array.isArray(notes)) return null
  // **数组的元素也必须是字符串**：报告里这两个数组都是字符串列表
  // （`Vec<String>`），混进别的类型时面板会渲染出乱七八糟的内容。
  if (!bannedHits.every((x) => typeof x === 'string')) return null
  if (!notes.every((x) => typeof x === 'string')) return null
  // 旧报告没有 personaChecked：按「没查过就一定不是查出来的」推定——
  // personaOk 为 false 说明确实查了而且没过（那 `personaChecked` 必为 true）；
  // personaOk 为 true 时分不清「没查过」与「查过了且一致」，保守地当成没查过。
  const personaChecked =
    typeof v.personaChecked === 'boolean' ? v.personaChecked : !personaOk
  return {
    words,
    wordsOk,
    blocked,
    bannedHits: bannedHits as string[],
    structureOk,
    simScore,
    personaOk,
    personaChecked,
    notes: notes as string[],
  }
}

/**
 * **重导出三个事件载荷类型**。
 *
 * 生成界面要订阅那两个事件，拿到载荷得先有类型——
 * 所以这三个类型在这一层就拿得到：
 * - `StreamChunk` 是流式正文事件的载荷；
 * - `ArticleReady` 是生成完成事件的载荷；
 * - `QualityReport` 是 `ArticleReady.report` 的类型。
 */
export type { ArticleReady, QualityReport, StreamChunk }
