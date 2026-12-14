#!/usr/bin/env bash
# 把 chorus-desktop 打包成 macOS .app（可双击启动）。
# 用法：scripts/build-macos-app.sh [--release] [--install] [--out DIR]
#   --release  使用 release 构建（体积/启动更优，编译更久）
#   --install  额外复制到 ~/Applications
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

[ "$(uname)" = "Darwin" ] || { echo "仅支持 macOS" >&2; exit 2; }

profile="debug"
install=0
out_dir="$repo/target"
while [ $# -gt 0 ]; do
  case "$1" in
    --release) profile="release" ;;
    --install) install=1 ;;
    --out) out_dir="$2"; shift ;;
    *) echo "未知参数: $1" >&2; exit 2 ;;
  esac
  shift
done

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[ -n "$version" ] || version="0.1.0"

echo "构建 chorus-desktop 与 chorus-daemon（${profile}）…"
# daemon 必须一起打进 .app：桌面壳会在自己所在目录找 chorus-daemon 来自动拉起
# （见 crates/chorus-desktop/src/app.rs 的 autospawn_daemon）。
# 只打 desktop 的话，用户下载 .app 双击后必然失败 —— 实测踩到。
if [ "$profile" = "release" ]; then
  cargo build --release -p chorus-desktop -p chorus-daemon
  bin="$repo/target/release/chorus-desktop"
  daemon_bin="$repo/target/release/chorus-daemon"
else
  cargo build -p chorus-desktop -p chorus-daemon
  bin="$repo/target/debug/chorus-desktop"
  daemon_bin="$repo/target/debug/chorus-daemon"
fi
[ -x "$bin" ] || { echo "未找到可执行文件: $bin" >&2; exit 1; }
[ -x "$daemon_bin" ] || { echo "未找到 daemon: $daemon_bin" >&2; exit 1; }

app="$out_dir/Chorus.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/chorus-desktop"
cp "$daemon_bin" "$app/Contents/MacOS/chorus-daemon"
cp "$repo/crates/chorus-desktop/assets/Chorus.icns" "$app/Contents/Resources/Chorus.icns"
# 首次打开说明：ad-hoc 签名会被 Gatekeeper 拦，用户需要知道「右键 → 打开」。
# 放在 .app 同级（不是 Contents 里），用户解压后一眼能看到。
if [ -f "$repo/docs/MACOS-FIRST-OPEN.txt" ]; then
  cp "$repo/docs/MACOS-FIRST-OPEN.txt" "$out_dir/首次打开请看-README.txt"
fi
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Chorus</string>
  <key>CFBundleDisplayName</key><string>Chorus</string>
  <key>CFBundleIdentifier</key><string>dev.chorus.desktop</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleExecutable</key><string>chorus-desktop</string>
  <key>CFBundleIconFile</key><string>Chorus</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
</dict>
</plist>
PLIST
# --- 代码签名 ---
# 优先使用 Developer ID（分发用，需钥匙串中已安装证书）；否则退回 ad-hoc（本机自用）。
identity="${CHORUS_SIGN_IDENTITY:-}"
if [ -z "$identity" ]; then
  identity=$(security find-identity -v -p codesigning 2>/dev/null \
    | sed -n 's/.*"\(Developer ID Application:.*\)"/\1/p' | head -1 || true)
fi

signing_mode="ad-hoc"
if [ -n "$identity" ]; then
  signing_mode="developer-id"
  echo "签名身份: $identity"
  codesign --force --deep --options runtime --timestamp --sign "$identity" "$app"
else
  echo "未发现 Developer ID 证书：使用 ad-hoc 签名（本机可用；对外分发会被 Gatekeeper 提示）"
  codesign --force --deep --sign - "$app" >/dev/null 2>&1 || true
fi
codesign --verify --deep --strict "$app" 2>/dev/null && echo "签名校验: OK（${signing_mode}）" || echo "签名校验: 未通过（${signing_mode}）"

# --- 公证（可选）---
# 需先在钥匙串保存凭据：
#   xcrun notarytool store-credentials chorus-notary \
#     --apple-id <AppleID> --team-id <TEAMID> --password <app-specific-password>
if [ -n "$identity" ] && [ -n "${CHORUS_NOTARY_PROFILE:-}" ]; then
  zip="$out_dir/Chorus-notarize.zip"
  rm -f "$zip"
  ditto -c -k --keepParent "$app" "$zip"
  echo "提交公证（profile=${CHORUS_NOTARY_PROFILE}）…"
  xcrun notarytool submit "$zip" --keychain-profile "${CHORUS_NOTARY_PROFILE}" --wait
  xcrun stapler staple "$app"
  xcrun stapler validate "$app" && echo "公证票据已装订: OK"
  rm -f "$zip"
elif [ -n "$identity" ]; then
  echo "提示：设置 CHORUS_NOTARY_PROFILE 可自动公证（分发必需）"
fi

echo "已生成: ${app}（签名: ${signing_mode}）"
echo "启动方式: open \"$app\"   或双击；也可以直接运行 $app/Contents/MacOS/chorus-desktop --probe"

if [ "$install" = 1 ]; then
  mkdir -p "$HOME/Applications"
  rm -rf "$HOME/Applications/Chorus.app"
  cp -R "$app" "$HOME/Applications/Chorus.app"
  echo "已安装到: $HOME/Applications/Chorus.app"
fi
