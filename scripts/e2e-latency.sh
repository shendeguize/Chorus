#!/usr/bin/env bash
# 端到端性能基线：命令 RTT、输入→回显延迟、5MB 输出读取+压缩耗时。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-latency.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }
now_ms() { perl -MTime::HiRes=time -e 'printf "%.0f", time*1000'; }

# 1) 命令 RTT（含 CLI 进程启动）
start=$(now_ms)
for _ in $(seq 1 10); do cli info >/dev/null; done
end=$(now_ms)
rtt_avg=$(( (end - start) / 10 ))
[ "$rtt_avg" -lt 300 ] || { echo "命令平均 RTT 过高: ${rtt_avg}ms (阈值 300ms)"; exit 1; }

# 2) 输入 → 回显延迟
session=$(cli create --program sh --arg -c \
  --arg "printf 'ready\n'; while read line; do printf 'echo:%s\n' \"\$line\"; done" \
  --agent latency --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }
sleep 0.5
start=$(now_ms)
cli send "$session" $'ping-latency\n' >/dev/null
seen=0
for _ in $(seq 1 200); do
  snapshot=$(cli snapshot "$session" 2>/dev/null || true)
  if printf '%s' "$snapshot" | grep -q "echo:ping-latency"; then seen=1; break; fi
  sleep 0.02
done
end=$(now_ms)
echo_latency=$(( end - start ))
[ "$seen" = 1 ] || { echo "未收到回显"; exit 1; }
[ "$echo_latency" -lt 3000 ] || { echo "输入→回显延迟过高: ${echo_latency}ms (阈值 3000ms)"; exit 1; }

# 3) 5MB 输出：读取 + 退出压缩耗时
start=$(now_ms)
bulk=$(cli create --program sh --arg -c --arg "yes bulk-marker | head -c 5000000" --agent bulk --workspace /tmp)
[ -n "$bulk" ] || { echo "创建 bulk 会话失败"; exit 1; }
truncated=0
for _ in $(seq 1 400); do
  state=$(cli snapshot "$bulk" 2>/dev/null || true)
  if printf '%s' "$state" | grep -q '"truncated": true'; then truncated=1; break; fi
  sleep 0.05
done
end=$(now_ms)
bulk_ms=$(( end - start ))
[ "$truncated" = 1 ] || { echo "5MB 会话未在时限内完成压缩"; exit 1; }
[ "$bulk_ms" -lt 20000 ] || { echo "5MB 读取+压缩耗时过高: ${bulk_ms}ms (阈值 20000ms)"; exit 1; }

# 4) 事件流延迟：订阅连接建立后，输入到事件被推送的耗时
stream_session=$(cli create --program sh --arg -c \
  --arg "printf 'ready\n'; while read line; do printf 'stream:%s\n' \"\$line\"; done" \
  --agent stream --workspace /tmp)
[ -n "$stream_session" ] || { echo "创建事件流会话失败"; exit 1; }
sleep 0.3
cli tail "$stream_session" --timeout-ms 8000 >"$tmp/tail.txt" 2>&1 &
tail_pid=$!
sleep 0.8
# 取 3 次探测的中位数，抵消调度抖动（单次偶发 90ms 会把趋势门禁误判为退化）
stream_samples=""
for probe in 1 2 3; do
  start=$(now_ms)
  cli send "$stream_session" "probe-stream-$probe"$'\n' >/dev/null
  stream_seen=0
  for _ in $(seq 1 400); do
    if grep -q "stream:probe-stream-$probe" "$tmp/tail.txt" 2>/dev/null; then stream_seen=1; break; fi
    sleep 0.002
  done
  end=$(now_ms)
  [ "$stream_seen" = 1 ] || { echo "订阅未收到事件（第 $probe 次探测）"; exit 1; }
  stream_samples="$stream_samples $(( end - start ))"
done
stream_latency=$(printf '%s\n' $stream_samples | sort -n | sed -n '2p')
kill "$tail_pid" 2>/dev/null || true
wait "$tail_pid" 2>/dev/null || true
[ "$stream_latency" -lt 800 ] || { echo "事件流延迟过高: ${stream_latency}ms (阈值 800ms)"; exit 1; }

size=$(cli storage | sed -n 's/^session_bytes=//p')

# 5) TUI 冷启动快照耗时（内部计时：进程启动→快照输出）
tui_start=$(now_ms)
tui_timing=$(CHORUS_TUI_TIMING=1 ./target/debug/chorus-tui --socket "$tmp/d.sock" \
  --snapshot --wait-ms 100 2>&1 >/dev/null | sed -n 's/^tui_ready_ms=//p' | head -1)
tui_end=$(now_ms)
tui_wall=$(( tui_end - tui_start ))
[ -n "$tui_timing" ] || { echo "TUI 未输出启动耗时（CHORUS_TUI_TIMING=1）"; exit 1; }
[ "$tui_timing" -lt 3000 ] || { echo "TUI 快照内部耗时过高: ${tui_timing}ms"; exit 1; }
[ "$tui_wall" -lt 4000 ] || { echo "TUI 快照总耗时过高: ${tui_wall}ms"; exit 1; }

# 6) 趋势记录：LATENCY_HISTORY 指向 JSONL 时追加本次结果，并对比上一次
if [ -n "${LATENCY_HISTORY:-}" ]; then
  mkdir -p "$(dirname "$LATENCY_HISTORY")"
  entry=$(printf '{"ts_ms":%s,"rtt_avg_ms":%s,"echo_ms":%s,"stream_ms":%s,"bulk_compact_ms":%s,"tui_ready_ms":%s,"session_bytes":%s}' \
    "$(now_ms)" "$rtt_avg" "$echo_latency" "$stream_latency" "$bulk_ms" "$tui_timing" "${size:-0}")
  if [ -s "$LATENCY_HISTORY" ]; then
    prev=$(tail -1 "$LATENCY_HISTORY")
    printf '%s\n' "$entry" >>"$LATENCY_HISTORY"
    trend_status=0
    trend_out=$(python3 - "$prev" "$entry" <<'PY'

import json, os, sys
prev, cur = json.loads(sys.argv[1]), json.loads(sys.argv[2])
fields = ["rtt_avg_ms", "echo_ms", "stream_ms", "bulk_compact_ms", "tui_ready_ms"]
parts = [f"{f}={prev.get(f, 0)}→{cur.get(f, 0)}" for f in fields]
print("latency 趋势（上次→本次）: " + " ".join(parts))
limit = float(os.environ.get("LATENCY_MAX_REGRESSION", "3.0"))
# 小数值抖动大（几毫秒的测量噪声），额外要求基线达到下限且绝对增量足够
floor_ms = float(os.environ.get("LATENCY_REGRESSION_FLOOR_MS", "25"))
min_delta_ms = float(os.environ.get("LATENCY_REGRESSION_MIN_DELTA_MS", "10"))
# 小基数（<100ms）指标受调度抖动影响大：还要求绝对增量/终值超过阈值才算退化
min_abs_ms = float(os.environ.get("LATENCY_REGRESSION_MIN_ABS_MS", "120"))
regressions = []
for field in fields:
    before, after = prev.get(field, 0), cur.get(field, 0)
    if before >= floor_ms and (after - before) >= min_delta_ms and after > before * limit:
        if before < 100 and (after - before) < min_abs_ms and after < 150:
            continue
        regressions.append(f"{field} {before}→{after} (x{after / before:.1f})")
if regressions:
    print("WARN latency 明显退化（阈值 x" + str(limit) + "）: " + "; ".join(regressions))
    if os.environ.get("LATENCY_STRICT") == "1":
        sys.exit(3)
PY
    ) || trend_status=$?
    printf '%s\n' "$trend_out"
    if [ "$trend_status" -eq 3 ]; then
      echo "FAIL latency 退化超过 LATENCY_MAX_REGRESSION（LATENCY_STRICT=1）"
      exit 1
    fi
  else
    printf '%s\n' "$entry" >>"$LATENCY_HISTORY"
    echo "latency 趋势: 首次记录写入 $LATENCY_HISTORY"
  fi
fi

echo "e2e-latency OK: rtt_avg=${rtt_avg}ms echo=${echo_latency}ms stream=${stream_latency}ms tui_ready=${tui_timing}ms 5MB+compact=${bulk_ms}ms session_bytes=${size}"
