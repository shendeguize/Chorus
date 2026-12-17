#!/usr/bin/env bash
# WASM 壳：daemon 重启后会话显示 interrupted，页面按钮恢复并订阅新会话。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-wasm-resume SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-wasm-resume SKIP（未安装 node）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-wasm-resume.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

start_daemon() {
  ./target/debug/chorus-daemon --socket "$tmp/d.sock" --ws 127.0.0.1:0 --http 127.0.0.1:0 \
    --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
  daemon_pid=$!
  for _ in $(seq 1 60); do
    grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break
    sleep 0.1
  done
  ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
  http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
  [ -n "$ws_addr" ] && [ -n "$http_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }
}

start_daemon
old_id=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'started\n'; while read line; do printf 'echo:%s\n' \"\$line\"; done" \
  --agent wasm-resume --workspace /tmp)
[ -n "$old_id" ] || { echo "创建会话失败"; exit 1; }

kill -9 "$daemon_pid" 2>/dev/null || true
wait "$daemon_pid" 2>/dev/null || true
sleep 0.3
start_daemon

script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const sessions = () => (window.s7_sessions_text ? window.s7_sessions_text() : '');
  if (!(await wait(() => sessions().includes('interrupted')))) return 'FAIL no-interrupted; ' + sessions();
  window.s7_resume('${old_id}');
  if (!(await wait(() => sessions().includes('running')))) return 'FAIL no-running; ' + sessions();
  if (!(await wait(() => (window.s7_out() || '').includes('started')))) {
    return 'FAIL no-subscribe; raw=' + JSON.stringify((window.s7_out() || '').slice(-100));
  }
  window.s7_send('wasm-resume');
  if (!(await wait(() => (window.s7_out() || '').includes('echo:wasm-resume')))) {
    return 'FAIL no-echo; raw=' + JSON.stringify((window.s7_out() || '').slice(-100));
  }
  return 'step-interrupted-visible,step-resume-click,step-resume-interactive';
})()"

node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$script" "step-interrupted-visible|step-resume-click|step-resume-interactive" \
  "(window.s7_sessions_text ? window.s7_sessions_text() : '').includes('interrupted')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "WASM resume 场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

running=$($CLI --socket "$tmp/d.sock" list | awk -F'\t' '$4 == "running" {print $1; exit}')
[ -n "$running" ] && [ "$running" != "$old_id" ] || { echo "未产生恢复会话"; exit 1; }
echo "e2e-wasm-resume OK: WASM 显示 interrupted，恢复后可交互（${old_id} → ${running}）"

# 第二部分：含历史会话（v0.9.160 之前 WASM 没有「含历史」选项 —— TUI --all / 桌面 SetHistory /
# Web session-all 都有）。建一个自己会退出的会话 → 重启 daemon（它就成磁盘上的历史会话）
# → 页面勾上「含历史」→ 列表里应出现带「历史」标记的会话。
hist_id=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c --arg "printf 'wasm-history-done\\n'" \
  --agent wasm-history --workspace /tmp)
[ -n "$hist_id" ] || { echo "创建历史会话失败"; exit 1; }
# 等它真的退出（list 不含它，但 list --all 有它）：这样重启后才是「历史会话」，
# 而不是内存里 restoring 的 interrupted。
for _ in $(seq 1 150); do
  if ! $CLI --socket "$tmp/d.sock" list 2>/dev/null | grep -q "wasm-history" \
     && $CLI --socket "$tmp/d.sock" list --all 2>/dev/null | grep -q "wasm-history"; then
    break
  fi
  sleep 0.1
done
kill -9 "$daemon_pid" 2>/dev/null || true
wait "$daemon_pid" 2>/dev/null || true
sleep 0.3
start_daemon

hist_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const sessions = () => (window.s7_sessions_text ? window.s7_sessions_text() : '');
  const box = document.getElementById('session-all');
  if (!box) return 'FAIL no-history-checkbox';
  // 默认不含历史：列表里不应出现刚才那个已退出的会话
  if (!(await wait(() => sessions().length > 0))) return 'FAIL no-sessions';
  if (sessions().includes('wasm-history')) return 'FAIL history-leaked-by-default; ' + sessions();
  // 勾上「含历史」→ 并触发刷新
  box.checked = true;
  box.dispatchEvent(new Event('change'));
  if (!(await wait(() => sessions().includes('wasm-history')))) {
    return 'FAIL no-history-after-toggle; ' + sessions();
  }
  if (!sessions().includes('历史')) return 'FAIL no-history-marker; ' + sessions();
  return 'step-history-checkbox,step-history-visible';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$hist_script" "step-history-checkbox|step-history-visible" \
  "!!document.getElementById('session-all')" \
  >"$tmp/cdp-hist.out" 2>"$tmp/cdp-hist.err" || { echo "WASM 含历史场景失败"; tail -8 "$tmp/cdp-hist.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp-hist.out" | tail -1

echo "e2e-wasm-resume OK: WASM 显示 interrupted + 可恢复 + 含历史会话（v0.9.160）"
