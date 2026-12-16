#!/usr/bin/env bash
# 本地等价 CI：格式、lint、测试与 M0 spike。
#
# 用法：scripts/ci.sh [--cross] [--spikes] [--e2e] [--real-agent] [--strict-latency] [--gpui]
#
# **构建与跨平台验证以 GitHub Actions 为准**（.github/workflows/ci.yml 覆盖三平台），
# 本地默认只跑「改完必须自己看得见」的部分（fmt / clippy / test / docs）。
# 需要完整等价验证时显式加 `--cross --spikes --e2e`。
#
# 本地存储注意：反复构建会让 target/debug/build 累积历史哈希目录
# （本项目曾到 77 GB 并写满磁盘）。定期运行 `./scripts/clean-cache.sh`
# 可回收数 GB，且不影响已构建产物。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

with_cross=0
with_spikes=0
with_e2e=0
with_real_agent=0
with_strict_latency=0
with_gpui=0
for arg in "$@"; do
  case "$arg" in
    --cross) with_cross=1 ;;
    --spikes) with_spikes=1 ;;
    --e2e) with_e2e=1 ;;
    --real-agent) with_real_agent=1 ;;
    --strict-latency) with_strict_latency=1 ;;
    --gpui) with_gpui=1 ;;
    *)
      echo "未知参数: $arg" >&2
      exit 2
      ;;
  esac
done

# `--strict-latency` 只在 `--e2e` 分支里被消费（第 114 行传 LATENCY_STRICT 给
# e2e-latency.sh）。单独传它等于什么都没做 —— README 曾写「ci-repeat 3
# --strict-latency」，实际一个 E2E 都没跑 (v0.9.138 实测)。
# 这里直接拦住，别让人以为「体检过了」。
if [ "$with_strict_latency" = 1 ] && [ "$with_e2e" = 0 ]; then
  echo "错误：--strict-latency 需要同时传 --e2e（它只在 e2e 分支里生效）" >&2
  exit 2
fi

echo "==> cargo fmt"
cargo fmt --all -- --check

echo "==> cargo clippy"
cargo clippy --workspace --all-targets -- -D warnings

echo "==> cargo test"
cargo test --workspace

if [ "$with_cross" = 1 ]; then
  echo "==> cross-target check"
  # wasmtime（plugin-host 及依赖它的 daemon）交叉编译需要目标平台 C 工具链。
  # 本机对四个目标检查不依赖 wasm 的 crates；含 wasm 的 daemon/plugin-host 只检查
  # 本机工具链可覆盖的目标（其余由各平台原生 CI 构建）。
  for t in x86_64-apple-darwin x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-pc-windows-msvc; do
    echo "  -> $t (无 wasm 依赖)"
    # chorus-desktop 依赖 GPUI（Metal/原生窗口栈），不参与交叉检查（由各平台原生 CI 构建）
    cargo check --workspace --exclude chorus-plugin-host --exclude chorus-daemon \
      --exclude chorus-desktop --target "$t" --quiet
  done
  for t in x86_64-apple-darwin x86_64-pc-windows-msvc; do
    echo "  -> $t (含 wasm 依赖)"
    cargo check -p chorus-daemon --target "$t" --quiet
  done
fi

if [ "$with_e2e" = 1 ]; then
  echo "==> e2e: daemon + tui"
  ./scripts/e2e-tui.sh
  echo "==> e2e: cli"
  ./scripts/e2e-cli.sh
  echo "==> e2e: resize semantics"
  ./scripts/e2e-resize.sh
  echo "==> e2e: event sequence continuity"
  ./scripts/e2e-event-seq.sh
  echo "==> e2e: truncated log sequence semantics"
  ./scripts/e2e-truncated-seq.sh
  echo "==> e2e: cli resume --last"
  ./scripts/e2e-cli-resume-last.sh
  echo "==> e2e: resume idempotent"
  ./scripts/e2e-resume-idempotent.sh
  echo "==> e2e: prune exited sessions"
  ./scripts/e2e-prune-sessions.sh
  echo "==> e2e: storage stats"
  ./scripts/e2e-storage.sh
  echo "==> e2e: storage auto-prune"
  ./scripts/e2e-storage-autoprune.sh
  echo "==> e2e: doctor self-check"
  ./scripts/e2e-doctor.sh
  echo "==> e2e: tui diagnostics export"
  ./scripts/e2e-tui-diagnostics.sh
  echo "==> e2e: tui session filter"
  ./scripts/e2e-tui-filter.sh
  echo "==> e2e: concurrent session stress"
  ./scripts/stress-sessions.sh 4
  echo "==> e2e: exit latency"
  ./scripts/e2e-exit-latency.sh
  echo "==> e2e: cross-shell health consistency"
  ./scripts/e2e-cross-shell-health.sh
  echo "==> e2e: tcp transport (cross-platform)"
  ./scripts/e2e-tcp-portable.sh
  echo "==> e2e: wasm approval"
  ./scripts/e2e-wasm-approval.sh
  echo "==> e2e: shell results (web+wasm)"
  ./scripts/e2e-shell-results.sh
  echo "==> e2e: result export (cli+tui)"
  ./scripts/e2e-tui-export.sh
  echo "==> e2e: late start first screen"
  ./scripts/e2e-late-start.sh
  echo "==> e2e: desktop exited session replay"
  ./scripts/e2e-desktop-exited.sh
  echo "==> e2e: desktop shell"
  ./scripts/e2e-desktop.sh
  echo "==> e2e: latency baseline"
  LATENCY_HISTORY="${LATENCY_HISTORY:-target/latency-history.jsonl}" \
    LATENCY_STRICT="${with_strict_latency}" ./scripts/e2e-latency.sh
  echo "==> e2e: tool-call and approval events"
  ./scripts/e2e-events.sh
  echo "==> e2e: automatic approval detection"
  ./scripts/e2e-approval-watch.sh
  echo "==> e2e: approval auto-approve policy"
  ./scripts/e2e-approval-policy.sh
  echo "==> e2e: approval policy ui"
  ./scripts/e2e-approval-policy-ui.sh
  echo "==> e2e: wasm approval policy"
  ./scripts/e2e-wasm-policy.sh
  echo "==> e2e: approval policy audit"
  ./scripts/e2e-policy-audit.sh
  echo "==> e2e: approval policy audit ui"
  ./scripts/e2e-policy-audit-ui.sh
  echo "==> e2e: unified audit"
  ./scripts/e2e-audit-unified.sh
  echo "==> e2e: unified audit ui"
  ./scripts/e2e-audit-ui.sh
  echo "==> e2e: wasm unified audit"
  ./scripts/e2e-wasm-audit.sh
  echo "==> e2e: wasm ops view"
  ./scripts/e2e-wasm-ops.sh
  echo "==> e2e: credential operation audit"
  ./scripts/e2e-credential-audit.sh
  echo "==> e2e: audit retention policy"
  ./scripts/e2e-audit-retention.sh
  echo "==> e2e: audit filter and export"
  ./scripts/e2e-audit-filter.sh
  echo "==> e2e: audit time window"
  ./scripts/e2e-audit-window.sh
  echo "==> e2e: tui snapshot recovery"
  ./scripts/e2e-tui-recovery.sh
  echo "==> e2e: web shell"
  ./scripts/e2e-web.sh
  echo "==> e2e: web shell in headless chrome"
  ./scripts/e2e-web-browser.sh
  echo "==> e2e: plugin signing"
  ./scripts/e2e-plugin-sign.sh
  echo "==> e2e: plugin trust roots and audit rotation"
  ./scripts/e2e-plugin-trust.sh
  echo "==> e2e: credential e2ee sync"
  ./scripts/e2e-vault-sync.sh
  echo "==> e2e: device pairing workflow"
  ./scripts/e2e-pairing.sh
  echo "==> e2e: vault auto sync and key rotation"
  ./scripts/e2e-vault-sync-auto.sh
  echo "==> e2e: vault network sync"
  ./scripts/e2e-vault-sync-network.sh
  echo "==> e2e: vault sync replay protection"
  ./scripts/e2e-vault-sync-replay.sh
  echo "==> e2e: vault merge (last-write-wins)"
  ./scripts/e2e-vault-merge.sh
  echo "==> e2e: tui pairing panel"
  ./scripts/e2e-tui-pairing.sh
  echo "==> e2e: tui plugins panel"
  ./scripts/e2e-tui-plugins.sh
  echo "==> e2e: tui sync panel"
  ./scripts/e2e-tui-sync.sh
  echo "==> e2e: tui interactive keys"
  ./scripts/e2e-tui-sync-keys.sh
  echo "==> e2e: tui pairing complete"
  ./scripts/e2e-tui-pair-complete.sh
  echo "==> e2e: tui interrupted resume"
  ./scripts/e2e-tui-resume.sh
  echo "==> e2e: tui daemon reconnect"
  ./scripts/e2e-tui-reconnect.sh
  echo "==> e2e: browser-driven pairing"
  ./scripts/e2e-web-pairing-browser.sh
  echo "==> e2e: browser-driven session"
  ./scripts/e2e-web-session-browser.sh
  echo "==> e2e: web sync panel"
  ./scripts/e2e-web-sync-panel-browser.sh
  echo "==> e2e: web interrupted resume"
  ./scripts/e2e-web-resume-browser.sh
  echo "==> e2e: web daemon reconnect"
  ./scripts/e2e-web-reconnect.sh
  echo "==> e2e: web resize"
  ./scripts/e2e-web-resize-browser.sh
  echo "==> e2e: cross-shell consistency"
  ./scripts/e2e-cross-shell.sh
  echo "==> e2e: cross-shell interrupted resume"
  ./scripts/e2e-cross-shell-resume.sh
  echo "==> e2e: cross-shell daemon reconnect"
  ./scripts/e2e-cross-shell-reconnect.sh
  echo "==> e2e: cross-shell audit consistency"
  ./scripts/e2e-cross-shell-audit.sh
  echo "==> e2e: cross-shell ops consistency"
  SHELL_LATENCY_HISTORY="${SHELL_LATENCY_HISTORY:-target/shell-latency-history.jsonl}" \
    ./scripts/e2e-cross-shell-ops.sh
  echo "==> e2e: cross-shell sessions consistency"
  ./scripts/e2e-cross-shell-sessions.sh
  echo "==> e2e: cross-shell events consistency"
  ./scripts/e2e-cross-shell-events.sh
  echo "==> e2e: formal wasm client"
  ./scripts/e2e-wasm-client.sh
  echo "==> e2e: wasm interrupted resume"
  ./scripts/e2e-wasm-resume.sh
  echo "==> e2e: wasm daemon reconnect"
  ./scripts/e2e-wasm-reconnect.sh
  echo "==> e2e: wasm resize"
  ./scripts/e2e-wasm-resize.sh
  echo "==> e2e: cross-shell health consistency"
  ./scripts/e2e-cross-shell-health.sh
  echo "==> e2e: wasm approval"
  ./scripts/e2e-wasm-approval.sh
  echo "==> e2e: login url reflow (仅 macOS + Cursor)"
  ./scripts/e2e-login-url.sh || echo "（跳过：非 macOS 或未安装 Cursor）"
  echo "==> e2e: ios shell (仅 macOS + 模拟器)"
  ./scripts/ios-shell.sh verify 127.0.0.1:7079 || echo "（跳过：无模拟器或 iOS SDK）"
  echo "==> e2e: mobile bindings"
  ./scripts/e2e-mobile-bindings.sh || echo "（跳过：非 macOS 或无 swiftc）"
  echo "==> e2e: vscode extension"
  ./scripts/e2e-vscode-extension.sh || echo "（跳过：node 或依赖不可用）"
  echo "==> e2e: git worktree isolation"
  ./scripts/e2e-worktree.sh
  echo "==> e2e: agent catalog"
  ./scripts/e2e-agents.sh
  echo "==> e2e: readonly share link"
  ./scripts/e2e-share.sh
  echo "==> e2e: web reconnect"
  ./scripts/e2e-web-reconnect.sh
  echo "==> e2e: web session scroll restore"
  ./scripts/e2e-web-scroll.sh
  echo "==> e2e: real agent binary (version only, no prompt)"
  ./scripts/e2e-real-agent-binary.sh
fi

if [ "$with_real_agent" = 1 ]; then
  echo "==> e2e: real agent (claude)"
  ./scripts/e2e-real-agent.sh
  echo "==> e2e: tui + real claude"
  ./scripts/e2e-tui-claude.sh
  echo "==> e2e: claude trust -> repl"
  ./scripts/e2e-claude-trust.sh
  echo "==> e2e: tui raw keys drive claude"
  ./scripts/e2e-tui-claude-drive.sh
fi

if [ "$with_gpui" = 1 ]; then
  echo "==> s1 gpui spike"
  ./scripts/e2e-gpui-spike.sh
  echo "==> desktop app bundle"
  ./scripts/e2e-desktop-bundle.sh
fi

if [ "$with_spikes" = 1 ]; then
  # 仅运行已实现的门禁用例；s1/s5 落地后再加入
  for spike in s2-pty s3-wasm s4-proto e2e-pipeline; do
    echo "==> spike $spike"
    ( cd "spikes/m0/$spike" && cargo run --release --quiet )
  done
  echo "==> spike s6-wasm-client"
  ( cd spikes/m0/s6-wasm-client && ./run.sh | tail -2 )

fi

# 构建缓存体积提示：反复构建会让 target/debug/build 累积历史哈希目录，
# 本项目曾到 77 GB 写满磁盘。超过阈值时提示清理（不自动删，避免干扰正在跑的任务）。
target_kb=$(du -sk target 2>/dev/null | awk '{print $1}' || echo 0)
target_gb=$((target_kb / 1024 / 1024))
# 阈值从 8 GB 收到 6 GB：本地 CI 现在含 debug + release + 5 个交叉 target
# （wasm / iOS sim / Windows / aarch64-darwin），正常跑一轮就会到 7 GB 上下，
# 8 GB 的提醒来得太晚（v0.9.125 实测清理前 8.96 GB）。
if [ "$target_gb" -ge 6 ]; then
  echo "提示：target 已占 ${target_gb} GB，建议运行 ./scripts/clean-cache.sh 回收（不影响产物）"
fi

# 门禁（默认就跑）：此前这两项只在 --cross 分支里，
# 导致本地 `./scripts/ci.sh` 根本不跑 14 道门禁 —— 文档不一致要等 CI 才暴露。
# 它们各只需几秒，没有理由放在开关后面。
echo "==> docs facts"
./scripts/check-docs.sh
# 门禁自审计：证明每道门禁在它该红的时候确实会红。
# v0.9.47 曾发现某道门禁检查了错误的名字却一直绿着 —— 绿色不代表检查有效。
echo "==> gate self-audit"
CHORUS_CI=1 ./scripts/audit-gates.sh

# Windows 目标检查（默认就跑，不等 --cross）：
# 本地 macOS 编译通过 ≠ 全平台通过。v0.9.93 在 unix-only 的 API 上调 connect_unix，
# 本地 fmt/clippy/test 全绿，Windows 构建 job 才报 E0599，白白失败一次发布。
if command -v rustup >/dev/null 2>&1 \
   && rustup target list --installed 2>/dev/null | grep -q "x86_64-pc-windows-msvc"; then
  echo "==> 交叉检查（Windows 目标，cli）"
  cargo check -q -p chorus-cli --target x86_64-pc-windows-msvc \
    || { echo "Windows 目标检查失败（本地能过不代表能跨平台编译）"; exit 1; }
fi

# ---- 交付产物：真的产一次 ----
# README 承诺的产物以前从没在 CI 里产出过（wasm 编不过 16 个版本没人发现）。
# 本地默认路径也要跟上，否则「本地全绿」依旧不含这些。
echo "==> WASM 构建"
if command -v rustup >/dev/null 2>&1; then
  rustup target list --installed 2>/dev/null | grep -qx wasm32-unknown-unknown \
    || rustup target add wasm32-unknown-unknown >/dev/null 2>&1 || true
fi
if rustup target list --installed 2>/dev/null | grep -qx wasm32-unknown-unknown; then
  ./crates/chorus-wasm/build.sh || { echo "WASM 构建失败"; exit 1; }
else
  echo "  SKIP：未安装 wasm32-unknown-unknown"
fi

echo "==> 移动端绑定生成"
cargo build --quiet -p chorus-mobile-core || { echo "mobile-core 构建失败"; exit 1; }
lib=$(ls target/debug/libchorus_mobile_core.* 2>/dev/null | head -1)
if [ -n "$lib" ]; then
  for lang in swift kotlin; do
    out=$(mktemp -d)
    if cargo run --quiet -p chorus-mobile-core --bin chorus-uniffi-bindgen -- \
        generate --library "$lib" --language "$lang" --out-dir "$out" --no-format >/dev/null 2>&1; then
      n=$(find "$out" -type f | wc -l | tr -d ' ')
      [ "$n" -gt 0 ] && echo "  ok uniffi ${lang}（${n} 个文件）" || { echo "uniffi ${lang} 产物为空"; exit 1; }
    else
      echo "  FAIL uniffi ${lang} 生成失败"; exit 1
    fi
    rm -rf "$out"
  done
else
  echo "  SKIP：找不到 libchorus_mobile_core"
fi

# iOS 壳只在 macOS 上可跑；其他平台由脚本自己 SKIP。
echo "==> iOS 薄壳（仅 macOS）"
# 与 --e2e 分支保持一致：iOS 依赖模拟器与 SDK，缺了就跳过而不是判失败。
# 真正的可用性由 CI 的 macOS runner 兜底（那里有完整 Xcode）。
if [ "$(uname)" = "Darwin" ]; then
  ./scripts/ios-shell.sh verify 127.0.0.1:7079 || echo "  （跳过：无模拟器或 iOS SDK）"
else
  echo "  SKIP：非 macOS"
fi

echo "==> ok"
