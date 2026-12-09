#!/usr/bin/env bash
# 设备配对端到端：双 daemon 互相发起 → 比对 SAS → 确认 → 交换加密凭据 → 双向可用。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-pairing.XXXXXX)"
cleanup() {
  { kill "${daemon_a:-0}" "${daemon_b:-0}"; wait "${daemon_a:-0}" "${daemon_b:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/a.sock" --data-dir "$tmp/a" >"$tmp/a.log" 2>&1 &
daemon_a=$!
./target/debug/chorus-daemon --socket "$tmp/b.sock" --data-dir "$tmp/b" >"$tmp/b.log" 2>&1 &
daemon_b=$!
for _ in $(seq 1 50); do
  grep -q READY "$tmp/a.log" 2>/dev/null && grep -q READY "$tmp/b.log" 2>/dev/null && break
  sleep 0.1
done
grep -q READY "$tmp/a.log" && grep -q READY "$tmp/b.log" || { echo "daemon 未就绪"; cat "$tmp/a.log" "$tmp/b.log"; exit 1; }

a() { $CLI --socket "$tmp/a.sock" "$@"; }
b() { $CLI --socket "$tmp/b.sock" "$@"; }

pub_a=$(a device-pubkey)
pub_b=$(b device-pubkey)
[ -n "$pub_a" ] && [ -n "$pub_b" ] && [ "$pub_a" != "$pub_b" ] || { echo "设备公钥异常"; exit 1; }

a vault-set openai.key "sk-shared-from-a" >/dev/null
b vault-set anthropic.key "sk-shared-from-b" >/dev/null

init_a=$(a pair-init --peer "$pub_b")
init_b=$(b pair-init --peer "$pub_a")
id_a=$(echo "$init_a" | sed -n 's/^id=//p')
code_a=$(echo "$init_a" | sed -n 's/^code=//p')
id_b=$(echo "$init_b" | sed -n 's/^id=//p')
code_b=$(echo "$init_b" | sed -n 's/^code=//p')
[ -n "$id_a" ] && [ -n "$id_b" ] || { echo "配对发起失败"; exit 1; }
[ "$code_a" = "$code_b" ] || { echo "两端短码不一致: $code_a vs $code_b"; exit 1; }

# 未确认前不能完成
if a pair-complete --id "$id_a" --sealed "00" >/dev/null 2>&1; then
  echo "未确认的配对不应能完成"; exit 1
fi

sealed_for_b=$(a pair-confirm --id "$id_a")
sealed_for_a=$(b pair-confirm --id "$id_b")
[ -n "$sealed_for_b" ] && [ -n "$sealed_for_a" ] || { echo "确认失败"; exit 1; }
echo "$sealed_for_b" | grep -q "sk-shared-from-a" && { echo "密文泄露明文"; exit 1; }

a pair-complete --id "$id_a" --sealed "$sealed_for_a" | grep -q "imported 1" || { echo "A 导入失败"; exit 1; }
b pair-complete --id "$id_b" --sealed "$sealed_for_b" | grep -q "imported 1" || { echo "B 导入失败"; exit 1; }

[ "$(a vault-get anthropic.key)" = "sk-shared-from-b" ] || { echo "A 未拿到 B 的凭据"; exit 1; }
[ "$(b vault-get openai.key)" = "sk-shared-from-a" ] || { echo "B 未拿到 A 的凭据"; exit 1; }

echo "e2e-pairing OK: SAS 一致、确认后双向交换凭据、未确认被拒、密文无明文"
