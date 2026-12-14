#!/usr/bin/env bash
# 死代码检测：`pub fn` 定义了但全仓库没有任何调用点。
#
# 动机：本项目多次出现「加了 public API 但没人用」的情况
# （`AcpSession::try_permission` / `reader_finished` / `session_exists_in_log`），
# 它们看起来可用，实际是误导。clippy 的 dead_code 只查 private，查不到 pub。
#
# 说明：pub fn 可能被外部 crate/下游使用，但本仓库是 workspace 单体，
# 所有消费者都在仓内 —— 因此「仓内零调用」基本等于死代码。
set -euo pipefail
cd "$(dirname "$0")/.."

dead=""
# 用 find 覆盖所有深度：`crates/*/src/**/*.rs` 在 bash 3.2（macOS 自带）
# 且未开 globstar 时只匹配一层，实测只覆盖 40/56 个文件。
# 当前漏掉的都是 tests/examples（恰好没有 pub fn），但将来会漏。
for src in $(find crates -name '*.rs' -not -path '*/target/*' | sort); do
  [ -f "$src" ] || continue
  # mobile-core 的 pub fn 由 Swift/Kotlin 经 uniffi 调用，仓内没有调用点是正常的
  case "$src" in crates/chorus-mobile-core/*) continue ;; esac
  while read -r fn; do
    [ -n "$fn" ] || continue
    # 跳过 trait 实现里的方法与明显的生命周期函数
    # 注意：grep 无匹配时返回 1，在 set -e 下会中断脚本
    calls=$(grep -rn --include="*.rs" "\.$fn(\|$fn(" crates/ 2>/dev/null \
      | grep -v "pub fn $fn" | grep -v "fn $fn(" | wc -l | tr -d ' ' || true)
    if [ "$calls" -eq 0 ]; then
      dead="$dead\n  $src: $fn"
    fi
  # 顶层与缩进的 pub fn 都要检查（此前只匹配 4 空格缩进，漏掉 trait 外的自由函数）
  done < <(grep -oE '^[[:space:]]*pub fn [a-z_0-9]+' "$src" 2>/dev/null \
             | sed 's/.*pub fn //' | sort -u)
done

if [ -n "$dead" ]; then
  echo -e "FAIL 发现未被调用的 public 函数:$dead"
  exit 1
fi
echo "ok   无未调用的 public 函数"
