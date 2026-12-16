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

# 3) 能力动词承诺：「可逐项禁用」「可逐项加载」这类说法，代码里必须有对应开关。
# 实测 v0.9.134：README 写「官方插件集预装交付，可逐项禁用」，而
# chorus-plugins-official 只是骨架（编译进 daemon）、且没有任何 disable 开关。
# 这里只查**高置信度的能力动词**，且允许同段标注「尚未/规划」。
check_capability() { # $1=正则  $2=实现证据正则  $3=描述
  grep -qiE "$1" README.md || return 0
  if grep -rqE "$2" crates/ 2>/dev/null; then
    return 0
  fi
  # 附近有「尚未/未实现/规划」就不算夸大
  local line from to
  line=$(grep -inE "$1" README.md | head -1 | cut -d: -f1)
  from=$((line > 4 ? line - 4 : 1)); to=$((line + 4))
  if sed -n "${from},${to}p" README.md | grep -qE "尚未|未实现|规划|计划中"; then
    return 0
  fi
  echo "FAIL README 声称「${3}」但 crates/ 里找不到对应实现（也没有标注尚未/规划）"
  fail=1
}

# 「可逐项禁用」：需要**插件子系统里**存在某种 disable/enabled 开关。
# 证据正则不能太宽 —— 用 `disabled` 一词会匹配到 HTML 的 `option.disabled = true`
# （agent 下拉框的禁用），与「插件可逐项禁用」毫无关系（反向验证时实测误判）。
check_capability "可逐项禁用" "plugins?\.rs.*disable|PluginManager.*disable|fn .*(dis|un)load" "插件可逐项禁用"

# 6) README 说「四个壳……都在常规 CI 里做端到端验证」→ GitHub Actions 里必须
#    真有一个 macOS step 会跑带桌面壳的跨壳检查。
#    实测 v0.9.147：e2e-cross-shell-health.sh 只在 ubuntu 的 docs job 跑，
#    日志写着「（跳过桌面 probe：本平台无桌面壳）」—— 桌面壳从未在 CI 里验证过。
if grep -qE "都在常规 CI 里做端到端验证" README.md; then
  if awk '/name: 跨壳一致性/{f=1} f&&/runner\.os == .macOS./{ok=1} f&&/e2e-cross-shell-health\.sh/{f=0} END{exit !ok}' .github/workflows/ci.yml; then
    echo "ok   README 四壳 CI 端到端：macOS 有跨壳一致性 step（含桌面 probe）"
  else
    echo "FAIL README 说四壳都在常规 CI 里做端到端验证，但 CI 里没有 macOS 的跨壳一致性 step（桌面壳不会被验证）"
    fail=1
  fi
fi

[ "$fail" = "0" ] && echo "ok   README 技术断言均有实现或已标注规划"
exit "$fail"
