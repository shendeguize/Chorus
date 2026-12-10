#!/usr/bin/env bash
# 会话日志保留：prune 删除旧退出会话，保留最新；运行中/可恢复会话不受影响。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-prune.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }

ids=()
for i in 1 2 3; do
  id=$(cli create --program sh --arg -c --arg "printf 'exited-$i\n'" --agent "p-$i" --workspace /tmp)
  ids+=("$id")
  sleep 0.4
done
# 等待三个会话退出（exit_code 非空）
for _ in $(seq 1 50); do
  exited=$(cli list | awk -F'\t' '$4 ~ /^exit=/ {c++} END {print c+0}')
  [ "$exited" -ge 3 ] && break
  sleep 0.1
done

removed=$(cli prune --keep 1 | sed -n 's/removed=\([0-9]*\).*/\1/p')
[ "$removed" = "2" ] || { echo "prune 删除数不符: $removed"; exit 1; }

# 最新保留、旧的被删
cli snapshot "${ids[2]}" >/dev/null 2>&1 || { echo "最新会话被误删"; exit 1; }
if cli snapshot "${ids[0]}" >/dev/null 2>&1; then echo "旧会话未清理"; exit 1; fi

# 运行中会话不受影响
live=$(cli create --program sh --arg -c --arg "sleep 30" --agent keep-me --workspace /tmp)
sleep 0.3
removed2=$(cli prune --keep 1 | sed -n 's/removed=\([0-9]*\).*/\1/p')
[ "$removed2" = "0" ] || { echo "无旧会话时不应删除: $removed2"; exit 1; }
cli list | grep -q "$live" || { echo "运行中会话被误删"; exit 1; }

# 启动时按 CHORUS_SESSION_RETENTION 自动清理（keep=0：全部已退出会话）
extra1=$(cli create --program sh --arg -c --arg "printf 'auto-1\n'" --agent auto-1 --workspace /tmp)
extra2=$(cli create --program sh --arg -c --arg "printf 'auto-2\n'" --agent auto-2 --workspace /tmp)
sleep 0.8
kill "$daemon_pid" 2>/dev/null || true
wait "$daemon_pid" 2>/dev/null || true
CHORUS_SESSION_RETENTION=0 ./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon2.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon2.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon2.log" || { echo "daemon 重启未就绪"; exit 1; }
if cli snapshot "$extra1" >/dev/null 2>&1; then echo "启动清理未删除 $extra1"; exit 1; fi
if cli snapshot "$extra2" >/dev/null 2>&1; then echo "启动清理未删除 $extra2"; exit 1; fi

echo "e2e-prune-sessions OK: 旧退出会话被清理、最新保留、运行中不受影响，启动时按 CHORUS_SESSION_RETENTION 自动清理"
