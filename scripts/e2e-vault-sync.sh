#!/usr/bin/env bash
# 凭据 E2EE 同步端到端：A 设备加密导出 → B 设备解密导入（本地，无网络）。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-vault.XXXXXX)"
trap 'rm -rf "$tmp"' EXIT
A="$tmp/device-a"
B="$tmp/device-b"

pub_b=$($CLI device-keygen --dir "$B" | sed -n 's/^pubkey=//p')
[ -n "$pub_b" ] || { echo "B 设备密钥生成失败"; exit 1; }
pub_a=$($CLI device-keygen --dir "$A" | sed -n 's/^pubkey=//p')
[ -n "$pub_a" ] || { echo "A 设备密钥生成失败"; exit 1; }
[ "$pub_a" != "$pub_b" ] || { echo "两台设备公钥不应相同"; exit 1; }

$CLI vault-set openai.key "sk-test-secret-123" --dir "$A" >/dev/null
$CLI vault-list --dir "$A" | grep -q "openai.key" || { echo "A 保险库写入失败"; exit 1; }

sealed=$($CLI vault-export --dir "$A" --to "$pub_b")
[ -n "$sealed" ] || { echo "导出失败"; exit 1; }
if echo "$sealed" | grep -q "sk-test-secret-123"; then
  echo "密文中出现明文凭据"; exit 1
fi
if grep -q "sk-test-secret-123" "$A/vault.enc"; then
  echo "A 的 vault.enc 出现明文"; exit 1
fi

$CLI vault-import --dir "$B" --sealed "$sealed" | grep -q "imported 1" || { echo "导入失败"; exit 1; }
value=$($CLI vault-get openai.key --dir "$B")
[ "$value" = "sk-test-secret-123" ] || { echo "B 解密值不匹配: $value"; exit 1; }

# 错误设备不能解封
if $CLI vault-import --dir "$A" --sealed "$sealed" >/dev/null 2>&1; then
  echo "错误设备不应能导入"; exit 1
fi

echo "e2e-vault-sync OK: A→B 凭据端到端加密同步，密文无明文，错误设备被拒"
