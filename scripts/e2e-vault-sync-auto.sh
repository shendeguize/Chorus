#!/usr/bin/env bash
# 凭据自动同步（共享目录）+ 本地主密钥轮换。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-autosync.XXXXXX)"
cleanup() {
  { kill "${daemon_a:-0}" "${daemon_b:-0}"; wait "${daemon_a:-0}" "${daemon_b:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

mkdir -p "$tmp/sync"
export CHORUS_SYNC_INTERVAL_MS=300

./target/debug/chorus-daemon --socket "$tmp/a.sock" --data-dir "$tmp/a" --sync-dir "$tmp/sync" >"$tmp/a.log" 2>&1 &
daemon_a=$!
./target/debug/chorus-daemon --socket "$tmp/b.sock" --data-dir "$tmp/b" --sync-dir "$tmp/sync" >"$tmp/b.log" 2>&1 &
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

# 配对（SAS 确认 + 双向凭据交换）
init_a=$(a pair-init --peer "$pub_b")
id_a=$(echo "$init_a" | sed -n 's/^id=//p')
code_a=$(echo "$init_a" | sed -n 's/^code=//p')
init_b=$(b pair-init --peer "$pub_a")
id_b=$(echo "$init_b" | sed -n 's/^id=//p')
code_b=$(echo "$init_b" | sed -n 's/^code=//p')
[ "$code_a" = "$code_b" ] || { echo "SAS 不一致"; exit 1; }
sealed_for_b=$(a pair-confirm --id "$id_a")
sealed_for_a=$(b pair-confirm --id "$id_b")
a pair-complete --id "$id_a" --sealed "$sealed_for_a" >/dev/null
b pair-complete --id "$id_b" --sealed "$sealed_for_b" >/dev/null

a peers | grep -q "$pub_b" || { echo "A 未记录 peer B"; exit 1; }

# 自动同步：A 写 → B 在数秒内自动收到
a vault-set auto.from-a "sk-auto-a" >/dev/null
for _ in $(seq 1 50); do
  [ "$(b vault-get auto.from-a 2>/dev/null || true)" = "sk-auto-a" ] && break
  sleep 0.2
done
[ "$(b vault-get auto.from-a)" = "sk-auto-a" ] || { echo "A→B 自动同步失败"; ls -l "$tmp/sync"; exit 1; }

# 反向：B 写 → A 自动收到
b vault-set auto.from-b "sk-auto-b" >/dev/null
for _ in $(seq 1 50); do
  [ "$(a vault-get auto.from-b 2>/dev/null || true)" = "sk-auto-b" ] && break
  sleep 0.2
done
[ "$(a vault-get auto.from-b)" = "sk-auto-b" ] || { echo "B→A 自动同步失败"; ls -l "$tmp/sync"; exit 1; }

# 主密钥轮换：版本增加、凭据仍可读、有 rotation.log
before=$(a vault-status | sed -n 's/^version=\([0-9]*\).*/\1/p')
after=$(a vault-rotate | sed -n 's/^version=//p')
[ "$after" -gt "$before" ] || { echo "轮换后版本未增加: $before -> $after"; exit 1; }
[ "$(a vault-get auto.from-a)" = "sk-auto-a" ] || { echo "轮换后 A 凭据不可读"; exit 1; }
[ -f "$tmp/a/vault/rotation.log" ] || { echo "缺少 rotation.log"; exit 1; }

echo "e2e-vault-sync-auto OK: 配对后双向自动同步（${before}→${after} 轮换，凭据仍可读）"
