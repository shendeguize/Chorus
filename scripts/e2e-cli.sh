#!/usr/bin/env bash
# 端到端：chorus-cli 通过 Unix socket 与 TCP+token 操作 daemon。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."
. ./scripts/lib-timeout.sh

cargo build --quiet -p chorus-daemon -p chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-cli.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}"; wait "${daemon_pid:-0}"; } 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 50); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; cat "$tmp/daemon.log"; exit 1; }

cli() { ./target/debug/chorus-cli --socket "$tmp/d.sock" "$@"; }

[ -z "$(cli list)" ] || { echo "初始会话列表应为空"; exit 1; }

session=$(cli create --program sh --arg -c --arg "printf 'ready\\n'; read line; printf 'got:%s\\n' \"\$line\"; exit 3" --agent shell --workspace /tmp)
[ -n "$session" ] || { echo "创建会话失败"; exit 1; }
cli list | grep -q "$session" || { echo "list 未包含新会话"; exit 1; }

cli send "$session" $'ping\n'
out="$(cli tail "$session" --timeout 5 2>"$tmp/tail.err")"
echo "$out" | grep -q "ready" || { echo "tail 缺少 ready: $out"; exit 1; }
echo "$out" | grep -q "got:ping" || { echo "tail 缺少 got:ping: $out"; exit 1; }
grep -q "code=3" "$tmp/tail.err" || { echo "tail 未报告退出码: $(cat "$tmp/tail.err")"; exit 1; }

# JSON 输出
cli --json list | grep -q '"agent"' || { echo "list --json 格式不对"; exit 1; }

# snapshot 命令
cli snapshot "$session" | grep -q '"last_seq"' || { echo "snapshot 输出异常"; exit 1; }

# info 命令
cli info | grep -q "version=" || { echo "info 输出异常"; exit 1; }

# 插件与设备命令可用（空列表也应成功）
cli plugins >/dev/null
cli devices >/dev/null

# TCP + token
./target/debug/chorus-daemon --tcp 127.0.0.1:0 --token cli-token --data-dir "$tmp/data-tcp" >"$tmp/daemon-tcp.log" 2>&1 &
tcp_pid=$!
for _ in $(seq 1 50); do grep -q READY "$tmp/daemon-tcp.log" 2>/dev/null && break; sleep 0.1; done
tcp_addr=$(sed -n 's/^READY //p' "$tmp/daemon-tcp.log" | head -1)
[ -n "$tcp_addr" ] || { echo "TCP daemon 未就绪"; cat "$tmp/daemon-tcp.log"; exit 1; }
./target/debug/chorus-cli --tcp "$tcp_addr" --token cli-token list >/dev/null || { echo "TCP 认证失败"; exit 1; }
if ./target/debug/chorus-cli --tcp "$tcp_addr" --token wrong list >/dev/null 2>&1; then
  echo "错误 token 不应通过"; exit 1
fi
kill "$tcp_pid" 2>/dev/null || true
wait "$tcp_pid" 2>/dev/null || true

# 健壮性：stdout 提前关闭（broken pipe）不应 panic
set +e
./target/debug/chorus-cli --help 2>"$tmp/pipe.err" | head -1 >/dev/null
pipe_status=${PIPESTATUS[0]}
set -e
[ "$pipe_status" -eq 0 ] || { echo "broken pipe 下 CLI 退出码 ${pipe_status}"; exit 1; }
[ ! -s "$tmp/pipe.err" ] || { echo "broken pipe 下输出了错误信息:"; cat "$tmp/pipe.err"; exit 1; }

# 凭据导出：--to 是收件方公钥（hex），--out 写文件；误传路径需给出明确提示
pubkey=$(./target/debug/chorus-cli device-keygen --dir "$tmp/dev" | sed -n 's/^pubkey=//p')
[ -n "$pubkey" ] || { echo "device-keygen 未输出 pubkey"; exit 1; }
cli vault-set --dir "$tmp/vault" demo KEY "value-1" >/dev/null
cli vault-export --dir "$tmp/vault" --to "$pubkey" --out "$tmp/sealed.txt" | grep -q "已写入" \
  || { echo "vault-export --out 未写文件"; exit 1; }
[ -s "$tmp/sealed.txt" ] || { echo "vault-export 输出为空"; exit 1; }
cli export --to "$pubkey" --out "$tmp/daemon-sealed.txt" | grep -q "已写入" \
  || { echo "export --out 未写文件"; exit 1; }
set +e
cli export --to "$tmp/daemon-sealed.txt" 2>"$tmp/export.err"
export_status=$?
set -e
[ "$export_status" -ne 0 ] || { echo "误传文件路径应报错"; exit 1; }
grep -q "收件方公钥" "$tmp/export.err" || { echo "错误提示不明确: $(cat "$tmp/export.err")"; exit 1; }
echo "cli-export-args-ok"

echo "e2e-cli OK（含 broken pipe 健壮性 / 凭据导出参数）"
