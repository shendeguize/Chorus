#!/usr/bin/env bash
# 真实 agent 二进制启动验证：通过 Chorus PTY 运行 `claude --version` / `codex --version`。
# 不发送任何 prompt，不消耗模型额度；用于验证适配器 program 映射与 PTY/退出事件链路。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli
tmp="$(mktemp -d /tmp/chorus-e2e-real-agent.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

$CLI --socket "$tmp/d.sock" agents >"$tmp/agents.txt" || true
probe_agent() {
  local agent="$1" program="$2" expect="$3"
  if ! grep -qE "^${agent}[[:space:]]+installed" "$tmp/agents.txt"; then
    echo "real-agent-${agent}: SKIP（未安装）"
    return 0
  fi
  local session
  session=$($CLI --socket "$tmp/d.sock" create --program "$program" --arg --version \
    --agent "$agent" --workspace /tmp)
  [ -n "$session" ] || { echo "创建 $agent 会话失败"; exit 1; }
  local deadline=$((SECONDS + 15))
  while [ "$SECONDS" -lt "$deadline" ]; do
    if $CLI --socket "$tmp/d.sock" events "$session" | grep -q "SessionExited"; then break; fi
    sleep 0.2
  done
  $CLI --socket "$tmp/d.sock" events --json "$session" >"$tmp/${agent}.jsonl"
  python3 - "$tmp/${agent}.jsonl" "$expect" <<'PY'
import json, sys
records = [json.loads(line) for line in open(sys.argv[1], encoding="utf-8") if line.strip()]
data = b"".join(
    bytes(record["event"]["PtyChunk"]["data"])
    for record in records
    if "PtyChunk" in record.get("event", {})
)
text = data.decode("utf-8", "replace")
assert sys.argv[2].lower() in text.lower(), f"输出缺少 {sys.argv[2]!r}: {text[:200]!r}"
assert any("SessionExited" in record.get("event", {}) for record in records), "缺少 SessionExited"
print(f"real-agent-{sys.argv[2]}-ok: {text.strip().splitlines()[0][:80]}")
PY
}

probe_agent claude-code claude "Claude Code"
probe_agent codex codex "codex-cli"

echo "e2e-real-agent-binary OK: 真实 agent 二进制可经 Chorus PTY 启动并正常退出（未发送 prompt）"
