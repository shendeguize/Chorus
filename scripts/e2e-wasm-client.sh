#!/usr/bin/env bash
# 正式 WASM 客户端端到端：浏览器内双通道 WS（控制 JSON + 事件二进制帧）、输入回显、会话切换、断线重连。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-wasm-client SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-wasm-client SKIP（未安装 node）"; exit 0; }

build_log="$(mktemp /tmp/chorus-wasm-build.XXXXXX)"
./crates/chorus-wasm/build.sh >"$build_log" 2>&1 || { cat "$build_log"; rm -f "$build_log"; exit 1; }
rm -f "$build_log"
wasm_size=$(wc -c < crates/chorus-wasm/www/chorus_wasm.wasm | tr -d ' ')

cargo build --quiet -p chorus-daemon -p chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-wasm.XXXXXX)"
cleanup() {
  { kill "${daemon_pid:-0}" "${peer_pid:-0}"; wait "${daemon_pid:-0}" "${peer_pid:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

# 准备一个合法签名的 wasm 插件（供浏览器插件面板验证）
keygen="$(./target/debug/chorus-cli plugin-keygen)"
seed=$(echo "$keygen" | sed -n 's/^seed=//p')
pubkey=$(echo "$keygen" | sed -n 's/^pubkey=//p')
[ -n "$seed" ] || { echo "plugin keygen 失败"; exit 1; }
plugin_wasm="$tmp/plugin.wasm"
cat >"$plugin_wasm" <<'WAT'
(module
  (import "chorus:net" "fetch" (func $fetch (param i32) (result i32)))
  (func (export "run") (result i32) (call $fetch (i32.const 0))))
WAT
plugin_signature="$(./target/debug/chorus-cli plugin-sign --wasm "$plugin_wasm" --key "$seed" | sed -n 's/^signature=//p')"
mkdir -p "$tmp/data/plugins/good.net"
cat >"$tmp/data/plugins/good.net/manifest.json" <<JSON
{"id":"good.net","name":"Good","version":"0.1.0","kind":"wasm","capabilities":[{"type":"net","hosts":["api.acme.dev"]}],"signature":"$plugin_signature"}
JSON
cp "$plugin_wasm" "$tmp/data/plugins/good.net/plugin.wasm"

./target/debug/chorus-daemon --socket "$tmp/d.sock" --ws 127.0.0.1:0 --http 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --plugin-pubkey "$pubkey" \
  --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do
  grep -q "READY ws://" "$tmp/daemon.log" 2>/dev/null && grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break
  sleep 0.1
done
ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
[ -n "$ws_addr" ] && [ -n "$http_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }
for _ in $(seq 1 60); do curl -s -o /dev/null "http://${http_addr}/static/index.html" && break; sleep 0.1; done

mk_session() {
  local marker="$1"
  local cmd="printf \"$marker\\n\"; while read line; do printf \"echo:%s\\n\" \"\$line\"; done"
  ./target/debug/chorus-cli --socket "$tmp/d.sock" create --program sh --arg -c --arg "$cmd" \
    --agent wasm --workspace /tmp >/dev/null
}
mk_session marker-alpha
mk_session marker-beta


script='(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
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
  if (!window.s7_select(1)) return "FAIL select";
  if (!(await waitRaw("marker-beta"))) return "FAIL no-beta; raw=" + JSON.stringify(raw().slice(-200));
  evidence.push("step-beta");
  window.s7_send("wasm-second");
  if (!(await waitRaw("echo:wasm-second"))) return "FAIL no-echo2; raw=" + JSON.stringify(raw().slice(-200));
  evidence.push("step-echo2");

  const auditBefore = window.s7_audit_requests();
  window.s7_drop();
  for (let i = 0; i < 150; i++) {
    if (window.s7_reconnects() > 0 && raw().includes("marker-beta")) break;
    await sleep(200);
  }
  if (window.s7_reconnects() < 1) return "FAIL no-reconnect";
  evidence.push("step-reconnect");
  // 重连后应重新拉取状态（审计请求次数增加）
  for (let i = 0; i < 100; i++) {
    if (window.s7_audit_requests() > auditBefore) break;
    await sleep(200);
  }
  if (window.s7_audit_requests() <= auditBefore) return "FAIL no-state-refresh";
  evidence.push("step-state-refresh");
  if (!(await waitRaw("marker-beta"))) return "FAIL no-resume";
  evidence.push("step-resume");

  // 新建会话（页面按钮同款）：创建后选最后一个会话并验证输出/输入
  window.s7_create();
  for (let i = 0; i < 150; i++) {
    if (instanceCount() >= 3) break;
    await sleep(200);
  }
  function instanceCount() {
    return window.s7_session_count ? window.s7_session_count() : 0;
  }
  // 按最新会话的 id 选中（列表顺序在 create 后可能短暂不同步）
  const newestId = (window.s7_sessions_text ? window.s7_sessions_text() : "")
    .split("\n").filter(Boolean).pop()?.split("|")[0];
  const selected = newestId
    ? window.s7_select_by_id(newestId)
    : window.s7_select_last();
  if (!selected) return "FAIL select-last newest=" + newestId;
  if (!(await waitRaw("hello from wasm-shell"))) return "FAIL no-new-session; raw=" + JSON.stringify(raw().slice(-200));
  evidence.push("step-create");
  window.s7_send("shell-input");
  if (!(await waitRaw("echo:shell-input"))) {
    return "FAIL no-shell-echo; pageId=" + (window.__currentSessionId || "-") +
      " newest=" + newestId +
      " sessions=" + (window.s7_sessions_text ? window.s7_sessions_text() : "").replace(/\n/g, " ") +
      " ws=" + JSON.stringify(window.s7_ws_state ? window.s7_ws_state() : null) +
      " raw=" + JSON.stringify(raw().slice(-160));
  }
  evidence.push("step-shell-echo");

  // 跨会话搜索：页面内搜索并渲染命中
  const gsInput = document.getElementById("wasm-global-search");
  const gsBtn = document.getElementById("wasm-global-search-btn");
  if (!gsInput || !gsBtn) return "FAIL no-global-search";
  gsInput.value = "marker-alpha";
  gsBtn.click();
  let gsOk = false;
  for (let i = 0; i < 80; i++) {
    const st = document.getElementById("wasm-global-search-status");
    if (st && st.textContent.includes("处命中")) { gsOk = true; break; }
    await sleep(200);
  }
  if (!gsOk) {
    return "FAIL global-search-status:" +
      (document.getElementById("wasm-global-search-status")?.textContent || "");
  }
  const gsRows = [...document.querySelectorAll("#wasm-global-search-results > div")].map((r) => r.textContent);
  if (!gsRows.some((row) => row.includes("marker-alpha"))) {
    return "FAIL global-search-rows:" + JSON.stringify(gsRows);
  }
  evidence.push("step-global-search");

  // 错误提示：启动不存在的程序应显示错误文本
  window.s7_create_bad();
  for (let i = 0; i < 150; i++) {
    if (typeof window.s7_error === "function" && window.s7_error().length > 0) break;
    await sleep(200);
  }
  if (typeof window.s7_error !== "function" || window.s7_error().length === 0) return "FAIL no-error";
  evidence.push("step-error");
  return evidence.join(",");
})()'

node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$script" "step-alpha|step-echo1|step-beta|step-echo2|step-reconnect|step-resume|step-create|step-shell-echo|step-global-search|step-error" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "e2e-wasm-client FAIL"; tail -8 "$tmp/cdp.err"; exit 1; }

grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

# 第二场景：浏览器内配对 + 凭据读写（对端 daemon B 用 CLI 配合）
./target/debug/chorus-daemon --socket "$tmp/b.sock" --data-dir "$tmp/b" >"$tmp/b.log" 2>&1 &
peer_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/b.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/b.log" || { echo "对端 daemon 未就绪"; cat "$tmp/b.log"; exit 1; }

pub_a=$(./target/debug/chorus-cli --socket "$tmp/d.sock" device-pubkey)
pub_b=$(./target/debug/chorus-cli --socket "$tmp/b.sock" device-pubkey)
[ -n "$pub_a" ] && [ -n "$pub_b" ] || { echo "公钥获取失败"; exit 1; }

peer_init=$(./target/debug/chorus-cli --socket "$tmp/b.sock" pair-init --peer "$pub_a")
peer_id=$(echo "$peer_init" | sed -n 's/^id=//p')
peer_code=$(echo "$peer_init" | sed -n 's/^code=//p')
./target/debug/chorus-cli --socket "$tmp/b.sock" vault-set peer.key "sk-peer" >/dev/null
sealed_for_a=$(./target/debug/chorus-cli --socket "$tmp/b.sock" pair-confirm --id "$peer_id")

pair_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  window.s7_pair_init('PLACEHOLDER_PEER');
  if (!(await wait(() => (window.s7_pair_code() || '').length === 6))) return 'FAIL no-code';
  if (window.s7_pair_code() !== 'PLACEHOLDER_CODE') return 'FAIL code-mismatch:' + window.s7_pair_code();
  window.s7_pair_confirm();
  if (!(await wait(() => (window.s7_sealed() || '').length > 20))) return 'FAIL no-sealed';
  window.s7_pair_complete('PLACEHOLDER_SEALED');
  if (!(await wait(() => (window.s7_vault_names() || '').includes('peer.key')))) return 'FAIL no-peer-key; names=' + window.s7_vault_names();
  window.s7_vault_set('wasm.key', 'sk-wasm');
  if (!(await wait(() => (window.s7_vault_names() || '').includes('wasm.key')))) return 'FAIL no-wasm-key';
  return 'step-pair-code,step-pair-confirm,step-pair-import,step-vault-set';
})()"
pair_script=${pair_script/PLACEHOLDER_PEER/$pub_b}
pair_script=${pair_script/PLACEHOLDER_CODE/$peer_code}
pair_script=${pair_script/PLACEHOLDER_SEALED/$sealed_for_a}

node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$pair_script" "step-pair-code|step-pair-confirm|step-pair-import|step-vault-set" \
  >"$tmp/cdp-pair.out" 2>"$tmp/cdp-pair.err" || { echo "WASM 配对场景失败"; tail -8 "$tmp/cdp-pair.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp-pair.out" | tail -1

# 第三场景：浏览器插件面板（刷新 + 运行签名插件）
plugin_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  if (!(await wait(() => (window.s7_plugins_text() || '').includes('good.net')))) {
    window.s7_plugins_refresh();
    if (!(await wait(() => (window.s7_plugins_text() || '').includes('good.net')))) {
      return 'FAIL no-plugin; text=' + window.s7_plugins_text();
    }
  }
  window.s7_plugin_run('good.net');
  if (!(await wait(() => (window.s7_plugin_result() || '').includes('result=200')))) {
    return 'FAIL no-result; result=' + window.s7_plugin_result() + ' err=' + window.s7_error();
  }
  return 'step-plugins-list,step-plugin-run';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$plugin_script" "step-plugins-list|step-plugin-run" \
  >"$tmp/cdp-plugins.out" 2>"$tmp/cdp-plugins.err" || { echo "WASM 插件场景失败"; tail -8 "$tmp/cdp-plugins.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp-plugins.out" | tail -1

# 第四场景：浏览器同步状态面板（版本/条数/epoch + 轮换）
sync_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const status = () => window.s7_vault_status ? window.s7_vault_status() : '';
  if (!(await wait(() => status().includes('保险库版本')))) return 'FAIL no-status; status=' + status();
  if (!status().includes('epoch 0')) return 'FAIL initial-epoch; status=' + status();
  window.s7_vault_rotate();
  if (!(await wait(() => status().includes('epoch 1')))) return 'FAIL rotate; status=' + status();
  if (!(await wait(() => (window.s7_peers_text() || '').includes('epoch=')))) return 'FAIL no-peers';
  return 'step-sync-status,step-rotate-epoch1';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$sync_script" "step-sync-status|step-rotate-epoch1" \
  "(document.getElementById('vault-status')?.textContent || '').includes('保险库版本')" \
  >"$tmp/cdp-sync.out" 2>"$tmp/cdp-sync.err" || { echo "WASM 同步面板场景失败"; tail -8 "$tmp/cdp-sync.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp-sync.out" | tail -1

# 浏览器配对后：A 有 B 的凭据，A 的 wasm.key 可读
[ "$(./target/debug/chorus-cli --socket "$tmp/d.sock" vault-get peer.key)" = "sk-peer" ] \
  || { echo "浏览器配对后 A 未拿到 peer.key"; exit 1; }
[ "$(./target/debug/chorus-cli --socket "$tmp/d.sock" vault-get wasm.key)" = "sk-wasm" ] \
  || { echo "浏览器写入的 wasm.key 不可读"; exit 1; }

# 第五场景：中断按钮（Ctrl+C，二次确认）—— v0.9.157 之前 WASM 没有这个入口
# 建一个读循环，点击中断后应收到 \x03；再验证按钮文字/二次确认。
./target/debug/chorus-cli --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "trap '' INT; printf 'interrupt-ready\\n'; while read l; do printf 'got:%s\\n' \"\$l\"; done" \
  --agent wasm-int --workspace /tmp >/dev/null
int_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const rows = () => (window.s7_sessions_text ? window.s7_sessions_text() : '').split('\\n').filter(Boolean);
  if (!(await wait(() => rows().some((l) => l.includes('wasm-int'))))) return 'FAIL no-int-session';
  const idx = rows().findIndex((l) => l.includes('wasm-int'));
  if (!window.s7_select(idx)) return 'FAIL select-int';
  if (!(await wait(() => window.s7_out().includes('interrupt-ready')))) return 'FAIL no-ready';
  const btn = document.getElementById('interrupt');
  if (!btn) return 'FAIL no-button';
  btn.click();
  if (btn.textContent !== '再点确认中断') return 'FAIL no-confirm: ' + btn.textContent;
  btn.click();
  // 第一次点击只武装（不发），第二次才发 \x03；等页面输出里出现 ^C
  if (!(await wait(() => window.s7_out().includes('^C')))) {
    return 'FAIL no-ctrlc: ' + JSON.stringify(window.s7_out().slice(-200));
  }
  window.s7_send('after-int');
  if (!(await wait(() => window.s7_out().includes('got:after-int')))) {
    return 'FAIL no-after-int: ' + JSON.stringify(window.s7_out().slice(-200));
  }
  return 'step-interrupt-armed,step-interrupt-after';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$int_script" "step-interrupt-armed|step-interrupt-after" \
  "!!document.getElementById('interrupt')" \
  >"$tmp/cdp-int.out" 2>"$tmp/cdp-int.err" || { echo "WASM 中断场景失败"; tail -8 "$tmp/cdp-int.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp-int.out" | tail -1

echo "e2e-wasm-client OK: wasm_size=${wasm_size}（会话/输入/切换/重连/新建/错误/配对/凭据/插件/同步/中断均通过）"
