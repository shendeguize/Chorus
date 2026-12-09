#!/usr/bin/env bash
# 构建浏览器端 wasm 产物到 www/ 并做体积门禁。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/../.."
OUT=crates/chorus-wasm/www/chorus_wasm.wasm
LIMIT=${WASM_SIZE_LIMIT:-280000}

rustup target list --installed 2>/dev/null | grep -q wasm32-unknown-unknown || rustup target add wasm32-unknown-unknown

cargo build -p chorus-wasm --release --target wasm32-unknown-unknown --quiet \
  --config 'profile.release.opt-level="z"' \
  --config 'profile.release.lto=true' \
  --config 'profile.release.codegen-units=1' \
  --config 'profile.release.panic="abort"' \
  --config 'profile.release.strip="symbols"'

cp target/wasm32-unknown-unknown/release/chorus_wasm.wasm "$OUT"
size=$(wc -c <"$OUT" | tr -d ' ')
[ "$size" -lt "$LIMIT" ] || { echo "wasm 体积 ${size} 超过阈值 ${LIMIT}"; exit 1; }
echo "build-wasm OK: $OUT (${size} bytes, limit ${LIMIT})"
