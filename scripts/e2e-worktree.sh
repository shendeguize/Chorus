#!/usr/bin/env bash
# git worktree 并行隔离：两会话各自独立目录、主仓库不受污染、prune 后回收。
set -euo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"

cargo build --quiet -p chorus-daemon -p chorus-cli
CLI=./target/debug/chorus-cli

tmp="$(mktemp -d /tmp/chorus-e2e-worktree.XXXXXX)"
cleanup() { { kill "${daemon_pid:-0}" 2>/dev/null; } || true; sleep 0.2; rm -rf "$tmp"; }
trap cleanup EXIT

workrepo="$tmp/repo"
mkdir -p "$workrepo"
git -C "$workrepo" init -q
git -C "$workrepo" config user.email t@t
git -C "$workrepo" config user.name t
echo base >"$workrepo/f.txt"
git -C "$workrepo" add .
git -C "$workrepo" commit -qm init

./target/debug/chorus-daemon --socket "$tmp/d.sock" --data-dir "$tmp/data" >"$tmp/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 1 100); do grep -q READY "$tmp/daemon.log" 2>/dev/null && break; sleep 0.1; done
grep -q READY "$tmp/daemon.log" || { echo "daemon 未就绪"; exit 1; }

# 1) 非 git 目录应明确报错
set +e
err=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c --arg "sleep 2" \
  --agent bad --workspace "$tmp" --worktree 2>&1)
status=$?
set -e
[ "$status" -ne 0 ] || { echo "非 git 目录应失败"; exit 1; }
printf '%s' "$err" | grep -q "不是 git 仓库" || { echo "错误提示不明确: $err"; exit 1; }
echo "worktree-error-ok: 非 git 目录明确报错"

# 2) 两个 worktree 会话写同名文件，互不可见
s1=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "echo one > mine.txt; pwd; sleep 30" --agent a1 --workspace "$workrepo" --worktree)
s2=$($CLI --socket "$tmp/d.sock" create --program sh --arg -c \
  --arg "echo two > mine.txt; pwd; sleep 30" --agent a2 --workspace "$workrepo" --worktree)
[ -n "$s1" ] && [ -n "$s2" ] || { echo "创建 worktree 会话失败"; exit 1; }
sleep 1.5

w1=$($CLI --socket "$tmp/d.sock" --json list | python3 -c "import json,sys;print([r['workspace'] for r in json.load(sys.stdin) if r['agent']=='a1'][0])")
w2=$($CLI --socket "$tmp/d.sock" --json list | python3 -c "import json,sys;print([r['workspace'] for r in json.load(sys.stdin) if r['agent']=='a2'][0])")
[ "$w1" != "$w2" ] || { echo "两会话 workspace 相同: $w1"; exit 1; }
[ "$(cat "$w1/mine.txt" 2>/dev/null)" = "one" ] || { echo "a1 的文件内容不对"; exit 1; }
[ "$(cat "$w2/mine.txt" 2>/dev/null)" = "two" ] || { echo "a2 的文件内容不对"; exit 1; }
[ ! -f "$workrepo/mine.txt" ] || { echo "主仓库被污染"; exit 1; }
echo "worktree-isolation-ok: 两会话文件互不可见且主仓库干净"

# 3) prune --keep 0 回收 worktree 目录
count_before=$(ls "$workrepo/.chorus/worktrees" 2>/dev/null | wc -l | tr -d ' ')
[ "$count_before" -ge 2 ] || { echo "worktree 目录数异常: $count_before"; exit 1; }
$CLI --socket "$tmp/d.sock" kill "$s1" >/dev/null 2>&1 || true
$CLI --socket "$tmp/d.sock" kill "$s2" >/dev/null 2>&1 || true
sleep 1
$CLI --socket "$tmp/d.sock" prune --keep 0 >/dev/null 2>&1 || true
sleep 0.5
count_after=$(ls "$workrepo/.chorus/worktrees" 2>/dev/null | wc -l | tr -d ' ')
[ "$count_after" -eq 0 ] || { echo "prune 后 worktree 未回收: $count_after"; exit 1; }
echo "worktree-cleanup-ok: prune 回收 worktree（${count_before} → 0）"

echo "e2e-worktree OK: 并行隔离 / 非仓库报错 / prune 回收"
