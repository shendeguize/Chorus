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

# ACP 协议 agent：走 JSON-RPC 后端，必须能真正对话（不是空会话）
if command -v claude-agent-acp >/dev/null 2>&1; then
  mkdir -p "$tmp/acp-ws"
  acp_sid=$($CLI --socket "$tmp/d.sock" create --program claude-agent-acp \
    --agent claude-acp --workspace "$tmp/acp-ws" 2>&1)
  case "$acp_sid" in
    s*) ;;
    *) echo "ACP 会话创建失败: $acp_sid"; exit 1 ;;
  esac
  $CLI --socket "$tmp/d.sock" send "$acp_sid" "Reply with exactly: ACP_E2E_OK" >/dev/null
  sleep 1
  $CLI --socket "$tmp/d.sock" send "$acp_sid" $'\n' >/dev/null
  acp_ok=0
  for _ in $(seq 1 15); do
    sleep 2
    if $CLI --socket "$tmp/d.sock" snapshot "$acp_sid" 2>/dev/null \
      | python3 -c "import json,sys; sys.exit(0 if 'ACP_E2E_OK' in json.load(sys.stdin)['tail'] else 1)" 2>/dev/null; then
      acp_ok=1; break
    fi
  done
  [ "$acp_ok" = "1" ] || {
    echo "ACP 会话未返回回复"
    $CLI --socket "$tmp/d.sock" snapshot "$acp_sid" 2>/dev/null | head -c 400
    exit 1
  }
  echo "acp-dialog-ok: ACP 会话真实对话成功（JSON-RPC 后端）"
else
  echo "（跳过 ACP 对话验证：未安装 claude-agent-acp）"
fi

# 适配器默认参数：cursor 必须带 `agent` 子命令，否则（不传 args 时）会秒退
if [ -x "/Applications/Cursor.app/Contents/Resources/app/bin/cursor" ]; then
  mkdir -p "$tmp/cursor-ws"
  csid=$($CLI --socket "$tmp/d.sock" create \
    --program /Applications/Cursor.app/Contents/Resources/app/bin/cursor \
    --agent cursor-cli --workspace "$tmp/cursor-ws" 2>&1)
  case "$csid" in
    s*) ;;
    *) echo "cursor 会话创建失败: $csid"; exit 1 ;;
  esac
  sleep 8
  cexit=$($CLI --socket "$tmp/d.sock" list | grep "$csid" | awk -F'\t' '{print $4}')
  [ "$cexit" = "running" ] \
    || { echo "cursor 会话秒退（state=${cexit}）——默认参数可能未生效"; $CLI --socket "$tmp/d.sock" snapshot "$csid" | head -c 200; exit 1; }
  echo "adapter-default-args-ok: cursor 不传 args 也能进入交互模式（默认带 agent 子命令）"
else
  echo "（跳过 cursor 默认参数验证：未安装 Cursor）"
fi

# 未安装 agent 的错误必须可读（portable-pty 原本会打印整条 PATH）
rm -rf "$tmp/na"; mkdir -p "$tmp/na"
./target/debug/chorus-daemon --socket "$tmp/na.sock" --data-dir "$tmp/na" >"$tmp/na.log" 2>&1 &
na_pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/na.log" 2>/dev/null && break; sleep 0.1; done
set +e
na_err=$($CLI --socket "$tmp/na.sock" create --program definitely-not-installed-xyz \
  --agent ghost --workspace /tmp 2>&1)
set -e
kill "$na_pid" 2>/dev/null || true
printf '%s' "$na_err" | grep -q "不在 PATH 中" \
  || { echo "未安装 agent 的错误信息不可读: $na_err"; exit 1; }
printf '%s' "$na_err" | grep -q "viable candidates" \
  && { echo "错误信息仍含库的原始 PATH 堆叠"; exit 1; }
err_len=$(printf '%s' "$na_err" | wc -c | tr -d ' ')
[ "$err_len" -lt 400 ] \
  || { echo "错误信息过长（${err_len} 字符）"; exit 1; }
echo "spawn-error-ok: 未安装 agent 的错误简洁可操作"

echo "e2e-agents OK: 8 适配器目录 / 本机识别 / refresh / 未安装拒建"
