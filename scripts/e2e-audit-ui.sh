#!/usr/bin/env bash
# 统一审计 UI：TUI --audit 与 Web 安全审计区展示策略/轮换合并时间线。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-audit-ui SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-audit-ui SKIP（未安装 node）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-audit-ui.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
[ -n "$http_addr" ] || { echo "daemon 未就绪"; exit 1; }

$CLI --socket "$tmp/d.sock" policy allow /tmp/workspace >/dev/null
$CLI --socket "$tmp/d.sock" vault-rotate >/dev/null

# TUI 快照
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --audit --wait-ms 200 >"$tmp/tui.txt" 2>&1 || true
plain=$(tr -d ' ' <"$tmp/tui.txt")
echo "$plain" | grep -q "统一安全审计" || { echo "TUI 未渲染审计面板"; head -8 "$tmp/tui.txt"; exit 1; }

# TUI 审计关键字过滤：--audit-filter vault 只保留 vault 行
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --audit --wait-ms 200 \
  --audit-filter vault >"$tmp/tui-filtered.txt" 2>&1 || true
filtered=$(tr -d ' ' <"$tmp/tui-filtered.txt")
echo "$filtered" | grep -q "过滤:vault" || { echo "TUI 审计过滤未生效（无表头）"; head -8 "$tmp/tui-filtered.txt"; exit 1; }
echo "$filtered" | grep -q "vault" || { echo "TUI 过滤后缺少 vault 行"; exit 1; }
if echo "$filtered" | grep -q "policy"; then echo "TUI 审计过滤后仍显示 policy 行"; head -8 "$tmp/tui-filtered.txt"; exit 1; fi
echo "$plain" | grep -q "policy" || { echo "TUI 审计缺少 policy 条目"; exit 1; }
echo "$plain" | grep -q "vault" || { echo "TUI 审计缺少 vault 条目"; exit 1; }

# Web 审计区
script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const audit = () => (document.getElementById('audit-list')?.textContent || '');
  if (!(await wait(() => audit().includes('policy') && audit().includes('vault')))) {
    return 'FAIL no-audit; ' + audit();
  }
  document.getElementById('audit-refresh').click();
  if (!(await wait(() => audit().includes('policy')))) return 'FAIL refresh; ' + audit();
  return 'step-tui-visible,step-web-visible';
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$script" \
  "step-web-visible" \
  "(document.getElementById('audit-list')?.textContent || '').includes('policy')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "Web 审计场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

echo "e2e-audit-ui OK: TUI/Web 均展示统一审计（策略+轮换）"
