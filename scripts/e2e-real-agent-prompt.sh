#!/usr/bin/env bash
# 真实 agent 的「完整 prompt 流程」端到端：启动 claude → 确认信任 → 发 prompt → 断言模型回复。
#
# ⚠️ 这会消耗用户的模型额度，因此**默认不运行**：
#   CHORUS_REAL_PROMPT=1 ./scripts/e2e-real-agent-prompt.sh
#
# 断言依据（不靠肉眼看终端）：
#   1. 信任页出现（状态栏提示「询问是否信任目录」）
#   2. 确认后进入 REPL，且**状态栏提示被清除**（曾经的缺陷：提示永久卡住）
#   3. 发送 prompt 后，屏幕出现模型回复的固定字符串
set -euo pipefail

if [ "${CHORUS_REAL_PROMPT:-0}" != "1" ]; then
  echo "e2e-real-agent-prompt SKIP（会消耗模型额度；设 CHORUS_REAL_PROMPT=1 启用）"
  exit 0
fi
command -v claude >/dev/null 2>&1 || { echo "e2e-real-agent-prompt SKIP（未安装 claude）"; exit 0; }
if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
# lib-timeout 必须在**顶层** source：放进 `repo="$(cd ... && . lib && pwd)"`
# 的命令替换里只会定义在子 shell 中，父进程用不到 run_with_timeout（实测 command not found）。
. ./scripts/lib-timeout.sh
cd "$repo"

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli
TUI=./target/debug/chorus-tui

tmp="$(mktemp -d /tmp/chorus-e2e-realprompt.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; sleep 0.3; rm -rf "$tmp"; }
trap cleanup EXIT
mkdir -p "$tmp/ws"

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

sid="$($CLI --socket "$tmp/d.sock" create --program claude --agent claude-code --workspace "$tmp/ws")"
echo "会话: $sid"

wait_for() { # wait_for <grep 模式> <秒数>
  local pattern="$1" limit="$2" i
  for i in $(seq 1 "$limit"); do
    sleep 1
    if run_with_timeout 20 "$TUI" --socket "$tmp/d.sock" --snapshot --wait-ms 400 --session "$sid" \
      2>/dev/null | tr -d ' ' | grep -q "$pattern"; then return 0; fi
  done
  return 1
}

# 1) 信任页 → 状态栏提示
wait_for "询问是否信任目录" 25 || { echo "未出现信任提示"; run_with_timeout 20 "$TUI" --socket "$tmp/d.sock" --snapshot --wait-ms 400 --session "$sid" | tail -3; exit 1; }
echo "real-prompt-trust-hint-ok: 检测到信任页"

# 2) 接受信任（↓ 选 Yes → Enter）
$CLI --socket "$tmp/d.sock" send "$sid" $'\x1b[B' >/dev/null
sleep 1
$CLI --socket "$tmp/d.sock" send "$sid" $'\r' >/dev/null

wait_for "ClaudeCodev" 30 || { echo "确认信任后未进入 REPL"; exit 1; }
echo "real-prompt-repl-ok: 已进入 REPL"

# 3) 关键回归：进入 REPL 后「信任提示」必须消失（曾是永久卡住的缺陷）
for _ in $(seq 1 20); do
  sleep 1
  tail_line=$(run_with_timeout 20 "$TUI" --socket "$tmp/d.sock" --snapshot --wait-ms 300 --session "$sid" | tail -1)
  if ! printf '%s' "$tail_line" | tr -d ' ' | grep -q "询问是否信任目录"; then
    echo "real-prompt-hint-cleared-ok: 进入 REPL 后信任提示已清除"
    break
  fi
done
printf '%s' "$tail_line" | tr -d ' ' | grep -q "询问是否信任目录" \
  && { echo "信任提示未清除（缺陷回归）: $tail_line"; exit 1; }

# 4) 真实 prompt：要求模型原样输出固定串
marker="CHORUS_REAL_PROMPT_OK"
$CLI --socket "$tmp/d.sock" send "$sid" "Reply with exactly: $marker" >/dev/null
sleep 1
$CLI --socket "$tmp/d.sock" send "$sid" $'\r' >/dev/null

wait_for "$marker" 45 || {
  echo "模型未在限期内回复 $marker"
  run_with_timeout 20 "$TUI" --socket "$tmp/d.sock" --snapshot --wait-ms 400 --session "$sid" | tail -12
  exit 1
}
echo "real-prompt-reply-ok: 模型回复了 $marker"

# 5) 成果导出仍可用（真实 agent 场景下不崩）
$CLI --socket "$tmp/d.sock" export-results --session "$sid" --to "$tmp/results.md" >/dev/null
[ -s "$tmp/results.md" ] || { echo "成果导出为空"; exit 1; }
echo "real-prompt-results-ok: 成果导出非空"

# 真实修复闭环：agent 改代码 → 跑测试 → 测试真通过
# 关键：ACP 会请求审批（Edit / Bash），必须逐条批准，否则 agent 卡在等待
repo="$tmp/repo"
mkdir -p "$repo"
/usr/bin/git -C "$repo" init -q
/usr/bin/git -C "$repo" config user.email t@t
/usr/bin/git -C "$repo" config user.name t
cat > "$repo/calc.py" <<'PY'
def add(a, b):
    return a - b
PY
cat > "$repo/test_calc.py" <<'PY'
import sys
sys.path.insert(0, __file__.rsplit("/", 1)[0])
from calc import add
if add(2, 3) != 5:
    print(f"FAILED: add(2,3)={add(2,3)}")
    raise SystemExit(1)
print("PASSED")
PY
/usr/bin/git -C "$repo" add . && /usr/bin/git -C "$repo" commit -qm init

./target/debug/chorus-daemon --socket "$tmp/acp.sock" --data-dir "$tmp/acp-data" >>"$tmp/acp.log" 2>&1 &
acp_pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/acp.log" 2>/dev/null && break; sleep 0.1; done
acp_sid=$($CLI --socket "$tmp/acp.sock" create --program claude-agent-acp \
  --agent claude-acp --workspace "$repo")
sleep 8
$CLI --socket "$tmp/acp.sock" send "$acp_sid" \
  "Fix calc.py so that 'python3 test_calc.py' passes. Then run the test." >/dev/null
$CLI --socket "$tmp/acp.sock" send "$acp_sid" $'\r' >/dev/null

# 逐条批准（Edit / Bash），直到文件真的被改好
fixed=0
for _ in $(seq 1 30); do
  sleep 4
  $CLI --socket "$tmp/acp.sock" approve "$acp_sid" >/dev/null 2>&1 || true
  if grep -q "a + b" "$repo/calc.py" 2>/dev/null; then fixed=1; fi
  if [ "$fixed" = "1" ] && python3 "$repo/test_calc.py" >/dev/null 2>&1; then break; fi
done
kill "$acp_pid" 2>/dev/null || true
[ "$fixed" = "1" ] || { echo "agent 未修改文件"; cat "$repo/calc.py"; exit 1; }
python3 "$repo/test_calc.py" >/dev/null 2>&1 \
  || { echo "改动后测试仍失败"; python3 "$repo/test_calc.py"; exit 1; }
echo "real-agent-fix-ok: claude-acp 改代码 + 跑测试，测试由失败转为通过"

echo "e2e-real-agent-prompt OK: 真实 claude 完整链路（信任→REPL→prompt→回复→导出）通过"
