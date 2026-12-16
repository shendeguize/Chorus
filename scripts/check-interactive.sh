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

# 1b) WASM：每个 <button id="x"> 也都必须有 onclick 绑定
#     v0.9.159：上面第 1 节只查了 Web 页；WASM 页的 17 个按钮从没被这条检查覆盖。
python3 - <<'PY' || fail=1
import re, sys, pathlib
s = pathlib.Path('crates/chorus-wasm/www/index.html').read_text()
buttons = set(re.findall(r'<button[^>]*id="([^"]+)"', s))
bound = set(re.findall(r'\$\("([^"]+)"\)\.onclick', s)) | \
        set(re.findall(r'getElementById\("([^"]+)"\)\.onclick', s))
unbound = sorted(buttons - bound)
if unbound:
    print(f"FAIL WASM 按钮没有处理器: {unbound}")
    sys.exit(1)
print(f"ok   WASM 按钮全部有处理器（{len(buttons)} 个）")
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

# 4) TUI：每个面板参数都必须真的能让面板出现
#    （实测 `--policy` 单独传时什么都不显示，因为面板渲染被 `if snapshot` 包着，
#     而面板参数并不隐含 snapshot —— 参数名存实亡。）
python3 - <<'PY' || fail=1
import re, sys, pathlib
src = pathlib.Path('crates/chorus-tui/src/main.rs').read_text()
# 面板参数 → 对应变量
panels = {
    '--policy': 'policy_panel',
    '--audit': 'audit_panel',
    '--plugins': 'plugins_panel',
    '--pairing': 'pairing_panel',
    '--sync': 'sync_panel',
    '--agents': 'agents_panel',
    '--results': 'results_panel',
    '--prune': 'prune_panel',
}
missing = []
for flag, var in panels.items():
    if f'"{flag}" =>' not in src:
        missing.append(f'{flag} 未解析')
        continue
    if var not in src:
        missing.append(f'{flag} 的变量 {var} 未使用')
        continue
    # 必须出现在「隐含 snapshot」的判定块里，否则该参数单独使用时面板不渲染
    anchor = src.find('// 面板参数（')
    if anchor < 0:
        missing.append(f'{flag} 缺少「面板参数隐含 snapshot」的判定块')
        continue
    end = src.find('snapshot = true;', anchor)
    if end < 0:
        missing.append(f'{flag} 判定块里没有 snapshot = true')
        continue
    block = src[anchor:end]
    if not re.search(rf'\b{var}\b', block):
        missing.append(f'{flag} 未让 snapshot 生效（单独使用时不显示面板）')
if missing:
    print("FAIL TUI 面板参数不可达:")
    for m in missing:
        print(f"  - {m}")
    sys.exit(1)
print(f"ok   TUI 面板参数都能让面板出现（{len(panels)} 个）")
PY

[ "$fail" = "0" ] && echo "ok   交互元素可达性"
exit "$fail"
