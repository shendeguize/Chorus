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

# Web 审计关键字过滤：输入 vault 后只剩 vault 来源条目，清空后恢复
filter_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const rows = () => Array.from(document.querySelectorAll('#audit-list > div')).map((row) => row.textContent);
  if (!(await wait(() => rows().some((text) => text.includes('vault'))))) {
    return 'FAIL audit-rows; ' + JSON.stringify(rows());
  }
  const before = rows().length;
  const input = document.getElementById('audit-filter');
  input.value = 'vault';
  input.dispatchEvent(new Event('input'));
  if (!(await wait(() => rows().length > 0 && rows().length <= before &&
    rows().every((text) => text.includes('vault'))))) {
    return 'FAIL audit-filter; ' + JSON.stringify(rows());
  }
  const filtered = rows().length;
  input.value = '';
  input.dispatchEvent(new Event('input'));
  if (!(await wait(() => rows().length > filtered))) return 'FAIL audit-clear; ' + rows().length;
  return 'step-web-audit-filter';
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$filter_script" \
  "step-web-audit-filter" "!!document.getElementById('audit-filter')" \
  >"$tmp/audit-filter.out" 2>"$tmp/audit-filter.err" \
  || { echo "Web 审计过滤失败"; tail -8 "$tmp/audit-filter.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/audit-filter.out" | tail -1

# WASM 审计关键字过滤：输入 vault 后只剩 vault 条目
wasm_filter_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const rows = () => Array.from(document.querySelectorAll('#audit > div[data-filter]'))
    .map((row) => row.textContent);
  if (!(await wait(() => rows().some((text) => text.includes('vault'))))) {
    return 'FAIL audit-rows; ' + JSON.stringify(rows());
  }
  const before = rows().length;
  const input = document.getElementById('audit-filter');
  if (!input) return 'FAIL no-filter-input';
  input.value = 'vault';
  input.dispatchEvent(new Event('input'));
  if (!(await wait(() => rows().length === before &&
    Array.from(document.querySelectorAll('#audit > div[data-filter]'))
      .filter((row) => row.style.display !== 'none').length > 0 &&
    Array.from(document.querySelectorAll('#audit > div[data-filter]'))
      .filter((row) => row.style.display !== 'none')
      .every((row) => (row.dataset.filter || '').includes('vault'))))) {
    return 'FAIL audit-filter';
  }
  return 'step-wasm-audit-filter';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_filter_script" "step-wasm-audit-filter" "!!document.getElementById('audit-filter')" \
  >"$tmp/audit-wasm-filter.out" 2>"$tmp/audit-wasm-filter.err" \
  || { echo "WASM 审计过滤失败"; tail -8 "$tmp/audit-wasm-filter.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/audit-wasm-filter.out" | tail -1

# 导出内容一致性：CLI --export / Web auditJsonl / WASM s7_audit_jsonl 的 (source,action,detail) 集合一致
cli_export="$tmp/cli-audit.jsonl"
$CLI --socket "$tmp/d.sock" audit --unified --export "$cli_export" >/dev/null
cli_tuples=$(python3 - "$cli_export" <<'PY'
import json, sys
rows = [json.loads(line) for line in open(sys.argv[1], encoding="utf-8") if line.strip()]
pairs = sorted({f"{r.get('source','?')}:{r.get('action','?')}:{r.get('detail','')}" for r in rows})
print(",".join(pairs))
PY
)

web_export_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 200 && (typeof window.auditJsonl !== 'function' || !window.auditJsonl().trim()); i++) {
    await sleep(200);
  }
  const rows = window.auditJsonl().split('\n').filter(Boolean).map((line) => JSON.parse(line));
  return [...new Set(rows.map((r) => (r.source || '?') + ':' + (r.action || '?') + ':' + (r.detail || '')))].sort().join(',');
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$web_export_script" "" \
  "!!document.getElementById('audit-export')" >"$tmp/web-export.out" 2>"$tmp/web-export.err" \
  || { echo "Web 审计导出失败"; tail -8 "$tmp/web-export.err"; exit 1; }
web_tuples=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/web-export.out" | sed 's/.*result="//;s/"$//')

wasm_export_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 200 && (typeof window.s7_audit_jsonl !== 'function' || !window.s7_audit_jsonl().trim()); i++) {
    await sleep(200);
  }
  const rows = window.s7_audit_jsonl().split('\n').filter(Boolean).map((line) => JSON.parse(line));
  return [...new Set(rows.map((r) => (r.source || '?') + ':' + (r.action || '?') + ':' + (r.detail || '')))].sort().join(',');
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_export_script" "" "!!window.s7_audit_jsonl" >"$tmp/wasm-export.out" 2>"$tmp/wasm-export.err" \
  || { echo "WASM 审计导出失败"; tail -8 "$tmp/wasm-export.err"; exit 1; }
wasm_tuples=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/wasm-export.out" | sed 's/.*result="//;s/"$//')

[ "$web_tuples" = "$cli_tuples" ] || { echo "Web 审计导出内容不一致: ${web_tuples} vs ${cli_tuples}"; exit 1; }
[ "$wasm_tuples" = "$cli_tuples" ] || { echo "WASM 审计导出内容不一致: ${wasm_tuples} vs ${cli_tuples}"; exit 1; }
echo "导出内容一致（source:action:detail 集合）"

expected_text=$(printf '%s ' $expected)
echo "e2e-cross-shell-audit OK: CLI/TUI/Web/WASM 审计条目与导出内容一致（${expected_text}），Web/WASM 可按关键字过滤"
