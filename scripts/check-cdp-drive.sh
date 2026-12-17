#!/usr/bin/env bash
# cdp-drive.mjs 的 script 模式判定自测（不需要 Chrome）。
#
# 动机（v0.9.163）：`cdp-drive.mjs script <url> <script> <mustContain> <ready>` 的
# 判定只检查 mustContain 子串。调用方里 79 处有 44 处传空 mustContain（`""`），
# 于是脚本里 `return 'FAIL ...'` 会被原样打印成
#   `CDP-PASS script result="FAIL step-wasm-create-status: ..."`
# 并且 **exit 0** —— 那些 E2E 的失败分支从来没有让 CI 红过。
# 这个自测用 node 跑 cdp-drive 的纯函数 `judgeScriptResult`，确保 FAIL 会被判失败。
set -uo pipefail
cd "$(dirname "$0")/.."

if ! command -v node >/dev/null 2>&1; then
  echo "check-cdp-drive SKIP：本机没有 node"
  exit 0
fi

if node scripts/cdp-drive.mjs --self-test; then
  echo "ok   cdp-drive 判定：FAIL 结果被判失败，mustContain 命中才通过"
else
  echo "FAIL cdp-drive 的脚本结果判定失效（FAIL 被当成 PASS）"
  exit 1
fi
