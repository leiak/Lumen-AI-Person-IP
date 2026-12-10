-- 001_init.sql · 个人IP内容闭环系统 全量表结构
-- 建表顺序：被引用方先建（source_config → material，prompt_version → article）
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
  kind       TEXT NOT NULL,
  name       TEXT NOT NULL,
  url        TEXT NOT NULL,
  category   TEXT,
  weight     REAL DEFAULT 1.0,
  enabled    INTEGER DEFAULT 1,
  created_at TEXT DEFAULT (datetime('now','localtime'))
);

CREATE TABLE prompt_version (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id      INTEGER NOT NULL REFERENCES ip_profile(id),
  version    TEXT NOT NULL,
  body       TEXT NOT NULL,
  spec       TEXT,
  is_active  INTEGER DEFAULT 0,
  created_at TEXT DEFAULT (datetime('now','localtime'))
);
CREATE INDEX idx_prompt_ip ON prompt_version(ip_id);

CREATE TABLE material (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id       INTEGER NOT NULL REFERENCES ip_profile(id),
  source      TEXT NOT NULL,
  source_id   INTEGER REFERENCES source_config(id),
  url         TEXT,
  title       TEXT NOT NULL,
  summary     TEXT,
  content     TEXT,
  category    TEXT,
  hot_score   REAL DEFAULT 0,
  used_count  INTEGER DEFAULT 0,
  fingerprint TEXT UNIQUE,
  created_at  TEXT DEFAULT (datetime('now','localtime'))
);
CREATE INDEX idx_material_ip_hot ON material(ip_id, hot_score DESC);
CREATE INDEX idx_material_category ON material(category);

CREATE TABLE article (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  ip_id         INTEGER NOT NULL REFERENCES ip_profile(id),
  material_id   INTEGER REFERENCES material(id),
  prompt_id     INTEGER REFERENCES prompt_version(id),
  title         TEXT NOT NULL,
  content_md    TEXT NOT NULL,
  variants      TEXT,
  status        TEXT DEFAULT 'draft',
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
  platform     TEXT NOT NULL,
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
CREATE INDEX idx_publish_article ON publish_record(article_id);

CREATE TABLE comment (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  record_id  INTEGER NOT NULL REFERENCES publish_record(id),
  content    TEXT NOT NULL,
  sentiment  TEXT,
  intent     TEXT,
  topic      TEXT,
  created_at TEXT DEFAULT (datetime('now','localtime'))
);
CREATE INDEX idx_comment_record ON comment(record_id);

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
CREATE INDEX idx_digest_ip_period ON feedback_digest(ip_id, period);

CREATE TABLE task_run (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  job        TEXT NOT NULL,
  status     TEXT NOT NULL,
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
