#!/usr/bin/env bash
# S7：浏览器内 WASM 客户端（双通道 WS + 多会话切换 + 输入回显）。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")"
REPO=../../..

rustup target list --installed 2>/dev/null | grep -q wasm32-unknown-unknown || rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown --quiet
wasm_size=$(wc -c < target/wasm32-unknown-unknown/release/chorus_spike_s7_wasm_web.wasm | tr -d ' ')
[ "$wasm_size" -lt 260000 ] || { echo "s7 FAIL：wasm 体积 ${wasm_size} 超过 260KB 阈值"; exit 1; }

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "s7 SKIP（未安装 Chrome）"; exit 0; }

(cd "$REPO" && cargo build --quiet -p chorus-daemon -p chorus-cli)

tmp="$(mktemp -d /tmp/chorus-s7.XXXXXX)"
cleanup() {
  { kill "${daemon_pid:-0}"; kill "${http_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

"$REPO/target/debug/chorus-daemon" --socket "$tmp/d.sock" --ws 127.0.0.1:0 --token web-token \
  --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
[ -n "$ws_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

mk_session() {
  local marker="$1"
  local cmd="printf \"$marker\\n\"; while read line; do printf \"echo:%s\\n\" \"\$line\"; done"
  "$REPO/target/debug/chorus-cli" --socket "$tmp/d.sock" create --program sh --arg -c \
    --arg "$cmd" --agent spike --workspace /tmp >/dev/null
}
mk_session marker-alpha
mk_session marker-beta

python3 -m http.server 8899 --bind 127.0.0.1 >"$tmp/http.log" 2>&1 &
http_pid=$!
for _ in $(seq 1 50); do curl -s -o /dev/null "http://127.0.0.1:8899/page.html" && break; sleep 0.1; done

script='(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const out = () => (document.getElementById("out")?.textContent) || "";
  const raw = () => (window.s7_out ? window.s7_out() : "") || "";
  const waitRaw = async (needle, limit = 150) => {
    for (let i = 0; i < limit; i++) {
      if (raw().includes(needle)) return true;
      await sleep(200);
    }
    return false;
  };
  const evidence = [];
  if (!(await waitRaw("marker-alpha"))) return "FAIL no-alpha; raw=" + JSON.stringify(raw().slice(-200));
  evidence.push("step-alpha");
  window.s7_send("wasm-first");
  if (!(await waitRaw("echo:wasm-first"))) return "FAIL no-echo1; raw=" + JSON.stringify(raw().slice(-200));
  evidence.push("step-echo1");

  // 断线：主动关闭两条通道，验证自动重连 + 同会话恢复（replay 重新出现 marker）
  window.s7_drop();
  for (let i = 0; i < 150; i++) {
    if (window.s7_reconnects() > 0 && raw().includes("marker-alpha")) break;
    await sleep(200);
  }
  if (window.s7_reconnects() < 1) return "FAIL no-reconnect; out=" + out();
  evidence.push("step-reconnect");
  if (!(await waitRaw("marker-alpha"))) return "FAIL no-resume; raw=" + JSON.stringify(raw().slice(-200));
  evidence.push("step-resume");

  // 恢复后输入仍可用
  window.s7_send("wasm-after-reconnect");
  if (!(await waitRaw("echo:wasm-after-reconnect"))) return "FAIL no-echo2; raw=" + JSON.stringify(raw().slice(-200));
  evidence.push("step-echo2");
  return evidence.join(",") + " | " + out();
})()'   

node "$REPO/scripts/cdp-drive.mjs" script \
  "http://127.0.0.1:8899/page.html?ws=ws://${ws_addr}&token=web-token" \
  "$script" "step-alpha|step-echo1|step-reconnect|step-resume|step-echo2" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || {
    echo "s7 FAIL"; tail -6 "$tmp/cdp.err"; exit 1
  }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1
echo "wasm_size=${wasm_size}"

# 另一组：多会话切换（独立页面实例，验证 select_session + 事件通道重建）
switch_script='(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const raw = () => (window.s7_out ? window.s7_out() : "") || "";
  const waitRaw = async (needle) => {
    for (let i = 0; i < 150; i++) {
      if (raw().includes(needle)) return true;
      await sleep(200);
    }
    return false;
  };
  const evidence = [];
  if (!(await waitRaw("marker-alpha"))) return "FAIL no-alpha; raw=" + JSON.stringify(raw().slice(-200));
  evidence.push("step-alpha");
  window.s7_send("wasm-first");
  if (!(await waitRaw("echo:wasm-first"))) return "FAIL no-echo1; raw=" + JSON.stringify(raw().slice(-200));
  evidence.push("step-echo1");
  if (!window.s7_select(1)) return "FAIL select";
  if (!(await waitRaw("marker-beta"))) return "FAIL no-beta; raw=" + JSON.stringify(raw().slice(-200));
  evidence.push("step-beta");
  window.s7_send("wasm-second");
  if (!(await waitRaw("echo:wasm-second"))) return "FAIL no-echo2; raw=" + JSON.stringify(raw().slice(-200));
  evidence.push("step-echo2");
  return evidence.join(",");
})()'
node "$REPO/scripts/cdp-drive.mjs" script \
  "http://127.0.0.1:8899/page.html?ws=ws://${ws_addr}&token=web-token" \
  "$switch_script" "step-alpha|step-echo1|step-beta|step-echo2" \
  >"$tmp/cdp-switch.out" 2>"$tmp/cdp-switch.err" || {
    echo "s7 FAIL（多会话切换）"; tail -6 "$tmp/cdp-switch.err"; exit 1
  }
grep -o "CDP-PASS.*" "$tmp/cdp-switch.out" | tail -1
