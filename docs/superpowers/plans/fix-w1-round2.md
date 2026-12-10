# W1 复审 · 第二轮修复单

复审结论：W1 已 Approved（3 项必改均实测落地，并发修复经 160 次压测验证有效）。本轮处理复审新提的 **N1（Important）** 与若干跟踪项。

**注意：本轮改完 `001_init.sql` 就是最终版，后续切片只能通过新增 `002_*.sql` 迁移，不能再改 001。** 所以现在把约束定对。

---

## N1（必改）：评论唯一约束会误杀不同用户的相同评论

**问题**：`comment` 表没有任何来源侧标识列，内容成了唯一判据。`UNIQUE(record_id, content)` 会把「求更新」「收藏了」「已马住」这类高频通用文案的不同用户评论判为同一条，静默丢弃。而 `intent` 枚举里就有 `'求更新'`，说明这正是高频项。且把整段正文塞进唯一索引，索引体积随正文增长。

**裁决**：引入来源侧标识列 `external_id`（平台侧评论 id），按它去重；手动录入（无平台 id）的内容去重改用**部分唯一索引**，只在 `external_id IS NULL` 时生效——这样平台抓来的同文案不同用户评论不受影响，手动重复导入仍能被拦住。

### 改动 1：`comment` 表加列

```sql
CREATE TABLE comment (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  record_id  INTEGER NOT NULL REFERENCES publish_record(id),
  external_id TEXT,                 -- 平台侧评论 id；手动录入为 NULL
  content    TEXT NOT NULL,
  sentiment  TEXT CHECK (sentiment IN ('positive','neutral','negative','question')),
  intent     TEXT CHECK (intent IN ('求更新','质疑','纠错','催更','无')),
  topic      TEXT CHECK (topic IN ('选题','深度','观点','干货','标题')),
  created_at TEXT DEFAULT (datetime('now','localtime'))
);
```

### 改动 2：替换索引

删掉 `CREATE UNIQUE INDEX idx_comment_record_content ON comment(record_id, content);`，改为两条：

```sql
-- 平台抓取的评论：按平台评论 id 去重，同文案不同用户互不影响
CREATE UNIQUE INDEX idx_comment_record_external ON comment(record_id, external_id);
-- 手动录入的评论（无平台 id）：同记录下同内容只留一条
CREATE UNIQUE INDEX idx_comment_manual_dup ON comment(record_id, content) WHERE external_id IS NULL;
```

> SQLite 支持部分索引（`WHERE` 子句），bundled SQLite 版本足够（≥ 3.8.0）。

---

## N2：删掉两个冗余索引

`idx_publish_article(article_id)` 是 `idx_publish_article_platform(article_id, platform)` 的严格前缀；`idx_comment_record(record_id)` 是 `idx_comment_record_external(record_id, external_id)` 的严格前缀。功能无碍，但每次写入多维护一棵 B-tree。

**删掉这两条**：

```sql
CREATE INDEX idx_publish_article ON publish_record(article_id);   -- 删除
CREATE INDEX idx_comment_record ON comment(record_id);            -- 删除
```

改完后 `publish_record` 与 `comment` 各只留：唯一索引 + `idx_publish_platform_time(platform, published_at)`。

---

## N5：`material.source` 漏加 CHECK

其余枚举列都补了 CHECK，唯独 `material.source` 没补。补上：

```sql
source      TEXT NOT NULL CHECK (source IN ('rss','manual','api')),
```

---

## N4：指纹公式的 NULL 语义必须写死

文档写「`source_id` 为 NULL 时该段按空串处理」，但 Rust 里若直接用 `Option` 的 `format!` 或让 `None` 参与拼接，**整个 fingerprint 会变成 NULL**——而 SQLite 唯一索引遇 NULL 互不相等，去重会**静默失效**。

在 `001_init.sql` 的指纹注释、`docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md`、以及 `docs/superpowers/plans/2026-12-10-s0-foundation.md` 三处，统一写明：

```
fingerprint = sha256( source_id || '\x1f' || (url ?? '') || '\x1f' || title )
```

具体样例：

| source_id | url | title | fingerprint 输入 |
|---|---|---|---|
| 12 | `https://a.com/p` | `标题` | `"12\x1fhttps://a.com/p\x1f标题"` |
| NULL | `https://a.com/p` | `标题` | `"\x1fhttps://a.com/p\x1f标题"` |
| NULL | NULL | `标题` | `"\x1f\x1f标题"` |

**Rust 侧实现要求**：用 `source_id.unwrap_or_default()`、`url.as_deref().unwrap_or_default()` 取值，**不要**直接把 `Option` 交给 `format!`（那会得到 `"None"`）或让 `None` 参与 `+` 拼接（那会得到 `None`）。S2 实现时按此写。

---

## N3：唯一约束要求后续切片改用 upsert（写进计划）

`material(ip_id, fingerprint)`、`publish_record(article_id, platform)`、`feedback_digest(ip_id, period)` 现在都会在重复写入时抛 UNIQUE 错误。后续切片必须用 upsert，否则撞约束：

| 表 | 重复写入时的正确做法 |
|---|---|
| `material` | `INSERT ... ON CONFLICT(ip_id, fingerprint) DO UPDATE SET hot_score=excluded.hot_score, content=excluded.content`（采集到更新素材时刷新内容与热度，不新增行） |
| `publish_record` | `INSERT ... ON CONFLICT(article_id, platform) DO UPDATE SET views=excluded.views, likes=excluded.likes, ...`（数据回填是更新，不是追加，避免数值重复累加） |
| `feedback_digest` | `INSERT ... ON CONFLICT(ip_id, period) DO UPDATE SET summary=excluded.summary, directives=excluded.directives`（同周期重跑 digest 是覆盖） |
| `comment` | 平台来源按 `external_id` upsert；手动来源按部分索引处理，插入前先查重 |

把上面这张表写进 `docs/superpowers/plans/2026-12-10-person-ip-content-closed-loop.md` 的「全局约定」一节，以及 `docs/superpowers/plans/2026-12-10-s0-foundation.md` 的 Task 3 附近（后续切片会照它实现）。

---

## N11：models.rs 的 Default 会撞 CHECK（写进计划 Task 6）

`Article` / `PublishRecord` / `TaskRun` / `SourceConfig` 若 `#[derive(Default)]`，则 `status` 默认是空串 `""`、`platform` 默认是空串——而 CHECK 不接受空串。命令层用 `..Default::default()` 组装实体入库会抛一条难懂的 CHECK 错误。

在 `docs/superpowers/plans/2026-12-10-s0-foundation.md` 的 Task 6 代码里，把这几个字段的默认值改对：

```rust
// Article
pub struct Article {
    ...
    pub status: String,   // 默认 "draft"
    ...
}
impl Default for Article {
    fn default() -> Self {
        Self { status: "draft".to_string(), ..fields::default() }
    }
}
```

更简单的做法：为 `status` / `platform` / `kind` 这三个字段实现各自的默认值。**Task 6 的实施代理需要知道这一点，请在计划里写清楚，并给出每个类型的默认字段值对照表：**

| 类型 | 字段 | 默认值 |
|---|---|---|
| `Article` | `status` | `"draft"` |
| `PublishRecord` | `platform` | `"wechat"` |
| `TaskRun` | `status` | `"queued"` |
| `SourceConfig` | `kind` | `"rss"` |
| `SourceConfig` | `enabled` | `true` |
| `PromptVersion` | `is_active` | `false` |

---

## N6：Task 2 Step 1 复选框漏勾

`docs/superpowers/plans/2026-12-10-s0-foundation.md` 中 Task 2 的 `Step 1: 写迁移文件` 仍是 `- [ ]`，同 Task 的 Step 2 已勾。勾上。

---

## N7 / N8 / N9 / N10：文档漂移收尾

1. **N7**：`93c5510` / `a0291e6` 两个提交标题不含表数量，修复单第 6 条要求新提交用「10 张表（9 业务表 + 迁移版本表）」。**本轮的提交标题请用准确措辞**，例如 `fix(db): 评论去重改用 external_id 并补 material.source 约束（10 张表：9 业务 + 迁移版本）`。历史提交不 rewrite。

2. **N8**：设计文档 `docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md` 的 schema 块仍保留 `PRAGMA journal_mode = WAL;`，而 001 里已正确省略（该 pragma 事务内无效，由 `infra/db.rs` 的 `configure()` 负责）。在设计文档该行旁加注释说明，并写明「001 迁移文件不含此行」。

3. **N9**：设计文档需在素材去重相关处写明：「同一 RSS 重复采集不产生重复行」**只在单个 IP 内成立**；多 IP 场景下同一篇文章会在每个 IP 下各存一份（`source_config` 是全局表，指纹不含 ip_id，唯一索引按 ip_id 分组）。这是有意的裁决，S2 开发者不得按全局去重理解。

4. **N10**：仓库根目录的原始技术方案 `个人IP内容闭环系统·桌面端技术方案（Tauri 2 + Vue 3）.md` 第 107 行仍写 `fingerprint TEXT UNIQUE, -- 标题+来源哈希，天然去重`，与现行 `(ip_id, fingerprint)` 冲突。在该文件顶部加一行注明：「本文档为原始方案稿，数据模型以 `docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md` 为准」。**不要重写原方案正文**——它是用户提供的输入文档，只加标注。

---

## 验证要求

改完后必须实跑，不要只靠看：

```bash
# 1. 迁移可执行
sqlite3 :memory: ".read src-tauri/migrations/001_init.sql"

# 2. 评论去重新语义（关键，必须逐条验证）
#    a) 平台来源：同 record_id、同 external_id → 应被拒
#    b) 平台来源：同 record_id、不同 external_id、相同 content → 应成功（这是 N1 的核心修复）
#    c) 平台来源：同 record_id、不同 external_id、不同 content → 应成功
#    d) 手动来源（external_id 为 NULL）：同 record_id、相同 content 两次 → 应被拒
#    e) 手动来源（external_id 为 NULL）：同 record_id、不同 content → 应成功
#    f) external_id 为 NULL 的多行 → 应能共存（NULL 在唯一索引中互不相等）

# 3. material.source 的 CHECK 生效
#    INSERT 非法 source 值 → 应报错

# 4. 冗余索引确已删除
#    查 sqlite_master 的 index 清单，确认无 idx_publish_article / idx_comment_record

# 5. 编译通过
cargo check --manifest-path src-tauri/Cargo.toml --message-format short
```

用 sqlite3 CLI 或临时 Rust 测试都行，**临时测试文件跑完必须删掉**。

## 提交

分两次提交：

```
fix(db): 评论去重改用 external_id、补 material.source 约束、删冗余索引
docs: 同步 upsert 约定、指纹 NULL 语义与去重作用域说明
```

## 报告

- **Status:** DONE | DONE_WITH_CONCERNS | BLOCKED | NEEDS_CONTEXT
- 逐条落地情况
- 验证命令与实际输出（尤其评论去重的 a–f 六个场景）
- 文件清单
- 遗留疑虑
