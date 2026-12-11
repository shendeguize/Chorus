#!/usr/bin/env bash
# Web 壳 resize：页面订阅后按输出区域同步 PTY 尺寸，并展示 SessionResized 事件里的尺寸。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-web-resize SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-web-resize SKIP（未安装 node）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-web-resize.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
[ -n "$http_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'resized\n'; sleep 60" --agent web-resize --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }
# 页面先连接（ready=输出出现）→ 再 CLI resize 31×103 → 页面显示新尺寸
# （输出区域的自动同步在几秒后才会覆盖，断言窗口稳定）
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token&session=${session}" \
  "'page-connected'" \
  "" \
  "(document.getElementById('output')?.textContent || '').includes('resized')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "Web 页面未就绪"; tail -8 "$tmp/cdp.err"; exit 1; }

$CLI --socket "$tmp/d.sock" resize "$session" 31 103 >/dev/null

script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 100) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const size = () => (document.getElementById('pty-size')?.textContent || '');
  if (!(await wait(() => size().includes('31×103')))) return 'FAIL no-size; ' + size();
  return 'step-size-visible';
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token&session=${session}" "$script" \
  "step-size-visible" \
  "(document.getElementById('pty-size')?.textContent || '').includes('31×103')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "Web resize 场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

snapshot=$($CLI --socket "$tmp/d.sock" snapshot "$session")
echo "$snapshot" | grep -q '"rows": 31' || { echo "snapshot rows 未更新: $snapshot"; exit 1; }
echo "e2e-web-resize OK: Web 显示 PTY 31×103（CLI resize 后即时反映）"
