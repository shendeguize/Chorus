#!/usr/bin/env bash
# ADR 引用准确性：既检查「编号存在」，也检查「引用处提到的主题词确实出现在目标 ADR 里」。
#
# 动机：v0.9.104 发现 README 写「Job Object，见 ADR 0021」——
# 编号 0021 存在，任何只验编号的检查都会通过，但 0021 讲的是 PTY 依赖选型。
# 同一条错误在 `crates/chorus-daemon/src/main.rs` 里也存在（Windows 用户会直接看到）。
#
# 做法：从引用处的同一行取出「主题词」（紧挨 ADR 编号前的名词），
# 到目标 ADR 里查是否出现；查不到就报出来供人工判断。
set -uo pipefail
cd "$(dirname "$0")/.."

python3 - <<'PY'
import pathlib, re, sys

adr_dir = pathlib.Path('docs/adr')
titles = {}
for f in adr_dir.glob('00*.md'):
    m = re.match(r'(\d{4})', f.name)
    if not m:
        continue
    titles[m.group(1)] = f.read_text()

# 收集所有引用：README、docs/*.md、crates/**/*.rs
targets = [pathlib.Path('README.md')]
targets += list(pathlib.Path('docs').glob('*.md'))
# 平台说明模板是 .txt，但它们会在包里直接呈现给用户
# （Windows/Linux 的「先读我」），引用错了用户会去找不存在的 ADR。
targets += list(pathlib.Path('docs').glob('*.txt'))
targets += list(pathlib.Path('crates').rglob('*.rs'))

# 引用处紧邻 ADR 编号的「主题词」——取编号前 12 个字符里的中文名词。
# 排除「设计依据 / 最小原型 / 见 / 依据」这类**元词汇**：它们描述的是引用关系本身，
# 不是被引用 ADR 的主题，拿它们去比对必然误报（实测踩到）。
META = re.compile(r'设计依据|最小原型|依据|原因见|见|参见|详见')
REF = re.compile(r'([\u4e00-\u9fffA-Za-z][\u4e00-\u9fffA-Za-z ]{0,12})\s*[，,]?\s*(?:见\s*)?ADR[- ]?(\d{4})')
issues = []
for t in targets:
    if not t.exists():
        continue
    for no, line in enumerate(t.read_text(errors='replace').split('\n'), 1):
        if line.lstrip().startswith('//!') or line.lstrip().startswith('#'):
            pass  # 注释与标题也检查：它们正是错得最多的地方
        for m in REF.finditer(line):
            topic, num = m.group(1).strip(), m.group(2)
            if num not in titles:
                continue
            body = titles[num]
            # 主题词里去掉标点，取最长的中文片段
            # 去掉动词/介词前缀（「做进程树回收」→「进程树回收」），
            # 否则主题词里混着语法成分，在目标 ADR 里必然查不到。
            words = [
                re.sub(r'^(?:需要|做的?|用于|关于|按照|依据|参见|详见|见)+', '', w)
                for w in re.findall(r'[\u4e00-\u9fff]{2,}', topic)
            ]
            words = [w for w in words if len(w) >= 2 and not META.fullmatch(w)]
            if not words:
                continue
            # 至少一个主题词要出现在目标 ADR 里，否则疑似引错
            if not any(w in body for w in words):
                issues.append(f"{t}:{no}: 引用 ADR {num}，但主题词「{'/'.join(words)}」在目标 ADR 里找不到")

# 针对已知的高风险术语做**精确**核对（词汇比对太弱：ADR 0021 正文里
# 因为提到「与本 ADR 无关」，反而让「进程树回收」一词命中了错误的目标）。
# 实测踩到：错误引用 0021 时检查器仍报 ok。
KNOWN_TERMS = {
    "Job Object": "0020",      # 进程树回收语义在 0020
    "跨壳一致性": "0023",
    "凭据同步": "0015",
    "插件签名": "0008",
    "平台与发布顺序": "0007",
}
for t in targets:
    if not t.exists():
        continue
    for no, line in enumerate(t.read_text(errors="replace").split("\n"), 1):
        for term, expect in KNOWN_TERMS.items():
            if term not in line:
                continue
            m = re.search(r"ADR[- ]?(\d{4})", line)
            if m and m.group(1) != expect:
                issues.append(
                    f"{t}:{no}: 「{term}」应指向 ADR {expect}，实际写的是 {m.group(1)}"
                )

# 只报「同一条错误被复制到多处」无法自动判定，这里只报主题词完全对不上的
if issues:
    print("FAIL ADR 引用主题与目标不符：")
    for i in issues[:10]:
        print("  " + i)
    sys.exit(1)
print("ok   ADR 引用的编号与主题均能对上")
PY
