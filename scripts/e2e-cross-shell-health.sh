#!/usr/bin/env bash
# 跨壳一致性：同一会话的「成果数 / 审批提示 / 健康徽章」在 CLI/桌面/TUI/Web/WASM 五端一致。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

# 桌面壳依赖 gpui，在 Linux 上编译不过（上游 xattr，见 ADR 0013）。
# 该脚本本身跨端可跑，所以按平台决定是否带上 desktop。
if [ "$(uname -s)" = "Darwin" ]; then
  cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui -p chorus-desktop
else
  cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
fi
CLI=./target/debug/chorus-cli
tmp="$(mktemp -d /tmp/chorus-e2e-cross-health.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q "READY http" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q "READY http" "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }
http=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
ws=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)

session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf '测试通过：中文输出\\n\\n'; printf '\\$ cargo test --workspace\\ntest result: ok. 139 passed\\n\\n'; printf '\\$ ./scripts/check-docs.sh\\ncheck-docs OK\\n'; sleep 120" \
  --agent claude --workspace /tmp)
$CLI --socket "$tmp/d.sock" approval "$session" "write outside workspace" >/dev/null
sleep 1.2

# 1) CLI 导出：成果数 = 2
$CLI --socket "$tmp/d.sock" export-results --to "$tmp/results.md" >/dev/null
cli_results=$(grep -c "^## 成果（" "$tmp/results.md" || true)
cli_titles=$(python3 - "$tmp/results.md" <<'PY'
import sys
text = open(sys.argv[1], encoding="utf-8").read()
count = 0
in_section = False
for line in text.splitlines():
    if line.startswith("## 成果（"):
        in_section = True
        continue
    if line.startswith("## "):
        in_section = False
    elif in_section and line.startswith("- "):
        count += 1
print(count)
PY
)
[ "$cli_titles" = "2" ] || { echo "CLI 成果数应为 2，实际 $cli_titles"; cat "$tmp/results.md"; exit 1; }

# 2) 桌面 probe：results_count = 2
#    Linux 上没有桌面壳（gpui 依赖，ADR 0013），跳过本段而不是失败。
if [ "$(uname -s)" = "Darwin" ]; then
  ./target/debug/chorus-desktop --socket "$tmp/d.sock" --probe >"$tmp/probe.json"
  python3 - "$tmp/probe.json" <<'PY'
import json, sys
data = json.load(open(sys.argv[1], encoding="utf-8"))
row = data["sessions"][0]
assert row["results_count"] == 2, row
print(f"desktop-health-ok: results={row['results_count']}")
PY
else
  echo "（跳过桌面 probe：本平台无桌面壳）"
fi

# 3) TUI 快照：会话行 ✓2 + 成果面板 2 项
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 300 --results >"$tmp/tui.txt" 2>&1 || true
plain=$(tr -d ' ' <"$tmp/tui.txt")
echo "$plain" | grep -qE "✓2" || { echo "TUI 健康徽章缺 ✓2"; head -6 "$tmp/tui.txt"; exit 1; }
echo "$plain" | grep -q "成果（2）" || { echo "TUI 成果面板数量不符"; head -8 "$tmp/tui.txt"; exit 1; }

# 4) Web：会话行 ✓2 / 成果列表 2 项 / 审批提示
web_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 100) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(300); }
    return false;
  };
  if (!(await wait(() => (document.getElementById('sessions')?.textContent || '').includes('✓2')))) {
    return 'FAIL session-badge';
  }
  if (!(await wait(() => (document.getElementById('results-list')?.textContent || '').includes('测试通过')))) {
    return 'FAIL results';
  }
  if (!(await wait(() => (document.getElementById('status')?.textContent || '').includes('需审批')))) {
    return 'FAIL approval';
  }
  // 新建会话面板：agent 选项来自 daemon 探测
  const select = document.getElementById('agent-select');
  if (!(await wait(() => select && select.options.length >= 2))) return 'FAIL agent-select';
  const options = [...select.options].map((option) => option.textContent).join('|');
  if (!options.includes('claude-code') || !options.includes('codex')) {
    return 'FAIL agent-options:' + options;
  }
  // V2：8 适配器目录 + description + 未安装 disabled
  if (!(await wait(() => select.options.length >= 9))) return 'FAIL agent-catalog:' + select.options.length;
  if (!options.includes('claude-acp') || !options.includes('cursor-cli') || !options.includes('goose')) {
    return 'FAIL agent-catalog-ids:' + options;
  }
  if (!options.includes('Anthropic Claude Code')) return 'FAIL agent-desc:' + options;
  if (!options.includes('ACP')) return 'FAIL agent-acp-tag:' + options;
  const missingOpt = [...select.options].find((option) => option.textContent.includes('未安装'));
  if (missingOpt && !missingOpt.disabled) return 'FAIL agent-missing-enabled:' + missingOpt.textContent;
  const refreshBtn = document.getElementById('agents-refresh');
  if (!refreshBtn) return 'FAIL agents-refresh-btn';
  refreshBtn.click();
  if (!(await wait(() => select.options.length >= 9))) return 'FAIL agents-refresh-noop';
  // 用 shell 选项创建会话（不启动真实 agent，避免消耗额度）
  const sessionsBefore = (document.getElementById('sessions')?.textContent || '').length;
  select.value = 'shell';
  document.getElementById('new-session-btn').click();
  if (!(await wait(() => (document.getElementById('new-session-status')?.textContent || '').includes('已创建')))) {
    return 'FAIL web-create';
  }
  if (!(await wait(() => (document.getElementById('sessions')?.textContent || '').length > sessionsBefore))) {
    return 'FAIL web-create-list';
  }
  // 跨会话搜索：页面内应能搜到会话输出
  const gsInput = document.getElementById('global-search');
  const gsBtn = document.getElementById('global-search-btn');
  if (!gsInput || !gsBtn) return 'FAIL no-global-search';
  gsInput.value = '测试通过';
  gsBtn.click();
  if (!(await wait(() => (document.getElementById('global-search-status')?.textContent || '').includes('命中')))) {
    return 'FAIL global-search-status';
  }
  const gsRows = [...document.querySelectorAll('#global-search-results > div')].map((r) => r.textContent);
  if (gsRows.length < 1) return 'FAIL global-search-rows:' + JSON.stringify(gsRows);
  return 'step-web-health,step-web-search';
})()"
# cdp-drive 在找不到 Chrome 时以退出码 3 结束 —— 那是「环境缺浏览器」，
# 应跳过 Web 检查而不是判定为一致性失败（CI 的 ubuntu 镜像默认没有 Chrome）。
set +e
node scripts/cdp-drive.mjs script "http://${http}/?token=web-token&session=${session}" \
  "$web_script" "" "!!document.getElementById('sessions')" >"$tmp/web.out" 2>"$tmp/web.err"
cdp_rc=$?
set -e
if [ "$cdp_rc" -eq 3 ]; then
  echo "（跳过 Web 一致性检查：本机无 Chrome/Chromium）"
elif [ "$cdp_rc" -ne 0 ]; then
  echo "Web 健康一致性失败"; tail -8 "$tmp/web.err"; exit 1
fi
grep -o "CDP-PASS.*" "$tmp/web.out" | tail -1

# 5) WASM：会话行 ✓2 / 成果摘要 / 审批提示
wasm_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 100) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(300); }
    return false;
  };
  if (!(await wait(() => (window.s7_sessions_text ? window.s7_sessions_text() : '').includes('✓2')))) {
    return 'FAIL session-badge';
  }
  if (!(await wait(() => (window.s7_results_text ? window.s7_results_text() : '').includes('测试通过')))) {
    return 'FAIL results';
  }
  if (!(await wait(() => (window.s7_approval_text ? window.s7_approval_text() : '').includes('需审批')))) {
    return 'FAIL approval';
  }
  // agent 列表来自 daemon 探测；用 shell 选项创建会话
  const agents = () => (window.s7_agents_text ? window.s7_agents_text() : '');
  if (!(await wait(() => agents().includes('claude-code') && agents().includes('codex')))) {
    return 'FAIL wasm-agents:' + agents();
  }
  await sleep(400);
  const select = document.getElementById('wasm-agent-select');
  if (!select || select.options.length < 2) return 'FAIL wasm-agent-select';
  const rowsBefore = (window.s7_sessions_text ? window.s7_sessions_text() : '').split('\n').filter(Boolean).length;
  select.value = 'shell';
  const wsInput = document.getElementById('wasm-workspace');
  if (wsInput) wsInput.value = '/tmp/e2e-wasm-ws';
  document.getElementById('wasm-agent-create').click();
  if (!(await wait(() => (window.s7_sessions_text ? window.s7_sessions_text() : '').split('\n').filter(Boolean).length > rowsBefore))) {
    return 'FAIL wasm-create';
  }
  // 创建后的状态文案必须从「正在创建…」变成「已创建 <id>」。
  // v0.9.163 之前 wasm-agent-status 只写「正在创建…」永不更新（与 Web prune 同坑）。
  const st = document.getElementById('wasm-agent-status');
  if (!(await wait(() => (st?.textContent || '').includes('已创建')))) {
    return 'FAIL wasm-create-status: ' + (st?.textContent || '(empty)');
  }
  return 'step-wasm-health,step-wasm-create-status';
})()"
node scripts/cdp-drive.mjs script "http://${http}/static/index.html?ws=ws://${ws}&token=web-token" \
  "$wasm_script" "" "!!window.s7_sessions_text" >"$tmp/wasm.out" 2>"$tmp/wasm.err" \
  || { echo "WASM 健康一致性失败"; tail -8 "$tmp/wasm.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/wasm.out" | tail -1
./target/debug/chorus-cli --socket "$tmp/d.sock" --json list >"$tmp/sessions.json"
python3 - "$tmp/sessions.json" <<'PY'
import json, sys
rows = json.load(open(sys.argv[1], encoding="utf-8"))
workspaces = [row.get("workspace") for row in rows if row.get("agent") == "wasm"]
assert "/tmp/e2e-wasm-ws" in workspaces, workspaces
print(f"wasm-workspace-ok: {sorted(set(workspaces))}")
PY

# 6) agent 探测：CLI 能列出本机适配器（已安装/版本）
./target/debug/chorus-cli --socket "$tmp/d.sock" agents >"$tmp/agents.txt"
# 断言的是「CLI 能列出全部 8 个适配器及其状态」，**不依赖本机是否真的装了某个 agent**
# —— CI runner 上一个 agent 都没装，但 missing 状态同样是有效输出。
# 用 [[:space:]] 而不是 \t：BSD/GNU grep 对 \t 转义的处理不一致，曾导致 CI 误判缺失。
agent_lines=$(grep -cE "[[:space:]](installed|missing)[[:space:]]" "$tmp/agents.txt" || true)
[ "${agent_lines:-0}" -ge 8 ] \
  || { echo "agents 输出不完整（应列出 8 个适配器，实际 ${agent_lines:-0} 行）"; cat "$tmp/agents.txt"; exit 1; }
for a in claude-code codex claude-acp cursor-cli opencode gemini-cli crush goose; do
  grep -qE "^${a}[[:space:]]+(installed|missing)" "$tmp/agents.txt" \
    || { echo "agents 命令缺少 $a"; cat "$tmp/agents.txt"; exit 1; }
done
echo "agents-ok: $(tr '\n' ';' <"$tmp/agents.txt")"

# list health 缓存正确性：新增成果后计数必须更新（缓存按内存事件序号失效）
hc=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf '\$ t1\ntest result: ok. 150 passed\n\n'; while read _x; do printf '\$ t2\ntest result: ok. 2 passed\n\n'; done" \
  --agent health-cache --workspace /tmp)
sleep 1.2
before=$($CLI --socket "$tmp/d.sock" --json list --health | python3 -c "
import json,sys
rows=json.load(sys.stdin)
print(next((r.get('results_count', -1) for r in rows if r['id']=='$hc'), -1))" 2>/dev/null)
[ "$before" -ge 1 ] || { echo "初始成果计数异常: $before"; exit 1; }
$CLI --socket "$tmp/d.sock" send "$hc" $'go\n' >/dev/null
for _ in $(seq 1 20); do
  sleep 0.5
  after=$($CLI --socket "$tmp/d.sock" --json list --health | python3 -c "
import json,sys
rows=json.load(sys.stdin)
print(next((r.get('results_count', -1) for r in rows if r['id']=='$hc'), -1))" 2>/dev/null)
  [ "${after:-0}" -gt "${before:-0}" ] && break
done
after=$($CLI --socket "$tmp/d.sock" --json list --health | python3 -c "
import json,sys
rows=json.load(sys.stdin)
print(next((r.get('results_count', -1) for r in rows if r['id']=='$hc'), -1))" 2>/dev/null)
[ "$after" -gt "$before" ] || { echo "缓存未失效（${before} → ${after}）"; exit 1; }
echo "health-cache-ok: 新增成果后计数从 ${before} 更新到 ${after}"

# 审计写入：策略变更后必须有记录（此前插件之外的动作完全不写审计）
au_daemon_dir="$tmp/audit-data"
mkdir -p "$au_daemon_dir"
./target/debug/chorus-daemon --socket "$tmp/au.sock" --data-dir "$au_daemon_dir" >"$tmp/au.log" 2>&1 &
au_pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/au.log" 2>/dev/null && break; sleep 0.1; done
python3 - "$tmp/au.sock" <<'PY'
import json, socket, sys
c = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); c.connect(sys.argv[1])
buf = b""
def call(p):
    global buf
    c.sendall((json.dumps(p) + "\n").encode())
    while b"\n" not in buf:
        buf += c.recv(1 << 20)
    line, rest = buf.split(b"\n", 1); buf = rest
    return json.loads(line)
call({"cmd": "approval-policy", "action": "allow", "workspace": "/tmp"})
lines = call({"cmd": "audit", "limit": 20}).get("unified") or call({"cmd": "audit", "limit": 20}).get("entries") or []
sys.exit(0 if len(lines) >= 1 else 1)
PY
[ $? -eq 0 ] || { echo "策略变更未写入审计"; kill "$au_pid" 2>/dev/null; exit 1; }

# 审批策略：allow 后必须出现在 list 中，deny 后消失（桌面 P 面板依赖这条链路）
python3 - "$tmp/au.sock" <<'PY'
import json, socket, sys
c = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); c.connect(sys.argv[1])
buf = b""
def call(p):
    global buf
    c.sendall((json.dumps(p) + "\n").encode())
    while b"\n" not in buf:
        buf += c.recv(1 << 20)
    line, rest = buf.split(b"\n", 1); buf = rest
    return json.loads(line)
ws = "/tmp/policy-e2e"
after_allow = call({"cmd": "approval-policy", "action": "allow", "workspace": ws})["policy"]
if ws not in after_allow:
    print("allow 后策略未生效:", after_allow); sys.exit(1)
after_deny = call({"cmd": "approval-policy", "action": "deny", "workspace": ws})["policy"]
if ws in after_deny:
    print("deny 后策略仍存在:", after_deny); sys.exit(1)
print("policy-toggle-ok: allow/deny 生效且可查询")
PY
# 存储统计必须带磁盘剩余（磁盘写满会让 daemon 静默失败，本项目踩过 3 次）
python3 - "$tmp/au.sock" <<'PY'
import json, socket, sys
c = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); c.connect(sys.argv[1])
buf = b""
def call(p):
    global buf
    c.sendall((json.dumps(p) + "\n").encode())
    while b"\n" not in buf:
        buf += c.recv(1 << 20)
    line, rest = buf.split(b"\n", 1); buf = rest
    return json.loads(line)
r = call({"cmd": "storage"})
free = r.get("disk_free_bytes")
if free is None or free <= 0:
    print("storage 未返回磁盘剩余:", r); sys.exit(1)
print(f"storage-disk-free-ok: 存储统计含磁盘剩余 {free // (1024*1024)} MB")
PY
kill "$au_pid" 2>/dev/null || true
echo "audit-write-ok: 策略变更写入审计并可查询"

echo "e2e-cross-shell-health OK: 成果数=2、审批提示与 agent 探测在 CLI/桌面/TUI/Web/WASM 一致"
