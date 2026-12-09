#!/usr/bin/env bash
# 端到端：daemon + ratatui TUI（快照模式）+ 真实 PTY 会话
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-tui

tmp="$(mktemp -d /tmp/chorus-e2e-tui.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do
  grep -q READY "$tmp/daemon.log" 2>/dev/null && break
  sleep 0.1
done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --demo >"$tmp/tui.txt"
grep -q "hello from chorus" "$tmp/tui.txt" || { echo "缺少会话输出"; cat "$tmp/tui.txt"; exit 1; }
grep -q "demo-agent" "$tmp/tui.txt" || { echo "缺少 agent 信息"; cat "$tmp/tui.txt"; exit 1; }
grep -q "Sessions" "$tmp/tui.txt" || { echo "缺少会话面板"; cat "$tmp/tui.txt"; exit 1; }
grep -q "Output" "$tmp/tui.txt" || { echo "缺少输出面板"; cat "$tmp/tui.txt"; exit 1; }

# TCP 传输 + TUI 快照
./target/debug/chorus-daemon --tcp 127.0.0.1:0 --token e2e-token --data-dir "$tmp/data-tcp" >"$tmp/daemon-tcp.log" 2>&1 &
tcp_pid=$!
for _ in $(seq 1 50); do
  grep -q READY "$tmp/daemon-tcp.log" 2>/dev/null && break
  sleep 0.1
done
tcp_addr=$(sed -n 's/^READY //p' "$tmp/daemon-tcp.log" | head -1)
[ -n "$tcp_addr" ] || { echo "TCP daemon 未就绪"; cat "$tmp/daemon-tcp.log"; exit 1; }
./target/debug/chorus-tui --tcp "$tcp_addr" --token e2e-token --snapshot --demo >"$tmp/tui-tcp.txt"
grep -q "hello from chorus" "$tmp/tui-tcp.txt" || { echo "TCP 模式下缺少输出"; cat "$tmp/tui-tcp.txt"; exit 1; }
kill "$tcp_pid" 2>/dev/null || true
wait "$tcp_pid" 2>/dev/null || true
echo "e2e-tui tcp OK"

# 交互模式冒烟：在伪终端里启动 TUI，发送 q 后应正常退出
if [ "$(uname)" = "Darwin" ]; then
  ( printf 'q' ) | script -q /dev/null ./target/debug/chorus-tui --socket "$tmp/d.sock" >"$tmp/tui-interactive.txt" 2>&1 &
  ipid=$!
  for _ in $(seq 1 100); do kill -0 "$ipid" 2>/dev/null || break; sleep 0.1; done
  if kill -0 "$ipid" 2>/dev/null; then
    kill "$ipid" 2>/dev/null || true
    echo "交互模式未在 10s 内退出"; exit 1
  fi
  wait "$ipid" 2>/dev/null || exit 1
  echo "e2e-tui interactive OK"
else
  echo "e2e-tui interactive SKIP（非 macOS）"
fi

echo "e2e-tui OK"
