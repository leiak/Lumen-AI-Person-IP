# 个人IP内容闭环系统·桌面端技术方案（Tauri 2 \+ Vue 3）

> **本文档为原始方案稿，数据模型以 `docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md` 为准。**
> 正文中未标注的细节（表结构、字段类型、约束、指纹算法）已在设计文档中修订，例如原文的
> `fingerprint TEXT UNIQUE` 已改为按 IP 分组的 `UNIQUE(ip_id, fingerprint)`。
> 本文档正文保持原样，不做改写。

先说结论：**Tauri 2 \+ Vue 3 \+ SQLite 的单机单体架构**。前端负责所有界面与交互，Rust 只承担四件事——读写数据库、发网络请求、跑定时任务、管本地文件；全部业务状态落在本地 SQLite，不部署服务端、不引入消息队列、不做微服务。一期不追求"全自动发布"，闭环落在"生成 → 人工发布 → 回填数据 → 提炼反馈 → 改写提示词"。

## 设计边界

明确不做的部分，比要做的部分更能决定工程能不能收敛。

|事项|一期决策|理由|
|---|---|---|
|自动登录发帖|不做，导出待发布清单|各平台无开放发布接口，模拟登录必被风控，封号成本高于省下的时间|
|评论自动抓取|只支持官方开放字段，其余手动粘贴|评论区抓取风控最紧，且法律边界模糊|
|微调专属模型|不做|迭代靠提示词版本 \+ 素材权重表，成本低、可回滚|
|多账号矩阵|二期再说|数据结构预留 ip\_id，但不做切换 UI|
|云端同步|不做|单机 \+ 手动备份足够，避免账号体系与合规负担|

## 技术栈

|层次|选型|说明|
|---|---|---|
|桌面容器|Tauri 2\.x|复用系统 WebView，安装包常在 10 MB 上下|
|前端框架|Vue 3 \+ TypeScript \+ Vite|组合式 API，类型贯通到 IPC 调用|
|UI 组件|Naive UI|表格、表单、弹窗齐全，体积比 Element Plus 小|
|状态管理|Pinia|按领域拆 store，不搞全局大对象|
|图表|ECharts|热度趋势、平台对比|
|本地库|SQLite（rusqlite，WAL 模式）|单文件，可整体备份与迁移|
|HTTP|reqwest（Rust 侧）|不受浏览器同源限制，超时与重试可控|
|定时|tokio \+ tokio\-cron\-scheduler|进程内调度，无需外部 cron|
|LLM|Ollama 本地 / OpenAI 兼容接口|一套 HTTP 客户端，切换只改 base\_url 与 model|
|打包|tauri\-cli \+ updater|输出 exe / dmg / deb，支持自建更新源|

## 分层架构

四层，自上而下单向依赖，不允许反向调用。

```text
┌───────────────────────────────────────────────┐
│ 渲染层  Vue 3（页面 / 组件 / Pinia / ECharts）  │
└───────────────────┬───────────────────────────┘
                    │ invoke() / listen()
┌───────────────────▼───────────────────────────┐
│ 命令层  Rust commands（参数校验、权限、事务）    │
├───────────────────────────────────────────────┤
│ 领域层  采集 / 生成 / 发布记录 / 分析 / 调参     │
├───────────────────────────────────────────────┤
│ 基础层  SQLite · HTTP · 调度器 · 文件 · 日志     │
└───────────────────────────────────────────────┘
```

关键约束：**业务规则一律写在领域层**，前端只做展示与表单校验。这样将来若要换壳（比如改用 Electron），把 domain 层照搬过去即可，UI 不用重写。

## 工程目录

```text
ip-desk/
├── src/                        # 前端
│   ├── main.ts
│   ├── router/index.ts
│   ├── stores/                 # ip.ts material.ts article.ts feedback.ts task.ts
│   ├── pages/                  # IpProfile Materials Studio Publish Dashboard Settings
│   ├── components/             # 通用表格、文章编辑器、进度条
│   ├── api/                    # 对 invoke 的薄封装，统一类型与错误处理
│   └── types/models.ts         # 与 Rust struct 一一对应
├── src-tauri/
│   ├── src/
│   │   ├── main.rs             # 启动、单实例、调度器注册
│   │   ├── commands/           # ip.rs material.rs article.rs feedback.rs task.rs
│   │   ├── domain/             # collector.rs writer.rs analyzer.rs scheduler.rs
│   │   ├── infra/              # db.rs http.rs config.rs backup.rs log.rs
│   │   └── models.rs
│   ├── migrations/             # 001_init.sql 002_add_digest.sql
│   ├── capabilities/default.json
│   └── tauri.conf.json
└── package.json
```

## 数据模型

八张表，覆盖从人设到反馈迭代的完整链路。所有表带 `created_at`，需要软删除的用 `deleted_at` 而非物理删除。

```sql
PRAGMA journal_mode = WAL;

CREATE TABLE ip_profile (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  name          TEXT NOT NULL,
  domain        TEXT NOT NULL,           -- 垂直领域
  persona       TEXT NOT NULL,           -- 人设描述（写作提示词主体）
  tone          TEXT,                    -- 语气：专业/口语/犀利
  audience      TEXT,                    -- 目标读者
  banned_topics TEXT,                    -- JSON 数组
  banned_words  TEXT,                    -- JSON 数组
  created_at    TEXT DEFAULT (datetime('now','localtime'))
);

CREATE TABLE material (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id      INTEGER NOT NULL REFERENCES ip_profile(id),
  source     TEXT NOT NULL,              -- rss / manual / api
  url        TEXT,
  title      TEXT NOT NULL,
  summary    TEXT,
  content    TEXT,
  category   TEXT,                       -- hot / pain / competitor / news
  hot_score  REAL DEFAULT 0,
  used_count INTEGER DEFAULT 0,          -- 被引用次数，避免反复复用
  fingerprint TEXT UNIQUE,               -- 标题+来源哈希，天然去重
  created_at TEXT DEFAULT (datetime('now','localtime'))
);

CREATE TABLE article (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id        INTEGER NOT NULL REFERENCES ip_profile(id),
  material_id  INTEGER REFERENCES material(id),
  prompt_id    INTEGER REFERENCES prompt_version(id),
  title        TEXT NOT NULL,
  content_md   TEXT NOT NULL,
  variants     TEXT,                     -- JSON：各平台改写版本
  status       TEXT DEFAULT 'draft',     -- draft / approved / published / archived
  quality_note TEXT,                     -- 质检结论
  created_at   TEXT DEFAULT (datetime('now','localtime'))
);

CREATE TABLE publish_record (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  article_id   INTEGER NOT NULL REFERENCES article(id),
  platform     TEXT NOT NULL,
  url          TEXT,
  published_at TEXT,
  views  INTEGER DEFAULT 0,
  likes  INTEGER DEFAULT 0,
  saves  INTEGER DEFAULT 0,
  shares INTEGER DEFAULT 0,
  fans   INTEGER DEFAULT 0,
  fetched_at   TEXT
);

CREATE TABLE comment (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  record_id  INTEGER NOT NULL REFERENCES publish_record(id),
  content    TEXT NOT NULL,
  sentiment  TEXT,                       -- positive / neutral / negative / question
  intent     TEXT,                       -- 求更新 / 质疑 / 纠错 / 催更
  created_at TEXT DEFAULT (datetime('now','localtime'))
);

CREATE TABLE feedback_digest (           -- 闭环的核心产物
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id      INTEGER NOT NULL REFERENCES ip_profile(id),
  period     TEXT NOT NULL,              -- 2026-W49
  summary    TEXT NOT NULL,              -- 数据结论
  directives TEXT NOT NULL,              -- 可直接拼进提示词的写作指令
  top_topics TEXT,                       -- JSON：高表现选题
  bad_topics TEXT,                       -- JSON：低表现选题
  created_at TEXT DEFAULT (datetime('now','localtime'))
);

CREATE TABLE prompt_version (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id      INTEGER NOT NULL REFERENCES ip_profile(id),
  version    TEXT NOT NULL,              -- v3
  body       TEXT NOT NULL,
  spec       TEXT,                       -- JSON：temperature、字数、结构要求
  is_active  INTEGER DEFAULT 0,
  created_at TEXT DEFAULT (datetime('now','localtime'))
);

CREATE TABLE task_run (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  job        TEXT NOT NULL,              -- collect / generate / fetch / digest
  status     TEXT NOT NULL,              -- running / success / failed
  message    TEXT,
  started_at TEXT DEFAULT (datetime('now','localtime')),
  ended_at   TEXT
);
```

设计上三个要紧的点：

- **`material.fingerprint`**** 唯一索引**做去重，比事后跑相似度便宜得多。

- **`used_count`** 防止同一素材反复喂给模型，产出一堆同质文章。

- **`feedback_digest.directives`** 是自然语言指令（如"开头直接给结论，别铺垫三段"），下一轮生成时拼进提示词。整个"自我迭代"就落在这一个字段上，不需要动模型。

## 核心链路

六步，每一步都有明确的输入输出和失败处理。

1. **采集**：按配置的 RSS / 开放接口拉取，过滤已存在指纹，写入 `material`，按来源权重和发布时间算 `hot_score`。

2. **选题**：取 `hot_score` 高且 `used_count` 低的素材，结合 `feedback_digest.top_topics` 加权，输出候选选题列表交人工点选（一期不做全自动选题）。

3. **生成**：组装提示词 → 调 LLM → 质检（禁用词、字数、结构完整性、与历史文章相似度）→ 落 `article`，状态 `draft`。

4. **发布**：生成各平台版本（公众号长文、小红书短文案、知乎深度），导出 Markdown / 复制到剪贴板，人工发布后回填链接，写 `publish_record`。

5. **数据回填**：手动录入或通过可用接口刷新阅读、点赞、收藏；评论可批量粘贴，由分析模块逐条打标签写 `comment`。

6. **复盘**：汇总周期内数据，产出 `feedback_digest`，同时可派生新的 `prompt_version` 草案，人工确认后置为 active。

失败处理统一交给 `task_run` 表：任何任务开跑先写 `running`，异常写 `failed` \+ 错误摘要，前端任务中心直接读这张表，不做单独的日志界面。

## IPC 接口

命令数量控制在 20 个以内，命名遵循 `动词_名词`，返回值统一用 Rust 的 Result 类型，错误一律转成可直接展示给用户的字符串。

|命令|参数|返回|用途|
|---|---|---|---|
|`get_ip_profile`|id|IpProfile|读取人设|
|`save_ip_profile`|profile|i64|新建或更新人设|
|`list_materials`|category, limit|Vec\<Material\>|素材列表|
|`add_material`|text / url|Material|手动录入素材|
|`collect_materials`|ip\_id|TaskRun|触发采集，异步返回任务|
|`list_articles`|status|Vec\<Article\>|文章列表|
|`generate_article`|material\_id, prompt\_id|Article|单篇生成（阻塞，带进度事件）|
|`regenerate_section`|article\_id, range|String|局部重写|
|`export_article`|article\_id, platform|String|导出对应平台版本|
|`save_publish_record`|record|i64|回填发布链接与数据|
|`import_comments`|record\_id, raw\_text|i32|批量导入评论|
|`build_digest`|ip\_id, period|FeedbackDigest|生成复盘摘要|
|`list_prompt_versions`|ip\_id|Vec\<PromptVersion\>|提示词版本列表|
|`activate_prompt`|id|\(\)|切换生效版本|
|`list_task_runs`|limit|Vec\<TaskRun\>|任务中心|
|`backup_db`|path|String|一键备份|

长任务的进度不用轮询，用 Tauri 事件推送：

```rust
#[tauri::command]
async fn generate_article(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    material_id: i64,
) -> Result<Article, String> {
    app.emit("task://progress", Progress { job: "generate".into(), pct: 10, msg: "组装提示词" })
        .map_err(|e| e.to_string())?;
    // ... 调 LLM、质检、入库
    Ok(article)
}
```

前端订阅：

```ts
import { listen } from "@tauri-apps/api/event";

await listen<Progress>("task://progress", (e) => {
  taskStore.setProgress(e.payload.job, e.payload.pct, e.payload.msg);
});
```

命令实现统一走一层数据库封装，避免每个命令自己拼连接：

```rust
#[tauri::command]
fn list_materials(
    state: tauri::State<'_, AppState>,
    category: Option<String>,
    limit: Option<i64>,
) -> Result<Vec<Material>, String> {
    let conn = state.db.lock().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT id, title, source, hot_score, category, used_count
             FROM material
             WHERE (?1 IS NULL OR category = ?1)
             ORDER BY hot_score DESC LIMIT ?2",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![category, limit.unwrap_or(50)], |r| {
            Ok(Material {
                id: r.get(0)?, title: r.get(1)?, source: r.get(2)?,
                hot_score: r.get(3)?, category: r.get(4)?, used_count: r.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}
```

## 调度与并发

四个定时任务，全部串行执行，同一时刻只允许一个任务持有写锁——桌面工具没有并发收益，只有数据竞争风险。

|任务|频率|说明|
|---|---|---|
|`collect`|每 2 小时|拉取素材，失败退避重试|
|`fetch_stats`|每日 21:00|刷新已发布数据（仅可用接口）|
|`digest`|每周一 09:00|生成复盘摘要与提示词建议|
|`backup`|每日 03:00|复制 SQLite 到本地备份目录，保留 7 份|

调度器在 `main.rs` 注册，启动前加单实例锁，避免用户双击两次开两个进程同时写库。

```rust
use tokio_cron_scheduler::{Job, JobScheduler};

let sched = JobScheduler::new().await?;
sched.add(Job::new_async("0 0 */2 * * *", |_uuid, state| Box::pin(async move {
    let _ = domain::collector::run(state).await;
}))?).await?;
sched.start().await?;
```

任务内部用状态机收敛：`queued → running → success/failed`，失败最多重试 3 次，间隔指数退避（30s / 2min / 8min），超过即置 `failed` 并在任务中心提示，不静默吞掉。

## LLM 接入与提示词工程

一套 OpenAI 兼容的 HTTP 客户端同时对接 Ollama 与在线 API，配置只暴露 `base_url`、`api_key`、`model`。三档模型分工：长文用较大模型，评论打标签和摘要用轻量模型，几十条评论一起批量处理以省调用次数。

提示词分四段拼接，顺序固定，便于定位问题：

```text
[系统] 人设：{persona} ｜ 领域：{domain} ｜ 语气：{tone} ｜ 读者：{audience}
[约束] 禁用话题与词表；字数区间；结构模板；禁止编造数据与引用
[历史] 上一周期反馈指令：{digest.directives}
[本次] 选题 + 素材摘要 + 输出格式要求
```

工程上几个必须处理的点：

- **超时与重试**：连接 10s、总请求 120s；5xx 与超时重试 2 次，4xx 直接失败不重试，避免把错误参数重放三遍。

- **流式输出**：长文用 SSE 流式返回，边生成边渲染，用户能中途取消，避免"卡住不知道在干嘛"。

- **成本闸门**：单篇 token 上限和单日调用上限写进配置，超限直接拒绝并提示，防止提示词写错导致一夜烧光额度。

- **输出可解析**：要求模型按 `标题\n\n正文` 的极简格式返回，不用 JSON 包裹长文——解析失败率会高一个数量级。

- **版本留痕**：每篇文章记录 `prompt_id`，复盘时才能知道"这篇爆了是因为选题还是因为改了提示词"。

## 前端实现

六个页面，一屏一件事，不做信息堆叠。

|路由|页面|关键内容|
|---|---|---|
|`/ip`|人设配置|领域、语气、读者、禁用词，实时预览提示词全文|
|`/materials`|素材库|表格 \+ 分类筛选 \+ 打分排序 \+ 手动录入|
|`/studio`|创作台|左素材右编辑器，生成、局部重写、质检提示、平台版本切换|
|`/publish`|发布管理|待发布清单、导出、回填链接与数据|
|`/dashboard`|数据看板|平台对比、趋势图、爆款与扑街清单|
|`/settings`|设置|模型、采集源、调度开关、备份与恢复|

`api/` 层统一包一层，错误处理只写一次：

```ts
import { invoke } from "@tauri-apps/api/core";

export async function withToast<T>(p: Promise<T>, label: string): Promise<T | null> {
  try {
    return await p;
  } catch (e) {
    message.error(`${label}失败：${String(e)}`);
    return null;
  }
}

export const listMaterials = (category?: string, limit = 50) =>
  invoke<Material[]>("list_materials", { category, limit });
```

## 安全与合规

- **权限最小化**：`capabilities/default.json` 只放实际用到的插件权限，不整包开放。

```json
{
  "identifier": "default",
  "windows": ["main"],
  "permissions": ["core:default", "dialog:default", "fs:allow-appdata-write", "http:default"]
}
```

- **密钥不落明文**：API Key 存系统钥匙串（keyring），配置文件里只留引用；前端永远拿不到密钥明文。

- **采集自律**：遵守 robots\.txt，单域名并发 1、请求间隔 ≥2s、总时长上限、可随时一键停用；不做登录态抓取。

- **数据自持**：数据库与备份都在本机用户目录，提供一键导出与恢复；卸载前提示备份。

- **内容合规**：生成后必过禁用词与敏感词检查，命中即标红拦在 `draft`，不依赖平台事后审核。

## 打包与交付

`tauri build` 出三端安装包，Windows 需代码签名证书，否则 SmartScreen 会拦。更新走 `tauri-plugin-updater`，签名公钥内置、私钥离线保管，更新源可以是一台静态文件服务器。

## 实施计划

三个版本，每个版本都能独立用起来，不存在"做到一半不能用"的阶段。

|阶段|范围|验收标准|
|---|---|---|
|V0\.1 管理版|人设配置、素材录入、单篇生成、Markdown 导出、SQLite 落库|能完整产出一篇可发布的文章并保存，重启不丢数据|
|V0\.2 半自动版|定时采集、平台版本文案、发布记录回填、评论导入与打标签|一周内能不动代码跑完"采集 → 生成 → 发布 → 回填"一轮|
|V0\.3 闭环版|复盘摘要、提示词版本管理与切换、看板、备份与更新|反馈指令能实际改变下一批文章的写法，且可回滚到旧版本|

V0\.1 控制在两周内跑通，比先把架构做漂亮更重要。真正难的不是架构，是提示词稳定性和平台风控，这两件事只能靠真实数据磨。

## 风险与应对

|风险|影响|应对|
|---|---|---|
|平台风控封号|账号资产损失|不做自动发帖，不做登录态抓取，采集限速可停|
|提示词退步|内容质量下滑|提示词版本化，随时回滚，每篇留 `prompt_id`|
|本地库损坏|全部内容资产丢失|WAL \+ 每日自动备份 \+ 一键导出|
|模型输出漂移|风格不一致|固定 temperature 与结构模板，质检拦截字数与结构异常|
|Rust 学习成本|进度拖延|一期只写命令层与 DB 封装，采集和 LLM 用成熟 crate，不手写轮子|

## 扩展方向

等闭环稳定后再考虑：素材向量检索（同主题复用与查重）、多 IP 并行、自动生成封面图、把复盘结果反向写入选题库的加权模型。

> （注：部分内容由豆包工作 AI 生成）
