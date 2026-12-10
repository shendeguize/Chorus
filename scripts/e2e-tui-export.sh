#!/usr/bin/env bash
# 成果导出：CLI 与 TUI（E 键）都能把当前会话导出为 Markdown。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

[ "$(uname)" = "Darwin" ] || { echo "e2e-tui-export SKIP（需要 script 伪终端）"; exit 0; }

cargo build --quiet -p chorus-daemon -p chorus-cli -p chorus-tui
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-tui-export.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; wait 2>/dev/null || true; rm -rf "$tmp"; }
trap cleanup EXIT

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 80); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

$CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "printf '\$ cargo test --workspace\ntest result: ok. 133 passed; 0 failed\n\n'; printf '\$ ./scripts/check-docs.sh\ncheck-docs OK\n'; sleep 60" \
  --agent claude --workspace /tmp >/dev/null
sleep 1

# 1) CLI 导出
$CLI --socket "$tmp/d.sock" export-results --to "$tmp/cli.md" >/dev/null
python3 - "$tmp/cli.md" <<'PY'
import sys
text = open(sys.argv[1], encoding="utf-8").read()
assert "# Chorus 会话成果" in text, text[:300]
assert "✅ 测试通过" in text, text[:500]
assert "✅ 文档一致性检查通过" in text, text[:500]
assert "cargo test --workspace" in text, text[:600]
print("cli-export-ok")
PY

# 2) TUI E 键导出（CHORUS_EXPORT_DIR 指向临时目录）
mkdir -p "$tmp/exports"
( sleep 0.8; printf 'E'; sleep 1.2; printf 'q' ) | \
  CHORUS_EXPORT_DIR="$tmp/exports" \
  script -q /dev/null sh -c "stty rows 30 cols 100; exec $repo/target/debug/chorus-tui --socket $tmp/d.sock" \
  >"$tmp/tui.log" 2>&1 || true
file=$(ls "$tmp/exports"/*.md 2>/dev/null | head -1)
[ -n "$file" ] || { echo "TUI 未导出文件"; tail -8 "$tmp/tui.log"; exit 1; }
python3 - "$file" <<'PY'
import sys
text = open(sys.argv[1], encoding="utf-8").read()
assert "# Chorus 会话成果" in text, text[:300]
assert "✅ 测试通过" in text, text[:500]
print("tui-export-ok")
PY

echo "e2e-tui-export OK: CLI 与 TUI（E 键）均可导出成果 Markdown"
