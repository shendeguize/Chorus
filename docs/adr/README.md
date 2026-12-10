# ADR 索引

架构决策记录（Architecture Decision Records）。新增决策请复制 [0000-template.md](0000-template.md)。

| 编号 | 决策 | 状态 |
| --- | --- | --- |
| [0001](0001-naming-and-positioning.md) | 项目命名与定位：Chorus | Accepted |
| [0002](0002-all-rust-boundary.md) | 全栈 Rust，仅两处宿主语言例外 | Accepted（GPUI 受阻，Slint 回退已验证） |
| [0003](0003-single-kernel-thin-shells.md) | 单一内核 + 多薄壳 | Accepted |
| [0004](0004-no-commercialization.md) | 不做商业化，凭据与订阅用户自持 | Accepted |
| [0005](0005-external-agents-only.md) | 不自研 Agent，仅做外部接入 | Accepted（claude/codex 适配器已探测） |
| [0006](0006-daemon-first-domain-model.md) | daemon-first 与五层领域模型 | Accepted |
| [0007](0007-platform-and-release-order.md) | 平台与发布顺序 | Accepted |
| [0008](0008-plugin-trust-model.md) | 插件双层信任模型 | Accepted（宿主 MVP 已落地） |
| [0009](0009-event-log-and-snapshot.md) | 事件日志 + 快照的同步模型 | Accepted（批量落盘 + 崩溃恢复已验证） |
| [0010](0010-vscode-thin-extension.md) | VSCode 薄扩展与 IDE 能力收敛 | Proposed |
| [0011](0011-minimal-core-official-plugins.md) | 核心最小化与官方插件集 | Accepted |
| [0012](0012-direct-connect-relay-deferred.md) | 远程直连优先，E2EE relay 留接口 | Accepted |
| [0013](0013-gpui-desktop-wasm-web.md) | 桌面 GPUI、Web 复用 WASM | Proposed（GPUI 环境受阻） |
| [0014](0014-isolation-levels.md) | 隔离层级：L0 本机进程 + L1 容器 | Accepted（L0 已实现） |
| [0015](0015-identity-pairing-e2ee.md) | 身份：单用户多设备、配对码与 E2EE 凭据 | Accepted（配对/token MVP 已实现） |
| [0016](0016-feature-freeze-line.md) | 功能冻结线与四项不做 | Accepted |
| [0017](0017-local-git-workflow.md) | 本地 git 流程 | Accepted |
| [0018](0018-wire-protocol-v1.md) | 协议 v1 与版本策略 | Proposed（NDJSON 过渡，CBOR 帧已就绪） |
| [0019](0019-testing-and-gates.md) | 测试与发布门禁 | Accepted |
| [0020](0020-process-tree-reaping.md) | 进程树回收语义：进程组 / Job Object | Accepted（Unix + Windows 实现，Windows 待真机） |
| [0021](0021-pty-dependency-strategy.md) | PTY 依赖策略：vendor vs 替换 | Proposed |
| [0022](0022-observability-and-ops.md) | 可观测与运维面（doctor/diagnostics/config/容量治理） | Accepted |
| [0023](0023-cross-shell-consistency-testing.md) | 跨壳一致性测试策略 | Accepted |

## 约定

- 状态用 Accepted / Proposed / Superseded / Deprecated；
- 已实现但仍有待办的 ADR，在状态列注明范围；
- 每条 ADR 末尾可追加「实现进展」小节，记录验证证据与遗留项。
