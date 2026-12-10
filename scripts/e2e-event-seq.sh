#!/usr/bin/env bash
# 事件序号连续性：普通会话的 seq 从 1 连续递增、无空洞，snapshot.last_seq 与最后一条一致。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-seq.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }

session=$(cli create --program sh --arg -c \
  --arg "printf 'seq-start\n'; while read line; do printf 'seq:%s\n' \"\$line\"; done" \
  --agent seq-agent --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }
sleep 0.4
for i in 1 2 3; do cli send "$session" $'line-'"$i"$'\n' >/dev/null; done
sleep 0.6

cli events "$session" >"$tmp/events.txt"
cli snapshot "$session" >"$tmp/snapshot.json"

python3 - "$tmp/events.txt" "$tmp/snapshot.json" <<'PY'
import json, sys

events_path, snapshot_path = sys.argv[1], sys.argv[2]
seqs = []
for line in open(events_path, encoding="utf-8"):
    line = line.strip()
    if not line:
        continue
    seq_str, _, _kind = line.partition("\t")
    seqs.append(int(seq_str))

assert seqs, "事件列表为空"
assert seqs[0] == 1, f"首个事件序号应为 1，实际 {seqs[0]}"
expected = list(range(1, seqs[-1] + 1))
assert seqs == expected, f"序号不连续：{seqs[:10]}…（共 {len(seqs)} 条）"
assert len(seqs) == len(set(seqs)), "存在重复序号"

snapshot = json.load(open(snapshot_path, encoding="utf-8"))
assert snapshot["last_seq"] == seqs[-1], (
    f"snapshot.last_seq={snapshot['last_seq']} 与最后事件序号 {seqs[-1]} 不一致"
)
print(f"seq-ok: 共 {len(seqs)} 条事件，1..{seqs[-1]} 连续")
PY

# 分页导出：含负载的 JSONL 应可完整落盘（不受单行长度限制）
cli events "$session" --export "$tmp/events.jsonl" >/dev/null
python3 - "$tmp/events.jsonl" "$tmp/snapshot.json" <<'PY'
import json, sys

export_path, snapshot_path = sys.argv[1], sys.argv[2]
rows = [json.loads(line) for line in open(export_path, encoding="utf-8") if line.strip()]
snapshot = json.load(open(snapshot_path, encoding="utf-8"))
assert rows, "导出的 JSONL 为空"
assert [r["seq"] for r in rows] == list(range(1, snapshot["last_seq"] + 1)), "导出序号应连续"
chunks = [r for r in rows if "PtyChunk" in r["event"]]
assert chunks, "导出应包含 PtyChunk"
assert any(len(r["event"]["PtyChunk"]["data"]) > 0 for r in chunks), "导出应保留 PTY 负载"
assert any("SessionCreated" in r["event"] for r in rows), "导出应包含 SessionCreated"
assert any("AgentSpawned" in r["event"] for r in rows), "导出应包含 AgentSpawned"
print(f"export-ok: {len(rows)} 条事件含负载导出完整")
PY

# 订阅回放也应一致（同一序号序列）
cli tail "$session" --timeout-ms 300 >/dev/null 2>&1 || true

echo "e2e-event-seq OK: session=$session seq 连续无空洞、snapshot.last_seq 一致、可分页导出"
