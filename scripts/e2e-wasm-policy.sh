#!/usr/bin/env bash
# WASM 壳审批策略管理：展示规则，页面可添加/移除。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-wasm-policy SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-wasm-policy SKIP（未安装 node）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-wasm-policy.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --ws 127.0.0.1:0 --http 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do
  grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break
  sleep 0.1
done
ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
[ -n "$ws_addr" ] && [ -n "$http_addr" ] || { echo "daemon 未就绪"; exit 1; }

$CLI --socket "$tmp/d.sock" policy allow /tmp/workspace >/dev/null

script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const policy = () => (window.s7_policy_text ? window.s7_policy_text() : '');
  if (!(await wait(() => policy().includes('/tmp/workspace')))) return 'FAIL cli-rule-missing; ' + policy();
  window.s7_policy_add('/tmp/other');
  if (!(await wait(() => policy().includes('/tmp/other')))) return 'FAIL add-failed; ' + policy();
  window.s7_policy_remove('/tmp/other');
  if (!(await wait(() => !policy().includes('/tmp/other')))) return 'FAIL remove-failed; ' + policy();
  return 'step-policy-visible,step-policy-add,step-policy-remove';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$script" "step-policy-add|step-policy-remove" \
  "(window.s7_policy_text ? window.s7_policy_text() : '').includes('/tmp/workspace')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "WASM 策略场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

$CLI --socket "$tmp/d.sock" policy | grep -q "/tmp/workspace" || { echo "规则意外丢失"; exit 1; }
echo "e2e-wasm-policy OK: WASM 展示规则并可添加/移除"
