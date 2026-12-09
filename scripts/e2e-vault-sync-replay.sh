#!/usr/bin/env bash
# 同步包防重放：手动 POST 同一个 bundle 两次，第二次必须被拒绝；单调序号的新包可接受。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-replay.XXXXXX)"
cleanup() {
  { kill "${daemon_a:-0}" "${daemon_b:-0}"; wait "${daemon_a:-0}" "${daemon_b:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

# 关闭自动网络同步，全部手动推送，保证序号可控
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
[ -n "$http_a" ] && [ -n "$http_b" ] || { echo "daemon 未就绪"; cat "$tmp/a.log" "$tmp/b.log"; exit 1; }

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

b vault-set replay.key "sk-replay" >/dev/null
bundle=$(b sync-bundle --peer "$pub_a")
[ -n "$bundle" ] || { echo "生成 bundle 失败"; exit 1; }

post() {
  curl -s -X POST --data-binary "@$1" "http://$http_a/sync/$pub_b"
}
printf '%s' "$bundle" >"$tmp/bundle1.txt"
first=$(post "$tmp/bundle1.txt")
echo "$first" | grep -q '"ok":true' || { echo "首次推送应成功: $first"; exit 1; }
[ "$(a vault-get replay.key)" = "sk-replay" ] || { echo "首次推送后 A 未拿到凭据"; exit 1; }

second=$(post "$tmp/bundle1.txt")
echo "$second" | grep -q '"ok":false' || { echo "重放应被拒绝: $second"; exit 1; }
echo "$second" | grep -q "重复或过期" || { echo "重放错误信息不符合预期: $second"; exit 1; }

# 新序号 bundle 仍可接受
bundle2=$(b sync-bundle --peer "$pub_a")
printf '%s' "$bundle2" >"$tmp/bundle2.txt"
third=$(post "$tmp/bundle2.txt")
echo "$third" | grep -q '"ok":true' || { echo "新序号推送应成功: $third"; exit 1; }

echo "e2e-vault-sync-replay OK: 首次接受、重放被拒（seq 单调）、新序号可接受"
