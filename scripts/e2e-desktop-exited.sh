#!/usr/bin/env bash
# 已结束会话的回放处理：桌面启动时只收尾一次，不反复重订阅。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
# lib-timeout 必须在**顶层** source：放进 `repo="$(cd ... && . lib && pwd)"`
# 的命令替换里只会定义在子 shell 中，父进程用不到 run_with_timeout（实测 command not found）。
. ./scripts/lib-timeout.sh
cd "$repo"

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-desktop
DESKTOP=./target/debug/chorus-desktop
tmp="$(mktemp -d /tmp/chorus-e2e-desktop-exited.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

./target/debug/chorus-cli --socket "$tmp/d.sock" create --program sh --arg -c --arg "printf 'bye\n'" \
  --agent claude --workspace /tmp >/dev/null
sleep 1

if [ "$(uname)" != "Darwin" ] || ! xcrun -f metal >/dev/null 2>&1; then
  echo "e2e-desktop-exited SKIP（无 Metal 工具链）"
  exit 0
fi

set +e
CHORUS_DESKTOP_DEBUG=1 run_with_timeout 60 $DESKTOP --socket "$tmp/d.sock" --auto-quit-ms 2500 >"$tmp/desk.log" 2>&1
status=$?
set -e
[ "$status" -eq 0 ] || { echo "已结束会话场景退出码异常: $status"; tail -8 "$tmp/desk.log"; exit 1; }
count=$(grep -c "replay session_exited=true" "$tmp/desk.log" || true)
[ "$count" -eq 1 ] || { echo "已结束会话回放处理次数异常: $count"; grep "session_exited" "$tmp/desk.log" | head -4; exit 1; }
grep -q "subscribed .* session" "$tmp/desk.log" && { echo "已结束会话不应保留订阅"; exit 1; } || true

# 第二阶段：完全空态（无任何会话）应渲染空态引导
kill "$daemon_pid" 2>/dev/null; wait "$daemon_pid" 2>/dev/null || true
mkdir -p "$tmp/empty-data"
./target/debug/chorus-daemon --socket "$tmp/e.sock" --data-dir "$tmp/empty-data" >"$tmp/empty-daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/empty-daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/empty-daemon.log" || { echo "空态 daemon 未就绪"; exit 1; }
set +e
CHORUS_DESKTOP_DEBUG=1 run_with_timeout 60 $DESKTOP --socket "$tmp/e.sock" --auto-quit-ms 2000 >"$tmp/empty.log" 2>&1
empty_status=$?
set -e
[ "$empty_status" -eq 0 ] || { echo "空态场景退出码异常: $empty_status"; tail -8 "$tmp/empty.log"; exit 1; }
grep -q "render empty_state sessions=0" "$tmp/empty.log" \
  || { echo "空态引导未渲染"; tail -8 "$tmp/empty.log"; exit 1; }

echo "e2e-desktop-exited OK: 已结束会话首屏收尾一次无重订阅；空态引导正常渲染"
