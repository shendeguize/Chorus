#!/usr/bin/env bash
# 凭据操作审计：vault-set/export/import 与配对发起进入统一审计时间线（不含敏感值）。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-credential-audit.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }

peer_pub=$(./target/debug/chorus-cli device-keygen --dir "$tmp/peer" | sed -n 's/^pubkey=//p')
[ -n "$peer_pub" ] || { echo "生成对端设备密钥失败"; exit 1; }

cli vault-set api-token secret-value >/dev/null
sealed=$(cli export --to "$peer_pub")
[ -n "$sealed" ] || { echo "导出密文失败"; exit 1; }
cli pair-init --peer "${peer_pub}" >/dev/null || true
cli vault-rotate >/dev/null || true
sleep 0.2

audit=$(cli audit --unified --limit 30)
for expected in "set" "export" "pair-initiate" "rotate"; do
  printf '%s\n' "$audit" | grep -q $'\tvault\t'"$expected" || { echo "审计缺少 vault $expected: $audit"; exit 1; }
done

# 不含敏感值
printf '%s\n' "$audit" | grep -q "secret-value" && { echo "审计泄露凭据值"; exit 1; }
# 审计文件本身也不应含明文值
grep -r "secret-value" "$tmp/data" 2>/dev/null | grep -v vault.enc | grep -q . && { echo "数据目录出现明文凭据"; exit 1; }

echo "e2e-credential-audit OK: set/export/pair-initiate/rotate 均入统一审计，且不含敏感值"
