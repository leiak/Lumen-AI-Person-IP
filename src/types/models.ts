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
  hotScore: number
  usedCount: number
  fingerprint: string | null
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
