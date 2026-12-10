#!/usr/bin/env bash
# 审批自动通过策略：白名单工作区的审批自动批准（保留 request 审计），规则持久化，移除后恢复人工。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-approval-policy.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

start_daemon() {
  ./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
  daemon_pid=$!
  for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
  grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }
}

create_trust_session() {
  $CLI --socket "$tmp/d.sock" create --program sh --arg -c \
    --arg "printf 'Do you trust the files in this folder?\n'; sleep 60" \
    --agent claude-code --workspace "$1"
}

start_daemon
[ -z "$($CLI --socket "$tmp/d.sock" policy)" ] || true
$CLI --socket "$tmp/d.sock" policy allow /tmp/workspace | grep -q "/tmp/workspace" || { echo "policy allow 失败"; exit 1; }

session=$(create_trust_session /tmp/workspace/project)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }
auto=0
for _ in $(seq 1 50); do
  events=$($CLI --socket "$tmp/d.sock" events "$session")
  if echo "$events" | grep -q "ApprovalResolved"; then
    echo "$events" | grep -q "ApprovalRequested" || { echo "自动通过缺少 request 审计"; exit 1; }
    auto=1; break
  fi
  sleep 0.1
done
[ "$auto" = 1 ] || { echo "白名单工作区未自动通过"; $CLI --socket "$tmp/d.sock" events "$session"; exit 1; }

# 规则持久化：重启 daemon 后仍在
kill "$daemon_pid" 2>/dev/null || true
wait "$daemon_pid" 2>/dev/null || true
start_daemon
$CLI --socket "$tmp/d.sock" policy | grep -q "/tmp/workspace" || { echo "策略未持久化"; exit 1; }

# 移除规则后不再自动通过
$CLI --socket "$tmp/d.sock" policy deny /tmp/workspace >/dev/null
manual=$(create_trust_session /tmp/workspace/project)
[ -n "$manual" ] || { echo "创建会话失败 2"; exit 1; }
found=0
for _ in $(seq 1 50); do
  if $CLI --socket "$tmp/d.sock" events "$manual" | grep -q "ApprovalRequested"; then found=1; break; fi
  sleep 0.1
done
[ "$found" = 1 ] || { echo "移除规则后未产生审批请求"; exit 1; }
$CLI --socket "$tmp/d.sock" events "$manual" | grep -q "ApprovalResolved" && { echo "移除规则后仍自动通过"; exit 1; }

echo "e2e-approval-policy OK: 白名单自动通过（保留 request 审计）、规则持久化、移除后恢复人工审批"
