#!/usr/bin/env bash
# CLI resume --last：daemon 重启后自动选择最近的中断会话恢复。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-cli-resume-last.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

start_daemon() {
  ./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
  daemon_pid=$!
  for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
  grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }
}

cli() { $CLI --socket "$tmp/d.sock" "$@"; }

start_daemon
old=$(cli create --program sh --arg -c \
  --arg "printf 'resumed-last\n'; while read line; do printf 'echo:%s\n' \"\$line\"; done" \
  --agent resume-last --workspace /tmp)
[ -n "$old" ] || { echo "创建会话失败"; exit 1; }
sleep 0.3
kill -9 "$daemon_pid" 2>/dev/null || true
wait "$daemon_pid" 2>/dev/null || true
sleep 0.3
start_daemon

new=$(cli resume --last)
[ -n "$new" ] && [ "$new" != "$old" ] || { echo "resume --last 失败"; exit 1; }
cli list | awk -F'\t' '$1 == "'"$new"'" && $4 == "running" {found=1} END {exit found?0:1}' \
  || { echo "恢复后未运行"; cli list; exit 1; }

sleep 0.3
cli send "$new" $'hello-last\n' >/dev/null
sleep 0.6
out=$(cli tail "$new" --timeout-ms 600 2>/dev/null || true)
printf '%s\n' "$out" | grep -q "echo:hello-last" || { echo "恢复会话不可交互: $out"; exit 1; }

echo "e2e-cli-resume-last OK: resume --last 选中最近中断会话并恢复可交互"
