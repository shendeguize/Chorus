#!/usr/bin/env bash
# TUI 中断会话可见与恢复：重启 daemon 后会话标记 interrupted，按 r 恢复。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

if [ "$(uname)" != "Darwin" ]; then
  echo "e2e-tui-resume SKIP（仅 macOS 提供 script 伪终端语义）"
  exit 0
fi

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-tui-resume.XXXXXX)"
cleanup() {
  { kill "${tui_pid:-0}" "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

start_daemon() {
  ./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
  daemon_pid=$!
  for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
  grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }
}

start_daemon
old_id=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'started\n'; while read line; do printf 'echo:%s\n' \"\$line\"; done" \
  --agent resume-shell --workspace /tmp)
[ -n "$old_id" ] || { echo "创建会话失败"; exit 1; }

kill -9 "$daemon_pid" 2>/dev/null || true
wait "$daemon_pid" 2>/dev/null || true
sleep 0.3
start_daemon

# 快照模式：会话应显示 interrupted
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 300 >"$tmp/tui-snapshot.txt"
tr -d ' ' <"$tmp/tui-snapshot.txt" | grep -q "interrupted" \
  || { echo "TUI 未标记 interrupted"; head -8 "$tmp/tui-snapshot.txt"; exit 1; }

# 真实按键 r 恢复
(
  sleep 2
  printf 'r'
  sleep 2.5
  printf 'q'
  sleep 0.5
) | TERM=xterm-256color script -q /dev/null sh -c \
  "stty rows 40 cols 120; exec ./target/debug/chorus-tui --socket '$tmp/d.sock'" >"$tmp/tui.out" 2>&1 &
tui_pid=$!
for _ in $(seq 1 60); do kill -0 "$tui_pid" 2>/dev/null || break; sleep 0.2; done
kill "$tui_pid" 2>/dev/null || true
wait "$tui_pid" 2>/dev/null || true

list=$($CLI --socket "$tmp/d.sock" list)
echo "$list" | grep -q "$old_id" || { echo "旧会话消失"; exit 1; }
echo "$list" | grep -q "interrupted" || { echo "旧会话未保持 interrupted"; exit 1; }
running_count=$(echo "$list" | grep -c "running" || true)
[ "$running_count" -ge 1 ] || { echo "按 r 后没有运行中的新会话"; echo "$list"; exit 1; }

new_id=$(echo "$list" | awk -F'\t' '$4 == "running" {print $1; exit}')
[ -n "$new_id" ] && [ "$new_id" != "$old_id" ] || { echo "未生成新的恢复会话"; exit 1; }
$CLI --socket "$tmp/d.sock" send "$new_id" $'hello-resume\n' >/dev/null
sleep 0.6
tail_out=$($CLI --socket "$tmp/d.sock" tail "$new_id" --timeout-ms 600 2>/dev/null || true)
echo "$tail_out" | grep -q "echo:hello-resume" || { echo "恢复会话不可交互: $tail_out"; exit 1; }

echo "e2e-tui-resume OK: 旧会话标记 interrupted，按 r 恢复出可交互新会话（${old_id} → ${new_id}）"
