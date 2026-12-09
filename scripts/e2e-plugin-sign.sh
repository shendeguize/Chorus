#!/usr/bin/env bash
# 插件签名端到端：CLI 生成密钥/签名 → daemon --plugin-pubkey 只接受合法签名的插件。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-sign.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

keygen="$($CLI plugin-keygen)"
seed=$(echo "$keygen" | sed -n 's/^seed=//p')
pubkey=$(echo "$keygen" | sed -n 's/^pubkey=//p')
[ -n "$seed" ] && [ -n "$pubkey" ] || { echo "keygen 失败"; exit 1; }

wasm="$tmp/plugin.wasm"
cat >"$wasm" <<'WAT'
(module
  (import "chorus:net" "fetch" (func $fetch (param i32) (result i32)))
  (func (export "run") (result i32) (call $fetch (i32.const 0))))
WAT
signed="$($CLI plugin-sign --wasm "$wasm" --key "$seed")"
signature=$(echo "$signed" | sed -n 's/^signature=//p')
[ -n "$signature" ] || { echo "签名失败"; exit 1; }

mkdir -p "$tmp/data/plugins/good.net" "$tmp/data/plugins/bad.net"
cat >"$tmp/data/plugins/good.net/manifest.json" <<JSON
{"id":"good.net","name":"Good","version":"0.1.0","kind":"wasm","capabilities":[{"type":"net","hosts":["api.acme.dev"]}],"signature":"$signature"}
JSON
cp "$wasm" "$tmp/data/plugins/good.net/plugin.wasm"
cat >"$tmp/data/plugins/bad.net/manifest.json" <<JSON
{"id":"bad.net","name":"Bad","version":"0.1.0","kind":"wasm","capabilities":[{"type":"net","hosts":["api.acme.dev"]}],"signature":"$(printf '00%.0s' {1..64})"}
JSON
cp "$wasm" "$tmp/data/plugins/bad.net/plugin.wasm"

"$CLI" --socket "$tmp/d.sock" --data-dir "$tmp/data" info >/dev/null 2>&1 || true
./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" \
  --plugin-pubkey "$pubkey" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

list="$($CLI --socket "$tmp/d.sock" plugins)"
echo "$list" | grep -q "good.net.*ready" || { echo "签名插件未就绪: $list"; exit 1; }
echo "$list" | grep -q "bad.net.*error" || { echo "非法签名插件未被拒绝: $list"; exit 1; }
[ "$($CLI --socket "$tmp/d.sock" plugin-run good.net)" = "200" ] || { echo "签名插件执行失败"; exit 1; }

echo "e2e-plugin-sign OK: 合法签名可加载执行，非法签名被拒绝"
