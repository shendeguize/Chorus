#!/usr/bin/env bash
# 后启动首屏一致性：审批与输出在会话已产生后，各壳首次打开仍能看到（回放解释一致）。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
# lib-timeout 必须在**顶层** source：放进 `repo="$(cd ... && . lib && pwd)"`
# 的命令替换里只会定义在子 shell 中，父进程用不到 run_with_timeout（实测 command not found）。
. ./scripts/lib-timeout.sh
cd "$repo"

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
tmp="$(mktemp -d /tmp/chorus-e2e-late-start.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q "READY http" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q "READY http" "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }
http=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
ws=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)

session=$(./target/debug/chorus-cli --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf '后启动首屏：测试通过\n\n'; printf 'Do you trust the files in this folder?\n'; sleep 120" \
  --agent claude --workspace /tmp)
sleep 1.5

# 1) TUI：快照需同时看到输出与待审批
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 350 >"$tmp/tui.txt" 2>&1 || true
plain=$(tr -d ' ' <"$tmp/tui.txt")
echo "$plain" | grep -q "测试通过" || { echo "TUI 首屏缺少输出"; head -6 "$tmp/tui.txt"; exit 1; }
echo "$plain" | grep -q "需审批" || { echo "TUI 首屏缺少待审批"; head -8 "$tmp/tui.txt"; exit 1; }
echo "tui-late-start-ok"

# 2) Web
web_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 100) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(250); }
    return false;
  };
  const out = () => (document.getElementById('output')?.textContent || '');
  const status = () => (document.getElementById('status')?.textContent || '');
  if (!(await wait(() => out().includes('测试通过')))) return 'FAIL no-output:' + out().slice(0, 60);
  if (!(await wait(() => status().includes('需审批')))) return 'FAIL no-approval:' + status().slice(0, 80);
  return 'web-late-start-ok';
})()"
node scripts/cdp-drive.mjs script "http://${http}/?token=web-token&session=${session}" \
  "$web_script" "" "!!document.getElementById('output')" >"$tmp/web.out" 2>"$tmp/web.err" \
  || { echo "Web 后启动首屏失败"; tail -8 "$tmp/web.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/web.out" | tail -1

# 3) WASM
wasm_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 100) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(250); }
    return false;
  };
  const term = () => (window.s7_terminal_text ? window.s7_terminal_text() : '');
  const approval = () => (window.s7_approval_text ? window.s7_approval_text() : '');
  if (!(await wait(() => term().includes('测试通过')))) return 'FAIL no-output:' + term().slice(0, 60);
  if (!(await wait(() => approval().includes('需审批')))) return 'FAIL no-approval:' + approval().slice(0, 80);
  return 'wasm-late-start-ok';
})()"
node scripts/cdp-drive.mjs script "http://${http}/static/index.html?ws=ws://${ws}&token=web-token" \
  "$wasm_script" "" "!!window.s7_terminal_text" >"$tmp/wasm.out" 2>"$tmp/wasm.err" \
  || { echo "WASM 后启动首屏失败"; tail -8 "$tmp/wasm.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/wasm.out" | tail -1

# 4) 桌面：回放恢复历史待审批
if [ "$(uname)" = "Darwin" ] && command -v xcrun >/dev/null 2>&1 && xcrun -f metal >/dev/null 2>&1; then
  cargo build --quiet -p chorus-desktop
  set +e
  CHORUS_DESKTOP_DEBUG=1 run_with_timeout 60 ./target/debug/chorus-desktop --socket "$tmp/d.sock" --auto-quit-ms 2000 >"$tmp/desk.log" 2>&1
  desk_status=$?
  set -e
  [ "$desk_status" -eq 0 ] || { echo "桌面后启动场景退出码异常: $desk_status"; tail -8 "$tmp/desk.log"; exit 1; }
  grep -q "pending_approval=true" "$tmp/desk.log" \
    || { echo "桌面首屏未恢复待审批"; tail -8 "$tmp/desk.log"; exit 1; }
  echo "desktop-late-start-ok"
else
  echo "desktop-late-start SKIP（无 Metal 工具链）"
fi

echo "e2e-late-start OK: TUI/Web/WASM/桌面 后启动首屏均能看到既有输出与待审批"
