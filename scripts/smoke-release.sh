#!/usr/bin/env bash
# 发布前冒烟：只跑「用户拿到包第一件事就会做」的链路。
#
# 动机：release.yml 的 verify job 此前只跑单测 + 门禁，**一个 E2E 都没有**。
# 也就是说：单测全绿、门禁全绿，但跨壳协同或参数失效已经坏了，包照样发出去。
# 这里挑最快的三个端到端，覆盖「启动参数生效 / 三端能连上 / worktree 合并」。
set -uo pipefail
cd "$(dirname "$0")/.."
. ./scripts/lib-timeout.sh

fail=0
run() {
  local name=$1 script=$2
  printf '  %-26s ' "$name"
  if run_with_timeout 600 "./scripts/$script" >"/tmp/smoke-$script.log" 2>&1; then
    echo "ok"
  else
    echo "FAIL（日志 /tmp/smoke-$script.log）"
    tail -5 "/tmp/smoke-$script.log"
    fail=1
  fi
}

echo "=== 发布前冒烟（端到端）"
run "daemon 启动参数" "e2e-daemon-flags.sh"
run "跨壳健康" "e2e-cross-shell-health.sh"
# worktree 的 ACP 段依赖上游模型可用性。冒烟的目的是「核心链路是否通」，
# 不是验 ACP 协议细节（那个由 CI 的完整 E2E 覆盖）—— 所以这里跳过 ACP，
# 避免上游抖动把发布卡住。
CHORUS_SKIP_ACP=1
run "worktree 全流程" "e2e-worktree.sh"

if [ "$fail" -ne 0 ]; then
  echo "冒烟未通过（这些是用户拿到包会立刻走到的路径）"
  exit 1
fi
echo "冒烟通过：三个端到端链路均正常"
