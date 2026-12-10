#!/usr/bin/env bash
# 跨壳运维视图一致性：同一 daemon 下 CLI/TUI/Web/WASM 的监听端点、存储会话数、自检 fail 数一致。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-cross-shell-ops SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-cross-shell-ops SKIP（未安装 node）"; exit 0; }
[ "$(uname)" = "Darwin" ] || { echo "e2e-cross-shell-ops SKIP（需要 script 伪终端）"; exit 0; }

./crates/chorus-wasm/build.sh >/dev/null
cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-xops.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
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
cli create --program sh --arg -c --arg "printf 'ops\n'; sleep 60" --agent ops --workspace /tmp >/dev/null
sleep 0.4

# CLI 基线
cli_json=$(cli --json info)
cli --json storage >"$tmp/cli-storage.json"
cli --json doctor >"$tmp/cli-doctor.json"
socket_path=$(printf '%s' "$cli_json" | python3 -c 'import json,sys; print(json.load(sys.stdin)["endpoints"]["socket"])')
cli_sessions=$(python3 -c 'import json; print(json.load(open("'"$tmp"'/cli-storage.json"))["sessions"])')
cli_fails=$(python3 -c 'import json,sys; d=json.load(open("'"$tmp"'/cli-doctor.json")); print(sum(1 for c in d["checks"] if c["status"]=="fail"))')
[ -n "$socket_path" ] || { echo "CLI 未拿到 socket 端点"; exit 1; }

# TUI 快照
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --sync --wait-ms 250 >"$tmp/tui.txt" 2>&1 || true
tui_plain=$(tr -d ' ' <"$tmp/tui.txt")
echo "$tui_plain" | grep -q "监听:socket=${socket_path}" || { echo "TUI 端点不一致"; exit 1; }
echo "$tui_plain" | grep -q "存储:sessions=${cli_sessions}" || { echo "TUI 存储会话数不一致"; exit 1; }
echo "$tui_plain" | grep -q "自检:fail=${cli_fails}" || { echo "TUI 自检 fail 数不一致"; exit 1; }

# Web 页面
read -r -d '' web_script <<'JS' || true
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const endpoints = () => (document.getElementById("endpoints-info")?.textContent || "");
  const storage = () => (document.getElementById("storage-info")?.textContent || "");
  for (let i = 0; i < 100 && !endpoints().includes("监听:"); i++) {
    document.getElementById("status-refresh")?.click();
    await sleep(200);
  }
  if (!(await wait(() => endpoints().includes("socket=")))) return "FAIL endpoints; " + endpoints();
  if (!(await wait(() => storage().includes("sessions=")))) return "FAIL storage; " + storage();
  const sockets = (endpoints().match(/socket=(\S+)/) || [])[1] || "";
  const sessions = (storage().match(/sessions=(\d+)/) || [])[1] || "";
  return sockets + "|" + sessions;
})()
JS
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$web_script" "" \
  "!!document.getElementById('endpoints-info')" >"$tmp/web.out" 2>"$tmp/web.err" \
  || { echo "Web 运维视图失败"; tail -8 "$tmp/web.err"; exit 1; }
web_result=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/web.out" | sed 's/.*result="//;s/"$//')
web_socket=${web_result%%|*}
web_sessions=${web_result##*|}
[ "$web_socket" = "$socket_path" ] || { echo "Web 端点不一致: $web_socket vs $socket_path"; exit 1; }
[ "$web_sessions" = "$cli_sessions" ] || { echo "Web 会话数不一致: $web_sessions vs $cli_sessions"; exit 1; }

# WASM 页面
read -r -d '' wasm_script <<'JS' || true
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 200) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const endpoints = () => (window.s7_endpoints_text ? window.s7_endpoints_text() : "");
  const storage = () => (window.s7_storage_text ? window.s7_storage_text() : "");
  const doctor = () => (window.s7_doctor_text ? window.s7_doctor_text() : "");
  if (!(await wait(() => endpoints().includes("socket=")))) return "FAIL endpoints; " + endpoints();
  if (!(await wait(() => storage().includes("sessions=")))) return "FAIL storage; " + storage();
  if (!(await wait(() => doctor().includes("[fail]") || doctor().includes("[ok]") || doctor().includes("[warn]")))) {
    return "FAIL doctor; " + doctor();
  }
  const sockets = (endpoints().match(/socket=(\S+)/) || [])[1] || "";
  const sessions = (storage().match(/sessions=(\d+)/) || [])[1] || "";
  const fails = (doctor().match(/\[fail\]/g) || []).length;
  return sockets + "|" + sessions + "|" + fails;
})()
JS
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_script" "" "!!window.s7_endpoints_text" >"$tmp/wasm.out" 2>"$tmp/wasm.err" \
  || { echo "WASM 运维视图失败"; tail -8 "$tmp/wasm.err"; exit 1; }
wasm_result=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/wasm.out" | sed 's/.*result="//;s/"$//')
IFS='|' read -r wasm_socket wasm_sessions wasm_fails <<<"$wasm_result"
[ "$wasm_socket" = "$socket_path" ] || { echo "WASM 端点不一致: $wasm_socket vs $socket_path"; exit 1; }
[ "$wasm_sessions" = "$cli_sessions" ] || { echo "WASM 会话数不一致: $wasm_sessions vs $cli_sessions"; exit 1; }
[ "$wasm_fails" = "$cli_fails" ] || { echo "WASM 自检 fail 数不一致: $wasm_fails vs $cli_fails"; exit 1; }

# 诊断包一致性：CLI / Web / WASM 的 doctor 检查数、会话摘要数、事件尾部数一致
cli diagnostics --to "$tmp/cli-diag.json" >/dev/null
cli_shape=$(python3 - "$tmp/cli-diag.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1], encoding="utf-8"))
print("|".join(str(x) for x in [
    len(d["doctor"]["checks"]),
    len(d["session_summaries"]),
    len(d["event_tails"]),
    d["endpoints"]["socket"],
]))
PY
)

web_diag_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  for (let i = 0; i < 60 && !window.diagnosticsJson; i++) {
    document.getElementById('diag-download').click();
    await sleep(200);
  }
  if (!(await wait(() => (window.diagnosticsJson || '').includes('event_tails')))) return 'FAIL web-diag';
  const d = JSON.parse(window.diagnosticsJson);
  return [d.doctor.checks.length, d.session_summaries.length, d.event_tails.length,
    d.endpoints.socket].join('|');
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$web_diag_script" "" \
  "!!document.getElementById('diag-download')" >"$tmp/web-diag.out" 2>"$tmp/web-diag.err" \
  || { echo "Web 诊断包失败"; tail -8 "$tmp/web-diag.err"; exit 1; }
web_shape=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/web-diag.out" | sed 's/.*result="//;s/"$//')

wasm_diag_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  if (!(await wait(() => (window.s7_diagnostics_text ? window.s7_diagnostics_text() : '').includes('event_tails')))) {
    return 'FAIL wasm-diag';
  }
  const d = JSON.parse(window.s7_diagnostics_text());
  return [d.doctor.checks.length, d.session_summaries.length, d.event_tails.length,
    d.endpoints.socket].join('|');
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_diag_script" "" "!!window.s7_diagnostics_text" >"$tmp/wasm-diag.out" 2>"$tmp/wasm-diag.err" \
  || { echo "WASM 诊断包失败"; tail -8 "$tmp/wasm-diag.err"; exit 1; }
wasm_shape=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/wasm-diag.out" | sed 's/.*result="//;s/"$//')

[ "$web_shape" = "$cli_shape" ] || { echo "Web 诊断包口径不一致: ${web_shape} vs ${cli_shape}"; exit 1; }
[ "$wasm_shape" = "$cli_shape" ] || { echo "WASM 诊断包口径不一致: ${wasm_shape} vs ${cli_shape}"; exit 1; }

# 运行时长一致性：CLI uptime 递增；TUI/Web/WASM 都显示「运行:」，且秒级数值接近 CLI
uptime1=$(cli --json info | python3 -c 'import json,sys; print(json.load(sys.stdin)["uptime_ms"])')
sleep 1.2
uptime2=$(cli --json info | python3 -c 'import json,sys; print(json.load(sys.stdin)["uptime_ms"])')
[ "$uptime2" -gt "$uptime1" ] || { echo "uptime 未递增: ${uptime1} -> ${uptime2}"; exit 1; }
cli_secs=$(( uptime2 / 1000 ))

./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --sync --wait-ms 200 >"$tmp/tui-uptime.txt" 2>&1 || true
tui_secs=$(tr -d ' ' <"$tmp/tui-uptime.txt" | sed -n 's/.*运行:\([0-9]*\)s.*/\1/p' | head -1)
[ -n "$tui_secs" ] || { echo "TUI 未显示运行时长"; head -8 "$tmp/tui-uptime.txt"; exit 1; }

web_uptime_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const text = () => (document.getElementById('endpoints-info')?.textContent || '');
  for (let i = 0; i < 100 && !text().includes('运行:'); i++) await sleep(200);
  const match = text().match(/运行:\s*(?:([0-9]+)h)?\s*(?:([0-9]+)m)?\s*([0-9]+)s/);
  if (!match) return 'FAIL no-uptime; ' + text();
  return String((Number(match[1] || 0) * 3600) + (Number(match[2] || 0) * 60) + Number(match[3] || 0));
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$web_uptime_script" "" \
  "!!document.getElementById('endpoints-info')" >"$tmp/web-uptime.out" 2>"$tmp/web-uptime.err" \
  || { echo "Web 运行时长读取失败"; tail -8 "$tmp/web-uptime.err"; exit 1; }
web_secs=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/web-uptime.out" | sed 's/.*result="//;s/"$//')

wasm_uptime_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const text = () => (window.s7_endpoints_text ? window.s7_endpoints_text() : '');
  for (let i = 0; i < 100 && !text().includes('运行:'); i++) await sleep(200);
  const match = text().match(/运行:\s*(?:([0-9]+)h)?\s*(?:([0-9]+)m)?\s*([0-9]+)s/);
  if (!match) return 'FAIL no-uptime; ' + text();
  return String((Number(match[1] || 0) * 3600) + (Number(match[2] || 0) * 60) + Number(match[3] || 0));
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_uptime_script" "" "!!window.s7_endpoints_text" >"$tmp/wasm-uptime.out" 2>"$tmp/wasm-uptime.err" \
  || { echo "WASM 运行时长读取失败"; tail -8 "$tmp/wasm-uptime.err"; exit 1; }
wasm_secs=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/wasm-uptime.out" | sed 's/.*result="//;s/"$//')

for pair in "TUI:${tui_secs}" "Web:${web_secs}" "WASM:${wasm_secs}"; do
  label=${pair%%:*}; secs=${pair##*:}
  if [ "$secs" -lt "$((cli_secs - 5))" ] || [ "$secs" -gt "$((cli_secs + 30))" ]; then
    echo "${label} 运行时长与 CLI 差距过大: ${secs}s vs CLI ${cli_secs}s"; exit 1
  fi
done

# daemon 版本/协议在三壳运维区可见且与 CLI info 一致
cli_version=$(cli --json info | python3 -c 'import json,sys; print(json.load(sys.stdin)["version"])')
cli_proto=$(cli --json info | python3 -c 'import json,sys; print(json.load(sys.stdin)["proto"])')
tr -d ' ' <"$tmp/tui-uptime.txt" | grep -q "daemon${cli_version}(proto${cli_proto})" \
  || { echo "TUI 未显示 daemon 版本/协议"; head -8 "$tmp/tui-uptime.txt"; exit 1; }

version_web_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const text = () => (document.getElementById('endpoints-info')?.textContent || '');
  for (let i = 0; i < 100 && !text().includes('daemon ${cli_version}'); i++) await sleep(200);
  return text().includes('daemon ${cli_version} (proto ${cli_proto})') ? 'ok' : 'FAIL ' + text();
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$version_web_script" "" \
  "!!document.getElementById('endpoints-info')" >"$tmp/web-version.out" 2>"$tmp/web-version.err" \
  || { echo "Web 版本显示失败"; tail -8 "$tmp/web-version.err"; exit 1; }
web_version=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/web-version.out" | sed 's/.*result="//;s/"$//')
[ "$web_version" = "ok" ] || { echo "Web 版本不一致: ${web_version}"; exit 1; }

version_wasm_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const text = () => (window.s7_endpoints_text ? window.s7_endpoints_text() : '');
  for (let i = 0; i < 100 && !text().includes('daemon ${cli_version}'); i++) await sleep(200);
  return text().includes('daemon ${cli_version} (proto ${cli_proto})') ? 'ok' : 'FAIL ' + text();
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$version_wasm_script" "" "!!window.s7_endpoints_text" >"$tmp/wasm-version.out" 2>"$tmp/wasm-version.err" \
  || { echo "WASM 版本显示失败"; tail -8 "$tmp/wasm-version.err"; exit 1; }
wasm_version=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/wasm-version.out" | sed 's/.*result="//;s/"$//')
[ "$wasm_version" = "ok" ] || { echo "WASM 版本不一致: ${wasm_version}"; exit 1; }

# 窗口重新可见时刷新运维数据（后台标签页回到前台不应看到过期信息）
web_visibility_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 100) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(100); }
    return false;
  };
  if (!(await wait(() => document.getElementById('endpoints-info')?.textContent.includes('监听:')))) {
    return 'FAIL not-ready';
  }
  const before = window.opsRefreshes || 0;
  document.dispatchEvent(new Event('visibilitychange'));
  if (!(await wait(() => (window.opsRefreshes || 0) > before))) {
    return 'FAIL no-refresh; before=' + before + ' now=' + (window.opsRefreshes || 0);
  }
  // 2s 内重复可见事件应被合并；force 时仍可刷新
  const afterFirst = window.opsRefreshes || 0;
  document.dispatchEvent(new Event('visibilitychange'));
  await sleep(300);
  if ((window.opsRefreshes || 0) !== afterFirst) return 'FAIL not-throttled';
  if (!window.refreshOps(true)) return 'FAIL force-refresh';
  if (!(await wait(() => (window.opsRefreshes || 0) > afterFirst))) return 'FAIL force-count';
  const updatedText = () => (document.getElementById('ops-updated')?.textContent || '');
  if (!(await wait(() => updatedText().includes('运维数据刷新:')))) return 'FAIL no-updated';
  const firstStamp = updatedText();
  await sleep(1100);
  window.refreshOps(true);
  if (!(await wait(() => updatedText() !== firstStamp))) return 'FAIL updated-not-changed';
  return 'step-web-visibility-refresh';
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$web_visibility_script" "" \
  "!!document.getElementById('endpoints-info')" >"$tmp/web-vis.out" 2>"$tmp/web-vis.err" \
  || { echo "Web 可见性刷新失败"; tail -8 "$tmp/web-vis.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/web-vis.out" | tail -1

wasm_visibility_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 100) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(100); }
    return false;
  };
  if (!(await wait(() => window.s7_endpoints_text && window.s7_endpoints_text().includes('监听:')))) {
    return 'FAIL not-ready';
  }
  const before = window.opsRefreshes || 0;
  document.dispatchEvent(new Event('visibilitychange'));
  if (!(await wait(() => (window.opsRefreshes || 0) > before))) {
    return 'FAIL no-refresh; before=' + before + ' now=' + (window.opsRefreshes || 0);
  }
  const afterFirst = window.opsRefreshes || 0;
  document.dispatchEvent(new Event('visibilitychange'));
  await sleep(300);
  if ((window.opsRefreshes || 0) !== afterFirst) return 'FAIL not-throttled';
  if (!window.refreshOps(true)) return 'FAIL force-refresh';
  if (!(await wait(() => (window.opsRefreshes || 0) > afterFirst))) return 'FAIL force-count';
  const updatedText = () => (document.getElementById('ops-updated')?.textContent || '');
  if (!(await wait(() => updatedText().includes('运维数据刷新:')))) return 'FAIL no-updated';
  const firstStamp = updatedText();
  await sleep(1100);
  window.refreshOps(true);
  if (!(await wait(() => updatedText() !== firstStamp))) return 'FAIL updated-not-changed';
  return 'step-wasm-visibility-refresh';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_visibility_script" "" "!!window.s7_endpoints_text" >"$tmp/wasm-vis.out" 2>"$tmp/wasm-vis.err" \
  || { echo "WASM 可见性刷新失败"; tail -8 "$tmp/wasm-vis.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/wasm-vis.out" | tail -1

# 协议不匹配横幅：一致时保持隐藏（Web 期望值来自 daemon 注入，WASM 来自编译常量）
proto_banner_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 100 && !(document.getElementById('proto-warning')); i++) await sleep(200);
  await sleep(400);
  const banner = document.getElementById('proto-warning');
  const expected = (typeof EXPECTED_PROTO === 'number') ? EXPECTED_PROTO : -1;
  if (expected !== ${cli_proto}) return 'FAIL expected=' + expected;
  return (!banner || banner.style.display === 'none') ? 'ok' : 'FAIL visible';
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$proto_banner_script" "" \
  "!!document.getElementById('proto-warning')" >"$tmp/web-proto.out" 2>"$tmp/web-proto.err" \
  || { echo "Web 协议横幅检查失败"; tail -8 "$tmp/web-proto.err"; exit 1; }
web_proto=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/web-proto.out" | sed 's/.*result="//;s/"$//')
[ "$web_proto" = "ok" ] || { echo "Web 协议横幅异常: ${web_proto}"; exit 1; }

wasm_proto_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  for (let i = 0; i < 100 && !(window.s7_proto_major && window.s7_proto_major() > 0); i++) await sleep(200);
  await sleep(400);
  const proto = window.s7_proto_major ? window.s7_proto_major() : 0;
  if (proto !== ${cli_proto}) return 'FAIL proto=' + proto;
  const banner = document.getElementById('proto-warning');
  return (!banner || banner.style.display === 'none') ? 'ok' : 'FAIL visible';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_proto_script" "" "!!window.s7_proto_major" >"$tmp/wasm-proto.out" 2>"$tmp/wasm-proto.err" \
  || { echo "WASM 协议横幅检查失败"; tail -8 "$tmp/wasm-proto.err"; exit 1; }
wasm_proto=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/wasm-proto.out" | sed 's/.*result="//;s/"$//')
[ "$wasm_proto" = "ok" ] || { echo "WASM 协议横幅异常: ${wasm_proto}"; exit 1; }

# 配置摘要：CLI config 的 effective 与 TUI/Web/WASM 显示一致
config_effective=$(cli --json config | python3 -c 'import json,sys; print(" ".join(json.load(sys.stdin)["effective"]))')
config_expected=${config_effective:-全部默认}
tr -d ' ' <"$tmp/tui-uptime.txt" | grep -q "配置:${config_expected}" || {
  echo "TUI 配置摘要不一致: $(tr -d ' ' <"$tmp/tui-uptime.txt" | grep -o '配置:[^│]*' | head -1)"; exit 1;
}
web_config_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const text = () => (document.getElementById('endpoints-info')?.textContent || '');
  for (let i = 0; i < 100 && !text().includes('配置:'); i++) await sleep(200);
  return text().includes('配置: ${config_expected}') ? 'ok' : 'FAIL ' + text();
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$web_config_script" "" \
  "!!document.getElementById('endpoints-info')" >"$tmp/web-config.out" 2>"$tmp/web-config.err" \
  || { echo "Web 配置摘要失败"; tail -8 "$tmp/web-config.err"; exit 1; }
web_config=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/web-config.out" | sed 's/.*result="//;s/"$//')
[ "$web_config" = "ok" ] || { echo "Web 配置摘要不一致: ${web_config}"; exit 1; }

wasm_config_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const text = () => (window.s7_config_text ? window.s7_config_text() : '');
  for (let i = 0; i < 100 && !text().includes('配置:'); i++) await sleep(200);
  return text().includes('配置: ${config_expected}') ? 'ok' : 'FAIL ' + text();
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_config_script" "" "!!window.s7_config_text" >"$tmp/wasm-config.out" 2>"$tmp/wasm-config.err" \
  || { echo "WASM 配置摘要失败"; tail -8 "$tmp/wasm-config.err"; exit 1; }
wasm_config=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/wasm-config.out" | sed 's/.*result="//;s/"$//')
[ "$wasm_config" = "ok" ] || { echo "WASM 配置摘要不一致: ${wasm_config}"; exit 1; }

# Web 加载耗时：连接与首屏渲染指标均为正数且在预算内
web_load_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 100) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(100); }
    return false;
  };
  if (!(await wait(() => typeof window.webConnectMs === 'number'))) return 'FAIL no-connect-ms';
  if (!(await wait(() => typeof window.webLoadMs === 'number' && window.webLoadMs > 0))) {
    return 'FAIL no-load-ms';
  }
  const text = document.getElementById('web-load')?.textContent || '';
  if (!text.includes('网页加载:')) return 'FAIL no-text; ' + text;
  if (window.webLoadMs > 5000) return 'FAIL too-slow ' + window.webLoadMs;
  return 'step-web-load-metrics|' + window.webLoadMs + '|' + window.webConnectMs;
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$web_load_script" "" \
  "!!document.getElementById('web-load')" >"$tmp/web-load.out" 2>"$tmp/web-load.err" \
  || { echo "Web 加载指标失败"; tail -8 "$tmp/web-load.err"; exit 1; }
web_load_result=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/web-load.out" | sed 's/.*result="//;s/"$//')
web_load_ms=${web_load_result##*|}
web_load_ms=${web_load_ms%%|*}
web_load_ms=${web_load_result#*|}
web_load_ms=${web_load_ms%%|*}
web_connect_ms=${web_load_result##*|}
case "$web_load_result" in
  step-web-load-metrics*) ;;
  *) echo "Web 加载指标异常: ${web_load_result}"; exit 1 ;;
esac

wasm_load_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 100) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(100); }
    return false;
  };
  if (!(await wait(() => typeof window.wasmLoadMs === 'number' && window.wasmLoadMs > 0))) {
    return 'FAIL no-wasm-load';
  }
  return 'step-wasm-load-metrics|' + window.wasmLoadMs + '|' + (window.wasmInstantiateMs ?? -1);
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_load_script" "" "!!window.s7_endpoints_text" >"$tmp/wasm-load.out" 2>"$tmp/wasm-load.err" \
  || { echo "WASM 加载指标失败"; tail -8 "$tmp/wasm-load.err"; exit 1; }
wasm_load_result=$(grep -o 'CDP-PASS script result="[^"]*"' "$tmp/wasm-load.out" | sed 's/.*result="//;s/"$//')
case "$wasm_load_result" in
  step-wasm-load-metrics*) ;;
  *) echo "WASM 加载指标异常: ${wasm_load_result}"; exit 1 ;;
esac
wasm_load_ms=${wasm_load_result#*|}
wasm_load_ms=${wasm_load_ms%%|*}
wasm_instantiate_ms=${wasm_load_result##*|}

# 加载指标趋势（SHELL_LATENCY_HISTORY 指向 JSONL 时追加并对比）
if [ -n "${SHELL_LATENCY_HISTORY:-}" ]; then
  mkdir -p "$(dirname "$SHELL_LATENCY_HISTORY")"
  entry=$(printf '{"ts_ms":%s,"web_load_ms":%s,"web_connect_ms":%s,"wasm_load_ms":%s,"wasm_instantiate_ms":%s}' \
    "$(perl -MTime::HiRes=time -e 'printf "%.0f", time*1000')" \
    "$web_load_ms" "$web_connect_ms" "$wasm_load_ms" "$wasm_instantiate_ms")
  if [ -s "$SHELL_LATENCY_HISTORY" ]; then
    prev=$(tail -1 "$SHELL_LATENCY_HISTORY")
    printf '%s\n' "$entry" >>"$SHELL_LATENCY_HISTORY"
    trend_status=0
    trend_out=$(python3 - "$prev" "$entry" <<'PY'
import json, os, sys
prev, cur = json.loads(sys.argv[1]), json.loads(sys.argv[2])
fields = ["web_load_ms", "web_connect_ms", "wasm_load_ms", "wasm_instantiate_ms"]
print("shell 加载趋势（上次→本次）: " + " ".join(f"{f}={prev.get(f, 0)}→{cur.get(f, 0)}" for f in fields))
limit = float(os.environ.get("SHELL_MAX_REGRESSION", "3.0"))
floor_ms = float(os.environ.get("SHELL_REGRESSION_FLOOR_MS", "10"))
min_delta_ms = float(os.environ.get("SHELL_REGRESSION_MIN_DELTA_MS", "40"))
regressions = []
for field in fields:
    before, after = prev.get(field, 0), cur.get(field, 0)
    if before >= floor_ms and (after - before) >= min_delta_ms and after > before * limit:
        regressions.append(f"{field} {before}→{after} (x{after / before:.1f})")
if regressions:
    print("WARN shell 加载明显变慢（阈值 x" + str(limit) + "）: " + "; ".join(regressions))
    if os.environ.get("SHELL_STRICT") == "1":
        sys.exit(3)
PY
    ) || trend_status=$?
    printf '%s\n' "$trend_out"
    if [ "$trend_status" -eq 3 ]; then
      echo "FAIL shell 加载退化超过 SHELL_MAX_REGRESSION（SHELL_STRICT=1）"
      exit 1
    fi
  else
    printf '%s\n' "$entry" >>"$SHELL_LATENCY_HISTORY"
    echo "shell 加载趋势: 首次记录写入 $SHELL_LATENCY_HISTORY"
  fi
fi

# TUI 配置明细：--sync-config 快照应含 value/default/valid 表格
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --sync --wait-ms 200 --sync-config \
  >"$tmp/tui-config.txt" 2>&1 || true
tui_config=$(tr -d ' ' <"$tmp/tui-config.txt")
echo "$tui_config" | grep -q "CHORUS_STORAGE_KEEPvalue=" \
  || { echo "TUI 配置明细缺少 CHORUS_STORAGE_KEEP"; head -12 "$tmp/tui-config.txt"; exit 1; }
echo "$tui_config" | grep -q "default=20valid=true" \
  || { echo "TUI 配置明细缺少 default/valid"; exit 1; }
echo "$tui_config" | grep -q "restart=true" \
  || { echo "TUI 配置明细缺少 restart 标注"; exit 1; }

# 配置明细：点击按钮展开完整表格（value/default/valid），再次点击收起
web_detail_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 100) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(100); }
    return false;
  };
  if (!(await wait(() => window.configSummary))) return 'FAIL no-config';
  const toggle = document.getElementById('config-detail-toggle');
  if (!toggle) return 'FAIL no-toggle';
  toggle.click();
  if (!(await wait(() => document.getElementById('config-detail').style.display !== 'none'))) {
    return 'FAIL hidden';
  }
  const text = document.getElementById('config-detail').textContent || '';
  if (!text.includes('CHORUS_STORAGE_KEEP') || !text.includes('default=20') ||
      !text.includes('restart=true')) {
    return 'FAIL detail; ' + text;
  }
  toggle.click();
  await sleep(100);
  if (document.getElementById('config-detail').style.display !== 'none') return 'FAIL not-hidden';
  return 'step-web-config-detail';
})()"
node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$web_detail_script" "" \
  "!!document.getElementById('config-detail-toggle')" >"$tmp/web-detail.out" 2>"$tmp/web-detail.err" \
  || { echo "Web 配置明细失败"; tail -8 "$tmp/web-detail.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/web-detail.out" | tail -1

wasm_detail_script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 100) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(100); }
    return false;
  };
  if (!(await wait(() => window.s7_config_json && window.s7_config_json().length > 0))) return 'FAIL no-config';
  const toggle = document.getElementById('config-detail-toggle');
  if (!toggle) return 'FAIL no-toggle';
  toggle.click();
  if (!(await wait(() => document.getElementById('config-detail').style.display !== 'none'))) return 'FAIL hidden';
  const text = document.getElementById('config-detail').textContent || '';
  if (!text.includes('CHORUS_STORAGE_KEEP') || !text.includes('default=20') ||
      !text.includes('restart=true')) return 'FAIL detail; ' + text;
  return 'step-wasm-config-detail';
})()"
node scripts/cdp-drive.mjs script \
  "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
  "$wasm_detail_script" "" "!!window.s7_config_json" >"$tmp/wasm-detail.out" 2>"$tmp/wasm-detail.err" \
  || { echo "WASM 配置明细失败"; tail -8 "$tmp/wasm-detail.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/wasm-detail.out" | tail -1

echo "e2e-cross-shell-ops OK: config-detail ${config_expected} 端点=${socket_path} sessions=${cli_sessions} fails=${cli_fails} uptime=${cli_secs}s daemon=${cli_version}/proto${cli_proto} diagnostics=${cli_shape} 在 CLI/TUI/Web/WASM 一致"
