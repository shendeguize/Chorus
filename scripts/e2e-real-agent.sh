#!/usr/bin/env bash
# 真实 agent 冒烟：只启动 claude、采集数秒输出、断言出现信任/工作区提示，然后终止。
# 不发送任何 prompt，不消耗模型额度；本机未安装 claude 时 SKIP。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

if ! command -v claude >/dev/null 2>&1; then
  echo "e2e-real-agent SKIP（未安装 claude）"
  exit 0
fi

cargo build --quiet -p chorus-daemon
cargo build --quiet -p chorus-client --example session_probe

tmp="$(mktemp -d /tmp/chorus-e2e-agent.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

./target/debug/examples/session_probe "$tmp/d.sock" claude claude-code /tmp 25 >"$tmp/out.txt" 2>"$tmp/err.txt" || {
  echo "session_probe 失败"; cat "$tmp/err.txt"; exit 1;
}
preview="$(head -c 400 "$tmp/out.txt" | tr '\n' ' ')"
if grep -Eqi "trust|accessing workspace|log in" "$tmp/out.txt"; then
  echo "e2e-real-agent OK: claude 已在 PTY 中启动"
  echo "preview: $preview"
else
  echo "e2e-real-agent FAIL: 未看到预期提示"
  echo "preview: $preview"
  exit 1
fi
