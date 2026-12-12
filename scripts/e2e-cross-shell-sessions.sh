#!/usr/bin/env bash
# 跨壳会话状态一致性：CLI/TUI/Web/WASM 看到的会话集合与状态一致。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-cross-shell-sessions SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-cross-shell-sessions SKIP（未安装 node）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-xsessions.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do
  grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break
  sleep 0.1
done
ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
[ -n "$ws_addr" ] && [ -n "$http_addr" ] || { echo "daemon 未就绪"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }

running=$(cli create --program sh --arg -c --arg "printf 'alive\n'; sleep 60" --agent run-agent --workspace /tmp)
exited=$(cli create --program sh --arg -c --arg "printf 'bye\n'" --agent exit-agent --workspace /tmp)
[ -n "$running" ] && [ -n "$exited" ] || { echo "创建会话失败"; exit 1; }
for _ in $(seq 1 50); do
  if cli list | awk -F'\t' -v id="$exited" '$1 == id && $4 ~ /^exit=/ {found=1} END {exit found?0:1}'; then break; fi
  sleep 0.1
done

# 额外会话用于过滤验证（多会话场景）
filter_agent=$(cli create --program sh --arg -c --arg "printf 'filter-me\n'; sleep 60" --agent filter-target --workspace /tmp)
[ -n "$filter_agent" ] || { echo "创建过滤会话失败"; exit 1; }
sleep 0.4

# 归一化：id:state（exit=0 / running）
cli_pairs=$(cli list | awk -F'\t' '{state=$4; if ($1 == "'"$running"'") state="running"; print $1":"state}' | sort)
[ -n "$cli_pairs" ] || { echo "CLI 会话列表为空"; exit 1; }

# TUI 快照：会话 id + 状态出现在列表中
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --wait-ms 250 >"$tmp/tui.txt" 2>&1 || true
tui_plain=$(tr -d ' ' <"$tmp/tui.txt")
echo "$tui_plain" | grep -q "$running" || { echo "TUI 缺少运行中会话"; exit 1; }
echo "$tui_plain" | grep -q "$exited" || { echo "TUI 缺少已退出会话"; exit 1; }
echo "$tui_plain" | grep -q "run-agent" || { echo "TUI 缺少 run-agent"; exit 1; }
echo "$tui_plain" | grep -q "exit-agent" || { echo "TUI 缺少 exit-agent"; exit 1; }

# Web：sessions 文本包含两个 id 与状态
read -r -d '' web_script <<'JS' || true
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const text = () => (document.getElementById("sessions")?.textContent || "");
  if (!(await wait(() => text().includes("run-agent") && text().includes("exit-agent")))) {
    return "FAIL sessions; " + text();
  }
  const rows = Array.from(document.querySelectorAll("#sessions .session")).map(
    (row) => row.textContent.trim(),
  );
  return rows.join("||");
})()
JS
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$web_script" "" \
  "!!document.getElementById('sessions')" >"$tmp/web.out" 2>"$tmp/web.err" \
  || { echo "Web 会话视图失败"; tail -8 "$tmp/web.err"; exit 1; }
web_result=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/web.out" | sed 's/.*result="//;s/"$//')
web_run_id=$(printf '%s' "$web_result" | tr '|' '\n' | grep -E ' · run-agent · running( · [0-9]+[smhd])?$' | sed 's/ · .*//')
web_exit_row=$(printf '%s' "$web_result" | tr '|' '\n' | grep -E " · exit-agent · exit=0( · [0-9]+[smhd])?$")
web_exit_id=${web_exit_row%% · *}
[ "$web_run_id" = "$running" ] || { echo "Web 运行会话 id 不一致: ${web_run_id} vs ${running}"; exit 1; }
[ "$web_exit_id" = "$exited" ] || { echo "Web 退出会话 id 不一致: ${web_exit_id} vs ${exited}"; exit 1; }

# WASM：sessions_text（id|agent|state）
read -r -d '' wasm_script <<'JS' || true
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const text = () => (window.s7_sessions_text ? window.s7_sessions_text() : "");
  if (!(await wait(() => text().includes("run-agent") && text().includes("exit-agent")))) {
    return "FAIL sessions; " + text();
  }
  const lines = text().split("\n").filter(Boolean);
  const running = lines.find((line) => line.includes("run-agent")) || "";
  const exited = lines.find((line) => line.includes("exit-agent")) || "";
  return running + ";" + exited;
})()
JS
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_script" "" "!!window.s7_sessions_text" >"$tmp/wasm.out" 2>"$tmp/wasm.err" \
  || { echo "WASM 会话视图失败"; tail -8 "$tmp/wasm.err"; exit 1; }
wasm_result=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/wasm.out" | sed 's/.*result="//;s/"$//')
wasm_running=$(printf '%s' "$wasm_result" | cut -d';' -f1)
wasm_exited=$(printf '%s' "$wasm_result" | cut -d';' -f2)
printf '%s' "$wasm_running" | grep -q "^$running|run-agent|running$" \
  || { echo "WASM 运行会话行不一致: $wasm_running"; exit 1; }
printf '%s' "$wasm_exited" | grep -q "^$exited|exit-agent|exit=0$" \
  || { echo "WASM 退出会话行不一致: $wasm_exited"; exit 1; }

# Web 过滤：输入 filter-target 后仅该行可见
web_filter_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const visible = () => Array.from(document.querySelectorAll('#sessions .session'))
    .filter((row) => row.style.display !== 'none')
    .map((row) => row.textContent);
  if (!(await wait(() => visible().some((text) => text.includes('filter-target'))))) {
    return 'FAIL filter-initial; ' + JSON.stringify(visible());
  }
  const input = document.getElementById('session-filter');
  input.value = 'filter-target';
  input.dispatchEvent(new Event('input'));
  if (!(await wait(() => visible().length > 0 && visible().every((text) => text.includes('filter-target'))))) {
    return 'FAIL filter-apply; ' + JSON.stringify(visible());
  }
  input.value = '';
  input.dispatchEvent(new Event('input'));
  if (!(await wait(() => visible().length >= 2))) return 'FAIL filter-clear; ' + visible().length;
  // 状态快捷筛选：exit 只显示已退出，running 只显示运行中
  const status = document.getElementById('session-status');
  status.value = 'exit';
  status.dispatchEvent(new Event('change'));
  if (!(await wait(() => visible().length === 1 && visible()[0].includes('exit=0')))) {
    return 'FAIL status-exit; ' + JSON.stringify(visible());
  }
  status.value = 'running';
  status.dispatchEvent(new Event('change'));
  if (!(await wait(() => visible().length >= 1 && visible().every((text) => text.includes('running'))))) {
    return 'FAIL status-running; ' + JSON.stringify(visible());
  }
  status.value = '';
  status.dispatchEvent(new Event('change'));
  return 'step-web-filter';
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$web_filter_script" \
  "step-web-filter" "!!document.getElementById('session-filter')" \
  >"$tmp/web-filter.out" 2>"$tmp/web-filter.err" \
  || { echo "Web 会话过滤失败"; tail -8 "$tmp/web-filter.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/web-filter.out" | tail -1

# WASM 过滤：输入 filter-target 后仅该行可见
wasm_filter_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const visible = () => Array.from(document.querySelectorAll('#session-list > div'))
    .filter((row) => row.style.display !== 'none')
    .map((row) => row.textContent);
  if (!(await wait(() => visible().some((text) => text.includes('filter-target'))))) {
    return 'FAIL filter-initial; ' + JSON.stringify(visible());
  }
  const input = document.getElementById('session-filter');
  input.value = 'filter-target';
  input.dispatchEvent(new Event('input'));
  window.s7_apply_session_filter();
  if (!(await wait(() => visible().length > 0 && visible().every((text) => text.includes('filter-target'))))) {
    return 'FAIL filter-apply; ' + JSON.stringify(visible());
  }
  // 状态快捷筛选
  const status = document.getElementById('session-status');
  status.value = 'running';
  window.s7_apply_session_filter();
  if (!(await wait(() => visible().length >= 1 && visible().every((text) => text.includes('running'))))) {
    return 'FAIL status-running; ' + JSON.stringify(visible());
  }
  input.value = '';
  input.dispatchEvent(new Event('input'));
  status.value = '';
  window.s7_apply_session_filter();
  return 'step-wasm-filter';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_filter_script" "step-wasm-filter" "!!window.s7_sessions_text" \
  >"$tmp/wasm-filter.out" 2>"$tmp/wasm-filter.err" \
  || { echo "WASM 会话过滤失败"; tail -8 "$tmp/wasm-filter.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/wasm-filter.out" | tail -1

echo "e2e-cross-shell-sessions OK: running=$running exit=$exited 状态一致，Web/WASM 支持文本+状态过滤"
