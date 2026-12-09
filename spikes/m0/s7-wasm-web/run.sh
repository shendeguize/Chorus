#!/usr/bin/env bash
# S7：浏览器内 WASM 客户端（手写胶水）连 daemon WS，读取会话数并渲染 PASS。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")"
REPO=../../..

rustup target list --installed 2>/dev/null | grep -q wasm32-unknown-unknown || rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown --quiet

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "s7 SKIP（未安装 Chrome）"; exit 0; }

(cd "$REPO" && cargo build --quiet -p chorus-daemon -p chorus-cli)

tmp="$(mktemp -d /tmp/chorus-s7.XXXXXX)"
cleanup() {
  { kill "${daemon_pid:-0}"; kill "${http_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

"$REPO/target/debug/chorus-daemon" --socket "$tmp/d.sock" --ws 127.0.0.1:0 --token web-token \
  --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
[ -n "$ws_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

"$REPO/target/debug/chorus-cli" --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'hello from wasm\\n'; while read line; do printf 'echo:%s\\n' \"\$line\"; done" \
  --agent spike --workspace /tmp >/dev/null

python3 -m http.server 8899 --bind 127.0.0.1 >"$tmp/http.log" 2>&1 &
http_pid=$!
for _ in $(seq 1 50); do curl -s -o /dev/null "http://127.0.0.1:8899/page.html" && break; sleep 0.1; done

node "$REPO/scripts/cdp-drive.mjs" dom \
  "http://127.0.0.1:8899/page.html?ws=ws://${ws_addr}&token=web-token" \
  "(() => { const t = (document.getElementById('out')?.textContent) || ''; return (t.includes('WASM-WEB-PASS') && t.includes('marker=true')) ? t : false; })()" \
  "(() => window.s7_send('wasm-input'))()" \
  "(() => { const t = (document.getElementById('out')?.textContent) || ''; return t.includes('echo=true') ? t : false; })()" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || {
    echo "s7 FAIL：浏览器 WASM 客户端未拿到会话"; tail -10 "$tmp/cdp.err"; exit 1
  }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | head -1
