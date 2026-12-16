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

# 3b) 「提示被检测到」不等于「提示被显示」。
#     实测 v0.9.154：桌面端有 detect_hint 的调用（所以旧的矩阵能过），但
#     prompt_hint 只在 Cmd+Shift+U 复制 URL 时用过，**界面上从不渲染**；
#     而且流式 PtyChunk 路径不做检测（只在订阅回放时检测一次）。
#     这里要求桌面端必须有渲染 prompt_hint 的分支（else if let Some(hint) = &self.prompt_hint）。
if ! grep -qF 'else if let Some(hint) = &self.prompt_hint' "$DESK"; then
  echo "FAIL 桌面：prompt_hint 有检测但没在界面上渲染（用户看不到信任/登录提示）"
  fail=1
fi
# 流式 PtyChunk 路径也必须检测（否则运行中才出现的提示看不到）
if ! grep -qF 'Event::PtyChunk' "$DESK"; then
  echo "FAIL 桌面：缺 PtyChunk 处理"; fail=1
fi

# 4) 「日志已压缩」提示必须在四端都存在。
#    实测 v0.9.145：WASM 的 on_ws_binary 用 `_ => {}` 把 LogTruncated 静默丢掉 ——
#    TUI/桌面/Web 都告诉用户「历史已压缩」，只有 WASM 什么都不说。
#    这类「三端有、第四端没有」的缺口 check-parity 也不覆盖（它只列 TUI/桌面/Web）。
for pair in "TUI:crates/chorus-tui/src/app.rs:历史日志已压缩" \
            "桌面:crates/chorus-desktop/src/app.rs:日志已压缩" \
            "Web:crates/chorus-daemon/web/index.html:历史被压缩" \
            "WASM:crates/chorus-wasm/src/lib.rs:历史日志已压缩"; do
  label="${pair%%:*}"; rest="${pair#*:}"; file="${rest%%:*}"; needle="${rest#*:}"
  if ! grep -qF "${needle}" "${file}" 2>/dev/null; then
    echo "FAIL ${label}: 缺少「日志已压缩」提示（${file} 中未找到「${needle}」）"
    fail=1
  fi
done
# WASM 的事件分派必须显式匹配 LogTruncated（不能落到 `_ => {}`）
if ! grep -qF "Event::LogTruncated" crates/chorus-wasm/src/lib.rs; then
  echo "FAIL WASM 的事件分派未处理 LogTruncated（会静默丢掉「历史已压缩」）"
  fail=1
fi

# 5) CLI 前置提示（信任/登录）必须在四端都有「用户可见」的渲染。
#    实测 v0.9.155：WASM 页完全没有这类提示（TUI 状态栏 / 桌面横幅 / Web #prompt-hint 都有）。
#    这一项只看「有没有显示这个提示的 DOM/分支」，不是只看 detect 函数是否存在。
for pair in "TUI:crates/chorus-tui/src/app.rs:prompt_hint_active" \
            "桌面:crates/chorus-desktop/src/app.rs:else if let Some(hint) = &self.prompt_hint" \
            "Web:crates/chorus-daemon/web/index.html:id=\"prompt-hint\"" \
            "WASM:crates/chorus-wasm/www/index.html:id=\"prompt-hint\""; do
  label="${pair%%:*}"; rest="${pair#*:}"; file="${rest%%:*}"; needle="${rest#*:}"
  if ! grep -qF "${needle}" "${file}" 2>/dev/null; then
    echo "FAIL ${label}: 缺少 CLI 前置提示（信任/登录）的界面渲染（${file} 中未找到「${needle}」）"
    fail=1
  fi
done

# 6) 静默提示 / 断连提示必须在四端都有（v0.9.156 实测：WASM 页两者皆无）。
#    静默提示：>=20s 显示「已静默」、>=180s 说「可能已卡住」；
#    断连提示：连接断开时告诉用户「正在重连」，不让界面看起来像卡死。
for pair in "TUI 静默:crates/chorus-tui/src/app.rs:可能已卡住" \
            "桌面 静默:crates/chorus-desktop/src/app.rs:可能已卡住" \
            "Web 静默:crates/chorus-daemon/web/index.html:可能已卡住" \
            "WASM 静默:crates/chorus-wasm/www/index.html:可能已卡住" \
            "TUI 断连:crates/chorus-tui/src/main.rs:daemon 连接断开" \
            "桌面 断连:crates/chorus-desktop/src/app.rs:daemon 连接断开" \
            "Web 断连:crates/chorus-daemon/web/index.html:连接断开" \
            "WASM 断连:crates/chorus-wasm/www/index.html:连接断开"; do
  label="${pair%%:*}"; rest="${pair#*:}"; file="${rest%%:*}"; needle="${rest#*:}"
  if ! grep -qF "${needle}" "${file}" 2>/dev/null; then
    echo "FAIL ${label}: 缺少该提示（${file} 中未找到「${needle}」）"
    fail=1
  fi
done

# 7) 会话中断入口必须在四端都有（v0.9.157 实测：WASM 页之前没有 interrupt 按钮）。
#    Web/WASM 需要有「再点确认中断」二次确认（破坏性操作不能一点就发 Ctrl+C）。
#    TUI/桌面端是键盘原语（Ctrl+C / 裸按键转发），用各自的入口标志。
for pair in \
  "TUI 中断:crates/chorus-tui/src/app.rs:Some(vec![0x03])" \
  "桌面 中断:crates/chorus-desktop/src/app.rs:Request::SendRaw" \
  "Web 中断:crates/chorus-daemon/web/index.html:id=\"interrupt\"" \
  "WASM 中断:crates/chorus-wasm/www/index.html:id=\"interrupt\""; do
  label="${pair%%:*}"; rest="${pair#*:}"; file="${rest%%:*}"; needle="${rest#*:}"
  if ! grep -qF "${needle}" "${file}" 2>/dev/null; then
    echo "FAIL ${label}: 缺少会话中断入口（${file} 中未找到「${needle}」）"
    fail=1
  fi
done
for pair in "Web 中断二次确认:crates/chorus-daemon/web/index.html:再点确认中断" \
            "WASM 中断二次确认:crates/chorus-wasm/www/index.html:再点确认中断"; do
  label="${pair%%:*}"; rest="${pair#*:}"; file="${rest%%:*}"; needle="${rest#*:}"
  if ! grep -qF "${needle}" "${file}" 2>/dev/null; then
    echo "FAIL ${label}: 中断没有二次确认（${file} 中未找到「${needle}」）"
    fail=1
  fi
done

# 失败时不能再打印 ok 行，也不能让 item_count 未赋值就展开（set -u 会报 unbound variable）。
if [ "$fail" = "0" ]; then
  item_count=$(awk '/^# 提示类别\|/,/^MATRIX$/' "$0" | grep -vcE '^#|^MATRIX|^$')
  echo "ok   用户提示一致性（${item_count} 类 × 3 端 + 四端检查）"
fi
exit "$fail"
