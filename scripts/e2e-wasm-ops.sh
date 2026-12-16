#!/usr/bin/env bash
# WASM 壳运维视图：存储统计与运行时自检可见、可刷新。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-wasm-ops SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-wasm-ops SKIP（未安装 node）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-wasm-ops.XXXXXX)"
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

$CLI --socket "$tmp/d.sock" create --program sh --arg -c --arg "printf 'ops\n'; sleep 60" \
  --agent wasm-ops --workspace /tmp >/dev/null

script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const storage = () => (window.s7_storage_text ? window.s7_storage_text() : '');
  const endpoints = () => (window.s7_endpoints_text ? window.s7_endpoints_text() : '');
  const doctor = () => (window.s7_doctor_text ? window.s7_doctor_text() : '');
  if (!(await wait(() => endpoints().includes('监听:') && endpoints().includes('socket=')))) {
    return 'FAIL no-endpoints; ' + endpoints();
  }
  if (!(await wait(() => endpoints().includes('运行:')))) return 'FAIL no-uptime; ' + endpoints();
  // 加载耗时指标：实例化 + 首次认证
  if (!(await wait(() => typeof window.wasmInstantiateMs === 'number'))) return 'FAIL no-instantiate-ms';
  if (!(await wait(() => typeof window.wasmLoadMs === 'number' && window.wasmLoadMs > 0))) {
    return 'FAIL no-load-ms';
  }
  if (window.wasmLoadMs > 5000) return 'FAIL load-too-slow ' + window.wasmLoadMs;
  if (!(await wait(() => storage().includes('sessions=')))) return 'FAIL no-storage; ' + storage();
  if (!(await wait(() => doctor().includes('data_dir_writable')))) return 'FAIL no-doctor; ' + doctor();
  if (!(await wait(() => doctor().includes('plugin_trust')))) return 'FAIL no-trust';
  window.s7_storage_refresh();
  window.s7_doctor_refresh();
  if (!(await wait(() => storage().includes('数据目录')))) return 'FAIL refresh-storage';
  if (!(await wait(() => doctor().includes('storage'))) ) return 'FAIL refresh-doctor';
  return 'step-endpoints-visible,step-storage-visible,step-doctor-visible,step-load-metrics';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$script" "step-endpoints-visible|step-storage-visible|step-doctor-visible|step-load-metrics" \
  "!!window.s7_storage_text && !!window.s7_doctor_text" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "WASM 运维视图失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

# 2) CLI 前置提示（信任目录）：WASM 页必须显示 #prompt-hint
#    （v0.9.155 起补；此前 TUI/桌面/Web 有、WASM 没有）
$CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'Do you trust this folder?\\n'; sleep 60" --agent wasm-hint --workspace /tmp >/dev/null
script2="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(250); }
    return false;
  };
  const text = () => (window.s7_prompt_hint ? window.s7_prompt_hint() : '');
  if (!(await wait(() => (window.s7_sessions_text ? window.s7_sessions_text() : '').includes('wasm-hint')))) {
    return 'FAIL no-hint-session';
  }
  const rows = (window.s7_sessions_text ? window.s7_sessions_text() : '').split('\\n').filter(Boolean);
  const idx = rows.findIndex((l) => l.includes('wasm-hint'));
  window.s7_select(idx);
  if (!(await wait(() => text().includes('是否信任目录')))) return 'FAIL no-prompt-hint: ' + text();
  return 'step-wasm-prompt-hint';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$script2" "step-wasm-prompt-hint" \
  "!!window.s7_prompt_hint" \
  >"$tmp/cdp2.out" 2>"$tmp/cdp2.err" || { echo "WASM prompt hint 场景失败"; tail -8 "$tmp/cdp2.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp2.out" | tail -1

echo "e2e-wasm-ops OK: WASM 展示监听端点/运行时长/存储统计/自检结果、加载耗时并可刷新；信任提示可见"
