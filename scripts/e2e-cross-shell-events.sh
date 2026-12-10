#!/usr/bin/env bash
# 跨壳事件一致性：同一会话的事件内容（PTY 输出）在 CLI/TUI/Web/WASM 四端一致。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-cross-shell-events SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-cross-shell-events SKIP（未安装 node）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-xevents.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do
  grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break
  sleep 0.1
done
ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
[ -n "$ws_addr" ] && [ -n "$http_addr" ] || { echo "daemon 未就绪"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }
session=$(cli create --program sh --arg -c \
  --arg "printf 'ready\n'; while read line; do printf 'echo:%s\n' \"\$line\"; done" \
  --agent evt-agent --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }
sleep 0.5
cli send "$session" $'alpha-evt\n' >/dev/null
cli send "$session" $'beta-evt\n' >/dev/null
sleep 0.8

# CLI 基线：snapshot tail 含两条回显，last_seq > 0
snapshot=$(cli snapshot "$session")
printf '%s' "$snapshot" | grep -q "echo:alpha-evt" || { echo "CLI 缺少 alpha 回显"; exit 1; }
printf '%s' "$snapshot" | grep -q "echo:beta-evt" || { echo "CLI 缺少 beta 回显"; exit 1; }
cli_last_seq=$(printf '%s' "$snapshot" | python3 -c 'import json,sys; print(json.load(sys.stdin)["last_seq"])')
[ "$cli_last_seq" -gt 0 ] || { echo "CLI last_seq 异常: $cli_last_seq"; exit 1; }

# TUI 快照
./target/debug/chorus-tui --socket "$tmp/d.sock" --session "$session" --snapshot --wait-ms 400 >"$tmp/tui.txt" 2>&1 || true
tui_plain=$(tr -d ' ' <"$tmp/tui.txt")
echo "$tui_plain" | grep -q "echo:alpha-evt" || { echo "TUI 缺少 alpha"; exit 1; }
echo "$tui_plain" | grep -q "echo:beta-evt" || { echo "TUI 缺少 beta"; exit 1; }

# Web
read -r -d '' web_script <<'JS' || true
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const out = () => (document.getElementById("output")?.textContent || "");
  if (!(await wait(() => out().includes("echo:alpha-evt") && out().includes("echo:beta-evt")))) {
    return "FAIL output; " + JSON.stringify(out().slice(-120));
  }
  return "web-ok";
})()
JS
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token&session=${session}" "$web_script" "" \
  "!!document.getElementById('output')" >"$tmp/web.out" 2>"$tmp/web.err" \
  || { echo "Web 事件视图失败"; tail -8 "$tmp/web.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/web.out" | tail -1

# WASM
read -r -d '' wasm_script <<'JS' || true
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const raw = () => (window.s7_out ? window.s7_out() : "");
  const sessions = () => (window.s7_sessions_text ? window.s7_sessions_text() : "");
  if (!(await wait(() => sessions().includes("evt-agent")))) return "FAIL sessions";
  const index = sessions().split("\n").filter(Boolean).findIndex((line) => line.includes("evt-agent"));
  if (index < 0) return "FAIL index";
  window.s7_select(index);
  if (!(await wait(() => raw().includes("echo:alpha-evt") && raw().includes("echo:beta-evt")))) {
    return "FAIL output; " + JSON.stringify(raw().slice(-120));
  }
  return "wasm-ok";
})()
JS
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_script" "" "!!window.s7_out" >"$tmp/wasm.out" 2>"$tmp/wasm.err" \
  || { echo "WASM 事件视图失败"; tail -8 "$tmp/wasm.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/wasm.out" | tail -1

echo "e2e-cross-shell-events OK: session=$session last_seq=$cli_last_seq 两条回显在 CLI/TUI/Web/WASM 一致"
