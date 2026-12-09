#!/usr/bin/env bash
# WASM 壳：daemon 重启后会话显示 interrupted，页面按钮恢复并订阅新会话。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-wasm-resume SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-wasm-resume SKIP（未安装 node）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-wasm-resume.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

start_daemon() {
  ./target/debug/chorus-daemon --socket "$tmp/d.sock" --ws 127.0.0.1:0 --http 127.0.0.1:0 \
    --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
  daemon_pid=$!
  for _ in $(seq 1 60); do
    grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break
    sleep 0.1
  done
  ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
  http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
  [ -n "$ws_addr" ] && [ -n "$http_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }
}

start_daemon
old_id=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'started\n'; while read line; do printf 'echo:%s\n' \"\$line\"; done" \
  --agent wasm-resume --workspace /tmp)
[ -n "$old_id" ] || { echo "创建会话失败"; exit 1; }

kill -9 "$daemon_pid" 2>/dev/null || true
wait "$daemon_pid" 2>/dev/null || true
sleep 0.3
start_daemon

script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const sessions = () => (window.s7_sessions_text ? window.s7_sessions_text() : '');
  if (!(await wait(() => sessions().includes('interrupted')))) return 'FAIL no-interrupted; ' + sessions();
  window.s7_resume('${old_id}');
  if (!(await wait(() => sessions().includes('running')))) return 'FAIL no-running; ' + sessions();
  if (!(await wait(() => (window.s7_out() || '').includes('started')))) {
    return 'FAIL no-subscribe; raw=' + JSON.stringify((window.s7_out() || '').slice(-100));
  }
  window.s7_send('wasm-resume');
  if (!(await wait(() => (window.s7_out() || '').includes('echo:wasm-resume')))) {
    return 'FAIL no-echo; raw=' + JSON.stringify((window.s7_out() || '').slice(-100));
  }
  return 'step-interrupted-visible,step-resume-click,step-resume-interactive';
})()"

node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$script" "step-interrupted-visible|step-resume-click|step-resume-interactive" \
  "(window.s7_sessions_text ? window.s7_sessions_text() : '').includes('interrupted')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "WASM resume 场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

running=$($CLI --socket "$tmp/d.sock" list | awk -F'\t' '$4 == "running" {print $1; exit}')
[ -n "$running" ] && [ "$running" != "$old_id" ] || { echo "未产生恢复会话"; exit 1; }
echo "e2e-wasm-resume OK: WASM 显示 interrupted，恢复后可交互（${old_id} → ${running}）"
