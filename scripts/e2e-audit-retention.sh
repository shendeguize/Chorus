#!/usr/bin/env bash
# 审计保留策略：统一上限（CHORUS_AUDIT_MAX_BYTES），策略/凭据审计超限后自动裁剪且不影响查询。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-audit-retention.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

CHORUS_AUDIT_MAX_BYTES=1024 ./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }

for i in $(seq 1 40); do
  cli policy allow "/tmp/ws-$i" >/dev/null
done
for i in $(seq 1 40); do
  cli vault-set "key-$i" "value-$i" >/dev/null
done

size_policy=$(wc -c < "$tmp/data/approval-policy.log" | tr -d ' ')
size_vault=$(wc -c < "$tmp/data/vault/vault-audit.log" | tr -d ' ')
[ "$size_policy" -le 1400 ] || { echo "策略审计未裁剪: $size_policy bytes"; exit 1; }
[ "$size_vault" -le 1400 ] || { echo "凭据审计未裁剪: $size_vault bytes"; exit 1; }

# 裁剪后仍可查询，且只保留最近条目
audit=$(cli audit --unified --limit 200)
printf '%s\n' "$audit" | grep -q "ws-40" || { echo "最新策略变更丢失: $audit"; exit 1; }
printf '%s\n' "$audit" | grep -q "ws-1$" && { echo "旧条目未裁剪"; exit 1; }

echo "e2e-audit-retention OK: 策略审计 ${size_policy}B / 凭据审计 ${size_vault}B（上限 1KiB），最新条目可查、旧条目已裁剪"
