#!/usr/bin/env bash
# resume 幂等：同一中断会话重复 resume 返回同一新会话，不重复创建。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-resume-idem.XXXXXX)"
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
  --arg "printf 'idem\n'; while read line; do printf 'echo:%s\n' \"\$line\"; done" \
  --agent resume-idem --workspace /tmp)
[ -n "$old" ] || { echo "创建会话失败"; exit 1; }
sleep 0.3
kill -9 "$daemon_pid" 2>/dev/null || true
wait "$daemon_pid" 2>/dev/null || true
sleep 0.3
start_daemon

first=$(cli resume "$old")
second=$(cli resume "$old")
[ -n "$first" ] && [ "$first" = "$second" ] || { echo "resume 非幂等: $first vs $second"; exit 1; }

running=$(cli list | awk -F'\t' '$4 == "running" {print $1}')
count=$(printf '%s\n' "$running" | grep -c . || true)
[ "$count" -eq 1 ] || { echo "应只有 1 个 running 会话，实际 $count: $running"; exit 1; }

sleep 0.3
cli send "$first" $'idem-ok\n' >/dev/null
sleep 0.6
out=$(cli tail "$first" --timeout-ms 600 2>/dev/null || true)
printf '%s\n' "$out" | grep -q "echo:idem-ok" || { echo "恢复会话不可交互: $out"; exit 1; }

echo "e2e-resume-idempotent OK: 重复 resume 返回同一会话且仅一个 running"
