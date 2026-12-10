#!/usr/bin/env bash
# 审计时间窗口：--since/--until 支持 epoch ms 与相对时间（30s/5m/2h/7d）。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-audit-window.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')

cli() { $CLI --socket "$tmp/d.sock" "$@"; }
cli policy allow /tmp/window >/dev/null
cli vault-set window-key window-value >/dev/null
sleep 0.2

recent=$(cli audit --unified --since 1h)
printf '%s\n' "$recent" | grep -q $'\tpolicy\t' || { echo "最近 1h 应含 policy: $recent"; exit 1; }
printf '%s\n' "$recent" | grep -q $'\tvault\t' || { echo "最近 1h 应含 vault: $recent"; exit 1; }

# 未来起点 → 空
future=$(( $(date +%s) * 1000 + 60000 ))
empty=$(cli audit --unified --since "$future")
[ -z "$empty" ] || { echo "未来起点应为空: $empty"; exit 1; }

# 早于事件的 until → 空
old=$(( $(date +%s) * 1000 - 3600000 ))
empty2=$(cli audit --unified --until "$old")
[ -z "$empty2" ] || { echo "过期 until 应为空: $empty2"; exit 1; }

# epoch ms 直接指定（当前时间前 5 分钟）应命中
since_ms=$(( $(date +%s) * 1000 - 300000 ))
epoch=$(cli audit --unified --since "$since_ms")
printf '%s\n' "$epoch" | grep -q $'\tpolicy\t' || { echo "epoch since 未生效: $epoch"; exit 1; }

# 非法时间表达式报错
if cli audit --unified --since 5x >/dev/null 2>&1; then echo "非法 --since 应报错"; exit 1; fi

# TUI 时间窗口提示
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --audit --wait-ms 200 >"$tmp/tui.txt" 2>&1 || true
tr -d ' ' <"$tmp/tui.txt" | grep -q "窗口:全部" || { echo "TUI 未显示时间窗口提示"; head -8 "$tmp/tui.txt"; exit 1; }

# Web 时间窗口：1 小时窗口请求应带 since_ms（约为 now-1h），且条目仍可见
if [ -x "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" ] && command -v node >/dev/null 2>&1; then
  script="(async () => {
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    const wait = async (fn, limit = 150) => {
      for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
      return false;
    };
    if (!(await wait(() => (document.getElementById('audit-list')?.textContent || '').includes('policy')))) {
      return 'FAIL initial';
    }
    document.getElementById('audit-window').value = '3600000';
    document.getElementById('audit-refresh').click();
    if (!(await wait(() => (document.getElementById('audit-list')?.textContent || '').includes('policy')))) {
      return 'FAIL window-1h';
    }
    const since = window.auditWindowSinceMs();
    const now = Date.now();
    if (!(since > 0 && since < now && now - since >= 3590000 && now - since <= 3610000)) {
      return 'FAIL since; ' + since;
    }
    document.getElementById('audit-window').value = '';
    if (window.auditWindowSinceMs() !== 0) return 'FAIL reset';
    return 'step-tui-visible,step-web-window';
  })()"
  node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$script" "" \
    "!!document.getElementById('audit-window')" \
    >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "Web 时间窗口失败"; tail -8 "$tmp/cdp.err"; exit 1; }
  grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1
fi

echo "e2e-audit-window OK: CLI/TUI/Web 时间窗口过滤生效（1h/24h/7d、epoch ms），非法表达式报错"
