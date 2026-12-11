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
  --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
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
  return 'share-ui-ok ' + document.getElementById('share-url').value;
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

echo "e2e-share OK: 只读分享链接（CLI+Web 生成 / 列表与撤销 / 自包含 HTML / 无效 token 404）"
