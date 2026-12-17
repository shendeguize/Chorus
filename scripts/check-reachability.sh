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
WASM=crates/chorus-wasm/www/index.html
WASM_LIB=crates/chorus-wasm/src/lib.rs

fail=0
# 每行：能力|CLI|桌面|Web|TUI|WASM
# 标志写 `文件:字符串`；不适用该端写 `-`（不计失败，但要显式声明）
# v0.9.159：此前矩阵只有 CLI/桌面/Web/TUI 四列，WASM 不在里面 ——
# 和 check-parity 一样的老问题（三/四端有、WASM 没有的缺口没人发现）。
while IFS='|' read -r name cli desk web tui wasm; do
  [ -n "${name}" ] || continue
  case "${name}" in \#*) continue ;; esac
  for pair in "CLI:${cli}" "桌面:${desk}" "Web:${web}" "TUI:${tui}" "WASM:${wasm}"; do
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
# 能力|CLI|桌面|Web|TUI|WASM
创建会话|${CLI}:create|${DESK}:CreateSession|${WEB}:cmd: "create"|${TUI}:create|${WASM}:wasm-agent-create
会话列表|${CLI}:list|${DESK}:list_health_with|${WEB}:cmd: "list"|${TUI}:list_with|${WASM}:sessions_refresh
历史会话|${CLI}:want_all|${DESK}:SetHistory|${WEB}:session-all|${TUI}:include_history|${WASM}:session-all
发送输入|${CLI}:send|${DESK}:SendRaw|${WEB}:cmd: "input"|${TUI}:write|${WASM}:s7_send
中断会话|${CLI}:kill|${DESK}:SendRaw|${WEB}:id="interrupt"|${TUI}:interrupt|${WASM}:id="interrupt"
审批响应|${CLI}:approve|${DESK}:ResolveApproval|${WEB}:approval-resolve|${TUI}:approve|${WASM}:s7_approval_resolve
审批策略|${CLI}:policy|${DESK}:PolicyToggle|${WEB}:approval-policy|${TUI}:policy|${WASM}:s7_policy_refresh
安全审计|${CLI}:audit|${DESK}:Request::Audit|${WEB}:cmd: "audit"|${TUI}:audit|${WASM}:s7_audit_refresh
存储统计|${CLI}:storage|${DESK}:StorageStats|${WEB}:cmd: "storage"|${TUI}:storage|${WASM}:s7_storage_refresh
清理已退出|${CLI}:prune|${DESK}:Request::Prune|${WEB}:cmd: "prune"|${TUI}:prune|${WASM}:prune-btn
workspace继承|${CLI}:workspace|${DESK}:workspace|${WEB}:workspace|${TUI}:workspace|${WASM}:wasm-workspace
resume恢复|${CLI}:resume|${DESK}:resume|${WEB}:cmd: "resume"|${TUI}:resume|${WASM}:s7_resume
分享链接|${CLI}:share"|${DESK}:Request::Share|${WEB}:share-create|${TUI}:share-create|${WASM}:results-share
分享列表|${CLI}:share-list|${DESK}:ShareList|${WEB}:share-list|${TUI}:share-list|${WASM}:share-refresh
多设备配对|${CLI}:pair-init|${DESK}:PairingStatus|${WEB}:pair-initiate|${TUI}:pairing|${WASM}:pair-init
配置查看|${CLI}:config|${DESK}:ConfigStatus|${WEB}:cmd: "config"|${TUI}:config|${WASM}:s7_config_refresh
凭据管理|${CLI}:vault-set|${DESK}:VaultStatus|${WEB}:vault-save|${TUI}:vault|${WASM}:s7_vault_set
分享撤销|${CLI}:share-revoke|${DESK}:ShareRevoke|${WEB}:share-revoke|${TUI}:share-revoke|${WASM}:s7_share_revoke
自检doctor|${CLI}:doctor|${DESK}:Request::Doctor|${WEB}:cmd: "doctor"|${TUI}:doctor|${WASM}:s7_doctor_refresh
诊断包|${CLI}:diagnostics|${DESK}:Diagnostics|${WEB}:cmd: "diagnostics"|${TUI}:diagnostics|${WASM}:s7_diagnostics_refresh
插件列表|${CLI}:plugins|${DESK}:PluginsAndDevices|${WEB}:cmd: "plugins"|${TUI}:plugins|${WASM}:s7_plugins_refresh
多设备配对|${CLI}:pair|${DESK}:devices|${WEB}:pair-initiate|${TUI}:pairing|${WASM}:pair-init
MATRIX

# WASM 的已声明缺口（`-`）必须有说法：这些都是体积受限 / 尚未做。
# history / prune / share / 设备列表 —— WASM 是只读+基本控制的最小壳。
if [ "$fail" = "0" ]; then
  echo "（WASM 已无已声明缺口）"
fi

# 失败时不再打印 ok 行（旧写法里 item_count 的赋值被 `[ "$fail" = "0" ] &&` 短路、
# 而下一行仍会展开 ${item_count} → set -u 报 unbound variable）。
if [ "$fail" = "0" ]; then
  # 项数动态统计，避免「声称 12 项、实际 22 项」这种漂移（实测踩到）。
  item_count=$(awk '/^# 能力\|/,/^MATRIX$/' "$0" | grep -vcE '^#|^MATRIX|^$')
  echo "ok   命令可达性（${item_count} 项 × 5 端）"
fi
exit "$fail"
