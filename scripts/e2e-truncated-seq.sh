#!/usr/bin/env bash
# 压缩后序号语义：LogTruncated 标记序号 = 被丢弃的最后一条，其后事件序号继续递增；
# 头部 SessionCreated/AgentSpawned 保留；snapshot.last_seq 与最后事件一致。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-tseq.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }

# 5MB 输出触发压缩（默认 4MiB 触发 / 1MiB 保留）
session=$(cli create --program sh --arg -c --arg "yes trunc-marker | head -c 5000000" --agent trunc --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }

# 先等会话退出，再等日志大小稳定（退出后的二次压缩是异步收尾）
exited=0
for _ in $(seq 1 400); do
  if cli list | grep -q "$session.*exit="; then exited=1; break; fi
  sleep 0.05
done
[ "$exited" = 1 ] || { echo "会话未退出"; chmod -R u+rwx "$tmp" 2>/dev/null || true; rm -rf "$tmp"; exit 1; }

log="$tmp/data/${session}.log"
# 退出收尾压缩是异步的（读取线程排空后才会二次压缩）：
# 轮询到「已截断 + 快照连续多次不变」即认为收尾完成
truncated=0
stable=0
last_snapshot=""
for _ in $(seq 1 200); do
  snapshot=$(cli snapshot "$session" 2>/dev/null || true)
  if printf '%s' "$snapshot" | grep -q '"truncated": true'; then truncated=1; fi
  if [ "$snapshot" = "$last_snapshot" ] && [ "$truncated" = 1 ]; then
    stable=$((stable + 1))
  else
    stable=0
  fi
  last_snapshot=$snapshot
  if [ "$stable" -ge 5 ]; then break; fi
  sleep 0.1
done
[ "$truncated" = 1 ] || { echo "未发生压缩"; exit 1; }
[ "$stable" -ge 5 ] || { echo "快照未稳定（可能在收尾压缩中）"; exit 1; }

cli events "$session" >"$tmp/events.txt"
cli snapshot "$session" >"$tmp/snapshot.json"
size=$(wc -c <"$tmp/data/${session}.log" | tr -d ' ')

python3 - "$tmp/events.txt" "$tmp/snapshot.json" "$size" <<'PY'
import json, sys

events_path, snapshot_path, size = sys.argv[1], sys.argv[2], int(sys.argv[3])
rows = []
for line in open(events_path, encoding="utf-8"):
    line = line.strip()
    if not line:
        continue
    seq_str, _, kind = line.partition("\t")
    rows.append((int(seq_str), kind.strip()))

assert rows, "事件列表为空"
assert rows[0][1] == "SessionCreated", f"首条应为 SessionCreated，实际 {rows[0]}"
assert any(kind == "AgentSpawned" for _, kind in rows[:4]), "头部应保留 AgentSpawned"

markers = [(seq, i) for i, (seq, kind) in enumerate(rows) if kind == "LogTruncated"]
assert markers, "缺少 LogTruncated 标记"

# 整体序号严格递增，无重复
seqs = [seq for seq, _ in rows]
assert all(b > a for a, b in zip(seqs, seqs[1:])), "事件序号必须严格递增"

# 每个标记的序号都大于它之前出现过的最大序号（= 被丢弃的最后一条），且其后仍有事件
for seq, index in markers:
    assert index > 0, "标记不能是第一条（头部应保留）"
    assert seq > max(s for s, _ in rows[:index]), f"标记序号 {seq} 应大于此前最大序号"
    assert index < len(rows) - 1, "标记之后应仍有保留的事件"

snapshot = json.load(open(snapshot_path, encoding="utf-8"))
assert snapshot["truncated"] is True, "snapshot.truncated 应为 true"
assert snapshot["last_seq"] == seqs[-1], (
    f"snapshot.last_seq={snapshot['last_seq']} 与最后事件 {seqs[-1]} 不一致"
)
assert size < 4_300_000, f"压缩后日志应有界（<4.3MiB，低于触发阈值），实际 {size}"

print(f"tseq-ok: {len(rows)} 条保留事件，标记 {len(markers)} 个，last_seq={seqs[-1]}，日志 {size} bytes")
PY

echo "e2e-truncated-seq OK: session=$session 压缩标记与序号语义正确"
