#!/usr/bin/env bash
# 工作区安全：任何「验证类脚本」都不能丢弃未提交的改动。
#
# 动机（v0.9.106）：audit-gates.sh 的 probe 用 `git checkout --` 恢复被破坏的文件，
# 而 git checkout 会丢掉所有未提交修改 —— 整整三轮的 README 修正都是这样丢的，
# 而且每次都是「提交前的最后一次审计」把它冲掉，于是提交进仓库的是旧内容。
#
# 这里**不递归调用审计**（那会无限循环），只做静态检查：
# 脚本里若出现 `git checkout --` / `git restore` / `git reset --hard`，
# 就可能在某次运行中吞掉用户的工作。
set -uo pipefail
cd "$(dirname "$0")/.."

fail=0
# 允许清单：明确无害的位置（目前没有）
for f in scripts/*.sh; do
  case "$(basename "$f")" in
    check-worktree-safety.sh) continue ;;   # 本文件自身会提到这些命令
  esac
  hits=$(grep -nE 'git (checkout --|restore|reset --hard)' "$f" 2>/dev/null | grep -v '^\s*#' || true)
  if [ -n "$hits" ]; then
    echo "FAIL $(basename "$f") 使用了会丢弃未提交改动的 git 命令："
    printf '%s\n' "$hits" | head -3 | sed 's/^/    /'
    fail=1
  fi
done

if [ "$fail" = "0" ]; then
  echo "ok   验证脚本不会丢弃未提交改动"
fi
exit "$fail"
