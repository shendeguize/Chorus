#!/usr/bin/env bash
# 只读分享链接：CLI 生成 → 无需鉴权 curl 可取到自包含 HTML → 无效 token 404。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli
tmp="$(mktemp -d /tmp/chorus-e2e-share.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q "READY http" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q "READY http" "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf '分享测试：测试通过\\n\\n'; printf '\\$ cargo test\\n\\ntest result: ok. 144 passed\\n'; sleep 90" \
  --agent claude --workspace /tmp)
sleep 1

url=$($CLI --socket "$tmp/d.sock" share "$session" --ttl 300)
case "$url" in
  http://*"/share/"*) ;;
  *) echo "分享 URL 形态异常: $url"; exit 1 ;;
esac

status=$(curl -s -o "$tmp/share.html" -w "%{http_code}" "$url")
[ "$status" = "200" ] || { echo "分享链接返回 $status"; exit 1; }
grep -q "Chorus 会话成果" "$tmp/share.html" || { echo "分享页缺少标题"; exit 1; }
grep -q "测试通过" "$tmp/share.html" || { echo "分享页缺少成果"; exit 1; }
echo "share-ok: 无需鉴权即可打开只读成果页"

invalid="${url%/*}/deadbeefdeadbeefdeadbeefdeadbeef"
status=$(curl -s -o /dev/null -w "%{http_code}" "$invalid")
[ "$status" = "404" ] || { echo "无效 token 应 404，实际 $status"; exit 1; }

count=$($CLI --socket "$tmp/d.sock" share-list | sed -n 's/^active_shares=//p')
[ -n "$count" ] && [ "$count" -ge 1 ] || { echo "share-list 数量异常: $count"; exit 1; }
echo "share-list-ok: active_shares=$count"

# Web 按钮：页面内点「分享只读链接」→ 得到同形态 URL 且可打开
http=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
web_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 100) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(250); }
    return false;
  };
  if (!(await wait(() => (document.getElementById('sessions')?.textContent || '').includes('claude')))) {
    return 'FAIL no-session';
  }
  if (!(await wait(() => document.getElementById('results-share'))) ) return 'FAIL no-button';
  document.getElementById('results-share').click();
  if (!(await wait(() => (document.getElementById('share-url')?.value || '').includes('/share/')))) {
    return 'FAIL no-share-url';
  }
  const shareUrl = document.getElementById('share-url').value;
  const listText = () => (document.getElementById('share-list')?.textContent || '');
  if (!(await wait(() => listText().includes('撤销')))) return 'FAIL no-share-row:' + listText();
  const prefix = shareUrl.split('/').pop().slice(0, 8);
  if (!listText().includes(prefix)) return 'FAIL share-prefix:' + listText();
  return 'share-ui-ok ' + shareUrl;
})()"
node scripts/cdp-drive.mjs script "http://${http}/?token=web-token&session=${session}" \
  "$web_script" "" "!!document.getElementById('results-share')" >"$tmp/web-share.out" 2>"$tmp/web-share.err" \
  || { echo "Web 分享按钮失败"; tail -8 "$tmp/web-share.err"; exit 1; }
web_line=$(grep -o "CDP-PASS.*" "$tmp/web-share.out" | tail -1)
case "$web_line" in *share-ui-ok*) ;; *) echo "Web 分享按钮结果异常: $web_line"; exit 1 ;; esac
web_url=$(printf '%s\n' "$web_line" | sed -n 's/.*share-ui-ok \(.*\)"/\1/p')
status=$(curl -s -o "$tmp/web-share.html" -w "%{http_code}" "$web_url")
[ "$status" = "200" ] || { echo "Web 生成的分享链接返回 $status"; exit 1; }
grep -q "Chorus 会话成果" "$tmp/web-share.html" || { echo "Web 分享页缺少内容"; exit 1; }
echo "share-ui-ok: Web 按钮生成链接并可打开"

# Web 面板撤销：在页面分享列表中找到该前缀并点「撤销」，随后 404
web_prefix=$(printf '%s\n' "$web_url" | sed 's#.*/##' | cut -c1-8)
revoke_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 120) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(250); }
    return false;
  };
  const listText = () => (document.getElementById('share-list')?.textContent || '');
  if (!(await wait(() => listText().includes('${web_prefix}')))) return 'FAIL no-row:' + listText();
  const row = [...document.querySelectorAll('#share-list > div')]
    .find((item) => (item.textContent || '').includes('${web_prefix}'));
  if (!row) return 'FAIL row-missing';
  row.querySelector('button').click();
  if (!(await wait(() => !listText().includes('${web_prefix}')))) return 'FAIL revoke:' + listText();
  return 'share-revoke-ui-ok';
})()"
node scripts/cdp-drive.mjs script "http://${http}/?token=web-token&session=${session}" \
  "$revoke_script" "" "!!document.getElementById('share-refresh')" >"$tmp/web-revoke.out" 2>"$tmp/web-revoke.err" \
  || { echo "Web 撤销分享失败"; tail -8 "$tmp/web-revoke.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/web-revoke.out" | tail -1
code=$(curl -s -o /dev/null -w "%{http_code}" "$web_url")
[ "$code" = "404" ] || { echo "Web 撤销后应 404，实际 $code"; exit 1; }
echo "share-revoke-ui-ok: Web 面板撤销后立即 404"

# 分享管理：列表可见 + 按前缀撤销后立即 404
revoke_url=$($CLI --socket "$tmp/d.sock" share "$session" --ttl 120)
revoke_prefix=$(printf '%s\n' "$revoke_url" | sed 's#.*/##' | cut -c1-8)
list_out=$($CLI --socket "$tmp/d.sock" share-list)
printf '%s\n' "$list_out" | grep -q "$revoke_prefix" || { echo "share-list 未列出分享"; printf '%s\n' "$list_out"; exit 1; }
printf '%s\n' "$list_out" | grep -q "$session" || { echo "share-list 未显示会话"; printf '%s\n' "$list_out"; exit 1; }
$CLI --socket "$tmp/d.sock" share-revoke "$revoke_prefix" | grep -q "revoked=true" \
  || { echo "share-revoke 失败"; exit 1; }
code=$(curl -s -o /dev/null -w "%{http_code}" "$revoke_url")
[ "$code" = "404" ] || { echo "撤销后应 404，实际 $code"; exit 1; }
echo "share-manage-ok: 列表可见 + 前缀撤销后立即失效"

# WASM 页分享：点「分享只读链接」→ 得到 URL → 列表显示前缀 → 点「撤销」→ 404
# （v0.9.161 之前 WASM 没有分享入口 —— TUI / 桌面 / Web 都有）
ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
wasm_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const sessions = () => (window.s7_sessions_text ? window.s7_sessions_text() : '');
  if (!(await wait(() => sessions().includes('claude')))) return 'FAIL no-session: ' + sessions();
  const rows = sessions().split('\n').filter(Boolean);
  const idx = rows.findIndex((l) => l.includes('claude'));
  if (idx < 0 || !window.s7_select(idx)) return 'FAIL select';
  if (!(await wait(() => (window.s7_results_text ? window.s7_results_text() : '').includes('测试通过')))) {
    return 'FAIL no-results';
  }
  const btn = document.getElementById('results-share');
  if (!btn) return 'FAIL no-share-button';
  btn.click();
  if (!(await wait(() => (document.getElementById('share-url')?.value || '').includes('/share/')))) {
    return 'FAIL no-share-url: ' + (document.getElementById('share-url')?.value || '');
  }
  const url = document.getElementById('share-url').value;
  if (!(await wait(() => (document.getElementById('share-list')?.textContent || '').includes('撤销')))) {
    return 'FAIL no-list-row: ' + (document.getElementById('share-list')?.textContent || '');
  }
  return 'wasm-share-ok ' + url;
})()"
node scripts/cdp-drive.mjs script \
  "http://${http}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_script" "" "!!document.getElementById('results-share')" \
  >"$tmp/wasm-share.out" 2>"$tmp/wasm-share.err" \
  || { echo "WASM 分享按钮失败"; tail -8 "$tmp/wasm-share.err"; exit 1; }
wasm_line=$(grep -o "CDP-PASS.*" "$tmp/wasm-share.out" | tail -1)
case "$wasm_line" in *wasm-share-ok*) ;; *) echo "WASM 分享结果异常: $wasm_line"; exit 1 ;; esac
wasm_url=$(printf '%s\n' "$wasm_line" | sed -n 's/.*wasm-share-ok \(.*\)"/\1/p')
status=$(curl -s -o "$tmp/wasm-share.html" -w "%{http_code}" "$wasm_url")
[ "$status" = "200" ] || { echo "WASM 生成的分享链接返回 $status"; exit 1; }
grep -q "Chorus 会话成果" "$tmp/wasm-share.html" || { echo "WASM 分享页缺少内容"; exit 1; }
echo "wasm-share-ok: WASM 按钮生成链接并可打开"

# WASM 页面撤销：点分享列表里的「撤销」→ 列表里消失 → 404
wasm_prefix=$(printf '%s\n' "$wasm_url" | sed 's#.*/##' | cut -c1-8)
wasm_revoke="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 120) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(250); }
    return false;
  };
  const listText = () => (document.getElementById('share-list')?.textContent || '');
  // 新加载的 WASM 页没有自动拉分享列表 → 点页面的「刷新分享列表」按钮
  const refresh = document.getElementById('share-refresh');
  if (refresh) refresh.click();
  if (!(await wait(() => listText().includes('${wasm_prefix}')))) return 'FAIL no-row: ' + listText();
  const row = [...document.querySelectorAll('#share-list > div')]
    .find((item) => (item.textContent || '').includes('${wasm_prefix}'));
  if (!row) return 'FAIL row-missing';
  row.querySelector('button').click();
  if (!(await wait(() => !listText().includes('${wasm_prefix}')))) return 'FAIL revoke: ' + listText();
  return 'wasm-share-revoke-ok';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_revoke" "" "!!document.getElementById('share-refresh')" \
  >"$tmp/wasm-revoke.out" 2>"$tmp/wasm-revoke.err" \
  || { echo "WASM 撤销分享失败"; tail -8 "$tmp/wasm-revoke.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/wasm-revoke.out" | tail -1
code=$(curl -s -o /dev/null -w "%{http_code}" "$wasm_url")
[ "$code" = "404" ] || { echo "WASM 撤销后应 404，实际 $code"; exit 1; }
echo "wasm-share-revoke-ok: WASM 页面撤销后立即 404"

echo "e2e-share OK: 只读分享链接（CLI+Web+WASM 生成 / 列表与撤销 / 自包含 HTML / 无效 token 404）"
