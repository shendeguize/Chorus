#!/usr/bin/env bash
# Web 壳浏览器端到端：无头 Chrome 打开页面（token+demo 参数自动连接/建会话），断言 DOM 渲染出会话与输出。
# 未安装 Chrome 时 SKIP。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
if [ ! -x "$CHROME" ]; then
  echo "e2e-web-browser SKIP（未安装 Google Chrome）"
  exit 0
fi

cargo build --quiet -p chorus-daemon

tmp="$(mktemp -d /tmp/chorus-e2e-browser.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
# trap disabled

mkdir -p "$tmp/data/plugins/acme.net"
cat >"$tmp/data/plugins/acme.net/manifest.json" <<'PLUGIN'
{"id":"acme.net","name":"Acme Net","version":"0.1.0","kind":"wasm","capabilities":[{"type":"net","hosts":["api.acme.dev"]}]}
PLUGIN
cat >"$tmp/data/plugins/acme.net/plugin.wasm" <<'WAT'
(module
  (import "chorus:net" "fetch" (func $fetch (param i32) (result i32)))
  (func (export "run") (result i32) (call $fetch (i32.const 0))))
WAT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do
  grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && break
  sleep 0.1
done
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
[ -n "$http_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

# 先造一个压缩过的长会话（供 Web 冷恢复验证）
cli() { ./target/debug/chorus-cli --socket "$tmp/d.sock" "$@"; }
long_session=$(cli create --program sh --arg -c --arg "yes recovery-marker | head -c 5000000" --agent shell --workspace /tmp)
for _ in $(seq 1 120); do
  sleep 0.5
  cli list | grep "$long_session" | grep -q "exit=" && break
done
cli list | grep "$long_session" | grep -q "exit=" || { echo "长会话未退出"; exit 1; }

mkdir -p docs/assets
ok=0
for attempt in 1 2 3; do
  "$CHROME" --headless=new --disable-gpu --no-first-run --no-default-browser-check \
    --virtual-time-budget=12000 --window-size=1280,800 \
    --screenshot="$tmp/web.png" \
    --dump-dom "http://${http_addr}/?token=web-token&demo=1&runplugin=acme.net&session=${long_session}" >"$tmp/dom.html" 2>/dev/null || true
  if grep -q "hello from web" "$tmp/dom.html" && grep -q "demo-agent" "$tmp/dom.html" \
     && grep -q "proto=" "$tmp/dom.html" && grep -q "acme.net" "$tmp/dom.html" \
     && grep -q "插件返回: 200" "$tmp/dom.html" \
     && grep -q "recovery-marker" "$tmp/dom.html" \
     && grep -q "已从快照恢复" "$tmp/dom.html"; then
    ok=1
    break
  fi
  sleep 1
done
[ "$ok" = 1 ] || { echo "浏览器渲染未出现会话输出"; head -c 400 "$tmp/dom.html"; exit 1; }

cp "$tmp/web.png" docs/assets/web-shell.png

# 移动端视口截图（验证响应式布局）
"$CHROME" --headless=new --disable-gpu --no-first-run --no-default-browser-check \
  --virtual-time-budget=12000 --window-size=390,844 \
  --screenshot="$tmp/web-mobile.png" \
  "http://${http_addr}/?token=web-token&demo=1" >/dev/null 2>&1 || true
[ -f "$tmp/web-mobile.png" ] && cp "$tmp/web-mobile.png" docs/assets/web-shell-mobile.png

echo "e2e-web-browser OK: 无头 Chrome 渲染出会话列表与输出（截图 docs/assets/web-shell.png, web-shell-mobile.png）"
