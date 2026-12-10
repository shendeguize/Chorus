#!/usr/bin/env bash
# 插件信任根：--plugin-pubkey + <data>/trusted-keys.txt 多信任根 + 审计日志轮转。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-trust.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

key1="$($CLI plugin-keygen)"
seed1=$(echo "$key1" | sed -n 's/^seed=//p')
pub1=$(echo "$key1" | sed -n 's/^pubkey=//p')
key2="$($CLI plugin-keygen)"
seed2=$(echo "$key2" | sed -n 's/^seed=//p')
pub2=$(echo "$key2" | sed -n 's/^pubkey=//p')
key3="$($CLI plugin-keygen)"
seed3=$(echo "$key3" | sed -n 's/^seed=//p')
[ -n "$seed1" ] && [ -n "$seed2" ] && [ -n "$seed3" ] || { echo "keygen 失败"; exit 1; }

wasm="$tmp/plugin.wasm"
cat >"$wasm" <<'WAT'
(module
  (import "chorus:net" "fetch" (func $fetch (param i32) (result i32)))
  (func (export "run") (result i32) (call $fetch (i32.const 0))))
WAT

mk_plugin() {
  local dir="$1" id="$2" seed="$3"
  local signature
  signature="$($CLI plugin-sign --wasm "$wasm" --key "$seed" | sed -n 's/^signature=//p')"
  mkdir -p "$tmp/data/plugins/$dir"
  cat >"$tmp/data/plugins/$dir/manifest.json" <<JSON
{"id":"$id","name":"$id","version":"0.1.0","kind":"wasm","capabilities":[{"type":"net","hosts":["api.acme.dev"]}],"signature":"$signature"}
JSON
  cp "$wasm" "$tmp/data/plugins/$dir/plugin.wasm"
}
# good 由 key2 签名（不在命令行，只在 trusted-keys.txt）；bad 由 key3 签名（未知信任根）
mk_plugin good.net good.net "$seed2"
mk_plugin bad.net bad.net "$seed3"

mkdir -p "$tmp/data"
{
  echo "# chorus 插件信任根"
  echo "$pub2"
} >"$tmp/data/trusted-keys.txt"

start_daemon() {
  CHORUS_AUDIT_MAX_BYTES=200 ./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" \
    --plugin-pubkey "$pub1" >"$tmp/daemon.log" 2>&1 &
  daemon_pid=$!
  for _ in $(seq 1 50); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
  grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }
}
stop_daemon() {
  kill "$daemon_pid" 2>/dev/null || true
  wait "$daemon_pid" 2>/dev/null || true
}

start_daemon
# 信任根来源细分：--plugin-pubkey 1 个 + trusted-keys.txt 1 个
trust_line=$($CLI --socket "$tmp/d.sock" doctor | grep plugin_trust)
printf '%s\n' "$trust_line" | grep -q -- "--plugin-pubkey: 1" \
  || { echo "信任根来源细分缺少 flag 计数: $trust_line"; exit 1; }
printf '%s\n' "$trust_line" | grep -q -- "trusted-keys.txt: 1" \
  || { echo "信任根来源细分缺少文件计数: $trust_line"; exit 1; }
plugins="$($CLI --socket "$tmp/d.sock" plugins)"
echo "$plugins" | awk -F'\t' '$1=="good.net" && $3=="ready" {found=1} END {exit !found}' \
  || { echo "good.net 应 ready（key2 在 trusted-keys.txt）"; echo "$plugins"; exit 1; }
echo "$plugins" | awk -F'\t' '$1=="bad.net" && $3=="error" {found=1} END {exit !found}' \
  || { echo "bad.net 应因未知信任根被拒"; echo "$plugins"; exit 1; }
rm -rf "$tmp/data/plugins/bad.net"
stop_daemon

# 审计轮转：多次启动写日志，超过 200 字节阈值应出现 audit.log.1
for _ in 1 2 3; do
  start_daemon
  stop_daemon
done
[ -f "$tmp/data/audit.log.1" ] || { echo "审计日志未轮转"; ls -l "$tmp/data"; exit 1; }
grep -q "good.net" "$tmp/data/audit.log.1" || { echo "轮转文件缺少审计内容"; exit 1; }

echo "e2e-plugin-trust OK: 多信任根（flag+文件）生效且来源可区分，未知签名被拒，审计日志按大小轮转"
