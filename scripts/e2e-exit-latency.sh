#!/usr/bin/env bash
# 退出可见性：会话退出后应快速在 list/snapshot 可见（收尾压缩不再阻塞 ~3s），
# 且 SessionExited 是日志中的最后一条事件。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-exit.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }
now_ms() { perl -MTime::HiRes=time -e 'printf "%.0f", time*1000'; }

# 进程固定 500ms 后退出：create → list 可见 exit 的总耗时用于近似退出可见性
start=$(now_ms)
session=$(cli create --program sh --arg -c --arg "sleep 0.5; printf 'bye\n'" --agent exit-agent --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }

visible=0
for _ in $(seq 1 400); do
  if cli list | awk -F'\t' -v id="$session" '$1 == id && $4 ~ /^exit=/ {found=1} END {exit found?0:1}'; then
    visible=1
    break
  fi
  sleep 0.02
done
end=$(now_ms)
[ "$visible" = 1 ] || { echo "会话退出后未在列表可见"; exit 1; }
elapsed=$(( end - start ))
# 0.5s 进程时间 + 启动/轮询开销；旧实现固定等读取线程 3s，会明显超过阈值
[ "$elapsed" -lt 2000 ] || { echo "退出可见延迟过高: ${elapsed}ms（阈值 2000ms）"; exit 1; }

# snapshot 也应显示退出
snapshot=$(cli snapshot "$session")
printf '%s' "$snapshot" | grep -q '"exit_code": 0' || { echo "snapshot 未显示退出码"; exit 1; }

# SessionExited 必须是最后一条事件（收尾压缩不应把旧分片写到它之后）
cli events "$session" >"$tmp/events.txt"
last_kind=$(awk -F'\t' 'NF >= 2 {kind=$2} END {print kind}' "$tmp/events.txt")
[ "$last_kind" = "SessionExited" ] || { echo "最后一条事件应为 SessionExited，实际 $last_kind"; tail -3 "$tmp/events.txt"; exit 1; }

log_size=$(wc -c <"$tmp/data/${session}.log" | tr -d ' ')
echo "e2e-exit-latency OK: 退出可见 ${elapsed}ms，最后事件 SessionExited，日志 ${log_size} bytes"
