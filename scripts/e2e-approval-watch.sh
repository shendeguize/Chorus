#!/usr/bin/env bash
# 审批自动探测：agent 输出信任提示 → daemon 自动发 ApprovalRequested（去重）→ TUI 显示 → CLI 审批写回。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-approval-watch.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'Do you trust the files in this folder?\n'; sleep 60" \
  --agent claude-code --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }

# 等待自动探测产生 ApprovalRequested
found=0
for _ in $(seq 1 50); do
  if $CLI --socket "$tmp/d.sock" events "$session" | grep -q "ApprovalRequested"; then found=1; break; fi
  sleep 0.1
done
[ "$found" -eq 1 ] || { echo "未自动产生 ApprovalRequested"; $CLI --socket "$tmp/d.sock" events "$session"; exit 1; }

# 去重：同一提示不重复发
count=$($CLI --socket "$tmp/d.sock" events "$session" | grep -c "ApprovalRequested" || true)
[ "$count" -eq 1 ] || { echo "ApprovalRequested 重复 $count 次"; exit 1; }

# TUI 快照显示需审批
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 300 >"$tmp/tui.txt"
tr -d ' ' <"$tmp/tui.txt" | grep -q "需审批" || { echo "TUI 未显示需审批"; head -6 "$tmp/tui.txt"; exit 1; }

# 审批后事件闭环
$CLI --socket "$tmp/d.sock" approve "$session" | grep -q "seq=" || { echo "approve 失败"; exit 1; }
sleep 0.2
$CLI --socket "$tmp/d.sock" events "$session" | grep -q "ApprovalResolved" || { echo "未记录 ApprovalResolved"; exit 1; }

# 审批负载携带触发上下文（detail）
$CLI --socket "$tmp/d.sock" events --json "$session" >"$tmp/events.jsonl"
python3 - "$tmp/events.jsonl" <<'PY'
import json, sys
records = [json.loads(line) for line in open(sys.argv[1], encoding="utf-8") if line.strip()]
requests = [
    r["event"]["ApprovalRequested"]
    for r in records
    if "ApprovalRequested" in r.get("event", {})
]
assert requests, "缺少 ApprovalRequested"
detail = requests[0].get("detail", "")
assert "trust" in detail.lower(), detail
print(f"approval-detail-ok: {detail!r}")
PY

echo "e2e-approval-watch OK: 信任提示自动触发单次 ApprovalRequested（含 detail 上下文），TUI 可见，审批写回 ApprovalResolved"
