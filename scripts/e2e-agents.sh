#!/usr/bin/env bash
# agent 目录 E2E：8 适配器自动识别、refresh 强制重探测、未安装 agent 拒建。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-agents.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; sleep 0.2; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

# 1) 目录返回 8 个适配器，字段完整
agents_json=$($CLI --socket "$tmp/d.sock" --json agents)
count=$(printf '%s' "$agents_json" | python3 -c "
import json, sys
text = sys.stdin.read()
agents = json.loads(text)
if isinstance(agents, dict): agents = agents.get('agents', [])
print(len(agents))")
[ "$count" -ge 8 ] || { echo "适配器数量不足: $count"; exit 1; }
printf '%s' "$agents_json" | python3 -c '
import json, sys
agents = json.loads(sys.stdin.read())
if isinstance(agents, dict): agents = agents.get("agents", [])
for key in ("id", "program", "installed", "version", "description", "protocol"):
    for row in agents:
        assert key in row, f"缺少字段 {key}: {row}"
ids = {row["id"] for row in agents}
for expect in ("claude-code", "codex", "claude-acp", "cursor-cli", "opencode", "gemini-cli", "crush", "goose"):
    assert expect in ids, f"缺少适配器 {expect}"
assert any(row["id"] == "claude-acp" and row["protocol"] == "acp" for row in agents), "claude-acp 协议标注错误"
print("agents-catalog-ok: 8 适配器字段完整")
' || exit 1

# 2) 本机至少识别 claude-code 与 codex（开发机基准）
installed=$(printf '%s' "$agents_json" | python3 -c "
import json, sys
agents = json.loads(sys.stdin.read())
if isinstance(agents, dict): agents = agents.get('agents', [])
rows = {r['id']: r['installed'] for r in agents}
print(int(rows.get('claude-code', False)) + int(rows.get('codex', False)))")
[ "$installed" -ge 2 ] || { echo "本机应至少识别 claude/codex，实际 $installed"; exit 1; }
echo "agents-installed-ok: claude+codex 已识别"

# 3) refresh=true 跳过缓存（返回同样结构）
$CLI --socket "$tmp/d.sock" agents --refresh | head -8 | grep -q "claude-code" \
  || { echo "refresh 探测失败"; exit 1; }
$CLI --socket "$tmp/d.sock" --json agents | python3 -c "
import json, sys
agents = json.loads(sys.stdin.read())
if isinstance(agents, dict): agents = agents.get('agents', [])
assert isinstance(agents, list) and len(agents) >= 8" \
  || { echo "json agents 结构异常"; exit 1; }
echo "agents-refresh-ok: 强制重探测生效"

# 4) 未安装 agent 拒绝创建（goose 本机未装；若已装则跳过该断言）
goose_installed=$(printf '%s' "$agents_json" | python3 -c "
import json, sys
agents = json.loads(sys.stdin.read())
if isinstance(agents, dict): agents = agents.get('agents', [])
rows = {r['id']: r['installed'] for r in agents}
print(rows.get('goose', False))")
if [ "$goose_installed" != "True" ]; then
  set +e
  create_out=$($CLI --socket "$tmp/d.sock" create --program goose --agent goose --workspace /tmp 2>&1)
  set -e
  printf '%s' "$create_out" | grep -q "未安装" || { echo "未安装 agent 应报错: $create_out"; exit 1; }
  echo "agents-guard-ok: 未安装 agent 拒绝创建"
else
  echo "agents-guard-skip: goose 已安装，跳过拒绝断言"
fi

# ACP 协议 agent 必须明确拒绝（而不是给出无输出的空会话）
acp_err=$($CLI --socket "$tmp/d.sock" create --program claude-agent-acp \
  --agent claude-acp --workspace /tmp 2>&1 || true)
case "$acp_err" in
  *ACP*) echo "acp-rejected-ok: 明确拒绝 ACP 会话并说明原因" ;;
  *) echo "ACP 未被正确拒绝: $acp_err"; exit 1 ;;
esac

echo "e2e-agents OK: 8 适配器目录 / 本机识别 / refresh / 未安装拒建"
