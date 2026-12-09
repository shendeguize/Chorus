#!/usr/bin/env bash
# 跨壳一致性：同一 daemon 下 CLI/TUI/Web/WASM 看到同一份同步与配对状态。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-cross-shell SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-cross-shell SKIP（未安装 node）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-cross.XXXXXX)"
cleanup() {
  { kill "${daemon_a:-0}" "${daemon_b:-0}"; wait "${daemon_a:-0}" "${daemon_b:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT
unset CHORUS_NET_SYNC_INTERVAL_MS || true

./target/debug/chorus-daemon --socket "$tmp/a.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/a" >"$tmp/a.log" 2>&1 &
daemon_a=$!
./target/debug/chorus-daemon --socket "$tmp/b.sock" --data-dir "$tmp/b" >"$tmp/b.log" 2>&1 &
daemon_b=$!
for _ in $(seq 1 60); do
  grep -q "READY ws://" "$tmp/a.log" 2>/dev/null && grep -q READY "$tmp/b.log" 2>/dev/null && break
  sleep 0.1
done
ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/a.log" | head -1)
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/a.log" | head -1 | tr -d '/')
[ -n "$ws_addr" ] && [ -n "$http_addr" ] || { echo "daemon 未就绪"; cat "$tmp/a.log"; exit 1; }

run_cdp() {
  local out="$1" err="$2"
  shift 2
  for attempt in 1 2 3; do
    if node scripts/cdp-drive.mjs script "$@" >"$out" 2>"$err"; then
      return 0
    fi
    sleep 0.5
  done
  return 1
}

a() { $CLI --socket "$tmp/a.sock" "$@"; }
b() { $CLI --socket "$tmp/b.sock" "$@"; }

a vault-set cross.key "sk-cross" >/dev/null
a create --program sh --arg -c --arg "printf 'cross\n'; sleep 60" --agent cross --workspace /tmp >/dev/null

# 1) TUI 看到 epoch 0
./target/debug/chorus-tui --socket "$tmp/a.sock" --snapshot --sync --wait-ms 300 >"$tmp/tui1.txt"
tr -d ' ' <"$tmp/tui1.txt" | grep -q "epoch0" || { echo "TUI 初始 epoch 应为 0"; head -6 "$tmp/tui1.txt"; exit 1; }

# 2) CLI 轮换 → TUI 看到 epoch 1
a vault-rotate >/dev/null
./target/debug/chorus-tui --socket "$tmp/a.sock" --snapshot --sync --wait-ms 300 >"$tmp/tui2.txt"
tr -d ' ' <"$tmp/tui2.txt" | grep -q "epoch1" || { echo "CLI 轮换后 TUI 应看到 epoch 1"; exit 1; }

# 3) Web 看到 epoch 1，并从 Web 再轮换 → epoch 2
web_script='(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const status = () => (document.getElementById("vault-status")?.textContent || "");
  if (!(await wait(() => status().includes("epoch 1")))) return "FAIL web-no-epoch1; " + status();
  document.getElementById("vault-rotate").click();
  if (!(await wait(() => status().includes("epoch 2")))) return "FAIL web-rotate; " + status();
  return "step-web-sees-epoch1,step-web-rotate-epoch2";
})()'
run_cdp "$tmp/web.out" "$tmp/web.err" "http://${http_addr}/?token=web-token" "$web_script" \
  "step-web-sees-epoch1|step-web-rotate-epoch2" \
  "(document.getElementById('vault-status')?.textContent || '').includes('epoch 1')" \
  || { echo "Web 跨壳检查失败"; tail -6 "$tmp/web.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/web.out" | tail -1

# 4) CLI + TUI 看到 Web 轮换后的 epoch 2
a_status=$(a vault-status)
echo "$a_status" | grep -q "epoch=2" || { echo "Web 轮换后 CLI 应看到 epoch 2: $a_status"; exit 1; }
./target/debug/chorus-tui --socket "$tmp/a.sock" --snapshot --sync --wait-ms 300 >"$tmp/tui3.txt"
tr -d ' ' <"$tmp/tui3.txt" | grep -q "epoch2" || { echo "Web 轮换后 TUI 应看到 epoch 2"; exit 1; }

# 5) CLI 配对 A/B → 三壳都能看到对端
pub_a=$(a device-pubkey)
pub_b=$(b device-pubkey)
init_a=$(a pair-init --peer "$pub_b")
id_a=$(echo "$init_a" | sed -n 's/^id=//p')
init_b=$(b pair-init --peer "$pub_a")
id_b=$(echo "$init_b" | sed -n 's/^id=//p')
sealed_for_b=$(a pair-confirm --id "$id_a")
sealed_for_a=$(b pair-confirm --id "$id_b")
a pair-complete --id "$id_a" --sealed "$sealed_for_a" >/dev/null
b pair-complete --id "$id_b" --sealed "$sealed_for_b" >/dev/null
pub_b_prefix=$(echo "$pub_b" | cut -c1-12)

./target/debug/chorus-tui --socket "$tmp/a.sock" --snapshot --sync --wait-ms 300 >"$tmp/tui4.txt"
tr -d ' ' <"$tmp/tui4.txt" | grep -q "$pub_b_prefix" || { echo "TUI 未显示已配对设备"; head -8 "$tmp/tui4.txt"; exit 1; }

# Web 与 WASM 也应看到同一 peer
web_peer_script='(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const peers = () => (document.getElementById("peers-list")?.textContent || "");
  if (!(await wait(() => peers().includes("PREFIX")))) return "FAIL web-no-peer; " + peers();
  return "step-web-sees-peer";
})()'
web_peer_script=${web_peer_script/PREFIX/$pub_b_prefix}
sleep 1
run_cdp "$tmp/webpeer.out" "$tmp/webpeer.err" "http://${http_addr}/?token=web-token" "$web_peer_script" \
  "step-web-sees-peer" \
  "(document.getElementById('peers-list')?.textContent || '').includes('${pub_b_prefix}')" \
  || { echo "Web 未显示已配对设备"; tail -6 "$tmp/webpeer.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/webpeer.out" | tail -1

wasm_peer_script='(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const peers = () => window.s7_peers_text ? window.s7_peers_text() : "";
  if (!(await wait(() => peers().includes("PREFIX")))) return "FAIL wasm-no-peer; " + peers();
  if (!peers().includes("epoch=")) return "FAIL wasm-no-epoch; " + peers();
  return "step-wasm-sees-peer";
})()'
wasm_peer_script=${wasm_peer_script/PREFIX/$pub_b_prefix}
run_cdp "$tmp/wasmpeer.out" "$tmp/wasmpeer.err" \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_peer_script" "step-wasm-sees-peer" \
  "(window.s7_peers_text ? window.s7_peers_text() : '').includes('${pub_b_prefix}')" \
  || { echo "WASM 未显示已配对设备"; tail -6 "$tmp/wasmpeer.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/wasmpeer.out" | tail -1

echo "e2e-cross-shell OK: CLI 轮换→TUI/Web 可见，Web 轮换→CLI/TUI 可见，配对后三壳均显示对端"
