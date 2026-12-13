# 个人 IP 内容闭环系统 · 设计文档

- 日期：2026-12-10
- 范围：技术方案《个人IP内容闭环系统·桌面端技术方案（Tauri 2 + Vue 3）》的 V0.1 / V0.2 / V0.3 **全量一次交付**
- 业务对齐：《个人IP自动化内容迭代系统（完整业务方案）》的模块一/三/四/五/六/七
- 状态：待评审

---

## 1. 范围与边界

### 1.1 一期交付内容

技术方案三个版本的全部能力一次交付，但**保留技术方案论证过的两个人工卡点**：

| 卡点 | 位置 | 理由 |
|---|---|---|
| 选题人工点选 | 素材库 → 创作台 | 一期不做全自动选题，避免选题质量失控且不可解释 |
| 发布人工执行 | 创作台导出 → 平台后台 | 各平台无开放发布接口，模拟登录必被风控，封号成本高于省下的时间 |

### 1.2 明确不做

- 不做自动发帖（浏览器自动化 / 模拟登录）
- 不做登录态抓取；**评论只抓公开可访问来源**（RSS 评论、用户粘贴的公开评论页 HTML）
- 不做微调专属模型，迭代靠提示词版本 + 素材权重表
- 不做多账号矩阵 UI（`ip_id` 字段预留）
- 不做云端同步、不部署服务端、不引入消息队列

### 1.3 与业务方案的差异说明

业务方案描述的是终局形态（全自动闭环）。本设计是**终局形态的可达子集**：数据回收、语义分析、提示词迭代三段闭环真实存在且真实生效；分发段保留人工执行，因为这是唯一在合规与封号风险上站得住的解。业务方案中的「关键词排名优化 / 粉丝画像 / 矩阵号 / 变现对接 / AI 自动回复评论」列为二期扩展。

---

## 2. 技术环境（已实测）

| 项 | 状态 |
|---|---|
| Node | 22.13.1；**pnpm 10.23.0 可用，npm 损坏（bun shim 报错），统一用 pnpm** |
| Rust | 1.94.1，当前默认 target `x86_64-pc-windows-gnu` → **需补装 `x86_64-pc-windows-msvc`** |
| MSVC | VS BuildTools 18 已装（`C:\Program Files (x86)\Microsoft Visual Studio\18\BuildTools`） |
| WebView2 | Runtime 158.0.4370.61 已装 |
| LLM | Ollama 服务端 `http://192.168.18.14:11434`（v0.40.21），OpenAI 兼容端点 `/v1/chat/completions` 已验证流式可用 |
| 可用模型 | `qwen3:14b`（长文主模型，本次新拉）、`qwen2.5:7b-instruct`（评论打标/摘要）、`qwen3-coder:30b`（仅开发调试） |
| 云端 LLM | DashScope key 有效但当前限流（`Throttling.RateQuota`）；SiliconFlow key 无效；Ark 需交互式 `arkcli auth login volc-sso` |

---

## 3. 架构

### 3.1 分层

四层，自上而下单向依赖，禁止反向调用。

```
┌───────────────────────────────────────────────┐
│ 渲染层  Vue 3（页面 / 组件 / Pinia / ECharts）   │
└───────────────────┬───────────────────────────┘
                    │ invoke() / listen()
┌───────────────────▼───────────────────────────┐
│ 命令层  Rust commands（参数校验、事务、错误文案） │
├───────────────────────────────────────────────┤
│ 领域层  collector writer analyzer qc scheduler   │
├───────────────────────────────────────────────┤
│ 基础层  SQLite · HTTP · 调度器 · 文件 · 日志      │
└───────────────────────────────────────────────┘
```

**业务规则一律写在领域层**，前端只做展示与表单校验。领域层不依赖 Tauri 类型，可独立单测。

### 3.2 对原技术方案的三处修正

| 原方案 | 修正 | 原因 |
|---|---|---|
| `state.db.lock()`（单 Mutex 连接） | `r2d2` 连接池 + WAL | Tauri command 运行在 tokio 上，Mutex 会阻塞 worker；WAL 下读并发、写串行 |
| 手写 `migrations/*.sql` | 保留手写 SQL，新增 `schema_version` 表按序执行 | 不引入 sqlx 宏（需离线缓存/在线 DB，徒增复杂度） |
| 采集/解析自研 | `feed-rs` 解析 RSS、`scraper` 解析 HTML | 不手写 XML/HTML 解析轮子 |

### 3.3 目录结构

```
D:\work-ai\0401-lumen-Person-IP\
├── src/                          # 前端
│   ├── main.ts
│   ├── router/index.ts
│   ├── stores/                   # ip material article publish feedback prompt task settings dashboard
│   ├── pages/                    # IpProfile Materials Studio Publish Dashboard Settings
│   ├── components/               # 通用表格、MarkdownPreview、QualityBadge、ProgressBar
│   ├── api/                      # invoke 薄封装 + withToast 统一错误
│   ├── types/models.ts           # 与 Rust struct 一一对应
│   └── utils/
├── src-tauri/
│   ├── src/
│   │   ├── main.rs               # 启动、单实例、调度器注册
│   │   ├── lib.rs
│   │   ├── commands/             # ip material article publish feedback prompt task settings dashboard
│   │   ├── domain/               # collector writer analyzer qc scheduler prompt
│   │   ├── infra/                # db http config backup keyring log
│   │   └── models.rs
│   ├── migrations/               # 001_init.sql 002_digest.sql 003_source_config.sql
│   ├── capabilities/default.json
│   ├── tauri.conf.json
│   └── tests/                    # Rust 集成测试
├── docs/superpowers/specs/
├── package.json
├── pnpm-lock.yaml
└── Cargo.toml (workspace 或 src-tauri 单包)
```

### 3.4 依赖清单

**Rust**：`tauri 2`、`tauri-plugin-dialog`、`tauri-plugin-opener`、`tauri-plugin-updater`、`tauri-plugin-single-instance`、`rusqlite 0.43`(bundled)、`r2d2 0.8`、`r2d2_sqlite 0.38`、`reqwest 0.13`(rustls, json, stream)、`tokio`、`tokio-cron-scheduler`、`serde`/`serde_json`、`chrono`、`keyring 4`、`sha2`、`scraper`、`feed-rs`、`thiserror`、`anyhow`、`tracing`/`tracing-subscriber`。

**前端**：`vue 3.5`、`vue-router 5`、`pinia 4`、`naive-ui 2.45`、`echarts 6`、`markdown-it 15`、`@tauri-apps/api 2`、`typescript 6`、`vite 8`、`vitest 5`。

> 实测备注：`reqwest 0.13` 的 TLS feature 名是 `rustls`（不是 `rustls-tls`）；`vue-router` 必须是 **hash history**，Tauri 打包后以 `file://` 协议加载页面，history 模式在生产包中无法匹配路由。

> **实现注记（2026-12-10）**：Rust 侧的 `tauri-plugin-fs` 已从 `Cargo.toml` 删除并**不安装插件**。
> S0–S1 没有一行代码需要文件读写，而 fs 插件的 `remove` 对目录走
> `std::fs::remove_dir_all`（递归删除），配合旧的 appdata 写权限会构成
> 「webview 一行 `invoke` 删掉整个数据目录」的攻击面。
> 将来真要用 fs（S3 导入草稿 / S5 导出清单 / S9 备份）再加回 Rust 插件，
> 且 scope 必须收窄到具体子目录，**绝不能包含数据目录本身**。
> （前端 `package.json` 里的 `@tauri-apps/plugin-fs` 暂留未用，是给后续切片预留的。）

---

## 4. 数据模型

九张业务表照技术方案落地，标 ⬆ 处为新增或修改，另加 `schema_version` 迁移版本表。

**表数量表述**：9 张业务表 + `schema_version` = **10 张表**。`sqlite_master` 里另有 AUTOINCREMENT 自动创建的 `sqlite_sequence`，故统计 table 总数时是 **11** 个，但业务表只有 9 张。断言表结构时应按表名逐个查，不要用数量。

**建表顺序约束**：`source_config` 必须在 `material` 之前，`prompt_version` 必须在 `article` 之前（外键前向引用）。

**枚举列取值清单**（与 CHECK 约束一致，写入即校验，非法值直接被拒）：

| 列 | 取值 |
|---|---|
| `article.status` | `draft` / `approved` / `published` / `archived` |
| `publish_record.platform` | `wechat` / `xiaohongshu` / `zhihu` / `toutiao` |
| `comment.sentiment` | `positive` / `neutral` / `negative` / `question`（可 NULL = 未打标） |
| `comment.intent` | `求更新` / `质疑` / `纠错` / `催更` / `无`（可 NULL = 未打标） |
| `comment.topic` | `选题` / `深度` / `观点` / `干货` / `标题`（可 NULL = 未打标） |
| `task_run.status` | `queued` / `running` / `success` / `failed` |
| `source_config.kind` | `rss` / `comment_page` |
| `source_config.enabled` | `0` / `1` |
| `prompt_version.is_active` | `0` / `1` |
| `material.source` | `rss` / `manual` / `api` |

> **`material.source` 与 `source_config.kind` 是两个维度，不要混淆**：`material.source` 记的是**采集方式**（怎么拿到的），`source_config.kind` 记的是**源配置类型**（这个源是什么）。两套枚举都含 `rss` 但含义不同。SQLite 无法跨列约束，故在应用层保证预期映射：`material.source='rss'` ⇒ `source_id` 指向一条 `kind='rss'` 的 `source_config`；`material.source='manual'` ⇒ `source_id` 为 NULL。

**评论去重语义（N1）**：`comment` 表用 `external_id`（平台侧评论 id）作为来源侧标识——

- 平台抓取的评论：`UNIQUE(record_id, external_id)`，同文案不同用户互不影响
- 手动录入的评论（`external_id IS NULL`）：`UNIQUE(record_id, content) WHERE external_id IS NULL`（部分唯一索引），同记录下同内容只留一条
- 「求更新」「收藏了」这类高频通用文案，若不同用户各有一条，平台来源下会**全部保留**（靠 `external_id` 区分），不会被误判为重复而静默丢弃

> **`external_id` 必须非空且稳定（实现约束）**：平台来源的评论若在导入时取不到 `external_id` 而置为 NULL，
> 该条评论就会落进「手动来源」分支，从此受「同记录同内容只留一条」的约束——等于退回 N1 修复前的误杀问题。
> 因此：平台来源的评论若无法取得 `external_id`，**不应按平台来源入库**（应报错跳过，或降级为手动录入并显式标记）。
> 另注意作用域是 `(record_id, external_id)` 而非平台全局 id——同一平台评论 id 在不同发布记录下会各存一条，这是有意的保守设计。

**指纹计算规格（S2 实现时必须照此实现）**：

```
fingerprint = sha256( source_id || '\x1f' || (url ?? '') || '\x1f' || title )
```

`source_id` 与 `url` 的 NULL 一律按空串处理：

| source_id | url | title | fingerprint 输入 |
|---|---|---|---|
| 12 | `https://a.com/p` | `标题` | `"12\x1fhttps://a.com/p\x1f标题"` |
| NULL | `https://a.com/p` | `标题` | `"\x1fhttps://a.com/p\x1f标题"` |
| NULL | NULL | `标题` | `"\x1f\x1f标题"` |

**Rust 侧实现要求**：

```rust
let sid = source_id.map(|v| v.to_string()).unwrap_or_default();  // Option<i64> 先转字符串
let u   = url.as_deref().unwrap_or_default();                     // Option<&str> 直接用
let fingerprint = sha256(format!("{sid}\x1f{u}\x1f{title}"));
```

**不要**直接把 `Option` 交给 `format!`——`format!("{:?}", opt)` 会得到字面量 `"None"`，而 `format!("{}", opt)` 根本编译不过（`Option` 未实现 `Display`）；也不要让 `None` 参与 `+` 拼接（会得到 `None`）。一旦 fingerprint 变成 NULL，SQLite 唯一索引遇 NULL 互不相等，去重会**静默失效**——重复采集会不断产生新行，且没有任何报错。

> 注意 `source_id` 是 `Option<i64>`：直接写 `source_id.unwrap_or_default()` 会得到 `"0"` 而不是空串，与上表的 NULL→空串语义不符。上表是规范，实测确认两者结果不同。

- 同一 IP 下同一来源的同一 URL 只入库一次
- 不同来源的同名标题不会碰撞（旧规格 `sha256(title + source)` 会碰撞，造成假去重、真实条目被静默丢弃）
- 手动录入的同名不同内容仍会碰撞——手动录入时前端应允许用户显式补充 url 或后缀来区分（由 S2 决定）

唯一性作用域为 `(ip_id, fingerprint)`，不是全局唯一：素材归属某个 IP，第二个 IP 复用同一 RSS 源是合法的。

> **去重作用域的重要澄清（S2 开发者必读）**：「同一 RSS 重复采集不产生重复行」**只在单个 IP 内成立**。多 IP 场景下，同一篇文章会在每个 IP 下各存一份——因为 `source_config` 是全局表、指纹本身不含 `ip_id`，唯一索引按 `ip_id` 分组。这是**有意的裁决**（素材归属某个 IP，各 IP 的素材库独立演进），**不得按全局去重理解**。

```sql
-- 注意：下面第一行只是说明「WAL 是目标状态」，**001 迁移文件里不含此行**。
-- journal_mode 是连接级设置且在事务内修改无效，由 infra/db.rs 的连接级
-- configure() 负责设置（PRAGMA foreign_keys = ON 同理）。
PRAGMA journal_mode = WAL;

-- 建表顺序：被引用方先建（source_config → material，prompt_version → article）
-- `PRAGMA foreign_keys = ON` 保留在 001 里，但运行时真正生效的是
-- `infra/db.rs` 的连接级 `configure()`（每条连接都要单独设置）。
-- SQLite 在事务内修改 foreign_keys 是空操作，故迁移脚本内的这一行
-- 仅在用 sqlite3 CLI 单独执行迁移时起作用。
PRAGMA foreign_keys = ON;

CREATE TABLE ip_profile (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  name          TEXT NOT NULL,
  domain        TEXT NOT NULL,
  persona       TEXT NOT NULL,
  tone          TEXT,
  audience      TEXT,
  fixed_views   TEXT,
  catchphrases  TEXT,
  ending_tpl    TEXT,
  banned_topics TEXT,
  banned_words  TEXT,
  created_at    TEXT DEFAULT (datetime('now','localtime')),
  updated_at    TEXT DEFAULT (datetime('now','localtime'))
);

CREATE TABLE source_config (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  kind       TEXT NOT NULL CHECK (kind IN ('rss','comment_page')),
  name       TEXT NOT NULL,
  url        TEXT NOT NULL,
  category   TEXT,
  weight     REAL DEFAULT 1.0,
  enabled    INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
  created_at TEXT DEFAULT (datetime('now','localtime'))
);

CREATE TABLE prompt_version (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id      INTEGER NOT NULL REFERENCES ip_profile(id),
  version    TEXT NOT NULL,
  body       TEXT NOT NULL,
  spec       TEXT,
  is_active  INTEGER NOT NULL DEFAULT 0 CHECK (is_active IN (0,1)),
  created_at TEXT DEFAULT (datetime('now','localtime'))
);
CREATE INDEX idx_prompt_ip ON prompt_version(ip_id);

CREATE TABLE material (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id       INTEGER NOT NULL REFERENCES ip_profile(id),
  source      TEXT NOT NULL CHECK (source IN ('rss','manual','api')),
  source_id   INTEGER REFERENCES source_config(id),
  url         TEXT,
  title       TEXT NOT NULL,
  summary     TEXT,
  content     TEXT,
  category    TEXT,
  hot_score   REAL DEFAULT 0,
  used_count  INTEGER DEFAULT 0,
  fingerprint TEXT,
  created_at  TEXT DEFAULT (datetime('now','localtime'))
);
-- 素材归属某个 IP，唯一性作用域为 (ip_id, fingerprint)。
-- fingerprint = sha256( source_id || '\x1f' || (url ?? '') || '\x1f' || title )
-- NULL 语义（Rust 侧必须照此实现，否则 fingerprint 会变成 NULL，唯一索引静默失效）：
--   source_id=12, url='https://a.com/p', title='标题' → "12\x1fhttps://a.com/p\x1f标题"
--   source_id=NULL, url='https://a.com/p', title='标题' → "\x1fhttps://a.com/p\x1f标题"
--   source_id=NULL, url=NULL, title='标题'             → "\x1f\x1f标题"
-- 即：source_id 与 url 的 NULL 一律按空串处理（Rust 侧用 unwrap_or_default()，
-- 不要把 Option 直接交给 format!——format!("{:?}", opt) 会得到 "None"，
-- 而 format!("{}", opt) 根本编译不过（Option 未实现 Display）；
-- 更不要让 None 参与 + 拼接（会得到 None））。
CREATE UNIQUE INDEX idx_material_ip_fp ON material(ip_id, fingerprint);
CREATE INDEX idx_material_ip_hot ON material(ip_id, hot_score DESC);
CREATE INDEX idx_material_ip_category ON material(ip_id, category);

CREATE TABLE article (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id         INTEGER NOT NULL REFERENCES ip_profile(id),
  material_id   INTEGER REFERENCES material(id),
  prompt_id     INTEGER REFERENCES prompt_version(id),
  title         TEXT NOT NULL,
  content_md    TEXT NOT NULL,
  variants      TEXT,
  status        TEXT NOT NULL DEFAULT 'draft' CHECK (status IN ('draft','approved','published','archived')),
  quality_note  TEXT,
  content_words INTEGER DEFAULT 0,
  sim_score     REAL DEFAULT 0,
  created_at    TEXT DEFAULT (datetime('now','localtime')),
  updated_at    TEXT DEFAULT (datetime('now','localtime'))
);
CREATE INDEX idx_article_ip_status ON article(ip_id, status);

CREATE TABLE publish_record (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  article_id   INTEGER NOT NULL REFERENCES article(id),
  platform     TEXT NOT NULL CHECK (platform IN ('wechat','xiaohongshu','zhihu','toutiao')),
  url          TEXT,
  published_at TEXT,
  views  INTEGER DEFAULT 0,
  likes  INTEGER DEFAULT 0,
  saves  INTEGER DEFAULT 0,
  shares INTEGER DEFAULT 0,
  fans   INTEGER DEFAULT 0,
  fetched_at   TEXT,
  created_at   TEXT DEFAULT (datetime('now','localtime'))
);
-- 一篇文章在同一平台只应有一条发布记录，防止数据重复累加
-- （该唯一索引的左前缀已覆盖 article_id 查询，故不另建 idx_publish_article）
CREATE UNIQUE INDEX idx_publish_article_platform ON publish_record(article_id, platform);
-- 看板 S8 需要「按平台 + 时间段」统计
CREATE INDEX idx_publish_platform_time ON publish_record(platform, published_at);

CREATE TABLE comment (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  record_id   INTEGER NOT NULL REFERENCES publish_record(id),
  external_id TEXT,                -- 平台侧评论 id；手动录入为 NULL
  content     TEXT NOT NULL,
  sentiment   TEXT CHECK (sentiment IN ('positive','neutral','negative','question')),
  intent      TEXT CHECK (intent IN ('求更新','质疑','纠错','催更','无')),
  topic       TEXT CHECK (topic IN ('选题','深度','观点','干货','标题')),
  created_at  TEXT DEFAULT (datetime('now','localtime'))
);
-- 平台抓取的评论：按平台评论 id 去重，同文案不同用户互不影响
-- （该唯一索引的左前缀已覆盖 record_id 查询，故不另建 idx_comment_record）
CREATE UNIQUE INDEX idx_comment_record_external ON comment(record_id, external_id);
-- 手动录入的评论（无平台 id）：同记录下同内容只留一条
CREATE UNIQUE INDEX idx_comment_manual_dup ON comment(record_id, content) WHERE external_id IS NULL;

CREATE TABLE feedback_digest (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id      INTEGER NOT NULL REFERENCES ip_profile(id),
  period     TEXT NOT NULL,
  summary    TEXT NOT NULL,
  directives TEXT NOT NULL,
  top_topics TEXT,
  bad_topics TEXT,
  created_at TEXT DEFAULT (datetime('now','localtime'))
);
-- 同 IP 同周期只应有一条，重跑 digest 应覆盖而非追加
CREATE UNIQUE INDEX idx_digest_ip_period ON feedback_digest(ip_id, period);

CREATE TABLE task_run (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  job        TEXT NOT NULL,
  status     TEXT NOT NULL CHECK (status IN ('queued','running','success','failed')),
  message    TEXT,
  attempt    INTEGER DEFAULT 0,
  started_at TEXT DEFAULT (datetime('now','localtime')),
  ended_at   TEXT
);
CREATE INDEX idx_taskrun_started ON task_run(started_at DESC);

-- schema_version 会被迁移执行器（infra/db.rs）在跑迁移前先行创建，
-- 故此处用 IF NOT EXISTS，避免重复建表报错。
CREATE TABLE IF NOT EXISTS schema_version (
  version    INTEGER PRIMARY KEY,
  applied_at TEXT DEFAULT (datetime('now','localtime'))
);
```

> **上面引的是 `001_init.sql`（已定稿）。S2 又加了一条迁移**：
> `002_material_published_at.sql` 给 `material` 增了一列 `published_at TEXT`
> （素材的发布时间，来自 RSS 条目的 `pubDate`）。
> 另有一条**语义约定**：`material.hot_score` 的 SQL 列可空，但列的**默认值是 `0`**——
> 省略该列的 INSERT 会存成 `0.0`（「打了 0 分」而不是「未打分」）。
> Rust 侧把它读成 `Option<f64>`（`None` = 未打分），所以**写入路径必须显式列出该列**。

**PRAGMA 施加位置的准确表述**（`001_init.sql` 开头的注释略过时，以本段为准）：

> `001_init.sql` 第 4-5 行的注释写「运行时真正生效的是 `infra/db.rs` 的连接级 `configure()`（每条连接都要单独设置）」——**现在的准确表述是**：
>
> - `journal_mode = WAL` 是**库文件级**设置（写进库文件头，持久生效），由 `db::configure()` 设**一次**；
> - `foreign_keys` 与 `busy_timeout` 是**连接级**设置，由 `db::open()` 里的 `SqliteConnectionManager::with_init` 在**每条新建连接**上施加。
>
> （`001_init.sql` 已定稿不改，其注释保留原文。）

**三个要紧的设计点**（技术方案原文，保留）：

- `material.fingerprint` 唯一索引（作用域 `(ip_id, fingerprint)`）做去重，比事后跑相似度便宜得多
- `used_count` 防止同一素材反复喂给模型，产出一堆同质文章
- `feedback_digest.directives` 是自然语言指令（如"开头直接给结论，别铺垫三段"），下一轮生成时拼进提示词。**整个"自我迭代"就落在这一个字段上，不需要动模型**

**存储位置**：SQLite 主文件 `%APPDATA%\com.lumen.personip\ip.db`；备份目录 `%APPDATA%\com.lumen.personip\backups\`，保留 7 份。

---

## 5. 核心链路（六步）

1. **采集** — 按 `source_config` 拉 RSS → `fingerprint` 去重 → 写 `material` → `hot_score = 来源权重 × 时效衰减`
2. **选题** — 取高 `hot_score` 且低 `used_count` 素材，叠加 `feedback_digest.top_topics` 加权，输出候选列表，**人工点选**
3. **生成** — 四段提示词拼接 → 调 LLM（流式）→ 质检 → 落 `article`，状态 `draft`
4. **平台改写** — 一稿四版：公众号长文 / 小红书短文案 / 知乎深度 / 头条口语化，导出 Markdown + 复制到剪贴板
5. **发布回填** — 人工发布后回填链接与阅读/点赞/收藏/转发/涨粉，写 `publish_record`
6. **复盘** — 周期内数据 + 评论标签 → LLM 产出 `feedback_digest`，并派生 `prompt_version` 草案，人工确认后 `activate`

### 5.1 提示词工程

四段拼接，顺序固定，便于定位问题：

```text
[系统] 人设：{persona} ｜ 领域：{domain} ｜ 语气：{tone} ｜ 读者：{audience}
       固定观点：{fixed_views} ｜ 口头禅：{catchphrases} ｜ 结尾模板：{ending_tpl}
       ⚠ 本文档中「IP」指个人品牌/自媒体人设，与网络 IP 地址无关。
[约束] 禁用话题与词表；字数区间；结构模板；禁止编造数据与引用；只输出正文，禁止输出代码块
[历史] 上一周期反馈指令：{digest.directives}
[本次] 选题 + 素材摘要 + 输出格式要求
```

**系统段的 7 个字段**：人设描述 `persona`、领域 `domain`、语气 `tone`、读者 `audience`、固定观点 `fixed_views`、口头禅 `catchphrases`、结尾模板 `ending_tpl`。
**人设名称 `name` 不进系统段**——它是给用户看的人设标签（列表里显示「老王聊后端」），
不是给模型看的人设描述（描述是 `persona`）。混进去会让模型把品牌名当成人设定义。
（S1 已在 `src-tauri/src/domain/prompt.rs::system_segment_does_not_contain_profile_name` 钉住这条。）

**「IP」消歧**（实测必要）：现有模型会把「个人IP」理解为 IP 地址，产出「IP数据池」类跑偏内容。处理方式三重：
1. 系统提示词显式消歧（上方 ⚠ 行）
2. 质检环节命中 `IP地址 / IP协议 / 数据池 / 协议栈 / 子网` 等词 → 判定跑偏
3. 跑偏不静默丢弃，标记 `quality_note.runaway=true` 并在编辑器顶部红条提示，由人工决定重写还是保留

**输出格式约定**：
- 长文与平台改写 → 纯文本 `标题\n\n正文`，**不用 JSON 包裹长文**（解析失败率会高一个数量级）
- 评论打标、复盘摘要、选题建议 → JSON（短且结构化）

**三档模型分工**：
| 用途 | 模型 |
|---|---|
| 长文生成、平台改写 | `qwen3:14b` |
| 评论打标、摘要、质检辅助 | `qwen2.5:7b-instruct` |
| 开发调试 | `qwen3-coder:30b`（**不做生产用途**：实测会输出 Python 代码，且仍把个人IP理解为 IP 地址） |

### 5.2 质检（四项）

| 检查 | 判定 |
|---|---|
| 禁用词/敏感词 | 命中 `banned_words` → 拦在 `draft`，标红 |
| 字数区间 | 超出 `prompt.spec` 的字数区间 → 提示 |
| 结构完整性 | 标题 + 段落数下限 + 是否含结尾互动段 |
| 与历史文章相似度 | shingle + Jaccard，取历史最大值超阈值 → 提示（不使用向量库） |

人设一致性（跑偏检测）作为第五项，见 5.1。

### 5.3 评论处理

**两种来源**：
1. RSS 评论 — `feed-rs` 直接解析
2. 公开评论页 — 用户粘贴 HTML，`scraper` 按配置的选择器抽取评论文本与时间

**合规约束**：单域名并发 1、请求间隔 ≥ 2s、总时长上限、可一键停用；不携带登录态、不碰 robots.txt 禁止路径。

**打标**：入库后由 LLM 批量处理（一次几十条，省调用次数），输出 `sentiment`（正面/中性/负面/疑问）、`intent`（求更新/质疑/纠错/催更）、`topic`（选题/深度/观点/干货/标题）三组标签，对应业务方案模块六的「评论语义解析」与「内容问题归因」。

---

## 6. IPC 接口

命令统一 `动词_名词` 命名，返回 `Result<T, String>`，错误文案直接可展示给用户。下表共 **32 行 / 33 个命令**——设计时按「技术方案 16 个 + 增量 16 个」枚举出 32 个命令，而 `get_settings` 与 `save_settings` 合并在同一行里，故实际命令数是 33 个。

**对技术方案「命令控制在 20 个以内」的偏离**：V0.3 的来源管理、提示词版本草案、看板聚合、备份恢复、设置读写等能力无处安放，压到 20 个以内会导致命令语义过载。33 个按域分组（ip / material / article / publish / feedback / prompt / task / settings / dashboard），前端 `api/` 层按域分文件封装，用户侧仍是一个入口。

| 命令 | 参数 | 返回 | 用途 |
|---|---|---|---|
| `get_ip_profile` | id | IpProfile | 读取人设 |
| `save_ip_profile` | profile | IpProfile | 新建或更新人设（返回**落库后**的那一份，含 id 与时间戳） |
| `list_ips` | — | Vec<IpProfile> | 人设列表（选择当前 IP） |
| `preview_prompt` | profile, directives | PromptPreview | 预览四段提示词（profile 可传**未保存的草稿**） |
| `list_materials` | ip_id, category?, limit? | Vec<Material> | 素材列表 |
| `add_material` | ip_id, title, content?, url?, category? | Material | 手动录入素材 |
| `collect_materials` | ip_id | TaskRun | 触发采集，异步返回任务（进度走 `task://progress`） |
| `list_sources` | — | Vec<SourceConfig> | 采集源列表 |
| `save_source` | source | SourceConfig | 新增/更新采集源（返回**落库后**的那一份） |
| `delete_source` | id | () | 删除采集源（源下有素材时拒绝） |
| `list_articles` | status | Vec<Article> | 文章列表 |
| `get_article` | id | Article | 读文章详情 |
| `generate_article` | material_id, prompt_id | Article | 单篇生成（流式 + 进度事件） |
| `regenerate_section` | article_id, range, instruction | String | 局部重写 |
| `save_draft` | article_id, title, content_md | () | 保存编辑 |
| `export_article` | article_id, platform | String | 导出对应平台版本 |
| `copy_to_clipboard` | text | () | 复制到剪贴板 |
| `approve_article` | article_id | () | draft → approved |
| `save_publish_record` | record | i64 | 回填发布链接与数据 |
| `list_publish_records` | article_id | Vec<PublishRecord> | 发布记录列表 |
| `import_comments` | record_id, raw_text | i32 | 批量粘贴导入评论 |
| `fetch_public_comments` | url, record_id | i32 | 抓取公开评论页 |
| `build_digest` | ip_id, period | FeedbackDigest | 生成复盘摘要 |
| `list_digests` | ip_id | Vec<FeedbackDigest> | 复盘历史 |
| `list_prompt_versions` | ip_id | Vec<PromptVersion> | 提示词版本列表 |
| `create_prompt_version` | ip_id, body, spec | i64 | 由复盘派生新版本草案 |
| `activate_prompt` | id | () | 切换生效版本 |
| `get_dashboard` | ip_id, period | Dashboard | 看板聚合数据 |
| `list_task_runs` | limit? | Vec<TaskRun> | 任务中心 |
| `get_settings` / `save_settings` | — | Settings | 模型与调度配置 |
| `backup_db` | path | String | 一键备份 |
| `restore_backup` | path | () | 从备份恢复 |

**参数名说明（写新命令前必读）**：上表列的是 **Rust 侧的 snake_case 字段名**。
前端 `invoke` 用的键是 **camelCase**——tauri-macros 默认 `argument_case = ArgumentCase::Camel`，
实体字段本身也由 serde `rename_all = "camelCase"` 转成 camelCase。
对应关系：`ip_id → ipId`、`article_id → articleId`、`material_id → materialId`、
`prompt_id → promptId`、`record_id → recordId`、`id` / `profile` 不变。

> **写错的后果是静默的**：键名对不上时，后端要么报 “missing required key …”，
> 要么（字段名拼错但类型对得上）**把值丢成 None**——用户填的内容没了，
> 而前后端各自的单测都还是绿的。S1 已在
> `src-tauri/tests/ip_profile_persistence.rs`（camelCase JSON → 后端字段 → 落库）
> 与 `src-tauri/tests/ip_commands.rs`（Tauri mock runtime 走通 invoke 链路）加了护栏，
> S2 又补了两条：`src-tauri/tests/material_commands.rs`（Tauri mock runtime
> 走通素材命令的 invoke 链路）与 `src/api/__tests__/material.test.ts`
> （前端 invoke 的载荷形状）。新增命令照着这几条测试的形状写。

**进度推送**：长任务用 Tauri 事件，不轮询。

```rust
app.emit("task://progress", Progress { job: "collect_materials".into(), task_id: 42, pct: 50, msg: "正在采集：阮一峰周刊", done: false })
```

```ts
// **全局只订阅一次**（`ensureListening`），所有任务共用这一个监听器。
const unlisten = await onEvent<Progress>(PROGRESS_EVENT, (p) => {
  progress.value = p
  // **按 `taskId` 路由**：同一个 `job` 可能对应多条并发任务。
  progressByTask.value = { ...progressByTask.value, [p.taskId]: p }
  if (!p.done) return
  // **终态**：把这条任务从「正在采集」里摘掉——转圈才会消失。
  runningTaskIds.value = runningTaskIds.value.filter((id) => id !== p.taskId)
})
```

> **`Progress` 有 `done` 字段**：进度事件是「至少发一条」而不是「恰好一条」，
> `pct = 100` 可能出现在中间（例如先报某个源采完）。前端要靠 `done = true` 判定结束，
> 不能靠「收到 100% 就是结束」。
>
> `Progress` 还带 `task_id`（任务记录 id）：同一个 `job` 可能对应多条并发任务，
> 前端靠它把进度事件路由到对应的那一条。

---

## 7. 前端

### 7.1 六个页面

| 路由 | 页面 | 关键内容 |
|---|---|---|
| `/ip` | 人设配置 | 领域、语气、读者、固定观点、口头禅、禁用词；右侧**实时预览四段提示词全文** |
| `/materials` | 素材库 | 表格 + 五分类筛选 + hot_score 排序 + 手动录入 + RSS 源管理 |
| `/studio` | 创作台 | 左素材右编辑器；流式生成、选段局部重写、质检红标、四平台版本切换、复制/导出 MD |
| `/publish` | 发布管理 | 待发布清单、回填链接与数据、批量粘贴评论、抓取公开评论页 |
| `/dashboard` | 数据看板 | 平台对比柱状、趋势折线、爆款 Top / 扑街 Bottom、发布→互动漏斗 |
| `/settings` | 设置 | 模型三档配置、采集源、调度开关、备份恢复、**提示词版本管理与切换** |

### 7.2 实现取舍

- **编辑器**：textarea + markdown-it 预览。引 CodeMirror 6 收益小、成本高，一期不做。
- **局部重写**：前端记录选中文本的字符区间 → 传 `range` → 领域层只重写该区间并回填。
- **图表**：ECharts，按 `dataviz` skill 规范（统一色板、零基线、用标注少用网格线）。
- **状态**：Pinia 按域拆 store：`ip / material / article / publish / feedback / prompt / task / settings / dashboard`，不做全局大对象。
- **api 层**：`invoke` 薄封装 + `withToast` 统一错误处理，错误只写一次。

```ts
export async function withToast<T>(p: Promise<T>, label: string): Promise<T | null> {
  try { return await p }
  catch (e) { message.error(`${label}失败：${String(e)}`); return null }
}
```

---

## 8. 调度与并发

四个定时任务，**全部串行执行**，同一时刻只允许一个任务持有写锁——桌面工具没有并发收益，只有数据竞争风险。

| 任务 | 频率 | 说明 |
|---|---|---|
| `collect` | 每 2 小时 | 拉取素材，失败退避重试 |
| `fetch_stats` | 每日 21:00 | 刷新已发布数据（仅公开可得部分） |
| `digest` | 每周一 09:00 | 生成复盘摘要与提示词建议 |
| `backup` | 每日 03:00 | 复制 SQLite 到备份目录，保留 7 份 |

调度器在 `main.rs` 注册，启动前加单实例锁（避免双击开两个进程同时写库）。

**任务状态机**：`queued → running → success/failed`，失败最多重试 3 次，指数退避 30s / 2min / 8min，超限置 `failed` 并在任务中心提示，不静默吞掉。

---

## 9. 错误处理与安全

### 9.1 错误处理

- 所有 command 返回 `Result<T, String>`，错误文案中文、可直接展示
- 所有后台任务写 `task_run`，前端任务中心读这张表，不做单独的日志界面
- LLM 调用：连接超时 10s、总请求超时 300s（本地 30B 模型冷启动慢，120s 不够）；5xx 与超时重试 2 次，4xx 直接失败不重试
- 流式输出：边生成边渲染，用户可中途取消，避免"卡住不知道在干嘛"

### 9.2 成本闸门

单篇 token 上限、单日调用上限写进配置，超限直接拒绝并提示。防止提示词写错导致一夜烧光额度。

### 9.3 安全与合规

- **权限最小化**：`capabilities/default.json` 只放实际用到的插件权限

```json
{
  "$schema": "../gen/schemas/desktop-schema.json",
  "identifier": "default",
  "description": "Capability for the main window",
  "windows": [
    "main"
  ],
  "permissions": [
    "core:default",
    "opener:default",
    "dialog:default",
    "updater:default"
  ]
}
```

> **实现注记（2026-12-10）**：`fs:allow-appdata-write` 已从 capabilities 中移除。
> 它给 webview 了对应用自身数据目录的**递归删除**权（`$APPDATA/*` 恰好匹配
> `app_data_dir()` 一级），而 S0–S1 没有任何代码需要 fs 插件。
> 将来真要用 fs（S3 导入草稿 / S5 导出清单 / S9 备份），scope 必须收窄到
> 具体子目录，**绝不能包含数据目录本身**。
>
> **与原始输入文档的偏差（记录于此，原始文档不改）**：根目录
> `个人IP内容闭环系统·桌面端技术方案（Tauri 2 + Vue 3）.md` 第 379 行的
> capabilities 示例仍写着 `"permissions": ["core:default", "dialog:default",
> "fs:allow-appdata-write", "http:default"]`，且带 `http:default`。
> 该文件是**用户原始输入**，按约定不修改；实现以本节及
> `src-tauri/capabilities/default.json` 为准：`fs:allow-appdata-write` 已删，
> `http:default` 也从未落地（无 `tauri-plugin-http` 依赖）。

- **密钥不落明文**：API Key 存系统钥匙串（keyring crate），配置文件只留引用，前端永远拿不到密钥明文
- **采集自律**：遵守 robots.txt，单域名并发 1、间隔 ≥2s、总时长上限、可随时一键停用；不做登录态抓取
- **数据自持**：数据库与备份都在本机用户目录，一键导出与恢复；卸载前提示备份
- **内容合规**：生成后必过禁用词与敏感词检查，命中即拦在 `draft`，不依赖平台事后审核

---

## 10. 测试策略

| 层 | 方法 |
|---|---|
| Rust 领域层 | **TDD**：提示词组装、IP 消歧、质检四项+fifth、fingerprint 去重、hot_score 打分、相似度、digest 统计、评论解析、平台改写模板 |
| Rust 命令层 | 集成测试，临时文件 SQLite + r2d2 |
| 前端 | vitest：api 层封装、store 逻辑、质检展示组件 |
| 端到端 | 每个切片一条可复现手工验收路径 |

---

## 11. 交付节奏

垂直切片顺序交付，一次交付 V0.3 全量。每个切片端到端可跑可验收，**切片跑通才开下一个**，最后统一回归。

| 切片 | 内容 | 验收 |
|---|---|---|
| S0 | 地基：脚手架 + DB + 迁移 + IPC 骨架 + 设置页 | 重启不丢数据 |
| S1 | 人设配置 + 提示词实时预览 | 改人设即时看到提示词全文变化 |
| S2 | 素材录入 + RSS 采集 + 去重 + 打分 | 同一 RSS 重复采集不产生重复行 |
| S3 | 生成 + 流式 + 质检 | 能产出一篇达标文并保存，含禁用词拦截 |
| S4 | 平台改写 + 导出 MD + 剪贴板 | 一稿四版，导出可直接发布 |
| S5 | 发布回填 + 状态流转 | draft→approved→published 全链路 |
| S6 | 评论导入 + 公开页抓取 + LLM 打标 | 评论带三组标签入库 |
| S7 | 复盘摘要 + 提示词版本 + 切换 | **反馈指令实际改变下一批文章写法**，可回滚 |
| S8 | 数据看板 | 平台对比与趋势图正确 |
| S9 | 备份恢复 + 调度 + 更新器 | 备份可恢复；定时任务按频率跑 |

---

## 12. 验收标准（对应技术方案）

| 版本 | 验收标准 |
|---|---|
| V0.1 | 能完整产出一篇可发布的文章并保存，重启不丢数据 |
| V0.2 | 一周内能不动代码跑完"采集 → 生成 → 发布 → 回填"一轮 |
| V0.3 | 反馈指令能实际改变下一批文章的写法，且可回滚到旧版本 |

---

## 13. 风险与应对

| 风险 | 影响 | 应对 |
|---|---|---|
| 平台风控封号 | 账号资产损失 | 不做自动发帖，不做登录态抓取，采集限速可停 |
| 提示词退步 | 内容质量下滑 | 提示词版本化，随时回滚，每篇留 `prompt_id` |
| 本地库损坏 | 全部内容资产丢失 | WAL + 每日自动备份 + 一键导出 |
| 模型输出漂移 | 风格不一致 | 固定 temperature 与结构模板，质检拦截字数与结构异常 |
| 模型「个人IP」歧义 | 生成内容跑偏 | 提示词消歧 + 质检跑偏检测 + 红条提示 |
| 本地大模型冷启动慢 | 首次生成等待长 | 流式 + 进度事件 + 300s 超时 + 失败退避重试 |
| Rust 学习成本 | 进度拖延 | 一期只写命令层与 DB 封装，采集和 LLM 用成熟 crate |

---

## 14. 后续扩展（不在一期）

素材向量检索（同主题复用与查重）、多 IP 并行、自动生成封面图、复盘结果反向写入选题库加权模型、业务方案的关键词排名优化 / 粉丝画像 / 矩阵号 / 变现对接 / AI 自动回复评论。

---

## 15. 使用的本地 Skill

| Skill | 用途 |
|---|---|
| `superpowers:brainstorming` | 需求澄清与设计（本文件的前置） |
| `superpowers:writing-plans` | 生成逐切片实施计划（下一步） |
| `superpowers:test-driven-development` | Rust 领域层测试先行 |
| `superpowers:verification-before-completion` | 每个切片交付前验证 |
| `agent-skills:frontend-ui-engineering` | Vue 3 + Naive UI 页面实现 |
| `dataviz` | 看板图表规范（色板、零基线、标注） |
| `writing-human-voice` | 提示词工程中的「人味」规则注入 |
| `writing-title-hook` | 标题钩子模板注入，支撑业务方案「开头模板 / 标题模板」迭代 |
