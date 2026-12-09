#!/usr/bin/env bash
# 本地等价 CI：格式、lint、测试与 M0 spike。
# 用法：scripts/ci.sh [--spikes]
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

echo "==> cargo fmt"
cargo fmt --all -- --check

echo "==> cargo clippy"
cargo clippy --workspace --all-targets -- -D warnings

echo "==> cargo test"
cargo test --workspace

if [ "${1:-}" = "--cross" ] || [ "${2:-}" = "--cross" ]; then
  echo "==> cross-target check"
  # chorus-plugin-host 依赖 wasmtime，交叉编译需要目标平台 C 工具链；
  # 本机只做我方 crates 的交叉检查，plugin-host 由各平台原生 CI 验证。
  for t in x86_64-apple-darwin x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-pc-windows-msvc; do
    echo "  -> $t"
    cargo check --workspace --exclude chorus-plugin-host --target "$t" --quiet
  done
fi

if [ "${1:-}" = "--e2e" ] || [ "${2:-}" = "--e2e" ] || [ "${3:-}" = "--e2e" ]; then
  echo "==> e2e: daemon + tui"
  ./scripts/e2e-tui.sh
fi

if [ "${1:-}" = "--spikes" ] || [ "${2:-}" = "--spikes" ]; then
  # 仅运行已实现的门禁用例；s1/s5 落地后再加入
  for spike in s2-pty s3-wasm s4-proto e2e-pipeline; do
    echo "==> spike $spike"
    ( cd "spikes/m0/$spike" && cargo run --release --quiet )
  done
fi

echo "==> ok"
