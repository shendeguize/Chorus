#!/usr/bin/env bash
# 浏览器内真实配对交互：CDP 驱动 Web 页点击「发起配对 → 确认 → 导入」，断言 SAS 与凭据导入。
# 未安装 Chrome 时 SKIP。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
if [ ! -x "$CHROME" ]; then
  echo "e2e-web-pairing-browser SKIP（未安装 Google Chrome）"
  exit 0
fi
command -v node >/dev/null 2>&1 || { echo "e2e-web-pairing-browser SKIP（未安装 node）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-web-pair.XXXXXX)"
cleanup() {
  { kill "${daemon_a:-0}" "${daemon_b:-0}"; wait "${daemon_a:-0}" "${daemon_b:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

# A：Web 壳（http/ws/socket）；B：仅 socket（对端设备）
./target/debug/chorus-daemon --socket "$tmp/a.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token web-token --data-dir "$tmp/a" >"$tmp/a.log" 2>&1 &
daemon_a=$!
./target/debug/chorus-daemon --socket "$tmp/b.sock" --data-dir "$tmp/b" >"$tmp/b.log" 2>&1 &
daemon_b=$!
for _ in $(seq 1 50); do
  grep -q "READY http://" "$tmp/a.log" 2>/dev/null && grep -q READY "$tmp/b.log" 2>/dev/null && break
  sleep 0.1
done
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/a.log" | head -1 | tr -d '/')
[ -n "$http_addr" ] || { echo "daemon A 未就绪"; cat "$tmp/a.log"; exit 1; }
grep -q READY "$tmp/b.log" || { echo "daemon B 未就绪"; cat "$tmp/b.log"; exit 1; }

a() { $CLI --socket "$tmp/a.sock" --token web-token "$@"; }
b() { $CLI --socket "$tmp/b.sock" "$@"; }

pub_a=$(a device-pubkey)
pub_b=$(b device-pubkey)
[ -n "$pub_a" ] && [ -n "$pub_b" ] || { echo "公钥获取失败"; exit 1; }

b vault-set peer.key "sk-from-peer" >/dev/null
init_b=$(b pair-init --peer "$pub_a")
id_b=$(echo "$init_b" | sed -n 's/^id=//p')
code_b=$(echo "$init_b" | sed -n 's/^code=//p')
sealed_for_a=$(b pair-confirm --id "$id_b" | tail -1)

node scripts/cdp-drive.mjs pairing \
  "http://${http_addr}/?token=web-token" \
  "$pub_b" "$sealed_for_a" "peer.key" >"$tmp/cdp.out" 2>"$tmp/cdp.err" || {
    echo "浏览器配对交互失败"; cat "$tmp/cdp.err" | tail -10; exit 1;
  }
sas_a=$(sed -n 's/.*sas=\([0-9]*\).*/\1/p' "$tmp/cdp.out")
[ "$sas_a" = "$code_b" ] || { echo "浏览器 SAS($sas_a) 与对端($code_b) 不一致"; cat "$tmp/cdp.out"; exit 1; }

a vault-get peer.key | grep -q "sk-from-peer" || { echo "A 未导入 B 的凭据"; exit 1; }
cat "$tmp/cdp.out"
echo "e2e-web-pairing-browser OK: 浏览器内点击完成配对，SAS 一致且凭据导入成功"
