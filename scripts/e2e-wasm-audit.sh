#!/usr/bin/env bash
# WASM 壳统一审计：展示策略/轮换合并时间线，可手动刷新。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-wasm-audit SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-wasm-audit SKIP（未安装 node）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-wasm-audit.XXXXXX)"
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
$CLI --socket "$tmp/d.sock" vault-rotate >/dev/null

script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const audit = () => (window.s7_audit_text ? window.s7_audit_text() : '');
  if (!(await wait(() => audit().includes('policy') && audit().includes('vault')))) {
    return 'FAIL no-audit; ' + audit();
  }
  window.s7_policy_add('/tmp/wasm-audit');
  if (!(await wait(() => audit().includes('/tmp/wasm-audit')))) return 'FAIL no-refresh; ' + audit();
  window.s7_audit_set_source('policy');
  if (!(await wait(() => audit().includes('policy') && !audit().includes('vault')))) {
    return 'FAIL filter-policy; ' + audit();
  }
  window.s7_audit_set_source('vault');
  if (!(await wait(() => audit().includes('vault') && !audit().includes('policy')))) {
    return 'FAIL filter-vault; ' + audit();
  }
  window.s7_audit_set_source('');
  if (!(await wait(() => audit().includes('policy') && audit().includes('vault')))) {
    return 'FAIL filter-all; ' + audit();
  }
  window.s7_audit_set_window(3600000);
  if (!(await wait(() => window.s7_audit_window_ms() === 3600000))) return 'FAIL window-set';
  if (!(await wait(() => audit().includes('policy')))) return 'FAIL window-1h; ' + audit();
  window.s7_audit_set_window(0);
  if (!(await wait(() => window.s7_audit_window_ms() === 0))) return 'FAIL window-reset';
  const jsonl = window.s7_audit_jsonl();
  const lines = jsonl.split('\n').filter(Boolean);
  if (!lines.length) return 'FAIL export-empty';
  if (!lines.some((line) => JSON.parse(line).source === 'policy')) return 'FAIL export-policy';
  return 'step-audit-visible,step-refresh,step-filter,step-export,step-window';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$script" "step-audit-visible|step-refresh|step-filter|step-export|step-window" \
  "(window.s7_audit_text ? window.s7_audit_text() : '').includes('policy')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "WASM 审计场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

echo "e2e-wasm-audit OK: WASM 展示统一审计、按来源/时间过滤，并可导出 JSONL"
