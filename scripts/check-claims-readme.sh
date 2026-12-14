#!/usr/bin/env bash
# README 技术断言检查：README 面向用户，比 ADR 更容易误导人。
# 声称用了某项技术/某个组件时，仓库里必须有对应实现；没有则必须显式标注「未实现/规划」。
#
# 动机：v0.9.57 查出 README 两处不符：
# - 「凭据只存 OS Keychain」→ 实际是本地 master.key + vault.enc，无 keychain 依赖
# - 架构图画了 chorus-server（控制面）→ 无此 crate，也未标注未实现
set -uo pipefail
cd "$(dirname "$0")/.."

fail=0

# 1) README 里出现的技术名词，仓库里必须有对应实现（或明确标注未实现）
check_word() { # $1=名词 $2=搜索路径
  local word=$1 where=$2
  local n
  n=$(grep -ci "$word" README.md 2>/dev/null | head -1 | tr -d '\n')
  [ "${n:-0}" -gt 0 ] || return 0
  grep -rqi "$word" $where 2>/dev/null && return 0
  # 没有实现：只有在**附近**（±5 行）显式标注未实现时才放行。
  # 架构图这类排版里标注不会和名词同处一行，所以按行号窗口判断。
  local line
  line=$(grep -in "$word" README.md | head -1 | cut -d: -f1)
  local ok=0
  if [ -n "$line" ]; then
    local from=$((line > 5 ? line - 5 : 1))
    local to=$((line + 5))
    if sed -n "${from},${to}p" README.md | grep -qiE "未实现|规划|计划中|尚未"; then
      ok=1
    fi
  fi
  if [ "$ok" = "0" ]; then
    echo "FAIL README 提到「${word}」，仓库里无对应实现，且附近未标注未实现"
    fail=1
  fi
}

check_word "keychain"      "crates/ Cargo.toml"
check_word "sqlite"        "crates/ Cargo.toml"
check_word "postgres"      "crates/ Cargo.toml"
check_word "chorus-server" "crates/"

# 2) README 不得声称「只存 OS Keychain」这类绝对表述而没有实现
if grep -qi "只存 os keychain" README.md; then
  echo "FAIL README 声称「只存 OS Keychain」，但无 keychain 实现"
  fail=1
fi

[ "$fail" = "0" ] && echo "ok   README 技术断言均有实现或已标注规划"
exit "$fail"
