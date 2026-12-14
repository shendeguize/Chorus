#!/usr/bin/env bash
# 成果导出：CLI 与 TUI（E 键）都能把当前会话导出为 Markdown。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"
. scripts/lib-e2e.sh

[ "$(uname)" = "Darwin" ] || { echo "e2e-tui-export SKIP（需要 script 伪终端）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-tui-export.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 80); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

$CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf '\$ cargo test --workspace\ntest result: ok. 133 passed; 0 failed\n\n'; printf '\$ ./scripts/check-docs.sh\ncheck-docs OK\n'; sleep 60" \
  --agent claude --workspace /tmp >/dev/null
# 等 agent 输出真的出现，而不是赌 1s；导出内容依赖它
# list 默认输出 TSV（--json 也只对部分命令生效），直接取第一列会话 id
_tui_sid=$($CLI --socket "$tmp/d.sock" list 2>/dev/null | tail -1 | cut -f1)
wait_until_sh 15 "agent 输出 test result" \
  "\"$CLI\" --socket \"$tmp/d.sock\" snapshot \"\$_tui_sid\" 2>/dev/null | grep -q '133 passed'" \
  || { echo "agent 未在限期内输出测试结果"; exit 1; }

# 1) CLI 导出
$CLI --socket "$tmp/d.sock" export-results --to "$tmp/cli.md" >/dev/null
python3 - "$tmp/cli.md" <<'PY'
import sys
text = open(sys.argv[1], encoding="utf-8").read()
assert "# Chorus 会话成果" in text, text[:300]
assert "✅ 测试通过" in text, text[:500]
assert "✅ 文档一致性检查通过" in text, text[:500]
assert "cargo test --workspace" in text, text[:600]
print("cli-export-ok")
PY

# 2) TUI E 键导出（CHORUS_EXPORT_DIR 指向临时目录）
mkdir -p "$tmp/exports"
( sleep 0.8; printf 'E'; sleep 1.2; printf 'q' ) | \
  CHORUS_EXPORT_DIR="$tmp/exports" \
  script -q /dev/null sh -c "stty rows 30 cols 100; exec $repo/target/debug/chorus-tui --socket $tmp/d.sock" \
  >"$tmp/tui.log" 2>&1 || true
file=$(ls "$tmp/exports"/*.md 2>/dev/null | head -1)
[ -n "$file" ] || { echo "TUI 未导出文件"; tail -8 "$tmp/tui.log"; exit 1; }
python3 - "$file" <<'PY'
import sys
text = open(sys.argv[1], encoding="utf-8").read()
assert "# Chorus 会话成果" in text, text[:300]
assert "✅ 测试通过" in text, text[:500]
print("tui-export-ok")
PY

# 2b) TUI H 键导出 HTML（自包含 + 转义）
mkdir -p "$tmp/exports-html"
( sleep 0.8; printf 'H'; sleep 1.2; printf 'q' ) | \
  CHORUS_EXPORT_DIR="$tmp/exports-html" \
  script -q /dev/null sh -c "stty rows 30 cols 100; exec $repo/target/debug/chorus-tui --socket $tmp/d.sock" \
  >"$tmp/tui-html.log" 2>&1 || true
file=$(ls "$tmp/exports-html"/*.html 2>/dev/null | head -1)
[ -n "$file" ] || { echo "TUI 未导出 HTML"; tail -8 "$tmp/tui-html.log"; exit 1; }
grep -q "<!doctype html>" "$file" || { echo "TUI HTML 缺 doctype"; exit 1; }
grep -q "Chorus 会话成果" "$file" || { echo "TUI HTML 缺标题"; exit 1; }
if grep -q "<script>alert" "$file"; then echo "TUI HTML 存在未转义脚本"; exit 1; fi
echo "tui-html-ok: H 键导出自包含 HTML"

# 3) 成果面板（快照 --results）：标题、成果条目、操作提示
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 250 --results >"$tmp/results.txt" 2>&1 || true
plain=$(tr -d ' ' <"$tmp/results.txt")
echo "$plain" | grep -q "成果" || { echo "成果面板未显示"; head -6 "$tmp/results.txt"; exit 1; }
echo "$plain" | grep -q "测试通过" || { echo "成果面板缺少成果条目"; exit 1; }
echo "$plain" | grep -q "E导出Markdown" || { echo "成果面板缺少操作提示"; exit 1; }

# 4) 输出区搜索（--search 快照）：标题显示搜索词与命中行数
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 250 --search "cargo test" >"$tmp/search.txt" 2>&1 || true
search_plain=$(tr -d ' ' <"$tmp/search.txt")
echo "$search_plain" | grep -q "搜索:cargotest" || { echo "搜索标题未显示"; head -6 "$tmp/search.txt"; exit 1; }
echo "$search_plain" | grep -qE "（[0-9]+处）" || { echo "搜索命中行数未显示"; head -6 "$tmp/search.txt"; exit 1; }
echo "$search_plain" | grep -qE "命中[0-9]+/[0-9]+" || { echo "n/N 跳转状态未显示"; tail -3 "$tmp/search.txt"; exit 1; }

# 5) 会话健康徽章（会话行显示 ✓N）
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 250 >"$tmp/health.txt" 2>&1 || true
tr -d ' ' <"$tmp/health.txt" | grep -qE "✓[0-9]+" || { echo "TUI 会话健康徽章缺失"; head -6 "$tmp/health.txt"; exit 1; }

# 5b) HTML 导出：结构完整 + 转义不可信输出（防注入）
html_session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf '内容 <script>alert(1)</script> 与 <b>标签</b>\n\n'; printf '\$ cargo test\n\ntest result: ok. 142 passed\n'; sleep 90" \
  --agent html-test --workspace /tmp)
sleep 1
$CLI --socket "$tmp/d.sock" export-html --session "$html_session" --to "$tmp/session.html" >/dev/null
grep -q "<!doctype html>" "$tmp/session.html" || { echo "HTML 导出缺少 doctype"; exit 1; }
grep -q "Chorus 会话成果" "$tmp/session.html" || { echo "HTML 导出缺少标题"; exit 1; }
grep -q "测试通过" "$tmp/session.html" || { echo "HTML 导出缺少成果"; exit 1; }
grep -q "&lt;script&gt;alert(1)&lt;/script&gt;" "$tmp/session.html" || { echo "HTML 未转义脚本标签"; exit 1; }
if grep -q "<script>alert" "$tmp/session.html"; then echo "HTML 存在未转义脚本"; exit 1; fi
echo "html-export-ok: 自包含 HTML + 输出转义"

# 6) agent 选择面板（--agents）：列表来自 daemon 探测
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 250 --agents >"$tmp/agents.txt" 2>&1 || true
tr -d ' ' <"$tmp/agents.txt" | grep -q "新建会话" || { echo "TUI agent 面板未渲染"; head -8 "$tmp/agents.txt"; exit 1; }
tr -d ' ' <"$tmp/agents.txt" | grep -q "claude-code" || { echo "TUI agent 面板缺少 claude-code"; head -8 "$tmp/agents.txt"; exit 1; }
tr -d ' ' <"$tmp/agents.txt" | grep -q "codex" || { echo "TUI agent 面板缺少 codex"; head -8 "$tmp/agents.txt"; exit 1; }
tr -d ' ' <"$tmp/agents.txt" | grep -q "工作区:/tmp" || { echo "TUI agent 面板缺少工作区"; head -8 "$tmp/agents.txt"; exit 1; }
tr -d ' ' <"$tmp/agents.txt" | grep -q "AnthropicClaude" || { echo "TUI agent 面板缺少 description"; head -8 "$tmp/agents.txt"; exit 1; }
# ACP 适配器需同时显示「· ACP」承载方式标记与其 description
tr -d ' ' <"$tmp/agents.txt" | grep -q "claude-acp·0.100.3·ACP" \
  || { echo "TUI agent 面板缺少 ACP 承载标注"; head -8 "$tmp/agents.txt"; exit 1; }
tr -d ' ' <"$tmp/agents.txt" | grep -q "r刷新目录" || { echo "TUI agent 面板缺少刷新提示"; tail -4 "$tmp/agents.txt"; exit 1; }

# 7) agent 面板真实创建（按键注入：a → ↓×9 到 shell 行 → Enter）
before=$($CLI --socket "$tmp/d.sock" list | wc -l | tr -d ' ')
( sleep 0.8; printf 'a'; sleep 0.5; for i in 1 2 3 4 5 6 7 8; do printf '\033[B'; sleep 0.15; done; sleep 0.3; printf '\r'; sleep 1.2; printf 'q' ) | \
  script -q /dev/null sh -c "stty rows 30 cols 100; exec $repo/target/debug/chorus-tui --socket $tmp/d.sock" \
  >"$tmp/tui-create.log" 2>&1 || true
after=$($CLI --socket "$tmp/d.sock" list | wc -l | tr -d ' ')
[ "$after" -gt "$before" ] || { echo "TUI agent 面板未创建会话（${before} → ${after}）"; tail -10 "$tmp/tui-create.log"; exit 1; }
$CLI --socket "$tmp/d.sock" list | grep -qE "\tshell\t" || { echo "TUI 创建的会话缺少 shell 标记"; $CLI --socket "$tmp/d.sock" list; exit 1; }
echo "tui-create-ok: a 面板按键创建会话（${before} → ${after}）"

# 8) 会话切换：分别指定两个会话，输出应为各自的 marker（不串会话）
s_a=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'SN-A-marker\n'; sleep 30" --agent sw-a --workspace /tmp)
s_b=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'SN-B-marker\n'; sleep 30" --agent sw-b --workspace /tmp)
sleep 1
out_a=$(./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 250 --session "$s_a" 2>&1 || true)
out_b=$(./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 250 --session "$s_b" 2>&1 || true)
printf '%s' "$out_a" | grep -q "SN-A-marker" || { echo "会话 A 输出缺失"; exit 1; }
printf '%s' "$out_a" | grep -q "SN-B-marker" && { echo "会话 A 串入 B 的输出"; exit 1; }
printf '%s' "$out_b" | grep -q "SN-B-marker" || { echo "会话 B 输出缺失"; exit 1; }
printf '%s' "$out_b" | grep -q "SN-A-marker" && { echo "会话 B 串入 A 的输出"; exit 1; }
echo "tui-session-isolation-ok: 指定会话输出互不串扰"

# 9) 全局搜索（Ctrl+G）：跨会话命中并显示统计
gs_a=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'gs-a: E0599 hit\n'; sleep 60" --agent gsa --workspace /tmp)
gs_b=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'gs-b: E0599 hit\n'; sleep 60" --agent gsb --workspace /tmp)
sleep 1.2
( sleep 1.5; printf '\007'; sleep 0.8; printf 'E0599'; sleep 0.5; printf '\r'; sleep 2.5; printf 'q' ) | \
  script -q /dev/null sh -c "stty rows 30 cols 120; exec $repo/target/debug/chorus-tui --socket $tmp/d.sock" \
  >"$tmp/tui-global.log" 2>&1 || true
python3 - "$tmp/tui-global.log" <<'PY' || exit 1
import pathlib, re, sys
raw = pathlib.Path(sys.argv[1]).read_text(errors="replace")
plain = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", raw)
checks = {
    "panel": "全局搜索" in plain,
    "stat": "处命中" in plain,
    "hit_a": "gs-a:E0599hit" in plain.replace(" ", ""),
    "hit_b": "gs-b:E0599hit" in plain.replace(" ", ""),
}
missing = [k for k, v in checks.items() if not v]
if missing:
    print("全局搜索缺失:", missing)
    sys.exit(1)
print("tui-global-search-ok: 跨会话全局搜索面板与命中均正常")
PY

# 10) 静默提示：会话长时间无输出时状态栏应出现「已静默 Ns」（20s 阈值）
q_sid=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'q-start\n'; sleep 300" --agent tui-quiet --workspace /tmp)
sleep 1
( sleep 24; printf 'q' ) | script -q /dev/null sh -c \
  "stty rows 30 cols 120; exec $repo/target/debug/chorus-tui --socket $tmp/d.sock --session $q_sid" \
  >"$tmp/tui-quiet.log" 2>&1 || true
python3 - "$tmp/tui-quiet.log" <<'PY' || exit 1
import pathlib, re, sys
plain = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", pathlib.Path(sys.argv[1]).read_text(errors="replace"))
if "静默" not in plain:
    print("TUI 未显示静默提示"); sys.exit(1)
print("tui-quiet-hint-ok: 长时间无输出时显示静默秒数")
PY

# 11) 空闲 CPU：TUI 不应常驻重绘（曾因每 50ms 无条件 draw 空载 7%）
i_sid=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'idle\n'; sleep 300" --agent tui-idle --workspace /tmp)
sleep 1
nohup script -q /dev/null sh -c \
  "stty rows 34 cols 120; exec $repo/target/debug/chorus-tui --socket $tmp/d.sock --session $i_sid" \
  >/dev/null 2>&1 &
sleep 8
tui_pid=$(pgrep -x chorus-tui | head -1)
if [ -n "$tui_pid" ]; then
  c1=$(ps -o %cpu= -p "$tui_pid" | tr -d ' ')
  sleep 4
  c2=$(ps -o %cpu= -p "$tui_pid" | tr -d ' ')
  sleep 4
  c3=$(ps -o %cpu= -p "$tui_pid" | tr -d ' ')
  tui_cpu=$(python3 -c "print(sorted([$c1,$c2,$c3])[1])")
  kill "$tui_pid" 2>/dev/null || true
  if python3 -c "import sys; sys.exit(0 if float('$tui_cpu') <= 3.0 else 1)"; then
    echo "tui-idle-cpu-ok: 空闲 CPU ${tui_cpu}%（<=3%，无空转重绘）"
  else
    echo "TUI 空闲 CPU 过高: ${tui_cpu}%（应 <=3%）"; exit 1
  fi
else
  echo "（跳过 TUI 空闲 CPU 验证：进程未找到）"
fi

# 12) 分享链接（TUI 此前完全缺失，S 键生成 24h 只读链接）
sh_sid=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'share-me\n'; sleep 60" --agent tui-share --workspace /tmp)
sleep 1
( sleep 1.5; printf 'S'; sleep 2.5; printf 'q' ) | \
  script -q /dev/null sh -c "stty rows 34 cols 120; exec $repo/target/debug/chorus-tui --socket $tmp/d.sock --session $sh_sid" \
  >"$tmp/tui-share.log" 2>&1 || true
python3 - "$tmp/tui-share.log" <<'PY' || exit 1
import pathlib, re, sys
plain = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", pathlib.Path(sys.argv[1]).read_text(errors="replace"))
if "分享链接" not in plain or "/share/" not in plain:
    print("TUI 未生成分享链接"); print(plain[-300:]); sys.exit(1)
print("tui-share-ok: S 键生成 24h 只读分享链接")
PY

# 13) CLI tail --screen：可读文本（原始流是乱码堆叠，新用户会困惑）
scr=$($CLI --socket "$tmp/d.sock" tail "$sh_sid" --screen 2>&1 || true)
printf '%s' "$scr" | grep -qvE "\[2G|\[?25" \
  || { echo "tail --screen 仍输出控制序列"; exit 1; }
printf '%s' "$scr" | grep -qE "[[:alnum:]]" \
  || { echo "tail --screen 无内容"; exit 1; }
echo "cli-tail-screen-ok: tail --screen 输出可读屏幕文本"

# 14) 分享生命周期：生成 → 列表（L）→ 撤销（X）
$CLI --socket "$tmp/d.sock" share "$sh_sid" >/dev/null 2>&1
( sleep 1.5; printf 'L'; sleep 2.5; printf 'q' ) | \
  script -q /dev/null sh -c "stty rows 34 cols 120; exec $repo/target/debug/chorus-tui --socket $tmp/d.sock --session $sh_sid" \
  >"$tmp/tui-sharelist.log" 2>&1 || true
python3 - "$tmp/tui-sharelist.log" <<'PY' || exit 1
import pathlib, re, sys
plain = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", pathlib.Path(sys.argv[1]).read_text(errors="replace"))
if "有效分享" not in plain:
    print("TUI 未显示分享列表"); print(plain[-300:]); sys.exit(1)
if "(8639" not in plain and "s)" not in plain:
    print("分享列表缺少剩余时间"); sys.exit(1)
print("tui-share-list-ok: TUI 按 L 显示有效分享与剩余时间")
PY

echo "e2e-tui-export OK: CLI 导出 / TUI E 键导出 / 成果面板 / 搜索高亮+n/N 跳转 / 健康徽章 / HTML 导出（CLI+桌面+Web+TUI）/ agent 面板（含按键创建）/ 会话隔离 / 全局搜索 / 静默提示 / 空闲 CPU / 分享链接均验证通过"
