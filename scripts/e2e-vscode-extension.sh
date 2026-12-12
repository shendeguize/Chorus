#!/usr/bin/env bash
# VSCode 扩展：TypeScript 编译 + 与真实 daemon 的协议交互（list health / snapshot）。
#
# 说明：VSCode 宿主进程本身无法在 CI 里无头启动，因此这里验证两件可自动化的部分：
#   1) tsc 严格模式编译通过（扩展代码无类型错误）
#   2) 扩展使用的 NDJSON「一请求一响应」协议在真实 daemon 上成立（FIFO 匹配、不依赖 id 回显）
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

command -v node >/dev/null 2>&1 || { echo "e2e-vscode-extension SKIP（未安装 node）"; exit 0; }
[ -d clients/vscode/node_modules ] || { echo "e2e-vscode-extension SKIP（未 npm install）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-vscode.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; sleep 0.2; rm -rf "$tmp"; }
trap cleanup EXIT

# 1) 严格模式编译
(cd clients/vscode && ./node_modules/.bin/tsc -p ./ --noEmit)
echo "vscode-compile-ok: tsc 严格模式通过"

# 2) 协议交互（与扩展 DaemonLink 相同的 FIFO 逻辑）
./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/d.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/d.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/d.log" || { echo "daemon 未就绪"; exit 1; }

$CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf '\\$ cargo test\\ntest result: ok. 150 passed\\n'; sleep 60" \
  --agent vscode-e2e --workspace /tmp >/dev/null
sleep 1

node - "$tmp/d.sock" <<'JS'
const net = require("node:net");
const socketPath = process.argv[2];
const socket = net.createConnection(socketPath);
socket.setEncoding("utf8");
let buffer = "";
const pending = [];
socket.on("data", (chunk) => {
  buffer += chunk;
  for (;;) {
    const index = buffer.indexOf("\n");
    if (index < 0) return;
    const line = buffer.slice(0, index);
    buffer = buffer.slice(index + 1);
    if (!line.trim()) continue;
    let value;
    try { value = JSON.parse(line); } catch { continue; }
    pending.shift()?.(value);
  }
});
const call = (payload) =>
  new Promise((resolve) => {
    pending.push(resolve);
    socket.write(JSON.stringify(payload) + "\n");
  });
(async () => {
  const list = await call({ cmd: "list", health: true });
  const rows = list.sessions || [];
  if (!rows.length) { console.error("FAIL no-sessions"); process.exit(1); }
  const row = rows.find((item) => item.agent === "vscode-e2e");
  if (!row) { console.error("FAIL no-target-session"); process.exit(1); }
  if (!(row.results_count >= 1)) { console.error("FAIL results-count", row.results_count); process.exit(1); }
  const snapshot = await call({ cmd: "snapshot", session: row.id, tail_bytes: 32768 });
  const tail = String(snapshot.snapshot?.tail || "");
  if (!tail.includes("test result: ok")) { console.error("FAIL snapshot-tail"); process.exit(1); }
  console.log("vscode-protocol-ok: list health / snapshot 在真实 daemon 上成立");
  socket.destroy();
  process.exit(0);
})();
JS

echo "e2e-vscode-extension OK: tsc 严格编译 + 真实 daemon 协议交互"
