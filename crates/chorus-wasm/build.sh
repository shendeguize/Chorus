#!/usr/bin/env bash
# 构建浏览器端 wasm 产物到 www/ 并做体积门禁。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/../.."
OUT=crates/chorus-wasm/www/chorus_wasm.wasm
# 使用要求：建议安装 binaryen（wasm-opt），产物可压到 ~235 KB；
# 无 binaryen 时原始产物约 285 KB，可用 WASM_SIZE_LIMIT=300000 覆盖。
LIMIT=${WASM_SIZE_LIMIT:-260000}

rustup target list --installed 2>/dev/null | grep -q wasm32-unknown-unknown || rustup target add wasm32-unknown-unknown

cargo build -p chorus-wasm --release --target wasm32-unknown-unknown --quiet \
  --config 'profile.release.opt-level="z"' \
  --config 'profile.release.lto=true' \
  --config 'profile.release.codegen-units=1' \
  --config 'profile.release.panic="abort"' \
  --config 'profile.release.strip="symbols"'

cp target/wasm32-unknown-unknown/release/chorus_wasm.wasm "$OUT"
raw=$(wc -c <"$OUT" | tr -d ' ')

# 可选：binaryen wasm-opt 进一步压缩（-Oz 通常再省 15%~20%）
if command -v wasm-opt >/dev/null 2>&1; then
  if wasm-opt -Oz --enable-bulk-memory --strip-debug --strip-producers "$OUT" -o "$OUT.opt" 2>/dev/null; then
    mv "$OUT.opt" "$OUT"
  else
    rm -f "$OUT.opt"
    echo "build-wasm: wasm-opt 失败，保留未优化产物"
  fi
else
  echo "build-wasm: 未安装 wasm-opt（binaryen），跳过二次优化"
fi

size=$(wc -c <"$OUT" | tr -d ' ')
if [ "$size" -ge $((LIMIT * 95 / 100)) ]; then
  echo "build-wasm: 警告 ${size} 已达阈值 ${LIMIT} 的 95%，请考虑体积优化"
fi
[ "$size" -lt "$LIMIT" ] || { echo "wasm 体积 ${size} 超过阈值 ${LIMIT}（可安装 binaryen 或设 WASM_SIZE_LIMIT 覆盖）"; exit 1; }
echo "build-wasm OK: $OUT (raw=${raw} final=${size} bytes, limit ${LIMIT})"
