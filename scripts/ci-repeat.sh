#!/usr/bin/env bash
# 重复执行全量 CI 并汇总每轮结果：用于排查偶发失败 / 稳定性体检。
# 用法：scripts/ci-repeat.sh [轮数，默认 3] [传给 ci.sh 的参数...]
set -uo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

rounds=${1:-3}
case "$rounds" in
  ''|*[!0-9]*) echo "轮数必须为正整数: $rounds" >&2; exit 2 ;;
esac
[ "$rounds" -ge 1 ] && [ "$rounds" -le 50 ] || { echo "轮数需在 1..50" >&2; exit 2; }
shift || true
ci_args=("$@")
if [ "${#ci_args[@]}" -eq 0 ]; then
  ci_args=(--cross --spikes --e2e)
fi

tmp="$(mktemp -d /tmp/chorus-ci-repeat.XXXXXX)"
trap 'rm -rf "$tmp"' EXIT

echo "重复 CI：$rounds 轮，参数: ${ci_args[*]}"
fail=0
total_start=$(perl -MTime::HiRes=time -e 'printf "%.0f", time*1000')
for round in $(seq 1 "$rounds"); do
  log="$tmp/round-$round.log"
  start=$(perl -MTime::HiRes=time -e 'printf "%.0f", time*1000')
  if ./scripts/ci.sh "${ci_args[@]}" >"$log" 2>&1; then
    status="PASS"
  else
    status="FAIL"
    fail=1
  fi
  end=$(perl -MTime::HiRes=time -e 'printf "%.0f", time*1000')
  elapsed=$(( end - start ))
  tests=$(grep -E "test result: ok\. [0-9]+ passed" "$log" | awk '{p+=$4} END {print p+0}')
  e2e=$(grep -cE "^==> e2e:" "$log" || true)
  printf 'round %s: %s tests=%s e2e=%s 用时=%.1fs\n' "$round" "$status" "$tests" "$e2e" "$(awk "BEGIN{print $elapsed/1000}")"
  if [ "$status" = "FAIL" ]; then
    keep="/tmp/chorus-ci-repeat-round-${round}-$(date +%s).log"
    cp "$log" "$keep" 2>/dev/null || true
    echo "--- 失败摘要（round ${round}）:"
    grep -E "FAIL|panicked|error:|失败|未知参数" "$log" | head -10
    echo "--- 完整日志保留于: $keep"
  fi
done
total_end=$(perl -MTime::HiRes=time -e 'printf "%.0f", time*1000')
total_elapsed=$(( total_end - total_start ))
printf '合计: %s 轮，用时 %.1fs\n' "$rounds" "$(awk "BEGIN{print $total_elapsed/1000}")"

if [ "$fail" -ne 0 ]; then
  echo "ci-repeat 结果: 存在失败轮次"
  exit 1
fi
echo "ci-repeat 结果: $rounds/$rounds 轮全部通过"
