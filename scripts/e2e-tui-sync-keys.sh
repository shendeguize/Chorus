#!/usr/bin/env bash
# TUI 交互式同步面板：真实按键 v → r（轮换）→ 关闭；以及 p → i 输入对端公钥发起配对。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

if [ "$(uname)" != "Darwin" ]; then
  echo "e2e-tui-sync-keys SKIP（仅 macOS 提供 script 伪终端语义）"
  exit 0
fi

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-tui-keys.XXXXXX)"
cleanup() {
  { kill "${tui_pid:-0}" "${daemon_pid:-0}" "${peer_pid:-0}"; wait "${daemon_pid:-0}" "${peer_pid:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
./target/debug/chorus-daemon --socket "$tmp/p.sock" --data-dir "$tmp/peer" >"$tmp/peer.log" 2>&1 &
peer_pid=$!
for _ in $(seq 1 60); do
  grep -q READY "$tmp/daemon.log" 2>/dev/null && grep -q READY "$tmp/peer.log" 2>/dev/null && break
  sleep 0.1
done
grep -q READY "$tmp/daemon.log" && grep -q READY "$tmp/peer.log" || { echo "daemon 未就绪"; exit 1; }

$CLI --socket "$tmp/d.sock" vault-set tui.key "sk-tui" >/dev/null
$CLI --socket "$tmp/d.sock" create --program sh --arg -c --arg "printf 'keys\n'; sleep 120" --agent tui --workspace /tmp >/dev/null
peer_pub=$($CLI --socket "$tmp/p.sock" device-pubkey)
[ -n "$peer_pub" ] || { echo "对端公钥获取失败"; exit 1; }

# 键序：v 打开同步面板 → r 轮换 → Esc 关闭 → p 配对面板 → i 输入对端公钥 → Enter → Esc → q
(
  sleep 4
  printf 'v'
  sleep 1.5
  printf 'r'
  sleep 1.5
  printf '\033'
  sleep 0.5
  printf 'p'
  sleep 0.5
  printf 'i'
  sleep 0.3
  printf '%s' "$peer_pub"
  sleep 0.5
  printf '\r'
  sleep 1
  printf '\033'
  sleep 0.5
  printf 'q'
  sleep 0.5
) | TERM=xterm-256color script -q /dev/null sh -c \
  "stty rows 40 cols 120; exec ./target/debug/chorus-tui --socket '$tmp/d.sock'" >"$tmp/tui.out" 2>&1 &
tui_pid=$!

for _ in $(seq 1 60); do
  kill -0 "$tui_pid" 2>/dev/null || break
  sleep 0.2
done
kill "$tui_pid" 2>/dev/null || true
wait "$tui_pid" 2>/dev/null || true

strip() { perl -pe 's/\e\[[0-9;?]*[A-Za-z]//g; s/\e\][^\x07\x1b]*[\x07\x1b]//g' | tr -d ' '; }
clean=$(strip <"$tmp/tui.out")

echo "$clean" | grep -q "保险库版本" || { echo "同步面板未渲染"; tail -5 "$tmp/tui.out"; exit 1; }
echo "$clean" | grep -q "轮换完成" || { echo "r 未触发轮换"; exit 1; }
# 交互式增量绘制只重绘变化单元，屏幕文本里 epoch 数字可能被拆开；以 daemon 状态为准
echo "$clean" | grep -q "短码SAS" || { echo "配对面板未显示 SAS"; exit 1; }

status=$($CLI --socket "$tmp/d.sock" vault-status)
echo "$status" | grep -q "epoch=1" || { echo "daemon epoch 应为 1: $status"; exit 1; }
echo "e2e-tui-sync-keys OK: 真实按键完成轮换（daemon epoch=1）与配对发起（SAS 显示）"
