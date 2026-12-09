#!/usr/bin/env bash
# WASM 壳审批入口：自动探测的审批在页面展示，点击批准后事件闭环。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-wasm-approval SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-wasm-approval SKIP（未安装 node）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-wasm-approval.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --ws 127.0.0.1:0 --http 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do
  grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break
  sleep 0.1
done
ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
[ -n "$ws_addr" ] && [ -n "$http_addr" ] || { echo "daemon 未就绪"; exit 1; }

session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'Do you trust the files in this folder?\n'; sleep 60" \
  --agent claude-code --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }
for _ in $(seq 1 50); do
  $CLI --socket "$tmp/d.sock" events "$session" | grep -q "ApprovalRequested" && break
  sleep 0.1
done

script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const approval = () => (window.s7_approval_text ? window.s7_approval_text() : '');
  if (!(await wait(() => approval().includes('需审批')))) return 'FAIL no-approval; ' + approval();
  window.s7_approval_resolve(true);
  if (!(await wait(() => approval() === ''))) return 'FAIL not-cleared; ' + approval();
  return 'step-approval-visible,step-approve';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$script" "step-approval-visible|step-approve" \
  "(window.s7_approval_text ? window.s7_approval_text() : '').includes('需审批')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "WASM 审批场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

sleep 0.3
$CLI --socket "$tmp/d.sock" events "$session" | grep -q "ApprovalResolved" || { echo "未记录 ApprovalResolved"; exit 1; }
echo "e2e-wasm-approval OK: WASM 展示审批并可批准（事件闭环）"
