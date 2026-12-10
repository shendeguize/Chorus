#!/usr/bin/env bash
# 审批策略 UI：TUI --policy 展示规则，Web 页面可添加/移除规则。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-approval-policy-ui SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-approval-policy-ui SKIP（未安装 node）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-policy-ui.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
[ -n "$http_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

# CLI 添加规则 → TUI 快照可见
$CLI --socket "$tmp/d.sock" policy allow /tmp/workspace >/dev/null
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --policy --wait-ms 200 >"$tmp/tui.txt" 2>&1 || true
tr -d ' ' <"$tmp/tui.txt" | grep -q "/tmp/workspace" || { echo "TUI 策略面板未显示规则"; head -8 "$tmp/tui.txt"; exit 1; }

# Web 页面添加 / 移除规则
script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const list = () => (document.getElementById('policy-list')?.textContent || '');
  if (!(await wait(() => list().includes('/tmp/workspace')))) return 'FAIL cli-rule-missing; ' + list();
  document.getElementById('policy-input').value = '/tmp/other';
  document.getElementById('policy-add').click();
  if (!(await wait(() => list().includes('/tmp/other')))) return 'FAIL add-failed; ' + list();
  const buttons = Array.from(document.querySelectorAll('#policy-list button'));
  const remove = buttons[buttons.length - 1];
  remove.click();
  if (!(await wait(() => !list().includes('/tmp/other')))) return 'FAIL remove-failed; ' + list();
  return 'step-tui-visible,step-web-add,step-web-remove';
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$script" \
  "step-web-add|step-web-remove" \
  "(document.getElementById('policy-list')?.textContent || '').includes('/tmp/workspace')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "Web 策略场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

$CLI --socket "$tmp/d.sock" policy | grep -q "/tmp/workspace" || { echo "规则意外丢失"; exit 1; }
echo "e2e-approval-policy-ui OK: TUI 展示规则，Web 可添加/移除规则"
