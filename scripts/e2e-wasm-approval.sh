#!/usr/bin/env bash
# WASM 审批闭环：收到 ApprovalRequested 显示按钮 → 点击批准 → ApprovalResolved 清除。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

cargo build --quiet -p chorus-daemon -p chorus-cli
tmp="$(mktemp -d /tmp/chorus-e2e-wasm-approval.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q "READY http" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q "READY http" "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }
http=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
ws=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)

session=$(./target/debug/chorus-cli --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'wasm approval\n'; sleep 120" --agent claude --workspace /tmp)
sleep 0.6
./target/debug/chorus-cli --socket "$tmp/d.sock" approval "$session" "write outside workspace" >/dev/null

script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 120) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(250); }
    return false;
  };
  if (!(await wait(() => (window.s7_sessions_text ? window.s7_sessions_text() : '').length > 0))) {
    return 'FAIL no-sessions';
  }
  window.s7_select(0);
  if (!(await wait(() => (window.s7_approval_text ? window.s7_approval_text() : '').includes('需审批')))) {
    return 'FAIL no-approval ' + (window.s7_approval_text ? window.s7_approval_text() : '');
  }
  const box = document.getElementById('approval');
  if (!(await wait(() => box.querySelectorAll('button').length >= 2))) {
    return 'FAIL no-buttons';
  }
  box.querySelectorAll('button')[0].click();
  if (!(await wait(() => (window.s7_approval_text ? window.s7_approval_text() : '') === ''))) {
    return 'FAIL not-resolved';
  }
  return 'step-wasm-approval-resolved';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http}/static/index.html?ws=ws://${ws}&token=web-token" \
  "$script" "" "!!window.s7_approval_text" >"$tmp/cdp.out" 2>"$tmp/cdp.err" \
  || { echo "WASM 审批场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

./target/debug/chorus-cli --socket "$tmp/d.sock" events "$session" | grep -q "ApprovalResolved" \
  || { echo "事件流未记录 ApprovalResolved"; exit 1; }

# 第二轮：拒绝路径（按钮二 = 拒绝），事件负载 approved=false
./target/debug/chorus-cli --socket "$tmp/d.sock" approval "$session" "second request (deny)" >/dev/null
deny_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 120) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(250); }
    return false;
  };
  if (!(await wait(() => (window.s7_sessions_text ? window.s7_sessions_text() : '').length > 0))) return 'FAIL no-sessions';
  window.s7_select(0);
  if (!(await wait(() => (window.s7_approval_text ? window.s7_approval_text() : '').includes('需审批')))) return 'FAIL no-approval';
  const box = document.getElementById('approval');
  if (!(await wait(() => box.querySelectorAll('button').length >= 2))) return 'FAIL no-buttons';
  box.querySelectorAll('button')[1].click();
  if (!(await wait(() => (window.s7_approval_text ? window.s7_approval_text() : '') === ''))) return 'FAIL not-resolved';
  return 'step-wasm-approval-denied';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http}/static/index.html?ws=ws://${ws}&token=web-token" \
  "$deny_script" "" "!!window.s7_approval_text" >"$tmp/cdp-deny.out" 2>"$tmp/cdp-deny.err" \
  || { echo "WASM 拒绝场景失败"; tail -8 "$tmp/cdp-deny.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp-deny.out" | tail -1
./target/debug/chorus-cli --socket "$tmp/d.sock" events --json "$session" >"$tmp/events.jsonl"
python3 - "$tmp/events.jsonl" <<'PY'
import json, sys
records = [json.loads(line) for line in open(sys.argv[1], encoding="utf-8") if line.strip()]
resolved = [
    r["event"]["ApprovalResolved"]
    for r in records
    if "ApprovalResolved" in r.get("event", {})
]
approved_flags = [item["approved"] for item in resolved]
assert True in approved_flags, approved_flags
assert False in approved_flags, approved_flags
print(f"approval-events-ok: approved_flags={approved_flags}")
PY

echo "e2e-wasm-approval OK: WASM 审批闭环（批准 + 拒绝）事件负载均验证通过"
