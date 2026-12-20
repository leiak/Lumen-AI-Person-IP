use crate::infra::db::{brief_db_error, DbConn, DbPool};
use crate::models::{Article, PlatformVariant};
use rusqlite::params;

const COLUMNS: &str = "id, ip_id, material_id, prompt_id, title, content_md, variants, \
                       status, quality_note, content_words, sim_score, created_at, updated_at";

/// 列表默认条数。
pub const DEFAULT_LIMIT: i64 = 100;

/// 列表条数上限。
pub const MAX_LIMIT: i64 = 1000;

/// 文章状态：草稿。
pub const STATUS_DRAFT: &str = "draft";
/// 文章状态：已批准（用户说「可以发了」）。
pub const STATUS_APPROVED: &str = "approved";
/// 文章状态：已发布（人已经发出去了）。
pub const STATUS_PUBLISHED: &str = "published";
/// 文章状态：已归档。
pub const STATUS_ARCHIVED: &str = "archived";

/// 文章状态的**中文名**（用户可见文案用）。
///
/// **为什么状态值是英文的、文案却是中文的**：库里存的是机器值
/// （`draft` / `approved` / `published` / `archived`），
/// 用户看到的是中文。两边对不上时用户会以为程序坏了。
///
/// **兜底把原值带上**（`未知状态（xxx）`）：只回一句「未知状态」的话，
/// 用户既不知道出了什么事、也没法把它报给我们——
/// 那正是这个函数要避免的「以为程序坏了」。
pub fn status_label(status: &str) -> String {
    match status {
        STATUS_DRAFT => "草稿".to_string(),
        STATUS_APPROVED => "已批准".to_string(),
        STATUS_PUBLISHED => "已发布".to_string(),
        STATUS_ARCHIVED => "已归档".to_string(),
        other => format!("未知状态（{other}）"),
    }
}

/// 把传入的 limit 夹到 `[1, MAX_LIMIT]`；`None` 用默认条数。
fn effective_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// 写入一篇文章，返回**落库后**的那份。
///
/// **`sim_score` 必须显式列出**：该列的默认值是 `0`，省略它会存成 `0.0`——
/// 读回来就成了「比过且相似度为 0」，与「没比过」混为一谈。
/// 护栏见 `insert_writes_sim_score_explicitly`。
///
/// **不列 `created_at` / `updated_at`**：两列由数据库默认值填充，
/// 显式写空串会覆盖掉 `datetime('now','localtime')`。
pub fn insert(conn: &DbConn, a: &Article) -> Result<Article, String> {
    if a.title.trim().is_empty() {
        return Err("文章标题不能为空".to_string());
    }
    conn.execute(
        "INSERT INTO article (ip_id, material_id, prompt_id, title, content_md, variants,
                              status, quality_note, content_words, sim_score)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            a.ip_id,
            a.material_id,
            a.prompt_id,
            a.title.trim(),
            a.content_md,
            a.variants,
            a.status,
            a.quality_note,
            a.content_words,
            a.sim_score,
        ],
    )
    .map_err(|e| format!("写入文章失败: {}", brief_db_error(&e)))?;
    let id = conn.last_insert_rowid();
    get(conn, id)
}

/// 读一篇文章。
pub fn get(conn: &DbConn, id: i64) -> Result<Article, String> {
    let sql = format!("SELECT {COLUMNS} FROM article WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备文章查询失败: {}", brief_db_error(&e)))?;
    let row = stmt
        .query_row(params![id], row_to_article)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "文章不存在".to_string(),
            other => format!("读取文章失败: {}", brief_db_error(&other)),
        })?;
    Ok(row)
}

/// 列出某人设的文章。
///
/// `status` 为 `None` 表示不限状态。排序：id 降序（新的在前）。
pub fn list(
    conn: &DbConn,
    ip_id: i64,
    status: Option<&str>,
    limit: Option<i64>,
) -> Result<Vec<Article>, String> {
    let limit = effective_limit(limit);
    let sql = format!(
        "SELECT {COLUMNS} FROM article \
         WHERE ip_id = ?1 AND (?2 IS NULL OR status = ?2) \
         ORDER BY id DESC LIMIT ?3"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("准备文章列表查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![ip_id, status, limit], row_to_article)
        .map_err(|e| format!("查询文章列表失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取文章出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 更新一篇草稿的标题、正文与质检报告。
///
/// **`updated_at` 必须显式写**：它是「最后修改时间」，
/// 省掉它的话文章改了也看不出改过。
///
/// **不碰 `status`**：升 `approved` 是 S5 的事，草稿保存不该顺手改状态。
///
/// **`sim_score` 与 `quality_note` 一起写**：相似度有**两份**数据——
/// `sim_score` 列与 `quality_note` 里那份质检报告 JSON。
/// 两份**必须同源、同一次计算**：只写 JSON 不写列，
/// 界面读 JSON 显示「最高 25%」、而将来查重/排行读列拿到 80%，
/// 同一篇文章两套口径。
/// `None` 写 NULL（「没比过」，与 `Article.sim_score` 的 `Option` 语义一致；
/// 该列 `sim_score REAL DEFAULT 0` 允许 NULL）。
pub fn update_draft(
    conn: &DbConn,
    id: i64,
    title: &str,
    content_md: &str,
    content_words: i64,
    quality_note: Option<&str>,
    sim_score: Option<f64>,
) -> Result<Article, String> {
    if title.trim().is_empty() {
        return Err("文章标题不能为空".to_string());
    }
    let n = conn
        .execute(
            "UPDATE article SET title = ?2, content_md = ?3, content_words = ?4,
             quality_note = ?5, sim_score = ?6, updated_at = datetime('now','localtime')
             WHERE id = ?1",
            params![id, title.trim(), content_md, content_words, quality_note, sim_score],
        )
        .map_err(|e| format!("更新文章失败: {}", brief_db_error(&e)))?;
    if n == 0 {
        return Err("文章不存在，可能已被删除".to_string());
    }
    get(conn, id)
}

/// 读一篇文章当前的状态。
///
/// **「查无此行」与「数据库真出错」是两回事**：
/// 前者说明文章不存在，后者是故障。两者报同一句「文章不存在」
/// 是**对用户说假话**——真出错了，用户会以为文章被删了，
/// 而真正的错误被丢掉。
///
/// **`Ok(None)` = 文章不存在**；`Err` = 数据库真出错。
///
/// **`pub(crate)` 是给 `domain::publish_record` 用的**：
/// 回填发布数据时它也要读文章的状态——
/// **article 表的 SQL 留在这一层**，别处不自己写一遍
/// （自己写的那份迟早会把「查无此行」与「真出错」混成一句）。
pub(crate) fn read_status(
    conn: &rusqlite::Connection,
    article_id: i64,
) -> Result<Option<String>, String> {
    match conn.query_row(
        "SELECT status FROM article WHERE id = ?1",
        params![article_id],
        |r| r.get(0),
    ) {
        Ok(s) => Ok(Some(s)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(format!("读取文章状态失败: {}", brief_db_error(&e))),
    }
}

/// **批准**一篇文章（`draft → approved`）。
///
/// **只进不退**：已经是「已批准」的再批准一次是**幂等**的
/// （界面上那个按钮可能连点两下，报错反而吓人）；
/// 已经是「已发布」的**拒绝**——把它退回「已批准」等于让用户
/// 以为这篇还能改，而它已经发出去了。
///
/// **`updated_at` 必须显式写**：状态变了，文章也就变了。
///
/// **「文章不存在」与「数据库出错」报的是两句不同的话**：
/// 前者说「文章不存在，可能已被删除」，后者说「读取文章状态失败: …」。
/// 混成一句就是**对用户说假话**。
pub fn approve(conn: &DbConn, article_id: i64) -> Result<Article, String> {
    let n = conn
        .execute(
            "UPDATE article SET status = 'approved', updated_at = datetime('now','localtime')
             WHERE id = ?1 AND status = 'draft'",
            params![article_id],
        )
        .map_err(|e| format!("批准文章失败: {}", brief_db_error(&e)))?;
    if n == 0 {
        // **没改到行**：要么文章不存在，要么状态不是草稿。
        match read_status(conn, article_id)? {
            // **文章不存在**。
            None => return Err("文章不存在，可能已被删除".to_string()),
            // **已经是「已批准」**：**幂等**——返回那一份，**不报错**
            // （界面上那个按钮可能连点两下，报错反而吓人）。
            Some(s) if s == STATUS_APPROVED => return get(conn, article_id),
            // **「已发布」**：倒退——把它退回「已批准」等于让用户
            // 以为这篇还能改，而它已经发出去了。
            Some(s) if s == STATUS_PUBLISHED => {
                return Err("文章已发布，不能再改状态".to_string())
            }
            // **别的状态**（比如「已归档」）：说清当前是什么。
            Some(s) => {
                return Err(format!("文章当前是「{}」，不能批准", status_label(&s)))
            }
        }
    }
    get(conn, article_id)
}

/// 把一篇文章标成「已发布」（`approved → published`）。
///
/// **只进不退**：`draft` 的文章**不能**直接标成已发布——
/// 「已发布」是「用户确认发出去了」这个事实，
/// 而「批准」才是用户说「可以发」的那一步。跳过它，
/// 「已批准」这个状态就没有意义了。
///
/// **再标一次会报错**（**不像 `approve` 那样幂等**）：
/// 已经是「已发布」的文章再标一次，报「文章已经是「已发布」」。
/// **调用方要先查状态**（Task 4 的 `upsert` 就是这么做的）。
///
/// **收 `&rusqlite::Connection` 而不是 `&DbConn`**：它要能进
/// `domain::publish_record` 的那把事务——「写发布记录」与
/// 「改文章状态」必须**同时**成功或同时失败。
/// 手里是 `&DbConn` 的地方**直接传 `conn`** 即可（解引用一次）。
pub fn mark_published(conn: &rusqlite::Connection, article_id: i64) -> Result<(), String> {
    let n = conn
        .execute(
            "UPDATE article SET status = 'published', updated_at = datetime('now','localtime')
             WHERE id = ?1 AND status = 'approved'",
            params![article_id],
        )
        .map_err(|e| format!("标记文章已发布失败: {}", brief_db_error(&e)))?;
    if n == 0 {
        // **没改到行**：要么文章不存在，要么状态不是「已批准」。
        return Err(match read_status(conn, article_id)? {
            None => "文章不存在，可能已被删除".to_string(),
            // **已经是「已发布」**：说清楚是「已经」——
            // 别写成「不能标成已发布」，那句话读起来像
            // 「已发布的文章不能标成已发布」，自相矛盾。
            Some(s) if s == STATUS_PUBLISHED => "文章已经是「已发布」".to_string(),
            Some(s) => format!("文章当前是「{}」，不能标成已发布", status_label(&s)),
        });
    }
    Ok(())
}

/// 取 `variants` 那一列的原始值。
///
/// **`Ok(None)` 有两种含义**：文章不存在（查不到行）与
/// 那一列是 NULL（文章在，但没存过版本）。
/// 两者在**「取旧列表」**这件事上可以合并，在**「读版本」**这件事上不能——
/// 所以这里把「文章不存在」原样交回给调用方去判。
fn raw_variants(
    conn: &rusqlite::Connection,
    article_id: i64,
) -> Result<Option<String>, rusqlite::Error> {
    conn.query_row(
        "SELECT variants FROM article WHERE id = ?1",
        params![article_id],
        |row| row.get(0),
    )
}

/// 读某篇文章已缓存的平台版本（**私有**：**读路径专用**。
/// `get_variants` 用它；`save_variant` 走的是 [`read_variants_for_update`]——
/// 两条路径对「文章不存在」的答案不同，理由见那里）。
///
/// **读不出来就是「没有版本」**：那一列坏掉了（坏 JSON、空串、NULL）
/// 都不该让整篇文章打不开——界面该显示「没有版本」。
///
/// **文章不存在是错误**：读一篇不存在的文章的版本是个坏请求，
/// 调用方该知道「这篇文章没了」，而不是拿到一个空列表
/// （「没有版本」与「文章没了」在界面上是两回事）。
fn read_variants(
    conn: &rusqlite::Connection,
    article_id: i64,
) -> Result<Vec<PlatformVariant>, String> {
    let raw = raw_variants(conn, article_id)
        .map_err(|e| format!("读取平台版本失败: {}", brief_db_error(&e)))?;
    Ok(crate::domain::rewrite::decode_variants(raw.as_deref()))
}

/// 读「写之前」的那一份旧版本列表（**文章不存在时按空列表处理**，
/// **坏 JSON 时报错**）。
///
/// **为什么要与 `read_variants` 分开**：两条路径对「文章不存在」的答案不同。
/// - `get_variants`（只读）：文章不存在 = **错误**
///   （「读取平台版本失败: 记录不存在」）——理由见 [`read_variants`]。
/// - `save_variant`（写）：文章不存在 = **旧列表为空**，
///   真正的结论交给后面那条 UPDATE 的影响行数来说。
///   若这一步就报错，UPDATE **根本走不到**，
///   「文章不存在，可能已被删除」这句话永远说不出口——
///   用户看到的是「读取平台版本失败: 记录不存在」，
///   与 `update_draft` 的「文章不存在，可能已被删除」**不是同一口径**。
///
/// **坏 JSON 在这里必须报错，不能当成「没有版本」**：那一列是**整列覆盖**的——
/// 旧列表读错成空列表，这一写就把**别的平台的版本无声抹掉**，
/// 而且**没有任何报错**（界面上那些版本卡片直接消失）。
/// 所以这里用**严格解码**（[`crate::domain::rewrite::decode_variants_strict`]），
/// 读路径那个容忍版（[`crate::domain::rewrite::decode_variants`]）留给 `read_variants`。
///
/// **错误文案统一用「保存平台版本失败: 」前缀**：同一个函数里两种前缀，
/// 用户看不出是哪一步挂了（读路径的「读取平台版本失败」是读路径的语义，不动）。
fn read_variants_for_update(
    conn: &rusqlite::Connection,
    article_id: i64,
) -> Result<Vec<PlatformVariant>, String> {
    match raw_variants(conn, article_id) {
        Ok(raw) => crate::domain::rewrite::decode_variants_strict(raw.as_deref())
            .map_err(|msg| format!("保存平台版本失败: {msg}")),
        // **文章不存在**：按「旧列表为空」处理，结论留给 UPDATE 的影响行数。
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(Vec::new()),
        Err(e) => Err(format!("保存平台版本失败: {}", brief_db_error(&e))),
    }
}

/// 读某篇文章已缓存的平台版本。
///
/// **只读，不需要事务**：读不写、拿不到写锁。
pub fn get_variants(conn: &DbConn, article_id: i64) -> Result<Vec<PlatformVariant>, String> {
    read_variants(conn, article_id)
}

/// **改写发起时那篇文章的快照**（用于写回前的陈旧比对）。
///
/// **为什么比 `updated_at` 靠得住**：那一列的精度是**秒**
/// （`datetime('now','localtime')`）——用户在**同一秒**里连按两次保存，
/// 两次的 `updated_at` **一模一样**，拿它比对等于没比。
/// 正文是**逐字**比对的，没有这个洞。
#[derive(Debug, Clone, PartialEq)]
pub struct ArticleSnapshot {
    /// 标题。**也要比**：平台稿的标题是从文章标题改出来的。
    pub title: String,
    /// 正文。
    pub content_md: String,
}

/// 取一篇文章的**快照**。
///
/// **两个地方用得上这份快照**：
/// - **改写发起时**（`commands/rewrite.rs`）：从**已经读到的那篇文章**里拼一份
///   （那一步**不发 SQL**——文章刚读过，不必再查一遍）；
/// - **写回之前**（[`save_variant`] 的守卫）：用本函数从**库里**取一份，
///   与发出去的那份比。
///
/// **两边的来源不一样，这是对的**：发出去的那一份是「刚才读到的那一行」，
/// 守卫取的那一份是「事务里此刻的那一行」——
/// 两者不一致，就说明用户在这几十秒里改过稿。
pub fn snapshot_of(
    conn: &rusqlite::Connection,
    article_id: i64,
) -> Result<ArticleSnapshot, String> {
    conn.query_row(
        "SELECT title, content_md FROM article WHERE id = ?1",
        params![article_id],
        |r| {
            Ok(ArticleSnapshot {
                title: r.get("title")?,
                content_md: r.get("content_md")?,
            })
        },
    )
    .map_err(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => "文章不存在，可能已被删除".to_string(),
        other => format!("读取文章快照失败: {}", brief_db_error(&other)),
    })
}

/// **存一版平台稿**。
///
/// **`expected` 是「改写发起时那篇文章的快照」**：
/// 不一致就拒绝写回——见 [`ArticleSnapshot`] 的说明。
/// 传 `None` 表示**不做陈旧比对**（直接调用的老路径）。
///
/// **把一个平台版本写进某篇文章的 `variants` 列（同平台覆盖旧版）**。
///
/// **读-改-写必须放进同一条 IMMEDIATE 事务**：
/// 这一列是「整列覆盖」——先读出旧列表、往里加一版、再整列写回去。
/// 读与写分成两条连接时，中间有一个窗口：
/// 同一篇文章的两个平台同时改写，两次都读到同一份旧列表，
/// 后写的那次把先写的那一版**整列覆盖掉**——**丢版本，且没有任何报错**。
///
/// **这不是理论上的**：平台改写是**后台任务**（一次模型调用几十秒），
/// 用户点公众号、再点知乎，两次改写并发跑，
/// 界面上有一张平台卡片永远是空的，库里也确实只剩一版。
///
/// **用 IMMEDIATE**：一上来就拿写锁，避免「先读快照、后升级写锁」
/// 撞上别的写者时冒出 `SQLITE_BUSY_SNAPSHOT`（那种错误 `busy_timeout` 等不来）。
///
/// **为什么收连接池而不是连接**：`transaction_with_behavior` 要 `&mut Connection`，
/// 而 `DbConn`（`PooledConnection`）只能 deref 到 `&Connection`、拿不到 `&mut`。
///
/// **`updated_at` 必须显式写**：版本变了，文章也就变了，
/// 省掉它的话界面上看不出这篇被改过。
///
/// **文章不存在时报「文章不存在，可能已被删除」**：与 `update_draft` 同一口径。
/// 读旧列表那一步把「文章不存在」按空列表处理，
/// 真正的结论由 UPDATE 的影响行数给出（见下面 `n == 0` 那段）。
///
/// **带 `expected` 时是守卫那一步先发现的**：那时文章已经被删了，
/// 快照读不到，于是**原样透传**「文章不存在，可能已被删除」——
/// **不加**「保存平台版本失败: 」前缀（加了就把「文章没了」说成
/// 「保存时挂了」，排查方向会被带偏）。两条路径的用户可见文案因此一致。
pub fn save_variant(
    pool: &DbPool,
    article_id: i64,
    variant: &PlatformVariant,
    expected: Option<&ArticleSnapshot>,
) -> Result<(), String> {
    // **全路径调用**：本文件里很多函数的形参就叫 `conn`，
    // 直接 `use crate::infra::db::conn` 会被形参遮蔽。
    //
    // **取连接失败也要说清是哪一步**：其余几处都带「保存平台版本」前缀，
    // 这里空着的话，用户看到的是「取数据库连接失败」，
    // 猜不出是存平台版本时挂的。
    let mut c = crate::infra::db::conn(pool)
        .map_err(|msg| format!("保存平台版本失败: {msg}"))?;
    let tx = c
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| format!("保存平台版本失败: {}", brief_db_error(&e)))?;

    // **陈旧比对**：改写依据的是**发起时**那篇的正文，
    // 这十几秒里用户若又保存了草稿，写回去的版本就是**旧正文改出来的**——
    // 用户看到的是「卡片上有一版」，内容却不是他刚改的那篇。
    // 参照 `commands/article.rs` 的 `rewrite_section`（选区陈旧比对）。
    //
    // **比对在事务里做**：读文章与写版本要在同一把锁下，
    // 否则比对完到写入之间又有一个窗口。
    if let Some(expected) = expected {
        // **比对失败不是「保存失败」**：这里出错的话，
        // 说的是「文章没了」（快照读不到）、「文章被改过了」（比对不上），
        // 或者「读取文章快照失败: …」（真·数据库出错）——
        // 加上「保存平台版本失败: 」前缀会把「文章没了」说成「保存时挂了」，
        // 排查方向会被带偏。所以**原样透传**（与 `update_draft` 同一口径）。
        let current = snapshot_of(&tx, article_id)?;
        if current != *expected {
            return Err("文章已修改，请重新发起改写".to_string());
        }
    }

    // **文章不存在时按「旧列表为空」处理**（见 `read_variants_for_update`）：
    // 这一步若直接报错，UPDATE 根本走不到，
    // 「文章不存在，可能已被删除」那句话永远说不出口。
    let mut variants = read_variants_for_update(&tx, article_id)?;
    crate::domain::rewrite::upsert(&mut variants, variant.clone());
    // **序列化失败必须是错误，不许退化成空串**：空串会被
    // `decode_variants` 当成「没有版本」——「保存失败」于是变成
    // 「已存的全部版本被无声抹掉」。
    //
    // **补上「保存平台版本」前缀**：内层文案说的是「序列化」这一步，
    // 外层说的是「保存平台版本」这一步——合成一条给用户，
    // 免得用户以为是整个保存流程挂了。
    let raw = crate::domain::rewrite::encode_variants(&variants)
        .map_err(|msg| format!("保存平台版本失败: {msg}"))?;
    let n = tx
        .execute(
            "UPDATE article SET variants = ?1, updated_at = datetime('now','localtime')
             WHERE id = ?2",
            params![raw, article_id],
        )
        .map_err(|e| format!("保存平台版本失败: {}", brief_db_error(&e)))?;
    // **影响 0 行 = 文章不存在**：报「成功」却没存进去，
    // 界面会显示一版，库里什么都没有（与 `update_draft` 同一口径）。
    //
    // **这条分支现在真的可达**：上面读旧列表时，文章不存在是按空列表处理的，
    // UPDATE 于是照常执行一次——影响 0 行，说明这篇文章真的没了。
    if n == 0 {
        return Err("文章不存在，可能已被删除".to_string());
    }
    // **出错时 `Transaction` 析构自动回滚**，不留半截状态。
    tx.commit()
        .map_err(|e| format!("保存平台版本失败: {}", brief_db_error(&e)))?;
    Ok(())
}

/// 清掉某篇文章的平台版本。
///
/// **改稿保存后必须调它**：正文变了，旧的平台版本就是过期稿，
/// 留着会让用户以为那几版还是当前这篇的。
pub fn clear_variants(conn: &DbConn, article_id: i64) -> Result<(), String> {
    conn.execute(
        "UPDATE article SET variants = NULL, updated_at = datetime('now','localtime')
         WHERE id = ?1",
        params![article_id],
    )
    .map_err(|e| format!("清空平台版本失败: {}", brief_db_error(&e)))?;
    Ok(())
}

/// 取某人设最近若干篇文章的正文（用来比相似度）。
///
/// **排除 `exclude_id`**：局部重写时正在改的这一篇不该跟它自己比。
pub fn history_contents(
    conn: &DbConn,
    ip_id: i64,
    exclude_id: i64,
    limit: i64,
) -> Result<Vec<String>, String> {
    let limit = effective_limit(Some(limit));
    let sql = "SELECT content_md FROM article WHERE ip_id = ?1 AND id <> ?2 \
               ORDER BY id DESC LIMIT ?3";
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("准备历史正文查询失败: {}", brief_db_error(&e)))?;
    let rows = stmt
        .query_map(params![ip_id, exclude_id, limit], |r| r.get::<_, String>(0))
        .map_err(|e| format!("查询历史正文失败: {}", brief_db_error(&e)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("读取历史正文出错: {}", brief_db_error(&e)))?);
    }
    Ok(out)
}

/// 行 → 实体（按列名取值）。
fn row_to_article(row: &rusqlite::Row<'_>) -> rusqlite::Result<Article> {
    Ok(Article {
        id: row.get("id")?,
        ip_id: row.get("ip_id")?,
        material_id: row.get("material_id")?,
        prompt_id: row.get("prompt_id")?,
        title: row.get("title")?,
        content_md: row.get("content_md")?,
        variants: row.get("variants")?,
        status: row.get("status")?,
        quality_note: row.get("quality_note")?,
        content_words: row.get("content_words")?,
        // `sim_score` 列可空，而模型里是 `Option<f64>`：NULL 正好是「没比过」。
        sim_score: row.get("sim_score")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::test_support;
    use crate::infra::db::conn;
    use crate::models::Platform;

    /// 建一个临时库，返回**目录、连接池、库文件路径**。
    ///
    /// **路径也要给出来**：并发那条测试要**另开一条连接**当「写锁持有者」，
    /// 它必须连的是**同一个库文件**——另造一个临时目录就连到另一个库上，
    /// 那条测试就测不到「抢写锁」这回事了。
    fn temp_pool_with_path() -> (tempfile::TempDir, DbPool, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("创建临时目录");
        let path = dir.path().join("ip.db");
        let pool = crate::infra::db::open(&path).expect("打开数据库");
        (dir, pool, path)
    }

    /// 只要连接池时用这个（**路径用不上**）。
    fn temp_pool() -> (tempfile::TempDir, DbPool) {
        let (dir, pool, _path) = temp_pool_with_path();
        (dir, pool)
    }

    fn draft(ip_id: i64, title: &str) -> Article {
        Article {
            ip_id,
            title: title.to_string(),
            content_md: "正文".to_string(),
            content_words: 2,
            ..Default::default()
        }
    }

    /// **`sim_score` 必须被显式写进 SQL**。
    ///
    /// 该列的默认值是 `0`：省略它会存成 `0.0`，读回来就成了
    /// 「比过且相似度为 0」，与「没比过」混为一谈——
    /// 而且**没有任何测试会红**（这是 S2 在 `material.hot_score` 上踩过的坑）。
    #[test]
    fn insert_writes_sim_score_explicitly() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");

        let a = draft(ip_id, "标题");
        assert!(a.sim_score.is_none(), "前提：这条没比过");
        let stored = insert(&conn, &a).expect("写入");
        assert_eq!(stored.sim_score, None, "读回来应是「没比过」");

        // 直接查库确认存的是 NULL 而不是 0.0。
        let raw: Option<f64> =
            test_support::article_sim_score(&conn, stored.id).expect("读库");
        assert!(raw.is_none(), "库里必须存成 NULL，实际: {raw:?}");
    }

    /// 「没比过」与「比过且相似度为 0」在库里必须分得开。
    #[test]
    fn unscored_and_zero_similarity_are_different_in_the_database() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");

        let none = insert(&conn, &draft(ip_id, "没比过")).expect("写入");
        let zero = insert(
            &conn,
            &Article {
                sim_score: Some(0.0),
                ..draft(ip_id, "比过")
            },
        )
        .expect("写入");

        assert_eq!(none.sim_score, None);
        assert_eq!(zero.sim_score, Some(0.0));
        let raw: Option<f64> =
            test_support::article_sim_score_by_title(&conn, "没比过").expect("读库");
        assert!(raw.is_none(), "没比过必须是 NULL，实际: {raw:?}");
    }

    /// `article.sim_score` 的列默认值是 `0`——省略该列的 INSERT 会存成 `0.0`。
    ///
    /// 「没比过」与「比过且相似度为 0」在业务上完全不同，
    /// 所以 `domain::article::insert` 必须**显式列出**该列。
    /// 这条护栏钉的是**列的默认值**：将来有人给 `001_init.sql` 加迁移改了默认值，
    /// 这里会红。
    ///
    /// **它住在 domain 层**：硬约束是「SQL 只出现在 `domain/<实体>.rs`」，
    /// 测试里也不许直接写 SQL。
    #[test]
    fn article_sim_score_column_defaults_to_zero() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let id = test_support::insert_article(&conn, ip_id, "t", "c").expect("省略 sim_score 插入");
        let raw: Option<f64> =
            test_support::article_sim_score(&conn, id).expect("读回 sim_score");
        assert_eq!(
            raw,
            Some(0.0),
            "sim_score 的列默认值是 0——这正是「省略该列会静默变成 0 分」的陷阱来源"
        );
    }

    #[test]
    fn insert_rejects_an_empty_title() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let err = insert(&conn, &draft(ip_id, "   ")).expect_err("空标题应被拒绝");
        assert!(err.contains("标题"), "实际: {err}");
    }

    #[test]
    fn update_draft_keeps_the_status_and_bumps_updated_at() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let a = insert(&conn, &draft(ip_id, "标题")).expect("写入");

        // **先把修改时间钉成一个旧值**：INSERT 时这两列由数据库默认值填，
        // 直接断言 `updated_at.is_some()` 证明不了 UPDATE 真的 bump 了它——
        // 把 UPDATE 里那一列整列删掉，断言照样会绿。
        test_support::set_article_updated_at(&conn, a.id, "2000-01-01 00:00:00")
            .expect("钉住修改时间");

        let updated = update_draft(&conn, a.id, "新标题", "新正文", 3, Some("{}"), None)
            .expect("更新");
        assert_eq!(updated.title, "新标题");
        assert_eq!(updated.content_md, "新正文");
        assert_eq!(updated.status, "draft", "保存草稿不该改状态");
        assert_ne!(
            updated.updated_at.as_deref(),
            Some("2000-01-01 00:00:00"),
            "更新后修改时间应被刷新"
        );
        assert!(updated.updated_at.is_some(), "更新后应有修改时间");
    }

    #[test]
    fn update_draft_of_a_missing_article_fails() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let err = update_draft(&conn, 999, "t", "c", 1, None, None).expect_err("不存在的文章应报错");
        assert!(err.contains("不存在"), "实际: {err}");
    }

    /// **`update_draft` 写进去的 `sim_score` 必须能读回来**。
    ///
    /// 相似度有**两份**：列 `sim_score` 与质检报告 JSON 里的那个。
    /// 以前 `update_draft` 只写 JSON 不写列——
    /// 用户改稿保存后，后端重算的分数在 JSON 里，
    /// 列里还留着生成时那一份（或者干脆是 NULL），
    /// 界面与将来的排行各说各话。
    #[test]
    fn update_draft_writes_the_similarity_score_into_the_column() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let a = insert(&conn, &draft(ip_id, "标题")).expect("写入");

        let updated = update_draft(&conn, a.id, "标题", "正文", 2, Some("{}"), Some(0.42))
            .expect("更新");
        assert_eq!(updated.sim_score, Some(0.42), "相似度应写进列并能读回来");

        // 直接查库确认列里就是那个值。
        let raw: Option<f64> = test_support::article_sim_score(&conn, a.id).expect("读库");
        assert_eq!(raw, Some(0.42), "库里应存着 0.42，实际: {raw:?}");
    }

    /// **「没比过」与「打了 0 分」要分得开**。
    ///
    /// `None` 要写成 **NULL**，不能变成 `0.0`——
    /// `0.0` 的意思是「比过，且完全不相似」。
    #[test]
    fn update_draft_keeps_none_as_null_not_zero() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let a = insert(&conn, &draft(ip_id, "标题")).expect("写入");

        let updated = update_draft(&conn, a.id, "标题", "正文", 2, Some("{}"), None)
            .expect("更新");
        assert_eq!(updated.sim_score, None, "没比过应读回 None");

        let raw: Option<f64> = test_support::article_sim_score(&conn, a.id).expect("读库");
        assert!(raw.is_none(), "库里必须存成 NULL，实际: {raw:?}");
    }

    #[test]
    fn list_filters_by_status() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        insert(&conn, &draft(ip_id, "甲")).expect("写入");
        let b = insert(&conn, &draft(ip_id, "乙")).expect("写入");
        test_support::set_article_status(&conn, b.id, "archived").expect("改状态");

        let drafts = list(&conn, ip_id, Some("draft"), None).expect("列出");
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].title, "甲");
        let all = list(&conn, ip_id, None, None).expect("列出");
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn list_clamps_limit() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        insert(&conn, &draft(ip_id, "甲")).expect("写入");
        insert(&conn, &draft(ip_id, "乙")).expect("写入");
        assert_eq!(list(&conn, ip_id, None, Some(0)).expect("列出").len(), 1);
        assert_eq!(list(&conn, ip_id, None, Some(9999)).expect("列出").len(), 2);
    }

    /// **`effective_limit` 的夹取逻辑要直接测**。
    ///
    /// `list_clamps_limit` 靠「返回了几行」间接判断，造 2 行数据时
    /// 「夹到 1000」和「完全不夹」都满足 `len == 2`——上限根本测不出来。
    /// `domain::material.rs` 当初把这个函数抽成纯函数，正是为了这个。
    #[test]
    fn effective_limit_clamps_into_the_allowed_range() {
        assert_eq!(effective_limit(None), DEFAULT_LIMIT, "没给就用默认条数");
        assert_eq!(effective_limit(Some(0)), 1, "0 要夹到下限 1");
        assert_eq!(effective_limit(Some(-5)), 1, "负数要夹到下限 1");
        assert_eq!(effective_limit(Some(50)), 50, "区间内原样");
        assert_eq!(effective_limit(Some(MAX_LIMIT)), MAX_LIMIT);
        assert_eq!(effective_limit(Some(9999)), MAX_LIMIT, "超上限要夹到上限");
    }

    /// 写入前标题会被裁掉首尾空白，读回来是裁过的。
    #[test]
    fn insert_trims_the_title() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let stored = insert(&conn, &draft(ip_id, "  甲  ")).expect("写入");
        assert_eq!(stored.title, "甲", "标题应被裁掉首尾空白");
    }

    /// 历史正文要**排除自己**——局部重写时正在改的这一篇不该跟它自己比。
    #[test]
    fn history_contents_excludes_the_article_being_edited() {
        let (_dir, pool) = temp_pool();
        let conn = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&conn).expect("插入人设");
        let a = insert(&conn, &draft(ip_id, "甲")).expect("写入");
        let b = insert(&conn, &draft(ip_id, "乙")).expect("写入");

        let hist = history_contents(&conn, ip_id, a.id, 10).expect("取历史");
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0], "正文");
        let _ = b;
    }

    /// **版本存进去、读出来，必须一模一样。**
    ///
    /// 版本就存在 `article.variants` 这一列里（JSON 字符串），
    /// 中间少一次序列化往返，界面上的版本就会与模型给出的那版对不上。
    #[test]
    fn a_variant_survives_a_round_trip_through_the_database() {
        // 存进去、读出来，必须一模一样。
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插入人设");
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");

        let v = PlatformVariant {
            platform: Platform::Wechat,
            title: "公众号版标题".into(),
            content_md: "公众号版正文".into(),
            word_count: 6,
            created_at: "2026-12-14 10:00:00".into(),
        };
        save_variant(&pool, article.id, &v, None).expect("应存得住");
        let back = get_variants(&c, article.id).expect("应读得出");
        assert_eq!(back, vec![v]);
    }

    /// **同平台只留最新的一版。**
    ///
    /// 旧版留着的话，界面上会有两个公众号版本，
    /// 用户分不清哪个是刚才生成的那一版。
    #[test]
    fn saving_a_new_version_replaces_the_old_one_of_the_same_platform() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插入人设");
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");

        for title in ["旧标题", "新标题"] {
            save_variant(
                &pool,
                article.id,
                &PlatformVariant {
                    platform: Platform::Zhihu,
                    title: title.into(),
                    content_md: "正文".into(),
                    word_count: 2,
                    created_at: "2026-12-14 10:00:00".into(),
                },
                None,
            )
            .expect("应存得住");
        }
        let back = get_variants(&c, article.id).expect("应读得出");
        assert_eq!(back.len(), 1, "同平台只留最新的一版");
        assert_eq!(back[0].title, "新标题");
    }

    /// **清掉之后一篇版本都不剩。**
    ///
    /// 改稿保存后正文变了，旧的平台版本就是过期稿——
    /// 留着会让用户以为那几版还是当前这篇的。
    #[test]
    fn clearing_removes_every_version() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插入人设");
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");

        save_variant(
            &pool,
            article.id,
            &PlatformVariant {
                platform: Platform::Wechat,
                title: "标题".into(),
                content_md: "正文".into(),
                word_count: 2,
                created_at: "2026-12-14 10:00:00".into(),
            },
            None,
        )
        .expect("应存得住");
        clear_variants(&c, article.id).expect("应清得掉");
        assert!(get_variants(&c, article.id).expect("应读得出").is_empty());
    }

    /// **写一篇不存在的文章必须报错，且报错要说清「文章不存在」。**
    ///
    /// `UPDATE` 影响 0 行时若照旧返回 `Ok(())`，
    /// 界面会显示「这一版已生成」，库里却什么都没有——
    /// 与 `update_draft` 同一口径（那边早就有这条检查）。
    ///
    /// **断言要能分辨走的是哪条分支**：只断言「含『不存在』」的话，
    /// 「读取平台版本失败: 记录不存在」也满足——那条错误的含义完全不一样
    /// （是「文章没了」，还是「那一列读不出来」），用户看到的文案也就不是同一口径。
    /// 所以这里**两头都断言**：要有「文章不存在」，且**不许**有「记录不存在」。
    #[test]
    fn saving_a_version_for_a_missing_article_fails() {
        let (_dir, pool) = temp_pool();
        let err = save_variant(
            &pool,
            999,
            &PlatformVariant {
                platform: Platform::Wechat,
                title: "标题".into(),
                content_md: "正文".into(),
                word_count: 2,
                created_at: "2026-12-14 10:00:00".into(),
            },
            None,
        )
        .expect_err("不存在的文章应报错");
        assert!(
            err.contains("文章不存在，可能已被删除"),
            "错误文案要与 update_draft 同一口径（**整句**断言：换个说法照样绿就等于没守住）: {err}"
        );
        assert!(
            !err.contains("记录不存在"),
            "不该是「读取平台版本失败: 记录不存在」那条分支（口径要与 update_draft 一致）: {err}"
        );
    }

    /// **读一篇不存在的文章仍然是错误**（与 `save_variant` 那条路径**故意不同**）。
    ///
    /// 「文章没了」与「没有版本」在界面上是两回事：
    /// 读的时候若把「文章不存在」当成「空列表」，
    /// 界面会把一篇已经被删掉的文章显示成「这篇没有平台版本」——
    /// 用户以为改稿没生效，其实文章早没了。
    ///
    /// **它与 `saving_a_version_for_a_missing_article_fails` 是一对**：
    /// 那条钉住「写的时候要说『文章不存在，可能已被删除』」，
    /// 这条钉住「读的时候不许说成『没有版本』」。
    #[test]
    fn reading_the_variants_of_a_missing_article_fails() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let err = get_variants(&c, 999).expect_err("不存在的文章应报错");
        assert!(err.contains("读取平台版本失败"), "实际: {err}");
        assert!(
            !err.contains("文章不存在"),
            "读路径不许用写路径那句「文章不存在」（这是『记录不存在』那一条）: {err}"
        );
    }

    /// **写路径不许把坏 JSON 当成「没有版本」。**
    ///
    /// 那一列是**整列覆盖**的：写路径读出旧列表、往里加一版、再整列写回。
    /// 若读旧列表时把坏 JSON 当成「空列表」，
    /// 这一写就把**别的平台的版本无声抹掉**，而且**没有任何报错**——
    /// 界面上那几张版本卡片直接消失，用户还以为没生成过。
    ///
    /// **读路径容忍是对的**（坏数据不该让整篇文章打不开），
    /// **写路径不容忍**——它必须知道旧列表是不是真的。
    ///
    /// **两条断言**：①报错；②**那一列的内容没被改掉**
    /// （不许被整列覆盖成「只有新加的那一版」）。
    #[test]
    fn saving_a_version_over_a_broken_json_fails_and_keeps_the_column() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插入人设");
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");

        // **把那一列弄坏**：写一段不是 JSON 的字符串。
        test_support::set_article_variants_raw(&c, article.id, "{这不是 json")
            .expect("写坏 JSON");

        let err = save_variant(
            &pool,
            article.id,
            &PlatformVariant {
                platform: Platform::Wechat,
                title: "标题".into(),
                content_md: "正文".into(),
                word_count: 2,
                created_at: "2026-12-14 10:00:00".into(),
            },
            None,
        )
        .expect_err("坏 JSON 必须报错，不许当成「没有版本」");
        // **前缀统一**：同一个函数里两套前缀，用户看不出是哪一步挂了。
        assert!(
            err.contains("保存平台版本失败"),
            "写路径的错误文案统一用「保存平台版本失败」前缀: {err}"
        );
        assert!(err.contains("数据损坏"), "实际: {err}");
        // **提示要给用户指路**：重新保存草稿会清空旧版本。
        assert!(
            err.contains("重新保存草稿"),
            "错误文案要告诉用户怎么自己解开这个局面: {err}"
        );

        // **那一列不许被改掉**：整列覆盖会把别的平台的版本无声抹掉。
        let raw: Option<String> =
            test_support::article_variants_raw(&c, article.id).expect("读回那一列");
        assert_eq!(
            raw.as_deref(),
            Some("{这不是 json"),
            "坏数据不许被整列覆盖（那会抹掉别的平台的版本）: {raw:?}"
        );
    }

    /// **文章被改过之后，那一版平台稿不许写回去**。
    ///
    /// **为什么要这条**：平台改写依据的是**发起时**那篇的正文，
    /// 改写要跑几十秒。这十几秒里用户若又保存了草稿，
    /// 写回去的版本就是**旧正文改出来的**——界面上看着「有一版」，
    /// 内容却不是用户刚改的那篇。用户会照着**旧稿**发出去。
    #[test]
    fn saving_a_variant_over_a_changed_article_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");

        // **改写发起时的快照**。
        let snapshot = snapshot_of(&c, article.id).expect("取快照");

        // **用户在这十几秒里改了正文**。
        update_draft(&c, article.id, "新标题", "新的正文", 4, None, None)
            .expect("改稿");

        let err = save_variant(
            &pool,
            article.id,
            &PlatformVariant {
                platform: Platform::Wechat,
                title: "标题".into(),
                content_md: "正文".into(),
                word_count: 2,
                created_at: "2026-12-20 10:00:00".into(),
            },
            Some(&snapshot),
        )
        .expect_err("文章改过了，不许写回");
        assert!(
            err.contains("文章已修改"),
            "错误文案要告诉用户发生了什么: {err}"
        );
        // **那一列不许被写进去**。
        let raw = test_support::article_variants_raw(&c, article.id).expect("读回");
        assert_eq!(raw, None, "不许写回: {raw:?}");
    }

    /// **只改了标题、正文没动** → 同样要拒绝写回。
    ///
    /// **为什么要这条**：`ArticleSnapshot` 的注释写着「标题也要比——
    /// 平台稿的标题是从文章标题改出来的」。
    /// 但现在那条守卫用例里标题和正文**一起**改了，
    /// 所以「只比正文」的守卫也能让它绿——那句话就成了空话。
    #[test]
    fn saving_a_variant_over_a_retitled_article_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");
        let snapshot = snapshot_of(&c, article.id).expect("取快照");

        // **只改标题，正文一个字不动**（`draft` 的正文是「正文」、两个字）。
        update_draft(&c, article.id, "新标题", "正文", 2, None, None).expect("改稿");

        let err = save_variant(
            &pool,
            article.id,
            &PlatformVariant {
                platform: Platform::Wechat,
                title: "标题".into(),
                content_md: "正文".into(),
                word_count: 2,
                created_at: "2026-12-20 10:00:00".into(),
            },
            Some(&snapshot),
        )
        .expect_err("标题改过了，也不许写回");
        assert!(
            err.contains("文章已修改"),
            "错误文案要告诉用户发生了什么: {err}"
        );
    }

    /// **文章没被改过时，写回照常成功**。
    ///
    /// **为什么要这条**：上面那条守卫很容易写成「永远拒绝」——
    /// 那它就挡住了正常流程，却让上面那条测试照样绿。
    #[test]
    fn saving_a_variant_over_an_unchanged_article_still_works() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");
        let snapshot = snapshot_of(&c, article.id).expect("取快照");

        save_variant(
            &pool,
            article.id,
            &PlatformVariant {
                platform: Platform::Wechat,
                title: "标题".into(),
                content_md: "正文".into(),
                word_count: 2,
                created_at: "2026-12-20 10:00:00".into(),
            },
            Some(&snapshot),
        )
        .expect("没改过就该写得进去");

        let back = get_variants(&c, article.id).expect("读回");
        assert_eq!(back.len(), 1, "应该有一版: {back:?}");
    }

    /// **并发改写不许丢版本。**
    ///
    /// `variants` 是**整列覆盖**的：先读旧列表、加一版、再整列写回。
    /// 读与写分成两条连接时，中间有一个窗口——
    /// 同一篇文章的两个平台同时改写，两次都读到同一份旧列表，
    /// 后写的那次把先写的那一版**整列覆盖掉**（丢版本，且**没有任何报错**）。
    ///
    /// **这不是理论上的**：平台改写是**后台任务**（一次模型调用几十秒），
    /// 用户点公众号、再点知乎，两次改写并发跑——
    /// 界面上有一张平台卡片永远是空的，库里也确实只剩一版。
    ///
    /// **怎么造出这个窗口**：另开一条连接**先持住写锁**——
    /// 于是四个线程的 UPDATE 全都排队等着（一个都写不进去），
    /// 而它们的 SELECT **不受写锁影响**（WAL 下读不阻塞写）。
    /// 于是四个线程一定读到**同一份**旧列表 → 事务外的实现只剩最后一版；
    /// 事务内的实现则是一份接一份地串行，每个都读得到上一份。
    #[test]
    fn concurrent_saves_do_not_lose_versions() {
        let (_dir, pool, path) = temp_pool_with_path();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插入人设");
        let article = insert(&c, &draft(ip_id, "标题")).expect("写入");
        let article_id = article.id;

        // **另开一条连接当「写锁持有者」**：它把写锁攥在手里不放，
        // 四个线程的 UPDATE 全都排队等着。
        let blocker = rusqlite::Connection::open(&path).expect("打开阻塞连接");
        let mut lock = test_support::hold_write_lock(&blocker).expect("持住写锁");

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(Platform::ALL.len()));
        let handles: Vec<_> = Platform::ALL
            .iter()
            .map(|platform| {
                let pool = pool.clone();
                let barrier = barrier.clone();
                let platform = *platform;
                std::thread::spawn(move || {
                    // **一起出发**：四个线程的 SELECT 尽量落在同一时刻，
                    // 读到的旧列表才真的会是同一份。
                    barrier.wait();
                    let v = PlatformVariant {
                        platform,
                        title: format!("{}版标题", platform.as_str()),
                        content_md: "正文".into(),
                        word_count: 2,
                        created_at: "2026-12-14 10:00:00".into(),
                    };
                    save_variant(&pool, article_id, &v, None)
                })
            })
            .collect();

        // **给线程一点时间**：让它们的 SELECT 落在写锁持有期间。
        std::thread::sleep(std::time::Duration::from_millis(300));
        lock.release().expect("释放写锁");

        for h in handles {
            h.join().expect("线程不该 panic").expect("应存得住");
        }

        let back = get_variants(&c, article_id).expect("应读得出");
        let mut platforms: Vec<&str> = back.iter().map(|v| v.platform.as_str()).collect();
        platforms.sort_unstable();
        // **期望值从 `Platform::ALL` 取**，不手写四个平台名：
        // 手写的话，加了第 5 个平台时这条断言会**误报失败**
        // （仓库在 `infra/db.rs` 里明确写过这个偏好）。
        let mut expected: Vec<&str> = Platform::ALL.iter().map(|p| p.as_str()).collect();
        expected.sort_unstable();
        assert_eq!(
            platforms, expected,
            "每个平台各自的版本都该在（并发改写不许丢版本）: {back:?}"
        );
    }

    /// **批准是「草稿 → 已批准」，而且再批准一次是幂等的**。
    ///
    /// **为什么要钉「幂等」**：界面上那个按钮可能连点两下，
    /// 第二次报错反而吓人——用户会以为第一次其实没成。
    #[test]
    fn approving_a_draft_moves_it_to_approved_and_is_idempotent() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let a = insert(&c, &draft(ip_id, "标题")).expect("写入");

        let approved = approve(&c, a.id).expect("批准");
        assert_eq!(approved.status, STATUS_APPROVED, "草稿批准后要是已批准");

        // **再批准一次是幂等的**（不是错）：界面上那个按钮可能连点两下。
        let again = approve(&c, a.id).expect("再批准一次不该报错");
        assert_eq!(again.status, STATUS_APPROVED);
    }

    /// **「已发布」的文章不能再批准**——那是倒退。
    #[test]
    fn a_published_article_cannot_be_approved_again() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let a = insert(&c, &draft(ip_id, "标题")).expect("写入");
        approve(&c, a.id).expect("批准");
        mark_published(&c, a.id).expect("标成已发布");

        let err = approve(&c, a.id).expect_err("已发布不许再批准");
        assert!(
            err.contains("已发布"),
            "错误文案要说清为什么不行: {err}"
        );
    }

    /// **不存在的文章不许批准**——而且要说清是「不存在」。
    #[test]
    fn approving_an_article_that_does_not_exist_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");

        let err = approve(&c, 999_999).expect_err("不存在的文章不许批准");
        assert!(
            err.contains("可能已被删除"),
            "错误文案要跟别处说同一句话（文章不存在，可能已被删除）: {err}"
        );
    }

    /// **数据库真出错时要说「出错」，不许说「文章不存在」**。
    ///
    /// **为什么要这条**：这句话是上一个缺陷的**守卫**——
    /// 少了它，把「数据库出错」重新说成「文章不存在」的话，
    /// 其它测试照样全绿，缺陷就悄悄回来了。
    #[test]
    fn a_database_failure_is_not_reported_as_a_missing_article() {
        // **故意开一个没有 `article` 表的库**：查询会失败，
        // 于是走到「数据库真出错」那条分支。
        let c = rusqlite::Connection::open_in_memory().expect("开一个内存库");
        let err = read_status(&c, 1).expect_err("没有表的库必须报错，不许当成文章不存在");
        assert!(
            err.starts_with("读取文章状态失败"),
            "数据库出错要说「读取文章状态失败」: {err}"
        );
        assert!(
            !err.contains("不存在"),
            "数据库出错不许说成「文章不存在」: {err}"
        );
    }

    /// **「已归档」的文章不许批准**——归档是「不再发了」。
    #[test]
    fn an_archived_article_cannot_be_approved() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let mut a = draft(ip_id, "标题");
        a.status = STATUS_ARCHIVED.to_string();
        let a = insert(&c, &a).expect("写入");

        let err = approve(&c, a.id).expect_err("已归档不许批准");
        assert!(
            err.contains("已归档"),
            "错误文案要说清文章当前是什么状态: {err}"
        );
    }

    /// **「草稿」不能直接标成「已发布」**。
    ///
    /// **为什么要这条**：「已发布」是「用户确认发出去了」这个事实，
    /// 而「批准」才是用户说「可以发」的那一步。跳过它，
    /// 「已批准」这个状态就没有意义了。
    #[test]
    fn a_draft_article_cannot_be_marked_as_published() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let a = insert(&c, &draft(ip_id, "标题")).expect("写入");

        let err = mark_published(&c, a.id).expect_err("草稿不许直接标成已发布");
        assert!(
            err.contains("草稿"),
            "错误文案要说清文章当前是什么状态: {err}"
        );
    }

    /// **不存在的文章不许标成已发布**。
    #[test]
    fn marking_a_missing_article_as_published_is_refused() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");

        let err = mark_published(&c, 999_999).expect_err("不存在的文章不许标成已发布");
        assert!(
            err.contains("可能已被删除"),
            "错误文案要跟别处说同一句话（文章不存在，可能已被删除）: {err}"
        );
    }

    /// **「已发布」的文章再标一次要报错，但文案不许自相矛盾**。
    #[test]
    fn marking_a_published_article_as_published_again_says_so_plainly() {
        let (_dir, pool) = temp_pool();
        let c = conn(&pool).expect("取连接");
        let ip_id = test_support::insert_ip_profile(&c).expect("插人设");
        let a = insert(&c, &draft(ip_id, "标题")).expect("写入");
        approve(&c, a.id).expect("批准");
        mark_published(&c, a.id).expect("标成已发布");

        let err = mark_published(&c, a.id).expect_err("已发布不许再标一次");
        assert!(
            err.contains("已经是「已发布」"),
            "文案要一眼看出是「已经是已发布」，而不是「不能标成已发布」: {err}"
        );
        assert!(
            !err.contains("不能标成已发布"),
            "文案不许自相矛盾: {err}"
        );
    }

    /// **状态的中文名**：库里存的是英文机器值，用户看到的是中文。
    #[test]
    fn the_status_labels_are_chinese() {
        assert_eq!(status_label(STATUS_DRAFT), "草稿");
        assert_eq!(status_label(STATUS_APPROVED), "已批准");
        assert_eq!(status_label(STATUS_PUBLISHED), "已发布");
        assert_eq!(status_label(STATUS_ARCHIVED), "已归档");
    }

    /// **对不上的状态要把原值带上**：只回一句「未知状态」，
    /// 用户既不知道出了什么事、也没法把它报给我们——
    /// 那正是 `status_label` 要避免的「以为程序坏了」。
    #[test]
    fn an_unknown_status_is_reported_with_its_raw_value() {
        assert_eq!(status_label("瞎写的"), "未知状态（瞎写的）");
    }
}
