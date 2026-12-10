#!/usr/bin/env bash
# 磁盘水位自动清理：日志总量超过 CHORUS_STORAGE_MAX_BYTES 时自动清理最旧的已退出会话。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-autoprune.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

CHORUS_STORAGE_MAX_BYTES=300 CHORUS_STORAGE_KEEP=1 CHORUS_STORAGE_INTERVAL_MS=100 \
  ./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }

# 配置透出
cli storage | grep -q "storage_max_bytes=300" || { echo "storage 未透出自动清理配置"; cli storage; exit 1; }

# 运行中会话（不应被清理）
live=$(cli create --program sh --arg -c --arg "sleep 30" --agent auto-live --workspace /tmp)
[ -n "$live" ] || { echo "创建运行会话失败"; exit 1; }

# 4 个退出会话 → 触发水位清理（保留 1 个）
for i in 1 2 3 4; do
  cli create --program sh --arg -c --arg "printf 'autoprune-$i\n'" --agent "auto-$i" --workspace /tmp >/dev/null
  sleep 0.2
done

ok=0
for _ in $(seq 1 100); do
  stats=$(cli storage)
  sessions=$(echo "$stats" | sed -n 's/^sessions=//p')
  exited=$(echo "$stats" | sed -n 's/^exited=//p')
  bytes=$(echo "$stats" | sed -n 's/^session_bytes=//p')
  live_count=$(echo "$stats" | sed -n 's/^live=//p')
  if [ "$exited" -le 1 ] && [ "$live_count" -eq 1 ] && [ "$bytes" -le 900 ]; then ok=1; break; fi
  sleep 0.1
done
[ "$ok" -eq 1 ] || { echo "自动清理未生效: $(cli storage)"; exit 1; }

# 运行中会话仍在
cli list | grep -q "$live" || { echo "运行中会话被误清理"; exit 1; }
grep -q "auto-prune removed" "$tmp/daemon.log" || { echo "daemon 未记录自动清理日志"; tail -3 "$tmp/daemon.log"; exit 1; }

# 2) 磁盘水位触发（不设 CHORUS_STORAGE_MAX_BYTES，只设 CHORUS_DISK_MIN_FREE_MB）
CHORUS_DISK_MIN_FREE_MB=1000000 CHORUS_STORAGE_KEEP=1 CHORUS_STORAGE_INTERVAL_MS=100 \
  ./target/debug/chorus-daemon --socket "$tmp/d2.sock" --data-dir "$tmp/data2" >"$tmp/daemon2.log" 2>&1 &
daemon2=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/daemon2.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon2.log" || { echo "daemon2 未就绪"; exit 1; }

cli2() { $CLI --socket "$tmp/d2.sock" "$@"; }
for i in 1 2 3; do
  cli2 create --program sh --arg -c --arg "printf 'disk-trigger-$i\n'" --agent "disk-$i" --workspace /tmp >/dev/null
  sleep 0.25
done

ok=0
for _ in $(seq 1 100); do
  stats=$(cli2 storage)
  exited=$(echo "$stats" | sed -n 's/^exited=//p')
  max_bytes=$(echo "$stats" | sed -n 's/^storage_max_bytes=//p')
  if [ "$exited" -le 1 ] && [ "$max_bytes" -eq 0 ]; then ok=1; break; fi
  sleep 0.1
done
[ "$ok" -eq 1 ] || { kill "$daemon2" 2>/dev/null || true; echo "磁盘水位清理未生效: $(cli2 storage 2>/dev/null || true)"; exit 1; }
grep -q "auto-prune removed=.*low_disk=true" "$tmp/daemon2.log" \
  || { kill "$daemon2" 2>/dev/null || true; echo "daemon 未记录低磁盘触发日志"; tail -3 "$tmp/daemon2.log"; exit 1; }

# 清理后 doctor 复检：storage/session_logs/disk_space 均正常
post_doctor=$(cli2 doctor)
printf '%s\n' "$post_doctor" | grep -q "\[ok\] storage: .*exited=[01]" \
  || { kill "$daemon2" 2>/dev/null || true; echo "清理后 storage 复检异常: $post_doctor"; exit 1; }
printf '%s\n' "$post_doctor" | grep -q "\[ok\] session_logs:" \
  || { kill "$daemon2" 2>/dev/null || true; echo "清理后日志健康复检异常: $post_doctor"; exit 1; }
printf '%s\n' "$post_doctor" | grep -q "\[ok\] disk_space:" \
  || { kill "$daemon2" 2>/dev/null || true; echo "清理后磁盘复检异常: $post_doctor"; exit 1; }
printf '%s\n' "$post_doctor" | grep -q "\[fail\]" \
  && { kill "$daemon2" 2>/dev/null || true; echo "清理后 doctor 存在 fail 项: $post_doctor"; exit 1; } || true
kill "$daemon2" 2>/dev/null || true
wait "$daemon2" 2>/dev/null || true

echo "e2e-storage-autoprune OK: 超水位/低磁盘均自动清理旧退出会话（保留 keep=1），运行中会话不受影响，清理后 doctor 复检正常"
