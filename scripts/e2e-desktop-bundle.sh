#!/usr/bin/env bash
# 桌面壳打包验收：生成 .app、校验 Info.plist/图标、用打包后的可执行文件跑 probe 与开窗冒烟。
set -euo pipefail

[ "$(uname)" = "Darwin" ] || { echo "e2e-desktop-bundle SKIP（仅 macOS）"; exit 0; }
if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
# lib-timeout 必须在**顶层** source：放进 `repo="$(cd ... && . lib && pwd)"`
# 的命令替换里只会定义在子 shell 中，父进程用不到 run_with_timeout（实测 command not found）。
. ./scripts/lib-timeout.sh
cd "$repo"

# 二进制必须比源码新：本项目多次出现「改完没 rebuild 就测，读到旧二进制」（3 次）。
# 该脚本自己调用 build-macos-app.sh 会重新构建，这里仅做一次显式确认。
_ensure_fresh() {
  local bin=$1
  [ -e "$bin" ] || return 0   # 尚未构建时交给后面的 build 处理
  if [ -n "$(find crates -name '*.rs' -newer "$bin" -print -quit 2>/dev/null)" ]; then
    echo "二进制 $bin 比源码旧，请先 cargo build（避免读到旧实现）"
    exit 1
  fi
}
_ensure_fresh ./target/debug/chorus-desktop

out="$(mktemp -d /tmp/chorus-bundle.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$out"; }
trap cleanup EXIT

./scripts/build-macos-app.sh --out "$out" >"$out/build.log" 2>&1
grep -q "签名校验: OK" "$out/build.log" || { echo "构建未输出签名校验结果"; tail -5 "$out/build.log"; exit 1; }
signing_mode=$(sed -n 's/.*（签名: \([a-z-]*\)）.*/\1/p' "$out/build.log" | head -1)
app="$out/Chorus.app"
[ -x "$app/Contents/MacOS/chorus-desktop" ] || { echo "缺少可执行文件"; exit 1; }
[ -f "$app/Contents/Resources/Chorus.icns" ] || { echo "缺少图标"; exit 1; }
codesign --verify --deep --strict "$app" 2>/dev/null || { echo "应用签名校验失败"; exit 1; }
case "$signing_mode" in
  developer-id) echo "signing-ok: Developer ID（分发签名）" ;;
  ad-hoc) echo "signing-ok: ad-hoc（本机自用；未安装 Developer ID 证书）" ;;
  *) echo "signing-ok: 未知模式 [$signing_mode]" ;;
esac

python3 - "$app/Contents/Info.plist" <<'PY'
import plistlib, sys
with open(sys.argv[1], 'rb') as handle:
    info = plistlib.load(handle)
for key in ["CFBundleName", "CFBundleIdentifier", "CFBundleExecutable", "CFBundleIconFile", "LSMinimumSystemVersion"]:
    assert key in info, f"Info.plist 缺少 {key}"
assert info["CFBundleExecutable"] == "chorus-desktop", info
assert info["CFBundleIconFile"] == "Chorus", info
print(f"plist-ok: {info['CFBundleIdentifier']} {info['CFBundleVersion']}")
PY

# 打包后的二进制应能连 daemon 并输出 probe JSON
./target/debug/chorus-daemon --socket "$out/d.sock" --data-dir "$out/data" >"$out/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q READY "$out/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$out/daemon.log" || { echo "daemon 未就绪"; exit 1; }
./target/debug/chorus-cli --socket "$out/d.sock" create --program sh --arg -c \
  --arg "printf 'bundle-probe\n'; sleep 20" --agent bundle-agent --workspace /tmp >/dev/null
sleep 0.6
"$app/Contents/MacOS/chorus-desktop" --socket "$out/d.sock" --probe >"$out/probe.json"
python3 - "$out/probe.json" <<'PY'
import json, sys
data = json.load(open(sys.argv[1], encoding="utf-8"))
assert data["ok"] is True, data
agents = [row["agent"] for row in data["sessions"]]
assert "bundle-agent" in agents, agents
print(f"probe-ok: {agents}")
PY

# 开窗冒烟（自动退出）
if command -v xcrun >/dev/null 2>&1 && xcrun -f metal >/dev/null 2>&1; then
  set +e
  run_with_timeout 60 "$app/Contents/MacOS/chorus-desktop" --socket "$out/d.sock" --auto-quit-ms 1200 >"$out/gui.log" 2>&1
  gui_status=$?
  set -e
  [ "$gui_status" -eq 0 ] || { echo "打包应用开窗失败: $gui_status"; tail -8 "$out/gui.log"; exit 1; }
  grep -q "window opened" "$out/gui.log" || { echo "打包应用未创建窗口"; tail -8 "$out/gui.log"; exit 1; }
  echo "gui-ok: $(grep -o 'window opened in [^ ]*' "$out/gui.log" | head -1)"
else
  echo "gui-skip: 无 Metal 工具链"
fi

echo "e2e-desktop-bundle OK: .app 打包（Info.plist/图标/签名/公证钩子）与打包后运行均验证通过"
