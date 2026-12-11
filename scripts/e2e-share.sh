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

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --token web-token \
  --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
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

echo "e2e-share OK: 只读分享链接（自包含 HTML / 无效 token 404 / 数量可查）"
