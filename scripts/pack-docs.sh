#!/usr/bin/env bash
# 计算「从 README 出发、递归可达的文档集合」，供打包使用。
#
# 动机：v0.9.109 把手写清单换成「README 直接链接」就已经全中了 ——
# 但 README 链接的 docs/plan/status-snapshot.md 内部又链接了
# docs/plan/functional-walkthrough-2026-12-11.md，**二级引用照样丢**。
# 这里做的是传递闭包：从 README 出发，顺着链接一直走，直到没有新的为止。
set -uo pipefail
cd "$(dirname "$0")/.."

python3 - <<'PY'
import pathlib, re, os, sys

seen, todo = set(), ['README.md']
while todo:
    cur = todo.pop()
    # 规范化后去重；越界的路径不跟（防止拿到仓库外的文件）
    cur = os.path.normpath(cur)
    if cur.startswith('..') or cur in seen or not os.path.isfile(cur):
        continue
    seen.add(cur)
    base = os.path.dirname(cur)
    text = pathlib.Path(cur).read_text(errors='replace')
    for m in re.finditer(r'\]\(([a-zA-Z0-9_./-]+\.(?:md|png|jpg|svg))\)', text):
        rel = m.group(1)
        if rel.startswith(('http://', 'https://')):
            continue
        todo.append(os.path.join(base, rel))

for p in sorted(seen):
    print(p)
PY
