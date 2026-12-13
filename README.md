# 个人IP内容闭环系统 · 桌面端

Tauri 2 + Vue 3 的桌面应用：**采集公开内容 → 归类打分 → 选题 → 生成草稿 → 人工发布**。

- 技术方案：[`个人IP内容闭环系统·桌面端技术方案（Tauri 2 + Vue 3）.md`](个人IP内容闭环系统·桌面端技术方案（Tauri 2%20+%20Vue%203）.md)
- 业务方案：[`个人IP自动化内容迭代系统（完整业务方案）.md`](个人IP自动化内容迭代系统（完整业务方案）.md)
- 实施计划：[`docs/superpowers/plans/2026-12-10-s2-material-collect.md`](docs/superpowers/plans/2026-12-10-s2-material-collect.md)

自动化只做到**公开评论抓取**为止：不做自动发布，不抓需要登录的页面。
内容产出与发布环节保留两个人工卡点（人工选题点选 / 人工发布执行）。

---

## 环境要求

| 工具 | 版本 | 说明 |
|---|---|---|
| Node.js | ≥ 20 | 前端构建 |
| pnpm | ≥ 9 | **只用 pnpm**（本机 npm 有问题，一律不用） |
| Rust | stable（≥ 1.82） | `rustup` 管理 |
| **MSVC Build Tools + Windows SDK** | 2022 | **Rust 链接阶段必需**，见下节 |

---

## Rust 工具链（Windows 上最容易踩坑的一节）

Rust 在 Windows 默认用 `x86_64-pc-windows-msvc` 目标，**链接阶段需要**：

- MSVC 的 `link.exe`
- Windows SDK 的导入库（`kernel32.lib`、`ucrt.lib`、`libcmt.lib` …）

缺了它们，**`cargo check` 能过，但 `cargo build` / `cargo test` 一定在链接阶段炸**：

```
error: linking with `link.exe` failed: exit code: 1
```

### 本机的安装位置

**装在 D 盘**（C 盘空间有限）：

```
D:\VSBuildTools\
```

安装用的是 `winget`（静默、不需要点任何按钮）：

```bash
winget install --id Microsoft.VisualStudio.2022.BuildTools --exact \
  --accept-package-agreements --accept-source-agreements \
  --override "--quiet --wait --norestart --nocache --installPath D:/VSBuildTools --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

只装了 **VCTools 工作负载**（MSVC 编译器 + Windows SDK），没装 IDE。

> **重装 / 换机器时照抄上面这条命令即可。** `--installPath` 决定落盘位置，
> `--nocache` 不留安装包缓存（省几 GB），`--includeRecommended` 会把
> Windows SDK 一起带上——**少了 SDK 一样链接不过**。

> **⚠️ Windows SDK 落在 C 盘，改不了。**
> `--installPath` 只管 **Build Tools 自己**（`D:\VSBuildTools`，约 3 GB）。
> **Windows SDK**（`kernel32.lib` / `ucrt.lib` 这些导入库）是另一个安装包，
> 它的路径由 VS 安装器写死：
>
> ```
> C:\Program Files (x86)\Windows Kits\10\
> ```
>
> 没有任何参数能把 SDK 挪走——它必须待在「所有用户」的位置，
> MSVC 的链接器按固定路径去找那些 `.lib`。SDK 本体不大（几百 MB），
> 真正占地方的 3 GB 是 D 盘上的编译器与工具链。

**本机实测装好的版本**：

| 组件 | 版本 | 位置 |
|---|---|---|
| MSVC 编译器 | 14.44.35207 | `D:\VSBuildTools\VC\Tools\MSVC\14.44.35207\` |
| Windows SDK | 10.0.26100.0 | `C:\Program Files (x86)\Windows Kits\10\` |

### Git Bash 下的坑：PATH 里的 `link.exe`

Git for Windows 自带 coreutils 的 `link.exe`（在 `/usr/bin/link.exe`）。
它**不是链接器**，只是名字撞了。而 **Git 的目录在 PATH 里排在前面时，
cargo 会把它当成 MSVC 链接器调用**，报错长这样：

```
= note: Non-UTF-8 output: link: missing operand after '\xff\xfe'
Try 'link --help' for more information.
```

两个办法，任选其一：

1. **用 cmd / PowerShell 跑 cargo**（最省事——那两个 shell 的 PATH 里没有 Git 的 `/usr/bin`）；
2. 或者在 Git Bash 里把 MSVC 的链接器目录**放到 PATH 最前面**：

   ```bash
   # 版本号随安装变，用 ls 查
   ls /d/VSBuildTools/VC/Tools/MSVC/
   export PATH="/d/VSBuildTools/VC/Tools/MSVC/<版本号>/bin/Hostx64/x64:$PATH"
   ```

### 验证工具链

```bash
cd src-tauri
cargo check --tests --offline   # 不需要链接器：Rust 源码本身有没有问题
cargo test --offline            # 需要链接器
```

**`cargo check` 通过不等于测试跑过了**——它只做类型检查，不链接、不执行。
报告测试结果时必须区分这两者，不能拿 `cargo check` 冒充 `cargo test`。

**在 Git Bash 里跑 `cargo test` 之前，先把 MSVC 的链接器目录放到 PATH 最前面**：

```bash
export PATH="/d/VSBuildTools/VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64:$PATH"
cd src-tauri && cargo test --offline
```

不加这一行，cargo 会捡到 Git 自带的 `/usr/bin/link.exe`（GNU coreutils 的
`link`，不是链接器），报 `link: missing operand after '\xff\xfe'`。

**本机 2026-12-13 实测**：加上这行 PATH 后 `cargo test --offline` 全部通过
（291 + 4 + 2 + 4 = **301 条**）。

---

## 常用命令

### 前端

```bash
pnpm install
pnpm dev          # vite dev server（1420 端口）
pnpm typecheck    # vue-tsc --noEmit
pnpm test         # vitest run
pnpm build        # 构建前端产物到 dist/
pnpm tauri dev    # 起桌面应用
```

### 后端

```bash
cd src-tauri
cargo check --tests --offline
cargo test --offline
```

### 计划与代码同步

计划文档（`docs/superpowers/plans/*.md`）里的代码块是**逐字**的源码。
实现跑偏时文档会悄悄变成「过期说明书」，用这个脚本把**仓库里的真实文件**
同步回计划里：

```bash
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md          # 写入
python tools/sync_plan_code.py docs/superpowers/plans/2026-12-10-s2-material-collect.md --check  # 只检查（退出码 0 = 一致）
```

**只同步标了 `Create` 的代码块**（Modify 的代码块是局部的、逐步演进的，
整文件替换会把别的内容抹掉）。同步要求代码块的**首行**与仓库文件的**首行**完全一致，
所以**一个被同步的文件，它的首行永远不能改**。

---

## 目录结构

```
src/                     前端（Vue 3 + TS）
  api/                   invoke 封装、事件订阅
    client.ts            withToast：统一的错误处理（英文原文只进控制台）
  stores/                Pinia store
  pages/                 页面
  types/models.ts        前后端共享的类型（camelCase）
src-tauri/               后端（Rust 2024）
  src/
    commands/            命令：参数校验 + 编排（**不写 SQL**）
    domain/              业务与数据访问（**SQL 只许出现在 domain/<entity>.rs**）
    infra/               基础设施：连接池、迁移、HTTP、钥匙串、配置文件
    models.rs            前后端共享的结构体
  migrations/            SQLite 迁移（001 之后只能新增 002_*.sql、003_*.sql…）
  tests/                 集成测试
tools/sync_plan_code.py  计划 ↔ 代码同步脚本
docs/superpowers/plans/  实施计划
```

---

## 开发约定

这几条是踩过坑之后定下来的，改代码时请遵守：

- **界面文案与代码注释里不许出现「IP」二字**，一律写「个人品牌」「人设」「创作者」。
  允许的例外只有这些既有标识：字段名 `ip_id` / `ipId`、表名 `ip_profile`、
  服务名 `com.lumen.personip`、UA 里的 `LumenPersonIP`。
- **错误文案用半角冒号「: 」，进度文案用全角「：」**。冒号后面是「出了什么问题」
  用半角，是「具体是什么」用全角。同一屏上不混用。
- **原始英文错误不许直出用户**。后端用 `infra::db::brief_db_error(&e)` 之类
  的包装把 SQLite / 第三方库的原文换成中文；前端 `withToast` 兜底，
  英文原文只 `console.error`。
- **插 SQL 一律不写 `created_at` / `updated_at` 两列**（数据库自己填）；
  UPDATE 要显式写 `updated_at = datetime('now','localtime')`。
- **`domain/**` 里不许 `use tauri::`**；`infra/db.rs` 只管连接池与迁移。
- **写库的连接必须来自连接池**（`infra::db::conn`），或自己开过
  `PRAGMA foreign_keys = ON`。
- **`cargo fmt` 不是门禁**（本仓库不是 fmt-clean 的），不要拿它当验收标准。
- **测试要真的在守东西**：新增的守卫型用例，改掉实现后必须**亲眼看到它变红**。
  「用例全绿」不等于「用例有效」——本项目已经因为这个漏掉过一个真实缺陷。
