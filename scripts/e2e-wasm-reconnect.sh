#!/usr/bin/env bash
# WASM 壳断线重连：daemon 重启（同端口）后页面自动重连、状态刷新、interrupted 可恢复并继续输入。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-wasm-reconnect SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-wasm-reconnect SKIP（未安装 node）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-wasm-reconnect.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" "${cdp_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

HTTP_BIND=127.0.0.1:0
WS_BIND=127.0.0.1:0
start_daemon() {
  ./target/debug/chorus-daemon --socket "$tmp/d.sock" --http "$HTTP_BIND" --ws "$WS_BIND" \
    --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
  daemon_pid=$!
  echo "$daemon_pid" >"$tmp/pid"
  for _ in $(seq 1 60); do
    grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break
    sleep 0.1
  done
  http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
  ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
  [ -n "$http_addr" ] && [ -n "$ws_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }
  HTTP_BIND=$http_addr
  WS_BIND=$ws_addr
}

start_daemon
session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'connected\n'; while read line; do printf 'echo:%s\n' \"\$line\"; done" \
  --agent wasm-reconnect --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }

read -r -d '' script <<'JS' || true
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 300) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const sessions = () => (window.s7_sessions_text ? window.s7_sessions_text() : "");
  const raw = () => (window.s7_out ? window.s7_out() : "");
  const reconnects = () => (window.s7_reconnects ? window.s7_reconnects() : 0);
  const connBanner = () => (window.s7_conn_banner ? window.s7_conn_banner() : "");
  const connBannerVisible = () => (window.s7_conn_banner_visible ? window.s7_conn_banner_visible() : false);
  const evidence = [];
  if (!(await wait(() => sessions().includes("wasm-reconnect")))) return "FAIL initial";
  if (!(await wait(() => raw().includes("connected")))) return "FAIL initial-output";
  const auditBefore = window.s7_audit_requests();

  // 等页面在 daemon 重启后重连（外部脚本负责杀/起与端口复用）
  if (!(await wait(() => reconnects() > 0, 300))) return "FAIL no-reconnect";
  evidence.push("step-reconnected");
  // 重连成功后应有「已重连（中断 Ns）」横幅（Web/桌面/TUI 都有；WASM 此前完全没有）
  if (!(await wait(() => connBanner().includes("已重连"), 60))) {
    return "FAIL no-reconnected-banner; " + connBanner();
  }
  evidence.push("step-reconnected-banner");
  if (!(await wait(() => sessions().includes("interrupted"), 300))) {
    return "FAIL no-interrupted; " + sessions();
  }
  evidence.push("step-interrupted-visible");
  // 重连后应重新拉取状态
  if (!(await wait(() => window.s7_audit_requests() > auditBefore, 100))) {
    return "FAIL no-state-refresh";
  }
  evidence.push("step-state-refresh");

  const interruptedId = sessions().split("\n").map((line) => line.split("|")[0])
    .find((id) => id && sessions().includes(id));
  if (!interruptedId) return "FAIL no-id";
  window.s7_resume(interruptedId);
  if (!(await wait(() => sessions().includes("running"), 300))) {
    return "FAIL no-resume; " + sessions();
  }
  const runningIndex = sessions()
    .split("\n")
    .filter(Boolean)
    .findIndex((line) => line.includes("|running"));
  if (runningIndex < 0) return "FAIL no-running-index; " + sessions();
  window.s7_select(runningIndex);
  if (!(await wait(() => raw().includes("connected")))) return "FAIL no-resume-output";
  evidence.push("step-resumed");

  window.s7_send("hi-wasm-reconnect");
  if (!(await wait(() => raw().includes("echo:hi-wasm-reconnect"), 200))) {
    return "FAIL no-echo; " + JSON.stringify(raw().slice(-120));
  }
  evidence.push("step-echo");
  return evidence.join(",");
})()
JS

node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$script" "step-reconnected|step-reconnected-banner|step-interrupted-visible|step-state-refresh|step-resumed|step-echo" \
  "!!document.getElementById('session-list')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" &
cdp_pid=$!

sleep 7
kill -9 "$(cat "$tmp/pid")" 2>/dev/null || true
sleep 2.5
: >"$tmp/daemon.log"
start_daemon

wait "$cdp_pid" 2>/dev/null || { echo "WASM 重连场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

echo "e2e-wasm-reconnect OK: daemon 重启后 WASM 自动重连、状态刷新、恢复 interrupted 会话并继续输入"
