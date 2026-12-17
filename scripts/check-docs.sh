#!/usr/bin/env bash
# 文档事实校验：把 README/方案清单里的数字与仓库实际状态比对，防止口径漂移。
set -uo pipefail

if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
cd "$(dirname "$0")/.."

fail=0

# 测试里的 AcpSession::spawn 不得裸用 expect：
# ACP 的 session/new 要向上游确认模型，API 抖 (实测 "API error: 500
# providers query failed") 会让测试随机红 —— 本项目为此改了 4 次（v0.9.86、
# v0.9.123、v0.9.126…），因为每次都只修了「当前失败的那一个」。
# 注意：`grep` 是逐行输出的，而 `AcpSession::spawn(...)` 与 `.expect("启动 ACP")`
# 往往**不在同一行**（多行链式调用）—— 逐行管道匹配不到（反向验证时才发现）。
# 这里用「同一个文件里是否同时出现两者」判断。
# 注意：在 `set -o pipefail` 下，`xargs` 遇到没有匹配的输入会返回非零，
# 整个管道就被判成「未命中」—— 反向验证时才发现门禁一直没生效。
# 改用显式循环，不依赖管道退出码。
acp_bare=""
for f in crates/*/tests/*.rs; do
  [ -f "$f" ] || continue
  grep -q "AcpSession::spawn" "$f" 2>/dev/null || continue
  grep -q 'expect("启动 ACP")' "$f" 2>/dev/null && acp_bare="$acp_bare $f"
done
if [ -n "$acp_bare" ]; then
  echo "FAIL 测试里 AcpSession::spawn 裸用 expect（上游 API 抖动会随机红）:${acp_bare}"
  fail=1
else
  echo "ok   测试里的 ACP spawn 都有跳过保护"
fi

report() {
  if [ "$2" = "$3" ]; then
    echo "ok   $1: 文档=$2 实际=$3"
  else
    echo "FAIL $1: 文档=$2 实际=$3"
    fail=1
  fi
}

# 测试可能尚未编译（CI 的 docs job 只 build 二进制时就会这样）。
# 取不到任何测试说明**环境没准备好**，而不是「实际 0 个测试」——
# 后者会让文档核对给出误导性的失败（CI 上实测踩到）。
#
# Linux 上 chorus-desktop 编译不过（gpui 依赖，见 ADR 0013），

# 所以在那些平台设置 CHORUS_SKIP_DESKTOP_TESTS=1，让本项跳过而不是误报。
if [ "${CHORUS_SKIP_DESKTOP_TESTS:-0}" = "1" ]; then
  tests_actual=""
  echo "提示：CHORUS_SKIP_DESKTOP_TESTS=1，跳过单元/集成测试数核对"
else
  tests_actual=$(cargo test --workspace -- --list 2>/dev/null | grep -c ": test$" || true)
  if [ "${tests_actual:-0}" -eq 0 ]; then
    echo "提示：未取到测试列表（测试可能未编译）。先跑 cargo test --workspace --no-run"
  fi
fi
e2e_actual=$(grep -cE '^  .*\./scripts/e2e-.*\.sh' scripts/ci.sh || true)
adr_last=$(ls docs/adr/ | grep -oE '^0[0-9]{3}' | grep -v '^0000$' | sort | tail -1)
adr_count=$(ls docs/adr/ | grep -E '^0[0-9]{3}-' | grep -v '^0000' | wc -l | tr -d ' ')

tests_doc=$(grep -oE '\*\*[0-9]+ 个测试\*\*' README.md | grep -oE '[0-9]+' | head -1)
e2e_doc=$(grep -oE '\*\*[0-9]+ 组 E2E\*\*' README.md | grep -oE '[0-9]+' | head -1)
adr_doc=$(grep -oE 'docs/adr +架构决策记录（0001–[0-9]{4}）' README.md | grep -oE '[0-9]{4}' | tail -1)
decisions_doc=$(grep -oE '[0-9]+ 项已确认决策' docs/plan/chorus-solution.md | grep -oE '[0-9]+' | head -1)

e2e_scripts_actual=$(ls scripts/e2e-*.sh | wc -l | tr -d ' ')
e2e_scripts_doc=$(grep -cE '^\| `e2e-[a-z0-9-]+\.sh`' docs/plan/e2e-coverage.md || true)

[ -n "${tests_actual:-}" ] && report "单元/集成测试数" "${tests_doc:-?}" "$tests_actual"
report "E2E 覆盖矩阵条目" "${e2e_scripts_doc:-?}" "$e2e_scripts_actual"
report "E2E 组数" "${e2e_doc:-?}" "$e2e_actual"
# README 里还有一处括号写法「（N 个脚本，含运行方式与覆盖点）」指向 E2E 覆盖矩阵 ——
# 上面的 report 只抓 `**N 组 E2E**` 与矩阵条目，**抓不到这种括号写法**。
# 实测：README:61 长期写「81 个脚本」而实际 90（同文件第 37 行的 90 组是对的）。
# 只取括号内紧贴「个脚本」的那个数：路径里的 `.md` 会带出别的数字（实测提取到「2 90」）
script_claims=$(grep -oE '（[0-9]+ 个脚本' README.md | grep -oE '[0-9]+' || true)
if [ -n "$script_claims" ]; then
  for n in $script_claims; do
    if [ "$n" != "$e2e_actual" ]; then
      echo "FAIL README 里「${n} 个脚本」与实际 E2E 数 ${e2e_actual} 不符"
      fail=1
    fi
  done
  [ "$fail" = "0" ] && echo "ok   README 的 E2E 脚本数（${script_claims}）与实际一致"
fi
report "ADR 范围末位" "${adr_doc:-?}" "${adr_last:-?}"
report "ADR 决策数" "${decisions_doc:-?}" "$adr_count"

# README 技术断言（面向用户，比 ADR 更容易误导）
if [ -x scripts/check-claims-readme.sh ]; then
  if ! ./scripts/check-claims-readme.sh >/tmp/chorus-rm-claims.log 2>&1; then
    echo "FAIL README 技术断言:"; cat /tmp/chorus-rm-claims.log; fail=1
  else
    tail -1 /tmp/chorus-rm-claims.log
  fi
fi

# ADR 与实现一致（声称的技术必须有对应代码）
if [ -x scripts/check-adr.sh ]; then
  if ! ./scripts/check-adr.sh >/tmp/chorus-adr.log 2>&1; then
    echo "FAIL ADR 与实现不一致:"; cat /tmp/chorus-adr.log; fail=1
  else
    tail -1 /tmp/chorus-adr.log
  fi
fi

# 平台限制告知：README 声明 Windows daemon 未实现时，发布包里必须有对应的显眼说明，
# 否则用户解压后双击 exe 会以为下载坏了。
if grep -q "Windows 上 daemon 尚未实现" README.md; then
  if ! grep -q "WINDOWS-NOT-READY" .github/workflows/release.yml; then
    echo "FAIL README 声明 Windows 不可用，但 release 打包未附带说明文件"; fail=1
  elif [ ! -f docs/WINDOWS-NOT-READY.txt ]; then
    echo "FAIL 缺少 docs/WINDOWS-NOT-READY.txt"; fail=1
  else
    echo "ok   Windows 限制已随包附带说明"
  fi
fi

# 同理：README 声明 Linux 无桌面壳时，Linux 包必须附带「怎么用」的说明。
if grep -q "Linux 上没有桌面壳" README.md; then
  if ! grep -q "LINUX-NO-DESKTOP" .github/workflows/release.yml; then
    echo "FAIL README 声明 Linux 无桌面壳，但 release 打包未附带说明文件"; fail=1
  elif [ ! -f docs/LINUX-NO-DESKTOP.txt ]; then
    echo "FAIL 缺少 docs/LINUX-NO-DESKTOP.txt"; fail=1
  else
    echo "ok   Linux 无桌面壳已随包附带说明"
  fi
fi

# macOS .app 必须自带 daemon：桌面壳在自己所在目录找 chorus-daemon 自动拉起，
# 只打 desktop 的话用户双击后后端起不来（实测踩到）。另需带首次打开说明（ad-hoc 会被 Gatekeeper 拦）。
if [ -f scripts/build-macos-app.sh ]; then
  if ! grep -q 'cp "$daemon_bin" "$app/Contents/MacOS/chorus-daemon"' scripts/build-macos-app.sh; then
    echo "FAIL macOS .app 打包未包含 chorus-daemon（双击后无法拉起后端）"; fail=1
  elif [ ! -f docs/MACOS-FIRST-OPEN.txt ]; then
    echo "FAIL 缺少 docs/MACOS-FIRST-OPEN.txt（ad-hoc 签名需要首次打开说明）"; fail=1
  else
    echo "ok   macOS .app 自带 daemon 且带首次打开说明"
  fi
fi

# Linux 发布产物的 glibc 下限：构建机版本会写进二进制。
# ubuntu-latest（24.04）产出的二进制要求 GLIBC_2.39，Ubuntu 22.04 / Debian 12 跑不了（实测）。
# 因此构建必须用 ubuntu-22.04，且 README 必须写明前提。
if grep -q "x86_64-unknown-linux-gnu" .github/workflows/release.yml; then
  if ! grep -q "ubuntu-22.04" .github/workflows/release.yml; then
    echo "FAIL Linux 发布构建未固定在 ubuntu-22.04（会抬高 glibc 下限）"; fail=1
  elif ! grep -q "glibc" README.md; then
    echo "FAIL README 未写明 Linux 产物的 glibc 前提"; fail=1
  else
    echo "ok   Linux 产物 glibc 下限受控且已写明前提"
  fi
fi

# 发布页正文必须有下载指引：只有 generate_release_notes 的话，
# 用户看到的是 5 个名字相似的 tar.gz 加一行 changelog 链接（实测如此）。
if grep -q "action-gh-release" .github/workflows/release.yml; then
  if ! grep -q "RELEASE-NOTES-HEADER" .github/workflows/release.yml; then
    echo "FAIL 发布流程未使用下载指引模板（发布页会只有一组下载链接）"; fail=1
  elif [ ! -f docs/RELEASE-NOTES-HEADER.md ]; then
    echo "FAIL 缺少 docs/RELEASE-NOTES-HEADER.md"; fail=1
  elif ! grep -q "下载哪个" docs/RELEASE-NOTES-HEADER.md; then
    echo "FAIL 下载指引模板缺少「下载哪个」对照表"; fail=1
  else
    echo "ok   发布页含下载指引"
    # 变更列表的 tag 范围计算：必须同时满足三点（都是踩过的坑）
    #   1) cur 对空 GITHUB_REF_NAME 有回退
    #   2) prev 用 HEAD^ 推导（tag 已存在时 describe 会返回当前 tag）
    #   3) 若 prev 仍等于 cur，再从 tag 列表取
    if ! grep -q 'GITHUB_REF_NAME:-' .github/workflows/release.yml; then
      echo "FAIL 发布说明的 cur 未对空 GITHUB_REF_NAME 做回退"; fail=1
    elif ! grep -q 'describe --tags --abbrev=0 HEAD\^' .github/workflows/release.yml; then
      echo "FAIL 发布说明的 prev 未用 HEAD^ 推导（tag 已存在时会算成当前 tag）"; fail=1
    elif ! grep -q 'if \[ -z "\$prev" \] \|\| \[ "\$prev" = "\$cur" \]' .github/workflows/release.yml; then
      echo "FAIL 发布说明缺少 prev==cur 的兜底分支"; fail=1
    elif ! grep -q 'fetch-depth: 0' .github/workflows/release.yml; then
      # 浅克隆（默认 depth=1）既没有父提交也没有历史 tag，
      # 上面那套 tag 范围计算在 CI 里会全部失效（实测连续 5 轮变更列表为空）。
      echo "FAIL 发布 job 的 checkout 未设 fetch-depth: 0（浅克隆导致 tag 范围算不出）"; fail=1
    fi
  fi
fi

# CI 环境前提：脚本/步骤里用到 git 历史（describe/tag/log），所在 job 的 checkout
# 就必须 fetch-depth: 0 —— 默认浅克隆既无父提交也无历史 tag。
# 这条来自 v0.9.72–v0.9.77 连续五轮排查：前四轮都在改逻辑，真因是浅克隆。
python3 - <<'PY' || fail=1
import pathlib, re, sys
wf = pathlib.Path('.github/workflows/release.yml').read_text()
# 按顶格两空格 + 名称 + 冒号切分 job
jobs = re.split(chr(10) + '  (?=[a-z][a-z0-9_-]*:' + chr(92) + 's*' + chr(10) + ')', wf)
need_hist = re.compile('git (?:describe|tag|log)')
problems = []
for job in jobs:
    m = re.match(chr(92) + 's*([a-z][a-z0-9_-]*):', job)
    if not m or 'actions/checkout' not in job:
        continue
    name = m.group(1)
    # 去掉注释行，避免「提到 git log」的注释被误判
    body = chr(10).join(l for l in job.split(chr(10)) if not l.strip().startswith('#'))
    if need_hist.search(body) and 'fetch-depth: 0' not in job:
        problems.append(name)
if problems:
    print('FAIL 这些 job 用了 git 历史但 checkout 未设 fetch-depth: 0: ' + ', '.join(problems))
    sys.exit(1)
print('ok   CI 环境前提：用到 git 历史的 job 均已 fetch-depth: 0')
PY

# VSCode 扩展的 package.json 与 package-lock.json 版本必须一致。
# 实测漂移过一次（package.json 0.4.0 / lock 0.0.0），
# 虽不导致 npm ci 失败，但会误导排查的人。
if [ -f clients/vscode/package.json ] && [ -f clients/vscode/package-lock.json ]; then
  pkg_ver=$(grep -m1 '"version"' clients/vscode/package.json | sed 's/.*: *"//;s/".*//')
  lock_ver=$(grep -m1 '"version"' clients/vscode/package-lock.json | sed 's/.*: *"//;s/".*//')
  if [ "$pkg_ver" != "$lock_ver" ]; then
    echo "FAIL clients/vscode 版本不一致：package.json=$pkg_ver lock=${lock_ver}（跑一次 npm install 同步）"; fail=1
  else
    echo "ok   VSCode 扩展版本一致（${pkg_ver}）"
  fi
fi

# 设计方向核对（弱代码、强对话与成果）
if [ -x scripts/check-design-intent.sh ]; then
  if ! ./scripts/check-design-intent.sh >/tmp/chorus-design.log 2>&1; then
    echo "FAIL 设计方向判据不成立:"; cat /tmp/chorus-design.log; fail=1
  else
    tail -1 /tmp/chorus-design.log
  fi
fi

# E2E 自动运行覆盖：必须按 **`--e2e` 分支的代码块**统计，不能全文 grep。
# 实测 v0.9.139：全文 grep 把只在 `--gpui`/`--real-agent` 分支里的 6 个也算进去了
# （87 而非 81），于是文档写「--e2e 运行 87 个」也跟着错。
total_e2e=$(ls scripts/e2e-*.sh 2>/dev/null | wc -l | tr -d ' ')
# 取自 --e2e 分支块内的 `. ./scripts/<name>.sh` 调用（去重）
ran_e2e=$(python3 - <<'PY'
import re, pathlib
lines = pathlib.Path('scripts/ci.sh').read_text().split('\n')
start = next(i for i, l in enumerate(lines) if l == 'if [ "$with_e2e" = 1 ]; then')
end = next(i for i in range(start + 1, len(lines)) if lines[i] == 'fi')
block = '\n'.join(lines[start:end])
calls = {c for c in re.findall(r'\./scripts/(e2e-[a-z0-9-]+\.sh)', block)}
print(len(calls))
PY
)
# 其他分支（--gpui / --real-agent）里的
other_branch=$(python3 - <<'PY'
import re, pathlib
lines = pathlib.Path('scripts/ci.sh').read_text().split('\n')
names = set()
for hdr in ('if [ "$with_gpui" = 1 ]; then', 'if [ "$with_real_agent" = 1 ]; then'):
    if hdr not in lines:
        continue
    start = lines.index(hdr)
    end = next(i for i in range(start + 1, len(lines)) if lines[i] == 'fi')
    names |= {c for c in re.findall(r'\./scripts/(e2e-[a-z0-9-]+\.sh)', '\n'.join(lines[start:end]))}
print(len(names))
PY
)
ci_only=$(for f in scripts/e2e-*.sh; do
  b=$(basename "$f")
  grep -q "$b" scripts/ci.sh && continue
  grep -q "$b" .github/workflows/ci.yml && echo x
done | wc -l | tr -d ' ')
# 文档头行声明：「--e2e 运行 **N** 个」+「另有 M 个在 --gpui/--real-agent」+「另有 K 个不在本地」
# 只取 `**N**` 里的数字 —— `--e2e` 本身就含 "2"，`grep -oE '[0-9]+'` 会先抓到它
# （实测：declared_e2e 被提成 2，门禁误报「文档写 2 个」）。
declared_e2e=$(grep -oE 'ci\.sh --e2e` 运行 \*\*[0-9]+\*\*' docs/plan/e2e-coverage.md | grep -oE '\*\*[0-9]+\*\*' | grep -oE '[0-9]+' | head -1)
declared_other=$(grep -oE '另有 \*\*[0-9]+\*\* 个在 `--gpui`' docs/plan/e2e-coverage.md | grep -oE '\*\*[0-9]+\*\*' | grep -oE '[0-9]+' | head -1)
declared_manual=$(grep -oE '另有 \*\*[0-9]+\*\* 个不在本地' docs/plan/e2e-coverage.md | grep -oE '\*\*[0-9]+\*\*' | grep -oE '[0-9]+' | head -1)
if [ -n "$declared_e2e" ]; then
  if [ "$ran_e2e" -ne "$declared_e2e" ]; then
    echo "FAIL E2E 覆盖：--e2e 分支实际调用 ${ran_e2e} 个，文档写 ${declared_e2e} 个"; fail=1
  elif [ -n "$declared_other" ] && [ "$other_branch" -ne "$declared_other" ]; then
    echo "FAIL E2E 覆盖：--gpui/--real-agent 分支实际 ${other_branch} 个，文档写 ${declared_other} 个"; fail=1
  elif [ -n "$declared_manual" ]; then
    # 文档的「另有 N 个不在本地 ci.sh 里」= 总数 - --e2e 分支 - 按需分支。
    not_local=$(( total_e2e - ran_e2e - other_branch ))
    if [ "$not_local" -ne "$declared_manual" ]; then
      echo "FAIL E2E 覆盖：不在本地 ci.sh 里的实际 ${not_local} 个，文档写 ${declared_manual} 个"; fail=1
    else
      echo "ok   E2E 覆盖（总 ${total_e2e} = --e2e ${ran_e2e} + 按需分支 ${other_branch} + 本地不跑 ${not_local}，其中仅 CI ${ci_only}）"
    fi
  fi
fi

# 每个 check-*.sh 都必须在 audit-gates.sh 里有对应的 probe。
# 否则新加的门禁永远不会被反向验证，也就不知道它到底拦不拦得住。
unaudited=""
for f in scripts/check-*.sh; do
  grep -q "$(basename "$f")" scripts/audit-gates.sh || unaudited="$unaudited $(basename "$f")"
done
if [ -n "$unaudited" ]; then
  echo "FAIL 这些门禁未被反向验证（audit-gates.sh 缺少 probe）:$unaudited"; fail=1
else
  echo "ok   每个 check 脚本都被反向验证"
fi

# 死代码扫描必须覆盖所有 .rs：`crates/*/src/**/*.rs` 在 bash 3.2 未开 globstar 时
# 只匹配一层，实测只覆盖 40/56 个文件（漏掉 tests/examples）。
if ! grep -q "find crates -name '\*.rs'" scripts/check-dead-code.sh; then
  echo "FAIL 死代码扫描未用 find 覆盖所有深度"; fail=1
else
  echo "ok   死代码扫描覆盖所有 .rs"
fi

# E2E 脚本必须自己构建或检查二进制新鲜度：
# 本项目「改完没 rebuild 就测，读到旧实现」犯过 3 次，每次都要重排半天。
missing_fresh=""
for f in scripts/e2e-*.sh; do
  grep -q "_ensure_fresh\|cargo build\|build-macos-app" "$f" || missing_fresh="$missing_fresh $(basename "$f")"
done
if [ -n "$missing_fresh" ]; then
  echo "FAIL 这些 E2E 脚本既不自建也不检查二进制新鲜度:$missing_fresh"; fail=1
else
  echo "ok   E2E 脚本的二进制新鲜度均有保障"
fi

# Shell 变量写法：`$var` 紧邻中文会被当成变量名的一部分（踩过 10 次）
if [ -x scripts/audit-shell-vars.sh ]; then
  if ! ./scripts/audit-shell-vars.sh >/tmp/chorus-shvars.log 2>&1; then
    echo "FAIL Shell 变量写法:"; head -6 /tmp/chorus-shvars.log; fail=1
  else
    tail -1 /tmp/chorus-shvars.log
  fi
fi

# Shell 脚本静态检查（error 级）：`$var[` 会被当成数组下标这类问题
# 只能靠工具发现 —— 实测在 check-claims/check-docs 里各存在 1 处。
if command -v shellcheck >/dev/null 2>&1; then
  sc_out=$(shellcheck -S error -f gcc scripts/*.sh 2>&1 || true)
  if [ -n "$sc_out" ]; then
    echo "FAIL Shell 脚本 error 级问题:"
    printf '%s\n' "$sc_out" | head -5
    fail=1
  else
    echo "ok   Shell 脚本静态检查（error 级 0 处）"
  fi
fi

# 交互元素可达性（Web 按钮处理器 / 桌面与 TUI 按键冲突）
if [ -x scripts/check-interactive.sh ]; then
  if ! ./scripts/check-interactive.sh >/tmp/chorus-interactive.log 2>&1; then
    echo "FAIL 交互元素可达性:"; cat /tmp/chorus-interactive.log; fail=1
  else
    tail -1 /tmp/chorus-interactive.log
  fi
fi

# 命令可达性（16 项能力 × 4 端）
if [ -x scripts/check-reachability.sh ]; then
  if ! ./scripts/check-reachability.sh >/tmp/chorus-reach.log 2>&1; then
    echo "FAIL 命令可达性:"; grep -v '^SKIP' /tmp/chorus-reach.log; fail=1
  else
    grep '^ok' /tmp/chorus-reach.log
  fi
fi

# 用户提示一致性（信任/登录/静默/中断键/链接优先级）
if [ -x scripts/check-hints.sh ]; then
  if ! ./scripts/check-hints.sh >/tmp/chorus-hints.log 2>&1; then
    echo "FAIL 用户提示不一致:"; cat /tmp/chorus-hints.log; fail=1
  else
    tail -1 /tmp/chorus-hints.log
  fi
fi

# cdp-drive 的 script 模式判定（FAIL 必须算失败）—— 无需 Chrome 的纯函数自测
if [ -x scripts/check-cdp-drive.sh ]; then
  if ! ./scripts/check-cdp-drive.sh >/tmp/chorus-cdpdrv.log 2>&1; then
    echo "FAIL cdp-drive 判定:"; cat /tmp/chorus-cdpdrv.log; fail=1
  else
    tail -1 /tmp/chorus-cdpdrv.log
  fi
fi

# 跨端能力对齐（TUI / 桌面 / Web / WASM）
if [ -x scripts/check-parity.sh ]; then
  if ! ./scripts/check-parity.sh >/tmp/chorus-parity.log 2>&1; then
    echo "FAIL 跨端能力不对齐:"; cat /tmp/chorus-parity.log; fail=1
  else
    echo "ok   跨端能力对齐（$(grep -c '^KNOWN' /tmp/chorus-parity.log || true) 处已声明缺口）"
  fi
fi

# 死代码（pub fn 零调用）
if [ -x scripts/check-dead-code.sh ]; then
  if ! ./scripts/check-dead-code.sh >/tmp/chorus-dead.log 2>&1; then
    echo "FAIL 存在死代码:"; cat /tmp/chorus-dead.log; fail=1
  else
    echo "ok   无未调用的 public 函数"
  fi
fi

# 文档-实现一致性（按键/子命令/平台状态）
if [ -x scripts/check-claims.sh ]; then
  if ! ./scripts/check-claims.sh >/tmp/chorus-claims.log 2>&1; then
    echo "FAIL 文档与实现不一致:"; cat /tmp/chorus-claims.log; fail=1
  else
    echo "ok   文档-实现一致性（$(grep -c '^ok' /tmp/chorus-claims.log) 项）"
  fi
fi

# CLI 子命令完整性：--help 必须列出核心子命令（防止大段误删）
help_out=$(cargo run --quiet -p chorus-cli -- --help 2>/dev/null || true)
missing=""
for cmd in list create send kill search export-results export-html share agents doctor; do
  printf '%s' "$help_out" | grep -qE "^ *${cmd}[ \t]" || missing="$missing $cmd"
done
if [ -n "$missing" ]; then
  echo "FAIL CLI 缺少子命令:$missing"; fail=1
else
  echo "ok   CLI 子命令完整性"
fi

# 已跟踪文件名合法性：含换行/引号/反斜杠的文件名会让 Windows checkout 直接失败
bad_names=$(git ls-files -z | python3 -c '
import sys
data = sys.stdin.buffer.read().split(b"\0")
bad = [n for n in data if n and (b"\n" in n or b"\r" in n or b"\"" in n or b"\\" in n)]
for n in bad:
    print(n.decode("utf-8", "replace"))
' 2>/dev/null || true)
if [ -n "$bad_names" ]; then
  echo "FAIL 存在非法文件名（含换行/引号/反斜杠）:"; printf '%s\n' "$bad_names" | head -5; fail=1
else
  echo "ok   文件名合法性"
fi

# 相对链接可达性：README 与 docs 里的本地链接必须指向真实文件（防止重构后 404）
links_out=$(python3 - <<'PY'
import pathlib, re
files = [pathlib.Path("README.md")] + sorted(pathlib.Path("docs/plan").glob("*.md")) + sorted(pathlib.Path("docs/adr").glob("*.md"))
broken = []
for file in files:
    text = file.read_text(encoding="utf-8", errors="replace")
    for target in re.findall(r"\]\(([^)]+)\)", text):
        if target.startswith(("http://", "https://", "#", "mailto:")):
            continue
        path = target.split("#")[0].strip()
        if not path:
            continue
        if not (file.parent / path).resolve().exists():
            broken.append(f"{file} -> {target}")
print("\n".join(broken))
PY
)
if [ -n "$links_out" ]; then
  echo "FAIL 相对链接不可达:"; printf '%s\n' "$links_out" | head -20; fail=1
else
  echo "ok   相对链接可达性"
fi

# 页面内嵌 JS 语法检查（防止模板/替换把脚本改坏）
if command -v node >/dev/null 2>&1; then
  for page in crates/chorus-wasm/www/index.html crates/chorus-daemon/web/index.html; do
    tmpjs=$(mktemp /tmp/chorus-page.XXXXXX.mjs)
    python3 - "$page" "$tmpjs" <<'PY' || true
import re, sys, pathlib
page, out = sys.argv[1], sys.argv[2]
text = pathlib.Path(page).read_text()
blocks = re.findall(r'<script[^>]*>(.*?)</script>', text, re.S)
pathlib.Path(out).write_text("\n".join(blocks))
PY
    if node --check "$tmpjs" >/dev/null 2>&1; then
      echo "ok   页面脚本语法: $page"
    else
      echo "FAIL 页面脚本语法: $page"; fail=1
    fi
    rm -f "$tmpjs"
  done
fi

limit=$(grep -oE 'WASM_SIZE_LIMIT:-[0-9]+' crates/chorus-wasm/build.sh | grep -oE '[0-9]+' || true)
limit=${limit:-280000}
size=$(wc -c < crates/chorus-wasm/www/chorus_wasm.wasm 2>/dev/null | tr -d ' ' || true)
if [ -n "$size" ]; then
  if [ "$size" -lt "$limit" ]; then
    echo "ok   wasm 体积: ${size} < ${limit}"
  else
    echo "FAIL wasm 体积: ${size} >= ${limit}"; fail=1
  fi
else
  echo "skip wasm 体积（未构建产物）"
fi

# wasm 产物必须比源码新：否则体积门禁验的是一个过期文件。
# 实测 v0.9.118：www/chorus_wasm.wasm 是 12-14 的旧构建，而源码一直在变。
if [ -f crates/chorus-wasm/www/chorus_wasm.wasm ]; then
  stale=$(find crates/chorus-wasm/src crates/chorus-proto/src -name '*.rs' \
            -newer crates/chorus-wasm/www/chorus_wasm.wasm -print -quit 2>/dev/null || true)
  if [ -n "$stale" ]; then
    echo "FAIL wasm 产物比源码旧（体积门禁验的是过期文件）：先跑 ./crates/chorus-wasm/build.sh"
    fail=1
  else
    echo "ok   wasm 产物不旧于源码"
  fi
fi

# 注意：这里**不能** exit 1。后面还有 24 个门禁 —— 一旦提前退出，
# 前面某条失败会让后面全部门禁都不执行（实测：测试数对不上时，
# 同一次运行里 spike 数写错也不会被报出来）。收尾统一 exit "$fail"。
# 占位 crate 必须在 README 里写明「占位」，否则读者会以为它已经实现。
placeholder_missing=""
for d in crates/*/; do
  f="$d/src/lib.rs"
  [ -f "$f" ] || continue
  name=$(basename "$d")
  lines=$(wc -l < "$f" | tr -d ' ')
  api=$(grep -cE "pub fn |pub struct |pub enum |pub trait " "$f" 2>/dev/null || true)
  api=${api:-0}
  if [ "$lines" -lt 12 ] && [ "$api" = "0" ]; then
    # 必须检查**这个 crate 自己那一行**有没有占位标注。
    # 实测：早期写成全 README grep，因为另一个占位 crate 已标注过，
    # 所有空 crate 都会被放行 —— 门禁形同虚设。
    grep -E "^\s+${name}\b.*占位 crate" README.md >/dev/null \
      || placeholder_missing="$placeholder_missing $name"
  fi
done
if [ -n "$placeholder_missing" ]; then
  echo "FAIL 这些空 crate 未在 README 标注为占位:$placeholder_missing"; fail=1
else
  echo "ok   空 crate 均已在 README 标注为占位"
fi

# ADR 引用的编号与主题必须都能对上（v0.9.104 发现 Job Object 被引成 0021）
if [ -x scripts/check-adr-refs.sh ]; then
  if ! ./scripts/check-adr-refs.sh >/tmp/chorus-adrrefs.log 2>&1; then
    echo "FAIL ADR 引用不准:"; head -6 /tmp/chorus-adrrefs.log; fail=1
  else
    tail -1 /tmp/chorus-adrrefs.log
  fi
fi

# 验证脚本不得丢弃未提交改动（v0.9.106 三轮修正都因此丢失）
if [ -x scripts/check-worktree-safety.sh ]; then
  if ! ./scripts/check-worktree-safety.sh >/tmp/chorus-wtsafe.log 2>&1; then
    echo "FAIL 验证脚本会丢弃工作区改动:"; head -5 /tmp/chorus-wtsafe.log; fail=1
  else
    tail -1 /tmp/chorus-wtsafe.log
  fi
fi

# pack-docs.sh 的输出会被下游 `IFS= read -r` 按行消费；
# 若带 CR（Windows 上 print 的默认行为），文件名末尾会多一个 \r，
# 实测导致 Windows 打包失败：`cp: cannot stat 'CONTRIBUTING.md'\r: No such file`
if [ -x scripts/pack-docs.sh ]; then
  if ./scripts/pack-docs.sh | od -c | grep -q '\\r'; then
    echo "FAIL pack-docs.sh 输出含 CR（Windows 上会让打包失败）"; fail=1
  else
    echo "ok   pack-docs.sh 输出无 CR（跨平台安全）"
  fi
fi

# 平台专属 API 必须有 cfg 保护（v0.9.120：socket_alive 缺 cfg，Windows clippy 直接失败）
if [ -x scripts/check-cfg-gates.sh ]; then
  if ! ./scripts/check-cfg-gates.sh >/tmp/chorus-cfg.log 2>&1; then
    echo "FAIL 平台专属 API 缺 cfg 保护:"; head -5 /tmp/chorus-cfg.log; fail=1
  else
    tail -1 /tmp/chorus-cfg.log
  fi
fi

# 本地 ci.sh 的默认路径必须覆盖 CI 里验证的交付产物：
# v0.9.118–124 期间 CI 加了 wasm 构建 / 绑定生成 / iOS 壳，而本地 ci.sh 一直没跟上，
# 「本地全绿」不含这些（实测：本地 7 步 vs CI 全部）。
missing_steps=""
for token in "chorus-wasm/build.sh" "chorus-uniffi-bindgen" "ios-shell.sh"; do
  grep -q "$token" scripts/ci.sh || missing_steps="$missing_steps $token"
done
if [ -n "$missing_steps" ]; then
  echo "FAIL scripts/ci.sh 缺少交付产物步骤:$missing_steps"; fail=1
else
  echo "ok   本地 ci.sh 覆盖了 CI 的交付产物步骤"
fi

# clean-cache.sh 必须覆盖跨平台 target 目录：
# 本项目有 debug / release / wasm32 / iOS sim / Windows / aarch64-darwin 多个 target，
# v0.9.125 实测 iOS target 1540 MB 里 1254 MB 是 build 历史哈希，
# 而当时 clean-cache 只处理 target/debug/build。
if [ -f scripts/clean-cache.sh ]; then
  if ! grep -q 'target/\*/debug/build' scripts/clean-cache.sh; then
    echo "FAIL clean-cache.sh 未覆盖跨平台 target 目录（<triple>/debug/build 会累积）"; fail=1
  else
    echo "ok   clean-cache 覆盖跨平台 target 目录"
  fi
fi



# 文档里 doctor 的项数必须与实际一致（v0.9.127 实测：文档写「10 项」，
# 而用户看到 12 行 —— 因为 daemon 侧 10 项 + 客户端补的 ipc_rtt/proto_match 2 项。
# 数字本身不算错，但表述有歧义，需要写清「daemon 侧 10 项 + 客户端 2 项」）。
doctor_claims=$(grep -ohE 'doctor[^）]{0,12}[0-9]+ 项' README.md docs/getting-started.md 2>/dev/null | grep -oE '[0-9]+' | sort -u | tr '\n' ' ')
if [ -n "$doctor_claims" ]; then
  actual_daemon=$(python3 - <<'PY'
import re, pathlib
s = pathlib.Path('crates/chorus-daemon/src/server.rs').read_text()
i = s.find('fn doctor_report')
body = s[i:s.find('\nfn ', i + 10)]
names = set(re.findall(r'push\(\s*"([a-z_]+)"', body))
names |= set(re.findall(r'push\(\s*\n\s*"([a-z_]+)"', body))
print(len(names))
PY
)
  # 逐个声明的数字比对：任一不等于实际就报错（含把写错数字误写成别的值）
  for n in $doctor_claims; do
    if [ "$n" != "$actual_daemon" ]; then
      echo "FAIL doctor 项数：文档写 ${n} 项，实际 daemon 侧 ${actual_daemon} 项"
      fail=1
    fi
  done
  [ "$fail" = "0" ] && echo "ok   doctor 项数：文档的 ${doctor_claims}与实际 daemon 侧 ${actual_daemon} 项一致"
fi

# README 声称的 spike 数必须与实际 spike 目录数一致。
# 实测：README 长期写「6 个 spike」，而 spikes/m0/ 下有 8 个（s1-gpui/s1b-slint/
# s2-pty/s3-wasm/s4-proto/s5-uniffi/s6-wasm-client/s7-wasm-web）。
rm -f /tmp/chorus-spike.log
spike_claim=$(grep -oE '[0-9]+ 个 spike' README.md | grep -oE '[0-9]+' | head -1)
spike_actual=$(ls -d spikes/m0/s*/ 2>/dev/null | wc -l | tr -d ' ')
if [ -n "$spike_claim" ] && [ "$spike_claim" != "$spike_actual" ]; then
  echo "FAIL README 说 ${spike_claim} 个 spike，实际 spikes/m0/s*/ 有 ${spike_actual} 个"
  fail=1
elif [ -n "$spike_claim" ]; then
  echo "ok   spike 数目一致（文档 ${spike_claim} / 实际 ${spike_actual}）"
fi

# status-snapshot.md 的指标表必须与现状一致。
# 这份文档被 README 引用（用户会看），但此前**完全没被校验** ——
# 实测 v0.9.129 时它已系统性过期：测试 144（实际 242）、E2E 81（实际 90）、
# 提交 661（实际 1199）、wasm 249257（实际 250584）、验证记录 277（实际 264）。
snap=docs/plan/status-snapshot.md
if [ -f "$snap" ]; then
  snap_tests=$(grep -oE '测试 \| \*\*[0-9]+\*\*' "$snap" | grep -oE '[0-9]+' | head -1)
  # 只取该行**第一个加粗数字**：整行里还有 `--e2e`、`87 + 1 + 2` 等数字（实测误取过 2）
snap_e2e=$(grep -E '^\| E2E 脚本' "$snap" | grep -oE '\*\*[0-9]+\*\*' | head -1 | grep -oE '[0-9]+')
  snap_wasm=$(grep -oE 'WASM 产物 \| [0-9,]+' "$snap" | grep -oE '[0-9,]+' | tr -d ',' | head -1)
  snap_adr=$(grep -oE 'ADR 0001–[0-9]{4}' "$snap" | grep -oE '[0-9]{4}' | tail -1)
  wasm_actual=$(wc -c < crates/chorus-wasm/www/chorus_wasm.wasm 2>/dev/null | tr -d ' ' || echo "")
  if [ -n "${tests_actual:-}" ] && [ "${snap_tests:-x}" != "$tests_actual" ]; then
    echo "FAIL status-snapshot 的测试数 ${snap_tests:-?} 与实际 ${tests_actual} 不符"; fail=1
  fi
  if [ "${snap_e2e:-x}" != "$e2e_actual" ]; then
    echo "FAIL status-snapshot 的 E2E 数 ${snap_e2e:-?} 与实际 ${e2e_actual} 不符"; fail=1
  fi
  # wasm 体积**不能精确比对**：它随工具链（rustc/wasm-opt 版本）浮动 ——
  # 本地 250584、CI 重新构建 250356（差 0.09%），v0.9.130 起 CI 因此连红三轮。
  # 改为容差 ±2%：能拦住「体积显著变大」这类真实回归，又不被工具链差异误伤。
  if [ -n "$wasm_actual" ] && [ -n "${snap_wasm:-}" ]; then
    diff=$(( snap_wasm - wasm_actual ))
    [ "$diff" -lt 0 ] && diff=$(( -diff ))
    limit=$(( wasm_actual * 2 / 100 ))
    if [ "$diff" -gt "$limit" ]; then
      echo "FAIL status-snapshot 的 wasm 体积 ${snap_wasm} 与实际 ${wasm_actual} 相差超过 2%（工具链浮动通常 < 1%）"; fail=1
    fi
  fi
  if [ "${snap_adr:-x}" != "${adr_last:-y}" ]; then
    echo "FAIL status-snapshot 的 ADR 范围末位 ${snap_adr:-?} 与实际 ${adr_last:-?} 不符"; fail=1
  fi

  # 这几个字段以前从没被校验过（v0.9.150 实测：提交数 1199 而实际 1261、
  # 验证记录 264 而实际 657、E2E 分解 87 而实际 81）。只查「有没有」不查「对不对」
  # 是最典型的假绿 —— 数字会一直停在被写下的那天。
  #
  # 提交数/文件数 **必须锚定到一个具体提交**（`（截至 <sha>）`），只校验那个提交。
  # 实测踩到（v0.9.150 同一天）：先按 HEAD 校验 → 改完文档要 commit → commit 让
  # 提交数 +1 → 又对不上 → 永远修不完（自指）。而且 CI 是浅克隆，rev-list 只数到 1。
  # 锚定后数字是历史事实，不会因为后来新增提交而失效。
  shallow=$(git rev-parse --is-shallow-repository 2>/dev/null || echo true)
  snap_anchor=$(grep -oE '受版本管理文件 \| [0-9]+ / [0-9]+（截至 [0-9a-f]+）' "$snap" | grep -oE '截至 [0-9a-f]+' | awk '{print $2}')
  if [ -n "${snap_anchor:-}" ] && [ "$shallow" != "true" ]; then
    if git cat-file -e "${snap_anchor}^{commit}" 2>/dev/null; then
      commits_actual=$(git rev-list --count "$snap_anchor" 2>/dev/null || echo "")
      files_actual=$(git ls-tree -r --name-only "$snap_anchor" | wc -l | tr -d ' ')
      snap_commits=$(grep -oE '受版本管理文件 \| [0-9]+' "$snap" | grep -oE '[0-9]+' | head -1)
      snap_files=$(grep -oE '受版本管理文件 \| [0-9]+ / ([0-9]+)' "$snap" | sed -E 's/.*\/ ([0-9]+)/\1/')
      if [ -n "$commits_actual" ] && [ "$snap_commits" != "$commits_actual" ]; then
        echo "FAIL status-snapshot 的提交数 ${snap_commits} 与锚点 ${snap_anchor} 的实际 ${commits_actual} 不符"; fail=1
      fi
      if [ -n "${snap_files:-}" ] && [ "$snap_files" != "$files_actual" ]; then
        echo "FAIL status-snapshot 的文件数 ${snap_files} 与锚点 ${snap_anchor} 的实际 ${files_actual} 不符"; fail=1
      fi
    else
      echo "FAIL status-snapshot 的锚点提交 ${snap_anchor} 不存在"; fail=1
    fi
  fi

  # 验证记录条数：snapshot + README + 索引 三处必须一致，且等于日志里的 `## V-` 条数。
  # 实测 v0.9.150：三处都写 264，日志已有 657 条 —— 索引自 2026-12-11 建好后再没更新。
  records_actual=$(grep -c '^## V-' docs/plan/verification-log.md || true)
  snap_records=$(grep -oE '验证记录 \| [0-9]+ 条' "$snap" | grep -oE '[0-9]+' | head -1)
  readme_records=$(grep -oE 'verification-log-index\.md\)（[0-9]+ 条）' README.md | grep -oE '[0-9]+' | head -1)
  index_records=$(grep -oE '共 \*\*[0-9]+\*\* 条验证记录' docs/plan/verification-log-index.md | grep -oE '[0-9]+' | head -1)
  for pair in "status-snapshot:${snap_records:-x}" "README:${readme_records:-x}" "索引:${index_records:-x}"; do
    label="${pair%%:*}"; n="${pair#*:}"
    if [ "$n" != "$records_actual" ]; then
      echo "FAIL ${label} 的验证记录数 ${n} 与实际 ${records_actual} 不符"; fail=1
    fi
  done
  # 索引必须与日志同步（由 gen-verification-index.sh 生成）
  if ! ./scripts/gen-verification-index.sh --check >/dev/null 2>&1; then
    echo "FAIL verification-log-index.md 过期（跑 ./scripts/gen-verification-index.sh 重新生成）"; fail=1
  fi

  # E2E 分解：快照那行写「90 个（--e2e 81 + 按需分支 6 + 仅 CI 1 + 手动 2）」，
  # 早先写着「87 + 1 + 2」—— 只校验第一个粗体 90 的门禁看不见括号里的错。
  snap_e2e_parts=$(grep -E '^\| E2E 脚本' "$snap" | grep -oE '运行 [0-9]+' | grep -oE '[0-9]+' | head -1)
  snap_e2e_other=$(grep -E '^\| E2E 脚本' "$snap" | grep -oE '按需分支 [0-9]+' | grep -oE '[0-9]+' | head -1)
  if [ -n "$snap_e2e_parts" ] && [ -n "${ran_e2e:-}" ] && [ "$snap_e2e_parts" != "$ran_e2e" ]; then
    echo "FAIL status-snapshot 的 E2E 分解「运行 ${snap_e2e_parts}」与 --e2e 实际 ${ran_e2e} 不符"; fail=1
  fi
  if [ -n "$snap_e2e_other" ] && [ -n "${other_branch:-}" ] && [ "$snap_e2e_other" != "$other_branch" ]; then
    echo "FAIL status-snapshot 的 E2E 分解「按需分支 ${snap_e2e_other}」与实际 ${other_branch} 不符"; fail=1
  fi

  [ "$fail" = "0" ] && echo "ok   status-snapshot 的指标与现状一致"
fi

# 性能基线的复测版本不能离当前版本太远。
# 实测 v0.9.130 期间发现：`performance-baseline.md` 的复测点停在 **v0.9.39**，
# 中间跨了 91 个版本没人重新测过 —— 而它被 README 直接引用、且声称「所有数字都来自实测」。
# 这里不校验具体数值（数值本身实测是对的），只检查**复测记录是否新鲜**。
perf=docs/plan/performance-baseline.md
if [ -f "$perf" ]; then
  perf_ver=$(grep -oE '回归复测（v[0-9]+\.[0-9]+\.[0-9]+' "$perf" | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' | head -1)
  cur_ver=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
  if [ -n "$perf_ver" ] && [ -n "$cur_ver" ]; then
    # 只比对 patch 段的差距：超过 60 个 patch 视为太久没复测
    perf_p=${perf_ver##*.}; cur_p=${cur_ver##*.}
    gap=$((cur_p - perf_p))
    if [ "$gap" -gt 60 ]; then
      echo "FAIL 性能基线复测点在 v${perf_ver}，当前 v${cur_ver}（差 ${gap} 个 patch，太久没复测）"
      fail=1
    else
      echo "ok   性能基线复测点 v${perf_ver} 尚未过期（当前 v${cur_ver}）"
    fi
  fi
fi

# workflow 的每个 job 都要有 timeout-minutes。
# 实测 v0.9.131：release 的「发布前校验」在测试步骤挂住 **70+ 分钟**（正常 2–3 分钟），
# 而两个 workflow 都没有任何超时 —— GitHub 默认要等 6 小时才放弃。
# 卡住的测试若无人看守，会占住 runner 并把发布无限期挂起。
python3 - <<'PY' || fail=1
import pathlib, re, sys
bad = []
for wf in ('ci.yml', 'release.yml'):
    path = pathlib.Path('.github/workflows') / wf
    if not path.exists():
        continue
    text = path.read_text()
    # 切出每个 job 块，检查是否有 timeout-minutes
    jobs = re.split(r'\n  (?=[a-z][a-z0-9_-]*:)', text)
    for job in jobs:
        m = re.match(r'\s*([a-z][a-z0-9_-]*):', job)
        if not m or m.group(1) in ('push', 'pull_request', 'workflow_dispatch'):
            continue
        if 'runs-on' not in job:
            continue        # 不是 job 定义块
        if 'timeout-minutes' not in job:
            bad.append(f"{wf}:{m.group(1)}")
if bad:
    print("FAIL 这些 job 没有 timeout-minutes（卡住会占住 runner 直到默认 6 小时）: " + " ".join(bad))
    sys.exit(1)
print("ok   所有 workflow job 都有 timeout-minutes")
PY

# ACP 握手必须有超时上界。
# 2026-12-16：release 的发布前校验因 ACP 握手无超时挂了 **85 分钟**
# （子进程不回话，cargo test 一直等）。修法是把握手读改成 channel + recv_timeout。
# 这里守住它：改回无界的 read_line 就会重新埋下挂死的风险。
# 两个条件都要：常量存在，且 call_sync 里确实用了 recv_timeout（反向验证时发现
# 只查「文件里有没有 recv_timeout」，把 recv_timeout 改名后仍被放行）。
if grep -q "ACP_HANDSHAKE_TIMEOUT" crates/chorus-core/src/acp.rs \
   && awk '/fn call_sync/,/^    }$/' crates/chorus-core/src/acp.rs | grep -q "recv_timeout"; then
  echo "ok   ACP 握手有超时保护（recv_timeout + ACP_HANDSHAKE_TIMEOUT）"
else
  echo "FAIL ACP 握手缺少超时保护（子进程不回话会永久阻塞，曾挂 85 分钟）"; fail=1
fi

# 门禁失败时不得再打印 ok 行。
# v0.9.133 实测两个：(a) [ "$fail" = "0" ] && item_count=... 短路后下一行仍 echo "ok ..."；
# (b) 更糟的是 `${item_count}` 未赋值 → set -u 直接 unbound variable，把 FAIL 信息顶掉。
# 模式：`[ "$fail" = "0" ] && VAR=$(...)` 后面紧跟一行 echo "ok ...  ${VAR}"。
python3 - <<'PY' || fail=1
import pathlib, re, sys
bad = []
for f in sorted(pathlib.Path('scripts').glob('check-*.sh')):
    lines = f.read_text(errors='replace').split('\n')
    for i, line in enumerate(lines):
        # 找「条件赋值」写法： [ "$fail" = "0" ] && item_count=$( ...
        if re.match(r'\s*\[ "\$fail" = "0" \] && \w+=', line) and i + 1 < len(lines):
            nxt = lines[i + 1]
            if nxt.lstrip().startswith('echo "ok') and '${item_count}' in nxt:
                bad.append(f"{f.name}:{i + 1}")
if bad:
    print("FAIL 这些门禁在失败时会用未赋值的变量打印 ok 行（应改成 if [ \"$fail\" = \"0\" ]; then ...; fi）：" + " ".join(bad))
    sys.exit(1)
print("ok   门禁失败时不会误打印 ok 行")
PY

# README 里的 ci.sh / ci-repeat 命令组合必须真的会跑检查。
# 实测 v0.9.138：README 写 `ci-repeat 3 --strict-latency`，而 --strict-latency
# 只在 --e2e 分支里被消费 → 一个 E2E 都没跑（连跑 2 分钟只做 fmt/clippy/test）。
bad_combo=$(grep -oE 'ci-repeat\.sh [0-9]+ [^`]*' README.md 2>/dev/null \
  | grep -- '--strict-latency' | grep -v -- '--e2e' | head -1)
if [ -n "$bad_combo" ]; then
  echo "FAIL README 的 ci-repeat 命令用 --strict-latency 但没带 --e2e: ${bad_combo}"; fail=1
else
  echo "ok   README 的 ci-repeat 命令组合有效"
fi

# ci.sh 全量命令的耗时承诺必须带「实测」与日期，否则会像「约 7 分钟」一样过期。
# 实测 v0.9.139：文档写「约 7 分钟」，实际跑完 **24m48s**（1488s，--e2e 86 步）。
# 门禁无法复现耗时（那要跑 25 分钟），但可以要求标注「实测 <日期>」——
# 这样读者知道它是一次具体测量的快照，而不是持续承诺。
if grep -qE 'ci\.sh --cross --spikes --e2e' docs/plan/status-snapshot.md; then
  if grep -E 'ci\.sh --cross --spikes --e2e' docs/plan/status-snapshot.md \
     | grep -qE '实测 [0-9]+m[0-9]+s'; then
    echo "ok   ci.sh 全量耗时标注为「实测 <时长>」"
  else
    echo "FAIL docs/plan/status-snapshot.md 里的 ci.sh 全量耗时未标注「实测 <时长>」（会随代码增长过期）"
    fail=1
  fi
fi

# 受版本管理的文件名不得包含 Windows 非法字符（: * ? " < > |）。
# 实测 v0.9.140：一次 shell 引号失误把 `echo ... >` 写成了文件创建，
# 产生了 `e2e:的 e2e 脚本:` 并提交 —— Windows 的 actions/checkout 直接报
# `error: invalid path`，四平台构建里 Windows 那一份失败、整次发布被跳过。
if command -v git >/dev/null 2>&1; then
  bad_names=$(git ls-files | grep -E '[:*?"<>|]' | head -5 || true)
  if [ -n "$bad_names" ]; then
    echo "FAIL 仓库里有 Windows 非法文件名（: * ? \" < > |），Windows checkout 会失败:"
    printf '%s\n' "$bad_names" | sed 's/^/    /'
    fail=1
  else
    echo "ok   仓库文件名不含 Windows 非法字符"
  fi
fi

# 覆盖矩阵的「运行方式」列必须与真实分支归属一致（三档）。
# 实测 v0.9.141：矩阵里 83 个「是」而 --e2e 分支只有 81 ——
# e2e-daemon-flags（仅 CI）与 e2e-perf（手动）被误标成「是」。
python3 - <<'PY' || fail=1
import pathlib, re, sys
ci = pathlib.Path('scripts/ci.sh').read_text()
lines = ci.split('\n')
def block(hdr):
    i = lines.index(hdr)
    end = next(k for k in range(i + 1, len(lines)) if lines[k] == 'fi')
    return '\n'.join(lines[i:end])
e2e = block('if [ "$with_e2e" = 1 ]; then')
other = block('if [ "$with_gpui" = 1 ]; then') + '\n' + block('if [ "$with_real_agent" = 1 ]; then')
bad = []
for line in pathlib.Path('docs/plan/e2e-coverage.md').read_text().split('\n'):
    m = re.match(r'\| `(e2e-[a-z0-9-]+\.sh)` \|.*\| ([^|]+) \|\s*$', line)
    if not m:
        continue
    name, mode = m.group(1), m.group(2).strip()
    in_e2e = name in e2e
    in_other = name in other
    if mode == '是' and not in_e2e:
        bad.append(f'{name}: 标「是」但不在 --e2e 分支')
    elif mode == '按需' and not in_other:
        bad.append(f'{name}: 标「按需」但不在 --gpui/--real-agent 分支')
    elif mode.startswith('否') and (in_e2e or in_other):
        bad.append(f'{name}: 标「否」却在自动分支里')
if bad:
    print('FAIL 覆盖矩阵「运行方式」列与真实分支不符:')
    for b in bad[:6]:
        print('  ' + b)
    sys.exit(1)
print('ok   覆盖矩阵的三档运行方式与真实分支一致')
PY

# 覆盖矩阵的「类别统计」必须与矩阵里的类别列一致。
# 实测 v0.9.142：文末统计合计 81（实际 90）—— 5 个类别少计、3 个类别（启动参数/性能/跨平台）
# 整个缺失，而这一节从来没被任何门禁读过。
python3 - <<'PY' || fail=1
import pathlib, re, sys
from collections import Counter
t = pathlib.Path('docs/plan/e2e-coverage.md').read_text()
cnt = Counter()
for line in t.split('\n'):
    m = re.match(r'\| `(e2e-[a-z0-9-]+\.sh)` \| ([^|]+) \|', line)
    if m:
        cnt[m.group(2).strip()] += 1
i = t.index('## 类别统计')
seg = t[i:t.index('## 未自动运行', i)]
bad = []
seen = set()
for line in seg.split('\n'):
    m = re.match(r'- (.+?)：(\d+)\s*$', line)
    if not m:
        continue
    cat, n = m.group(1).strip(), int(m.group(2))
    seen.add(cat)
    if cnt.get(cat, 0) != n:
        bad.append(f'{cat}: 文档 {n} / 矩阵 {cnt.get(cat, 0)}')
for cat in cnt:
    if cat not in seen:
        bad.append(f'{cat}: 矩阵有 {cnt[cat]} 条但统计里没这一项')
if bad:
    print('FAIL 覆盖矩阵「类别统计」与矩阵不符:')
    for b in bad[:8]:
        print('  ' + b)
    sys.exit(1)
print(f'ok   类别统计与矩阵一致（{len(cnt)} 类 / {sum(cnt.values())} 条）')
PY

# 四端能力矩阵（status-snapshot.md）里的「—」必须真的表示该端没有这个能力。
# 实测 v0.9.146：矩阵说 TUI 没有「只读分享链接」，但 TUI 早就有 S/L/X 三个分享键
# （v0.9.13 加的）—— 矩阵从 v0.9.11 写下后就没更新过，也从没被任何门禁读过。
python3 - <<'PY' || fail=1
import pathlib, re, sys
lines = pathlib.Path('docs/plan/status-snapshot.md').read_text().split('\n')
start = next(i for i, l in enumerate(lines) if l.startswith('| 能力 | 桌面'))
rows = []
i = start + 2
while i < len(lines) and lines[i].startswith('|'):
    rows.append(lines[i]); i += 1
# 每个「—」单元对应一个「该端必须找不到」的 token 集合（按能力名 + 列）
# 只对人工确认过的两格断言 —— 其余行是 ✅，由 check-parity 管。
dash_rules = {
    ('导出 HTML', 'WASM'): ['results_html', 'export_html', 'results-html'],
    ('只读分享链接', 'WASM'): ['share-create', 's7_share'],
}
tokens = {
    'WASM': ['crates/chorus-wasm/src/lib.rs', 'crates/chorus-wasm/www/index.html'],
    'TUI': ['crates/chorus-tui/src/main.rs', 'crates/chorus-tui/src/app.rs'],
}
bad = []
for row in rows:
    cells = [c.strip() for c in row.strip().strip('|').split('|')]
    if len(cells) < 5:
        continue
    name = cells[0]
    for col, cell in zip(['桌面', 'TUI', 'Web', 'WASM'], cells[1:]):
        if '—' not in cell:
            continue
        needed = dash_rules.get((name, col))
        if needed is None:
            continue
        for tok in needed:
            for f in tokens[col]:
                if tok in pathlib.Path(f).read_text():
                    bad.append(f'{name} / {col}: 标「—」但 {f} 里有 {tok!r}')
# 2) 交叉校验 check-parity 的矩阵：parity 说某端有某项能力时，
#    status-snapshot 的同一能力不能标「—」（两份矩阵不能互相矛盾）。
#    这正是 v0.9.146 那个 bug：parity 有「分享链接」TUI=有，快照写「—」。
parity = pathlib.Path('scripts/check-parity.sh').read_text()
parity_rows = {}
inside = False
for line in parity.split('\n'):
    if line.startswith('# 能力名|'):
        inside = True
        continue
    if inside:
        if line == 'MATRIX':
            break
        parts = line.split('|')
        # v0.9.158：矩阵加了 WASM 列（5 列：名 + 4 端）。此前写死 == 4，
        # 改完列数后一行都解析不到 → 下面的交叉校验**静默变成 0 行不检查**。
        if len(parts) == 5:
            parity_rows[parts[0]] = parts[1:5]
if not parity_rows:
    print('FAIL 从 check-parity.sh 解析出的能力行是 0 行（矩阵格式变了？）—— 交叉校验会静默失效')
    raise SystemExit(1)
alias = {'只读分享链接': '分享链接', '导出 Markdown': '成果导出 Markdown', '导出 HTML': '成果导出 HTML', '会话中断（Ctrl+C）': '会话中断', '清理已退出会话（prune）': '清理已退出'}
col_to_parity = {'TUI': 0, '桌面': 1, 'Web': 2, 'WASM': 3}
for row in rows:
    cells = [c.strip() for c in row.strip().strip('|').split('|')]
    if len(cells) < 5:
        continue
    name = cells[0]
    key = alias.get(name)
    if key not in parity_rows:
        continue
    for col, cell in zip(['桌面', 'TUI', 'Web'], cells[1:4]):
        flag = parity_rows[key][col_to_parity[col]]
        if flag != '-' and '—' in cell:
            bad.append(f'{name} / {col}: 快照标「—」但 check-parity 说该端有（{flag[:40]}）')
        if flag == '-' and '—' not in cell:
            bad.append(f'{name} / {col}: check-parity 说该端没有，但快照标了 ✅')
    # WASM 列：只有 parity 里显式声明 `-` 的才允许快照标「—」
    wasm_flag = parity_rows[key][col_to_parity['WASM']]
    wasm_cell = cells[4]
    if wasm_flag != '-' and '—' in wasm_cell:
        bad.append(f'{name} / WASM: 快照标「—」但 check-parity 说该端有（{wasm_flag[:40]}）')
    if wasm_flag == '-' and '—' not in wasm_cell:
        bad.append(f'{name} / WASM: check-parity 说该端没有，但快照标了 ✅')
if bad:
    print('FAIL 四端能力矩阵的「—」/「✅」与代码或 check-parity 不符:')
    for b in bad[:6]:
        print('  ' + b)
    sys.exit(1)
print('ok   四端能力矩阵的「—」与代码一致，且与 check-parity 矩阵不矛盾')
PY

# 提取锚点必须存在：check-docs 有十几处「从文档里 grep 出一个数字，再和实际比」的
# 门禁。如果文档措辞变了、grep 抓不到（空字符串），那些门禁就**静默跳过**还打印 OK。
# 实测 v0.9.164：把 README 的「8 个 spike」改成「八个 spike」→ spike_claim 为空 →
# 整个 spike 门禁消失，check-docs 依旧 OK。
# 这里把这些锚点逐个断言「能提取到」，提取不到即 FAIL（措辞可以被改，但门禁不能蒸发）。
missing_anchors=""
[ -n "${spike_claim:-}" ] || missing_anchors="$missing_anchors spike计数([0-9]+ 个 spike)"
[ -n "${doctor_claims:-}" ] || missing_anchors="$missing_anchors doctor项数"
[ -n "${perf_ver:-}" ] || missing_anchors="$missing_anchors 性能复测版本(回归复测 vX.Y.Z)"
[ -n "${declared_e2e:-}" ] || missing_anchors="$missing_anchors E2E头行(ci.sh --e2e 运行 N)"
[ -n "${script_claims:-}" ] || missing_anchors="$missing_anchors README脚本数(（N 个脚本)"
if [ -n "$missing_anchors" ]; then
  echo "FAIL check-docs 的提取锚点缺失（对应门禁会静默跳过）:$missing_anchors"
  fail=1
else
  echo "ok   提取锚点齐全（spike/doctor/perf/E2E头行/README脚本数 均能提取）"
fi

# 收尾统一退出：v0.9.132 的那次「让 check-docs 真的失败」只把 exit 1 放在当时的位置；
# 之后新增的门禁（四端矩阵交叉校验、类别统计、运行方式列、提取锚点…9 道）都被
# 插在它**后面**，于是它们即使 fail=1 也会打印 check-docs OK 并 exit 0。
# v0.9.164 把这 9 道门禁的失败真正接到退出码上（必须放在所有门禁之后）。
if [ "$fail" -ne 0 ]; then
  echo "文档事实校验失败：请同步 README / docs/plan 与实际状态"
  exit 1
fi
echo "check-docs OK"
