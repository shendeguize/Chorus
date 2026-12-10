#!/usr/bin/env bash
# TUI 断线重连：daemon 被杀后自动重连、刷新列表、重新订阅，输入仍可达会话。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

if [ "$(uname)" != "Darwin" ]; then
  echo "e2e-tui-reconnect SKIP（仅 macOS 提供 script 伪终端语义）"
  exit 0
fi

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-tui-reconnect.XXXXXX)"
cleanup() { { kill "${tui_pid:-0}" "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

start_daemon() {
  ./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >>"$tmp/daemon.log" 2>&1 &
  daemon_pid=$!
  echo "$daemon_pid" >"$tmp/pid"
  for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
  grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }
}

start_daemon
session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'connected\n'; while read line; do printf 'echo:%s\n' \"\$line\"; done" \
  --agent tui-reconnect --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }
sleep 0.3

(
  sleep 4
  kill -9 "$(cat "$tmp/pid")" 2>/dev/null || true
  # 保持断开 > 一个健康检查周期（2s），让 TUI 观察到断开
  sleep 2.5
  : >"$tmp/daemon.log"
  start_daemon
  sleep 3
  printf 'i'
  sleep 0.6
  # 原始模式下回车是 \r（\n 会被当作普通字符输入）
  printf 'hello-reconnect\r'
  sleep 2.5
  printf 'q'
  sleep 0.5
) | TERM=xterm-256color script -q /dev/null sh -c \
  "stty rows 40 cols 120; exec ./target/debug/chorus-tui --socket '$tmp/d.sock'" \
  >"$tmp/tui.raw" 2>&1 &
tui_pid=$!
wait "$tui_pid" 2>/dev/null || true

plain=$(perl -pe 's/\e\[[0-9;?]*[A-Za-z]//g; s/\e\][^\x07\x1b]*[\x07\x1b]//g' <"$tmp/tui.raw" | tr -d ' ')
echo "$plain" | grep -q "已重新连接" || {
  echo "TUI 未显示重连状态"; echo "$plain" | tail -5 | cut -c1-200; exit 1;
}
# 输入成功的判据放在会话回显（下面 tail 检查）；这里只确认 TUI 未报发送失败
echo "$plain" | grep -q "发送失败" && { echo "TUI 重连后发送失败"; exit 1; }

# 重连后旧会话被标记 interrupted，TUI 应自动 resume：对最新 running 会话做回显检查
live=$($CLI --socket "$tmp/d.sock" list | awk -F'\t' '$4 == "running" {print $1; exit}')
[ -n "$live" ] || { echo "重连后没有 running 会话"; $CLI --socket "$tmp/d.sock" list; exit 1; }
tail_out=$($CLI --socket "$tmp/d.sock" tail "$live" --timeout-ms 800 2>/dev/null || true)
echo "$tail_out" | grep -q "echo:hello-reconnect" || {
  echo "重连后输入未送达会话: $tail_out"; exit 1;
}

echo "e2e-tui-reconnect OK: daemon 重启后 TUI 自动重连、恢复 interrupted 会话并继续输入"
