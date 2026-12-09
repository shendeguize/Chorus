#!/usr/bin/env bash
# S6 浏览器端 WASM 协议往返验证：Node（必跑）+ Chrome 无头（有则跑）。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")"

rustup target list --installed 2>/dev/null | grep -q wasm32-unknown-unknown || rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown --quiet

echo "== node"
node test.mjs

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
if [ -x "$CHROME" ]; then
  echo "== chrome headless"
  python3 -m http.server 8765 --bind 127.0.0.1 >/tmp/s6-http.log 2>&1 &
  server=$!
  trap 'kill $server 2>/dev/null || true' EXIT
  for _ in $(seq 1 50); do
    curl -s -o /dev/null "http://127.0.0.1:8765/page.html" && break
    sleep 0.1
  done
  curl -s -o /dev/null "http://127.0.0.1:8765/page.html" || { echo "http server 未就绪"; cat /tmp/s6-http.log; exit 1; }
  "$CHROME" --headless=new --disable-gpu --no-first-run --virtual-time-budget=5000 \
    --dump-dom "http://127.0.0.1:8765/page.html" 2>/dev/null > /tmp/s6-dom.html || true
  grep -q "WASM-PASS" /tmp/s6-dom.html || { echo "浏览器 WASM 校验失败"; head -c 300 /tmp/s6-dom.html; exit 1; }
  grep -o "WASM-PASS[^<]*" /tmp/s6-dom.html | head -1
else
  echo "== chrome SKIP（未安装）"
fi
