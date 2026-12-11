#!/usr/bin/env bash
# Web / WASM 成果面板：daemon 的 results 命令 + 两壳渲染一致性。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

cargo build --quiet -p chorus-daemon -p chorus-cli
tmp="$(mktemp -d /tmp/chorus-e2e-shell-results.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q "READY http" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q "READY http" "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }
http=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
ws=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
session=$(./target/debug/chorus-cli --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "for i in \$(seq 1 120); do printf 'pad line %s\n' \"\$i\"; done; printf '测试通过：中文输出\n\n'; printf '\$ cargo test --workspace\ntest result: ok. 134 passed\n\n'; printf '\$ ./scripts/check-docs.sh\ncheck-docs OK\n'; sleep 120" \
  --agent claude --workspace /tmp)
sleep 1

web_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const text = () => (document.getElementById('results-list')?.textContent || '');
  for (let i = 0; i < 80 && !text().includes('测试通过'); i++) await sleep(300);
  // 输出区：UTF-8 中文解码 + 搜索高亮
  const outputText = () => (document.getElementById('output')?.textContent || '');
  for (let i = 0; i < 40 && !outputText().includes('测试通过'); i++) await sleep(250);
  if (!outputText().includes('测试通过')) return 'FAIL cjk-output:' + outputText().slice(0, 60);
  const search = document.getElementById('output-search');
  search.value = '测试通过';
  search.dispatchEvent(new Event('input'));
  await sleep(400);
  const sessionsText = document.getElementById('sessions')?.textContent || '';
  if (!sessionsText.includes('✓')) return 'FAIL session-badge:' + sessionsText.slice(0, 80);
  // HTML 导出（Web 按钮）：请求带 html 后应得到自包含文档
  document.getElementById('results-export-html').click();
  for (let i = 0; i < 40 && !(window.resultsHtml || '').includes('<!doctype html>'); i++) await sleep(200);
  if (!(window.resultsHtml || '').includes('<!doctype html>')) return 'FAIL html-export';
  if (!(window.resultsHtml || '').includes('测试通过')) return 'FAIL html-content';
  const marks = document.querySelectorAll('#output mark').length;
  const hits = document.getElementById('output-hits')?.textContent || '';
  if (marks < 1 || !hits.includes('处命中')) return 'FAIL search marks=' + marks + ' hits=' + hits;
  // 阅读位置：手动上滚后不应被后续渲染强行拉回底部
  const box = document.getElementById('output');
  box.scrollTop = 0;
  box.dispatchEvent(new Event('scroll'));
  await sleep(1000);
  const kept = box.scrollTop;
  if (box.scrollHeight > box.clientHeight && kept > 40) return 'FAIL scroll kept=' + kept;
  const markdown = window.resultsMarkdown || '';
  const exported = markdown.includes('# Chorus 会话成果') && markdown.includes('✅ 测试通过');
  return text().includes('测试通过') && text().includes('文档一致性检查通过') && exported
    ? 'ok:' + text() + ' · search_marks=' + marks
    : 'FAIL:' + text() + ' markdown=' + markdown.length;
})()"
node scripts/cdp-drive.mjs script "http://${http}/?token=web-token&session=${session}" "$web_script" "" \
  "!!document.getElementById('results-list')" >"$tmp/web.out" 2>"$tmp/web.err" \
  || { echo "Web 成果面板失败"; tail -8 "$tmp/web.err"; exit 1; }
web=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/web.out" | sed 's/.*result="//;s/"$//')
case "$web" in ok:*) ;; *) echo "Web 成果面板内容异常: $web"; exit 1 ;; esac
echo "web-results-ok: 成果面板显示测试通过/文档一致性检查通过"

wasm_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const text = () => (window.s7_results_text ? window.s7_results_text() : '');
  for (let i = 0; i < 80 && !text().includes('测试通过'); i++) await sleep(300);
  // 终端视图：中文输出 + 搜索高亮
  const terminal = () => (window.s7_terminal_text ? window.s7_terminal_text() : '');
  for (let i = 0; i < 60 && !terminal().includes('测试通过'); i++) await sleep(200);
  if (!terminal().includes('测试通过')) return 'FAIL wasm-terminal:' + terminal().slice(0, 60);
  const search = document.getElementById('terminal-search');
  search.value = '测试通过';
  search.dispatchEvent(new Event('input'));
  await sleep(400);
  const sessionsText = window.s7_sessions_text ? window.s7_sessions_text() : '';
  if (!sessionsText.includes('✓')) return 'FAIL session-badge:' + sessionsText.slice(0, 80);
  const marks = window.s7_terminal_hits ? window.s7_terminal_hits() : 0;
  const hits = document.getElementById('terminal-hits')?.textContent || '';
  if (marks < 1 || !hits.includes('处命中')) return 'FAIL search marks=' + marks + ' hits=' + hits;
  const markdown = window.s7_results_markdown ? window.s7_results_markdown() : '';
  const exported = markdown.includes('# Chorus 会话成果') && markdown.includes('✅ 测试通过');
  return text().includes('测试通过') && exported
    ? 'ok:' + text().replace(/\n/g, ' | ') + ' · terminal_marks=' + marks
    : 'FAIL:' + text() + ' markdown=' + markdown.length;
})()"
node scripts/cdp-drive.mjs script \
  "http://${http}/static/index.html?ws=ws://${ws}&token=web-token" \
  "$wasm_script" "" "!!window.s7_results_text" >"$tmp/wasm.out" 2>"$tmp/wasm.err" \
  || { echo "WASM 成果面板失败"; tail -8 "$tmp/wasm.err"; exit 1; }
wasm=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/wasm.out" | sed 's/.*result="//;s/"$//')
case "$wasm" in ok:*) ;; *) echo "WASM 成果面板内容异常: $wasm"; exit 1 ;; esac
echo "wasm-results-ok: $wasm"

echo "e2e-shell-results OK: Web/WASM 成果面板渲染 + 导出 Markdown（daemon 同源）均验证通过"
