# Chorus 状态快照（2026-12-17）

> 用于交接与回顾：当前能力、验证证据、已知限制、下一步。更完整的历史见
> [验证日志索引](verification-log-index.md) 与 [E2E 覆盖矩阵](e2e-coverage.md)。

## 指标

| 项 | 数值 |
| --- | --- |
| 提交 / 受版本管理文件 | 1263 / 331（截至 e42ffee） |
| Rust 代码规模 | 17 crate，约 30.9k 行 |
| 单元 / 集成测试 | **248** 通过 |
| E2E 脚本 | **90** 个（`ci.sh --e2e` 运行 81 + 按需分支 6 + 仅 CI 1 + 手动 2） |
| 架构决策记录 | ADR 0001–0023 |
| WASM 产物 | 251,029 / 260,000 字节（高水位，新能力优先 Web） |
| 验证记录 | 690 条（索引见 verification-log-index.md） |
| 里程碑 tag | `v0.1.0-m1`（M1 收尾） |
| 严格门禁 | 连续多轮 `ci-repeat 2 --strict-latency` 2/2 通过 |

## 四端能力矩阵

| 能力 | 桌面（GPUI） | TUI | Web | WASM |
| --- | --- | --- | --- | --- |
| 实时输出 + 断线重连 | ✅ | ✅ | ✅ | ✅ |
| 搜索（高亮 / 跳转） | ✅ `/` + `n/N` | ✅ `Ctrl+F` + `n/N` | ✅ 输出搜索 | ✅ 终端搜索 |
| 成果面板 | ✅ | ✅ `R` | ✅ | ✅ |
| 导出 Markdown | ✅ `e` | ✅ `E` | ✅ | ✅ |
| 导出 HTML | ✅ `H` | ✅ `H` | ✅ | —（体积） |
| 只读分享链接 | ✅ 命令面板 | ✅ `S` 生成 · `L` 列出 · `X` 撤销 | ✅ 生成/列表/撤销 | ✅ 生成/列表/撤销 |
| 会话健康徽章 | ✅ | ✅ | ✅ | ✅ |
| 会话中断（Ctrl+C） | ✅ `x`（发送 ETX） | ✅ `Ctrl+C`/原始按键 | ✅ 中断按钮（二次确认） | ✅ 中断按钮（二次确认） |
| 审批（含结论反馈） | ✅ y/n + 绿/红条 | ✅ y/n | ✅ 按钮 | ✅ 按钮 |
| 新建会话（agent + 工作区） | ✅ `N` 对话框 | ✅ `a` 面板 | ✅ 侧栏面板 | ✅ 下拉 |
| agent 探测列表 | ✅ | ✅ | ✅ | ✅ |
| HTML/诊断/配置运维视图 | ✅ | ✅ `x`/`c`/`o` | ✅ | ✅ |
| 清理已退出会话（prune） | ✅ 命令面板 | ✅ 命令面板 | ✅ 清理按钮 | ✅ 清理按钮 |

其他：命令面板（`Cmd+K`）、UI 字号（`Cmd +/-` 持久化）、窗口尺寸记忆、空态引导、
daemon 重启自动续接提示、审批触发上下文（reason + detail）。

## 全功能走查

2026-12-11 按用户要求完成一次完整走查（CLI 32 命令 / TUI / Web / WASM / 桌面 / 真实 agent /
打包签名），报告见 [functional-walkthrough-2026-12-11.md](functional-walkthrough-2026-12-11.md)。
结论：全部通过；遗留限制见该报告第 8 节。

## 如何复现验证

```bash
./scripts/ci.sh --cross --spikes --e2e          # 常规门禁（实测 24m48s / 2026-12-16）
./scripts/ci-repeat.sh 2 --cross --spikes --e2e --strict-latency   # 稳定性体检
./scripts/check-docs.sh                        # 文档事实/链接/体积门禁
./scripts/build-macos-app.sh --install         # 打包并安装 ~/Applications/Chorus.app
```

按需（会启动真实 claude，但不发送 prompt、不消耗额度）：

```bash
./scripts/e2e-real-agent.sh      # claude 在 PTY 启动
./scripts/e2e-tui-claude.sh      # TUI 渲染真实 claude 并命中信任提示
./scripts/e2e-claude-trust.sh    # 信任提示 → 交互式 REPL
./scripts/e2e-tui-claude-drive.sh# TUI 原始按键驱动 claude 进 REPL
./scripts/e2e-gpui-spike.sh      # GPUI 窗口 + 10 万行虚拟列表
./scripts/e2e-desktop-bundle.sh  # .app 打包（Info.plist/图标/签名）与运行
```

## 已知限制

1. **Windows**：仅有 CI 编译交叉验证，未真机运行。
2. **Kotlin / Android**：uniffi 绑定未构建（本机缺 JDK）；Swift 侧已解析验证。
3. **WASM**：体积接近门禁（96%），新能力默认走 Web 壳。
4. **真实 agent 完整 prompt 流程**：未在仓库自动验证（需用户额度授权）；
   「启动 → 信任提示 → 按键 → REPL」链路已实测通过。
5. **真人手感**：CJK 输入法、滚轮/触控板、字号观感需用户实机确认（无法自动化）。

## 下一步（需要用户输入）

- 试用 `~/Applications/Chorus.app` 并反馈手感问题
- 授权一次真实 prompt（最小任务），补齐「agent 真正干活」的端到端证据
- 指定新的功能方向或集成目标（如某 IDE / 某类 agent 工作流）
