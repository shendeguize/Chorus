#!/usr/bin/env bash
# 审批策略变更审计：allow/deny 均留痕（JSONL），撤回不存在的规则不记录。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-policy-audit.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

$CLI --socket "$tmp/d.sock" policy allow /tmp/alpha >/dev/null
$CLI --socket "$tmp/d.sock" policy allow /tmp/beta >/dev/null
$CLI --socket "$tmp/d.sock" policy deny /tmp/alpha >/dev/null
$CLI --socket "$tmp/d.sock" policy deny /tmp/nonexistent >/dev/null

audit=$($CLI --socket "$tmp/d.sock" policy-audit)
lines=$(printf '%s\n' "$audit" | grep -c '"action"' || true)
[ "$lines" -eq 3 ] || { echo "审计条数不符（期望 3，实际 ${lines}）: $audit"; exit 1; }
echo "$audit" | grep '"allow"' | grep -q '/tmp/beta' || { echo "缺少 allow beta: $audit"; exit 1; }
echo "$audit" | grep '"deny"' | grep -q '/tmp/alpha' || { echo "缺少 deny alpha: $audit"; exit 1; }
echo "$audit" | grep -q '/tmp/nonexistent' && { echo "撤回不存在的规则不应留痕"; exit 1; }

echo "e2e-policy-audit OK: allow/deny 变更均留痕，撤回不存在规则不记录"
