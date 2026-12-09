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
  for spike in spikes/m0/s*/; do
    if [ -f "$spike/Cargo.toml" ]; then
      echo "==> spike $(basename "$spike")"
      ( cd "$spike" && cargo run --release --quiet )
    fi
  done
fi

echo "==> ok"
