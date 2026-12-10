#!/usr/bin/env bash
# 审计筛选与导出：--source 过滤来源，--export 导出 JSONL。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-audit-filter.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')

cli() { $CLI --socket "$tmp/d.sock" "$@"; }
cli policy allow /tmp/workspace >/dev/null
cli vault-set api-token value >/dev/null
cli vault-rotate >/dev/null

policy_only=$(cli audit --unified --source policy)
vault_only=$(cli audit --unified --source vault)
[ -n "$policy_only" ] || { echo "policy 过滤为空"; exit 1; }
[ -n "$vault_only" ] || { echo "vault 过滤为空"; exit 1; }
printf '%s\n' "$policy_only" | grep -q $'\tpolicy\t' || { echo "policy 过滤包含其它来源: $policy_only"; exit 1; }
printf '%s\n' "$policy_only" | grep -q $'\tvault\t' && { echo "policy 过滤混入 vault"; exit 1; }
printf '%s\n' "$vault_only" | grep -q $'\tvault\t' || { echo "vault 过滤不生效: $vault_only"; exit 1; }
printf '%s\n' "$vault_only" | grep -q $'\tpolicy\t' && { echo "vault 过滤混入 policy"; exit 1; }

# 导出 JSONL
out="$tmp/audit.jsonl"
msg=$(cli audit --unified --export "$out" --limit 100)
echo "$msg" | grep -q "exported" || { echo "导出失败: $msg"; exit 1; }
[ -s "$out" ] || { echo "导出文件为空"; exit 1; }
while IFS= read -r line; do
  printf '%s\n' "$line" | grep -q '"source"' || { echo "导出条目缺少 source: $line"; exit 1; }
done < "$out"

# TUI 审计面板显示来源过滤提示
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --audit --wait-ms 200 >"$tmp/tui.txt" 2>&1 || true
tr -d ' ' <"$tmp/tui.txt" | grep -q "来源:全部" || { echo "TUI 未显示来源过滤提示"; head -8 "$tmp/tui.txt"; exit 1; }

# Web：下拉切换来源后只显示对应来源
if [ -x "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" ] && command -v node >/dev/null 2>&1; then
  script="(async () => {
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    const wait = async (fn, limit = 150) => {
      for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
      return false;
    };
    const rows = () => (document.getElementById('audit-list')?.textContent || '');
    if (!(await wait(() => rows().includes('policy') && rows().includes('vault')))) {
      return 'FAIL initial; ' + rows();
    }
    document.getElementById('audit-source').value = 'policy';
    document.getElementById('audit-refresh').click();
    if (!(await wait(() => rows().includes('policy') && !rows().includes('vault')))) {
      return 'FAIL filter; ' + rows();
    }
    document.getElementById('audit-source').value = 'vault';
    document.getElementById('audit-refresh').click();
    if (!(await wait(() => rows().includes('vault') && !rows().includes('policy')))) {
      return 'FAIL filter2; ' + rows();
    }
    document.getElementById('audit-source').value = '';
    document.getElementById('audit-refresh').click();
    if (!(await wait(() => rows().includes('policy') && rows().includes('vault')))) {
      return 'FAIL reset; ' + rows();
    }
    const jsonl = window.auditJsonl();
    const lines = jsonl.split('\n').filter(Boolean);
    if (!lines.length) return 'FAIL export-empty';
    for (const line of lines) {
      const entry = JSON.parse(line);
      if (!entry.source || !entry.action) return 'FAIL export-fields; ' + line;
    }
    return 'step-tui-visible,step-web-filter,step-export';
  })()"
  node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$script" \
    "step-web-filter|step-export" \
    "(document.getElementById('audit-list')?.textContent || '').includes('policy')" \
    >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "Web 审计过滤失败"; tail -8 "$tmp/cdp.err"; exit 1; }
  grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1
fi

echo "e2e-audit-filter OK: --source 精确过滤，CLI/Web 均可导出 JSONL，TUI/Web 可切换来源"
