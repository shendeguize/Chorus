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
  # wasmtime（plugin-host 及依赖它的 daemon）交叉编译需要目标平台 C 工具链。
  # 本机对四个目标检查不依赖 wasm 的 crates；含 wasm 的 daemon/plugin-host 只检查
  # 本机工具链可覆盖的目标（其余由各平台原生 CI 构建）。
  for t in x86_64-apple-darwin x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-pc-windows-msvc; do
    echo "  -> $t (无 wasm 依赖)"
    cargo check --workspace --exclude chorus-plugin-host --exclude chorus-daemon --target "$t" --quiet
  done
  for t in x86_64-apple-darwin x86_64-pc-windows-msvc; do
    echo "  -> $t (含 wasm 依赖)"
    cargo check -p chorus-daemon --target "$t" --quiet
  done
fi

if [ "${1:-}" = "--e2e" ] || [ "${2:-}" = "--e2e" ] || [ "${3:-}" = "--e2e" ]; then
  echo "==> e2e: daemon + tui"
  ./scripts/e2e-tui.sh
fi

if [ "${1:-}" = "--real-agent" ] || [ "${2:-}" = "--real-agent" ] || [ "${3:-}" = "--real-agent" ]; then
  echo "==> e2e: real agent (claude)"
  ./scripts/e2e-real-agent.sh
fi

if [ "${1:-}" = "--spikes" ] || [ "${2:-}" = "--spikes" ]; then
  # 仅运行已实现的门禁用例；s1/s5 落地后再加入
  for spike in s2-pty s3-wasm s4-proto e2e-pipeline; do
    echo "==> spike $spike"
    ( cd "spikes/m0/$spike" && cargo run --release --quiet )
  done
fi

echo "==> ok"
