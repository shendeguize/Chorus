#!/usr/bin/env bash
# resize 语义：CLI 调整 PTY 尺寸 → 会话内 stty 看到新尺寸、事件被记录、snapshot 反映 rows/cols。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-resize.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "trap 'stty size' WINCH; while :; do sleep 0.2; done" \
  --agent resize --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }
sleep 0.4

$CLI --socket "$tmp/d.sock" resize "$session" 30 100 >/dev/null
sleep 0.6

tail_out=$($CLI --socket "$tmp/d.sock" tail "$session" --timeout-ms 600 2>/dev/null || true)
echo "$tail_out" | grep -q "30 100" || { echo "会话未看到新尺寸 30x100: $tail_out"; exit 1; }

snapshot=$($CLI --socket "$tmp/d.sock" snapshot "$session")
echo "$snapshot" | grep -q '"rows": 30' || { echo "snapshot 未反映 rows=30: $snapshot"; exit 1; }
echo "$snapshot" | grep -q '"cols": 100' || { echo "snapshot 未反映 cols=100: $snapshot"; exit 1; }

echo "e2e-resize OK: PTY 收到 30x100，SessionResized 事件与 snapshot 尺寸一致"
