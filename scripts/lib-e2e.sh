#!/usr/bin/env bash
# E2E 共享工具：轮询等待而不是固定 sleep。
#
# 背景：89 个 E2E 脚本里有 497 处 `sleep N`，但只有 1 个脚本用轮询等待。
# 固定 sleep 有两个问题：
#   - 慢机器（CI、低配笔记本）上等不够 → **假失败**，难以与真实回归区分
#   - 快机器上白等 → 整套 E2E 变慢
# 这个库提供「等到条件成立，最多 N 秒」的工具，超时才失败。
#
# 用法：
#   . scripts/lib-e2e.sh
#   wait_until 20 "会话就绪" test -n "$sid"
#   wait_until 20 "出现 PASSED" grep -q PASSED /tmp/out.log
#   wait_until_sh 20 "文件生成" '[ -s /tmp/report.md ]'

# wait_until <超时秒> <描述> <命令...>
# 每 200ms 试一次；成功返回 0，超时打印描述并返回 1（不清场，由调用方决定）。
wait_until() {
  local limit=$1 desc=$2; shift 2
  local deadline=$(( $(date +%s) + limit ))
  while :; do
    if "$@" >/dev/null 2>&1; then return 0; fi
    [ "$(date +%s)" -ge "$deadline" ] && { echo "wait_until 超时（${limit}s）：${desc}"; return 1; }
    sleep 0.2
  done
}

# wait_until_sh <超时秒> <描述> <shell 表达式字符串>
# 用于需要管道/重定向等无法直接作为命令参数的场景。
wait_until_sh() {
  local limit=$1 desc=$2 expr=$3
  local deadline=$(( $(date +%s) + limit ))
  while :; do
    if eval "$expr" >/dev/null 2>&1; then return 0; fi
    [ "$(date +%s)" -ge "$deadline" ] && { echo "wait_until_sh 超时（${limit}s）：${desc}"; return 1; }
    sleep 0.2
  done
}

# wait_gone <超时秒> <描述> <命令...>：等到条件**不再**成立。
wait_gone() {
  local limit=$1 desc=$2; shift 2
  local deadline=$(( $(date +%s) + limit ))
  while :; do
    if ! "$@" >/dev/null 2>&1; then return 0; fi
    [ "$(date +%s)" -ge "$deadline" ] && { echo "wait_gone 超时（${limit}s）：${desc}"; return 1; }
    sleep 0.2
  done
}
