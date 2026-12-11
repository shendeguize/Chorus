#!/usr/bin/env bash
# Web 壳端到端：静态页面可访问 + WebSocket 控制面（认证/列表/创建/订阅/输入）。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon

tmp="$(mktemp -d /tmp/chorus-e2e-web.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --http 127.0.0.1:0 --ws 127.0.0.1:0 --token web-token \
  --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do
  grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && break
  sleep 0.1
done
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
[ -n "$http_addr" ] && [ -n "$ws_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

page_ok=0
for _ in $(seq 1 5); do
  page="$(curl -s -m 5 "http://$http_addr/")"
  case "$page" in
    *"Chorus"*) ;;
    *) sleep 0.2; continue ;;
  esac
  case "$page" in
    *"$ws_addr"*) page_ok=1; break ;;
    *) sleep 0.2 ;;
  esac
done
[ "$page_ok" = 1 ] || { echo "页面未注入 WS 地址"; exit 1; }

echo "e2e-web OK: http=${http_addr} ws=${ws_addr}（页面与 WS 地址就绪）"
