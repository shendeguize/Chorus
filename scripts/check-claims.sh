#!/usr/bin/env bash
# 文档-实现一致性门禁：README 里声明的按键 / CLI 子命令必须真的存在。
#
# 动机：本项目多次出现「文档写了、代码没做」或「代码做了、文档没写」的偏差
# （iOS 已实现却仍标注占位、Cmd+Shift+U 实现后未记录等）。
# 把这些偏差变成可以用机器检查的规则。
set -euo pipefail
cd "$(dirname "$0")/.."

fail=0

# 1) CLI 子命令：README 里的 chorus-cli 调用（bash 代码块）必须真的实现。
#    **不能白名单**：旧版用 `grep -oE '...(list|create|...|pair)\b'` —— 只匹配**
#    已知的**子命令名，于是在 README 里写一个不存在的 `boguscmd` 也照样 OK
#    （v0.9.169 实测）。第 5 节对 getting-started 早就用的是「真提取 + 逐个比对」，
#    这里改成同一做法。
cli_src="crates/chorus-cli/src/main.rs"
[ -f "$cli_src" ] || { echo "缺少 $cli_src"; exit 1; }
miss=$(python3 - README.md "$cli_src" <<'PY'
import pathlib, re, sys
readme, src = pathlib.Path(sys.argv[1]).read_text(), pathlib.Path(sys.argv[2]).read_text()
cmds = set()
for block in re.findall(r"```bash\n(.*?)```", readme, re.S):
    block = block.replace("\\\n", " ")   # 反斜杠续行（README:78 有）
    for line in block.split("\n"):
        line = line.strip()
        if not line:
            continue
        toks = line.split()
        idx = next((k for k, t in enumerate(toks) if t.endswith("chorus-cli")), None)
        if idx is None:
            continue
        i = idx + 1
        while i < len(toks) and toks[i].startswith("-"):
            i += 2 if i + 1 < len(toks) and not toks[i + 1].startswith("-") else 1
        if i < len(toks) and re.fullmatch(r"[a-z][a-z-]+", toks[i]):
            cmds.add(toks[i])
missing = sorted(c for c in cmds if f'"{c}" =>' not in src)
if missing:
    print(" ".join(missing))
PY
)
if [ -n "$miss" ]; then
  echo "FAIL README 提到但 CLI 未实现的子命令:$miss"; fail=1
else
  echo "ok   README 中的 CLI 子命令均已实现"
fi

# 2) 桌面快捷键：README 表格里的 Cmd+X 必须**带修饰键**真的绑定在 app.rs 里。
#    旧检查只 grep `"x"`（最后一个字母出现即可）→ 实测造一个假的
#    `Cmd+Shift+X` 也通过（因为 app.rs 里有普通键 "x" 的字面量）。
#    现在逐组合解析：Cmd+ → modifiers.platform，Shift+ → modifiers.shift，
#    并且要求同一行/同一条件里出现 key == "x"（或 "x" if ... platform 形式）。
python3 - <<'PY' || fail=1
import re, pathlib, sys
src = pathlib.Path('crates/chorus-desktop/src/app.rs').read_text()
lines = src.split('\n')
readme = pathlib.Path('README.md').read_text()
combos = sorted(set(re.findall(r'`Cmd\+[A-Za-z+/]+`', readme)))
bad = []
for combo in combos:
    raw = combo.strip('`')
    parts = raw.split('+')
    # 例：Cmd+Shift+X → parts=['Cmd','Shift','X']。Cmd 即 platform 修饰键。
    mods = [p.lower() for p in parts[1:-1]]
    if parts[0].lower() == 'cmd':
        mods = ['platform'] + mods
    key = parts[-1].lower()
    # 允许的「按键出现」形式：key == "x" | "x" if ...platform | zoom 的 "=" | "+" / "0" 分支
    if key in ('+', '-') or key == '0':
        ok = ('modifiers.platform' in src and ('"=" | "+"' in src or '"0"' in src))
    elif 'shift' in mods and 'platform' in mods:
        # 需要 platform && shift 条件里出现 key == "x"（同一行）
        ok = any(('modifiers.platform' in l and 'modifiers.shift' in l
                  and '!event.keystroke.modifiers.platform' not in l
                  and (f'key == "{key}"' in l or f'"{key}" if' in l)) for l in lines)
    elif 'platform' in mods:
        # 否定形式 `!event.keystroke.modifiers.platform` 不算（v0.9.168 实测 Cmd+F 曾误通过）
        ok = any(('modifiers.platform' in l and 'modifiers.shift' not in l
                  and '!event.keystroke.modifiers.platform' not in l
                  and (f'key == "{key}"' in l or f'"{key}" if' in l)) for l in lines)
    else:
        ok = True  # 其它形态（无 Cmd）不归这里管
    if not ok:
        bad.append(combo)
if bad:
    print("FAIL README 声明但桌面未**带相应修饰键**绑定的快捷键: " + " ".join(bad))
    sys.exit(1)
print(f"ok   README 中的桌面快捷键均已带修饰键绑定（{len(combos)} 个组合）")
PY

# 3) TUI 按键：README 中列出的按键必须在 main.rs 有绑定
tui_src="crates/chorus-tui/src/main.rs"
# 这一段按键说明在 README 里是**三行**（折行写）。原先用
# `grep -oE 'TUI 对应按键：[^\n]*'` —— 但在 POSIX ERE 里 `[^\n]` 是
# 「不是反斜杠也不是字母 n」，不是「到行尾」；它在第一行的 `agent` 的 `n` 处截断，
# 结果只抓到 `a` 一个键（17 个键里 1 个）—— 其余 12 个键的校验从未生效（v0.9.167 实测）。
# 改成用 awk 把「TUI 对应按键：」开始、到空行结束的整段拼起来。
tui_line=$(awk '/^TUI 对应按键：/{f=1} f&&NF==0{exit} f' README.md | tr '\n' ' ')
miss=""
# 提取出的键数：README 那段现在是 13 个。若提取坏了（如上一版 [^\n] 那样只抓到 1 个）
# 就报出来 —— 不能「只查 1 个键」还打印「均已绑定」（v0.9.167 实测）。
tui_keys=$(printf '%s' "$tui_line" | grep -oE '`[A-Za-z]+(\+[A-Za-z]+)?`' | tr -d '`')
tui_key_count=$(printf '%s\n' "$tui_keys" | grep -cE '.')
if [ "$tui_key_count" -lt 5 ]; then
  echo "FAIL README 的 TUI 按键表只提取到 ${tui_key_count} 个键（提取可能被截断；那段有十几项）"
  fail=1
fi
for token in $tui_keys; do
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
  listed=$(grep -E "^${dir}[[:space:]]" README.md | head -1)
  says_placeholder=0
  printf '%s' "$listed" | grep -q "占位" && says_placeholder=1
  if [ -n "$has_code" ] && [ "$says_placeholder" = "1" ]; then
    echo "FAIL $dir 已有代码但目录清单仍标注占位"; fail=1
  elif [ -z "$has_code" ] && [ "$says_placeholder" = "0" ]; then
    echo "FAIL $dir 是占位目录但目录清单未说明: ${listed:-（缺失该行）}"; fail=1
  fi
done
[ "$fail" = "0" ] && echo "ok   平台目录状态与 README 一致"

# 5) 上手文档里的 CLI 命令必须真实存在（避免写出跑不通的教程）
#
# 注意：不能用白名单（只查已知命令），那会漏掉「文档瞎写了一个命令」的情况。
# 这里提取文档里 chorus-cli 后面紧跟的第一个非选项词，逐个核对是否实现。
guide="docs/getting-started.md"
if [ -f "$guide" ]; then
  # 只在 bash 代码块里、行首（可含缩进）为 chorus-cli 的行上提取第一个子命令
  miss=$(python3 - "$guide" crates/chorus-cli/src/main.rs <<'PY'
import pathlib, re, sys
guide, src = pathlib.Path(sys.argv[1]).read_text(), pathlib.Path(sys.argv[2]).read_text()
cmds = set()
for block in re.findall(r"```bash\n(.*?)```", guide, re.S):
    for line in block.split("\n"):
        line = line.strip()
        if not line.startswith("chorus-cli"):
            continue
        tokens = line.split()[1:]
        # 跳过全局选项及其取值
        i = 0
        while i < len(tokens) and tokens[i].startswith("--"):
            i += 2 if i + 1 < len(tokens) and not tokens[i + 1].startswith("--") else 1
        if i < len(tokens) and re.fullmatch(r"[a-z][a-z-]+", tokens[i]):
            cmds.add(tokens[i])
missing = sorted(c for c in cmds if f'"{c}" =>' not in src)
if missing:
    print(" ".join(missing))
PY
)
  if [ -n "$miss" ]; then
    echo "FAIL 上手文档引用了不存在的 CLI 命令:$miss"; fail=1
  else
    echo "ok   上手文档中的 CLI 命令均已实现"
  fi
fi

# 6) CHANGELOG 里引用的仓库文件必须存在（裸文件名允许在标准目录内解析）。
#    CHANGELOG 是公开承诺，引用一个不存在的脚本会让人以为有那个能力。
python3 - <<'PY' || fail=1
import pathlib, re, subprocess, sys
text = pathlib.Path('CHANGELOG.md').read_text()
paths = set(re.findall(r'`([a-zA-Z0-9_./-]+\.(?:sh|rs|md|toml|html|yml))`', text))
def resolve(p):
    if pathlib.Path(p).exists():
        return True
    if '/' in p:
        return False
    for d in ('scripts', 'crates', 'docs', 'docs/plan', 'docs/adr', '.github/workflows'):
        out = subprocess.run(['find', d, '-name', p, '-print', '-quit'],
                             capture_output=True, text=True).stdout.strip()
        if out:
            return True
    return False
# meta.json / *.json 属于运行时产物，不是仓库文件
missing = sorted(p for p in paths
                 if not p.startswith('/') and '*' not in p
                 and not p.endswith('.json') and not resolve(p))
if missing:
    print(f"FAIL CHANGELOG 引用了不存在的文件: {' '.join(missing)}")
    sys.exit(1)
print(f"ok   CHANGELOG 引用的文件均存在（{len(paths)} 个路径）")
PY

# 7) 文档里的 `--to <文件>` 扩展名必须与真实输出格式一致。
#    实测踩到：getting-started 写 `diagnostics --to diag.zip`，
#    而该命令写入的是 JSON 文本，用户按 zip 解压会失败。
python3 - <<'PY' || fail=1
import pathlib, re, sys
issues = []
# 命令 → 真实输出格式
FORMATS = {
    "diagnostics": ("json", {"json"}),
    "export-html": ("html", {"html", "htm"}),
}
for doc in ("docs/getting-started.md", "docs/RELEASE-NOTES-HEADER.md"):
    path = pathlib.Path(doc)
    if not path.exists():
        continue
    for line in path.read_text().split("\n"):
        for cmd, (fmt, ok_ext) in FORMATS.items():
            if cmd not in line or "--to" not in line:
                continue
            # 只取「像文件路径」的那一段：允许字母数字/斜杠/点/横线，
            # 避免把反引号、中文括号、加粗标记一起吞进来（实测踩到）。
            m = re.search(r"--to\s+([A-Za-z0-9_./-]+\.[A-Za-z0-9]+)", line)
            if not m:
                continue
            target = m.group(1)
            ext = target.rsplit(".", 1)[-1].lower() if "." in target else ""
            if ext and ext not in ok_ext:
                issues.append(f"{doc}: `{cmd} --to {target}` 扩展名 .{ext} 与真实格式 {fmt} 不符")
if issues:
    for i in issues:
        print("FAIL " + i)
    sys.exit(1)
print("ok   文档中 --to 的文件扩展名与输出格式一致")
PY

exit "$fail"
