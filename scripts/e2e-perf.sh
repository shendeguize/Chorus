#!/usr/bin/env bash
# 性能回归：以**接近真实 agent** 的输出强度测响应延迟。
#
# 为什么不用「无 sleep 的 echo 循环」：实测那种强度会把 daemon CPU 打到 200–390%，
# 此时 list health 出现 300ms 级尖峰，但成因是 CPU 调度竞争而非代码问题，
# 拿它当基准只会逼着为虚构场景优化（v0.9.39/40 已确认）。
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d /tmp/chorus-e2e-perf.XXXXXX)
cleanup() {
  [ -n "${pid:-}" ] && kill "$pid" 2>/dev/null || true
  chmod -R u+rwx "$tmp" 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

# 二进制必须比源码新：本项目多次出现「改完没 rebuild 就测，读到旧二进制」的误判
# （3 次，含一次 daemon 比源码早 13 分钟）。这里做一次轻量检查，比每次全量 build 便宜。
_ensure_fresh() {
  local bin=$1
  [ -x "$bin" ] || { echo "缺少二进制: ${bin}（先 cargo build）"; exit 1; }
  if [ -n "$(find crates -name '*.rs' -newer "$bin" -print -quit 2>/dev/null)" ]; then
    echo "二进制 $bin 比源码旧，请先 cargo build（避免读到旧实现）"
    exit 1
  fi
}

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/d.log" 2>&1 &
pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/d.log" 2>/dev/null && break; sleep 0.1; done

CLI=./target/debug/chorus-cli
_ensure_fresh ./target/debug/chorus-daemon
_ensure_fresh ./target/debug/chorus-cli
# 3 个会话，每 5ms 一行（≈600 行/秒，比真实 agent 更密）
for n in 1 2 3; do
  $CLI --socket "$tmp/d.sock" create --program sh --arg -c \
    --arg "i=0; while [ \$i -lt 3000 ]; do echo line-\$i-of-$n; sleep 0.005; i=\$((i+1)); done" \
    --agent perf$n --workspace /tmp >/dev/null
done
sleep 2

# 先确认负载真的存在：零会话时 list 延迟必然极低，会让下面的门限**空过**。
idle_sessions=$($CLI --socket "$tmp/d.sock" list --all 2>/dev/null | wc -l | tr -d ' ')
[ "$idle_sessions" -ge 3 ] \
  || { echo "负载未建立（只有 ${idle_sessions} 个会话），检查无意义"; exit 1; }
sample=$($CLI --socket "$tmp/d.sock" list --health 2>/dev/null | head -1)
printf '%s' "$sample" | grep -qE "running" \
  || { echo "会话未运行，负载测试无意义: $sample"; exit 1; }

python3 - "$tmp/d.sock" <<'PY'
import json, socket, sys, time
c = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); c.connect(sys.argv[1])
buf = b""
def call(p):
    global buf
    c.sendall((json.dumps(p) + "\n").encode())
    while b"\n" not in buf:
        buf += c.recv(1 << 20)
    line, rest = buf.split(b"\n", 1); buf = rest
    return json.loads(line)
lat = []
for _ in range(30):
    t = time.perf_counter()
    call({"cmd": "list", "health": True})
    lat.append((time.perf_counter() - t) * 1000)
lat.sort()
worst = lat[-1]
print(f"list-health-under-load: 中位 {lat[len(lat)//2]:.1f}ms 最大 {worst:.1f}ms")
if worst > 60:
    print(f"真实负载下 list health 最大 {worst:.0f}ms 超过 60ms 门限")
    sys.exit(1)
PY

echo "realistic-load-ok: 真实强度负载下 list health 响应正常"
