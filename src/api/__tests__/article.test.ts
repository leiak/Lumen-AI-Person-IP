import { readFileSync } from 'node:fs'
import { beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

// client.ts 在模块顶层 import 了 naive-ui 的 createDiscreteApi。
// 这里替换成空实现，避免把整个 naive-ui 拖进 node 环境。
vi.mock('naive-ui', () => ({
  createDiscreteApi: vi.fn(() => ({ message: { error: vi.fn() } })),
}))

import { invoke } from '@tauri-apps/api/core'
import {
  cancelGenerate,
  copyToClipboard,
  exportArticle,
  generateArticle,
  GENERATE_JOB,
  getArticle,
  listArticles,
  listVariants,
  parseQualityReport,
  PLATFORMS,
  READY_EVENT,
  regenerateSection,
  REWRITE_JOB,
  rewriteArticle,
  saveDraft,
  STREAM_EVENT,
  VARIANT_EVENT,
  VARIANT_READY_EVENT,
} from '../article'
import {
  PLATFORM_LABELS,
  type Platform,
  type StreamChunk,
  type VariantChunk,
  type VariantReady,
} from '../../types/models'

/**
 * IPC 契约护栏：命令名与参数键不得漂移。
 *
 * 后端 Rust 侧写的是 `ip_id` / `material_id`，
 * 但 tauri-macros 默认 `argument_case = ArgumentCase::Camel`——
 * 前端必须发 `ipId` / `materialId`。传 snake_case 会得到
 * "missing required key"，而那是**运行期**才炸，编译期看不出来。
 */
describe('api/article 命令契约', () => {
  /** 依次调用全部命令，返回 invoke 的调用记录。 */
  async function callAll() {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)
    await listArticles(7)
    await getArticle(3)
    await saveDraft(3, '标题', '正文')
    await generateArticle(7)
    await regenerateSection(3, 10, 20)
    await cancelGenerate(9)
    return vi.mocked(invoke).mock.calls
  }

  it('命令名不得漂移', async () => {
    const calls = await callAll()

    expect(calls.map((c) => c[0])).toEqual([
      'list_articles',
      'get_article',
      'save_draft',
      'generate_article',
      'regenerate_section',
      'cancel_generate',
    ])
  })

  it('参数键必须是 camelCase', async () => {
    const calls = await callAll()

    expect(calls[0][1]).toEqual({ ipId: 7, status: null, limit: null })
    expect(calls[1][1]).toEqual({ id: 3 })
    expect(calls[2][1]).toEqual({ id: 3, title: '标题', contentMd: '正文' })
    expect(calls[3][1]).toEqual({ ipId: 7, materialId: null })
    // **区间是 UTF-16 下标**：原样传，不在前端换算。
    expect(calls[4][1]).toEqual({ id: 3, start: 10, end: 20 })
    expect(calls[5][1]).toEqual({ taskId: 9 })
  })

  it('可选参数的非 null 值必须原样传给后端', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)

    await listArticles(7, 'draft', 20)
    await generateArticle(7, 42)

    // **为什么单独钉这一档**：上面那条只验了「不传」的那一档（全是 null）。
    // 把 `materialId: materialId ?? null` 改成写死的 `materialId: null`，
    // 「用素材生成」这条路就被悄悄掐掉了，而上面那条**照样全绿**。
    const calls = vi.mocked(invoke).mock.calls
    expect(calls[0][1]).toEqual({ ipId: 7, status: 'draft', limit: 20 })
    expect(calls[1][1]).toEqual({ ipId: 7, materialId: 42 })
  })

  it('取消命令成功时回 true 而不是 null', async () => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue(null as never)

    await expect(cancelGenerate(9)).resolves.toBe(true)
  })
})

/**
 * 事件名不许漂移。
 *
 * 前端这两个常量是后端 `commands::article` 里那两个常量的**手工抄写**副本，
 * 两侧之前都没有断言这个字面量。任一侧漂移，前端就会去订阅
 * **后端永远不发**的事件——生成界面一直转圈，而所有测试全绿。
 *
 * **Rust 侧也有一条断言同名常量的测试**：两边各钉一半，
 * 合起来才抓得住单侧漂移（只钉一边的话，另一边改了照样全绿）。
 */
describe('api/article 事件名', () => {
  it('流式正文与生成完成的事件名不得漂移', () => {
    expect(STREAM_EVENT).toBe('task://stream')
    expect(READY_EVENT).toBe('task://ready')
  })
})

/**
 * **生成任务的 job 名不许漂移。**
 *
 * 进度事件带着 `job` 名，前端要靠它把「生成」的终态与「采集」的终态分开。
 * 手抄一份的话，后端一改名，前端就会**静默丢掉所有终态进度**——
 * 界面一直转圈、没有任何报错，而**所有测试照样全绿**。
 *
 * **Rust 侧也有一条断言同名常量的测试**：两边各钉一半，
 * 合起来才抓得住单侧漂移（只钉一边的话，另一边改了照样全绿）。
 */
describe('api/article 任务名', () => {
  it('生成任务的 job 名不得漂移', () => {
    expect(GENERATE_JOB).toBe('generate_article')
  })
})

/**
 * 质检报告的解析。
 *
 * **后端把整份报告以 JSON 原文存进 `article.quality_note`**，
 * 打开一篇已存文章时要把那份原文解析回结构化的报告——
 * 不解析的话「打开旧文章」时质检面板永远是空的。
 *
 * **这一列是自由文本**：旧行里可能躺着别的内容（甚至不是 JSON），
 * 所以解析失败必须**返回 `null` 而不是抛错**——
 * 不该让「打开一篇文章」这件事整个失败。
 */
describe('api/article 质检报告解析', () => {
  /** 一份完整的报告（字段与后端 `models::QualityReport` 一一对应）。 */
  const aReport = {
    words: 120,
    wordsOk: true,
    blocked: false,
    bannedHits: [] as string[],
    structureOk: true,
    simScore: null as number | null,
    personaOk: true,
    personaChecked: true,
    notes: ['字数合格'],
  }

  it('能解析出完整的质检报告', () => {
    expect(parseQualityReport(JSON.stringify(aReport))).toEqual(aReport)
  })

  /**
   * **`simScore` 的 `null` 是合法值**，不是「字段缺失」。
   *
   * `null` 表示「没有可比的历史文章」（这个人设下的第一篇）——
   * 后端 `models::QualityReport` 的 `sim_score` 是 `Option<f64>`，
   * 没有 `#[serde(default)]` 也没有 `skip_serializing_if`，
   * 所以 `None` **一定**序列化成 `null`。
   */
  it('simScore 为 null 时也能解析出来', () => {
    const raw = { ...aReport, simScore: null }
    expect(parseQualityReport(JSON.stringify(raw))).toEqual(raw)
  })

  it('空内容与空白都算「没有报告」', () => {
    expect(parseQualityReport(null)).toBeNull()
    expect(parseQualityReport('')).toBeNull()
    expect(parseQualityReport('   ')).toBeNull()
  })

  it('undefined 也算「没有报告」，且不抛错', () => {
    // **只挡 `null` 的话，`undefined` 会走到 `.trim()` 上抛 TypeError**——
    // 那与「解析失败返回 null，不抛错」的承诺相悖。
    expect(() => parseQualityReport(undefined)).not.toThrow()
    expect(parseQualityReport(undefined)).toBeNull()
  })

  it('不是 JSON 的文本解析不出报告，且不抛错', () => {
    expect(() => parseQualityReport('这不是 JSON')).not.toThrow()
    expect(parseQualityReport('这不是 JSON')).toBeNull()
    // 截断的 JSON 也是「不是 JSON」
    expect(parseQualityReport('{"words": 1')).toBeNull()
  })

  it('形状不对的 JSON 解析不出报告', () => {
    // 少字段
    expect(parseQualityReport('{"a":1}')).toBeNull()
    // 类型不对
    expect(parseQualityReport(JSON.stringify({ ...aReport, words: '120' }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, blocked: 'false' }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, bannedHits: '无' }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, notes: {} }))).toBeNull()
    // 数组不是报告
    expect(parseQualityReport('[]')).toBeNull()
    expect(parseQualityReport('null')).toBeNull()
  })

  /**
   * **八个字段每一个都要验。**
   *
   * 少验一个，那一个字段就是 `undefined`——类型上却会被当成
   * `boolean` / `number | null`，那是**类型撒谎**：
   * 质检面板会把「字数合格」显示成不合格、「人设一致」显示成不一致、
   * `simScore` 渲染出「最高 undefined%」。
   * **那比没有报告更糟**：用户会以为质检真的判了不合格。
   *
   * 所以缺任何一个字段都必须**整个当「没有报告」**。
   */
  it('八个字段缺任何一个都解析不出报告', () => {
    // 少一个布尔字段
    expect(parseQualityReport(JSON.stringify({ ...aReport, wordsOk: undefined }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, structureOk: undefined }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, personaOk: undefined }))).toBeNull()
    // **`simScore` 的键整个缺失** ≠ `simScore: null`：
    // 前者是「字段没有」，后者是「没有可比的历史文章」。
    expect(parseQualityReport(JSON.stringify({ ...aReport, simScore: undefined }))).toBeNull()
    // 类型不对
    expect(parseQualityReport(JSON.stringify({ ...aReport, simScore: '0.5' }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, wordsOk: 'yes' }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, structureOk: 1 }))).toBeNull()
    expect(parseQualityReport(JSON.stringify({ ...aReport, personaOk: 'yes' }))).toBeNull()
  })

  /**
   * **`personaChecked` 是后加的字段**，旧报告里没有它。
   *
   * 它缺省时**不能**当成「查过了」——旧报告里 `personaOk` 为 true 时，
   * 分不清是「没查过」还是「查过了且一致」，保守地当成没查过。
   */
  it('旧报告没有 personaChecked 时按未检查处理', () => {
    const raw = {
      words: 100, wordsOk: true, blocked: false, bannedHits: [],
      structureOk: true, simScore: null, personaOk: true, notes: [],
    }
    const r = parseQualityReport(JSON.stringify(raw))
    expect(r).not.toBeNull()
    expect(r!.personaChecked).toBe(false)
  })

  it('新报告带 personaChecked 时照它走', () => {
    const raw = {
      words: 100, wordsOk: true, blocked: false, bannedHits: [],
      structureOk: true, simScore: null, personaOk: true, personaChecked: true, notes: [],
    }
    const r = parseQualityReport(JSON.stringify(raw))
    expect(r!.personaChecked).toBe(true)
  })

  /**
   * **旧报告 + `personaOk: false` → 反推「查过了」**。
   *
   * 旧报告里 `personaOk` 只有两种来源：
   * - 人设没设标记 → 那时它是 `true`（表达的是「没检查」）；
   * - 人设设了标记但一个都没命中 → 它是 `false`（那必然**查过**了）。
   *
   * 所以 `personaOk` 为 false 时，`personaChecked` **必为 true**。
   * 把它当成「没查过」的话，库里所有旧文章的人设行会从「跑偏」（红）
   * 悄悄变成「未检查」（灰）——正是这次改动要消灭的那种错类。
   */
  it('旧报告里 personaOk 为 false 时反推为查过了', () => {
    const raw = {
      words: 100, wordsOk: true, blocked: false, bannedHits: [],
      structureOk: true, simScore: null, personaOk: false, notes: [],
    }
    const r = parseQualityReport(JSON.stringify(raw))
    expect(r).not.toBeNull()
    expect(r!.personaChecked).toBe(true)
  })

  /**
   * **「不一致」这一档在解析层也要钉住**。
   *
   * `personaOk: false` + `personaChecked: true` = 查过了、没命中。
   */
  it('新报告里 personaOk 为 false 时 personaChecked 照它走为 true', () => {
    const raw = {
      words: 100, wordsOk: true, blocked: false, bannedHits: [],
      structureOk: true, simScore: null, personaOk: false, personaChecked: true, notes: [],
    }
    const r = parseQualityReport(JSON.stringify(raw))
    expect(r).not.toBeNull()
    expect(r!.personaChecked).toBe(true)
  })
})

/**
 * 跨语言流式载荷契约。
 *
 * **这份 fixture 是 Rust 与前端共用的**（`src-tauri/tests/fixtures/stream_contract.json`）：
 * 后端那几个纯函数（`stream_chunk` / `variant_chunk` / `variant_ready`）的输出
 * 逐字等于它，前端这边对着**同一个文件**断言。
 *
 * **红的方向**：改 fixture → **两边同时红**；
 * 改 Rust 实现 → **Rust 侧先红**，改完 fixture 前端侧才跟着红。
 */

/**
 * **路径不依赖 `process.cwd()`**。
 *
 * 用 `process.cwd()` 的话，从别的目录跑测试会**整个文件加载失败**，
 * 报错只说「fixture 不见了」，不会说「你跑错目录了」。
 * `import.meta.url` 是**这个测试文件自己的位置**，与 cwd 无关。
 */
const CONTRACT_PATH = new URL(
  '../../../src-tauri/tests/fixtures/stream_contract.json',
  import.meta.url,
)

const contract = JSON.parse(readFileSync(CONTRACT_PATH, 'utf-8')) as {
  events: { stream: string; variant: string; variantReady: string; rewriteJob: string }
  platformLabels: Record<Platform, string>
  /**
   * 平台的**顺序**（界面上的四个 tab）。
   *
   * **前端那一半已经有断言**——`PLATFORMS` 这个常量
   * 对着这一份数组断言（见下面「前端平台清单的顺序与契约 fixture 一致」那条用例）。
   */
  platformOrder: Platform[]
  streamChunk: StreamChunk
  streamChunkNull: StreamChunk
  variantChunk: VariantChunk
  variantReady: VariantReady
}

/**
 * **期望值必须标注 TS 接口类型**——这是契约链的一环。
 *
 * 标注之后：Rust 改字段名 → fixture 跟着改 → 前端字面量跟着改成新名字 →
 * **编译不过**（新名字不在 `StreamChunk` 里）→ 逼着人去改 `src/types/models.ts`。
 * 不标注的话，字面量是裸对象，改起来毫无阻力——
 * 于是「Rust 改了、前端类型没改」这条断链**没有任何测试是红的**。
 */
const EXPECTED_STREAM_CHUNK: StreamChunk = {
  taskId: 11,
  articleId: 7,
  delta: '正文片段',
  done: false,
}

const EXPECTED_VARIANT_CHUNK: VariantChunk = {
  taskId: 12,
  articleId: 7,
  platform: 'wechat',
  delta: '片段',
  done: false,
}

const EXPECTED_VARIANT_READY: VariantReady = {
  taskId: 12,
  articleId: 7,
  platform: 'wechat',
  variant: {
    platform: 'wechat',
    title: '标题',
    contentMd: '正文',
    wordCount: 2,
    createdAt: '2026-12-14 10:00:00',
  },
}

describe('跨语言流式载荷契约', () => {
  it('前端的事件名与 Rust 侧一致', () => {
    expect(STREAM_EVENT).toBe(contract.events.stream)
    expect(VARIANT_EVENT).toBe(contract.events.variant)
    expect(VARIANT_READY_EVENT).toBe(contract.events.variantReady)
    expect(REWRITE_JOB).toBe(contract.events.rewriteJob)
  })

  it('平台的中文显示名与 Rust 侧一致', () => {
    // 平台显示名**两端各写了一份**（这里的 `PLATFORM_LABELS` 与后端的
    // `domain::platform::display_name`），各改一处不会互相报错——
    // 这里对着同一份 fixture 钉住。
    for (const p of Object.keys(contract.platformLabels) as Platform[]) {
      expect(PLATFORM_LABELS[p]).toBe(contract.platformLabels[p])
    }
  })

  it('前端平台清单的顺序与契约 fixture 一致', () => {
    // **顺序就是界面上的顺序**（创作台四个 tab）——
    // 顺序漂了没人拦，所以对着 Rust 侧钉住的那一份数组断言。
    expect(PLATFORMS).toEqual(contract.platformOrder)
  })

  it('正文分片的形状与契约 fixture 一致（Rust 侧对着同一份 fixture 断言）', () => {
    expect(contract.streamChunk).toEqual(EXPECTED_STREAM_CHUNK)
  })

  it('平台版本分片的形状与契约 fixture 一致（Rust 侧对着同一份 fixture 断言）', () => {
    expect(contract.variantChunk).toEqual(EXPECTED_VARIANT_CHUNK)
  })

  it('平台版本回执的形状与契约 fixture 一致（Rust 侧对着同一份 fixture 断言）', () => {
    expect(contract.variantReady).toEqual(EXPECTED_VARIANT_READY)
  })

  /**
   * **`articleId` 为 `null` 的那条路径也要钉住**。
   *
   * 生成过程中正文还没落库，后端发的是 `"articleId": null`
   * （**键在场，值为 null**）。
   *
   * **为什么钉这一档**：将来后端给它加
   * `#[serde(skip_serializing_if = "Option::is_none")]`，前端收到的就是
   * **键缺失**（`undefined`）而不是 `null`——
   * 前端类型写的是 `articleId: number | null`，
   * 判 `chunk.articleId === null` 会是 `false`，于是**走错分支**，
   * 而当时**没有任何测试会红**。
   */
  it('文章未落库时 articleId 是 null（键在场，不是缺键）', () => {
    const expected: StreamChunk = {
      taskId: 11,
      articleId: null,
      delta: '正文片段',
      done: false,
    }
    expect(contract.streamChunkNull).toEqual(expected)
    // **键必须在场**：`toEqual` 分得清「值为 null」与「键缺失」，
    // 但这里再点一次，免得将来有人把断言改成 `toMatchObject` 就丢了这条。
    expect(Object.keys(contract.streamChunkNull)).toContain('articleId')
  })
})

/**
 * 平台改写的 IPC 契约：命令名与参数键不得漂移。
 *
 * **与上面那个契约测试分开**，是因为上面的 `callAll()` 断言的是
 * 「全部命令的顺序」——把新命令塞进去会动到那条断言。
 *
 * **参数键必须是 camelCase**：Rust 侧写的是 `article_id`，
 * tauri-macros 默认 `argument_case = ArgumentCase::Camel`——
 * 前端必须发 `articleId`。传 snake_case 会得到 "missing required key"，
 * 而那是**运行期**才炸，编译期看不出来。
 */
describe('api/article 平台改写的命令契约', () => {
  beforeEach(() => {
    vi.mocked(invoke).mockReset()
    vi.mocked(invoke).mockResolvedValue([] as never)
  })

  it('命令名不得漂移', async () => {
    await listVariants(7)
    await rewriteArticle(7, 'wechat')
    await exportArticle(7, 'zhihu')
    await copyToClipboard('正文')

    expect(vi.mocked(invoke).mock.calls.map((c) => c[0])).toEqual([
      'get_variants',
      'rewrite_article',
      'export_article',
      'copy_to_clipboard',
    ])
  })

  it('参数键必须是 camelCase', async () => {
    await listVariants(7)
    await rewriteArticle(7, 'wechat')
    await exportArticle(7, 'zhihu')
    await copyToClipboard('正文')

    const calls = vi.mocked(invoke).mock.calls
    expect(calls[0][1]).toEqual({ articleId: 7 })
    expect(calls[1][1]).toEqual({ articleId: 7, platform: 'wechat' })
    expect(calls[2][1]).toEqual({ articleId: 7, platform: 'zhihu' })
    expect(calls[3][1]).toEqual({ text: '正文' })
  })

  it('复制成功返回 true', async () => {
    vi.mocked(invoke).mockResolvedValue(null as never)
    await expect(copyToClipboard('正文')).resolves.toBe(true)
  })

  it('导出成功返回 saved', async () => {
    vi.mocked(invoke).mockResolvedValue('D:/导出/知乎版.md' as never)
    await expect(exportArticle(7, 'zhihu')).resolves.toEqual({
      kind: 'saved',
      path: 'D:/导出/知乎版.md',
    })
  })

  it('用户取消保存对话框返回 cancelled（不是失败）', async () => {
    vi.mocked(invoke).mockResolvedValue(null as never)
    await expect(exportArticle(7, 'zhihu')).resolves.toEqual({ kind: 'cancelled' })
  })
})
