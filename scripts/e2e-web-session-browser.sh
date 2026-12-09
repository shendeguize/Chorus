#!/usr/bin/env bash
# 浏览器内真实会话交互：CDP 点击新建演示会话 → 看到输出 → 输入并看到 PTY 回显 → 保存凭据并验证脱敏。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-web-session-browser SKIP（未安装 Google Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-web-session-browser SKIP（未安装 node）"; exit 0; }

cargo build --quiet -p chorus-daemon

tmp="$(mktemp -d /tmp/chorus-e2e-web-session.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
[ -n "$http_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

node scripts/cdp-drive.mjs session "http://${http_addr}/?token=web-token" >"$tmp/cdp.out" 2>"$tmp/cdp.err" || {
  echo "浏览器会话交互失败"; tail -10 "$tmp/cdp.err"; exit 1;
}
cat "$tmp/cdp.out"
echo "e2e-web-session-browser OK: 浏览器内创建会话、输入回显、凭据脱敏"
