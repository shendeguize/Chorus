#!/usr/bin/env bash
# daemon 启动参数生效性：每个参数都必须能被观测到真实差异。
#
# 动机：v0.9.43 发现 TUI 的 8 个面板参数「名存实亡」（单独传什么都不显示），
# 程序正常启动、不报任何错。启动参数这类缺陷只能靠「对照实验」发现：
# 同一操作在参数开/关下的行为必须不同。
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d /tmp/chorus-e2e-flags.XXXXXX)
cleanup() {
  for p in ${pids:-}; do kill "$p" 2>/dev/null || true; done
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
pids=""
CLI=./target/debug/chorus-cli
_ensure_fresh ./target/debug/chorus-daemon
_ensure_fresh ./target/debug/chorus-cli
DAEMON=./target/debug/chorus-daemon

start() { # $1=logfile, 其余=参数
  local log=$1; shift
  $DAEMON "$@" >"$log" 2>&1 &
  pids="$pids $!"
  for _ in $(seq 1 100); do grep -q READY "$log" 2>/dev/null && break; sleep 0.1; done
}

# 1) --data-dir：文件必须落在指定目录
start "$tmp/a.log" --socket "$tmp/a.sock" --data-dir "$tmp/custom"
$CLI --socket "$tmp/a.sock" create --program sh --arg -c --arg "echo x" --agent t --workspace /tmp >/dev/null
sleep 2
[ -n "$(ls "$tmp/custom" 2>/dev/null)" ] || { echo "--data-dir 未生效：目录为空"; exit 1; }
echo "data-dir-ok: 数据落在指定目录"

# 2) --static-dir：文件必须能通过 HTTP 取到
mkdir -p "$tmp/static"; echo "probe-content" > "$tmp/static/probe.txt"
start "$tmp/b.log" --socket "$tmp/b.sock" --http 127.0.0.1:0 --ws 127.0.0.1:0 \
  --token tk --static-dir "$tmp/static" --data-dir "$tmp/bdata"
host=$(sed -n 's/^READY http:\/\///p' "$tmp/b.log" | head -1 | tr -d '/')
body=$(curl -s "http://${host}/static/probe.txt" 2>/dev/null || true)
[ "$body" = "probe-content" ] || { echo "--static-dir 未生效：$body"; exit 1; }
echo "static-dir-ok: 静态目录可经 HTTP 取到"

# 3) --token：错误/空 token 必须被拒，正确 token 通过
start "$tmp/c.log" --tcp 127.0.0.1:0 --token secret123 --data-dir "$tmp/cdata"
addr=$(grep -oE "127\.0\.0\.1:[0-9]+" "$tmp/c.log" | head -1)
denied=0
$CLI --tcp "$addr" --token wrong list >/dev/null 2>&1 || denied=$((denied + 1))
$CLI --tcp "$addr" list >/dev/null 2>&1 || denied=$((denied + 1))
[ "$denied" -eq 2 ] || { echo "--token 未强制校验（只拒了 $denied/2）"; exit 1; }
$CLI --tcp "$addr" --token secret123 list >/dev/null 2>&1 || { echo "正确 token 被拒"; exit 1; }
echo "token-ok: 错误与空 token 均被拒，正确 token 通过"

# 4) --plugin-pubkey：配公钥时未签名插件必须被拒，不配时必须加载
mkdir -p "$tmp/p/data/plugins/unsigned"
cat > "$tmp/p/data/plugins/unsigned/manifest.json" <<'JSON'
{"id":"unsigned","name":"Unsigned","version":"1.0.0","kind":"wasm"}
JSON
printf '\0asm\1\0\0\0' > "$tmp/p/data/plugins/unsigned/plugin.wasm"
start "$tmp/d.log" --socket "$tmp/d.sock" --data-dir "$tmp/p/data" \
  --plugin-pubkey 0000000000000000000000000000000000000000000000000000000000000000
signed_out=$($CLI --socket "$tmp/d.sock" plugins 2>&1 || true)
printf '%s' "$signed_out" | grep -q "error" \
  || { echo "--plugin-pubkey 未拦截未签名插件：$signed_out"; exit 1; }

rm -rf "$tmp/q"; mkdir -p "$tmp/q/data/plugins/unsigned"
cp "$tmp/p/data/plugins/unsigned/"* "$tmp/q/data/plugins/unsigned/"
start "$tmp/e.log" --socket "$tmp/e.sock" --data-dir "$tmp/q/data"
unsigned_out=$($CLI --socket "$tmp/e.sock" plugins 2>&1 || true)
printf '%s' "$unsigned_out" | grep -q "ready" \
  || { echo "未配公钥时插件应可加载：$unsigned_out"; exit 1; }
echo "plugin-pubkey-ok: 配公钥拒未签名，未配则加载"

# 5) CHORUS_STORAGE_KEEP：设了 N 就必须只保留 N 个（此前 prune 写死 100，变量完全失效）
rm -rf "$tmp/s"; mkdir -p "$tmp/s"
CHORUS_STORAGE_KEEP=2 $DAEMON --socket "$tmp/s.sock" --data-dir "$tmp/s/data" >"$tmp/s.log" 2>&1 &
pids="$pids $!"
for _ in $(seq 1 100); do grep -q READY "$tmp/s.log" 2>/dev/null && break; sleep 0.1; done
for n in $(seq 1 8); do
  $CLI --socket "$tmp/s.sock" create --program sh --arg -c --arg "echo k$n" --agent k$n --workspace /tmp >/dev/null 2>&1
done
sleep 3
$CLI --socket "$tmp/s.sock" prune >/dev/null 2>&1
remain=$($CLI --socket "$tmp/s.sock" list --all 2>/dev/null | wc -l | tr -d ' ')
[ "$remain" = "2" ] || { echo "CHORUS_STORAGE_KEEP=2 未生效（剩余 $remain 个）"; exit 1; }
echo "storage-keep-ok: CHORUS_STORAGE_KEEP 决定 prune 保留数"

# 6) CHORUS_AUDIT_MAX_BYTES：设得极小必须触发轮转
rm -rf "$tmp/au"; mkdir -p "$tmp/au"
CHORUS_AUDIT_MAX_BYTES=100 $DAEMON --socket "$tmp/au.sock" --data-dir "$tmp/au/data" >"$tmp/au.log" 2>&1 &
pids="$pids $!"
for _ in $(seq 1 100); do grep -q READY "$tmp/au.log" 2>/dev/null && break; sleep 0.1; done
for n in $(seq 1 5); do
  python3 - "$tmp/au.sock" "$n" <<'PY'
import json, socket, sys
c = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); c.connect(sys.argv[1])
c.sendall((json.dumps({"cmd": "approval-policy", "action": "allow",
                       "workspace": f"/tmp/rot{sys.argv[2]}"}) + "\n").encode())
buf = b""
while b"\n" not in buf:
    buf += c.recv(1 << 20)
c.close()
PY
done
sleep 1
[ -f "$tmp/au/data/audit.log.1" ] || { echo "CHORUS_AUDIT_MAX_BYTES=100 未触发轮转"; exit 1; }
echo "audit-rotate-ok: CHORUS_AUDIT_MAX_BYTES 触发日志轮转"

# 7) CHORUS_STORAGE_MAX_BYTES：keep=0 时超限必须真的清空
rm -rf "$tmp/sm"; mkdir -p "$tmp/sm"
CHORUS_STORAGE_MAX_BYTES=1024 CHORUS_STORAGE_INTERVAL_MS=200 CHORUS_STORAGE_KEEP=0 \
  $DAEMON --socket "$tmp/sm.sock" --data-dir "$tmp/sm/data" >"$tmp/sm.log" 2>&1 &
pids="$pids $!"
for _ in $(seq 1 100); do grep -q READY "$tmp/sm.log" 2>/dev/null && break; sleep 0.1; done
for n in $(seq 1 5); do
  $CLI --socket "$tmp/sm.sock" create --program sh --arg -c \
    --arg "i=0; while [ \$i -lt 40 ]; do echo pad-\$i-pad-pad-pad; i=\$((i+1)); done" \
    --agent sm$n --workspace /tmp >/dev/null 2>&1
done
sleep 4
left=$($CLI --socket "$tmp/sm.sock" list --all 2>/dev/null | wc -l | tr -d ' ')
[ "$left" = "0" ] || { echo "CHORUS_STORAGE_MAX_BYTES 未触发清理（剩余 ${left}）"; exit 1; }
echo "storage-max-ok: 超过字节上限时自动清理"

# 8) 超限但已达保留下限时，doctor 必须说明「无法再清」而不是光报超限
rm -rf "$tmp/sk"; mkdir -p "$tmp/sk"
CHORUS_STORAGE_MAX_BYTES=1024 CHORUS_STORAGE_INTERVAL_MS=200 CHORUS_STORAGE_KEEP=2 \
  $DAEMON --socket "$tmp/sk.sock" --data-dir "$tmp/sk/data" >"$tmp/sk.log" 2>&1 &
pids="$pids $!"
for _ in $(seq 1 100); do grep -q READY "$tmp/sk.log" 2>/dev/null && break; sleep 0.1; done
for n in $(seq 1 5); do
  $CLI --socket "$tmp/sk.sock" create --program sh --arg -c \
    --arg "i=0; while [ \$i -lt 40 ]; do echo pad-\$i-pad-pad-pad; i=\$((i+1)); done" \
    --agent sk$n --workspace /tmp >/dev/null 2>&1
done
sleep 4
doc=$($CLI --socket "$tmp/sk.sock" doctor 2>&1 || true)
printf '%s' "$doc" | grep -q "保留下限" \
  || { echo "超限且已达保留下限时，doctor 未说明原因"; printf '%s\n' "$doc" | grep -i storage; exit 1; }
echo "storage-warn-explain-ok: 超限但无法再清时说明了原因"

echo "e2e-daemon-flags OK: data-dir / static-dir / token / plugin-pubkey 均能观测到行为差异"
