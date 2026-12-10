#!/usr/bin/env bash
# 并发会话压力：同时跑 N 个高吞吐会话（触发压缩），校验无丢数据/损坏/状态丢失。
# 用法：scripts/stress-sessions.sh [会话数，默认 4]
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

count=${1:-4}
case "$count" in
  ''|*[!0-9]*) echo "会话数必须为正整数: $count" >&2; exit 2 ;;
esac
[ "$count" -ge 1 ] && [ "$count" -le 32 ] || { echo "会话数需在 1..32" >&2; exit 2; }

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-stress-sessions.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 80); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }

started=$(perl -MTime::HiRes=time -e 'printf "%.0f", time*1000')
ids_file="$tmp/ids"
: >"$ids_file"
create_pids=()
for i in $(seq 1 "$count"); do
  (cli create --program sh --arg -c \
    --arg "head -c 2000000 /dev/zero | tr '\\0' 'z'" --agent "stress-$i" --workspace /tmp >>"$ids_file") &
  create_pids+=($!)
done
for pid in "${create_pids[@]}"; do wait "$pid"; done
[ "$(wc -l <"$ids_file")" -eq "$count" ] || { echo "会话创建数量不符: $(wc -l <"$ids_file")"; exit 1; }

# 等全部退出（最多 60s）
deadline=$(( $(date +%s) + 60 ))
while :; do
  exited=$(cli list | awk -F'\t' '$4 ~ /^exit=/ {c++} END {print c+0}')
  [ "$exited" -ge "$count" ] && break
  [ "$(date +%s)" -lt "$deadline" ] || { echo "仍有会话未退出: $exited/$count"; cli list; exit 1; }
  sleep 0.2
done
finished=$(perl -MTime::HiRes=time -e 'printf "%.0f", time*1000')
elapsed=$(( finished - started ))

# 每个会话：压缩生效 + snapshot.last_seq 与日志最大序号一致（无丢数据）
failures=0
while IFS= read -r id; do
  [ -n "$id" ] || continue
  cli snapshot "$id" >"$tmp/snap-$id.json"
  # 读取线程可能仍在排空（退出可见早于收尾压缩），轮询到「日志最大序号 == last_seq」即稳定
  stable=0
  for _ in $(seq 1 300); do
    log_max=$(cli events "$id" | awk -F'\t' 'NF >= 2 {seq=$1} END {print seq}')
    snap_last=$(cli snapshot "$id" | python3 -c 'import json,sys; print(json.load(sys.stdin)["last_seq"])')
    if [ "$log_max" = "$snap_last" ]; then stable=1; break; fi
    sleep 0.1
  done
  if [ "$stable" != 1 ]; then
    echo "FAIL $id: 日志最大序号 $log_max != snapshot.last_seq ${snap_last}（可能丢事件）"
    failures=$((failures + 1))
  fi
  python3 - "$id" "$tmp/snap-$id.json" "$tmp/data/$id.log" <<'PY' || failures=$((failures + 1))
import json, struct, sys

session, snapshot_path, log_path = sys.argv[1], sys.argv[2], sys.argv[3]
snapshot = json.load(open(snapshot_path, encoding="utf-8"))
if snapshot.get("exit_code") != 0:
    print(f"FAIL {session}: exit_code={snapshot.get('exit_code')}")
    sys.exit(1)
if not snapshot.get("truncated"):
    print(f"FAIL {session}: 未发生压缩")
    sys.exit(1)

raw = open(log_path, "rb").read()
seqs = []
pos = 0
while pos + 8 <= len(raw):
    magic, length = raw[pos], struct.unpack(">I", raw[pos + 1 : pos + 5])[0]
    if magic != 0xC1:
        print(f"FAIL {session}: 帧 magic 异常 @{pos}")
        sys.exit(1)
    end = pos + 5 + length
    if end > len(raw):
        break  # 尾部残帧（崩溃场景）允许
    pos = end
# 严格来说这里只校验帧头连续；序号一致性依赖 daemon 侧 replay
if pos != len(raw):
    print(f"FAIL {session}: 日志尾部有无法解析的残帧 @{pos}/{len(raw)}")
    sys.exit(1)
PY
done <"$ids_file"

[ "$failures" -eq 0 ] || { echo "失败会话数: $failures"; exit 1; }

# doctor：无损坏日志、无 fail
doctor=$(cli --json doctor)
printf '%s' "$doctor" | grep -q '"name": "session_logs"' || { echo "doctor 缺少 session_logs"; exit 1; }
printf '%s' "$doctor" | grep -q '"corrupt=' && { echo "doctor 报告日志损坏"; printf '%s' "$doctor"; exit 1; } || true
fails=$(printf '%s' "$doctor" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(sum(1 for c in d["checks"] if c["status"]=="fail"))')
[ "$fails" -eq 0 ] || { echo "doctor 存在 fail 项"; printf '%s' "$doctor"; exit 1; }

# 存储统计：会话数与预期一致
storage=$(cli storage)
sessions=$(printf '%s' "$storage" | sed -n 's/^sessions=//p')
[ "$sessions" -ge "$count" ] || { echo "storage.sessions=$sessions < $count"; exit 1; }

echo "stress-sessions OK: $count 个并发 2MB 会话，用时 ${elapsed}ms，全部压缩且日志健康（doctor 无损坏）"
