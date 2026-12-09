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

if [ "${1:-}" = "--spikes" ]; then
  # 仅运行已实现的门禁用例；s1/s5 落地后再加入
  for spike in s2-pty s3-wasm s4-proto e2e-pipeline; do
    echo "==> spike $spike"
    ( cd "spikes/m0/$spike" && cargo run --release --quiet )
  done
fi

echo "==> ok"
