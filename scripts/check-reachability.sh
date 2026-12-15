#!/usr/bin/env bash
# 命令可达性检查：daemon 的能力必须在「用户会用的端」上的确有入口。
#
# 动机：v0.9.12–v0.9.35 里反复出现的缺陷都是「某端没做」——
# worktree 合并、审批 diff、历史会话、prune 都曾在 CLI 做完就以为结束了。
# 本检查按「用户视角」判定：这个能力在该端能不能被用户触发。
set -euo pipefail
cd "$(dirname "$0")/.."

CLI=crates/chorus-cli/src/main.rs
DESK=crates/chorus-desktop/src/app.rs
WEB=crates/chorus-daemon/web/index.html
TUI=crates/chorus-tui/src/main.rs

fail=0
# 每行：能力|CLI|桌面|Web|TUI
# 标志写 `文件:字符串`；不适用该端写 `-`（不计失败，但要显式声明）
while IFS='|' read -r name cli desk web tui; do
  [ -n "${name}" ] || continue
  case "${name}" in \#*) continue ;; esac
  for pair in "CLI:${cli}" "桌面:${desk}" "Web:${web}" "TUI:${tui}"; do
    label="${pair%%:*}"; spec="${pair#*:}"
    if [ "${spec}" = "-" ]; then
      echo "SKIP ${name}：${label} 不适用"
      continue
    fi
    file="${spec%%:*}"; needle="${spec#*:}"
    if ! grep -qF "${needle}" "${file}" 2>/dev/null; then
      echo "FAIL ${name}：${label} 没有入口（${file} 未找到「${needle}」）"
      fail=1
    fi
  done
done <<MATRIX
# 能力|CLI|桌面|Web|TUI
创建会话|${CLI}:create|${DESK}:CreateSession|${WEB}:cmd: "create"|${TUI}:create
会话列表|${CLI}:list|${DESK}:list_health_with|${WEB}:cmd: "list"|${TUI}:list_with
历史会话|${CLI}:want_all|${DESK}:SetHistory|${WEB}:session-all|${TUI}:include_history
发送输入|${CLI}:send|${DESK}:SendRaw|${WEB}:cmd: "input"|${TUI}:write
中断会话|${CLI}:kill|${DESK}:SendRaw|${WEB}:id="interrupt"|${TUI}:interrupt
审批响应|${CLI}:approve|${DESK}:ResolveApproval|${WEB}:approval-resolve|${TUI}:approve
审批策略|${CLI}:policy|${DESK}:PolicyToggle|${WEB}:approval-policy|${TUI}:policy
安全审计|${CLI}:audit|${DESK}:Request::Audit|${WEB}:cmd: "audit"|${TUI}:audit
存储统计|${CLI}:storage|${DESK}:StorageStats|${WEB}:cmd: "storage"|${TUI}:storage
清理已退出|${CLI}:prune|${DESK}:Request::Prune|${WEB}:cmd: "prune"|${TUI}:prune
workspace继承|${CLI}:workspace|${DESK}:workspace|${WEB}:workspace|${TUI}:workspace
resume恢复|${CLI}:resume|${DESK}:resume|${WEB}:cmd: "resume"|${TUI}:resume
分享链接|${CLI}:share"|${DESK}:Request::Share|${WEB}:share-create|${TUI}:share-create
分享列表|${CLI}:share-list|${DESK}:ShareList|${WEB}:share-list|${TUI}:share-list
多设备配对|${CLI}:pair-init|${DESK}:PairingStatus|${WEB}:pair-initiate|${TUI}:pairing
配置查看|${CLI}:config|${DESK}:ConfigStatus|${WEB}:cmd: "config"|${TUI}:config
凭据管理|${CLI}:vault-set|${DESK}:VaultStatus|${WEB}:vault-save|${TUI}:vault
分享撤销|${CLI}:share-revoke|${DESK}:ShareRevoke|${WEB}:share-revoke|${TUI}:share-revoke
自检doctor|${CLI}:doctor|${DESK}:Request::Doctor|${WEB}:cmd: "doctor"|${TUI}:doctor
诊断包|${CLI}:diagnostics|${DESK}:Diagnostics|${WEB}:cmd: "diagnostics"|${TUI}:diagnostics
插件列表|${CLI}:plugins|${DESK}:PluginsAndDevices|${WEB}:cmd: "plugins"|${TUI}:plugins
多设备配对|${CLI}:pair|${DESK}:devices|${WEB}:pair-initiate|${TUI}:pairing
MATRIX

# 失败时不再打印 ok 行（旧写法里 item_count 的赋值被 `[ "$fail" = "0" ] &&` 短路、
# 而下一行仍会展开 ${item_count} → set -u 报 unbound variable）。
if [ "$fail" = "0" ]; then
  # 项数动态统计，避免「声称 12 项、实际 22 项」这种漂移（实测踩到）。
  item_count=$(awk '/^# 能力\|/,/^MATRIX$/' "$0" | grep -vcE '^#|^MATRIX|^$')
  echo "ok   命令可达性（${item_count} 项 × 4 端）"
fi
exit "$fail"
