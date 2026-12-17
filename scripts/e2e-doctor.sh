#!/usr/bin/env bash
# doctor 自检：正常环境无 fail；数据目录不可写时 fail 且退出码非 0；配置异常给出 warn。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-doctor.XXXXXX)"
chmod 700 "$tmp"
cleanup() {
  { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true
  chmod -R u+rwx "$tmp" 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)

cli() { $CLI --socket "$tmp/d.sock" "$@"; }

# 正常：无 fail，退出码 0
out=$(cli doctor)
printf '%s\n' "$out" | grep -q "\[ok\] data_dir_writable" || { echo "目录检查缺失: $out"; exit 1; }
printf '%s\n' "$out" | grep -q "\[ok\] storage" || { echo "存储检查缺失: $out"; exit 1; }
# human_bytes（v0.9.101 统一字节格式化）会按量级输出 B/KiB/MiB/GiB，
# 旧断言写死 "MiB" —— 大盘上变成 "216.9 GiB" 就匹配不到（该 E2E 自 v0.9.101 起就坏了）。
printf '%s\n' "$out" | grep -qE "\[ok\] disk_space: free=[0-9.]+ (B|KiB|MiB|GiB|TiB)" \
  || { echo "磁盘空间检查缺失: $out"; exit 1; }
printf '%s\n' "$out" | grep -q "\[ok\] vault" || { echo "保险库检查缺失: $out"; exit 1; }
cli doctor >/dev/null || { echo "正常环境 doctor 不应失败"; exit 1; }
printf '%s\n' "$out" | grep -q "ipc_rtt" || { echo "缺少 IPC 延迟检查: $out"; exit 1; }
printf '%s\n' "$out" | grep -q "\[ok\] proto_match: client=1 daemon=1" \
  || { echo "缺少协议兼容检查: $out"; exit 1; }
rtt=$(printf '%s\n' "$out" | sed -n 's/.*ipc_rtt: avg=\([0-9]*\)ms.*/\1/p')
[ -n "$rtt" ] && [ "$rtt" -lt 100 ] || { echo "IPC 延迟异常: $out"; exit 1; }

# JSON 可解析
cli --json doctor | grep -q '"checks"' || { echo "doctor --json 缺少 checks"; exit 1; }

# 数据目录不可写 → fail + 非零退出
chmod 500 "$tmp/data"
if cli doctor >"$tmp/fail.out" 2>"$tmp/fail.err"; then
  echo "数据目录不可写时 doctor 应失败"; cat "$tmp/fail.out"; exit 1
fi
grep -q "\[fail\] data_dir_writable" "$tmp/fail.out" || { echo "未报告目录不可写"; cat "$tmp/fail.out"; exit 1; }
chmod 700 "$tmp/data"

# 配置非法 → warn（不失败）
CHORUS_AUDIT_MAX_BYTES=abc ./target/debug/chorus-daemon --socket "$tmp/d2.sock" --data-dir "$tmp/data2" >"$tmp/daemon2.log" 2>&1 &
daemon2=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon2.log" 2>/dev/null && break; sleep 0.1; done
warn=$($CLI --socket "$tmp/d2.sock" doctor)
printf '%s\n' "$warn" | grep -q "\[warn\] audit_limit" || { echo "非法审计上限应 warn: $warn"; exit 1; }
kill "$daemon2" 2>/dev/null || true

# info 透出监听端点 + TUI/Web 展示
cli --json info | grep -q '"endpoints"' || { echo "info 缺少 endpoints"; exit 1; }
cli --json info | grep -q '"uptime_ms"' || { echo "info 缺少 uptime_ms"; exit 1; }
cli --json info | grep -q '"started_ms"' || { echo "info 缺少 started_ms"; exit 1; }
cli --json info | grep -q "$tmp/d.sock" || { echo "endpoints 缺少 socket 路径"; exit 1; }
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --sync --wait-ms 200 >"$tmp/tui-sync.txt" 2>&1 || true
tr -d ' ' <"$tmp/tui-sync.txt" | grep -q "监听:socket=" || { echo "TUI 未显示监听端点"; head -10 "$tmp/tui-sync.txt"; exit 1; }
tr -d ' ' <"$tmp/tui-sync.txt" | grep -q "运行:" || { echo "TUI 未显示运行时长"; head -10 "$tmp/tui-sync.txt"; exit 1; }

# 监听端点与 socket 权限
printf '%s\n' "$out" | grep -q "\[ok\] server" || { echo "缺少 server 检查: $out"; exit 1; }
printf '%s\n' "$out" | grep -q "$tmp/d.sock" || { echo "server 检查未包含 socket 路径: $out"; exit 1; }
chmod 644 "$tmp/d.sock"
perm_out=$(cli doctor)
printf '%s\n' "$perm_out" | grep -q "\[warn\] server" || { echo "socket 权限非 0600 应 warn: $perm_out"; exit 1; }
chmod 600 "$tmp/d.sock"

# 诊断包：聚合 doctor/info/storage/sessions/audit/事件尾部，写入文件
cli create --program sh --arg -c --arg "printf 'diag-session\n'; sleep 0.3" --agent diag-session --workspace /tmp >/dev/null
sleep 0.6
cli diagnostics --to "$tmp/diag.json" >/dev/null
python3 - "$tmp/diag.json" "$tmp/d.sock" <<'PY'
import json, sys

path, socket_path = sys.argv[1], sys.argv[2]
data = json.load(open(path, encoding="utf-8"))
for key in ["doctor", "storage", "session_summaries", "audit", "config", "event_tails", "endpoints", "version", "proto", "generated_ms"]:
    assert key in data, f"诊断包缺少 {key}"
assert data["endpoints"]["socket"] == socket_path, "诊断包 socket 路径不一致"
assert isinstance(data["doctor"]["checks"], list) and data["doctor"]["checks"], "诊断包缺少 doctor 检查项"
assert any(c["name"] == "session_logs" for c in data["doctor"]["checks"]), "诊断包缺少 session_logs"
assert isinstance(data["audit"].get("entries"), list), "诊断包缺少审计条目"
assert data["version"] and data["proto"] >= 1, "诊断包版本信息异常"
tails = data["event_tails"]
config = data["config"]
assert isinstance(config["entries"], list) and config["entries"], "诊断包应包含配置项"
names = {entry["name"] for entry in config["entries"]}
for expected_name in [
    "CHORUS_SESSION_RETENTION",
    "CHORUS_AUDIT_MAX_BYTES",
    "CHORUS_STORAGE_MAX_BYTES",
    "CHORUS_STORAGE_KEEP",
    "CHORUS_STORAGE_INTERVAL_MS",
    "CHORUS_NET_SYNC_INTERVAL_MS",
    "CHORUS_DISK_MIN_FREE_MB",
]:
    assert expected_name in names, f"配置快照缺少 {expected_name}"
assert all("default" in entry and "valid" in entry for entry in config["entries"]), "配置项缺少默认值/合法性"
assert all(entry.get("restart_required") is True for entry in config["entries"]), "配置项应标注需重启生效"
assert isinstance(tails, list) and tails, "诊断包应包含 event_tails"
tail = tails[0]
assert tail["session"] and tail["last_seq"] >= 1, "event_tails 条目缺少会话/序号"
kinds = [event["kind"] for event in tail["events"]]
assert "SessionCreated" in kinds and "AgentSpawned" in kinds, f"事件尾部缺少关键事件: {kinds}"
print(f"diagnostics-ok: keys={sorted(data.keys())}, checks={len(data['doctor']['checks'])}, audit={len(data['audit']['entries'])}, config={len(config['entries'])}, tails={len(tails)}")
PY

# Web/WASM 诊断包展示
if [ -x "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" ] && command -v node >/dev/null 2>&1; then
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
    if (!(await wait(() => (window.diagnosticsJson || '').includes('\"doctor\"')))) return 'FAIL web-diag';
    const parsed = JSON.parse(window.diagnosticsJson);
    if (!parsed.doctor || !parsed.storage || !parsed.endpoints) return 'FAIL web-diag-keys';
    const status = document.getElementById('diag-status')?.textContent || '';
    if (!status.includes('诊断包已生成')) return 'FAIL web-diag-status; ' + status;
    return 'step-web-diagnostics';
  })()"
  node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$web_diag_script" \
    "step-web-diagnostics" \
    "!!document.getElementById('diag-download')" \
    >"$tmp/cdp-diag.out" 2>"$tmp/cdp-diag.err" || { echo "Web 诊断包失败"; tail -8 "$tmp/cdp-diag.err"; exit 1; }
  grep -o "CDP-PASS.*" "$tmp/cdp-diag.out" | tail -1

  wasm_diag_script="(async () => {
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    const wait = async (fn, limit = 150) => {
      for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
      return false;
    };
    const text = () => (window.s7_diagnostics_text ? window.s7_diagnostics_text() : '');
    if (!(await wait(() => text().includes('\"doctor\"')))) return 'FAIL wasm-diag; ' + text().slice(0, 80);
    if (!(await wait(() => text().includes('\"storage\"')))) return 'FAIL wasm-diag-storage';
    return 'step-wasm-diagnostics';
  })()"
  node scripts/cdp-drive.mjs script \
    "http://${http_addr}/static/index.html?ws=ws://${ws_addr}&token=web-token" \
    "$wasm_diag_script" "step-wasm-diagnostics" "!!window.s7_diagnostics_text" \
    >"$tmp/cdp-diag-wasm.out" 2>"$tmp/cdp-diag-wasm.err" || { echo "WASM 诊断包失败"; tail -8 "$tmp/cdp-diag-wasm.err"; exit 1; }
  grep -o "CDP-PASS.*" "$tmp/cdp-diag-wasm.out" | tail -1
fi

# 会话日志健康：损坏帧应告警，移除后恢复 ok
printf '%s\n' "$out" | grep -q "\[ok\] session_logs" || { echo "缺少 session_logs ok 检查: $out"; exit 1; }
# 配置检查：默认 ok；非法/越界配置 warn
printf '%s\n' "$out" | grep -q "\[ok\] config" || { echo "缺少 config ok 检查: $out"; exit 1; }
CHORUS_SESSION_RETENTION=abc CHORUS_STORAGE_INTERVAL_MS=10 \
  ./target/debug/chorus-daemon --socket "$tmp/d3.sock" --data-dir "$tmp/data3" >"$tmp/daemon3.log" 2>&1 &
daemon3=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon3.log" 2>/dev/null && break; sleep 0.1; done
bad_cfg=$($CLI --socket "$tmp/d3.sock" doctor)
printf '%s\n' "$bad_cfg" | grep -q "\[warn\] config.*非法配置" \
  || { echo "非法配置未告警: $bad_cfg"; kill "$daemon3" 2>/dev/null || true; exit 1; }
kill "$daemon3" 2>/dev/null || true
wait "$daemon3" 2>/dev/null || true

# config 命令：文本与 JSON 都能取到配置快照
cfg_text=$(cli config)
printf '%s\n' "$cfg_text" | grep -q "配置: 全部使用默认值" || { echo "config 命令默认值输出异常: $cfg_text"; exit 1; }
cfg_json=$(cli --json config)
printf '%s' "$cfg_json" | python3 -c '
import json, sys
d = json.load(sys.stdin)
assert len(d["entries"]) == 7, d["entries"]
assert any(entry["name"] == "CHORUS_DISK_MIN_FREE_MB" for entry in d["entries"])
assert all("default" in entry for entry in d["entries"])
' || { echo "config JSON 结构异常: $cfg_json"; exit 1; }

# 合法配置透出（含新增的磁盘水位阈值）
CHORUS_DISK_MIN_FREE_MB=512 \
  ./target/debug/chorus-daemon --socket "$tmp/d4.sock" --data-dir "$tmp/data4" >"$tmp/daemon4.log" 2>&1 &
daemon4=$!
for _ in $(seq 1 80); do grep -q READY "$tmp/daemon4.log" 2>/dev/null && break; sleep 0.1; done
good_cfg=$($CLI --socket "$tmp/d4.sock" doctor)
printf '%s\n' "$good_cfg" | grep -q "\[ok\] config: 已设置: CHORUS_DISK_MIN_FREE_MB=512" \
  || { echo "合法配置未透出: $good_cfg"; kill "$daemon4" 2>/dev/null || true; exit 1; }
kill "$daemon4" 2>/dev/null || true
wait "$daemon4" 2>/dev/null || true

printf 'garbage-not-a-frame' > "$tmp/data/s0000000000000000a.log"
corrupt_out=$(cli doctor)
printf '%s\n' "$corrupt_out" | grep -q "\[warn\] session_logs.*corrupt=1" \
  || { echo "损坏日志未告警: $corrupt_out"; exit 1; }
rm -f "$tmp/data/s0000000000000000a.log"
cli doctor | grep -q "\[ok\] session_logs" || { echo "移除损坏日志后未恢复 ok"; exit 1; }

# 信任根检查项
printf '%s\n' "$out" | grep -q "plugin_trust" || { echo "缺少 plugin_trust 检查: $out"; exit 1; }
# **干净环境（无插件）不应报 warn**：v0.9.170 前 fresh doctor 必然有 2 条 warn
# （plugins / plugin_trust），新用户以为环境坏了。现在无插件的 trust 行是 ok。
printf '%s\n' "$out" | grep -qE "\[ok\] plugin_trust: 未安装插件，无需签名信任根" \
  || { echo "无插件时 plugin_trust 应 ok 并说明无需信任根: $out"; exit 1; }
if printf '%s\n' "$out" | grep -q "\[warn\] plugin_trust"; then
  echo "无插件时不应 warn: $out"; exit 1
fi
# 无插件时 plugins 也应是 ok（可选能力）
printf '%s\n' "$out" | grep -qE "\[ok\] plugins: 未安装插件（可选）" \
  || { echo "无插件时 plugins 应 ok: $out"; exit 1; }

# 装了插件但没配信任根 → 仍必须 warn（别把真告警一起放掉）
mkdir -p "$tmp/data/plugins/probe.net"
cat >"$tmp/data/plugins/probe.net/manifest.json" <<'JSON'
{"id":"probe.net","name":"Probe","version":"0.1.0","kind":"wasm","capabilities":[]}
JSON
printf '(module (func (export "run") (result i32) (i32.const 0)))\n' >"$tmp/data/plugins/probe.net/plugin.wasm"
wait_for_plugins=$($CLI --socket "$tmp/d.sock" doctor 2>/dev/null | grep -c "未安装插件")
# 新插件要 daemon 重启后才加载（dir 扫描在启动时）
kill "$daemon_pid" 2>/dev/null || true
wait "$daemon_pid" 2>/dev/null || true
./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --static-dir crates/chorus-wasm/www --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
# 重启后端口变了（--http/--ws 用 :0）→ 后面 Web/WASM 的 CDP 用的是这两个变量
http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
with_plugin=$($CLI --socket "$tmp/d.sock" doctor)
printf '%s\n' "$with_plugin" | grep -q "\[warn\] plugin_trust" \
  || { echo "装了插件但没信任根应 warn: $with_plugin"; exit 1; }
printf '%s\n' "$with_plugin" | grep -q "\[ok\] plugins" \
  || { echo "装了插件时 plugins 应为 ok（audit_entries>0）: $with_plugin"; exit 1; }
rm -rf "$tmp/data/plugins/probe.net"

# TUI 同步面板显示自检摘要
./target/debug/chorus-tui --socket "$tmp/d.sock" --snapshot --sync --wait-ms 200 >"$tmp/tui.txt" 2>&1 || true
tr -d ' ' <"$tmp/tui.txt" | grep -q "自检:fail=0" || { echo "TUI 未显示自检摘要"; head -10 "$tmp/tui.txt"; exit 1; }

# Web 自检展示
if [ -x "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" ] && command -v node >/dev/null 2>&1; then
  script="(async () => {
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    const wait = async (fn, limit = 150) => {
      for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
      return false;
    };
    const rows = () => (document.getElementById('doctor-list')?.textContent || '');
    for (let i = 0; i < 100 && !rows().includes('data_dir_writable'); i++) {
      document.getElementById('doctor-refresh').click();
      await sleep(200);
    }
    if (!rows().includes('data_dir_writable')) return 'FAIL no-doctor; ' + rows();
    if (!(await wait(() => rows().includes('plugin_trust')))) return 'FAIL no-trust; ' + rows();
    const endpoints = () => (document.getElementById('endpoints-info')?.textContent || '');
    if (!(await wait(() => endpoints().includes('监听:') && endpoints().includes('socket=')))) {
      return 'FAIL no-endpoints; ' + endpoints();
    }
    if (!(await wait(() => endpoints().includes('运行:')))) return 'FAIL no-uptime; ' + endpoints();
    return 'step-web-doctor';
  })()"
  node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$script" \
    "step-web-doctor" "!!document.getElementById('doctor-list')" \
    >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "Web doctor 展示失败"; tail -8 "$tmp/cdp.err"; exit 1; }
  grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1
fi

# 日志压缩后仍可回收：高强度输出的会话不能永远占着磁盘
pr_dir="$tmp/prune"; mkdir -p "$pr_dir"
./target/debug/chorus-daemon --socket "$pr_dir/d.sock" --data-dir "$pr_dir/data" >"$pr_dir/d.log" 2>&1 &
pr_pid=$!
for _ in $(seq 1 100); do grep -q READY "$pr_dir/d.log" 2>/dev/null && break; sleep 0.1; done
for n in 1 2 3; do
  ./target/debug/chorus-cli --socket "$pr_dir/d.sock" create --program sh --arg -c \
    --arg "i=0; while [ \$i -lt 60000 ]; do echo payload \$i s$n padding padding; i=\$((i+1)); done" \
    --agent pr$n --workspace /tmp >/dev/null
done
sleep 16
pr_out=$($CLI --socket "$pr_dir/d.sock" prune --keep 1 2>&1)
kill "$pr_pid" 2>/dev/null || true
removed=$(printf '%s' "$pr_out" | sed -n 's/.*removed=\([0-9]*\).*/\1/p' || true)
if [ -z "$removed" ] || [ "$removed" -lt 1 ]; then
  echo "日志压缩后 prune 未能回收会话：$pr_out"
  exit 1
fi
echo "prune-after-compaction-ok: 压缩后仍能回收（removed=${removed}）"

# 重启恢复：已正常退出的会话不能被误标为 interrupted，且 --all 能看到它
rc_dir="$tmp/restart"; mkdir -p "$rc_dir"
./target/debug/chorus-daemon --socket "$rc_dir/d.sock" --data-dir "$rc_dir/data" >"$rc_dir/d1.log" 2>&1 &
rc_pid=$!
for _ in $(seq 1 100); do grep -q READY "$rc_dir/d1.log" 2>/dev/null && break; sleep 0.1; done
rc_done=$(./target/debug/chorus-cli --socket "$rc_dir/d.sock" create --program sh --arg -c \
  --arg "i=0; while [ \$i -lt 80000 ]; do echo bulk \$i; i=\$((i+1)); done" --agent rc --workspace /tmp)
sleep 12
rc_before=$(./target/debug/chorus-cli --socket "$rc_dir/d.sock" list | grep "$rc_done" | awk -F'\t' '{print $4}')
kill -9 "$rc_pid" 2>/dev/null; sleep 1
./target/debug/chorus-daemon --socket "$rc_dir/d.sock" --data-dir "$rc_dir/data" >"$rc_dir/d2.log" 2>&1 &
rc_pid2=$!
for _ in $(seq 1 100); do grep -q READY "$rc_dir/d2.log" 2>/dev/null && break; sleep 0.1; done
rc_after=$(./target/debug/chorus-cli --socket "$rc_dir/d.sock" list --all | grep "$rc_done" | awk -F'\t' '{print $4}')
kill "$rc_pid2" 2>/dev/null || true
if [ "$rc_before" != "exit=0" ]; then
  echo "重启前状态异常：$rc_before"; exit 1
fi
if [ "$rc_after" != "exit=0" ]; then
  echo "重启后已退出会话被误标（应为 exit=0，实际 ${rc_after}）"; exit 1
fi
echo "restart-recovery-ok: 重启后已退出会话保持 exit=0 且 --all 可见"

echo "e2e-doctor OK: 正常无 fail、目录不可写 fail、非法配置 warn、配置漂移检查、磁盘空间检查、socket 权限 warn、日志损坏告警、诊断包在 CLI/Web/WASM 完整、端点/自检在 TUI/Web 可见、协议兼容、IPC 延迟 ${rtt}ms"
