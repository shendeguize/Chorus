#!/usr/bin/env bash
# 设计方向核对：产品定位是「弱代码、强对话与成果展示」。
# 这条方向必须在界面上可验证，而不是只写在文档里。
#
# 五项判据（每项都能在代码里找到对应实现）：
#   1. 对话区默认占主区（flex_1，非固定窄栏）
#   2. 成果栏默认折叠 —— 有意为之的「对话优先」
#   3. 折叠时侧栏仍有 ✓ 成果徽章 —— 否则「强成果」变成「看不见成果」
#   4. 代码块有独立底色（CODE_BG）—— 与正文视觉分离，代码淡出
#   5. 成果栏有快捷键展开（Cmd+J）且已写进 README
set -uo pipefail
cd "$(dirname "$0")/.."

APP=crates/chorus-desktop/src/app.rs
fail=0
ok() { echo "  ok   $1"; }
bad() { echo "  FAIL $1"; fail=1; }

[ -f "$APP" ] || { echo "缺少 $APP"; exit 1; }

# 1) 对话区占主区
grep -q 'id("conversation")' "$APP" && ok "对话区独立且占主区" || bad "找不到对话区"
# 2) 成果栏默认折叠（对话优先）
grep -q 'right_collapsed: true' "$APP" && ok "成果栏默认折叠（对话优先）" || bad "成果栏未默认折叠"
# 3) 折叠时仍有成果徽章
grep -q 'health.results > 0' "$APP" && grep -q 'RESULT_OK_BG' "$APP" \
  && ok "折叠时侧栏仍显示 ✓ 成果徽章" || bad "成果栏折叠后看不到成果数"
# 4) 代码块独立底色
grep -q 'CODE_BG' "$APP" && ok "代码块有独立底色（与正文分离）" || bad "代码块无独立视觉处理"
# 5) 快捷键已文档化
grep -q 'Cmd+B.*Cmd+J\|Cmd+J' README.md && ok "成果栏快捷键已写进 README" || bad "README 未说明成果栏快捷键"

[ "$fail" = "0" ] && echo "ok   设计方向「弱代码、强对话与成果」五项判据均成立"
exit "$fail"
