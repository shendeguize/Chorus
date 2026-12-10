#!/usr/bin/env bash
# 跨壳审计一致性：同一 daemon 下 CLI/TUI/Web/WASM 看到相同的审计来源与动作集合。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-cross-shell-audit SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-cross-shell-audit SKIP（未安装 node）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-xaudit.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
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
cli policy allow /tmp/cross-audit >/dev/null
cli vault-set audit-key audit-value >/dev/null
cli vault-rotate >/dev/null
sleep 0.2

expected=$(cli audit --unified --limit 50 | awk -F'\t' 'NF>=3 {print $2":"$3}' | sort -u)
[ -n "$expected" ] || { echo "CLI 审计为空"; exit 1; }

# TUI 快照
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --audit --wait-ms 200 >"$tmp/tui.txt" 2>&1 || true
plain=$(tr -d ' ' <"$tmp/tui.txt")
echo "$plain" | grep -q "policyallow" || { echo "TUI 缺少 policy allow"; exit 1; }
echo "$plain" | grep -q "vaultset" || { echo "TUI 缺少 vault set"; exit 1; }
echo "$plain" | grep -q "vaultrotate" || { echo "TUI 缺少 vault rotate"; exit 1; }

# Web / WASM 导出集合与 CLI 一致
compare() {
  local label=$1 url=$2 fn=$3 gate=$4
  local ok=0
  for attempt in 1 2 3; do
    node scripts/cdp-drive.mjs script "$url" \
      "(async () => {
        const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
        const jsonl = () => (typeof window['${fn}'] === 'function' ? window['${fn}']() : '');
        for (let i = 0; i < 200 && jsonl().trim().length === 0; i++) await sleep(200);
        const pairs = jsonl().split('\\n').filter(Boolean).map((line) => {
          const entry = JSON.parse(line);
          return entry.source + ':' + entry.action;
        }).sort();
        return [...new Set(pairs)].join(',');
      })()" "" "$gate" >"$tmp/$label.out" 2>"$tmp/$label.err" && { ok=1; break; }
    sleep 0.5
  done
  [ "$ok" = 1 ] || { echo "${label} 场景失败"; tail -6 "$tmp/$label.err"; exit 1; }
  local actual want
  actual=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/$label.out" | sed 's/.*result="//;s/"$//' | tr ',' '\n' | sort -u | paste -sd, -)
  want=$(printf '%s\n' "$expected" | paste -sd, -)
  [ "$actual" = "$want" ] || { echo "${label} 审计集合不一致 want=${want} got=${actual}"; exit 1; }
  echo "${label} 审计集合与 CLI 一致（${actual}）"
}

compare web "http://${http_addr}/?token=web-token" auditJsonl \
  "!!document.getElementById('audit-list')"
compare wasm "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  s7_audit_jsonl "!!document.getElementById('audit')"

expected_text=$(printf '%s ' $expected)
echo "e2e-cross-shell-audit OK: CLI/TUI/Web/WASM 审计条目集合一致（${expected_text}）"
