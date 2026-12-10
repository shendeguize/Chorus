#!/usr/bin/env bash
# 存储统计：storage 命令反映会话数与字节；prune 后统计下降。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-storage.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')

cli() { $CLI --socket "$tmp/d.sock" "$@"; }

# 空目录
empty=$(cli storage)
echo "$empty" | grep -q "sessions=0" || { echo "空目录统计异常: $empty"; exit 1; }
echo "$empty" | grep -q "data_bytes=[0-9][0-9]*" || { echo "缺少 data_bytes"; exit 1; }

# 2 个退出 + 1 个运行中
for i in 1 2; do
  cli create --program sh --arg -c --arg "printf 'storage-$i\n'" --agent "s-$i" --workspace /tmp >/dev/null
  sleep 0.4
done
cli create --program sh --arg -c --arg "sleep 30" --agent storage-live --workspace /tmp >/dev/null
sleep 0.6

stats=$(cli storage)
sessions=$(echo "$stats" | sed -n 's/^sessions=//p')
live=$(echo "$stats" | sed -n 's/^live=//p')
exited=$(echo "$stats" | sed -n 's/^exited=//p')
bytes=$(echo "$stats" | sed -n 's/^session_bytes=//p')
[ "$sessions" -ge 3 ] || { echo "sessions 统计不符: $stats"; exit 1; }
[ "$live" -eq 1 ] || { echo "live 统计不符: $stats"; exit 1; }
[ "$exited" -ge 2 ] || { echo "exited 统计不符: $stats"; exit 1; }
[ "$bytes" -gt 0 ] || { echo "session_bytes 应为正: $stats"; exit 1; }

# prune 后 exited 归零、字节下降
cli prune --keep 0 >/dev/null
after=$(cli storage)
exited2=$(echo "$after" | sed -n 's/^exited=//p')
bytes2=$(echo "$after" | sed -n 's/^session_bytes=//p')
[ "$exited2" -eq 0 ] || { echo "prune 后 exited 应为 0: $after"; exit 1; }
[ "$bytes2" -lt "$bytes" ] || { echo "prune 后字节应下降: before=$bytes after=$bytes2"; exit 1; }

# JSON 输出可用于监控
cli --json storage | grep -q '"data_bytes"' || { echo "storage --json 缺少字段"; exit 1; }

# TUI 同步面板展示存储摘要
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --sync --wait-ms 200 >"$tmp/tui.txt" 2>&1 || true
tr -d ' ' <"$tmp/tui.txt" | grep -q "存储:sessions=" || { echo "TUI 未显示存储摘要"; head -10 "$tmp/tui.txt"; exit 1; }

# Web 同步区展示存储摘要
if [ -x "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" ] && command -v node >/dev/null 2>&1; then
  script="(async () => {
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    const wait = async (fn, limit = 150) => {
      for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
      return false;
    };
    const text = () => (document.getElementById('storage-info')?.textContent || '');
    if (!(await wait(() => text().includes('sessions=')))) return 'FAIL no-storage; ' + text();
    if (!(await wait(() => text().includes('数据目录')))) return 'FAIL no-data-bytes; ' + text();
    return 'step-tui-visible,step-web-visible';
  })()"
  node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$script" \
    "step-web-visible" \
    "!!document.getElementById('storage-info')" \
    >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "Web 存储展示失败"; tail -8 "$tmp/cdp.err"; exit 1; }
  grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1
fi

echo "e2e-storage OK: 统计准确、prune 后占用下降（$bytes → $bytes2 bytes），TUI/Web 可见存储摘要"
