#!/usr/bin/env bash
# TUI 配对完整闭环：p → i 输入对端公钥 → c 确认生成密文 → o 导入对端密文 → 凭据出现且 peers 记录对端。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

if [ "$(uname)" != "Darwin" ]; then
  echo "e2e-tui-pair-complete SKIP（仅 macOS 提供 script 伪终端语义）"
  exit 0
fi

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-tui-pair.XXXXXX)"
cleanup() {
  { kill "${tui_pid:-0}" "${daemon_pid:-0}" "${peer_pid:-0}"; wait "${daemon_pid:-0}" "${peer_pid:-0}"; } 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
./target/debug/chorus-daemon --socket "$tmp/p.sock" --data-dir "$tmp/peer" >"$tmp/peer.log" 2>&1 &
peer_pid=$!
for _ in $(seq 1 60); do
  grep -q READY "$tmp/daemon.log" 2>/dev/null && grep -q READY "$tmp/peer.log" 2>/dev/null && break
  sleep 0.1
done
grep -q READY "$tmp/daemon.log" && grep -q READY "$tmp/peer.log" || { echo "daemon 未就绪"; exit 1; }

a() { $CLI --socket "$tmp/d.sock" "$@"; }
b() { $CLI --socket "$tmp/p.sock" "$@"; }

a create --program sh --arg -c --arg "printf 'pair\n'; sleep 120" --agent pair --workspace /tmp >/dev/null
pub_a=$(a device-pubkey)
pub_b=$(b device-pubkey)

# 对端先发起并确认，产出发给 A 的密文
b vault-set peer.key "sk-from-peer" >/dev/null
init_b=$(b pair-init --peer "$pub_a")
id_b=$(echo "$init_b" | sed -n 's/^id=//p')
code_b=$(echo "$init_b" | sed -n 's/^code=//p')
sealed_for_a=$(b pair-confirm --id "$id_b")
[ -n "$sealed_for_a" ] || { echo "对端确认失败"; exit 1; }
printf '%s' "$sealed_for_a" >"$tmp/sealed_for_a.txt"

# TUI：p → i → pubB → Enter → c（确认）→ o → 密文文件路径 → Enter
(
  sleep 2
  printf 'p'
  sleep 0.5
  printf 'i'
  sleep 0.3
  printf '%s' "$pub_b"
  sleep 0.4
  printf '\r'
  sleep 1.5
  printf 'c'
  sleep 1.5
  printf 'o'
  sleep 0.4
  printf '%s' "$tmp/sealed_for_a.txt"
  sleep 0.4
  printf '\r'
  sleep 1.5
  printf 'q'
  sleep 0.5
) | TERM=xterm-256color script -q /dev/null sh -c \
  "stty rows 40 cols 120; exec ./target/debug/chorus-tui --socket '$tmp/d.sock'" >"$tmp/tui.out" 2>&1 &
tui_pid=$!

for _ in $(seq 1 60); do
  kill -0 "$tui_pid" 2>/dev/null || break
  sleep 0.2
done
kill "$tui_pid" 2>/dev/null || true
wait "$tui_pid" 2>/dev/null || true

strip() { perl -pe 's/\e\[[0-9;?]*[A-Za-z]//g; s/\e\][^\x07\x1b]*[\x07\x1b]//g' | tr -d ' '; }
clean=$(strip <"$tmp/tui.out")

echo "$clean" | grep -q "短码SAS:$code_b" || { echo "TUI 未显示与对端一致的 SAS（期望 ${code_b}）"; exit 1; }
echo "$clean" | grep -q "已确认" || { echo "c 未生成确认密文"; exit 1; }

[ "$(a vault-get peer.key)" = "sk-from-peer" ] || { echo "TUI 导入后 A 未拿到对端凭据"; exit 1; }
a peers | grep -q "$pub_b" || { echo "A 未记录对端"; exit 1; }
[ -f "$tmp/data/vault/peers.json" ] || { echo "peers.json 未落盘"; exit 1; }

echo "e2e-tui-pair-complete OK: TUI 内完成发起→确认→导入，凭据与 peers 均生效（SAS=${code_b}）"
