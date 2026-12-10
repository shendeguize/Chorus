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

echo "构建 chorus-desktop（${profile}）…"
if [ "$profile" = "release" ]; then
  cargo build --release -p chorus-desktop
  bin="$repo/target/release/chorus-desktop"
else
  cargo build -p chorus-desktop
  bin="$repo/target/debug/chorus-desktop"
fi
[ -x "$bin" ] || { echo "未找到可执行文件: $bin" >&2; exit 1; }

app="$out_dir/Chorus.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/chorus-desktop"
cp "$repo/crates/chorus-desktop/assets/Chorus.icns" "$app/Contents/Resources/Chorus.icns"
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
# 本地临时签名，避免首次打开被 Gatekeeper 拦截（ad-hoc）
codesign --force --deep --sign - "$app" >/dev/null 2>&1 || true

echo "已生成: $app"
echo "启动方式: open \"$app\"   或双击；也可以直接运行 $app/Contents/MacOS/chorus-desktop --probe"

if [ "$install" = 1 ]; then
  mkdir -p "$HOME/Applications"
  rm -rf "$HOME/Applications/Chorus.app"
  cp -R "$app" "$HOME/Applications/Chorus.app"
  echo "已安装到: $HOME/Applications/Chorus.app"
fi
