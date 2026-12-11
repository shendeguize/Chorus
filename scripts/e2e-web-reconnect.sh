#!/usr/bin/env bash
# Web 断线重连：daemon 重启后页面显示断开/已重连提示，并恢复会话列表与订阅。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli
tmp="$(mktemp -d /tmp/chorus-e2e-web-reconnect.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

# 固定端口：daemon 重启后页面才能用同一地址重连
read -r port ws_port <<<"$(python3 - <<'PY'
import socket
ports = []
for _ in range(2):
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    ports.append(sock.getsockname()[1])
    sock.close()
print(ports[0], ports[1])
PY
)"

start_daemon() {
  local label="$1"
  ./target/debug/chorus-daemon --socket "$tmp/d.sock" --http "127.0.0.1:$port" --ws "127.0.0.1:$ws_port" \
    --token web-token --data-dir "$tmp/data" >"$tmp/daemon-$label.log" 2>&1 &
  daemon_pid=$!
  for _ in $(seq 1 100); do grep -q "READY http" "$tmp/daemon-$label.log" 2>/dev/null && break; sleep 0.1; done
  grep -q "READY http" "$tmp/daemon-$label.log" || { echo "daemon 未就绪"; exit 1; }
}

start_daemon 1
http="127.0.0.1:${port}"

session=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf 'ready\\n'; while read line; do printf 'echo:%s\\n' \"\$line\"; done" --agent claude --workspace /tmp)
sleep 0.8

script="(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const wait = async (fn, limit = 120) => {
    for (let i = 0; i < limit; i++) { if (fn()) return true; await sleep(250); }
    return false;
  };
  const banner = () => (document.getElementById('conn-banner')?.textContent || '');
  if (!(await wait(() => (document.getElementById('sessions')?.textContent || '').includes('claude')))) {
    return 'FAIL no-session-list';
  }
  window.__reconnect_test_ready = true;
  if (!(await wait(() => banner().includes('正在重连')))) return 'FAIL no-disconnect-banner:' + banner();
  const reconnectStart = Date.now();
  if (!(await wait(() => banner().includes('已重连'), 160))) return 'FAIL no-reconnect-banner:' + banner();
  const seconds = (Date.now() - reconnectStart) / 1000;
  if (!(await wait(() => (document.getElementById('sessions')?.textContent || '').includes('claude')))) {
    return 'FAIL no-session-list-after-reconnect';
  }
  return 'reconnect-ok banner=' + banner() + ' wait=' + seconds.toFixed(1) + 's';
})()"

# 页面加载后由脚本自行等待重连；用后台进程在准备完成后重启 daemon
node scripts/cdp-drive.mjs script "http://${http}/?token=web-token&session=${session}" \
  "$script" "" "!!document.getElementById('conn-banner')" >"$tmp/cdp.out" 2>"$tmp/cdp.err" &
cdp_pid=$!
sleep 3
kill "$daemon_pid" 2>/dev/null; wait "$daemon_pid" 2>/dev/null || true
sleep 1.2
start_daemon 2
set +e
wait "$cdp_pid"
cdp_status=$?
set -e
[ "$cdp_status" -eq 0 ] || { echo "Web 重连场景失败"; tail -8 "$tmp/cdp.err"; exit 1; }
result=$(grep -o "CDP-PASS.*" "$tmp/cdp.out" | tail -1)
echo "$result"
case "$result" in *reconnect-ok*) ;; *) echo "重连结果异常: $result"; exit 1 ;; esac

echo "e2e-web-reconnect OK: 断线提示→自动重连→会话列表恢复"
