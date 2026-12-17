#!/usr/bin/env bash
# 跨端能力对齐检查：每个能力在 TUI / 桌面 / Web / WASM 四端都必须有入口。
#
# v0.9.158：之前矩阵只有 TUI / 桌面 / Web 三列 —— WASM 从来不在矩阵里，
# 于是「三端有、第四端没有」的缺口（prompt hint / 静默提示 / 断连提示 / 中断入口）
# 连续四轮都是靠人工逐项核对才发现的。现在补上 WASM 列，让它变成门禁的一部分。
#
# 动机：v0.9.12–v0.9.15 四轮补的都是同一类缺口 ——
# 「某一端有、另一端完全没有」，而 89 组 E2E 一直全绿，
# 因为它们只验单端内部一致，不验跨端对齐。
#
# 格式：能力名|TUI 标志|桌面标志|Web 标志|WASM 标志
#   标志写成 `文件:字符串`，字符串用 grep -F 精确匹配。
#   某一端确实没有该能力时写 `-`（会被计为已知缺口，见文末）。
set -euo pipefail
cd "$(dirname "$0")/.."

TUI_M=crates/chorus-tui/src/main.rs
TUI_A=crates/chorus-tui/src/app.rs
DESK=crates/chorus-desktop/src/app.rs
WEB=crates/chorus-daemon/web/index.html
WASM=crates/chorus-wasm/www/index.html

fail=0
known=0
while IFS='|' read -r name tui desk web wasm; do
  [ -n "${name}" ] || continue
  case "${name}" in \#*) continue ;; esac
  for pair in "TUI:${tui}" "桌面:${desk}" "Web:${web}" "WASM:${wasm}"; do
    label="${pair%%:*}"; spec="${pair#*:}"
    if [ "${spec}" = "-" ]; then
      echo "KNOWN ${name}：${label} 无此能力（已在矩阵中显式声明）"
      known=$((known + 1))
      continue
    fi
    file="${spec%%:*}"; needle="${spec#*:}"
    if ! grep -qF "${needle}" "${file}" 2>/dev/null; then
      echo "FAIL ${name}：${label} 缺少入口（${file} 中未找到「${needle}」）"
      fail=1
    fi
  done
done <<MATRIX
# 能力名|TUI|桌面|Web|WASM
跨会话搜索|${TUI_M}:InputTarget::GlobalSearch|${DESK}:Request::Search|${WEB}:cmd: "search"|${WASM}:wasm-global-search
审批 diff 展开|${TUI_A}:toggle_approval_detail|${DESK}:show_approval_detail|${WEB}:approval-detail|-
worktree 预览|${TUI_M}:worktree-status|${DESK}:WorktreeStatus|${WEB}:worktree-status|-
worktree 合并|${TUI_M}:worktree-merge|${DESK}:WorktreeMerge|${WEB}:worktree-merge|-
成果导出 Markdown|${TUI_A}:E 导出 Markdown|${DESK}:ExportResults|${WEB}:results-export|${WASM}:results-export
成果导出 HTML|${TUI_A}:H 导出 HTML|${DESK}:export_html|${WEB}:results-export-html|-
分享链接|${TUI_M}:share-create|${DESK}:Request::Share|${WEB}:share-create|${WASM}:results-share
会话中断|${TUI_M}:interrupt|${DESK}:SendRaw|${WEB}:id="interrupt"|${WASM}:id="interrupt"
清理已退出|${TUI_M}:prune_panel|${DESK}:Request::Prune|${WEB}:id="prune-btn"|${WASM}:prune-btn
agent 面板|${TUI_A}:open_agents|${DESK}:LoadAgents|${WEB}:agents-refresh|${WASM}:wasm-agent-select
历史会话|${TUI_M}:include_history|${DESK}:SetHistory|${WEB}:session-all|${WASM}:session-all
MATRIX

# WASM 的已声明缺口必须有原因说明（不让 `-` 变成悄悄丢掉的地方）
if [ "$known" -gt 0 ]; then
  echo "KNOWN WASM 缺口（在矩阵里显式声明为 -）："
  echo "  - 审批 diff 展开 / worktree 预览 / worktree 合并 / 成果导出 HTML"
  echo "    —— 见 docs/plan/status-snapshot.md 的四端能力矩阵「—」与 README 的 WASM 限制"
fi

if [ "$fail" != "0" ]; then
  exit 1
fi
item_count=$(awk '/^# 能力名\|/,/^MATRIX$/' "$0" | grep -vcE '^#|^MATRIX|^$')
echo "ok   跨端能力对齐（${item_count} 项 × 4 端，其中 ${known} 处为已声明缺口）"
