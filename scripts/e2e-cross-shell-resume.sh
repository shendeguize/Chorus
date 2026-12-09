#!/usr/bin/env bash
# 跨壳中断一致性：daemon 重启后 TUI/Web/WASM 都看到 interrupted；CLI resume 后新会话三壳可见。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-cross-shell-resume SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-cross-shell-resume SKIP（未安装 node）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-xresume.XXXXXX)"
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
  --arg "printf 'before-crash\n'; while read line; do printf 'echo:%s\n' \"\$line\"; done" \
  --agent xresume --workspace /tmp)
[ -n "$old_id" ] || { echo "创建会话失败"; exit 1; }
sleep 0.3
kill -9 "$daemon_pid" 2>/dev/null || true
wait "$daemon_pid" 2>/dev/null || true
sleep 0.3
start_daemon

# TUI 快照
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 300 >"$tmp/tui1.txt"
tr -d ' ' <"$tmp/tui1.txt" | grep -q "interrupted" || { echo "TUI 未显示 interrupted"; exit 1; }

# Web 页面
web_script='(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const sessions = () => (document.getElementById("sessions")?.textContent || "");
  if (!(await wait(() => sessions().includes("interrupted")))) return "FAIL web no-interrupted; " + sessions();
  return "step-web-sees-interrupted";
})()'
run_cdp() {
  local out="$1" err="$2"
  shift 2
  for _ in 1 2 3; do
    if node scripts/cdp-drive.mjs script "$@" >"$out" 2>"$err"; then return 0; fi
    sleep 0.5
  done
  return 1
}
run_cdp "$tmp/web.out" "$tmp/web.err" "http://${http_addr}/?token=web-token" "$web_script" \
  "step-web-sees-interrupted" \
  "(document.getElementById('sessions')?.textContent || '').includes('interrupted')" \
  || { echo "Web 未显示 interrupted"; tail -6 "$tmp/web.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/web.out" | tail -1

# WASM 页面
wasm_script='(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const sessions = () => (window.s7_sessions_text ? window.s7_sessions_text() : "");
  if (!(await wait(() => sessions().includes("interrupted")))) return "FAIL wasm no-interrupted; " + sessions();
  return "step-wasm-sees-interrupted";
})()'
run_cdp "$tmp/wasm.out" "$tmp/wasm.err" \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" "$wasm_script" \
  "step-wasm-sees-interrupted" \
  "(window.s7_sessions_text ? window.s7_sessions_text() : '').includes('interrupted')" \
  || { echo "WASM 未显示 interrupted"; tail -6 "$tmp/wasm.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/wasm.out" | tail -1

# CLI resume → 三壳看到 running
new_id=$($CLI --socket "$tmp/d.sock" resume "$old_id")
[ -n "$new_id" ] && [ "$new_id" != "$old_id" ] || { echo "CLI resume 失败"; exit 1; }
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 300 >"$tmp/tui2.txt"
tr -d ' ' <"$tmp/tui2.txt" | grep -q "running" || { echo "TUI 未显示 running"; exit 1; }

web_script2='(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const sessions = () => (document.getElementById("sessions")?.textContent || "");
  if (!(await wait(() => sessions().includes("running")))) return "FAIL web no-running; " + sessions();
  return "step-web-sees-resumed";
})()'
run_cdp "$tmp/web2.out" "$tmp/web2.err" "http://${http_addr}/?token=web-token" "$web_script2" \
  "step-web-sees-resumed" \
  "(document.getElementById('sessions')?.textContent || '').includes('running')" \
  || { echo "Web 未显示 running"; tail -6 "$tmp/web2.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/web2.out" | tail -1

wasm_script2='(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const sessions = () => (window.s7_sessions_text ? window.s7_sessions_text() : "");
  if (!(await wait(() => sessions().includes("running")))) return "FAIL wasm no-running; " + sessions();
  return "step-wasm-sees-resumed";
})()'
run_cdp "$tmp/wasm2.out" "$tmp/wasm2.err" \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" "$wasm_script2" \
  "step-wasm-sees-resumed" \
  "(window.s7_sessions_text ? window.s7_sessions_text() : '').includes('running')" \
  || { echo "WASM 未显示 running"; tail -6 "$tmp/wasm2.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/wasm2.out" | tail -1

echo "e2e-cross-shell-resume OK: 崩溃后三壳均见 interrupted，CLI resume 后三壳均见 running（${old_id} → ${new_id}）"
