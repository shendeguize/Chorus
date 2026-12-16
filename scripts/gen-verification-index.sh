#!/usr/bin/env bash
# 从 verification-log.md 的标题重新生成 verification-log-index.md。
#
# 背景（v0.9.150）：索引是 2026-12-11 手工建的一份「264 条 / 7 个主题」的静态列表，
# 之后 393 条新验证记录从未补进去 —— 索引停在 264 条而日志已有 657 条，
# README 与 status-snapshot 也跟着写「264 条」。无人校验的数字就是这么烂掉的。
#
# 现在索引改为**从日志标题生成的日期分组列表**，可重复生成、可被门禁比对。
# 用法：
#   ./scripts/gen-verification-index.sh          # 重新生成
#   ./scripts/gen-verification-index.sh --check  # 只检查是否最新（CI/门禁用）
set -euo pipefail
cd "$(dirname "$0")/.."

mode=${1:-write}
python3 - "$mode" <<'PY'
import re, sys, pathlib

log = pathlib.Path('docs/plan/verification-log.md').read_text()
idx_path = pathlib.Path('docs/plan/verification-log-index.md')

heads = re.findall(r'^## (V-[^\n]+)$', log, re.M)
from collections import OrderedDict
groups = OrderedDict()
for h in heads:
    m = re.match(r'V-(\d{4}-\d{2}-\d{2})-', h)
    date = m.group(1) if m else '未知'
    groups.setdefault(date, []).append(h)

out = ['# 验证日志索引', '',
       f'共 **{len(heads)}** 条验证记录（按日期分组，由 `scripts/gen-verification-index.sh` 生成，**不要手工编辑**）。',
       '完整内容见 [verification-log.md](verification-log.md)。', '']
for date, items in groups.items():
    out.append(f'## {date}（{len(items)} 条）')
    out.append('')
    for h in items:
        out.append(f'- {h}')
    out.append('')
text = '\n'.join(out).rstrip('\n') + '\n'

if sys.argv[1] == '--check':
    cur = idx_path.read_text() if idx_path.exists() else ''
    if cur != text:
        print('FAIL verification-log-index.md 不是最新的（请跑 ./scripts/gen-verification-index.sh）')
        sys.exit(1)
    print(f'ok   验证日志索引与日志一致（{len(heads)} 条，{len(groups)} 个日期）')
else:
    idx_path.write_text(text)
    print(f'generated {idx_path} ({len(heads)} 条，{len(groups)} 个日期)')
PY
