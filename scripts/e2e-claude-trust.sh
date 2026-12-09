#!/usr/bin/env bash
# 真实 claude 交互闭环：等待信任提示 → Down+Enter 选择「信任」→ 断言进入 REPL。
# 不发送任何模型 prompt（不发对话、不消耗额度）；未安装 claude 时 SKIP。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

if ! command -v claude >/dev/null 2>&1; then
  echo "e2e-claude-trust SKIP（未安装 claude）"
  exit 0
fi

cargo build --quiet -p chorus-daemon -p chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-claude-trust.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

cli() { ./target/debug/chorus-cli --socket "$tmp/d.sock" "$@"; }
strip() { perl -pe 's/\e\[[0-9;?]*[A-Za-z]//g; s/\e\][^\x07\x1b]*[\x07\x1b]//g' | tr -d ' '; }

session=$(cli create --program claude --agent claude-code --workspace /tmp)
[ -n "$session" ] || { echo "创建 claude 会话失败"; exit 1; }

# 1) 等信任提示
seen=0
for _ in $(seq 1 40); do
  sleep 0.5
  cli tail "$session" --timeout-ms 400 2>/dev/null | strip >"$tmp/screen.txt" || true
  if grep -qi "trustthisfolder" "$tmp/screen.txt"; then seen=1; break; fi
done
[ "$seen" = 1 ] || { echo "未等到 claude 信任提示"; exit 1; }

# 1b) 真实输出应自动触发 ApprovalRequested（且仅一条）
detected=0
for _ in $(seq 1 40); do
  events=$(cli events "$session" 2>/dev/null || true)
  count=$(printf '%s\n' "$events" | grep -c "ApprovalRequested" || true)
  if [ "$count" -ge 1 ]; then detected=1; break; fi
  sleep 0.2
done
[ "$detected" = 1 ] || { echo "真实 claude 信任提示未触发 ApprovalRequested"; cli events "$session"; exit 1; }
[ "$count" -eq 1 ] || { echo "ApprovalRequested 重复 $count 次"; exit 1; }

# 2) 选择「Yes, I trust this folder」并确认
cli send "$session" $'\x1b[B'
sleep 0.4
cli send "$session" $'\r'

# 3) 断言进入 REPL（出现 Claude Code 版本横幅/输入提示）
repl=0
for _ in $(seq 1 30); do
  sleep 0.5
  cli tail "$session" --timeout-ms 400 2>/dev/null | strip >"$tmp/screen.txt" || true
  if grep -qi "claudecode" "$tmp/screen.txt" && { grep -qi "automode" "$tmp/screen.txt" || grep -qi "❯" "$tmp/screen.txt"; }; then
    repl=1; break
  fi
done
[ "$repl" = 1 ] || { echo "未进入 REPL"; tail -20 "$tmp/screen.txt"; exit 1; }

state="$(cli list | grep "$session" || true)"
echo "e2e-claude-trust OK: 交互式 REPL 已就绪 ${state}"
