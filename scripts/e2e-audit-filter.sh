#!/usr/bin/env bash
# 审计筛选与导出：--source 过滤来源，--export 导出 JSONL。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-audit-filter.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }
cli policy allow /tmp/workspace >/dev/null
cli vault-set api-token value >/dev/null
cli vault-rotate >/dev/null

policy_only=$(cli audit --unified --source policy)
vault_only=$(cli audit --unified --source vault)
[ -n "$policy_only" ] || { echo "policy 过滤为空"; exit 1; }
[ -n "$vault_only" ] || { echo "vault 过滤为空"; exit 1; }
printf '%s\n' "$policy_only" | grep -q $'\tpolicy\t' || { echo "policy 过滤包含其它来源: $policy_only"; exit 1; }
printf '%s\n' "$policy_only" | grep -q $'\tvault\t' && { echo "policy 过滤混入 vault"; exit 1; }
printf '%s\n' "$vault_only" | grep -q $'\tvault\t' || { echo "vault 过滤不生效: $vault_only"; exit 1; }
printf '%s\n' "$vault_only" | grep -q $'\tpolicy\t' && { echo "vault 过滤混入 policy"; exit 1; }

# 导出 JSONL
out="$tmp/audit.jsonl"
msg=$(cli audit --unified --export "$out" --limit 100)
echo "$msg" | grep -q "exported" || { echo "导出失败: $msg"; exit 1; }
[ -s "$out" ] || { echo "导出文件为空"; exit 1; }
while IFS= read -r line; do
  printf '%s\n' "$line" | grep -q '"source"' || { echo "导出条目缺少 source: $line"; exit 1; }
done < "$out"

echo "e2e-audit-filter OK: --source 精确过滤，--export 生成 JSONL"
