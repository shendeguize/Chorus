#!/usr/bin/env bash
# TUI 同步面板快照：显示版本/条数/epoch；轮换后 epoch 递增。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-tui-sync.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

$CLI --socket "$tmp/d.sock" vault-set tui.key "sk-tui" >/dev/null
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --sync --wait-ms 300 >"$tmp/tui1.txt"
compact1=$(tr -d ' ' <"$tmp/tui1.txt")
echo "$compact1" | grep -q "保险库版本" || { echo "同步面板缺少版本信息"; head -8 "$tmp/tui1.txt"; exit 1; }
echo "$compact1" | grep -q "凭据1条" || { echo "同步面板缺少凭据数"; head -8 "$tmp/tui1.txt"; exit 1; }
echo "$compact1" | grep -q "epoch0" || { echo "初始 epoch 应为 0"; head -8 "$tmp/tui1.txt"; exit 1; }
echo "$compact1" | grep -q "未配对设备" || { echo "未配对设备提示缺失"; exit 1; }

$CLI --socket "$tmp/d.sock" vault-rotate >/dev/null
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --sync --wait-ms 300 >"$tmp/tui2.txt"
compact2=$(tr -d ' ' <"$tmp/tui2.txt")
echo "$compact2" | grep -q "epoch1" || { echo "轮换后 epoch 应为 1"; head -8 "$tmp/tui2.txt"; exit 1; }

echo "e2e-tui-sync OK: 同步面板显示版本/凭据数/epoch，轮换后 epoch=1"
