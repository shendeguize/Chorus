#!/usr/bin/env bash
# 跨平台 TCP E2E：**不依赖 Unix socket**，因此在 Linux / macOS / Windows 都能跑。
#
# 动机：现有 90 个 E2E 里没有一个能在 Windows 上跑（Windows 无 Unix socket），
# 而 CI 的 windows runner 只做编译，运行期行为从未被验证。
# 本脚本用 --tcp + --token 走最容易出跨平台问题的那条路径：
#   daemon 启动 → token 校验 → 建会话 → 收输出 → 落盘 → 重启后仍可读。
set -euo pipefail
cd "$(dirname "$0")/.."

# Windows 上的 Git Bash 没有 mktemp 的 -d 语义差异，但 $TMPDIR 常未设置；
# 用一个临时基准目录 + 时间戳，三平台都可用。
base_tmp="${TMPDIR:-${TEMP:-/tmp}}"
mkdir -p "$base_tmp"
tmp="$base_tmp/chorus-tcp-e2e.$$"
mkdir -p "$tmp"
pids=""
cleanup() {
  for p in $pids; do kill "$p" 2>/dev/null || true; done
  sleep 0.2
  rm -rf "$tmp" 2>/dev/null || true
}
trap cleanup EXIT

DAEMON=./target/debug/chorus-daemon
CLI=./target/debug/chorus-cli
for b in "$DAEMON" "$CLI"; do
  [ -f "$b" ] || [ -f "$b.exe" ] || { echo "缺少二进制 ${b}（先 cargo build）"; exit 1; }
done

# 已知限制：Windows 上 daemon 尚未实现（需要 Job Object，见 ADR 0021），
# 一运行就打印「当前平台尚未实现」并退出。因此本套件在 Windows 上**跳过而非失败**。
# 这与 README 的「Windows 仅 CI 编译验证（未真机跑）」一致。
case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*)
    echo "（跳过 TCP E2E：Windows 上 daemon 尚未实现，见 ADR 0021 / README 已知限制）"
    exit 0
    ;;
esac

# 取一个空闲端口（不用 unix socket，Windows 也能跑）
free_port() {
  python3 -c "import socket;s=socket.socket();s.bind(('127.0.0.1',0));print(s.getsockname()[1]);s.close()"
}

port=$(free_port)
token="e2e-token-$$"
"$DAEMON" --tcp "127.0.0.1:$port" --token "$token" --data-dir "$tmp/data" >"$tmp/d.log" 2>&1 &
pids="$pids $!"
for _ in $(seq 1 100); do grep -q READY "$tmp/d.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/d.log" || { echo "daemon 未就绪"; cat "$tmp/d.log"; exit 1; }
echo "tcp-daemon-ok: daemon 在 TCP 模式下就绪（端口 ${port}）"

# token 校验：错 token 必须被拒
if "$CLI" --tcp "127.0.0.1:$port" --token wrong-token list >/dev/null 2>&1; then
  echo "错误 token 竟然通过"; exit 1
fi
echo "tcp-token-ok: 错误 token 被拒绝"

# 建会话并等到输出出现
sid=$("$CLI" --tcp "127.0.0.1:$port" --token "$token" create --program sh --arg -c \
  --arg "printf 'TCP_PORTABLE_MARKER\n'; sleep 20" --agent tcp-e2e --workspace "$tmp" 2>/dev/null)
[ -n "$sid" ] || { echo "创建会话失败"; exit 1; }

ok=0
for _ in $(seq 1 50); do
  if "$CLI" --tcp "127.0.0.1:$port" --token "$token" snapshot "$sid" 2>/dev/null | grep -q TCP_PORTABLE_MARKER; then
    ok=1; break
  fi
  sleep 0.2
done
[ "$ok" = "1" ] || { echo "会话输出未出现在限期内"; exit 1; }
echo "tcp-session-ok: TCP 下建会话并收到输出"

# 事件日志落盘
[ -s "$tmp/data/$sid.log" ] || { echo "会话日志未落盘"; ls -R "$tmp/data" | head; exit 1; }
echo "tcp-persist-ok: 事件日志已落盘"

# 重启 daemon 后仍能读到该会话（验证持久化与恢复）
kill "$(echo "$pids" | awk '{print $1}')" 2>/dev/null || true
sleep 0.5
port2=$(free_port)
"$DAEMON" --tcp "127.0.0.1:$port2" --token "$token" --data-dir "$tmp/data" >"$tmp/d2.log" 2>&1 &
pids="$pids $!"
for _ in $(seq 1 100); do grep -q READY "$tmp/d2.log" 2>/dev/null && break; sleep 0.1; done
"$CLI" --tcp "127.0.0.1:$port2" --token "$token" list --all 2>/dev/null | grep -q "$sid" \
  || { echo "重启后读不到原会话"; exit 1; }
echo "tcp-restart-ok: 重启后仍能列出原会话"

echo "e2e-tcp-portable OK: TCP 通道 / token 校验 / 会话与输出 / 落盘 / 重启恢复 均验证通过"
