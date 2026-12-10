#!/usr/bin/env bash
# Web 壳断线重连：daemon 重启后页面自动重连、显示 interrupted、点击恢复并继续输入。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[ -x "$CHROME" ] || { echo "e2e-web-reconnect SKIP（未安装 Chrome）"; exit 0; }
command -v node >/dev/null 2>&1 || { echo "e2e-web-reconnect SKIP（未安装 node）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-web-reconnect.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" "${cdp_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

# 首次用 :0 随机端口并记录；重启复用同样端口（页面注入的 WS_URL 才能重连）
HTTP_BIND=127.0.0.1:0
WS_BIND=127.0.0.1:0
start_daemon() {
  ./target/debug/chorus-daemon --socket "$tmp/d.sock" --http "$HTTP_BIND" --ws "$WS_BIND" \
    --token web-token --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
  daemon_pid=$!
  echo "$daemon_pid" >"$tmp/pid"
  for _ in $(seq 1 60); do grep -q "READY http://" "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
  http_addr=$(sed -n 's/^READY http:\/\///p' "$tmp/daemon.log" | head -1 | tr -d '/')
  ws_addr=$(sed -n 's/^READY ws:\/\///p' "$tmp/daemon.log" | head -1)
  [ -n "$http_addr" ] && [ -n "$ws_addr" ] || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }
  HTTP_BIND=$http_addr
  WS_BIND=$ws_addr
}

start_daemon
session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'connected\n'; while read line; do printf 'echo:%s\n' \"\$line\"; done" \
  --agent web-reconnect --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }

read -r -d '' script <<'JS' || true
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 300) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(200); }
    return false;
  };
  const sessions = () => (document.getElementById("sessions")?.textContent || "");
  const output = () => (document.getElementById("output")?.textContent || "");
  const evidence = [];
  if (!(await wait(() => sessions().includes("web-reconnect")))) return "FAIL initial";
  if (!(await wait(() => output().includes("connected")))) return "FAIL initial-output";

  // 等待 daemon 重启后页面重连（外部脚本负责杀/起）：出现 interrupted 行
  if (!(await wait(() => sessions().includes("interrupted"), 300))) {
    return "FAIL no-reconnect; " + sessions();
  }
  evidence.push("step-reconnected");

  const interrupted = Array.from(document.querySelectorAll("#sessions .session"))
    .find((el) => el.textContent.includes("interrupted"));
  if (!interrupted) return "FAIL no-interrupted-row";
  interrupted.click();
  if (!(await wait(() => sessions().includes("running"), 200))) {
    return "FAIL no-resume; " + sessions();
  }
  evidence.push("step-resumed");

  const running = Array.from(document.querySelectorAll("#sessions .session"))
    .find((el) => el.textContent.includes("running") && el.textContent.includes("web-reconnect"));
  if (!running) return "FAIL no-running-row";
  running.click();
  if (!(await wait(() => output().includes("connected")))) return "FAIL no-output";

  document.getElementById("input").value = "hi-web";
  document.getElementById("send").click();
  if (!(await wait(() => output().includes("echo:hi-web")))) {
    return "FAIL no-echo; " + output().slice(-120);
  }
  evidence.push("step-echo");
  return evidence.join(",");
})()
JS

node scripts/cdp-drive.mjs script "http://${http_addr}/?token=web-token&session=${session}" "$script" \
  "step-reconnected|step-resumed|step-echo" \
  "(document.getElementById('sessions')?.textContent || '').includes('web-reconnect')" \
  >"$tmp/cdp.out" 2>"$tmp/cdp.err" &
cdp_pid=$!

# 页面加载后杀 daemon，保持断开一段时间让页面感知，再重启
sleep 6
kill -9 "$(cat "$tmp/pid")" 2>/dev/null || true
sleep 2.5
: >"$tmp/daemon.log"
start_daemon

wait "$cdp_pid" 2>/dev/null || { echo "Web 重连场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1

echo "e2e-web-reconnect OK: daemon 重启后 Web 自动重连、显示 interrupted、点击恢复并继续输入"
