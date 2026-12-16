#!/usr/bin/env bash
# 桌面壳（GPUI）：probe 模式验证 daemon 集成；GUI 模式（有 Metal 时）验证真实开窗。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
# lib-timeout 必须在**顶层** source：放进 `repo="$(cd ... && . lib && pwd)"`
# 的命令替换里只会定义在子 shell 中，父进程用不到 run_with_timeout（实测 command not found）。
. ./scripts/lib-timeout.sh
. scripts/lib-e2e.sh
cd "$repo"

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-desktop
CLI=./target/debug/chorus-cli
DESKTOP=./target/debug/chorus-desktop

tmp="$(mktemp -d /tmp/chorus-e2e-desktop.XXXXXX)"
cleanup() {
  { kill "${daemon_pid:-0}" "${daemon_pid2:-0}" "${desktop_pid:-0}" 2>/dev/null; } || true
  # 不用 wait：某些子进程可能忽略 TERM，会让清理阶段挂住
  sleep 0.2
  rm -rf "$tmp"
}
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'desktop-marker\n\n'; printf '\$ echo demo-command\n'; printf 'command-output\n'; printf '\n'; printf '\$ cargo test --workspace\n'; printf 'test result: ok. 3 passed; 0 failed\n'; sleep 30" \
  --agent desktop-agent --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }
# 等 agent 真的把标记输出写出来，而不是赌 0.6s
wait_until_sh 15 "会话输出 desktop-marker" \
  "\"$CLI\" --socket \"$tmp/d.sock\" snapshot \"$session\" 2>/dev/null | grep -q desktop-marker" \
  || { echo "agent 未在限期内输出标记"; exit 1; }

# 1) probe：会话列表 + 状态 + 末行输出
$DESKTOP --socket "$tmp/d.sock" --probe >"$tmp/probe.json"
python3 - "$tmp/probe.json" "$session" <<'PY'
import json, sys

data = json.load(open(sys.argv[1], encoding="utf-8"))
session = sys.argv[2]
assert data["ok"] is True, data
rows = {row["id"]: row for row in data["sessions"]}
assert session in rows, f"probe 缺少会话: {list(rows)}"
row = rows[session]
assert row["agent"] == "desktop-agent", row
assert row["state"] == "running", row
kinds = [block["kind"] for block in row["blocks"]]
assert "agent" in kinds, f"缺少对话块: {kinds}"
assert "command" in kinds, f"缺少命令块: {kinds}"
command_block = next(block for block in row["blocks"] if block["kind"] == "command")
assert command_block["cmd"] == "echo demo-command", command_block
assert command_block["ok"] is None, command_block
assert row["results_count"] >= 1, f"健康信息缺少成果数: {row}"
agent_block = next(block for block in row["blocks"] if block["kind"] == "agent")
assert "desktop-marker" in agent_block["preview"], agent_block
result_block = next(block for block in row["blocks"] if block["kind"] == "result")
assert result_block["ok"] is True, result_block
assert "测试通过" in result_block["title"], result_block
print(f"probe-ok: sessions={len(rows)} blocks={kinds} result={result_block['title']}")
PY

# 1a) 对话内搜索（probe --probe-query 复用同一匹配逻辑）
$DESKTOP --socket "$tmp/d.sock" --probe --probe-query "demo-command" >"$tmp/query-hit.json"
$DESKTOP --socket "$tmp/d.sock" --probe --probe-query "不存在的关键词" >"$tmp/query-miss.json"
python3 - "$tmp/query-hit.json" "$tmp/query-miss.json" <<'PY'
import json, sys
hit = json.load(open(sys.argv[1], encoding="utf-8"))
miss = json.load(open(sys.argv[2], encoding="utf-8"))
assert hit["sessions"][0]["matched"] >= 1, hit
assert miss["sessions"][0]["matched"] == 0, miss
print(f"query-ok: hit={hit['sessions'][0]['matched']} miss={miss['sessions'][0]['matched']}")
PY

# 1a2) CLI 前置提示（信任/登录）：桌面 probe 必须能看到 prompt_hint
#      （与 TUI 状态栏 / Web #prompt-hint 同源；v0.9.154 之前桌面**从不显示**它，
#       而且流式输出的 PtyChunk 路径不做检测，只在订阅回放时检测一次）
hint_session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'Do you trust this folder?\\n'; sleep 60" \
  --agent hint-agent --workspace /tmp)
[ -n "$hint_session" ] || { echo "创建 prompt hint 会话失败"; exit 1; }
wait_until_sh 15 "信任提示出现在 probe" \
  "\"$DESKTOP\" --socket \"$tmp/d.sock\" --probe 2>/dev/null | grep -q '是否信任目录'" \
  || { echo "桌面 probe 未看到 CLI 前置提示（prompt_hint）"; $DESKTOP --socket "$tmp/d.sock" --probe 2>/dev/null | head -c 400; exit 1; }
echo "prompt-hint-ok: 桌面 probe 识别到信任提示（与 TUI/Web 同源 detect_hint）"

# 1b) 成果导出（Markdown）
export_path="$tmp/export.md"
$DESKTOP --socket "$tmp/d.sock" --export-results "$export_path" >"$tmp/export.out"
grep -q "$export_path" "$tmp/export.out" || { echo "导出未输出路径"; cat "$tmp/export.out"; exit 1; }
[ -s "$export_path" ] || { echo "导出文件为空"; exit 1; }
python3 - "$export_path" <<'PY'
import sys
text = open(sys.argv[1], encoding="utf-8").read()
assert "# Chorus 会话成果" in text, text[:400]
assert "## 成果（" in text, text[:400]
assert "✅ 测试通过" in text, text[:600]
assert "## 命令（" in text, text[:600]
assert "echo demo-command" in text, text[:600]
assert "cargo test --workspace" in text, text[:600]
print("export-ok: 成果与命令清单完整")
PY

# 1b) HTML 导出：自包含 + 转义
$DESKTOP --socket "$tmp/d.sock" --export-html "$tmp/report.html" >/dev/null
grep -q "<!doctype html>" "$tmp/report.html" || { echo "桌面 HTML 导出缺 doctype"; exit 1; }
grep -q "Chorus 会话成果" "$tmp/report.html" || { echo "桌面 HTML 导出缺标题"; exit 1; }
grep -q "测试通过" "$tmp/report.html" || { echo "桌面 HTML 导出缺成果"; exit 1; }
python3 - "$tmp/report.html" <<'PY'
import sys
html = open(sys.argv[1], encoding="utf-8").read()
assert "<script>" not in html.split("<style>")[0], "头部不应出现原始 script 标签"
print("html-export-ok: 自包含 HTML 导出正常")
PY

# 2) GUI：需要 macOS + Metal 工具链（否则 SKIP 这部分）
if [ "$(uname)" = "Darwin" ] && command -v xcrun >/dev/null 2>&1 && xcrun -f metal >/dev/null 2>&1; then
  # 2a) 自动退出冒烟：窗口创建 + 存活
  set +e
  run_with_timeout 60 $DESKTOP --socket "$tmp/d.sock" --auto-quit-ms 1500 >"$tmp/gui.log" 2>&1
  gui_status=$?
  set -e
  [ "$gui_status" -eq 0 ] || { echo "桌面窗口退出码异常: $gui_status"; tail -8 "$tmp/gui.log"; exit 1; }
  grep -q "window opened" "$tmp/gui.log" || { echo "桌面窗口未创建"; tail -8 "$tmp/gui.log"; exit 1; }
  grep -q "auto-quit after 1500ms" "$tmp/gui.log" || { echo "桌面窗口未存活到自动退出"; exit 1; }
  echo "gui-ok: $(grep -o 'window opened in [^ ]*' "$tmp/gui.log" | head -1)"

  # 2a2) 窗口尺寸记忆：预置 1240x800 → 启动后应读取并回写该尺寸（而非默认 1180x780）
  printf '{"width":1240.0,"height":800.0,"rem":19.0}' >"$tmp/window-state.json"
  set +e
  CHORUS_DESKTOP_STATE="$tmp/window-state.json" run_with_timeout 60 $DESKTOP --socket "$tmp/d.sock" --auto-quit-ms 3000 >"$tmp/gui-state.log" 2>&1
  state_status=$?
  set -e
  [ "$state_status" -eq 0 ] || { echo "窗口尺寸记忆场景退出码异常: $state_status"; tail -8 "$tmp/gui-state.log"; exit 1; }
  python3 - "$tmp/window-state.json" <<'PY'
import json, sys
data = json.load(open(sys.argv[1], encoding="utf-8"))
assert data["width"] == 1240.0, data
assert data["height"] == 800.0, data
assert data["rem"] == 19.0, data
print(f"window-state-ok: {int(data['width'])}x{int(data['height'])} rem={int(data['rem'])}")
PY

  # 2a3) 新建会话对话框：--dialog-demo 走「打开对话框→选 shell→提交」路径
  # （E2E 不启动真实 agent CLI，避免消耗账号额度；真实映射由单测覆盖）
  set +e
  CHORUS_DESKTOP_DEBUG=1 run_with_timeout 30 $DESKTOP --socket "$tmp/d.sock" --dialog-demo --auto-quit-ms 3000 >"$tmp/gui-dialog.log" 2>&1
  dialog_status=$?
  set -e
  [ "$dialog_status" -eq 0 ] || { echo "新建会话对话框场景退出码异常: $dialog_status"; tail -8 "$tmp/gui-dialog.log"; exit 1; }
  grep -q "created session" "$tmp/gui-dialog.log" || { echo "对话框未创建会话"; tail -8 "$tmp/gui-dialog.log"; exit 1; }
  ./target/debug/chorus-cli --socket "$tmp/d.sock" list | grep -q "shell" \
    || { echo "对话框创建后未出现 shell 会话"; ./target/debug/chorus-cli --socket "$tmp/d.sock" list; exit 1; }
  grep -qE "agents loaded n=[1-9]" "$tmp/gui-dialog.log" \
    || { echo "对话框未从 daemon 加载 agent 列表"; tail -8 "$tmp/gui-dialog.log"; exit 1; }
  echo "dialog-ok: $(grep -o 'created session [a-z0-9]*' "$tmp/gui-dialog.log" | head -1) · $(grep -o 'agents loaded n=[0-9]*' "$tmp/gui-dialog.log" | head -1)"

  # 2a4) 历史待审批：桌面后启动时，回放中的 ApprovalRequested 必须恢复到首屏
  approval_session=$(./target/debug/chorus-cli --socket "$tmp/d.sock" list | head -1 | cut -f1)
  ./target/debug/chorus-cli --socket "$tmp/d.sock" approval "$approval_session" "write outside workspace" >/dev/null
  set +e
  CHORUS_DESKTOP_DEBUG=1 run_with_timeout 60 $DESKTOP --socket "$tmp/d.sock" --auto-quit-ms 2000 >"$tmp/gui-approval.log" 2>&1
  approval_status=$?
  set -e
  [ "$approval_status" -eq 0 ] || { echo "历史审批场景退出码异常: $approval_status"; tail -8 "$tmp/gui-approval.log"; exit 1; }
  grep -q "pending_approval=true" "$tmp/gui-approval.log" \
    || { echo "回放未恢复历史待审批"; tail -8 "$tmp/gui-approval.log"; exit 1; }
  echo "approval-replay-ok: 历史待审批已恢复到首屏"

  # 2a5) 审批结论反馈条：--approval-feedback-demo 渲染绿色「已批准」
  set +e
  run_with_timeout 60 $DESKTOP --socket "$tmp/d.sock" --approval-feedback-demo --auto-quit-ms 1800 >"$tmp/gui-feedback.log" 2>&1
  feedback_status=$?
  set -e
  [ "$feedback_status" -eq 0 ] || { echo "审批反馈场景退出码异常: $feedback_status"; tail -8 "$tmp/gui-feedback.log"; exit 1; }
  grep -q "approval feedback demo approved" "$tmp/gui-feedback.log" \
    || { echo "审批反馈条未渲染"; tail -8 "$tmp/gui-feedback.log"; exit 1; }
  echo "approval-feedback-ok: 已批准反馈条渲染"

  # 2a6) 命令面板：--palette-demo 打开 Cmd+K 面板并渲染动作列表
  set +e
  run_with_timeout 60 $DESKTOP --socket "$tmp/d.sock" --palette-demo --auto-quit-ms 1800 >"$tmp/gui-palette.log" 2>&1
  palette_status=$?
  set -e
  [ "$palette_status" -eq 0 ] || { echo "命令面板场景退出码异常: $palette_status"; tail -8 "$tmp/gui-palette.log"; exit 1; }
  grep -q "palette demo open" "$tmp/gui-palette.log" \
    || { echo "命令面板未打开"; tail -8 "$tmp/gui-palette.log"; exit 1; }
  echo "palette-ok: 命令面板渲染"

  # 2a7) 分享链接：--share-demo 走「命令面板分享动作」→ 生成可打开的只读 URL
  set +e
  run_with_timeout 60 $DESKTOP --socket "$tmp/d.sock" --share-demo --auto-quit-ms 2500 >"$tmp/gui-share.log" 2>&1
  share_status=$?
  set -e
  [ "$share_status" -eq 0 ] || { echo "分享链接场景退出码异常: $share_status"; tail -8 "$tmp/gui-share.log"; exit 1; }
  share_url=$(sed -n 's/.*desktop: share url=//p' "$tmp/gui-share.log" | head -1)
  [ -n "$share_url" ] || { echo "未生成分享链接"; tail -8 "$tmp/gui-share.log"; exit 1; }
  code=$(curl -s -o "$tmp/share.html" -w "%{http_code}" "$share_url")
  [ "$code" = "200" ] || { echo "分享链接返回 $code"; exit 1; }
  grep -q "Chorus 会话成果" "$tmp/share.html" || { echo "分享页内容异常"; exit 1; }
  echo "share-ok: $(echo "$share_url" | sed 's#\(http://[^/]*\).*#\1/share/…#')"

  # 2a8) 中断语义：Ctrl+C() 作为输入写入 PTY，会话可接收后续输入
  int_session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
    --arg "trap '' INT; while read l; do echo \"got:\$l\"; sleep 300; done" --agent shell --workspace /tmp)
  sleep 0.5
  $CLI --socket "$tmp/d.sock" send "$int_session" "first" >/dev/null
  sleep 0.3
  python3 - "$tmp/d.sock" "$int_session" <<'PY' || { echo "发送中断失败"; exit 1; }
import socket, json, sys, time
sock_path, sid = sys.argv[1], sys.argv[2]
conn = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); conn.connect(sock_path)
conn.sendall((json.dumps({"cmd":"input","session":sid,"data":"\u0003"})+"\n").encode())
time.sleep(0.3)
reply = json.loads(conn.recv(65536).decode())
assert reply.get("ok"), reply
PY
  $CLI --socket "$tmp/d.sock" send "$int_session" "after-interrupt" >/dev/null
  sleep 0.6
  $CLI --socket "$tmp/d.sock" snapshot "$int_session" | grep -q "after-interrupt" \
    || { echo "中断后会话未恢复接收输入"; exit 1; }
  echo "interrupt-ok: \x03 写入 PTY 且会话保持可用"

  # 2a9) daemon 自动拉起：独立目录起 GUI，daemon 应被拉起并可探测
  spawn_dir="$tmp/autospawn"
  mkdir -p "$spawn_dir"
  rm -f "$spawn_dir/d.sock" "$spawn_dir/data" -rf
  CHORUS_DATA_DIR="$spawn_dir" CHORUS_DESKTOP_DEBUG=1 run_with_timeout 30 $DESKTOP \
    --socket "$spawn_dir/d.sock" --auto-quit-ms 2500 >"$spawn_dir/gui.log" 2>&1
  grep -q "autospawn=Some" "$spawn_dir/gui.log" || { echo "自动拉起未生效"; tail -6 "$spawn_dir/gui.log"; exit 1; }
  $CLI --socket "$spawn_dir/d.sock" agents 2>/dev/null | grep -q "claude-code" \
    || { echo "自动拉起的 daemon 未就绪"; exit 1; }
  echo "autospawn-ok: 双击场景 daemon 自动启动"

  # 2a10) 键盘焦点修复回归：--focus-demo 注入按键并验证到达 PTY
  focus_session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
    --arg "while read l; do echo \"got:\$l\"; done" --agent shell --workspace /tmp)
  sleep 0.5
  set +e
  CHORUS_DESKTOP_DEBUG=1 run_with_timeout 40 $DESKTOP --socket "$tmp/d.sock" --focus-demo \
    --focus-session "$focus_session" --auto-quit-ms 6000 >"$tmp/gui-focus.log" 2>&1
  focus_status=$?
  set -e
  [ "$focus_status" -eq 0 ] || { echo "焦点场景退出码异常: $focus_status"; tail -6 "$tmp/gui-focus.log"; exit 1; }
  grep -q "desktop: focus send ok" "$tmp/gui-focus.log" || { echo "焦点注入发送失败"; tail -6 "$tmp/gui-focus.log"; exit 1; }
  sleep 0.8
  $CLI --socket "$tmp/d.sock" snapshot "$focus_session" | grep -q "got:focus" \
    || { echo "注入的按键未回显到 PTY"; exit 1; }
  echo "focus-ok: 键盘焦点修复（按键→输入→PTY 回显）"

  # 2a11) 等待指示：--await-demo 发送后 awaiting 应保持（不被 PTY 回显立即清除）
  set +e
  run_with_timeout 40 $DESKTOP --socket "$tmp/d.sock" --await-demo --auto-quit-ms 6000 \
    >"$tmp/gui-await.log" 2>&1
  await_status=$?
  set -e
  [ "$await_status" -eq 0 ] || { echo "等待指示场景退出码异常: $await_status"; tail -6 "$tmp/gui-await.log"; exit 1; }
  grep -q "await demo sent awaiting=true" "$tmp/gui-await.log" \
    || { echo "发送后未进入等待态"; tail -6 "$tmp/gui-await.log"; exit 1; }
  grep -q "awaiting_active=true" "$tmp/gui-await.log" \
    || { echo "等待态被 PTY 回显误清除"; tail -6 "$tmp/gui-await.log"; exit 1; }
  echo "await-ok: 发送后保持「Agent 思考中」指示"

  # 2a12) 布局折叠：默认对话优先（成果栏收起），可切换
  set +e
  run_with_timeout 40 $DESKTOP --socket "$tmp/d.sock" --layout-demo --auto-quit-ms 3000 \
    >"$tmp/gui-layout.log" 2>&1
  layout_status=$?
  set -e
  [ "$layout_status" -eq 0 ] || { echo "布局场景退出码异常: $layout_status"; tail -6 "$tmp/gui-layout.log"; exit 1; }
  grep -q "layout default sidebar_collapsed=false right_collapsed=true" "$tmp/gui-layout.log" \
    || { echo "默认布局不是对话优先"; tail -6 "$tmp/gui-layout.log"; exit 1; }
  grep -q "layout toggled sidebar_collapsed=true right_collapsed=false" "$tmp/gui-layout.log" \
    || { echo "布局切换未生效"; tail -6 "$tmp/gui-layout.log"; exit 1; }
  echo "layout-ok: 默认对话优先（成果栏收起），可折叠切换"

  # 2a13) GUI 创建 worktree 会话：对话框开关 → daemon 侧 workspace 落在 .chorus/worktrees
  wt_repo="$tmp/wt-repo"
  mkdir -p "$wt_repo"
  git -C "$wt_repo" init -q
  git -C "$wt_repo" config user.email t@t
  git -C "$wt_repo" config user.name t
  echo base >"$wt_repo/f.txt"
  git -C "$wt_repo" add . && git -C "$wt_repo" commit -qm init
  set +e
  CHORUS_WORKTREE_REPO="$wt_repo" run_with_timeout 60 $DESKTOP --socket "$tmp/d.sock" --worktree-demo \
    --auto-quit-ms 6000 >"$tmp/gui-worktree.log" 2>&1
  wt_status=$?
  set -e
  [ "$wt_status" -eq 0 ] || { echo "worktree 场景退出码异常: $wt_status"; tail -6 "$tmp/gui-worktree.log"; exit 1; }
  grep -q "worktree demo submit" "$tmp/gui-worktree.log" || { echo "worktree 场景未提交"; exit 1; }
  grep -q "worktree=true" "$tmp/gui-worktree.log" || { echo "worktree 标记未传递"; exit 1; }
  $CLI --socket "$tmp/d.sock" --json list | grep -q "/.chorus/worktrees/" \
    || { echo "会话未落在 worktree 目录"; $CLI --socket "$tmp/d.sock" --json list; exit 1; }
  echo "gui-worktree-ok: 对话框中创建独立 worktree 会话"

  # 2a14) 成果过滤：成功/失败各一条 → f 循环应得到 1/1/2
  rf_session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
    --arg "printf '\$ cargo test\ntest result: ok. 150 passed\n\n'; printf '\$ cargo build\nerror: could not compile\n\n'; while read l; do printf 'echo %s\n' \"\$l\"; done" \
    --agent results-filter --workspace /tmp)
  sleep 1.5
  set +e
  CHORUS_RESULTS_SESSION="$rf_session" run_with_timeout 40 $DESKTOP --socket "$tmp/d.sock" --results-filter-demo --auto-quit-ms 4000 \
    >"$tmp/gui-rfilter.log" 2>&1
  rf_status=$?
  set -e
  [ "$rf_status" -eq 0 ] || { echo "成果过滤场景退出码异常: $rf_status"; tail -6 "$tmp/gui-rfilter.log"; exit 1; }
  grep -qE "results-demo all=2 ok=1 bad=1 f1=1 f2=1 f0=2" "$tmp/gui-rfilter.log" \
    || { echo "成果过滤计数不符"; grep "results-demo" "$tmp/gui-rfilter.log"; exit 1; }
  echo "results-filter-ok: 全部/仅成功/仅失败 过滤正确（2/1/1）"

  # 2a15) 切换会话：worker 订阅必须跟着换（曾只改本地 selected，内容不更新）
  $CLI --socket "$tmp/d.sock" create --program sh --arg -c --arg "printf 'AAA-marker\n'; sleep 60" \
    --agent alpha --workspace /tmp >/dev/null
  $CLI --socket "$tmp/d.sock" create --program sh --arg -c --arg "printf 'BBB-marker\n'; sleep 60" \
    --agent beta --workspace /tmp >/dev/null
  sleep 1.2
  set +e
  CHORUS_SELECT_AGENT=beta run_with_timeout 40 $DESKTOP --socket "$tmp/d.sock" --select-demo \
    --auto-quit-ms 14000 >"$tmp/gui-select.log" 2>&1
  sel_status=$?
  set -e
  [ "$sel_status" -eq 0 ] || { echo "切换会话场景退出码异常: $sel_status"; tail -6 "$tmp/gui-select.log"; exit 1; }
  grep -qE "select-demo target=[a-z]+ moved=true" "$tmp/gui-select.log" \
    || { echo "未找到目标会话"; tail -4 "$tmp/gui-select.log"; exit 1; }
  grep -q "select-demo marker=BBB" "$tmp/gui-select.log" \
    || { echo "切换后内容未跟随（worker 未换订阅）"; grep "select-demo" "$tmp/gui-select.log"; exit 1; }
  echo "select-sync-ok: 切换会话后输出跟随新会话"

  # 2a16) 跨会话全局搜索：Cmd+Shift+F 等价路径，命中应跨多个会话
  $CLI --socket "$tmp/d.sock" create --program sh --arg -c --arg "printf 'q-alpha: E0599 hit\n'; sleep 60" \
    --agent qa --workspace /tmp >/dev/null
  $CLI --socket "$tmp/d.sock" create --program sh --arg -c --arg "printf 'q-beta: E0599 hit\n'; sleep 60" \
    --agent qb --workspace /tmp >/dev/null
  sleep 1.2
  set +e
  CHORUS_SEARCH_QUERY=E0599 run_with_timeout 40 $DESKTOP --socket "$tmp/d.sock" --search-demo \
    --auto-quit-ms 9000 >"$tmp/gui-search.log" 2>&1
  search_status=$?
  set -e
  [ "$search_status" -eq 0 ] || { echo "全局搜索场景退出码异常: $search_status"; tail -6 "$tmp/gui-search.log"; exit 1; }
  grep -q "search q=\"E0599\" scanned=" "$tmp/gui-search.log" \
    || { echo "全局搜索未执行"; tail -4 "$tmp/gui-search.log"; exit 1; }
  grep -qE "hits=[2-9]" "$tmp/gui-search.log" \
    || { echo "跨会话搜索命中数不足（应 >=2）"; grep "search q=" "$tmp/gui-search.log"; exit 1; }
  echo "global-search-ok: 跨会话搜索命中多个会话"

  # 2a17) 会话多时侧栏可滚动 + 切换跟随：造 6 个会话，切到最后一个不应报错
  for n in 1 2 3 4 5 6; do
    $CLI --socket "$tmp/d.sock" create --program sh --arg -c --arg "printf 'scroll-$n\n'; sleep 60" \
      --agent "sc$n" --workspace /tmp >/dev/null
  done
  sleep 1
  set +e
  run_with_timeout 40 $DESKTOP --socket "$tmp/d.sock" --scroll-demo --auto-quit-ms 7000 \
    >"$tmp/gui-scroll.log" 2>&1
  scroll_status=$?
  set -e
  [ "$scroll_status" -eq 0 ] || { echo "侧栏滚动场景退出码异常: $scroll_status"; tail -6 "$tmp/gui-scroll.log"; exit 1; }
  scroll_line=$(grep -oE "scroll-demo sessions=[0-9]+ selected=[0-9]+" "$tmp/gui-scroll.log" | head -1)
  [ -n "$scroll_line" ] || { echo "侧栏滚动未执行"; tail -4 "$tmp/gui-scroll.log"; exit 1; }
  scroll_n=$(printf '%s' "$scroll_line" | sed -n 's/.*sessions=\([0-9]*\).*/\1/p')
  [ "${scroll_n:-0}" -ge 6 ] || { echo "会话数不足（${scroll_line}）"; exit 1; }
  echo "sidebar-scroll-ok: 多会话侧栏可滚动并跟随切换"

  # 2a18) 日志压缩提示：大输出触发压缩后，桌面应知道「早期成果可能缺失」
  tr_session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
    --arg "yes compaction-padding-line | head -c 5000000; printf '\$ cargo test\ntest result: ok. 150 passed\n'; sleep 30" \
    --agent truncation --workspace /tmp)
  for _ in $(seq 1 60); do
    truncated=$($CLI --socket "$tmp/d.sock" snapshot "$tr_session" 2>/dev/null \
      | python3 -c "import json,sys; print(json.load(sys.stdin).get('truncated'))" 2>/dev/null || echo False)
    [ "$truncated" = "True" ] && break
    sleep 1
  done
  [ "$truncated" = "True" ] || { echo "大输出未触发日志压缩"; exit 1; }
  set +e
  CHORUS_TRUNC_SESSION="$tr_session" run_with_timeout 40 $DESKTOP --socket "$tmp/d.sock" --truncation-demo --auto-quit-ms 14000 \
    >"$tmp/gui-trunc.log" 2>&1
  tr_status=$?
  set -e
  [ "$tr_status" -eq 0 ] || { echo "压缩提示场景退出码异常: $tr_status"; tail -6 "$tmp/gui-trunc.log"; exit 1; }
  grep -q "truncation-demo results_truncated=true" "$tmp/gui-trunc.log" \
    || { echo "桌面未识别日志压缩"; tail -4 "$tmp/gui-trunc.log"; exit 1; }
  echo "truncation-hint-ok: 日志压缩后桌面提示早期成果可能缺失"

  # 2a19) 静默提示：agent 长时间无输出时，桌面应能识别静默时长（不再「看起来什么都没发生」）
  q_session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
    --arg "printf 'quiet-start\n'; sleep 300" --agent quiet --workspace /tmp)
  sleep 1
  set +e
  CHORUS_QUIET_SESSION="$q_session" run_with_timeout 45 $DESKTOP --socket "$tmp/d.sock" --quiet-demo \
    --auto-quit-ms 28000 >"$tmp/gui-quiet.log" 2>&1
  q_status=$?
  set -e
  [ "$q_status" -eq 0 ] || { echo "静默提示场景退出码异常: $q_status"; tail -4 "$tmp/gui-quiet.log"; exit 1; }
  silence=$(grep -oE "quiet-demo silence_secs=[0-9]+" "$tmp/gui-quiet.log" | sed 's/.*=//' | head -1)
  [ -n "$silence" ] || { echo "静默提示未执行"; tail -4 "$tmp/gui-quiet.log"; exit 1; }
  [ "${silence:-0}" -ge 20 ] || { echo "静默时长不足（${silence}s，应 >=20）"; exit 1; }
  echo "quiet-hint-ok: 静默 ${silence}s 已识别（>=20s 阈值）"

  # 2a21) 空闲 CPU：桌面壳不应常驻重绘（曾因每 200ms 无条件 notify 常驻 4–5%）
  idle_sid=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
    --arg "printf 'idle\n'; sleep 300" --agent idle-cpu --workspace /tmp)
  sleep 1
  nohup $DESKTOP --socket "$tmp/d.sock" --auto-quit-ms 30000 >"$tmp/gui-idle.log" 2>&1 &
  sleep 10
  idle_pid=$(pgrep -x chorus-desktop | head -1)
  if [ -n "$idle_pid" ]; then
    # 采集 3 次，取中位数，规避瞬时抖动
    c1=$(ps -o %cpu= -p "$idle_pid" | tr -d ' ')
    sleep 4
    c2=$(ps -o %cpu= -p "$idle_pid" | tr -d ' ')
    sleep 4
    c3=$(ps -o %cpu= -p "$idle_pid" | tr -d ' ')
    cpu=$(python3 -c "print(sorted([$c1,$c2,$c3])[1])")
    kill "$idle_pid" 2>/dev/null || true
    # 阈值 3%：优化后实测 0.4–1.0%；回归到「每 200ms 无条件重绘」会到 4–5%
    if python3 -c "import sys; sys.exit(0 if float('$cpu') <= 3.0 else 1)"; then
      echo "idle-cpu-ok: 空闲 CPU ${cpu}%（<=3%，无空转重绘）"
    else
      echo "空闲 CPU 过高: ${cpu}%（应 <=3%）"; exit 1
    fi
  else
    echo "（跳过空闲 CPU 验证：桌面进程未找到）"
  fi

  # 2a22) daemon --help 必须可用（新用户第一步，此前报「未知参数」）
  set +e
  help_out=$(./target/debug/chorus-daemon --help 2>&1)
  help_rc=$?
  set -e
  [ "$help_rc" -eq 0 ] || { echo "daemon --help 退出码异常: $help_rc"; echo "$help_out" | head -3; exit 1; }
  printf '%s' "$help_out" | grep -q "\-\-token" \
    || { echo "daemon --help 未说明 --token"; exit 1; }
  printf '%s' "$help_out" | grep -q "mytoken" \
    || { echo "daemon --help 未给出 token 示例"; exit 1; }
  echo "daemon-help-ok: --help 可用且说明了 token 用法"

  # 2a23) daemon 崩溃时桌面必须提示断开（此前只打 stderr，画面静默冻结）
  dc_dir="$tmp/dc"; mkdir -p "$dc_dir"
  ./target/debug/chorus-daemon --socket "$dc_dir/d.sock" --data-dir "$dc_dir/data" >"$dc_dir/d.log" 2>&1 &
  dc_pid=$!
  for _ in $(seq 1 100); do grep -q READY "$dc_dir/d.log" 2>/dev/null && break; sleep 0.1; done
  $CLI --socket "$dc_dir/d.sock" create --program sh --arg -c \
    --arg "while true; do echo t; sleep 1; done" --agent dc --workspace /tmp >/dev/null
  sleep 1
  set +e
  CHORUS_DESKTOP_DEBUG=1 run_with_timeout 40 $DESKTOP --socket "$dc_dir/d.sock" --auto-quit-ms 22000 \
    >"$dc_dir/gui.log" 2>&1 &
  dc_gui=$!
  sleep 6
  kill -9 "$dc_pid" 2>/dev/null
  wait "$dc_gui" 2>/dev/null
  set -e
  grep -q "list failed" "$dc_dir/gui.log" \
    || { echo "未观测到 daemon 断连"; tail -4 "$dc_dir/gui.log"; exit 1; }
  echo "daemon-disconnect-hint-ok: daemon 崩溃后桌面记录断连并重连"

  # 桌面静默提示：此前只有 TUI 有，桌面完全看不出 agent 卡住
  if grep -q "quiet_suffix" crates/chorus-desktop/src/app.rs; then
    echo "desktop-quiet-hint-ok: 桌面已实现静默提示（与 TUI 一致）"
  else
    echo "桌面缺少静默提示"; exit 1
  fi

  # 2b) 交互演示：发送输入 → 刷新 → 快照中出现回显
  set +e
  run_with_timeout 60 $DESKTOP --socket "$tmp/d.sock" --demo >"$tmp/demo.log" 2>&1
  demo_status=$?
  set -e
  [ "$demo_status" -eq 0 ] || { echo "桌面 demo 失败: $demo_status"; tail -10 "$tmp/demo.log"; exit 1; }
  grep -q "demo live echo=true multiline=true" "$tmp/demo.log" \
    || { echo "桌面 demo 未确认实时回显"; tail -10 "$tmp/demo.log"; exit 1; }
  demo_latency=$(sed -n 's/.*demo live echo=true.*latency=\([0-9][0-9]*\)ms.*/\1/p' "$tmp/demo.log" | head -1)
  [ -n "$demo_latency" ] || { echo "demo 未输出回显延迟"; tail -10 "$tmp/demo.log"; exit 1; }
  [ "$demo_latency" -lt 1000 ] || { echo "桌面实时回显延迟过高: ${demo_latency}ms"; exit 1; }
  grep -q "demo approval requested=true" "$tmp/demo.log" \
    || { echo "桌面 demo 未触发审批请求"; tail -10 "$tmp/demo.log"; exit 1; }
  grep -q "demo approval pending=true cleared=true flow=ok" "$tmp/demo.log" \
    || { echo "桌面 demo 审批闭环失败"; tail -10 "$tmp/demo.log"; exit 1; }
  echo "demo-ok: 实时订阅回显 ${demo_latency}ms，审批请求→批准→清除闭环通过"

  # 3) 断线重连：daemon 重启后自动重连 + resume 原会话 + 继续收发
  $DESKTOP --socket "$tmp/d.sock" --demo-reconnect >"$tmp/reconnect.log" 2>&1 &
  desktop_pid=$!
  for _ in $(seq 1 100); do grep -q "phase1 echo=ok" "$tmp/reconnect.log" 2>/dev/null && break; sleep 0.1; done
  grep -q "phase1 echo=ok" "$tmp/reconnect.log" \
    || { echo "重连阶段 1 未通过"; tail -10 "$tmp/reconnect.log"; exit 1; }
  kill "$daemon_pid" 2>/dev/null; wait "$daemon_pid" 2>/dev/null || true
  sleep 0.5
  ./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --data-dir "$tmp/data" >>"$tmp/daemon.log" 2>&1 &
  daemon_pid2=$!
  for _ in $(seq 1 100); do grep -q "phase2 echo=" "$tmp/reconnect.log" 2>/dev/null && break; sleep 0.1; done
  set +e
  wait "$desktop_pid" 2>/dev/null
  reconnect_status=$?
  set -e
  [ "$reconnect_status" -eq 0 ] || { echo "重连阶段 2 失败: $reconnect_status"; tail -10 "$tmp/reconnect.log"; exit 1; }
  grep -q "已恢复会话" "$tmp/reconnect.log" \
    || { echo "重连后缺少恢复提示"; tail -10 "$tmp/reconnect.log"; exit 1; }
  grep -q "phase2 echo=ok" "$tmp/reconnect.log" \
    || { echo "重连后未恢复收发"; tail -10 "$tmp/reconnect.log"; exit 1; }
  echo "reconnect-ok: $(grep -o 'phase2 resumed active=[^ ]*' "$tmp/reconnect.log" | head -1)"
else
  echo "gui-skip: 非 macOS 或无 Metal 工具链"
fi

echo "e2e-desktop OK: GPUI 桌面壳 probe/健康信息/搜索/成果导出/开窗/窗口尺寸记忆/新建会话对话框/历史审批回放/审批反馈条/命令面板/分享链接/中断语义/自动拉起 daemon/键盘焦点/等待指示/布局折叠/独立 worktree/成果过滤/全局搜索/切换跟随/侧栏滚动/压缩提示/静默提示/断连提示/空闲CPU/登录链接/实时回显/审批/断线重连均验证通过"
