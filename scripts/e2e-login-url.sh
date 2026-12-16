#!/usr/bin/env bash
# 登录链接可复制：cursor-agent 的登录 URL 远超终端宽度被折行，
# 桌面/TUI 必须把它拼回完整形式（否则用户既点不了也复制不全）。
set -euo pipefail

[ "$(uname)" = "Darwin" ] || { echo "e2e-login-url SKIP（需要 macOS + Cursor）"; exit 0; }
cursor_bin="/Applications/Cursor.app/Contents/Resources/app/bin/cursor"
[ -x "$cursor_bin" ] || { echo "e2e-login-url SKIP（未安装 Cursor）"; exit 0; }
if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
# lib-timeout 必须在**顶层** source：放进 `repo="$(cd ... && . lib && pwd)"`
# 的命令替换里只会定义在子 shell 中，父进程用不到 run_with_timeout（实测 command not found）。
. ./scripts/lib-timeout.sh
cd "$repo"

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-desktop -p chorus-tui
CLI=./target/debug/chorus-cli
DESKTOP=./target/debug/chorus-desktop
TUI=./target/debug/chorus-tui

tmp="$(mktemp -d /tmp/chorus-e2e-loginurl.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; sleep 0.3; rm -rf "$tmp"; }
trap cleanup EXIT
mkdir -p "$tmp/ws"

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/d.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/d.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/d.log" || { echo "daemon 未就绪"; exit 1; }

sid=$($CLI --socket "$tmp/d.sock" create --program "$cursor_bin" --arg agent \
  --agent cursor-cli --workspace "$tmp/ws")
# 等 cursor 自安装 + 首屏出现，再回车进入登录页
for _ in $(seq 1 30); do
  sleep 1
  $CLI --socket "$tmp/d.sock" snapshot "$sid" 2>/dev/null | grep -q "Press any key" && break
done
$CLI --socket "$tmp/d.sock" send "$sid" $'\r' >/dev/null
for _ in $(seq 1 30); do
  sleep 1
  $CLI --socket "$tmp/d.sock" snapshot "$sid" 2>/dev/null | grep -q "loginDeepControl" && break
done

if ! $CLI --socket "$tmp/d.sock" snapshot "$sid" 2>/dev/null | grep -q "loginDeepControl"; then
  echo "e2e-login-url SKIP（cursor 未进入登录页，可能已登录）"
  exit 0
fi

# 1) TUI：状态栏折叠成长度提示（完整 URL 放不下，由 Ctrl+U 复制）
tui_line=$(run_with_timeout 25 "$TUI" --socket "$tmp/d.sock" --snapshot --wait-ms 800 --session "$sid" | tail -1)
printf '%s' "$tui_line" | tr -d ' ' | grep -qE "复制链接（[0-9]{3}字符）" \
  || { echo "TUI 未给出登录复制提示: $tui_line"; exit 1; }
echo "tui-login-hint-ok: 状态栏给出复制提示（含完整长度）"

# 2) 桌面：状态栏提取的 URL 应与 TUI 一致
run_with_timeout 45 "$DESKTOP" --socket "$tmp/d.sock" --copy-url-demo --auto-quit-ms 16000 \
  >"$tmp/gui.log" 2>&1 || true
desktop_len=$(grep -oE "copy-url-demo url_len=[0-9]+" "$tmp/gui.log" | sed 's/.*=//' | head -1)
[ "${desktop_len:-0}" -ge 100 ] || { echo "桌面未拼回完整链接（len=${desktop_len:-0}）"; grep copy-url "$tmp/gui.log" || true; exit 1; }
echo "desktop-login-url-ok: ${desktop_len} 字符"

echo "e2e-login-url OK: 折行登录链接在 TUI 与桌面均拼回完整形式"
