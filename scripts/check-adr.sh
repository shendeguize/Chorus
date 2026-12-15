#!/usr/bin/env bash
# ADR 一致性检查：ADR 里出现的**技术名词**必须能在依赖或代码里找到对应实现，
# 否则该 ADR 就是在描述一个不存在的系统。
#
# 动机：v0.9.56 审计 23 个 ADR 时发现 3 处偏差：
# - ADR 0009 声称用 SQLite/Postgres，实际是分段文件（该决策被放弃但文档未改）
# - ADR 0013 声称桌面「受环境阻塞」，实际早已可用
# - ADR 0014 声称 v1 支持 L1 容器隔离，全仓库没有任何容器代码
# 前两处是「说过时了」，第三处是「说了没做」——后者会让读者误判产品能力。
set -uo pipefail
cd "$(dirname "$0")/.."

fail=0

# 1) 声称用某个数据库/运行时，仓库里必须有对应依赖或代码
check_claim() { # $1=ADR 文件 $2=名词 $3=搜索路径
  local adr=$1 word=$2 where=$3
  # ADR 里出现该词，且不在「修订/未实现/放弃/只是意图」这类否定语境同一行
  # 只看**肯定式**断言：同一行出现「使用/采用/用/基于/依赖」+ 该名词，
  # 且不含否定语（未实现/放弃/不是事实/只是意图/修订/没有/无/非/不）。
  local hits
  hits=$(grep -inE "(使用|采用|基于|依赖|用)[^，。；]*${word}" "$adr" 2>/dev/null \
    | grep -viE "未实现|放弃|不是事实|只是意图|修订|没有|无 |非 |不是|不采用|不使用" || true)
  [ -n "$hits" ] || return 0
  if ! grep -rqi "$word" $where 2>/dev/null; then
    echo "FAIL $(basename "$adr") 声称使用「${word}」，但 ${where} 里找不到对应实现"
    fail=1
  fi
}

check_claim docs/adr/0009-event-log-and-snapshot.md "sqlite"   "crates/ Cargo.toml"
check_claim docs/adr/0009-event-log-and-snapshot.md "postgres" "crates/ Cargo.toml"
check_claim docs/adr/0014-isolation-levels.md       "devcontainer" "crates/"

# 2) 每个 ADR 的「状态」行必须存在且取值合法
for f in docs/adr/00*.md; do
  case "$(basename "$f")" in 0000-*) continue ;; esac
  status=$(grep -m1 -oE '状态：[A-Za-z（(][^ ]*' "$f" | sed 's/状态：//')
  if [ -z "$status" ]; then
    echo "FAIL $(basename "$f") 缺少「状态：」行"
    fail=1
  fi
done

# 3) 状态仍是 Proposed 的 ADR 必须写明「当前实施状态」或「复核」记录。
#    实测：0021 写「M1 前二选一」，而项目早已过 M1 —— 决策悬了一年多没人动，
#    实际走的是 A/B 之外的第三种状态（沿用原依赖），文档里完全查不到。
for f in docs/adr/00*.md; do
  case "$(basename "$f")" in 0000-*) continue ;; esac
  if grep -q '状态：Proposed' "$f"; then
    if ! grep -qE '当前实施状态|复核' "$f"; then
      echo "FAIL $(basename "$f") 状态仍是 Proposed 但没有「当前实施状态」或「复核」记录"
      fail=1
    fi
  fi
done

[ "$fail" = "0" ] && echo "ok   ADR 与实现一致（数据库/容器断言 + 状态行 + 悬空决策复核）"
exit "$fail"
