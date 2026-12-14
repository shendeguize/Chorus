#!/usr/bin/env bash
# WASM 壳 resize：订阅后按窗口尺寸同步 PTY，并展示 SessionResized 的尺寸。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-wasm-resize SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-wasm-resize SKIP（未安装 node）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-wasm-resize.XXXXXX)"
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

session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'wasm-resized\n'; sleep 60" --agent wasm-resize --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }
$CLI --socket "$tmp/d.sock" resize "$session" 29 98 >/dev/null
sleep 0.3

script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const size = () => (window.s7_size_text ? window.s7_size_text() : '');
  if (!(await wait(() => (window.s7_out() || '').includes('wasm-resized')))) return 'FAIL no-output';
  const own = window.s7_sync_size();
  const expected = own.rows + '×' + own.cols;
  if (!(await wait(() => size() === expected))) return 'FAIL size-mismatch; got=' + size() + ' want=' + expected;
  return 'rows=' + own.rows + ';cols=' + own.cols;
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$script" "" \
  "(window.s7_out ? (window.s7_out() || '').includes('wasm-resized') : false)" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "WASM resize 场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1
rows=$(sed -n 's/.*rows=\([0-9]*\).*/\1/p' "$tmp/cdp.out" | head -1)
[ -n "$rows" ] || { echo "未解析到页面尺寸"; cat "$tmp/cdp.out"; exit 1; }

snapshot=$($CLI --socket "$tmp/d.sock" snapshot "$session")
echo "$snapshot" | grep -q "\"rows\": ${rows}" || { echo "snapshot rows 与页面不一致（${rows}）: $snapshot"; exit 1; }
echo "e2e-wasm-resize OK: WASM 按窗口同步 PTY（rows=${rows}），快照尺寸一致"
