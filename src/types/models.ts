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
  /** 结尾互动段的标志词。`null` = 用后端的默认那份。 */
  endingMarkers: string | null
  /** 禁用词是否按整词匹配。`false` = 子串匹配（既有行为）。 */
  bannedWholeWord: boolean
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
  /**
   * 与历史文章的最高相似度。
   *
   * `null` = **没有可比的历史文章**（这个人设下的第一篇）。
   * 与 `0` 语义不同：0 是「比过了，最高相似度是 0」。
   */
  simScore: number | null
  createdAt: string | null
  updatedAt: string | null
}

/**
 * 文章状态。
 *
 * **取值来自后端 `domain::article` 的四个常量**（`draft` / `approved` /
 * `published` / `archived`），与 `001_init.sql` 的 CHECK 一致。
 */
export type ArticleStatus = Article['status']

/**
 * 文章状态的中文名。
 *
 * **库里存的是英文机器值，界面上要给人看**——两边对不上时用户会以为程序坏了。
 */
export const ARTICLE_STATUS_LABELS: Record<ArticleStatus, string> = {
  draft: '草稿',
  approved: '已批准',
  published: '已发布',
  archived: '已归档',
}

/**
 * 文章状态标签的颜色。
 *
 * **「已发布」用 `success`**（绿）——那是最该被看见的状态；
 * 「已批准」用 `info`（蓝）——可以发了但还没发。
 *
 * **两个页面共用这一份**：创作台与发布管理页各写一份的话，
 * 迟早有一份先漂——那时「已归档」在一边是黄色、在另一边是绿色。
 */
export function articleStatusTagType(
  status: ArticleStatus,
): 'default' | 'info' | 'success' | 'warning' {
  if (status === 'published') return 'success'
  if (status === 'approved') return 'info'
  if (status === 'archived') return 'warning'
  return 'default'
}

export interface PublishRecord {
  id: number
  articleId: number
  /** 用具名的 `Platform`，不要在这里再写一份内联 union。 */
  platform: Platform
  url: string | null
  publishedAt: string | null
  /** 平台上的数据截至时间（用户回填时填）。 */
  dataCutoffAt: string | null
  views: number
  likes: number
  saves: number
  shares: number
  fans: number
  fetchedAt: string | null
  createdAt: string | null
}

/**
 * 回填发布数据时**发给后端**的输入形状。
 *
 * **与 `PublishRecord` 的区别**：`PublishRecord` 是「现在是什么样」——
 * 每个字段都有值，还带着服务端填的时间戳。这个是「要填什么」——
 * **数值字段不传 = 0**（后端侧是 `#[serde(default)]`）。
 *
 * **为什么缺数值等于 0 而不是「保留旧值」**：回填的是
 * 「这个平台**截至此刻**的累计数据」——用户把阅读数改小了就是改小了。
 */
export interface PublishRecordInput {
  /** 要回填哪一篇文章。 */
  articleId: number
  /** 平台。 */
  platform: Platform
  /** 平台上的文章链接。 */
  url?: string | null
  /** 平台上的发布时间。 */
  publishedAt?: string | null
  /**
   * 平台上的数据截至时间。
   *
   * **与 `publishedAt` 分开**：发布时间是「这篇什么时候发的」，
   * 数据截至时间是「平台上的数字统计到什么时候」——
   * 后者常常比发布时间晚得多（那篇还在涨）。
   */
  dataCutoffAt?: string | null
  /** 阅读数。 */
  views?: number
  /** 点赞数。 */
  likes?: number
  /** 收藏数。 */
  saves?: number
  /** 转发数。 */
  shares?: number
  /** 涨粉数。 */
  fans?: number
}

/**
 * 发布记录**连着文章**（发布页要显示「是哪一篇」）。
 *
 * **与 `PublishRecord` 的区别**：那一列只有 `article_id`——
 * 光有 id 没人认得出是哪篇。
 */
export interface PublishRecordRow {
  id: number
  articleId: number
  /** 文章标题。 */
  articleTitle: string
  /** 文章当前状态。 */
  articleStatus: ArticleStatus
  platform: Platform
  url: string | null
  publishedAt: string | null
  /** 平台上的数据截至时间。 */
  dataCutoffAt: string | null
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

/**
 * 情感倾向。
 *
 * **取值来自 `comment.sentiment` 的 CHECK 约束**
 * （`001_init.sql:122`），与 `ArticleStatus` 一个路数。
 */
export type Sentiment = NonNullable<Comment['sentiment']>

/**
 * 导入评论的结果。
 *
 * **`imported` 是「新写进库」的条数**，不是「处理了几条」——
 * 重复的评论合并进已有那条，不算新增。
 */
export interface CommentImportResult {
  /** 文本里拆出多少条评论。 */
  parsed: number
  /** 新写进库的条数。 */
  imported: number
  /** 此前就有（重复）的条数。 */
  duplicated: number
}

/** 抓评论的结果。 */
export interface CommentFetchResult {
  /** 页面上抽到的条数。 */
  fetched: number
  /** 新写进库的条数。 */
  imported: number
  /**
   * 没能入库的条数——取不到平台侧 id 的、
   * 平台侧 id 与前面重复的，以及装着好几条评论的容器元素。
   */
  skipped: number
  /** 实际用的是哪个选择器。 */
  selector: string
}

/** 打标的结果。 */
export interface CommentTagResult {
  /** 送去问模型的条数。 */
  tagged: number
  /** 标签写回库里的条数。 */
  written: number
  /** 这一批之后还剩多少条没打标。 */
  remaining: number
}

/**
 * 情感倾向的中文名。
 *
 * **库里存的是英文机器值**（`positive` / `neutral` / `negative` / `question`），
 * 界面上要给人看。
 */
export const SENTIMENT_LABELS: Record<Sentiment, string> = {
  positive: '正面',
  neutral: '中性',
  negative: '负面',
  question: '提问',
}

/**
 * 情感倾向标签的颜色。
 *
 * **负面用 `error`（红）**——那是用户最想一眼看见的；
 * **提问用 `info`（蓝）**——那是「有话要说」而不是「说好话」。
 */
export function sentimentTagType(
  sentiment: Sentiment,
): 'default' | 'info' | 'success' | 'error' {
  if (sentiment === 'positive') return 'success'
  if (sentiment === 'negative') return 'error'
  if (sentiment === 'question') return 'info'
  return 'default'
}

export interface FeedbackDigest {
  id: number
  ipId: number
  period: string
  summary: string
  directives: string
  /**
   * 表现好的话题。**是列表，不是 JSON 文本**——
   * 后端 `FeedbackDigest.top_topics` 是 `Option<Vec<String>>`，
   * 库里那一列存 JSON 数组文本，但**接口这一头已经拆开了**。
   */
  topTopics: string[] | null
  /** 表现差的话题。同上。 */
  badTopics: string[] | null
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
  /**
   * 任务状态。
   *
   * **`cancelled` 是后端加的**（终审 P1-9）：用户主动取消的任务
   * **不是失败**——它在任务中心显示成红色「失败」是误导。
   */
  status: 'queued' | 'running' | 'success' | 'failed' | 'cancelled'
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

/**
 * 一次采集的结果汇总（后端 `models::CollectReport`）。
 *
 * **目前没有任何命令返回它**：后端把采集结果压成一句**中文**写进
 * `task_run.message`（`commands::material::summarize_task`），
 * `collect_materials` 只回 `TaskRun`（此刻 `message` 还是 `null`）。
 * 所以前端**拿不到**这九个字段——
 * 别去 `listTaskRuns()` 的中文里正则抠数字，文案一改就显示错数。
 *
 * 它留在 `types/models.ts` 只是为了**与 Rust 侧一一对应**（后端加字段时这里要跟）。
 */
export interface CollectReport {
  sources: number
  fetched: number
  inserted: number
  updated: number
  skipped: number
  /** 被单源条数上限砍掉的条目数。 */
  truncated: number
  /**
   * **被合并成一条的条目数**。
   *
   * 「既无标题又无链接」的条目指纹相同，upsert 会把它们互相覆盖——
   * 同一个源里有几条就只剩一条。这是**计数**，会出现在采集的汇总文案里。
   */
  collapsed: number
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
  /**
   * 这五个字段**不许传 `null`**。
   *
   * 后端这五个是**单层** `Option<T>`：serde 看到 `null` 直接给 `None`，
   * 与「不传这个键」**完全同义**（都是「不改它」）。
   * 于是「把名称清空」写成 `name: null` 会**静默不生效**——
   * 后端返回成功、界面提示成功，列表里的名字却纹丝不动。
   *
   * 要清空名称请传 `''`：后端会校验并给出**中文**错误
   * （「采集源名称不能为空」），失败得**看得见**。
   */
  kind?: string
  name?: string
  url?: string
  /**
   * `null` = **显式清空分类**；**不传这个键** = 不动它。
   *
   * **只有这一个字段是双层 `Option<Option<String>>`**，
   * 后端才分得开「没传」与「传了 null」——两者意图相反。
   * 别用 `category: undefined` 糊弄——
   * `undefined` 的键在 `JSON.stringify` 里会被丢掉，等于「不传」。
   */
  category?: string | null
  weight?: number
  enabled?: boolean
}

/**
 * 一次质检的结果（后端 `models::QualityReport`）。
 *
 * 整份报告以 JSON 原文存进 `article.qualityNote`——
 * 后端不新增列，`001_init.sql` 已定稿。
 */
export interface QualityReport {
  /** 正文字数（不含空白）。 */
  words: number
  /** 字数是否落在提示词要求的区间内。 */
  wordsOk: boolean
  /**
   * 是否命中禁用词。
   *
   * 命中时文章**照常落库**（状态 `draft`），创作台标红；
   * 但 `save_draft` 会二次校验并**拒绝保存**。
   */
  blocked: boolean
  /** 命中的禁用词（去重、保持词表顺序）。 */
  bannedHits: string[]
  /** 结构是否完整：有标题、至少三个小节、结尾有互动段。 */
  structureOk: boolean
  /** 与历史文章的最高相似度。`null` = 没有可比的历史文章。 */
  simScore: number | null
  /**
   * **人设一致性：正文里命中了人设的固定观点或口头禅。**
   *
   * **命中才算一致**：一个都没命中，说明正文里没有人设的标志性表达。
   * 但人设**什么都没设**时**不做这项检查**（判过，不是判不过）——
   * 那时它表达的是「没检查」，不是「一致」。这两种「过」不是一回事。
   */
  personaOk: boolean
  /** 人设一致性是否真的检查过。false = 人设没设标记，未检查。 */
  personaChecked: boolean
  /**
   * 每一项的人话提示。
   *
   * **冒号用半角「: 」**：质检报告是「检查结果 / 问题清单」，
   * 与 `save_draft` 的错误文案同一口径。**一条笔记里不许两种冒号并存**。
   */
  notes: string[]
}

/**
 * 流式生成的一个文本增量（事件 `task://stream`）。
 *
 * **只带增量不带全量**：正文是拼出来的，
 * 前端必须自己按到达顺序拼接。
 */
export interface StreamChunk {
  /** 任务记录 id（`task_run.id`）。 */
  taskId: number
  /** 文章 id。生成过程中还没落库，所以是 `null`；终态那一块才有值。 */
  articleId: number | null
  /** 本次新增的正文片段。 */
  delta: string
  /** 最后一块。`done = false` 的后面可能还有。 */
  done: boolean
}

/** 生成结束时的完整回执（事件 `task://ready`）。 */
export interface ArticleReady {
  /** 任务记录 id。 */
  taskId: number
  /** 落库后的文章。 */
  article: Article
  /** 质检报告。 */
  report: QualityReport
}

/** 四个发布平台。取值与后端 `publish_record.platform` 一致。 */
export type Platform = 'wechat' | 'xiaohongshu' | 'zhihu' | 'toutiao'

/** 四个平台的中文显示名（界面上的卡片标题）。 */
export const PLATFORM_LABELS: Record<Platform, string> = {
  wechat: '公众号',
  xiaohongshu: '小红书',
  zhihu: '知乎',
  toutiao: '头条',
}

/** 看板的一屏数据。 */
export interface Dashboard {
  /** 人设 id。 */
  ipId: number
  /** 周期文本（`起始日~结束日`）。 */
  period: string
  /** 起始日（`YYYY-MM-DD`）。 */
  startDate: string
  /** 结束日（`YYYY-MM-DD`）。 */
  endDate: string
  /** 这段时间的合计。 */
  totals: DashboardTotals
  /** 四个平台各自的合计（顺序固定，没有数据的平台也给 0）。 */
  platforms: PlatformStat[]
  /** 每天一行（区间里的每一天都在，没有发布记录的天补 0）。 */
  trend: TrendPoint[]
  /** 阅读数最高的五篇。 */
  topArticles: ArticleStat[]
  /** 阅读数最低的五篇。 */
  bottomArticles: ArticleStat[]
}

/** 这段时间的合计。 */
export interface DashboardTotals {
  /** 发布条数（数的是发布记录，不是文章）。 */
  published: number
  /** 阅读合计。 */
  views: number
  /** 点赞合计。 */
  likes: number
  /** 收藏合计。 */
  saves: number
  /** 转发合计。 */
  shares: number
  /** 涨粉合计。 */
  fans: number
  /** 评论条数。 */
  comments: number
}

/** 一个平台在这段时间里的合计。 */
export interface PlatformStat {
  /** 四个平台里的哪一个（取值与 `PLATFORM_LABELS` 的键一致）。 */
  platform: Platform
  /** 发布条数（数的是发布记录，不是文章）。 */
  published: number
  /** 阅读合计。 */
  views: number
  /** 点赞合计。 */
  likes: number
  /** 收藏合计。 */
  saves: number
  /** 转发合计。 */
  shares: number
  /** 涨粉合计。 */
  fans: number
  /** 评论条数。 */
  comments: number
}

/** 某一天的合计（趋势图上的一个点）。 */
export interface TrendPoint {
  /** 那一天（`YYYY-MM-DD`）。 */
  date: string
  /** 那天的发布条数。 */
  published: number
  /** 那天的阅读合计。 */
  views: number
  /** 那天的点赞合计。 */
  likes: number
}

/** 一篇文章在这段时间里的合计（爆款与扑街清单上的一行）。 */
export interface ArticleStat {
  /** 文章 id。 */
  articleId: number
  /** 文章标题。 */
  title: string
  /** 阅读合计（这篇发在所有平台上的合计）。 */
  views: number
  /** 点赞合计。 */
  likes: number
  /** 评论条数。 */
  comments: number
}

/** 一个平台的改写版本。 */
export interface PlatformVariant {
  platform: Platform
  title: string
  contentMd: string
  wordCount: number
  createdAt: string
}

/** 平台版本改写的流式分片。 */
export interface VariantChunk {
  taskId: number
  articleId: number
  platform: Platform
  delta: string
  done: boolean
}

/** 平台版本改写完成的回执。 */
export interface VariantReady {
  taskId: number
  articleId: number
  platform: Platform
  variant: PlatformVariant
}
