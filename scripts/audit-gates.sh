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
  eval "$breakcmd" >/dev/null 2>&1
  if eval "./$gate" >/tmp/gate-audit.log 2>&1; then
    echo "  ✗ 假绿: ${name} —— 破坏后仍通过"
    fail=$((fail+1)); broken+=("$name")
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

probe "check-docs" "scripts/check-docs.sh" \
  "sed -i.bak 's/219 个测试/999 个测试/' README.md" \
  "mv -f README.md.bak README.md"

probe "check-claims" "scripts/check-claims.sh" \
  "sed -i.bak 's/chorus-cli agents/chorus-cli bogus-cmd-xyz/' docs/getting-started.md" \
  "mv -f docs/getting-started.md.bak docs/getting-started.md"

echo ""
echo "结果: 有效 ${pass} / 假绿 ${fail}"
if [ "$fail" -gt 0 ]; then
  echo "假绿门禁: ${broken[*]}"
  exit 1
fi
