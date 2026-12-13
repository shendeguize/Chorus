#!/usr/bin/env bash
# 交互元素可达性：界面上「看起来能点/能按」的东西，必须真的有处理器。
#
# 动机：v0.9.41 发现 `H` 键被绑定两次（导出 HTML / 切换历史会话），
# 后写分支永远不可达 —— 历史会话功能在桌面完全用不了，
# 而所有「字符串存在性」门禁都通过了。
# 本检查看的是**有没有把处理器接上**，不是有没有出现某个词。
set -euo pipefail
cd "$(dirname "$0")/.."

fail=0

# 1) Web：每个 <button id="x"> 都必须有 onclick 绑定（$("x") 或 getElementById("x")）
python3 - <<'PY' || fail=1
import re, sys, pathlib
s = pathlib.Path('crates/chorus-daemon/web/index.html').read_text()
buttons = set(re.findall(r'<button[^>]*id="([a-z-]+)"', s))
bound = set(re.findall(r'\$\("([a-z-]+)"\)\.onclick', s)) | \
        set(re.findall(r'getElementById\("([a-z-]+)"\)\.onclick', s))
unbound = sorted(buttons - bound)
if unbound:
    print(f"FAIL Web 按钮没有处理器: {unbound}")
    sys.exit(1)
print(f"ok   Web 按钮全部有处理器（{len(buttons)} 个）")
PY

# 2) 桌面：同名单字母键不能绑定两次（后写的分支永远不可达）
python3 - <<'PY' || fail=1
import re, sys, pathlib
from collections import Counter
s = pathlib.Path('crates/chorus-desktop/src/app.rs').read_text()
keys = []
for line in s.split('\n'):
    t = line.strip()
    m = re.match(r'"([a-zA-Z])" if shortcut_ok', t)
    if m:
        keys.append(m.group(1))
dupes = {k: v for k, v in Counter(keys).items() if v > 1}
if dupes:
    print(f"FAIL 桌面同名单字母键被绑定多次（后写分支不可达）: {dupes}")
    sys.exit(1)
print(f"ok   桌面单字母键无冲突（{len(keys)} 个）")
PY

# 3) TUI：同一 guard 条件下的同键不能重复（不同 guard 允许，属于状态机）
python3 - <<'PY' || fail=1
import re, sys, pathlib
from collections import Counter
s = pathlib.Path('crates/chorus-tui/src/main.rs').read_text()
pairs = []
for line in s.split('\n'):
    m = re.match(r'\s*KeyCode::Char\(\'([a-zA-Z])\'\)(.*)$', line)
    if m:
        guard = m.group(2).strip()
        pairs.append((m.group(1), guard))
dupes = {k: v for k, v in Counter(pairs).items() if v > 1}
if dupes:
    desc = {f"{k[0]} if {k[1][:40]}": v for k, v in dupes.items()}
    print(f"FAIL TUI 同 guard 同键重复: {desc}")
    sys.exit(1)
print(f"ok   TUI 按键无同 guard 冲突（{len(pairs)} 个绑定）")
PY

[ "$fail" = "0" ] && echo "ok   交互元素可达性"
exit "$fail"
