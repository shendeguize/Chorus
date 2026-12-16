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
  # 排除 audit 脚本里的「破坏命令字符串」——那是**故意**写来验证门禁会红的，
  # 不是真的在跑。判据：该行是否出现在引号包裹的 probe 参数里（含 printf / sed -i 等破坏用法）。
  hits=$(grep -nE 'git (checkout --|restore|reset --hard)' "$f" 2>/dev/null \
    | grep -v '^\s*#' \
    | grep -vE 'printf .*git checkout|echo .*git checkout' || true)
  if [ -n "$hits" ]; then
    echo "FAIL $(basename "$f") 使用了会丢弃未提交改动的 git 命令："
    printf '%s\n' "$hits" | head -3 | sed 's/^/    /'
    fail=1
  fi
done

# 依赖 GNU `timeout`：macOS runner 上**没有**这个命令（GitHub 的 macos-latest
# 不装 coreutils），而本机若装过就一切正常 —— v0.9.122 实测就是这样在 CI 上失败的。
# 允许通过 scripts/lib-timeout.sh 的 `run_with_timeout` 间接使用。
for f in scripts/*.sh; do
  case "$(basename "$f")" in lib-timeout.sh|check-worktree-safety.sh) continue ;; esac
  hits=$(grep -nE '(^|[^_[:alnum:]-])timeout +[0-9]' "$f" 2>/dev/null | grep -v '^\s*#' || true)
  if [ -n "$hits" ]; then
    echo "FAIL $(basename "$f") 直接调用 GNU timeout（macOS runner 没有该命令）："
    printf '%s\n' "$hits" | head -2 | sed 's/^/    /'
    fail=1
  fi
done

if [ "$fail" = "0" ]; then
  echo "ok   验证脚本不会丢弃未提交改动，且不依赖 GNU timeout"
fi

# 脚本库必须在**顶层** source：放进 repo="$(cd ...; . lib && pwd)" 的命令替换里
# 只会定义在子 shell，父进程调用 run_with_timeout 会 command not found
# （v0.9.136 实测：7 个 e2e 脚本因此全坏，--e2e 走不完）。
# 原 bug 是**跨两行**的（repo="$(cd ..." 换行接 ". ./scripts/lib-timeout.sh && pwd)"
# —— 单行正则匹配不到（反向验证时实测没触发）。改用签名 `lib-timeout.sh && pwd)`。
bad_source=$(grep -rnE 'lib-timeout\.sh && pwd\)' scripts/*.sh 2>/dev/null \
  | grep -vE ':[0-9]+:[[:space:]]*#' || true)
if [ -n "$bad_source" ]; then
  echo "FAIL 这些脚本在命令替换里 source lib-timeout.sh（函数只在子 shell 生效）:"
  printf '%s\n' "$bad_source" | head -4 | sed 's/^/    /'
  fail=1
fi

exit "$fail"
