#!/usr/bin/env bash
# 可移植的 `timeout`：macOS 默认**不带** GNU coreutils 的 timeout（GitHub 的
# macos-latest runner 就没有），直接调用会让脚本以 127 退出 —— 而本机若装过
# coreutils 就一切正常，这类差异只在 CI 上暴露（v0.9.122 实测踩到）。
#
# 用法：. "$(dirname "$0")/lib-timeout.sh" 然后 `run_with_timeout 10 cmd...`

if command -v timeout >/dev/null 2>&1; then
  run_with_timeout() { timeout "$@"; }
else
  # 退化为纯后台 + 等待，不实现超时（宁可慢，也不要因缺命令而失败）
  run_with_timeout() {
    local secs=$1; shift
    ( "$@" ) &
    local pid=$!
    local waited=0
    while kill -0 "$pid" 2>/dev/null; do
      sleep 1
      waited=$((waited + 1))
      if [ "$waited" -ge "$secs" ]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
        return 124
      fi
    done
    wait "$pid"
  }
fi
