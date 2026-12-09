#!/usr/bin/env bash
# TUI + 真实 claude：创建会话 → 等待信任提示 → 用 TUI 快照渲染 → 断言「输出 + 提示高亮」。
# 不发送任何 prompt；未安装 claude 时 SKIP。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

if ! command -v claude >/dev/null 2>&1; then
  echo "e2e-tui-claude SKIP（未安装 claude）"
  exit 0
fi

cargo build --quiet -p chorus-daemon -p chorus-tui
cargo build --quiet -p chorus-client --example spawn_session

tmp="$(mktemp -d /tmp/chorus-e2e-tui-claude.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

session_id="$(./target/debug/examples/spawn_session "$tmp/d.sock" claude claude-code /tmp)"
[ -n "$session_id" ] || { echo "创建 claude 会话失败"; exit 1; }

# 等 claude 完成启动并打印信任确认界面
for _ in $(seq 1 30); do
  sleep 0.5
  ./target/debug/chorus-tui --socket "$tmp/d.sock" --session "$session_id" --snapshot --wait-ms 300 >"$tmp/tui.txt" 2>/dev/null || true
  if grep -qi "trust" "$tmp/tui.txt"; then break; fi
done

if ! grep -qi "trust" "$tmp/tui.txt"; then
  echo "e2e-tui-claude FAIL: claude 未出现信任提示"; head -20 "$tmp/tui.txt"; exit 1
fi
# 快照把 CJK 宽字符渲染为「字符+空格」，断言前去掉空格
if ! tr -d ' ' <"$tmp/tui.txt" | grep -q "信任"; then
  echo "e2e-tui-claude FAIL: TUI 未给出信任提示引导"; head -20 "$tmp/tui.txt"; exit 1
fi
if ! grep -q "claude-code" "$tmp/tui.txt"; then
  echo "e2e-tui-claude FAIL: 未显示 agent 名称"; head -20 "$tmp/tui.txt"; exit 1
fi

echo "e2e-tui-claude OK: 真实 claude 会话在 TUI 中渲染并命中信任提示引导"
