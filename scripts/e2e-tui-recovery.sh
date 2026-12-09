#!/usr/bin/env bash
# TUI 冷恢复端到端：长输出触发日志压缩 → 快照填屏（不回放全部历史）。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui

tmp="$(mktemp -d /tmp/chorus-e2e-recovery.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

cli() { ./target/debug/chorus-cli --socket "$tmp/d.sock" "$@"; }

session=$(cli create --program sh --arg -c --arg "yes recovery-marker | head -c 5000000" --agent shell --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }

exited=0
for _ in $(seq 1 120); do
  sleep 0.5
  state="$(cli list | grep "$session" || true)"
  if echo "$state" | grep -q "exit="; then exited=1; break; fi
done
[ "$exited" = 1 ] || { echo "长会话未退出"; cli list; exit 1; }

log_size=$(wc -c <"$tmp/data/${session}.log" | tr -d ' ')
truncated=$(cli snapshot "$session" | python3 -c "import json,sys; print(json.load(sys.stdin).get('truncated'))")
[ "$truncated" = "True" ] || { echo "日志未压缩（truncated=$truncated, size=${log_size}）"; exit 1; }
[ "$log_size" -lt 2500000 ] || { echo "压缩后日志仍过大：${log_size} bytes"; exit 1; }

./target/debug/chorus-tui --socket "$tmp/d.sock" --session "$session" --snapshot --wait-ms 500 >"$tmp/tui.txt"
tr -d ' ' <"$tmp/tui.txt" | grep -q "recovery-marker" || { echo "快照未恢复输出"; head -20 "$tmp/tui.txt"; exit 1; }
tr -d ' ' <"$tmp/tui.txt" | grep -q "快照" || { echo "未显示快照来源"; tail -3 "$tmp/tui.txt"; exit 1; }

echo "e2e-tui-recovery OK: truncated=true 日志 ${log_size} bytes，TUI 用快照恢复屏幕"
