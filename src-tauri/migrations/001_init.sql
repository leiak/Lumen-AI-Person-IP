-- 001_init.sql · 个人IP内容闭环系统 全量表结构
-- 建表顺序：被引用方先建（source_config → material，prompt_version → article）
--
-- 注意：`PRAGMA foreign_keys = ON` 保留，但运行时真正生效的是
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
-- 即：source_id 与 url 的 NULL 一律按空串处理。Rust 侧写法：
--   let sid = source_id.map(|v| v.to_string()).unwrap_or_default();  // Option<i64> 先转字符串
--   let u   = url.as_deref().unwrap_or_default();                     // Option<&str> 直接用
-- 注意：source_id 是 Option<i64>，直接写 source_id.unwrap_or_default() 会得到 "0"
-- 而非空串，与上表不符；也不要把 Option 直接交给 format!——
-- format!("{:?}", opt) 会得到 "None"，而 format!("{}", opt) 根本编译不过
-- （Option 未实现 Display）；更不要让 None 参与 + 拼接（会得到 None）。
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
