#!/usr/bin/env bash
# 门禁有效性审计：对每个门禁做「故意破坏 → 必须变红」的验证。
#
# 动机：v0.9.47 发现 `check-parity` 里 CLI 的 share 标志写成了 `share-create`
# （daemon 命令名），而真实子命令是 `share` —— 门禁检查了一个不存在于该端的名字，
# 一直绿着但从未真正生效。**绿色不代表检查有效**，只有反向验证能证明。
#
# 本脚本不进 check-docs（会在仓库里制造临时改动），按需手动运行：
#   ./scripts/audit-gates.sh
set -uo pipefail
cd "$(dirname "$0")/.."

pass=0; fail=0
broken=()

probe() { # $1=名称 $2=门禁脚本 $3=破坏命令 $4=恢复命令
  local name=$1 gate=$2 breakcmd=$3 restore=$4
  # 先记录「未破坏时门禁是否通过」：若它本来就不通过，后面的失败不能算作「有效」。
  local before_ok=0
  eval "./$gate" >/dev/null 2>&1 && before_ok=1
  eval "$breakcmd" >/dev/null 2>&1
  local break_rc=$?
  if eval "./$gate" >/tmp/gate-audit.log 2>&1; then
    # 破坏后仍通过：可能是门禁真的没用，也可能破坏命令本身没生效。
    # 后者会让我们误以为门禁坏了（实测：把破坏命令换成 true 时就是这样）。
    if [ "$break_rc" -ne 0 ]; then
      echo "  ? ${name} —— 破坏命令执行失败（rc=${break_rc}），无法判定"
      fail=$((fail+1)); broken+=("${name}(破坏命令失败)")
    elif [ "$before_ok" != "1" ]; then
      echo "  ? ${name} —— 破坏前门禁就已不通过，无法判定"
      fail=$((fail+1)); broken+=("${name}(前置不通过)")
    else
      echo "  ✗ 假绿: ${name} —— 破坏后仍通过"
      fail=$((fail+1)); broken+=("${name}")
    fi
  else
    echo "  ✓ 有效: ${name}"
    pass=$((pass+1))
  fi
  eval "$restore" >/dev/null 2>&1
}

# 工作树不干净时默认拒绝运行：本脚本会临时改文件，虽然都会恢复，
# 但与未提交改动混在一起时排错很痛苦。
#
# 例外：在 CI 里（设置 CHORUS_CI=1）必须能跑 —— CI checkout 后工作树是干净的，
# 但某些 runner 会留下构建产物；此时允许运行，因为 CI 里不存在「丢用户改动」的风险。
if [ "${CHORUS_CI:-0}" != "1" ] && [ -n "$(git status --porcelain 2>/dev/null)" ]; then
  echo "工作树有未提交改动，拒绝运行（本脚本会临时修改文件）。"
  echo "请先提交或 stash，再运行 ./scripts/audit-gates.sh"
  echo "（CI 环境设置 CHORUS_CI=1 可跳过此检查）"
  exit 2
fi

echo "=== 门禁有效性审计（每项都是「破坏 → 应变红」）"

# 注意：用 cp 备份而不是 git checkout —— 后者会丢弃该文件**未提交的改动**，
# 在有 in-progress 工作时运行会把用户的工作一起清掉。
probe "check-dead-code" "scripts/check-dead-code.sh" \
  "cp crates/chorus-client/src/lib.rs /tmp/audit-deadcode.bak && printf '\n/// audit probe\npub fn audit_probe_never_called() -> u32 { 42 }\n' >> crates/chorus-client/src/lib.rs" \
  "mv -f /tmp/audit-deadcode.bak crates/chorus-client/src/lib.rs"

probe "check-parity" "scripts/check-parity.sh" \
  "sed -i.bak 's/|\${DESK}:WorktreeMerge/|\${DESK}:nonexistent/' scripts/check-parity.sh" \
  "mv -f scripts/check-parity.sh.bak scripts/check-parity.sh"

probe "check-reachability" "scripts/check-reachability.sh" \
  "sed -i.bak 's/|\${WEB}:session-all/|\${WEB}:no-such-thing/' scripts/check-reachability.sh" \
  "mv -f scripts/check-reachability.sh.bak scripts/check-reachability.sh"

probe "check-hints" "scripts/check-hints.sh" \
  "sed -i.bak 's/|\${WEB}:detectPromptHint/|\${WEB}:no-such-hint/' scripts/check-hints.sh" \
  "mv -f scripts/check-hints.sh.bak scripts/check-hints.sh"

probe "check-interactive" "scripts/check-interactive.sh" \
  "sed -i.bak 's/\$(\"prune-btn\").onclick = () => {/(\"x\").onclick = () => {/' crates/chorus-daemon/web/index.html" \
  "mv -f crates/chorus-daemon/web/index.html.bak crates/chorus-daemon/web/index.html"

# 破坏方式不能写死具体数字：测试数从 219 涨到 223 后，
# 原来的 `s/219 个测试/999 个测试/` 匹配不到任何内容，破坏失效，
# 于是把本来正常的 check-docs 误报成「假绿」（实测踩到）。
# 改成通用写法：把文档里的「N 个测试」整体替换成一个大到不可能的数字。
probe "check-docs" "scripts/check-docs.sh" \
  "sed -i.bak -E 's/[0-9]+ 个测试/99999 个测试/' README.md" \
  "mv -f README.md.bak README.md"

# 末段门禁失败必须反映到退出码。
# 实测（v0.9.132）：check-docs 结尾曾没有 `exit $fail`，第 457 行之后的 24 个门禁
# 即使输出 FAIL，脚本退出码仍是 0 —— CI 与 ci.sh 只看退出码，等于全部失效。
# 这里专门破坏**末段**的一个门禁（README 的 spike 数），确认脚本确实返回非零。
probe "check-docs 末段门禁" "scripts/check-docs.sh" \
  "sed -i.bak 's/\*\*8 个 spike\*\*/**6 个 spike**/' README.md" \
  "mv -f README.md.bak README.md"

# v0.9.164 实测：上面的「spike 数」门禁在 check-docs 的 exit-1 块**之前** ——
# 它通过，但 exit-1 块后面那 9 道门禁（四端矩阵交叉校验 / 类别统计 / 运行方式列 /
# 提取锚点…）即使 fail=1 也照样打印 check-docs OK 并 exit 0（exit-1 在第 783 行，
# 门禁还没跑完就检查过了）。
# 这个 probe 专门破坏**最后一段**的一个门禁（e2e-coverage 的类别统计），确认真的会红。
probe "check-docs 末段门禁（exit 之后）" "scripts/check-docs.sh" \
  "sed -i.bak 's/- 界面与搜索：24/- 界面与搜索：22/' docs/plan/e2e-coverage.md" \
  "mv -f docs/plan/e2e-coverage.md.bak docs/plan/e2e-coverage.md"

# README 技术断言：塞一句「本项目使用 Keychain」但没有实现，必须被拦下
probe "check-claims-readme" "scripts/check-claims-readme.sh" \
  "cp README.md README.md.auditbak && printf '\n本项目凭据只存 OS Keychain。\n' >> README.md" \
  "mv -f README.md.auditbak README.md"

# 上手命令：在 README 里塞一行「用 / 拼接多条命令」，必须被结构层拦下
probe "check-quickstart" "scripts/check-quickstart.sh" \
  "cp README.md README.md.auditbak && printf 'chorus-cli doctor / config / storage\n' >> README.md" \
  "mv -f README.md.auditbak README.md"

# 设计方向：把成果徽章的条件改掉，必须被拦下
probe "check-design-intent" "scripts/check-design-intent.sh" \
  "sed -i.bak 's/health.results > 0/health.results > 999/' crates/chorus-desktop/src/app.rs" \
  "mv -f crates/chorus-desktop/src/app.rs.bak crates/chorus-desktop/src/app.rs"

# cfg 保护：去掉 socket_alive 的 #[cfg(unix)]，必须被拦下
probe "check-cfg-gates" "scripts/check-cfg-gates.sh" \
  "sed -i.bak 's/^#\\[cfg(unix)\\]$//' crates/chorus-desktop/src/app.rs" \
  "mv -f crates/chorus-desktop/src/app.rs.bak crates/chorus-desktop/src/app.rs"

# 工作区安全：给某个验证脚本塞一条 git checkout，必须被拦下
probe "check-worktree-safety" "scripts/check-worktree-safety.sh" \
  "printf '#!/usr/bin/env bash\ngit checkout -- README.md\n' > scripts/zz-probe-tmp.sh" \
  "rm -f scripts/zz-probe-tmp.sh"

# ADR 引用准确性：把 Job Object 的引用改回错误的 0021，必须被拦下
probe "check-adr-refs" "scripts/check-adr-refs.sh" \
  "sed -i.bak 's/见 ADR 0020）/见 ADR 0021）/' README.md" \
  "mv -f README.md.bak README.md"

# ADR 一致性：在 ADR 里塞一句「本项目使用 SQLite」的肯定断言，必须被拦下
probe "check-adr" "scripts/check-adr.sh" \
  "cp docs/adr/0009-event-log-and-snapshot.md docs/adr/0009-event-log-and-snapshot.md.auditbak && \
   printf '\n本项目使用 SQLite 做持久化。\n' >> docs/adr/0009-event-log-and-snapshot.md" \
  "mv -f docs/adr/0009-event-log-and-snapshot.md.auditbak docs/adr/0009-event-log-and-snapshot.md"

probe "check-claims" "scripts/check-claims.sh" \
  "sed -i.bak 's/chorus-cli agents/chorus-cli bogus-cmd-xyz/' docs/getting-started.md" \
  "mv -f docs/getting-started.md.bak docs/getting-started.md"

# cdp-drive 的结果判定：把「脚本返回 FAIL 也算通过」的漏洞改回去，必须被拦下。
# 破坏方式：把 judgeScriptResult 的 FAIL 判断那一行改成永远不匹配。
probe "check-cdp-drive" "scripts/check-cdp-drive.sh" \
  "sed -i.bak 's|if (/^FAIL|if (0 \\&\\& /^FAIL|' scripts/cdp-drive.mjs" \
  "mv -f scripts/cdp-drive.mjs.bak scripts/cdp-drive.mjs"

# 6) 门禁自己声称的项数必须与实际矩阵条目一致
#    （实测：check-reachability 声称 12 项、实际 22 项，覆盖率被低估且无人发现）
# 注意：macOS 自带 bash 3.2 没有 declare -A，用「文件:锚点」的换行字符串代替。
MATRIX_ANCHORS="check-parity.sh:能力名
check-reachability.sh:能力
check-hints.sh:提示类别"
# 用 here-string 而非管道：管道会让 while 在子 shell 里跑，
# pass/fail 的自增会丢失（实测：显示 10 个 ✓ 但只记 7 个有效）。
while IFS= read -r pair; do
  [ -n "$pair" ] || continue
  gate="${pair%%:*}"
  anchor="${pair##*:}"
  # 矩阵条目数
  # 用 index() 做前缀判断，避免把 | 写进 awk 正则（macOS awk 对 \| 处理不同，实测报
  # "illegal primary in regular expression"）
  actual=$(awk -v prefix="# ${anchor}" '
    index($0, prefix) == 1 { inside = 1; next }
    inside && $0 == "MATRIX" { inside = 0; next }
    inside && $0 != "" && substr($0, 1, 1) != "#" { n++ }
    END { print n + 0 }
  ' "scripts/$gate")
  # 输出里声称的数字 —— **要运行门禁看它的 ok 行**，不能 grep 源码。
  # v0.9.165 实测：三个门禁的 ok 行都是 `${item_count} 项` 动态变量，
  # 源码里 grep 'ok   ...（[0-9]+ 项' 永远为空 → claimed 空 → 每项都「✓ 项数自洽」。
  # 这个检查是真空的。改成运行门禁并解析它打印的数字。
  claimed=$("./scripts/$gate" 2>/dev/null | grep -oE '^ok .*（[0-9]+ (项|类)' | grep -oE '[0-9]+' | head -1)
  if [ -z "$claimed" ]; then
    echo "  ✗ ${gate} 的 ok 行里找不到「N 项/类」的数字（前缀格式变了？）"
    fail=$((fail + 1))
  elif [ "$claimed" != "$actual" ]; then
    echo "  ✗ 声称与实际不符: ${gate} 声称 ${claimed}，实际矩阵 ${actual} 条"
    fail=$((fail + 1))
  else
    echo "  ✓ 项数自洽: ${gate}（${actual} 条）"
    pass=$((pass + 1))
  fi
done <<< "$MATRIX_ANCHORS"

echo ""
echo "结果: 有效 ${pass} / 假绿 ${fail}"
if [ "$fail" -gt 0 ]; then
  echo "假绿门禁: ${broken[*]}"
  exit 1
fi

