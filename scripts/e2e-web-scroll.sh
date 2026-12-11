#!/usr/bin/env bash
# Web 会话切换：切走再切回时保持各自的阅读位置（不强制贴底）。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli
tmp="$(mktemp -d /tmp/chorus-e2e-web-scroll.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q "READY http" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q "READY http" "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }
http=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')

long_script="for i in \$(seq 1 200); do printf 'line %s\\n' \"\$i\"; done; while read l; do printf 'echo %s\\n' \"\$l\"; done"
session_a=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c --arg "$long_script" --agent scroll-a --workspace /tmp)
session_b=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c --arg "$long_script" --agent scroll-b --workspace /tmp)
[ -n "$session_a" ] && [ -n "$session_b" ] || { echo "创建会话失败"; exit 1; }
sleep 1.5

script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const box = () => document.getElementById('output');
  for (let i = 0; i < 80; i++) {
    if ((box()?.textContent || '').includes('line 200')) break;
    await sleep(200);
  }
  box().scrollTop = 120;
  box().dispatchEvent(new Event('scroll'));
  await sleep(300);
  const saved = box().scrollTop;
  const rows = () => [...document.querySelectorAll('#sessions .session')];
  const rowFor = (id) => rows().find((row) => (row.textContent || '').includes(id.slice(-6)));
  const targetB = rowFor('${session_b}');
  if (!targetB) return 'FAIL no-session-b';
  targetB.click();
  await sleep(700);
  const targetA = rowFor('${session_a}');
  if (!targetA) return 'FAIL no-session-a';
  targetA.click();
  await sleep(900);
  const restored = box().scrollTop;
  if (Math.abs(restored - saved) > 40) return 'FAIL restore saved=' + saved + ' restored=' + restored;
  return 'scroll-restore-ok saved=' + saved + ' restored=' + restored;
})()"
node scripts/cdp-drive.mjs script "http://${http}/?token=web-token&session=${session_a}" \
  "$script" "" "!!document.getElementById('sessions')" >"$tmp/cdp.out" 2>"$tmp/cdp.err" \
  || { echo "会话切换滚动位置失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

echo "e2e-web-scroll OK: 切换会话后各自阅读位置保持"
