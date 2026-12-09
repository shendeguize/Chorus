#!/usr/bin/env bash
# TUI 配对面板快照验证：显示本机设备公钥与面板标题。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-tui

tmp="$(mktemp -d /tmp/chorus-e2e-tui-pairing.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --pairing --wait-ms 300 >"$tmp/tui.txt"
tr -d ' ' <"$tmp/tui.txt" | grep -q "设备配对" || { echo "缺少配对面板"; head -10 "$tmp/tui.txt"; exit 1; }
tr -d ' ' <"$tmp/tui.txt" | grep -qE "[0-9a-f]{64}" || { echo "缺少设备公钥"; head -10 "$tmp/tui.txt"; exit 1; }

echo "e2e-tui-pairing OK: 配对面板显示本机设备公钥"
