#!/usr/bin/env bash
# TUI 插件面板快照：带合法签名插件启动 daemon，面板应列出插件 id/kind/status。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-tui-plugins.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

keygen="$($CLI plugin-keygen)"
seed=$(echo "$keygen" | sed -n 's/^seed=//p')
pubkey=$(echo "$keygen" | sed -n 's/^pubkey=//p')
[ -n "$seed" ] || { echo "keygen 失败"; exit 1; }

wasm="$tmp/plugin.wasm"
cat >"$wasm" <<'WAT'
(module
  (import "chorus:net" "fetch" (func $fetch (param i32) (result i32)))
  (func (export "run") (result i32) (call $fetch (i32.const 0))))
WAT
signature="$($CLI plugin-sign --wasm "$wasm" --key "$seed" | sed -n 's/^signature=//p')"
[ -n "$signature" ] || { echo "签名失败"; exit 1; }

mkdir -p "$tmp/data/plugins/good.net"
cat >"$tmp/data/plugins/good.net/manifest.json" <<JSON
{"id":"good.net","name":"Good","version":"0.1.0","kind":"wasm","capabilities":[{"type":"net","hosts":["api.acme.dev"]}],"signature":"$signature"}
JSON
cp "$wasm" "$tmp/data/plugins/good.net/plugin.wasm"

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" \
  --plugin-pubkey "$pubkey" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 80); do
  grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break
  sleep 0.1
done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --plugins --wait-ms 300 >"$tmp/tui.txt"
tr -d ' ' <"$tmp/tui.txt" >"$tmp/tui.compact.txt"
for needle in "good.net" "wasm" "ready" "插件"; do
  grep -q "$needle" "$tmp/tui.compact.txt" || { echo "插件面板缺少 $needle"; head -8 "$tmp/tui.txt"; exit 1; }
done

# 插件面板过滤：匹配项保留，非匹配显示「无匹配插件」
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --plugins --wait-ms 300 \
  --plugin-filter good >"$tmp/tui-filtered.txt" 2>&1 || true
filtered=$(tr -d ' ' <"$tmp/tui-filtered.txt")
echo "$filtered" | grep -q "过滤:good" || { echo "插件过滤未生效（无表头）"; head -8 "$tmp/tui-filtered.txt"; exit 1; }
echo "$filtered" | grep -q "good.net" || { echo "过滤后缺少匹配插件"; exit 1; }

./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --plugins --wait-ms 300 \
  --plugin-filter zzz >"$tmp/tui-nomatch.txt" 2>&1 || true
nomatch=$(tr -d ' ' <"$tmp/tui-nomatch.txt")
echo "$nomatch" | grep -q "无匹配插件" || { echo "无匹配时应提示"; head -8 "$tmp/tui-nomatch.txt"; exit 1; }
if echo "$nomatch" | grep -q "good.net"; then echo "过滤无匹配时仍显示插件"; exit 1; fi

# Web/WASM 插件区同样支持过滤
if [ -x "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" ] && command -v node >/dev/null 2>&1; then
  http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
  ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)

  web_script="(async () => {
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    const wait = async (fn, limit = 200) => {
      for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
      return false;
    };
    const rows = () => Array.from(document.querySelectorAll('#plugins .session')).map((row) => row.textContent);
    if (!(await wait(() => rows().some((text) => text.includes('good.net'))))) {
      return 'FAIL plugin-list; ' + JSON.stringify(rows());
    }
    const input = document.getElementById('plugin-filter');
    input.value = 'good';
    input.dispatchEvent(new Event('input'));
    if (!(await wait(() => rows().length === 1 && rows()[0].includes('good.net')))) {
      return 'FAIL plugin-filter; ' + JSON.stringify(rows());
    }
    input.value = 'zzz';
    input.dispatchEvent(new Event('input'));
    if (!(await wait(() => document.getElementById('plugins').textContent.includes('无匹配插件')))) {
      return 'FAIL plugin-nomatch';
    }
    return 'step-web-plugin-filter';
  })()"
  node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$web_script" \
    "step-web-plugin-filter" "!!document.getElementById('plugin-filter')" \
    >"$tmp/web-plugin.out" 2>"$tmp/web-plugin.err" \
    || { echo "Web 插件过滤失败"; tail -8 "$tmp/web-plugin.err"; exit 1; }
  grep -o "CDP-PASS.*" "$tmp/web-plugin.out" | tail -1

  wasm_script="(async () => {
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    const wait = async (fn, limit = 200) => {
      for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
      return false;
    };
    const rows = () => Array.from(document.querySelectorAll('#plugins-list > div[data-filter]'));
    for (let i = 0; i < 100 && !rows().some((row) => row.textContent.includes('good.net')); i++) {
      document.getElementById('plugins-refresh').click();
      await sleep(200);
    }
    if (!rows().some((row) => row.textContent.includes('good.net'))) {
      return 'FAIL plugin-list';
    }
    const input = document.getElementById('plugin-filter');
    input.value = 'zzz';
    input.dispatchEvent(new Event('input'));
    window.applyPluginFilter();
    if (!(await wait(() => rows().filter((row) => row.style.display !== 'none').length === 0))) {
      return 'FAIL plugin-filter';
    }
    input.value = '';
    input.dispatchEvent(new Event('input'));
    window.applyPluginFilter();
    if (!(await wait(() => rows().filter((row) => row.style.display !== 'none').length >= 1))) {
      return 'FAIL plugin-clear';
    }
    return 'step-wasm-plugin-filter';
  })()"
  node scripts/cdp-drive.mjs script \
    "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
    "$wasm_script" "step-wasm-plugin-filter" "!!window.s7_plugins_text" \
    >"$tmp/wasm-plugin.out" 2>"$tmp/wasm-plugin.err" \
    || { echo "WASM 插件过滤失败"; tail -8 "$tmp/wasm-plugin.err"; exit 1; }
  grep -o "CDP-PASS.*" "$tmp/wasm-plugin.out" | tail -1
fi

echo "e2e-tui-plugins OK: 插件面板列出 good.net [wasm] ready，TUI/Web/WASM 均支持关键字过滤"
