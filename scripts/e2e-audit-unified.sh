#!/usr/bin/env bash
# 统一安全审计：策略变更、密钥轮换、插件加载合并为一条时间线（时间倒序）。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-audit-unified.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

$CLI --socket "$tmp/d.sock" policy allow /tmp/workspace >/dev/null
$CLI --socket "$tmp/d.sock" vault-rotate >/dev/null || true
$CLI --socket "$tmp/d.sock" policy deny /tmp/workspace >/dev/null
sleep 0.2

audit=$($CLI --socket "$tmp/d.sock" audit --unified --limit 20)
printf '%s\n' "$audit" | grep -q $'\tpolicy\tallow' || { echo "缺少 policy allow: $audit"; exit 1; }
printf '%s\n' "$audit" | grep -q $'\tpolicy\tdeny' || { echo "缺少 policy deny: $audit"; exit 1; }
printf '%s\n' "$audit" | grep -q $'\tvault\trotate' || { echo "缺少 vault rotate: $audit"; exit 1; }

# 时间倒序：deny（最后发生）应排在 allow 之前
first_policy=$(printf '%s\n' "$audit" | grep $'\tpolicy\t' | head -1)
printf '%s\n' "$first_policy" | grep -q $'deny' || { echo "审计未按时间倒序: $audit"; exit 1; }

# --limit 生效
count=$($CLI --socket "$tmp/d.sock" audit --unified --limit 2 | grep -c $'\t' || true)
[ "$count" -le 2 ] || { echo "--limit 未生效（$count 行）"; exit 1; }

echo "e2e-audit-unified OK: 策略/轮换合并时间线，倒序且 limit 生效"
