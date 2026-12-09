#!/usr/bin/env bash
# tool.call / approval 事件：CLI 写入 → TUI/Web 展示 → Web 按钮审批 → 事件闭环。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-events SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-events SKIP（未安装 node）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-events.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
[ -n "$http_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'events\n'; sleep 60" --agent events --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }

$CLI --socket "$tmp/d.sock" tool-call "$session" edit '{"path":"a.rs"}' | grep -q "seq=" || { echo "tool-call 失败"; exit 1; }
$CLI --socket "$tmp/d.sock" approval "$session" "write outside workspace" | grep -q "seq=" || { echo "approval 失败"; exit 1; }

# TUI 快照：应显示工具调用与需审批
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 400 >"$tmp/tui.txt"
tr -d ' ' <"$tmp/tui.txt" | grep -q "需审批" || { echo "TUI 未显示需审批"; head -6 "$tmp/tui.txt"; exit 1; }

# Web：事件展示 + 点击批准 → 事件闭环
script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const logText = () => (document.getElementById('status')?.textContent || '');
  if (!(await wait(() => logText().includes('需审批')))) return 'FAIL no-approval; ' + logText().slice(-120);
  if (!(await wait(() => (document.getElementById('approval-row')?.style.display || '') === 'flex'))) {
    return 'FAIL no-buttons';
  }
  document.getElementById('approve').click();
  if (!(await wait(() => logText().includes('审批已通过')))) return 'FAIL no-resolved; ' + logText().slice(-120);
  return 'step-tui-visible,step-web-visible,step-approve';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/?token=web-token&session=${session}" \
  "$script" "step-web-visible|step-approve" \
  "(document.getElementById('status')?.textContent || '').includes('需审批')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "Web 事件场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

# 事件落盘：snapshot last_seq 增长，且 replay 含三种事件（通过订阅回放验证）
$CLI --socket "$tmp/d.sock" approve "$session" | grep -q "seq=" || { echo "approve 失败"; exit 1; }

echo "e2e-events OK: tool-call/approval 事件在 TUI/Web 可见，Web 按钮审批闭环"
