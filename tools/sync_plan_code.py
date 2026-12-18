#!/usr/bin/env python3
"""把计划文档里的代码块同步成仓库里的真实文件内容。

用途：计划（`docs/superpowers/plans/*.md`）里的代码块是**逐字**的源码。
实现跑偏时文档会悄悄变成「过期说明书」；这个脚本按计划里声明的
「创建哪个文件」把代码块整体替换成该文件的当前内容。

归属判定：**代码块前面最近的一个文件标记**。
标记有三种写法：
    - Create: `path`        （Files: 清单里）
    - 创建 `path`：          （步骤正文里）
    - `path` 改成：          （步骤正文里，Modify 用）

只同步 **Create** 标记指向的文件：
- Modify 的代码块是**局部**的（只贴改动的那几行），整文件替换会把别的内容抹掉；
- 同一个文件在计划里出现多次（`domain/mod.rs`、`models.rs`……）时，
  各处代码块是**逐步演进**的，全量替换会把「未来状态」抹成「当前状态」。

**每个 Create 文件只有第一个代码块参与同步**：
Create 标记后面紧跟的那块就是「整个文件」，
再往后的块多半是「在这个文件里加这段」的局部片段——**局部片段不许被整文件替换掉**。
（局部片段即使首行碰巧与仓库文件首行相同，也一律跳过。）

安全性：只有当代码块首行与仓库文件首行**完全一致**时才替换，
否则跳过（宁可不同步，也不要同步错文件）。

换行注意：`core.autocrlf=true` → 工作区文件是 CRLF、blob 是 LF。
读用通用换行，写固定 LF，否则 ```rust 的围栏标记对不上。

用法:
    python tools/sync_plan_code.py <plan.md>          # 写入
    python tools/sync_plan_code.py <plan.md> --check  # 只报告
"""
import io
import os
import re
import sys

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# (行内正则, 是否算「创建」)
MARKER_RES = [
    (re.compile(r"^-\s*Create:\s*`([^`]+)`"), True),
    (re.compile(r"^-\s*(?:Modify|Test):\s*`([^`]+)`"), False),
    (re.compile(r"^创建\s*`([^`]+)`[：:]"), True),
    (re.compile(r"^`([^`]+)`\s*(?:改成|改为)"), False),
]

CODE_FENCE_LANGS = ("rust", "ts", "vue", "json", "sql")


def read(path):
    with io.open(path, encoding="utf-8", newline=None) as f:
        return f.read().replace("\r\n", "\n")


def collect_markers(plan):
    """返回 [(位置, 路径, 是否 Create)]，按位置升序。"""
    out = []
    for line_no, line in enumerate(plan.split("\n")):
        for rx, is_create in MARKER_RES:
            m = rx.match(line)
            if m:
                out.append((line_no, m.group(1), is_create))
                break
    return out


def find_blocks(plan):
    """返回 [(围栏起始行号, 内容起始行号, 内容结束行号)]（行号从 0 起）。"""
    lines = plan.split("\n")
    blocks = []
    i = 0
    while i < len(lines):
        s = lines[i].strip()
        if s.startswith("```") and s[3:].strip() in CODE_FENCE_LANGS:
            lang = s[3:].strip()
            j = i + 1
            while j < len(lines) and lines[j].strip() != "```":
                j += 1
            if j < len(lines):
                blocks.append((i, i + 1, j, lang))
                i = j + 1
                continue
        i += 1
    return blocks


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    check = "--check" in sys.argv[1:]
    if not args:
        print(__doc__)
        return 2
    plan_path = args[0]
    plan = read(plan_path)

    markers = collect_markers(plan)
    blocks = find_blocks(plan)
    lines = plan.split("\n")

    changed = []
    edits = []  # (内容起始行号, 内容结束行号, 新内容)
    seen_create = set()  # 已经同步过的 Create 文件（每个只认第一块）

    for fence_line, cs, ce, lang in blocks:
        # 找前面最近的标记
        cand = None
        for line_no, path, is_create in markers:
            if line_no < cs:
                cand = (path, is_create)
            else:
                break
        if cand is None:
            continue
        rel, is_create = cand
        if not is_create:
            continue
        # 每个 Create 文件只认**第一块**：后面的是局部片段，整文件替换会抹掉它们。
        if rel in seen_create:
            continue
        seen_create.add(rel)
        full = os.path.join(REPO_ROOT, rel)
        if not os.path.isfile(full):
            continue
        src = read(full).rstrip("\n")
        block = "\n".join(lines[cs:ce])
        if block == src:
            continue
        # 首行必须一致，否则说明归属判错了，跳过
        block_first = next((l.rstrip() for l in lines[cs:ce] if l.strip()), "")
        src_first = next((l.rstrip() for l in src.split("\n") if l.strip()), "")
        if block_first != src_first:
            continue
        edits.append((cs, ce, src))
        changed.append(rel)

    if check:
        print("需要同步:" if changed else "全部一致")
        for rel in sorted(set(changed)):
            print("  " + rel)
        return 1 if changed else 0

    if not changed:
        print("没有需要同步的代码块")
        return 0

    for cs, ce, src in sorted(edits, reverse=True):
        lines[cs:ce] = src.split("\n")
    with io.open(plan_path, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(lines))
    print("已同步: " + ", ".join(sorted(set(changed))))
    return 0


if __name__ == "__main__":
    sys.exit(main())
