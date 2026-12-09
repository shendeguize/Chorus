#!/usr/bin/env bash
# 凭据网络自动同步：两台 daemon 经 HTTP（POST /sync）推送加密快照，配对时交换地址。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-netsync.XXXXXX)"
cleanup() {
  { kill "${daemon_a:-0}" "${daemon_b:-0}"; wait "${daemon_a:-0}" "${daemon_b:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

export CHORUS_NET_SYNC_INTERVAL_MS=300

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
[ -n "$http_a" ] && [ -n "$http_b" ] || { echo "daemon 未就绪"; cat "$tmp/a.log" "$tmp/b.log"; exit 1; }

a() { $CLI --socket "$tmp/a.sock" "$@"; }
b() { $CLI --socket "$tmp/b.sock" "$@"; }

pub_a=$(a device-pubkey)
pub_b=$(b device-pubkey)

init_a=$(a pair-init --peer "$pub_b" --addr "$http_b")
id_a=$(echo "$init_a" | sed -n 's/^id=//p')
code_a=$(echo "$init_a" | sed -n 's/^code=//p')
init_b=$(b pair-init --peer "$pub_a" --addr "$http_a")
id_b=$(echo "$init_b" | sed -n 's/^id=//p')
code_b=$(echo "$init_b" | sed -n 's/^code=//p')
[ "$code_a" = "$code_b" ] || { echo "SAS 不一致"; exit 1; }
sealed_for_b=$(a pair-confirm --id "$id_a")
sealed_for_a=$(b pair-confirm --id "$id_b")
a pair-complete --id "$id_a" --sealed "$sealed_for_a" >/dev/null
b pair-complete --id "$id_b" --sealed "$sealed_for_b" >/dev/null

a peers | grep -q "$pub_b" || { echo "A 未记录 peer B"; exit 1; }

a vault-set net.from-a "sk-net-a" >/dev/null
for _ in $(seq 1 60); do
  [ "$(b vault-get net.from-a 2>/dev/null || true)" = "sk-net-a" ] && break
  sleep 0.2
done
[ "$(b vault-get net.from-a)" = "sk-net-a" ] || { echo "A→B 网络同步失败"; exit 1; }

b vault-set net.from-b "sk-net-b" >/dev/null
for _ in $(seq 1 60); do
  [ "$(a vault-get net.from-b 2>/dev/null || true)" = "sk-net-b" ] && break
  sleep 0.2
done
[ "$(a vault-get net.from-b)" = "sk-net-b" ] || { echo "B→A 网络同步失败"; exit 1; }

# 密钥轮换：epoch 增加并随同步包广播给对端（轮换后触发即时同步）
a vault-rotate >/dev/null
a_status=$(a vault-status)
echo "$a_status" | grep -q "epoch=1" || { echo "A 轮换后 epoch 应为 1: $a_status"; exit 1; }
for _ in $(seq 1 60); do
  if b peers-json 2>/dev/null | grep -q '"key_epoch": 1'; then break; fi
  sleep 0.2
done
b peers-json | grep -q '"key_epoch": 1' || { echo "B 未收到 A 的轮换 epoch"; b peers-json; exit 1; }

echo "e2e-vault-sync-network OK: 配对交换地址后经 HTTP POST /sync 双向自动同步，轮换 epoch 已广播"
