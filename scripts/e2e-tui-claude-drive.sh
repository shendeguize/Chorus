#!/usr/bin/env bash
# TUI 原始按键模式驱动真实 claude：在 TUI 里 Ctrl+B 开原始模式 → Down+Enter 接受信任 → 断言进入 REPL。
# 不发送任何模型 prompt；未安装 claude（或非 macOS，缺 script/pty 行为差异）时 SKIP。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

if ! command -v claude >/dev/null 2>&1; then
  echo "e2e-tui-claude-drive SKIP（未安装 claude）"
  exit 0
fi
if [ "$(uname)" != "Darwin" ]; then
  echo "e2e-tui-claude-drive SKIP（仅 macOS 提供 script 伪终端语义）"
  exit 0
fi

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui

tmp="$(mktemp -d /tmp/chorus-e2e-tui-drive.XXXXXX)"
cleanup() {
  { kill "${tui_pid:-0}"; kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

cli() { ./target/debug/chorus-cli --socket "$tmp/d.sock" "$@"; }
session=$(cli create --program claude --agent claude-code --workspace /tmp)
[ -n "$session" ] || { echo "创建 claude 会话失败"; exit 1; }

# 在伪终端里跑 TUI：等待启动 → Ctrl+B 原始模式 → Down → Enter（接受信任）
(
  sleep 2
  printf '\002'
  sleep 0.6
  printf '\033[B'
  sleep 0.4
  printf '\r'
  sleep 25
) | TERM=xterm-256color script -q /dev/null sh -c \
  "stty rows 40 cols 120; exec ./target/debug/chorus-tui --socket '$tmp/d.sock'" >"$tmp/tui.out" 2>&1 &
tui_pid=$!

strip() { perl -pe 's/\e\[[0-9;?]*[A-Za-z]//g; s/\e\][^\x07\x1b]*[\x07\x1b]//g' | tr -d ' '; }
repl=0
for _ in $(seq 1 40); do
  sleep 0.5
  cli tail "$session" --timeout-ms 300 2>/dev/null | strip >"$tmp/screen.txt" || true
  if grep -qi "claudecode" "$tmp/screen.txt" && grep -qi "automode" "$tmp/screen.txt"; then
    repl=1
    break
  fi
done
[ "$repl" = 1 ] || { echo "未进入 REPL（TUI 驱动的按键未生效）"; tail -5 "$tmp/screen.txt"; exit 1; }

kill "$tui_pid" 2>/dev/null || true
wait "$tui_pid" 2>/dev/null || true
cli kill "$session" >/dev/null 2>&1 || true
echo "e2e-tui-claude-drive OK: TUI 原始按键模式成功驱动真实 claude 进入 REPL"
