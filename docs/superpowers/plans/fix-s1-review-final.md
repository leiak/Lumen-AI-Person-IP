# S1 终审修复单

> **来源**：`agent-skills:code-reviewer` 对 `main...feature/s0-foundation` 的 S1 切片审查，结论 **REQUEST CHANGES**（2 Must / 6 Should / 8 Nit）。
> **本单处置**：逐条定夺「改 / 不改 / 推迟」，并写明理由。改的部分拆成两个实施批次（A：Rust 侧；B：前端与文档）。

**审查给出的验证基线**：`cargo test` 75 全绿；`cargo clippy --all-targets -- -D warnings` 退出码 0；`pnpm test` 11 全绿；`pnpm typecheck` 零错误。

**审查明确无问题的维度**（不需要动）：命令注入、SQL 注入、路径穿越、密钥泄漏路径、分层约定（`domain/**` 不 `use tauri::`、SQL 只在 `domain/<entity>.rs`）、模板无「IP」二字、INSERT 不列时间列、前后端 camelCase 契约一致。

---

## 执行状态

| 批次 | 状态 |
|---|---|
| A（Rust 侧 A1–A7） | ✅ 已完成，commit `70c2733`，`cargo test` 80 全绿、clippy 退出码 0 |
| B（前端 B1–B4） | 🔄 进行中 |
| B5 / S6（设计文档 IPC 表） | ✅ 已完成（由我直接改，见下方 B5） |

> 批次 A 实施过程中发现本单的两处代码**照抄编译不过 / 断言必挂**，已在正文就地改正：
> A3 的闭包写法（生命周期无法推断）与 A6 的断言对象（未落库那份的两个时间戳是 `null`）。

---

## 处置总表

| 编号 | 问题 | 处置 | 落在 |
|---|---|---|---|
| **M1** | `domain/prompt.rs` 用链式 `.replace()` 渲染模板，**用户内容里的占位符会被二次替换**（人设描述填「我的领域其实是 {domain}」→ 渲染成「我的领域其实是 后端架构」） | **改** | A |
| **M2** | `domain/ip_profile.rs::save` 持有一条连接，又调 `get(pool, id)` 取第二条；池上限 8 → 8 个并发 save 全部超时失败 | **改** | A |
| **S1** | `src/api/__tests__/ip.test.ts` 缺 `getIpProfile` 的契约测试；`as never` 掩盖了类型错误 | **改** | B |
| **S2** | 「空串→null 只对可空字段成立」这条规则写在 `.vue` 里，页面一改就可能把必填字段也置成 null（后端反序列化直接失败） | **改**（规则搬进 store） | B |
| **S3** | 人设字段无长度上限 → 用户粘 5000 字自传 → S3 发给 LLM 时上下文溢出，错误在现场完全错位 | **改** | A |
| **S4** | 可空字段不做规范化：`Some("   ")` 直接入库，读回既不是 `None`、提示词里又渲染成一段空格 | **改** | A |
| **S5** | `get` 把「不存在」和「读取失败」合成一句话（`人设不存在或读取失败: {e}`） | **改** | A |
| **S6** | 设计文档的 IPC 表：`save_ip_profile` 返回类型写错（`i64` 实为 `IpProfile`）、缺 `preview_prompt` 行、参数名是 Rust 侧 snake_case（前端 invoke 用的 **camelCase**） | **改** | B |
| Nit 1 | `commands/ip.rs` 的注释「纯函数所以不需要 spawn_blocking」前提不准（同步命令跑在**主线程**） | **改**（改注释） | A |
| Nit 2 | `ip_profile_persistence.rs` 的出参断言只验「键存在」，不验类型 | **改** | A |
| Nit 3 | `\n` 字面量的护栏只查 `current` 段，`full` 段没查 | **改** | A |
| Nit 4 | 没有测试钉住「人设名称不进系统段」这条设计约定 | **改** | A |
| Nit 5 | `select` 无 in-flight 保护：连点两个人设，先发的响应后到会覆盖后发的 | **改** | B |
| Nit 6 | 前端 `optional` 标记与 Rust 侧 `Option` 字段的对应关系靠注释维持 | **不改** | 见下 |
| Nit 7 | `preview_prompt` 每次输入都打一次 IPC | **不改** | 见下 |
| Nit 8 | `row_to_profile` 按**列位置**取值，加列/改顺序就错位 | **改** | A |

### Nit 1 —— 审查的前提不成立，但结论仍然要落

审查说「`preview_prompt` 是同步命令，注释里『纯函数所以不需要 spawn_blocking』的前提不准」。
**结论对，前提反了**。查 `tauri-macros-2.8.0/src/command/wrapper.rs`：

- `body_async` → `#resolver.respond_async_serialized(async move { let result = $path(...); … })`（会 spawn 到异步运行时）
- `body_blocking` → `let result = $path(...); let kind = (&result).blocking_kind(); kind.block(result, #resolver);`

而 `ResponseTag::block`（`tauri-2.13.0/src/ipc/command.rs:225`）就是 `resolver.respond(Ok(value))`——
**同步、就地执行**，不像 async 分支那样 spawn。

所以：**同步命令在 IPC 处理线程上就地跑**（Tauri v2 的 webview 消息回调在主线程），
同步命令会阻塞主线程。原注释该改的是**理由**（「纯计算所以敢同步」），
而不是结论。改法见 A5。

### Nit 6 —— 不改
「哪些字段可空」这件事已经在**两个**地方各写了一遍（Rust 的 `Option<String>` 类型本身 + 前端的 `OPTIONAL_FIELDS` 集合），且 Rust 侧的类型是权威来源。现在加第三处映射表只会多一个可能漂移的地方。前端那条 S2 的护栏测试（必填字段空串仍是空串）已经钉住了「别把必填字段置成 null」这个真正会出事的后果。

### Nit 7 —— 不改

`preview_prompt` 已经是纯计算（不碰数据库），一次调用是微秒级；防抖（300ms）已经在 store 层做了。真正的成本在 IPC 往返序列化上，但 S1 的预览量级（几十条人设、每条几百字）远达不到需要缓存的程度。等 S3 真接上 LLM 时，那时该做的是「预览用轻量模型 / 缓存版本」，而不是现在给纯函数加缓存。

---

## 批次 A：Rust 侧

### A1（M1）`src-tauri/src/domain/prompt.rs`：模板渲染改成单遍

**问题**：链式 `.replace()` 是「替换完的整段文本再被下一轮扫描」，于是**用户填的内容**也会被当成模板扫一遍。

链式下的实际表现（人设描述填 `我的领域其实是 {domain}`）：

1. `.replace("{persona}", "我的领域其实是 {domain}")` → 模板里出现 `{domain}`
2. `.replace("{domain}", "后端架构")` → **把用户写的那句也改了** → `我的领域其实是 后端架构`

用户写的字被静默篡改，且没有任何测试会红。

**改法**：单遍渲染——只在**原始模板**上找占位符，插入的值原样带出去。

```rust
/// 单遍替换：插入的**值**不再参与后续替换。
///
/// 为什么不能链式 `.replace()`：链式替换是「替换完的整段文本再被下一轮扫描」，
/// 于是**用户填的内容里若恰好含有占位符，就会被二次替换**。
/// 例：人设描述填「我的领域其实是 {domain}」，
/// 链式渲染的结果是「我的领域其实是 后端架构」——用户写的字被静默改掉了。
/// 单遍渲染只在**原始模板**上找占位符，插入的值原样带出去。
fn render(tpl: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(tpl.len());
    let mut rest = tpl;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find('}') else {
            // 没有配对的 '}'——原样带出去
            out.push_str(rest);
            return out;
        };
        let name = &rest[1..end];
        match pairs.iter().find(|(k, _)| *k == name) {
            Some((_, v)) => out.push_str(v),
            // 未知占位符原样保留（不吞掉）
            None => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}
```

`build()` 相应改成把每段的值先算出来、再一次性交给 `render`：

```rust
pub fn build(profile: &IpProfile, options: &PromptOptions<'_>) -> PromptPreview {
    let persona = text(profile.persona.trim());
    let domain = text(profile.domain.trim());
    let tone = opt_text(profile.tone.as_deref());
    let audience = opt_text(profile.audience.as_deref());
    let fixed_views = opt_text(profile.fixed_views.as_deref());
    let catchphrases = opt_text(profile.catchphrases.as_deref());
    let ending_tpl = opt_text(profile.ending_tpl.as_deref());
    let system = render(
        SYSTEM_TEMPLATE,
        &[
            ("persona", &persona),
            ("domain", &domain),
            ("tone", &tone),
            ("audience", &audience),
            ("fixed_views", &fixed_views),
            ("catchphrases", &catchphrases),
            ("ending_tpl", &ending_tpl),
        ],
    );

    let banned_topics = list_text(profile.banned_topics.as_deref(), "无");
    let banned_words = list_text(profile.banned_words.as_deref(), "无");
    let constraint = render(
        CONSTRAINT_TEMPLATE,
        &[
            ("banned_topics", &banned_topics),
            ("banned_words", &banned_words),
            ("word_range", DEFAULT_WORD_RANGE),
            ("structure", DEFAULT_STRUCTURE),
        ],
    );

    let directives = fallback_text(options.directives, NO_DIGEST_HINT);
    let history = render(HISTORY_TEMPLATE, &[("directives", &directives)]);

    let topic = fallback_text(options.topic, NO_TOPIC_HINT);
    let material_summary = fallback_text(options.material_summary, NO_MATERIAL_HINT);
    let current = render(
        CURRENT_TEMPLATE,
        &[("topic", &topic), ("material_summary", &material_summary)],
    );

    let full = format!("{system}\n\n{constraint}\n\n{history}\n\n{current}");

    PromptPreview { system, constraint, history, current, full }
}
```

**新增测试**（先红后绿）：

```rust
/// 用户填的内容里若含有占位符字面量，不能被二次替换。
///
/// 链式 `.replace()` 的通病：先替换 `{persona}`，产出的整段文本再被下一轮扫描，
/// 于是「人设描述 = 我的领域其实是 {domain}」会被悄悄改成「我的领域其实是 后端架构」。
/// 用户写的字被静默篡改，且没有任何测试会红。
#[test]
fn user_content_containing_placeholders_is_not_resubstituted() {
    let mut p = profile();
    p.persona = "我的领域其实是 {domain}".into();
    p.domain = "写 Rust，用 {tone} 风格".into();
    p.fixed_views = Some("认同 {catchphrases}".into());
    let preview = build(&p, &PromptOptions::default());
    assert!(
        preview.system.contains("我的领域其实是 {domain}"),
        "用户内容里的占位符被替换了：{}",
        preview.system
    );
    assert!(
        preview.system.contains("写 Rust，用 {tone} 风格"),
        "用户内容里的占位符被替换了：{}",
        preview.system
    );
    assert!(
        preview.system.contains("认同 {catchphrases}"),
        "用户内容里的占位符被替换了：{}",
        preview.system
    );
    assert!(
        !preview.system.contains("我的领域其实是 后端架构"),
        "用户内容里的占位符被替换了：{}",
        preview.system
    );
}
```

**注意**：`format!(SYSTEM_TEMPLATE, …)` 不可用——`format!` 的第一个参数必须是**字面量**，不能是常量。

---

### A2（M2）`src-tauri/src/domain/ip_profile.rs`：`save` 回读复用同一条连接

**问题**：`save` 持有一条池连接做写，然后调 `get(pool, id)` 又取一条。池 `max_size(8)`、`connection_timeout` 5s → 8 个并发 save 时每个线程都占着 1 条、还要再要第 2 条，第 9 个请求起就互相等，5 秒后集体报「取数据库连接失败」。

**改法**：拆出一个吃连接的内部函数。

```rust
/// 读取单个人设（复用传入的连接）。
///
/// `save` 落完库要用**同一条连接**回读：若在这里再 `conn(pool)` 取一条，
/// 一次 save 就占住两条连接。池上限 8，8 个并发 save 会互相等连接、超时失败。
fn get_with(conn: &DbConn, id: i64) -> Result<IpProfile, String> {
    let sql = format!("SELECT {COLUMNS} FROM ip_profile WHERE id = ?1");
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("准备人设查询失败: {e}"))?;
    let row = stmt
        .query_row(params![id], row_to_profile)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => "人设不存在".to_string(),
            other => format!("读取人设失败: {other}"),
        })?;
    Ok(row)
}

/// 读取单个人设。
pub fn get(pool: &DbPool, id: i64) -> Result<IpProfile, String> {
    let conn = conn(pool)?;
    get_with(&conn, id)
}
```

`save` 的最后一行从 `get(pool, id)` 改成 `get_with(&conn, id)`。

> 这里同时把 S5（错误分类）一起做了：`QueryReturnedNoRows` 说「人设不存在」，其余说「读取人设失败: {e}」。

**新增测试**：

```rust
/// 并发保存不能把连接池耗尽。
///
/// 池上限 8。`save` 若在写完之后又 `conn(pool)` 取第二条连接回读，
/// 8 个并发 save 就会各占一条再各要一条 → 互相等 → 5 秒后集体超时。
/// 修法是回读复用同一条连接。
#[test]
fn concurrent_saves_do_not_exhaust_the_pool() {
    let (_dir, pool) = temp_pool();
    let pool = std::sync::Arc::new(pool);
    let handles: Vec<_> = (0..8)
        .map(|i| {
            let pool = pool.clone();
            std::thread::spawn(move || {
                let mut p = profile();
                p.name = format!("人设{i}");
                save(&pool, &p).expect("并发保存不应失败")
            })
        })
        .collect();
    for h in handles {
        h.join().expect("线程不应 panic");
    }
    assert_eq!(list(&pool).expect("列出人设").len(), 8, "8 个并发保存应全部落库");
}
```

---

### A3（S3 + S4）`src-tauri/src/domain/ip_profile.rs`：长度上限与可空字段规范化

**S3 长度上限**：

```rust
/// 把 10 个字段收成「标签 / 上限 / 值」的平铺列表，便于统一校验。
///
/// **为什么要有上限**：这些字段会**原样**进系统段，S3 起整段提示词要发给 LLM。
/// 用户粘一段 5000 字的自传 → 上下文溢出 → 模型端报 "context length exceeded"，
/// 在应用层看只是「生成失败」，排查方向完全错位。宁可在这里拦下并说清楚。
///
/// 上限按 **Unicode 字符数**算（`chars().count()`），不是字节数——
/// 汉字占 3 字节，按字节算的话 500 字的人设描述就超限了。
fn field_values(p: &IpProfile) -> Vec<(&'static str, usize, &str)> {
    // 闭包写法 `let opt = |v: &Option<String>| v.as_deref().unwrap_or("");` **编译不过**
    // （返回值的生命周期无法推断：`returning this value requires that '1 must outlive '2`），
    // 必须写成嵌套 `fn`。且刻意不叫 `opt`——模块级已有一个 `opt(v: Option<&str>) -> Option<String>`
    // （S4 的规范化函数），同名不同义的闭包会把模块级函数遮蔽掉，极易看错。
    fn value(v: &Option<String>) -> &str {
        v.as_deref().unwrap_or("")
    }
    vec![
        ("人设名称", 50, p.name.as_str()),
        ("领域", 50, p.domain.as_str()),
        ("人设描述", 500, p.persona.as_str()),
        ("语气", 100, value(&p.tone)),
        ("读者", 100, value(&p.audience)),
        ("固定观点", 300, value(&p.fixed_views)),
        ("口头禅", 100, value(&p.catchphrases)),
        ("结尾模板", 100, value(&p.ending_tpl)),
        ("禁用话题", 200, value(&p.banned_topics)),
        ("禁用词", 500, value(&p.banned_words)),
    ]
}
```

`validate()` 末尾追加：

```rust
    for (label, limit, value) in field_values(profile) {
        let n = value.trim().chars().count();
        if n > limit {
            return Err(format!("{label}太长了（{n} 字），上限 {limit} 字"));
        }
    }
    Ok(())
```

**S4 可空字段规范化**：

```rust
/// 可空字段的规范化：**去首尾空白，全空则存 NULL**。
///
/// 为什么要规范：表单里清空一个可选字段，前端发来的是 `null`；
/// 但「只打了几个空格」在前端看起来是「填了」，
/// 直接入库就是 `Some("   ")`——读回来既不是 `None`（看不出没填），
/// 又在提示词里渲染成一段空格。统一成 `None` 才有一致语义。
fn opt(v: Option<&str>) -> Option<String> {
    match v.map(str::trim) {
        Some(s) if !s.is_empty() => Some(s.to_string()),
        _ => None,
    }
}
```

`save()` 的两条语句里，7 个可空字段一律改成 `opt(profile.xxx.as_deref())`（INSERT 与 UPDATE 都要改）。

**新增测试**：

```rust
/// 超过长度上限要拦下，且错误文案要说出是哪个字段、上限是多少。
#[test]
fn validate_rejects_overlong_fields() {
    let mut p = profile();
    p.persona = "长".repeat(501);
    let err = validate(&p).unwrap_err();
    assert!(err.contains("人设描述"), "实际: {err}");
    assert!(err.contains("500"), "错误文案要说出上限: {err}");
    // 正好 500 字应通过
    p.persona = "长".repeat(500);
    assert!(validate(&p).is_ok(), "刚好到上限应通过");
}

/// 可空字段要规范化：去首尾空白，全空存成 NULL。
#[test]
fn optional_fields_are_trimmed_and_blank_becomes_null() {
    let (_dir, pool) = temp_pool();
    let mut p = profile();
    p.tone = Some("  冷静  ".into());
    p.audience = Some("   ".into());
    let saved = save(&pool, &p).expect("保存人设");
    assert_eq!(saved.tone.as_deref(), Some("冷静"), "可空字段应去掉首尾空白");
    assert_eq!(saved.audience, None, "全是空白的可空字段应存成 NULL");
}
```

---

### A4（Nit 8）`src-tauri/src/domain/ip_profile.rs`：`row_to_profile` 按列名取值

```rust
fn row_to_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<IpProfile> {
    Ok(IpProfile {
        id: row.get("id")?,
        name: row.get("name")?,
        domain: row.get("domain")?,
        persona: row.get("persona")?,
        tone: row.get("tone")?,
        audience: row.get("audience")?,
        fixed_views: row.get("fixed_views")?,
        catchphrases: row.get("catchphrases")?,
        ending_tpl: row.get("ending_tpl")?,
        banned_topics: row.get("banned_topics")?,
        banned_words: row.get("banned_words")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}
```

按列名取值后，`COLUMNS` 里的列顺序改了也不会错位。

---

### A5（Nit 1）`src-tauri/src/commands/ip.rs`：改注释

```rust
/// 预览四段提示词。
///
/// 入参是**前端表单当前状态**——可以还没保存。
/// 这样「改一个字，右侧立刻变」不需要先落盘。
///
/// **同步命令在主线程上跑**（Tauri v2 只有 `async fn` 命令才会被挪到异步运行时）。
/// 这里敢用同步，是因为它是**纯计算**：不碰数据库、不碰文件、不等 IO，
/// 耗时在微秒级，不会卡住 UI。
/// 若将来往这里加慢操作（例如读文件、查库），必须改成
/// `async fn` + `tauri::async_runtime::spawn_blocking`。
#[tauri::command]
pub fn preview_prompt(
```

---

### A6（Nit 2）`src-tauri/tests/ip_profile_persistence.rs`：出参断言加类型

把「只验键存在」改成「验键存在**且类型对**」。

**断言对象必须是落库后那份（`saved`），不是未落库的 `profile`**——未落库时
`createdAt` / `updatedAt` 是 `null`，字符串断言必挂。所以先把「落库」那步提到前面，
再对 `saved` 做类型断言（此时时间戳已是 DB 填的真时间字符串）。

```rust
    // 再走一遍真实落库，确认这批值真的存得进去（不是只过了序列化这一关）
    let dir = tempfile::tempdir().expect("创建临时目录");
    let pool = db::open(&dir.path().join("ip.db")).expect("打开数据库");
    let saved = ip_profile::save(&pool, &profile).expect("保存人设");
    assert_eq!(saved.fixed_views.as_deref(), Some("不为了追求新而重写老系统"));
    assert_eq!(saved.ending_tpl.as_deref(), Some("评论区聊聊你踩过的坑"));

    // 反过来：Rust 出参也必须是 camelCase，前端按 camelCase 取字段。
    //
    // 只验「键存在」不够：键在但类型错了（数字/对象/数组），前端照样会炸，
    // 而类型错了不会有任何编译期或序列化期报错。
    let out = serde_json::to_value(&saved).expect("IpProfile 应能序列化为 JSON");
    for key in [
        "name",
        "domain",
        "persona",
        "tone",
        "audience",
        "fixedViews",
        "catchphrases",
        "endingTpl",
        "bannedTopics",
        "bannedWords",
        "createdAt",
        "updatedAt",
    ] {
        assert!(
            out.get(key).is_some_and(Value::is_string),
            "出参 {key} 应存在且是字符串：{out}"
        );
    }
    assert!(out.get("id").is_some_and(Value::is_i64), "出参 id 应是数字：{out}");
    assert!(out.get("fixed_views").is_none(), "出参不该出现 snake_case 键：{out}");
```

需要 `use serde_json::Value;`。

---

### A7（Nit 3 + Nit 4）`src-tauri/src/domain/prompt.rs`：两条测试

**Nit 3**——把 `\n` 字面量的护栏从 `current` 段扩到 `full` 段：

```rust
    #[test]
    fn output_format_is_described_in_words_not_escape_sequences() {
        let preview = build(&profile(), &PromptOptions::default());
        assert!(
            preview.current.contains("空一行"),
            "本次段应说明「标题、空一行、正文」：{}",
            preview.current
        );
        assert!(
            !preview.current.contains("\\n"),
            "本次段里出现了字面的 \\n，模型会原样吐进正文：{}",
            preview.current
        );
        assert!(
            !preview.full.contains("\\n"),
            "完整提示词里出现了字面的 \\n，模型会原样吐进正文：{}",
            preview.full
        );
    }
```

（`"\\n"` 是**反斜杠 + n** 两个字符；`full` 里的段落分隔是**真实换行**，两者不会误判。）

**Nit 4**——钉住「人设名称不进系统段」：

```rust
    /// 人设名称**不进**系统段。
    ///
    /// `name` 是给用户看的人设标签（列表里显示「老王聊后端」），
    /// 不是给模型看的人设描述——描述是 `persona`（设计文档 5.1 明确列了 7 个字段，不含 name）。
    /// 混进去会让模型把品牌名当成人设定义。
    #[test]
    fn system_segment_does_not_contain_profile_name() {
        let mut p = profile();
        p.name = "老王聊后端".into();
        let preview = build(&p, &PromptOptions::default());
        assert!(
            !preview.system.contains("老王聊后端"),
            "系统段不该带人设名称：{}",
            preview.system
        );
    }
```

---

## 批次 B：前端与文档

### B1（S1）`src/api/__tests__/ip.test.ts`：补 `getIpProfile` 契约测试 + 去掉 `as never`

```ts
import { getIpProfile, listIps, previewPrompt, saveIpProfile } from '../ip'
import type { IpProfile } from '../../types/models'

/** 完整的人设草稿（键名与 `src/stores/ip.ts::emptyProfile()` 逐字一致）。 */
const DRAFT: IpProfile = {
  id: 0,
  name: '老王',
  domain: '后端架构',
  persona: '十年后端',
  tone: null,
  audience: null,
  fixedViews: null,
  catchphrases: null,
  endingTpl: null,
  bannedTopics: null,
  bannedWords: null,
  createdAt: null,
  updatedAt: null,
}
```

三条测试改成用 `DRAFT`（不再 `as never`——`as never` 会把任何类型错误都吞掉，正好是这批契约测试要抓的东西），并新增一条：

```ts
  it('get_ip_profile 把 id 放进具名参数', async () => {
    invokeMock.mockResolvedValue({ id: 7 })
    await getIpProfile(7)
    expect(invokeMock).toHaveBeenCalledWith('get_ip_profile', { id: 7 })
  })
```

### B2（S2）`src/stores/ip.ts`：把「空串→null」的规则搬进 store

```ts
/** 可空字段（Rust 侧是 `Option<String>`）的键集合。 */
const OPTIONAL_FIELDS = new Set([
  'tone',
  'audience',
  'fixedViews',
  'catchphrases',
  'endingTpl',
  'bannedTopics',
  'bannedWords',
])
```

store 里新增两个方法：

```ts
  /**
   * 读草稿里的某个字段值（统一成字符串，空值给空串）。
   *
   * `IpProfile` 是 `interface`，**没有索引签名**，直接 `as Record<string, unknown>`
   * 会被 TS2352 拦下（"Conversion of type 'IpProfile' to type 'Record<string, unknown>'
   * may be a mistake"）。必须经 `unknown` 过渡一次。
   */
  function fieldValue(key: string): string {
    const v = (draft.value as unknown as Record<string, unknown>)[key]
    return typeof v === 'string' ? v : ''
  }

  /**
   * 写草稿里的某个字段。
   *
   * **空串 → null 只对可空字段成立**：必填三字段（name / domain / persona）
   * 在 Rust 侧是 `String` 而不是 `Option<String>`，存 null 会让后端反序列化直接失败。
   *
   * 这条规则必须留在 store 里：写在页面里，迟早有人把必填字段也置成 null，
   * 而那种错误要等到真机上发请求时才炸。
   */
  function setField(key: string, value: string): void {
    const next = value === '' && OPTIONAL_FIELDS.has(key) ? null : value
    ;(draft.value as unknown as Record<string, unknown>)[key] = next
    schedulePreview()
  }
```

两个都要从 store 导出（`return { …, fieldValue, setField }`）。

`src/pages/IpProfile.vue` 相应简化：

- 删掉本地的 `fieldValue` 函数（改用 `store.fieldValue(f.key)`）
- `onFieldInput` 改成只调 `store.setField(f.key, value)`
- `FIELDS` 里的 `optional` 标记与那段长注释可以删掉——规则已经搬到 store 了

### B3（Nit 5）`src/stores/ip.ts`：`select` 加 in-flight 保护

```ts
  /** select 的请求序号：只有最后一次 select 的响应才允许写入草稿。 */
  let selectSeq = 0

  /**
   * 选中一个人设并载入草稿。
   *
   * **in-flight 保护**：连点两个人设时，先发的请求可能后到。
   * 不看序号的话，界面会跳回上一次选中的那一条——
   * 用户选了 B，屏幕却显示 A，且没有任何报错。
   */
  async function select(id: number): Promise<void> {
    const seq = ++selectSeq
    const p = await withToast(getIpProfile(id), '读取人设')
    if (seq !== selectSeq) return
    if (p) {
      currentId.value = p.id
      draft.value = { ...p }
      schedulePreview()
    }
  }
```

### B4（S2 的两条 store 测试）`src/stores/__tests__/ip.test.ts`

```ts
  it('setField：可空字段空串存成 null，必填字段留空串', () => {
    const store = useIpStore()
    store.setField('tone', '')
    expect(store.draft.tone).toBeNull()
    store.setField('name', '')
    expect(store.draft.name).toBe('')
  })

  it('setField 会排期一次预览', async () => {
    previewMock.mockResolvedValue({ system: 's', constraint: 'c', history: 'h', current: 'c2', full: 'f' })
    const store = useIpStore()
    store.setField('tone', '冷静')
    expect(previewMock).not.toHaveBeenCalled()
    vi.advanceTimersByTime(300)
    await Promise.resolve()
    expect(previewMock).toHaveBeenCalledTimes(1)
  })
```

### B5（S6）`docs/superpowers/specs/2026-12-10-person-ip-content-closed-loop-design.md`：IPC 表

表里 `save_ip_profile` 一行改成：

| `save_ip_profile` | profile | IpProfile | 新建或更新人设（返回**落库后**的那一份，含 id 与时间戳） |

并在 `list_ips` 之后补一行：

| `preview_prompt` | profile, directives | PromptPreview | 预览四段提示词（profile 可传**未保存的草稿**） |

表下方加一段注记（**S2 开工必读**）：

> **参数名说明**：本表列的是 **Rust 侧的 snake_case 字段名**。
> 前端 `invoke` 用的键是 **camelCase**（tauri-macros 默认 `argument_case = ArgumentCase::Camel`），
> 实体字段本身也由 serde `rename_all = "camelCase"` 转成 camelCase。
> 对应关系：`ip_id → ipId`、`article_id → articleId`、`material_id → materialId`、
> `prompt_id → promptId`、`record_id → recordId`、`id` 不变、`profile` 不变。
> 写新命令时前端发出去的键名对不上，后端只会报 “missing required key …” 或**静默丢成 None**。

---

## 验收

```bash
cargo test --manifest-path src-tauri/Cargo.toml          # 全绿（基线 75，本单新增 5 条 → 80）
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings   # 退出码 0
pnpm test                                                  # 全绿（基线 11，本单新增 3 条 → 14）
pnpm typecheck                                             # 零错误
```

新增测试清单（Rust 5 条 / 前端 3 条）：

| 文件 | 测试 |
|---|---|
| `src-tauri/src/domain/prompt.rs` | `user_content_containing_placeholders_is_not_resubstituted`、`system_segment_does_not_contain_profile_name` |
| `src-tauri/src/domain/ip_profile.rs` | `concurrent_saves_do_not_exhaust_the_pool`、`validate_rejects_overlong_fields`、`optional_fields_are_trimmed_and_blank_becomes_null` |
| `src/api/__tests__/ip.test.ts` | `get_ip_profile 把 id 放进具名参数` |
| `src/stores/__tests__/ip.test.ts` | `setField：可空字段空串存成 null，必填字段留空串`、`setField 会排期一次预览` |

---

## 补充：S1 切片终审复核（2026-12-11）

终审代理在跑完整片复核时，被 token 额度上限中断（HTTP 429），停在最后一步：
「实测把 `domain` 加进 `OPTIONAL_FIELDS`，前端测试是否仍全绿」。
这一步后来由控制端直接查证完成，结论是**测试会红——但只有在补齐之后才红**。

### Nit 6 的说法需要收窄

Nit 6 原话：前端那条 S2 的护栏测试「已经钉住了『别把必填字段置成 null』这个真正会出事的后果」。

**实测（补齐前）**：护栏测试只断言了 `tone`（可空）和 `name`（必填）两个字段，
必填三字段里的 `domain` / `persona` **没有任何断言**。
而 `setField` 的写入是 `(draft.value as unknown as Record<string, unknown>)[key] = next`——
经 `unknown` 过渡，**TypeScript 编译器不会拦**。

于是把 `domain` 加进 `OPTIONAL_FIELDS` 后：
- 11 条前端测试**依然全绿**（护栏没生效）
- `domain` 变成 `null` → 发到后端 → Rust 侧 `IpProfile.domain: String`（非 `Option`）
  → serde 报 `invalid type: null, expected a string`
- 报错信息看不出是哪个字段，错误在现场完全错位

即：Nit 6 的结论方向对（不需要第三张映射表），但**「已被钉住」这个措辞当时只对 `name` 成立**。

### 处置

改测试，不改实现（实现的规则本身是对的）：

```ts
    for (const key of ['name', 'domain', 'persona'] as const) {
      store.setField(key, '')
      expect(store.draft[key], `必填字段 ${key} 的空串不应存成 null`).toBe('')
    }
```

**证伪验证**：临时把 `domain` 加进 `OPTIONAL_FIELDS` →

```
AssertionError: 必填字段 domain 的空串不应存成 null: expected null to be ''
 ❯ src/stores/__tests__/ip.test.ts:86:60
```

RED，且报错直接点名是哪个字段。还原后 `pnpm test` 15 条全绿、`pnpm typecheck` 零错误。

**这条护栏的边界**：Rust 侧 `IpProfile` 新增必填字段时，前端这个列表要同步更新——
测试里已写明。列表化的必填字段清单是第 N 处「必填字段」表述，但它是**测试断言**，
不是运行时映射表，不参与业务判断，所以不违反 Nit 6 的结论。
