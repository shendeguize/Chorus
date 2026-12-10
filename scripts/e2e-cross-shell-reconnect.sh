#!/usr/bin/env bash
# 跨壳重连一致性：同一 daemon 重启后，TUI/Web/WASM 各自恢复自己的会话并继续输入。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-cross-shell-reconnect SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-cross-shell-reconnect SKIP（未安装 node）"; exit 0; }
[ "$(uname)" = "Darwin" ] || { echo "e2e-cross-shell-reconnect SKIP（需要 script 伪终端）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-xreconnect.XXXXXX)"
cleanup() {
  { kill "${daemon_pid:-0}" "${tui_pid:-0}" "${web_pid:-0}" "${wasm_pid:-0}" 2>/dev/null; } || true
  wait 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

HTTP_BIND=127.0.0.1:0
WS_BIND=127.0.0.1:0
start_daemon() {
  ./target/debug/chorus-daemon --socket "$tmp/d.sock" --http "$HTTP_BIND" --ws "$WS_BIND" \
    --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >>"$tmp/daemon.log" 2>&1 &
  daemon_pid=$!
  echo "$daemon_pid" >"$tmp/pid"
  for _ in $(seq 1 60); do
    grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break
    sleep 0.1
  done
  http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
  ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
  [ -n "$http_addr" ] && [ -n "$ws_addr" ] || { echo "daemon 未就绪"; exit 1; }
  HTTP_BIND=$http_addr
  WS_BIND=$ws_addr
}

make_session() {
  $CLI --socket "$tmp/d.sock" create --program sh --arg -c \
    --arg "printf 'ready-$1\n'; while read line; do printf 'echo-$1:%s\n' \"\$line\"; done" \
    --agent "$1" --workspace /tmp
}

start_daemon
tui_session=$(make_session tui)
web_session=$(make_session web)
wasm_session=$(make_session wasm)
[ -n "$tui_session" ] && [ -n "$web_session" ] && [ -n "$wasm_session" ] || { echo "创建会话失败"; exit 1; }
echo "sessions: tui=$tui_session web=$web_session wasm=$wasm_session"

# ---------- Web 壳 ----------
read -r -d '' web_script <<'JS' || true
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 350) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const sessions = () => (document.getElementById("sessions")?.textContent || "");
  const output = () => (document.getElementById("output")?.textContent || "");
  const rows = () => Array.from(document.querySelectorAll("#sessions .session"));
  if (!(await wait(() => output().includes("ready-web")))) return "FAIL initial";
  if (!(await wait(() => sessions().includes("interrupted"), 350))) return "FAIL no-interrupted";
  const interrupted = rows().find((el) => el.textContent.includes("interrupted") && el.textContent.includes("web"));
  if (!interrupted) return "FAIL no-web-interrupted-row";
  interrupted.click();
  if (!(await wait(() => rows().some((el) => el.textContent.includes("running") && el.textContent.includes("web")), 300))) {
    return "FAIL no-resume";
  }
  const running = rows().find((el) => el.textContent.includes("running") && el.textContent.includes("web"));
  running.click();
  if (!(await wait(() => output().includes("ready-web")))) return "FAIL no-resumed-output";
  document.getElementById("input").value = "x-web";
  document.getElementById("send").click();
  if (!(await wait(() => output().includes("echo-web:x-web")))) return "FAIL no-echo";
  return "web-ok";
})()
JS
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token&session=${web_session}" \
  "$web_script" "" "!!document.getElementById('sessions')" >"$tmp/web.out" 2>"$tmp/web.err" &
web_pid=$!

# ---------- WASM 壳 ----------
read -r -d '' wasm_script <<'JS' || true
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 350) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const sessions = () => (window.s7_sessions_text ? window.s7_sessions_text() : "");
  const raw = () => (window.s7_out ? window.s7_out() : "");
  const lines = () => sessions().split("\n").filter(Boolean);
  const selectByAgent = (agent) => {
    const index = lines().findIndex((line) => line.split("|")[1] === agent);
    if (index < 0) return false;
    return window.s7_select(index);
  };
  if (!(await wait(() => lines().some((line) => line.split("|")[1] === "wasm")))) return "FAIL no-wasm-session";
  selectByAgent("wasm");
  if (!(await wait(() => raw().includes("ready-wasm")))) return "FAIL initial-output";
  if (!(await wait(() => window.s7_reconnects() > 0, 350))) return "FAIL no-reconnect";
  if (!(await wait(() => lines().some((line) => line.includes("interrupted")), 350))) return "FAIL no-interrupted";
  const interruptedId = lines().find((line) => line.includes("interrupted") && line.split("|")[1] === "wasm")
    ?.split("|")[0];
  if (!interruptedId) return "FAIL no-wasm-interrupted";
  window.s7_resume(interruptedId);
  if (!(await wait(() => lines().some((line) => line.includes("running") && line.split("|")[1] === "wasm"), 300))) {
    return "FAIL no-resume";
  }
  selectByAgent("wasm");
  if (!(await wait(() => raw().includes("ready-wasm")))) return "FAIL no-resumed-output";
  window.s7_send("x-wasm");
  if (!(await wait(() => raw().includes("echo-wasm:x-wasm")))) return "FAIL no-echo";
  return "wasm-ok";
})()
JS
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_script" "" "!!document.getElementById('session-list')" >"$tmp/wasm.out" 2>"$tmp/wasm.err" &
wasm_pid=$!

# ---------- TUI ----------
(
  sleep 16
  printf 'i'
  sleep 0.6
  printf 'x-tui\r'
  sleep 3
  printf 'q'
  sleep 0.5
) | TERM=xterm-256color script -q /dev/null sh -c \
  "stty rows 40 cols 120; exec ./target/debug/chorus-tui --socket '$tmp/d.sock' --session '$tui_session'" \
  >"$tmp/tui.raw" 2>&1 &
tui_pid=$!

# 等三个壳都连上后重启 daemon（固定端口）
sleep 7
kill -9 "$(cat "$tmp/pid")" 2>/dev/null || true
sleep 2.5
: >"$tmp/daemon.log"
start_daemon

wait "$tui_pid" 2>/dev/null || true
wait "$web_pid" 2>/dev/null || { echo "Web 重连失败"; tail -6 "$tmp/web.err"; exit 1; }
wait "$wasm_pid" 2>/dev/null || { echo "WASM 重连失败"; tail -6 "$tmp/wasm.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/web.out" | tail -1
grep -o "CDP-PASS.*" "$tmp/wasm.out" | tail -1

after=$($CLI --socket "$tmp/d.sock" list)
for agent in tui web wasm; do
  live=$(printf '%s\n' "$after" | awk -F'\t' -v a="$agent" '$2 == a && $4 == "running" {print $1; exit}')
  [ -n "$live" ] || { echo "$agent 会话未恢复"; printf '%s\n' "$after"; exit 1; }
  out=$($CLI --socket "$tmp/d.sock" tail "$live" --timeout-ms 800 2>/dev/null || true)
  printf '%s\n' "$out" | grep -q "echo-$agent:x-$agent" || {
    echo "$agent 重连后输入未送达: $out"; exit 1;
  }
done

echo "e2e-cross-shell-reconnect OK: 单次 daemon 重启后 TUI/Web/WASM 各自恢复会话并继续输入"
