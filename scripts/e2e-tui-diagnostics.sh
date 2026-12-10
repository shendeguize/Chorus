#!/usr/bin/env bash
# TUI 一键诊断包：按 x 导出 chorus-diagnostics-*.json，内容包含 doctor/storage/event_tails。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

[ "$(uname)" = "Darwin" ] || { echo "e2e-tui-diagnostics SKIP（需要 script 伪终端）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-tui-diag.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 80); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

$CLI --socket "$tmp/d.sock" create --program sh --arg -c --arg "printf 'tui-diag\n'; sleep 30" \
  --agent tui-diag --workspace /tmp >/dev/null
sleep 0.4

workdir="$tmp/work"
mkdir -p "$workdir"
# 用 script 提供伪终端；按 x 后短暂停顿再退出，确保写盘完成
( cd "$workdir" && (printf 'x'; sleep 1.2; printf 'q') | script -q /dev/null sh -c \
    "stty rows 30 cols 110; exec $repo/target/debug/chorus-tui --socket $tmp/d.sock" \
    >/dev/null 2>&1 ) || true

diag=$(ls "$workdir"/chorus-diagnostics-*.json 2>/dev/null | head -1)
[ -n "$diag" ] || { echo "未生成诊断包文件"; ls -la "$workdir"; exit 1; }

python3 - "$diag" "$tmp/d.sock" <<'PY'
import json, sys

path, socket_path = sys.argv[1], sys.argv[2]
data = json.load(open(path, encoding="utf-8"))
for key in ["doctor", "storage", "session_summaries", "event_tails", "audit", "endpoints"]:
    assert key in data, f"诊断包缺少 {key}"
assert data["endpoints"]["socket"] == socket_path, "诊断包 socket 路径不一致"
assert data["doctor"]["checks"], "诊断包 doctor 为空"
kinds = {event["kind"] for tail in data["event_tails"] for event in tail["events"]}
assert "SessionCreated" in kinds, f"事件尾部缺少 SessionCreated: {kinds}"
print(f"tui-diag-ok: {len(data['doctor']['checks'])} checks, {len(data['event_tails'])} tails")
PY

echo "e2e-tui-diagnostics OK: TUI 按 x 导出诊断包，内容完整"
