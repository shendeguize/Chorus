#!/usr/bin/env bash
# 并发压力下重复跑 workspace 测试：用于暴露时序/资源竞争导致的偶发失败。
# 用法：scripts/stress-tests.sh [轮数，默认 3]
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

rounds=${1:-3}
tmp=$(mktemp -d /tmp/chorus-stress.XXXXXX)
trap 'rm -rf "$tmp"' EXIT

pids=()
for i in $(seq 1 "$rounds"); do
  (cargo test --workspace --no-fail-fast >"$tmp/run-$i.log" 2>&1; echo $? >"$tmp/exit-$i") &
  pids+=($!)
done
fail=0
for pid in "${pids[@]}"; do wait "$pid" || fail=1; done

for i in $(seq 1 "$rounds"); do
  code=$(cat "$tmp/exit-$i" 2>/dev/null || echo 1)
  if [ "$code" -ne 0 ]; then
    echo "run$i FAILED:"
    grep -E "FAILED|panicked at" "$tmp/run-$i.log" | head -8
    fail=1
  else
    echo "run$i ok"
  fi
done

if [ "$fail" -ne 0 ]; then
  echo "stress-tests FAILED"
  exit 1
fi
echo "stress-tests OK（$rounds 轮并发）"
