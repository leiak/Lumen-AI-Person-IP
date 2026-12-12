// 与 src-tauri/src/models.rs 一一对应（camelCase）。
// Rust 侧用 `Option<String>` / `Option<f64>` 的字段，这里对应 `T | null`。
// 枚举字面量取值来自 001_init.sql 的 CHECK 约束——非法值入库会被数据库拒绝。

export interface LlmConfig {
  baseUrl: string
  model: string
  keyringService: string
  keyringUser: string
  temperature: number
  timeoutSecs: number
}

export interface ScheduleConfig {
  collectEnabled: boolean
  fetchStatsEnabled: boolean
  digestEnabled: boolean
  backupEnabled: boolean
}

export interface Settings {
  llm: LlmConfig
  llmLight: LlmConfig
  showReasoning: boolean
  maxTokensPerArticle: number
  maxCallsPerDay: number
  fetchIntervalSecs: number
  schedule: ScheduleConfig
}

export interface IpProfile {
  id: number
  name: string
  domain: string
  persona: string
  tone: string | null
  audience: string | null
  fixedViews: string | null
  catchphrases: string | null
  endingTpl: string | null
  bannedTopics: string | null
  bannedWords: string | null
  createdAt: string | null
  updatedAt: string | null
}

/** 素材分类。取值来自后端 `domain::classify` 的五个桶。 */
export const MATERIAL_CATEGORIES = [
  '热点选题',
  '干货素材',
  '用户痛点',
  '争议话题',
  '避雷内容',
] as const

export type MaterialCategory = (typeof MATERIAL_CATEGORIES)[number]

export interface Material {
  id: number
  ipId: number
  /** SQL 的 CHECK 限定为 'rss' / 'manual' / 'api'。 */
  source: 'rss' | 'manual' | 'api'
  sourceId: number | null
  url: string | null
  title: string
  summary: string | null
  content: string | null
  category: string | null
  /** `null` = **未打分**（手动录入），不是 0 分。 */
  hotScore: number | null
  usedCount: number
  fingerprint: string | null
  /** 原文发布时间。热度分按它衰减，不是入库时间。 */
  publishedAt: string | null
  createdAt: string | null
}

export interface Article {
  id: number
  ipId: number
  materialId: number | null
  promptId: number | null
  title: string
  contentMd: string
  variants: string | null
  status: 'draft' | 'approved' | 'published' | 'archived'
  qualityNote: string | null
  contentWords: number
  simScore: number
  createdAt: string | null
  updatedAt: string | null
}

export interface PublishRecord {
  id: number
  articleId: number
  platform: 'wechat' | 'xiaohongshu' | 'zhihu' | 'toutiao'
  url: string | null
  publishedAt: string | null
  views: number
  likes: number
  saves: number
  shares: number
  fans: number
  fetchedAt: string | null
  createdAt: string | null
}

export interface Comment {
  id: number
  recordId: number
  /** 平台侧评论 id；手动录入为 null。去重靠它，不靠 content。 */
  externalId: string | null
  content: string
  sentiment: 'positive' | 'neutral' | 'negative' | 'question' | null
  intent: '求更新' | '质疑' | '纠错' | '催更' | '无' | null
  topic: '选题' | '深度' | '观点' | '干货' | '标题' | null
  createdAt: string | null
}

export interface FeedbackDigest {
  id: number
  ipId: number
  period: string
  summary: string
  directives: string
  topTopics: string | null
  badTopics: string | null
  createdAt: string | null
}

export interface PromptVersion {
  id: number
  ipId: number
  version: string
  body: string
  spec: string | null
  isActive: boolean
  createdAt: string | null
}

export interface TaskRun {
  id: number
  job: string
  status: 'queued' | 'running' | 'success' | 'failed'
  message: string | null
  attempt: number
  startedAt: string | null
  endedAt: string | null
}

export interface SourceConfig {
  id: number
  kind: 'rss' | 'comment_page'
  name: string
  url: string
  category: string | null
  weight: number
  enabled: boolean
  createdAt: string | null
}

/** 四段提示词预览（后端 `domain::prompt::build` 的输出）。 */
export interface PromptPreview {
  system: string
  constraint: string
  history: string
  current: string
  full: string
}

/** 一次采集的结果汇总（后端 `models::CollectReport`）。 */
export interface CollectReport {
  sources: number
  fetched: number
  inserted: number
  updated: number
  skipped: number
  /** 被单源条数上限砍掉的条目数。 */
  truncated: number
  /**
   * **出错的源**数量（不含系统级错误）。
   *
   * 与后端采集器的收尾文案同源同口径——用户会同时看到两条文案，
   * 数字必须对得上。
   */
  failedSources: number
  errors: string[]
}

/** 任务进度事件（后端 `models::Progress`）。 */
export interface Progress {
  job: string
  /**
   * 任务记录 id（`task_run.id`）。
   *
   * 用来区分并发跑的两条采集流——同一个 `job` 可能对应多个任务。
   */
  taskId: number
  pct: number
  msg: string
  /** 最后一条进度。`done = false` 的事件后面可能还有。 */
  done: boolean
}

/**
 * 采集源的**输入形状**（发给后端的）。
 *
 * **与 `SourceConfig` 的区别**：`SourceConfig` 是「现在是什么样」——
 * 每个字段都有值，还带着服务端自己填的 `createdAt`。
 * 这个是「要改什么」——**字段可以不传**，不传 = **不改它**。
 *
 * **为什么不能直接发 `SourceConfig`**：那样缺字段会被后端补成默认值，
 * 用户刚停用的源（`enabled = false`）会**默默变回启用**——
 * 那是静默的数据损坏（Rust 侧 Task 9i 修的就是它）。
 *
 * `id` **必填**：`0` 表示新建。后端分不清「没传 id」是新建还是更新，
 * 所以没传会直接报中文错。
 */
export interface SourceConfigInput {
  /** `0` = 新建，`> 0` = 更新那一条。**新建也必须传 0**。 */
  id: number
  kind?: string | null
  name?: string | null
  url?: string | null
  /**
   * `null` = **显式清空分类**；**不传这个键** = 不动它。
   *
   * 两者意思相反，别用 `category: undefined` 糊弄——
   * `undefined` 的键在 `JSON.stringify` 里会被丢掉，等于「不传」。
   */
  category?: string | null
  weight?: number | null
  enabled?: boolean | null
}
