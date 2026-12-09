#!/usr/bin/env bash
# Web 壳：daemon 重启后会话显示 interrupted，点击即恢复并订阅新会话。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-web-resume SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-web-resume SKIP（未安装 node）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-web-resume.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

start_daemon() {
  ./target/debug/chorus-daemon --socket "$tmp/d.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
    --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
  daemon_pid=$!
  for _ in $(seq 1 60); do grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
  http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
  [ -n "$http_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }
}

start_daemon
old_id=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'started\n'; while read line; do printf 'echo:%s\n' \"\$line\"; done" \
  --agent web-resume --workspace /tmp)
[ -n "$old_id" ] || { echo "创建会话失败"; exit 1; }

kill -9 "$daemon_pid" 2>/dev/null || true
wait "$daemon_pid" 2>/dev/null || true
sleep 0.3
start_daemon

script='(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 150) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const sessionsText = () => (document.getElementById("sessions")?.textContent || "");
  if (!(await wait(() => sessionsText().includes("interrupted")))) {
    return "FAIL no-interrupted; " + sessionsText();
  }
  const row = Array.from(document.querySelectorAll("#sessions .session"))
    .find((el) => el.textContent.includes("interrupted"));
  if (!row) return "FAIL no-row";
  row.click();
  if (!(await wait(() => (document.getElementById("sessions")?.textContent || "").includes("running")))) {
    return "FAIL no-resume; " + sessionsText();
  }
  return "step-interrupted-visible,step-resume-click";
})()'

node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token" "$script" \
  "step-interrupted-visible|step-resume-click" \
  "(document.getElementById('sessions')?.textContent || '').includes('interrupted')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" || { echo "Web resume 场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

running=$($CLI --socket "$tmp/d.sock" list | awk -F'\t' '$4 == "running" {print $1; exit}')
[ -n "$running" ] && [ "$running" != "$old_id" ] || { echo "未产生恢复会话"; exit 1; }
echo "e2e-web-resume OK: Web 显示 interrupted 并点击恢复（${old_id} → ${running}）"
