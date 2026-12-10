# W1 代码质量审查 · 修复单

代码质量审查提出 3 项必改 + 若干建议。控制器已逐条裁决，**全部采纳**。请在同一分支 `feature/s0-foundation` 上执行。

## 必改项

### 必改 1：`001_init.sql` 补 CHECK 约束与 NOT NULL

SQLite 不支持事后 `ALTER TABLE ADD CONSTRAINT`，加 CHECK 只能整表重建。001 现在是「全量表结构」的唯一定义，此刻补最便宜。

改动：

```sql
-- article
status        TEXT NOT NULL DEFAULT 'draft' CHECK (status IN ('draft','approved','published','archived')),

-- publish_record
platform     TEXT NOT NULL CHECK (platform IN ('wechat','xiaohongshu','zhihu','toutiao')),

-- comment
sentiment  TEXT CHECK (sentiment IN ('positive','neutral','negative','question')),
intent     TEXT CHECK (intent IN ('求更新','质疑','纠错','催更','无')),
topic      TEXT CHECK (topic IN ('选题','深度','观点','干货','标题')),

-- task_run
status     TEXT NOT NULL CHECK (status IN ('queued','running','success','failed')),

-- source_config
kind       TEXT NOT NULL CHECK (kind IN ('rss','comment_page')),
enabled    INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),

-- prompt_version
is_active  INTEGER NOT NULL DEFAULT 0 CHECK (is_active IN (0,1)),
```

注意：`comment` 的三个标签列允许 NULL（未打标的评论），SQLite 的 CHECK 在值为 NULL 时视为通过，符合预期。

### 必改 2：`material.fingerprint` 唯一性作用域改为按 IP

**问题**：`material.ip_id NOT NULL` 表示素材归属某个 IP，但 `fingerprint` 是全局唯一。第二个 IP 复用同一个 RSS 源时必然撞唯一索引；同时指纹计算规格 `sha256(title + source)` 里 `source` 存的是 `'rss'/'manual'/'api'` 这种 kind 而非具体源，两个不同 RSS 源的同名标题会碰撞，造成**假去重、真实条目被静默丢弃**。

**裁决**：素材按 IP 归属，唯一性作用域为 `(ip_id, fingerprint)`。

改动：

```sql
-- material
fingerprint TEXT,
...
CREATE UNIQUE INDEX idx_material_ip_fp ON material(ip_id, fingerprint);
```

同时**把指纹计算规格写进设计文档与本计划**（S2 实现时必须照此实现）：

```
fingerprint = sha256( source_id || '\x1f' || (url ?? '') || '\x1f' || title )
```

- `source_id` 为 NULL（手动录入）时该段按空串处理
- 同一 IP 下同一来源的同一 URL 只入库一次
- 不同来源的同名标题不会碰撞
- 手动录入的同名不同内容仍会碰撞——手动录入时前端应允许用户显式补充 url 或后缀来区分（由 S2 决定）

### 必改 3：补齐缺失的唯一约束与索引

```sql
-- feedback_digest：同 IP 同周期只应有一条，重跑 digest 应覆盖而非追加
CREATE UNIQUE INDEX idx_digest_ip_period ON feedback_digest(ip_id, period);

-- publish_record：一篇文章在同一平台只应有一条发布记录，防止数据重复累加
CREATE UNIQUE INDEX idx_publish_article_platform ON publish_record(article_id, platform);

-- comment：同一发布记录下重复内容只入库一次，防止重复导入产生重复评论
CREATE UNIQUE INDEX idx_comment_record_content ON comment(record_id, content);
```

同时调整已有索引：

```sql
-- 原 idx_material_category(category) 改为带 ip_id 前缀，对应「按 ip + 分类筛选」
CREATE INDEX idx_material_ip_category ON material(ip_id, category);

-- 看板 S8 需要「按平台 + 时间段」统计，补索引
CREATE INDEX idx_publish_platform_time ON publish_record(platform, published_at);
```

**注意**：`idx_digest_ip_period` 原名与新名冲突，请把原 `CREATE INDEX idx_digest_ip_period ON feedback_digest(ip_id, period);` **删除**，只保留唯一索引。

## 一并处理的建议项

1. `index.html`：`<title>` 改为 `个人IP内容闭环系统`，`<html lang="en">` 改为 `<html lang="zh-CN">`。
2. `src-tauri/Cargo.toml`：加 `rust-version = "1.85"`（edition 2024 的最低要求）。
3. `001_init.sql` 首行 `PRAGMA foreign_keys = ON;` 保留（用 sqlite3 CLI 单独执行迁移时它是生效的），但补一行注释说明：运行时该 pragma 由 `infra/db.rs` 的连接级 `configure()` 负责，事务内的 pragma 是空操作。
4. 设计文档 `docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md`：
   - 把 `material.source_id` 的 `TEXT` 改为 `INTEGER REFERENCES source_config(id)`（若尚未改）
   - 把指纹规格从 `sha256(title + 来源)` 改为上面必改 2 的完整公式
   - 修正表数量表述：9 张业务表 + `schema_version` = 10 张（`sqlite_master` 里另有 AUTOINCREMENT 自动建的 `sqlite_sequence`，共 11 个 table，但业务表只有 9 张）
   - 补充枚举列的取值清单（与 CHECK 约束一致）
5. 本计划文档 `docs/superpowers/plans/2026-12-10-s0-foundation.md`：
   - 同步 001 的 SQL 文本（CHECK 约束、唯一索引、指纹公式）
   - 勾掉 Task 1 与 Task 2 的所有 `- [ ]` 复选框
   - 修正文档内部不一致的表数量表述
6. 提交信息里的表数量措辞改准确（本次新提交用「10 张表（9 业务表 + 迁移版本表）」）。**不要 rewrite 已推送的历史提交**，用新提交修正即可。

## 计划层面的修正（下一个任务要用，请更新计划文档）

代码质量审查发现两个计划缺陷，**必须在写 `infra/db.rs` 之前定方案**，请把以下内容更新进 `docs/superpowers/plans/2026-12-10-s0-foundation.md` 的 Task 3：

### 计划缺陷 A：并发首启会让应用启动失败

`migrate()` 目前是「SELECT 已应用版本 → 执行 → INSERT schema_version」，全程无写锁。两个进程同时首次启动（用户双击两次、更新后重启窗口）会同时读到空版本表并同时 `CREATE TABLE`，后者报 `table ip_profile already exists`，应用起不来。

**修正**：迁移改用 `BEGIN IMMEDIATE` 立即取写锁，版本记录用 `INSERT OR IGNORE` 幂等写入。`rusqlite` 中可用 `conn.unchecked_transaction()` 配合先执行 `BEGIN IMMEDIATE`，或用 `conn.execute_batch("BEGIN IMMEDIATE")` 手动管理。

另外：`src-tauri/Cargo.toml` 需加 `tauri-plugin-single-instance` 依赖（技术方案「调度与并发」一节要求单实例锁，避免双击开两个进程同时写库），在 `lib.rs` 的 `setup` 之前 `.plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| { let _ = app.get_webview_window("main").map(|w| { let _ = w.set_focus(); }); }))`。这条在 Task 7 装配时落地，但依赖现在就可以加。

### 计划缺陷 B：`schema_version` DDL 双份维护

`001_init.sql` 里有一份 `CREATE TABLE IF NOT EXISTS schema_version`，`infra/db.rs::migrate()` 里还要先建一份（因为必须先查版本号，存在鸡生蛋问题）。两份必须逐字一致，否则结构漂移且不会报错。

**修正**：在 `infra/db.rs` 加一个单元测试，读取 `migrations/001_init.sql`，抽出其中 `schema_version` 的 CREATE 语句，与 `db.rs` 内联的那份做归一化空白后的字符串比较，不一致就 fail。这比靠人记靠得住。

## 验证要求

改完后必须实际跑：

```bash
# 1. 迁移脚本可执行，且约束真的生效
sqlite3 :memory: ".read src-tauri/migrations/001_init.sql"
#    然后建临时表插入非法值，应被 CHECK 拒绝：
#    INSERT INTO task_run (job, status) VALUES ('x','Bogus');  -- 应报错

# 2. 唯一约束生效
#    同 ip_id 同 fingerprint 重复插入 → 应报错
#    不同 ip_id 同 fingerprint → 应成功

# 3. 编译通过
cargo check --manifest-path src-tauri/Cargo.toml --message-format short
```

**不要只靠肉眼看 SQL，要实际验证每条 CHECK 与唯一约束都生效。** 用 sqlite3 CLI 或临时 Rust 测试都可以，但临时测试文件跑完要删掉。

## 提交

分两次提交：

```
fix(db): 001 补 CHECK 约束、唯一索引与按 IP 指纹作用域
docs: 同步 schema 指纹规格与表数量表述
```

## 报告

- **Status:** DONE | DONE_WITH_CONCERNS | BLOCKED | NEEDS_CONTEXT
- 每条必改项的落地情况
- 验证命令与实际输出
- 文件清单
- 遗留疑虑
