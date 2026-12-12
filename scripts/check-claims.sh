#!/usr/bin/env bash
# 文档-实现一致性门禁：README 里声明的按键 / CLI 子命令必须真的存在。
#
# 动机：本项目多次出现「文档写了、代码没做」或「代码做了、文档没写」的偏差
# （iOS 已实现却仍标注占位、Cmd+Shift+U 实现后未记录等）。
# 把这些偏差变成可以用机器检查的规则。
set -euo pipefail
cd "$(dirname "$0")/.."

fail=0

# 1) CLI 子命令：README 里 chorus-cli 示例用到的命令必须存在
cli_src="crates/chorus-cli/src/main.rs"
[ -f "$cli_src" ] || { echo "缺少 $cli_src"; exit 1; }
miss=""
for cmd in $(grep -oE 'chorus-cli[^|`]*' README.md | grep -oE '\b(list|create|send|resume|resize|events|doctor|diagnostics|export-results|export-html|share|share-list|share-revoke|config|storage|agents|search|info|audit|kill|plugins|vault|pair)\b' | sort -u); do
  grep -q "\"$cmd\" =>" "$cli_src" || miss="$miss $cmd"
done
if [ -n "$miss" ]; then
  echo "FAIL README 提到但 CLI 未实现的子命令:$miss"; fail=1
else
  echo "ok   README 中的 CLI 子命令均已实现"
fi

# 2) 桌面快捷键：README 表格里的 Cmd+X 必须在 app.rs 有绑定
desktop_src="crates/chorus-desktop/src/app.rs"
miss=""
for combo in $(grep -oE '`Cmd\+[A-Za-z+]+`' README.md | tr -d '`' | sort -u); do
  key=$(printf '%s' "$combo" | sed 's/Cmd+//' | tr 'A-Z' 'a-z' | sed 's/shift+//')
  last=$(printf '%s' "$key" | grep -oE '.$')
  grep -q "\"$last\"" "$desktop_src" || miss="$miss $combo"
done
if [ -n "$miss" ]; then
  echo "FAIL README 声明但桌面未绑定的快捷键:$miss"; fail=1
else
  echo "ok   README 中的桌面快捷键均已绑定"
fi

# 3) TUI 按键：README 中列出的按键必须在 main.rs 有绑定
tui_src="crates/chorus-tui/src/main.rs"
tui_line=$(grep -oE 'TUI 对应按键：[^\n]*' README.md | head -1)
miss=""
for token in $(printf '%s' "$tui_line" | grep -oE '`[A-Za-z]+(\+[A-Za-z]+)?`' | tr -d '`'); do
  case "$token" in
    Ctrl+*)
      ch=$(printf '%s' "$token" | sed 's/Ctrl+//' | tr 'A-Z' 'a-z')
      grep -q "KeyCode::Char('$ch') if key.modifiers.contains(KeyModifiers::CONTROL)" "$tui_src" || miss="$miss $token" ;;
    [A-Za-z])
      { grep -q "KeyCode::Char('$token')" "$tui_src" || grep -q "KeyCode::Char('$(printf '%s' "$token" | tr 'A-Z' 'a-z')')" "$tui_src"; } || miss="$miss $token" ;;
  esac
done
if [ -n "$miss" ]; then
  echo "FAIL README 声明但 TUI 未绑定的按键:$miss"; fail=1
else
  echo "ok   README 中的 TUI 按键均已绑定"
fi

# 4) 平台目录状态与实际代码一致（占位目录不能声称已实现）
for dir in platforms/ios platforms/android; do
  has_code=$(find "$dir" \( -name '*.swift' -o -name '*.kt' \) 2>/dev/null | head -1)
  # 「目录清单」里该行是否标注占位（形如 `platforms/android  占位目录…`）
  listed=$(grep -E "^$dir[[:space:]]" README.md | head -1)
  says_placeholder=0
  printf '%s' "$listed" | grep -q "占位" && says_placeholder=1
  if [ -n "$has_code" ] && [ "$says_placeholder" = "1" ]; then
    echo "FAIL $dir 已有代码但目录清单仍标注占位"; fail=1
  elif [ -z "$has_code" ] && [ "$says_placeholder" = "0" ]; then
    echo "FAIL $dir 是占位目录但目录清单未说明: ${listed:-（缺失该行）}"; fail=1
  fi
done
[ "$fail" = "0" ] && echo "ok   平台目录状态与 README 一致"

exit "$fail"
