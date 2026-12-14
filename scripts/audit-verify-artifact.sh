#!/usr/bin/env bash
# 产物体检脚本的「有效性审计」：故意造坏包，确认 verify-artifact.sh 会红。
#
# 动机：v0.9.47 曾发现某门禁检查了错误的名字却一直绿着（写反的比较、漏掉的前导 *）。
# 产物体检尤其危险 —— 它绿了就意味着「包没问题」，一旦它自己有 bug，
# 我们会把坏包发出去。所以它本身必须被反向验证。
#
# 用法：./scripts/audit-verify-artifact.sh
set -uo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d "${TMPDIR:-/tmp}/chorus-vaudit.XXXXXX")
trap 'chmod -R u+rwx "$work" 2>/dev/null; rm -rf "$work" 2>/dev/null' EXIT

BIN_D=./target/debug
for b in chorus-daemon chorus-cli chorus-tui; do
  [ -x "$BIN_D/$b" ] || { echo "缺少 $BIN_D/${b}（先 cargo build）"; exit 1; }
done

pass=0; fail=0
check() { # $1=名称 $2=包路径
  if ./scripts/verify-artifact.sh "$2" >/dev/null 2>&1; then
    echo "  ✗ 假绿: $1 —— 坏包竟然体检通过"
    fail=$((fail + 1))
  else
    echo "  ✓ 有效: $1"
    pass=$((pass + 1))
  fi
}

mkpkg() { # $1=目录名，后续文件由调用方放
  local d="$work/$1"
  mkdir -p "$d"
  for b in chorus-daemon chorus-cli chorus-tui; do cp "$BIN_D/$b" "$d/"; done
  cp README.md CHANGELOG.md LICENSE-MIT LICENSE-APACHE "$d/" 2>/dev/null
  echo "$d"
}

echo "=== 产物体检有效性审计（造坏包 → 必须变红）"

# 1) 缺可执行文件
d=$(mkpkg chorus-aarch64-apple-darwin); rm -f "$d/chorus-tui"
(cd "$work" && tar -czf a1.tar.gz chorus-aarch64-apple-darwin)
check "缺少可执行文件" "$work/a1.tar.gz"

# 2) 缺文档
d=$(mkpkg chorus-aarch64-apple-darwin); rm -f "$d/CHANGELOG.md"
(cd "$work" && tar -czf a2.tar.gz chorus-aarch64-apple-darwin)
check "缺少文档" "$work/a2.tar.gz"

# 3) Linux 包缺平台说明
d=$(mkpkg chorus-x86_64-unknown-linux-gnu)
(cd "$work" && tar -czf a3.tar.gz chorus-x86_64-unknown-linux-gnu)
check "Linux 包缺无桌面壳说明" "$work/a3.tar.gz"

# 4) Windows 包缺平台说明
d=$(mkpkg chorus-x86_64-pc-windows-msvc)
(cd "$work" && tar -czf a4.tar.gz chorus-x86_64-pc-windows-msvc)
check "Windows 包缺 Windows 说明" "$work/a4.tar.gz"

# 5) 空包（连顶层目录都没有）
mkdir -p "$work/empty"
(cd "$work/empty" && tar -czf "$work/a5.tar.gz" .)
check "空包" "$work/a5.tar.gz"

echo ""
echo "结果: 有效 ${pass} / 假绿 ${fail}"
[ "$fail" -eq 0 ] || exit 1
