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

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 60); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

cli() { $CLI --socket "$tmp/d.sock" "$@"; }

# 正常：无 fail，退出码 0
out=$(cli doctor)
printf '%s\n' "$out" | grep -q "\[ok\] data_dir_writable" || { echo "目录检查缺失: $out"; exit 1; }
printf '%s\n' "$out" | grep -q "\[ok\] storage" || { echo "存储检查缺失: $out"; exit 1; }
printf '%s\n' "$out" | grep -q "\[ok\] vault" || { echo "保险库检查缺失: $out"; exit 1; }
cli doctor >/dev/null || { echo "正常环境 doctor 不应失败"; exit 1; }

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

echo "e2e-doctor OK: 正常无 fail、目录不可写 fail 非零退出、非法配置 warn"
