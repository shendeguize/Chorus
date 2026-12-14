#!/usr/bin/env bash
# 多设备配对端到端：两台 daemon 互相配对 → 短码一致 → 凭据跨设备迁移。
#
# 这是**唯一能用单机验证的多设备场景**：两个 daemon 各有独立身份与数据目录，
# 通过 loopback TCP 互相发现，加密与短码校验走与真实设备相同的路径。
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d /tmp/chorus-e2e-pair.XXXXXX)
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

mkdir -p "$tmp/a" "$tmp/b"
./target/debug/chorus-daemon --socket "$tmp/a.sock" --tcp 127.0.0.1:0 --token ta --data-dir "$tmp/a" >"$tmp/a.log" 2>&1 &
pids="$pids $!"
./target/debug/chorus-daemon --socket "$tmp/b.sock" --tcp 127.0.0.1:0 --token tb --data-dir "$tmp/b" >"$tmp/b.log" 2>&1 &
pids="$pids $!"
for _ in $(seq 1 100); do
  grep -q READY "$tmp/a.log" 2>/dev/null && grep -q READY "$tmp/b.log" 2>/dev/null && break
  sleep 0.1
done

addr_a=$(grep -oE "127\.0\.0\.1:[0-9]+" "$tmp/a.log" | head -1)
addr_b=$(grep -oE "127\.0\.0\.1:[0-9]+" "$tmp/b.log" | head -1)
key_a=$($CLI --socket "$tmp/a.sock" device-pubkey)
key_b=$($CLI --socket "$tmp/b.sock" device-pubkey)
[ "$key_a" != "$key_b" ] || { echo "两台 daemon 公钥相同，无法验证"; exit 1; }

out_a=$($CLI --socket "$tmp/a.sock" pair-init --peer "$key_b" --addr "$addr_b")
id_a=$(printf '%s' "$out_a" | sed -n 's/^id=//p')
out_b=$($CLI --socket "$tmp/b.sock" pair-init --peer "$key_a" --addr "$addr_a")
id_b=$(printf '%s' "$out_b" | sed -n 's/^id=//p')
[ -n "$id_a" ] && [ -n "$id_b" ] || { echo "配对发起失败: $out_a / $out_b"; exit 1; }

# 核心安全属性：双方必须算出**相同**的短码（防中间人的人工核对依据）
code_a=$($CLI --socket "$tmp/a.sock" pair-status --id "$id_a" | sed -n 's/.*"code":"\([0-9]*\)".*/\1/p')
code_b=$($CLI --socket "$tmp/b.sock" pair-status --id "$id_b" | sed -n 's/.*"code":"\([0-9]*\)".*/\1/p')
[ -n "$code_a" ] && [ "$code_a" = "$code_b" ] \
  || { echo "两边短码不一致: a=$code_a b=$code_b"; exit 1; }
echo "pairing-code-match-ok: 双方短码一致（${code_a}）"

sealed_a=$($CLI --socket "$tmp/a.sock" pair-confirm --id "$id_a")
sealed_b=$($CLI --socket "$tmp/b.sock" pair-confirm --id "$id_b")
$CLI --socket "$tmp/a.sock" pair-complete --id "$id_a" --sealed "$sealed_b" >/dev/null
$CLI --socket "$tmp/b.sock" pair-complete --id "$id_b" --sealed "$sealed_a" >/dev/null

peers_a=$($CLI --socket "$tmp/a.sock" peers | head -1)
peers_b=$($CLI --socket "$tmp/b.sock" peers | head -1)
[ "$peers_a" = "$key_b" ] || { echo "daemon1 未记录对方公钥: $peers_a"; exit 1; }
[ "$peers_b" = "$key_a" ] || { echo "daemon2 未记录对方公钥: $peers_b"; exit 1; }
echo "pairing-peers-ok: 双方互相记录对方公钥"

# 配对后的实际价值：凭据跨设备迁移
$CLI --socket "$tmp/a.sock" vault-set SYNC_PROBE hello-from-a >/dev/null
sealed=$($CLI --socket "$tmp/a.sock" vault-export --to "$key_b")
[ ${#sealed} -gt 100 ] || { echo "导出数据过短: ${#sealed}"; exit 1; }
$CLI --socket "$tmp/b.sock" vault-import --sealed "$sealed" >/dev/null
got=$($CLI --socket "$tmp/b.sock" vault-get SYNC_PROBE)
[ "$got" = "hello-from-a" ] || { echo "跨设备迁移失败: $got"; exit 1; }
echo "pairing-vault-sync-ok: 配对后凭据可跨设备迁移"

echo "e2e-pairing OK: 两侧配对 / 短码一致 / 互相记录 / 凭据迁移 均验证通过"
