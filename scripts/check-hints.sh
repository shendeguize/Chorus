#!/usr/bin/env bash
# 用户提示一致性检查：同一类提示必须在三端存在且文案对齐。
#
# 动机：v0.9.32–v0.9.33 两轮发现的问题都属于「Chorus 知道真实情况，
# 但告诉用户的是另一件事」——信任页是方向键式却提示「按 i 输入」、
# 会话已退出却只说「I/O error」、屏幕写 esc 却提示 Ctrl+C、
# 静默提示只有 TUI 有。这类问题功能测试抓不到，只能靠对齐检查。
set -euo pipefail
cd "$(dirname "$0")/.."

TUI=crates/chorus-tui/src/app.rs
TUI_A=crates/chorus-tui/src/app.rs
TUI_M=crates/chorus-tui/src/main.rs
DESK=crates/chorus-desktop/src/app.rs
WEB=crates/chorus-daemon/web/index.html

fail=0
# 每行：提示类别|TUI 标志|桌面标志|Web 标志
while IFS='|' read -r name tui desk web; do
  [ -n "${name}" ] || continue
  case "${name}" in \#*) continue ;; esac
  for pair in "TUI:${tui}" "桌面:${desk}" "Web:${web}"; do
    label="${pair%%:*}"; spec="${pair#*:}"
    file="${spec%%:*}"; needle="${spec#*:}"
    if ! grep -qF "${needle}" "${file}" 2>/dev/null; then
      echo "FAIL ${name}：${label} 缺少该提示（${file} 中未找到「${needle}」）"
      fail=1
    fi
  done
done <<MATRIX
# 提示类别|TUI|桌面|Web
信任目录提示|${TUI}:detect_hint|${DESK}:chorus_core::prompt::detect_hint|${WEB}:detectPromptHint
登录提示|${TUI}:detect_prompt_hint|${DESK}:chorus_core::prompt::detect_hint|${WEB}:agent 需要登录
静默卡住提示|${TUI}:可能已卡住|${DESK}:可能已卡住|${WEB}:可能已卡住
中断键跟随屏幕|${TUI}:interrupt_key_hint|${DESK}:interrupt_key_hint|${WEB}:esctointerrupt
登录链接优先级|${TUI}:looks_like_login_url|${DESK}:prompt::extract_url|${WEB}:looksLikeLoginUrl
断连提示|${TUI_M}:daemon 连接断开|${DESK}:daemon 连接断开|${WEB}:连接断开
审批提示|${TUI_A}:需审批|${DESK}:approval|${WEB}:需审批
审批改动摘要|${TUI_A}:approval_detail|${DESK}:approval_detail|${WEB}:approval-detail
历史会话可见|${TUI_M}:include_history|${DESK}:SetHistory|${WEB}:historical
MATRIX

# 失败时不能再打印 ok 行，也不能让 item_count 未赋值就展开（set -u 会报 unbound variable）。
if [ "$fail" = "0" ]; then
  item_count=$(awk '/^# 提示类别\|/,/^MATRIX$/' "$0" | grep -vcE '^#|^MATRIX|^$')
  echo "ok   用户提示一致性（${item_count} 类 × 3 端）"
fi
exit "$fail"
