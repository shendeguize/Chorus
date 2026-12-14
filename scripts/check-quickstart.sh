#!/usr/bin/env bash
# 上手命令可跑性：把发布页 / getting-started 里的命令**逐字照抄执行**，确认走通。
#
# 动机：v0.9.79 发现发布页「三分钟上手」的三条命令照抄执行会在最后一步失败
# （chorus-tui 提示「没有会话」），因为漏了「创建会话」这一步。
# 这类问题只有真的照抄跑一遍才能发现 —— 读代码时每一步都正确。
set -uo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d "${TMPDIR:-/tmp}/chorus-qs.XXXXXX")
sock="$work/d.sock"
pids=""
cleanup() {
  for p in $pids; do kill "$p" 2>/dev/null || true; done
  chmod -R u+rwx "$work" 2>/dev/null || true
  rm -rf "$work" 2>/dev/null || true
}
trap cleanup EXIT

DAEMON=./target/debug/chorus-daemon
CLI=./target/debug/chorus-cli
TUI=./target/debug/chorus-tui
for b in "$DAEMON" "$CLI" "$TUI"; do
  [ -x "$b" ] || { echo "缺少 ${b}（先 cargo build）"; exit 1; }
done

fail=0
ok() { echo "  ok   $1"; }
bad() { echo "  FAIL $1"; fail=1; }

# 第 1 步：起内核
"$DAEMON" --socket "$sock" --data-dir "$work/data" >"$work/d.log" 2>&1 &
pids="$pids $!"
up=0
for _ in $(seq 1 60); do grep -q READY "$work/d.log" 2>/dev/null && { up=1; break; }; sleep 0.1; done
[ "$up" = "1" ] && ok "第1步 daemon 就绪" || bad "第1步 daemon 未就绪"

# 第 2 步：列出 agent
"$CLI" --socket "$sock" agents >"$work/agents.txt" 2>&1
n=$(grep -cE "[[:space:]](installed|missing)[[:space:]]" "$work/agents.txt" || true)
[ "${n:-0}" -ge 8 ] && ok "第2步 agents 列出 ${n} 个适配器" || bad "第2步 agents 输出不完整（${n:-0} 行）"

# 第 3 步：建会话（这一步最容易漏，漏了第 4 步必失败）
sid=$("$CLI" --socket "$sock" create --program sh --arg -c \
  --arg "printf 'QUICKSTART_OK\n'; sleep 30" --agent qs --workspace "$work" 2>/dev/null)
[ -n "$sid" ] && ok "第3步 建会话 $sid" || bad "第3步 建会话失败"

# 第 4 步：TUI 能打开（无会话时会直接退出，正是要防的情况）
got=0
for _ in $(seq 1 40); do
  if "$CLI" --socket "$sock" snapshot "$sid" 2>/dev/null | grep -q QUICKSTART_OK; then got=1; break; fi
  sleep 0.2
done
[ "$got" = "1" ] && ok "第4步 会话有输出可供 TUI 展示" || bad "第4步 会话无输出"

# 反例：没有会话时 TUI 必须**给出可用提示**而不是静默失败
empty_sock="$work/empty.sock"
"$DAEMON" --socket "$empty_sock" --data-dir "$work/empty" >"$work/e.log" 2>&1 &
pids="$pids $!"
for _ in $(seq 1 60); do grep -q READY "$work/e.log" 2>/dev/null && break; sleep 0.1; done
msg=$(timeout 10 "$TUI" --socket "$empty_sock" --snapshot </dev/null 2>&1 || true)
printf '%s' "$msg" | grep -qE "没有会话|demo" \
  && ok "空状态提示可用（提到 --demo）" \
  || bad "空状态提示不清晰：$(printf '%s' "$msg" | head -1)"

if [ "$fail" -ne 0 ]; then
  echo "上手命令体检未通过"
  exit 1
fi
echo "上手命令体检通过：四步照抄可走通，空状态有可用提示"
