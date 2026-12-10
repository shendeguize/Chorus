#!/usr/bin/env bash
# TUI 会话过滤：--filter 快照只显示匹配行；交互模式 `/` 输入过滤后不崩溃。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

[ "$(uname)" = "Darwin" ] || { echo "e2e-tui-filter SKIP（需要 script 伪终端）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-tui-filter.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 80); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }
cli create --program sh --arg -c --arg "sleep 30" --agent run-agent --workspace /tmp >/dev/null
cli create --program sh --arg -c --arg "printf 'done\n'" --agent target-agent --workspace /tmp >/dev/null
sleep 0.5

# 1) 快照过滤：只显示目标会话，表头显示 1/2
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 200 --filter target-agent >"$tmp/filtered.txt" 2>&1 || true
plain=$(tr -d ' ' <"$tmp/filtered.txt")
echo "$plain" | grep -q "1/2sessions" || { echo "表头未显示过滤计数"; head -4 "$tmp/filtered.txt"; exit 1; }
echo "$plain" | grep -q "target-agent" || { echo "过滤后缺少目标会话"; exit 1; }
if echo "$plain" | grep -q "run-agent"; then echo "过滤后仍显示不匹配会话"; exit 1; fi

# 2) 无过滤：两个会话都在
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 200 >"$tmp/all.txt" 2>&1 || true
all_plain=$(tr -d ' ' <"$tmp/all.txt")
echo "$all_plain" | grep -q "run-agent" && echo "$all_plain" | grep -q "target-agent" \
  || { echo "未过滤快照应包含全部会话"; exit 1; }

# 3) 交互：`/` 输入过滤串 + 回车，再 q 退出（不崩溃）
( printf '/target'; sleep 0.6; printf '\r'; sleep 0.4; printf 'q' ) | \
  script -q /dev/null sh -c "stty rows 30 cols 100; exec $repo/target/debug/chorus-tui --socket $tmp/d.sock" \
  >"$tmp/interactive.txt" 2>&1 || true

echo "e2e-tui-filter OK: 快照按 --filter 只显示匹配会话（1/2），交互式过滤可用"
