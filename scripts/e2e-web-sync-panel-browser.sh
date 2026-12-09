#!/usr/bin/env bash
# Web 壳同步状态面板：显示版本/条数/epoch，点击「轮换密钥」后 epoch 递增。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-web-sync-panel SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-web-sync-panel SKIP（未安装 node）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-syncpanel.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
[ -n "$http_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

./target/debug/chorus-cli --socket "$tmp/d.sock" vault-set panel.key "sk-panel" >/dev/null

script='(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const status = () => (document.getElementById("vault-status")?.textContent || "");
  if (!(await wait(() => status().includes("版本")))) return "FAIL no-status; status=" + status();
  if (!status().includes("凭据 1 条")) return "FAIL wrong-count; status=" + status();
  if (!(await wait(() => (document.getElementById("peers-list")?.textContent || "").length > 0))) return "FAIL no-peers-area";
  document.getElementById("vault-rotate").click();
  if (!(await wait(() => status().includes("epoch 1")))) return "FAIL no-rotate; status=" + status();
  return "step-status-visible,step-rotate-epoch1";
})()'

node scripts/cdp-drive.mjs script \
  "http://${http_addr}/?token=web-token" \
  "$script" "step-status-visible|step-rotate-epoch1" \
  "(document.getElementById('vault-status')?.textContent || '').includes('版本')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "Web 同步面板失败"; tail -8 "$tmp/cdp.err"; exit 1; }

grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1
echo "e2e-web-sync-panel OK: 版本/条数/epoch 可见，点击轮换后 epoch=1"
