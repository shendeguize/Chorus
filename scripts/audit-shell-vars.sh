#!/usr/bin/env bash
# 检测「变量紧邻非 ASCII 字符却没加花括号」的写法。
#
# 背景：`echo "…（$var）"` 里 shell 会把 `var）` 整体当成变量名 → unbound variable。
# 本项目为此踩了 **10 次**（每次都是同一个写法），所以做成自动检查。
#
# 判据：在双引号字符串里出现 `$name` 后面紧跟非 ASCII 字符（中文/全角标点等），
# 且不是 `${name}` 或 `$1` 这类特殊形式。
set -uo pipefail
cd "$(dirname "$0")/.."

python3 - <<'PY'
import pathlib, re, sys

BAD = re.compile(r'\$([A-Za-z_][A-Za-z0-9_]*)(?=[^\x00-\x7F])')
hits = []
for f in sorted(pathlib.Path('scripts').glob('*.sh')):
    for no, line in enumerate(f.read_text(errors='replace').split('\n'), 1):
        # 跳过纯注释行（注释里的示例不影响执行）
        if line.lstrip().startswith('#'):
            continue
        for m in BAD.finditer(line):
            hits.append(f"{f}:{no}: ${m.group(1)} 后紧跟非 ASCII 字符 → 需写成 ${{{m.group(1)}}}")
if hits:
    print("FAIL 变量紧邻中文/全角字符，需加花括号：")
    for h in hits:
        print("  " + h)
    sys.exit(1)
print("ok   Shell 变量未出现「紧邻非 ASCII 字符」的写法")
PY
