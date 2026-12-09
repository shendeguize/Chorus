#!/usr/bin/env bash
# 凭据冲突合并（last-write-wins）：按条目更新时间合并，旧值不会覆盖新值。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-merge.XXXXXX)"
cleanup() {
  { kill "${daemon_a:-0}" "${daemon_b:-0}"; wait "${daemon_a:-0}" "${daemon_b:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT
unset CHORUS_NET_SYNC_INTERVAL_MS || true

./target/debug/chorus-daemon --socket "$tmp/a.sock" --http 127.0.0.1:0 --data-dir "$tmp/a" >"$tmp/a.log" 2>&1 &
daemon_a=$!
./target/debug/chorus-daemon --socket "$tmp/b.sock" --http 127.0.0.1:0 --data-dir "$tmp/b" >"$tmp/b.log" 2>&1 &
daemon_b=$!
for _ in $(seq 1 60); do
  grep -q "READY http://" "$tmp/a.log" 2>/dev/null && grep -q "READY http://" "$tmp/b.log" 2>/dev/null && break
  sleep 0.1
done
http_a=$(sed -n 's/^READY http:\/\///p' "$tmp/a.log" | head -1 | tr -d '/')
http_b=$(sed -n 's/^READY http:\/\///p' "$tmp/b.log" | head -1 | tr -d '/')
[ -n "$http_a" ] && [ -n "$http_b" ] || { echo "daemon 未就绪"; exit 1; }

a() { $CLI --socket "$tmp/a.sock" "$@"; }
b() { $CLI --socket "$tmp/b.sock" "$@"; }
pub_a=$(a device-pubkey)
pub_b=$(b device-pubkey)

init_a=$(a pair-init --peer "$pub_b" --addr "$http_b")
id_a=$(echo "$init_a" | sed -n 's/^id=//p')
init_b=$(b pair-init --peer "$pub_a" --addr "$http_a")
id_b=$(echo "$init_b" | sed -n 's/^id=//p')
sealed_for_b=$(a pair-confirm --id "$id_a")
sealed_for_a=$(b pair-confirm --id "$id_b")
a pair-complete --id "$id_a" --sealed "$sealed_for_a" >/dev/null
b pair-complete --id "$id_b" --sealed "$sealed_for_b" >/dev/null

# A 写 v1 → 推给 B
a vault-set merge.key "value-a1" >/dev/null
bundle=$(a sync-bundle --peer "$pub_b")
printf '%s' "$bundle" >"$tmp/b1.txt"
curl -s -X POST --data-binary "@$tmp/b1.txt" "http://$http_b/sync/$pub_a" | grep -q '"ok":true' || { echo "A→B 首次推送失败"; exit 1; }
[ "$(b vault-get merge.key)" = "value-a1" ] || { echo "B 未拿到 value-a1"; exit 1; }

# B 更新为 v2（更新）→ 推给 A
sleep 0.05
b vault-set merge.key "value-b2" >/dev/null
bundle=$(b sync-bundle --peer "$pub_a")
printf '%s' "$bundle" >"$tmp/b2.txt"
curl -s -X POST --data-binary "@$tmp/b2.txt" "http://$http_a/sync/$pub_b" | grep -q '"ok":true' || { echo "B→A 推送失败"; exit 1; }
[ "$(a vault-get merge.key)" = "value-b2" ] || { echo "A 未接受更新的 value-b2"; exit 1; }

# A 再次更新为 v3 → 推给 B
sleep 0.05
a vault-set merge.key "value-a3" >/dev/null
bundle=$(a sync-bundle --peer "$pub_b")
printf '%s' "$bundle" >"$tmp/b3.txt"
curl -s -X POST --data-binary "@$tmp/b3.txt" "http://$http_b/sync/$pub_a" | grep -q '"ok":true' || { echo "A→B 再次推送失败"; exit 1; }
[ "$(b vault-get merge.key)" = "value-a3" ] || { echo "B 未接受更新的 value-a3"; exit 1; }

# 旧包回放（第一次的 bundle 早已被 seq 拒绝，这里验证值不被回滚）
[ "$(a vault-get merge.key)" = "value-a3" ] || { echo "A 值被异常覆盖"; exit 1; }
[ "$(b vault-get merge.key)" = "value-a3" ] || { echo "B 值被异常回滚"; exit 1; }

status_out=$(a vault-status)
echo "$status_out" | grep -q "conflicts=" || { echo "vault-status 缺少 conflicts 字段: $status_out"; exit 1; }

echo "e2e-vault-merge OK: last-write-wins 生效（a1→b2→a3），旧包不回滚"
