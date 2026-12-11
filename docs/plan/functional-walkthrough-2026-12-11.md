# Chorus 全功能走查报告（2026-12-11）

> 范围：daemon + CLI + TUI + Web + WASM + 桌面（GPUI）+ 构建/打包/签名 + 真实 agent 启动链路。
> 方法：自动化门禁（CI/E2E）+ 实机按键/浏览器脚本（CDP）+ 截图，逐项记录结论与证据。
> 关联：[状态快照](status-snapshot.md)、[验证日志索引](verification-log-index.md)、[E2E 覆盖矩阵](e2e-coverage.md)。

## 1. 环境

- macOS（Apple Silicon），Xcode 27.2 + Metal Toolchain；`claude` 2.1.318、`codex` 0.166.0 已安装
- 构建：`cargo build --workspace`；应用：`scripts/build-macos-app.sh --install`
- 签名：本机钥匙串**暂无 Developer ID 证书**（`security find-identity -v -p codesigning` → 0），
  当前使用 ad-hoc；分发签名/公证路径已就绪（见第 6 节）

## 2. 总览

| 层面 | 结果 |
| --- | --- |
| 全量门禁 `ci.sh --cross --spikes --e2e` | **通过**（当时 84 组；2026-12-11 晚起为 85 组，见验证日志 V-284+） |
| 严格体检 `ci-repeat 2 --strict-latency` | 最近一次 **2/2 通过** |
| CLI 命令走查 | **32/32 通过**（含凭据导出参数修正后复验） |
| TUI 快照/按键 | 5 种面板快照 + 创建/导出/搜索/审批按键链路通过 |
| Web（浏览器脚本） | 16 项检查全过（输出/审批/搜索/成果/导出/分享/运维/插件） |
| WASM（浏览器脚本） | 9 项检查全过（agent 列表/终端/成果/审批/休眠/创建/运维） |
| 桌面（GPUI） | probe/搜索/导出/开窗/窗口记忆/对话框/审批回放+反馈/命令面板/分享/demo/重连 全过 |
| 按需 E2E | GPUI、.app 打包、真实 claude 4 条链路全部通过 |
| 文档门禁 `check-docs.sh` | 通过（测试数/E2E/ADR/矩阵/链接/wasm 体积） |

## 3. CLI 走查明细（实测命令）

| 组 | 命令 | 结果 |
| --- | --- | --- |
| 会话 | `list` `snapshot` `events --json` `send` `tail` `resize` `kill` | 通过 |
| 成果 | `export-results` `export-html` | 通过（Markdown/自包含 HTML，转义正确） |
| 分享 | `share` `share-list` `share-revoke` | 通过（生成/审计/即时失效） |
| 审批 | `approval` `approve` `deny` `policy` `policy allow/deny` `policy-audit` | 通过 |
| 运维 | `doctor` `diagnostics --to` `config` `storage` `audit` `plugins` `prune --keep` | 通过 |
| 凭据 | `device-keygen` `vault-set/list/get/status/export` `export` | 通过（`--out` 落盘） |
| 元信息 | `info` `agents` | 通过（探测到 claude-code 2.1.318 / codex 0.166.0） |

## 4. 四端功能矩阵（本轮实测）

| 功能 | CLI | TUI | Web | WASM | 桌面 |
| --- | --- | --- | --- | --- | --- |
| 会话列表/实时输出 | ✅ | ✅ | ✅ | ✅ | ✅ |
| 新建会话（agent+工作区） | ✅ | ✅（按键） | ✅（面板） | ✅（下拉+工作区） | ✅（对话框） |
| 搜索/高亮/跳转 | — | ✅ | ✅ | ✅ | ✅ |
| 成果面板 | ✅（导出） | ✅ `R` | ✅ | ✅ | ✅（右侧面板） |
| 导出 MD/HTML | ✅ | ✅ `E/H` | ✅ | MD ✅ / HTML — | ✅ `e/H` |
| 只读分享 | ✅ 生成/列表/撤销 | — | ✅ 生成/列表/撤销 | — | ✅ 命令面板 |
| 审批 | ✅ 记录/结论 | ✅ `y/n` | ✅ 按钮 | ✅ 按钮 | ✅ `y/n`+反馈条 |
| 健康徽章 | — | ✅ | ✅ | ✅ | ✅ |
| 运维视图 | ✅ | ✅ `x/c/o` | ✅ | ✅ | ✅（状态栏/命令面板） |
| 断线重连 | — | ✅ | ✅（横幅+重订阅） | ✅（计数+重拉） | ✅（resume+提示） |

## 5. 本轮发现与处理

| 发现 | 处理 |
| --- | --- |
| `vault-export/export` 的 `--to` 语义是**收件方公钥(hex)**，但帮助只写 `--to p`，易误传文件路径 | 帮助改为 `--to <pubkey> [--out F]`；新增 `--out` 落盘；误传路径给出明确提示；`e2e-cli` 增加断言 |
| 本机无 Developer ID 证书（账号已授权但证书未安装） | 打包脚本支持自动发现 Developer ID + 公证；当前回退 ad-hoc 并明确提示；README 写明三步准备 |
| 走查脚本自身的选择器/时序问题（非产品缺陷） | 修正后复验：Web `#approval-row`、`#doctor-list`（需点刷新）、WASM `#storage/#doctor`、下拉选项渲染时序 |

本轮未发现新的产品级功能缺失；此前会话修复的缺陷（Web 中文乱码、桌面回放丢审批/丢退出、桌面起 shell 而非 agent、TUI Enter 无效、Web 滚动被拉底）在走查中均表现正常。

## 6. 构建 / 打包 / 签名

```bash
./scripts/build-macos-app.sh --install
# 输出示例：
# 未发现 Developer ID 证书：使用 ad-hoc 签名（本机可用；对外分发会被 Gatekeeper 提示）
# 签名校验: OK（ad-hoc）
# 已安装到: ~/Applications/Chorus.app
```

分发路径（证书安装后自动启用，详见 README「分发签名与公证」）：

```bash
xcrun notarytool store-credentials chorus-notary --apple-id <id> --team-id <team> --password <pw>
CHORUS_NOTARY_PROFILE=chorus-notary ./scripts/build-macos-app.sh --release --install
```

## 7. 真实 agent 链路（不消耗额度）

| 用例 | 结果 |
| --- | --- |
| `e2e-real-agent.sh` | claude 在 PTY 中启动，输出信任提示 |
| `e2e-tui-claude.sh` | TUI 渲染真实 claude 会话并命中信任提示 |
| `e2e-claude-trust.sh` | 信任确认后进入交互式 REPL |
| `e2e-tui-claude-drive.sh` | TUI 原始按键驱动真实 claude 进入 REPL |

仍**未**发送模型 prompt（需用户授予额度）。

## 8. 已知未覆盖 / 限制

1. Windows：仅 CI 交叉编译，未真机。
2. Kotlin/Android 绑定：未构建（本机缺 JDK）。
3. WASM：体积 249,257/260,000（96%），不提供 HTML 导出；新能力优先 Web。
4. 真实 prompt 流程：未自动验证（额度）。
5. 真人手感（CJK 输入法 / 滚轮 / 字号观感）：需用户实机确认。
6. Developer ID 证书未安装：分发签名/公证未在本机跑通全流程（工具链已就绪）。

## 9. 复现方式

```bash
./scripts/ci.sh --cross --spikes --e2e            # 全量门禁
./scripts/ci-repeat.sh 2 --cross --spikes --e2e --strict-latency
./scripts/check-docs.sh
./scripts/e2e-desktop.sh                          # 桌面（含 probe/导出/对话框/审批/面板/分享/重连）
for s in e2e-gpui-spike e2e-desktop-bundle e2e-real-agent e2e-tui-claude e2e-claude-trust e2e-tui-claude-drive; do ./scripts/$s.sh; done
```
