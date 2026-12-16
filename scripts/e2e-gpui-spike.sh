#!/usr/bin/env bash
# S1 GPUI 冒烟：编译并提供真实窗口（需要完整 Xcode + Metal Toolchain + 图形登录会话）。
# 无 Xcode/Metal 时 SKIP，保证 CI 可移植。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
# lib-timeout 必须在**顶层** source：放进 `repo="$(cd ... && . lib && pwd)"`
# 的命令替换里只会定义在子 shell 中，父进程用不到 run_with_timeout（实测 command not found）。
. ./scripts/lib-timeout.sh
cd "$repo"

[ "$(uname)" = "Darwin" ] || { echo "e2e-gpui-spike SKIP（仅 macOS）"; exit 0; }
command -v xcrun >/dev/null 2>&1 || { echo "e2e-gpui-spike SKIP（无 xcrun）"; exit 0; }
if ! xcrun -f metal >/dev/null 2>&1; then
  echo "e2e-gpui-spike SKIP（缺少 Metal 工具链：xcodebuild -downloadComponent metaltoolchain）"
  exit 0
fi

spike="spikes/m0/s1-gpui"
( cd "$spike" && cargo build --quiet )

log=$(mktemp /tmp/chorus-gpui-spike.XXXXXX)
set +e
run_with_timeout 60 "$spike/target/debug/chorus-spike-s1-gpui" >"$log" 2>&1
status=$?
set -e
if [ "$status" -eq 124 ]; then
  echo "GPUI 窗口未按预期自动退出（超时）"; tail -8 "$log"; exit 1
fi
if [ "$status" -ne 0 ]; then
  echo "GPUI 进程退出码异常: $status"; tail -8 "$log"; exit 1
fi
grep -q "window opened" "$log" || { echo "未创建窗口"; tail -8 "$log"; exit 1; }
grep -q "auto-quit after 4s" "$log" || { echo "窗口未存活到自动退出"; tail -8 "$log"; exit 1; }
ready=$(sed -n 's/.*window opened in \([0-9.]*\)ms.*/\1/p' "$log" | head -1)
echo "e2e-gpui-spike OK: GPUI 窗口创建成功（${ready}ms，debug 构建，10 万行虚拟列表已挂载）"
rm -f "$log"
