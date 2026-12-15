#!/usr/bin/env bash
# 构建并安装 iOS 薄壳到模拟器（无 Xcode 工程，swiftc 直接编译成 .app）。
#
# 设计取舍：本仓库不引入 .xcodeproj（二进制工程文件难 review、易冲突）。
# 薄壳只有一个 Swift 文件，用 swiftc 直接编译 + 手工打 .app 足够，且完全可脚本化。
#
# 用法：
#   ./scripts/ios-shell.sh build          # 只构建到 target/ios/ChorusApp.app
#   ./scripts/ios-shell.sh run            # 构建 + 装进模拟器 + 启动
#   ./scripts/ios-shell.sh verify ADDR    # 构建 + 启动 + 断言壳真的从 daemon 取到了会话
set -euo pipefail

[ "$(uname)" = "Darwin" ] || { echo "ios-shell 需要 macOS + Xcode"; exit 2; }
# 只有 macOS 不够：还要有 Swift 工具链与 iOS 模拟器运行时。
# 缺了就明确 SKIP（退出 0），而不是让调用方（CI）把环境缺失当成产品回归。
if ! command -v swiftc >/dev/null 2>&1; then
  echo "ios-shell SKIP：未找到 swiftc（需安装 Xcode 或 Command Line Tools）"
  exit 0
fi
if ! xcrun simctl list runtimes 2>/dev/null | grep -qi "ios"; then
  echo "ios-shell SKIP：没有可用的 iOS 模拟器运行时"
  exit 0
fi
# Rust 的 iOS 模拟器 target 需要单独装；缺了会在 `cargo build --target` 时报
# `can't find crate for std`（v0.9.123 在 CI 上实测）。就地安装，幂等。
if ! rustup target list --installed 2>/dev/null | grep -qx "aarch64-apple-ios-sim"; then
  echo "==> 安装 Rust target aarch64-apple-ios-sim"
  rustup target add aarch64-apple-ios-sim || {
    echo "ios-shell SKIP：无法安装 aarch64-apple-ios-sim"
    exit 0
  }
fi
if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

mode="${1:-build}"
addr="${2:-127.0.0.1:7071}"
out="target/ios"
app="$out/ChorusApp.app"
bundle_id="dev.chorus.ios"
target_triple="aarch64-apple-ios-sim"

sdk="$(xcrun --sdk iphonesimulator --show-sdk-path)"

echo "==> 1/4 构建 Rust 内核（${target_triple}）"
cargo build --quiet -p chorus-mobile-core --target "$target_triple"
lib="target/$target_triple/debug/libchorus_mobile_core.dylib"
[ -f "$lib" ] || { echo "缺少 $lib"; exit 1; }

echo "==> 2/4 生成 Swift 绑定"
rm -rf "$out/bindings"; mkdir -p "$out/bindings"
cargo run --quiet -p chorus-mobile-core --bin chorus-uniffi-bindgen -- generate \
  --library "$lib" --language swift --out-dir "$out/bindings" >/dev/null
for f in chorus_mobile_core.swift chorus_mobile_coreFFI.h; do
  [ -s "$out/bindings/$f" ] || { echo "绑定生成失败: $f"; exit 1; }
done

echo "==> 3/4 编译 SwiftUI 壳"
rm -rf "$app"; mkdir -p "$app"
swiftc -target arm64-apple-ios18.0-simulator \
  -sdk "$sdk" -Xcc -isysroot -Xcc "$sdk" \
  -import-objc-header "$out/bindings/chorus_mobile_coreFFI.h" \
  "$out/bindings/chorus_mobile_core.swift" platforms/ios/ChorusApp/ChorusApp.swift \
  -L "target/$target_triple/debug" -lchorus_mobile_core \
  -o "$app/ChorusApp" 2>&1 | grep -vE "clang: warning|reference to captured var" || true
[ -x "$app/ChorusApp" ] || { echo "Swift 编译失败"; exit 1; }

echo "==> 4/4 打包 .app"
cp "$lib" "$app/"
cat >"$app/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Chorus</string>
  <key>CFBundleIdentifier</key><string>$bundle_id</string>
  <key>CFBundleExecutable</key><string>ChorusApp</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.6.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>MinimumOSVersion</key><string>18.0</string>
  <key>UIDeviceFamily</key><array><integer>1</integer></array>
  <key>UILaunchScreen</key><dict/>
</dict>
</plist>
PLIST
install_name_tool -add_rpath "@executable_path" "$app/ChorusApp" 2>/dev/null || true
codesign --force --sign - "$app" >/dev/null 2>&1
echo "ios-build-ok: $app"

[ "$mode" = "build" ] && { echo "（只构建。用 run / verify 装进模拟器）"; exit 0; }

device="${CHORUS_SIM_DEVICE:-$(xcrun simctl list devices available | grep -m1 -oE '[0-9A-F-]{36}')}"
[ -n "$device" ] || { echo "找不到可用模拟器"; exit 1; }
xcrun simctl boot "$device" 2>/dev/null || true
for _ in $(seq 1 40); do
  xcrun simctl list devices | grep -q "$device (Booted)" && break
  sleep 0.5
done
xcrun simctl terminate "$device" "$bundle_id" 2>/dev/null || true
xcrun simctl install "$device" "$app"

if [ "$mode" = "run" ]; then
  SIMCTL_CHILD_CHORUS_IOS_ADDR="$addr" xcrun simctl launch "$device" "$bundle_id" >/dev/null
  echo "ios-launch-ok: 已装入并启动（device=${device}）"
  exit 0
fi
# verify 模式：先起 daemon 再启动壳，否则壳首次连接必然失败（并会先写入失败状态文件）

# verify：断言壳真的从 daemon 取到会话（读沙盒里的状态文件，不靠肉眼看截图）
host="${addr%%:*}"
port="${addr##*:}"
./target/debug/chorus-daemon --tcp "127.0.0.1:$port" --token web-token --data-dir "$out/data" \
  >"$out/daemon.log" 2>&1 &
daemon_pid=$!
trap 'kill $daemon_pid 2>/dev/null || true' EXIT
for _ in $(seq 1 100); do grep -q READY "$out/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$out/daemon.log" 2>/dev/null || { echo "daemon 未就绪（端口被占用？）:"; tail -3 "$out/daemon.log"; exit 1; }
./target/debug/chorus-cli --tcp "127.0.0.1:$port" --token web-token create \
  --program sh --arg -c --arg "printf '\$ cargo test\ntest result: ok. 152 passed\n'; sleep 300" \
  --agent ios-e2e --workspace /tmp >/dev/null
sleep 1

# 清掉上一轮的状态文件，避免读到旧成功结果造成假阳性
container_before="$(xcrun simctl get_app_container "$device" "$bundle_id" data 2>/dev/null || true)"
rm -f "$container_before/Documents/chorus-status.json" 2>/dev/null || true
xcrun simctl terminate "$device" "$bundle_id" 2>/dev/null || true
SIMCTL_CHILD_CHORUS_IOS_ADDR="$addr" xcrun simctl launch "$device" "$bundle_id" >/dev/null
echo "ios-launch-ok: 已装入并启动（device=${device}）"
status_file=""
for _ in $(seq 1 40); do
  container="$(xcrun simctl get_app_container "$device" "$bundle_id" data 2>/dev/null || true)"
  candidate="$container/Documents/chorus-status.json"
  if [ -s "$candidate" ]; then status_file="$candidate"; break; fi
  sleep 0.5
done
[ -n "$status_file" ] || { echo "壳未写出状态文件（连接可能失败）"; exit 1; }

python3 - "$status_file" <<'PY' || exit 1
import json, sys
data = json.load(open(sys.argv[1], encoding="utf-8"))
if not data.get("connected"):
    print("壳未连接:", data.get("error")); sys.exit(1)
sessions = data.get("sessions") or []
match = [s for s in sessions if s.get("agent") == "ios-e2e"]
if not match:
    print("壳未取到预期会话:", sessions); sys.exit(1)
row = match[0]
if not (row.get("results") or 0) >= 1:
    print("壳取到的成果数异常:", row); sys.exit(1)
print(f"ios-shell-connected-ok: {row['agent']} state={row['state']} results={row['results']}")
PY
echo "ios-shell-verify OK: 模拟器内的壳真实连上 daemon 并取到会话"
