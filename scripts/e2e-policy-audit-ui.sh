#!/usr/bin/env bash
# 策略变更审计展示：TUI 策略面板与 Web 策略区显示最近变更。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-policy-audit-ui SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-policy-audit-ui SKIP（未安装 node）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-policy-audit-ui.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
[ -n "$http_addr" ] || { echo "daemon 未就绪"; exit 1; }

$CLI --socket "$tmp/d.sock" policy allow /tmp/workspace >/dev/null
$CLI --socket "$tmp/d.sock" policy deny /tmp/workspace >/dev/null

# TUI 快照：最近变更应显示 allow / deny
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --policy --wait-ms 200 >"$tmp/tui.txt" 2>&1 || true
plain=$(tr -d ' ' <"$tmp/tui.txt")
echo "$plain" | grep -q "最近变更" || { echo "TUI 未显示最近变更"; head -10 "$tmp/tui.txt"; exit 1; }
echo "$plain" | grep -q "allow" || { echo "TUI 未显示 allow 审计"; exit 1; }
echo "$plain" | grep -q "deny" || { echo "TUI 未显示 deny 审计"; exit 1; }

# Web：策略区显示最近变更，添加规则后自动刷新审计
script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const history = () => (document.getElementById('policy-history')?.textContent || '');
  if (!(await wait(() => history().includes('allow') && history().includes('deny')))) {
    return 'FAIL no-history; ' + history();
  }
  document.getElementById('policy-input').value = '/tmp/web-audit';
  document.getElementById('policy-add').click();
  if (!(await wait(() => history().includes('/tmp/web-audit')))) return 'FAIL no-refresh; ' + history();
  return 'step-tui-visible,step-web-history';
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$script" \
  "step-web-history" \
  "(document.getElementById('policy-history')?.textContent || '').includes('allow')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "Web 审计场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

echo "e2e-policy-audit-ui OK: TUI/Web 均展示策略变更审计，Web 操作后自动刷新"
