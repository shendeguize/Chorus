# Chorus

**多端同频、多 Agent 合奏的跨端 Agent 开发环境。**

Chorus 是一个全栈 Rust 的 Agent 编排与管控层：它不提供模型、不转售 token、不自研 agent，
而是把你自己已经订阅、已经安装的 Agent CLI 与模型供给，组织成可在桌面、终端、浏览器与手机上
统一观察与接管的会话集群。

- **同一份状态**：daemon 权威 + append-only 事件日志，桌面 / TUI / Web / 手机看到同一条事件流。
- **多机多环境**：每台机器一个 daemon，可选 server 做控制面；Agent 永远跑在它所在的 Host 上。
- **多 Agent 并行**：每个 Agent 独立 worktree、独立 PTY、独立审批，互不污染。
- **插件化交付**：核心只保留地基，全功能由官方插件集预装交付，可逐项禁用；第三方插件跑在 WASM 沙箱里。
- **自带供给**：凭据只存 OS Keychain，跨设备同步端到端加密，服务端不见明文。

> 状态：v0（M2 进行中）。事件日志（批量落盘 + 崩溃恢复 + 压缩/LogTruncated）、会话管理、daemon 控制面（Unix + TCP，强制配对鉴权 + 设备吊销）、客户端、TUI、CLI、插件宿主（capability manifest + WASM 沙箱）已落地；真实 `claude` CLI 已验证到「信任提示 → 按�� → 进入 REPL」的交互闭环（不发模型 prompt）。S1（GPUI）受本机 Metal 工具链阻塞。Web 壳可用 `chorus-daemon --http 127.0.0.1:8080 --ws 127.0.0.1:8081 --token <t>` 后浏览器打开 `http://127.0.0.1:8080/`（支持 `?token=<t>&demo=1` 自动连接/建演示会话）。

![Chorus Web 壳](docs/assets/web-shell.png)

见 [验证日志](docs/plan/verification-log.md)。

## 架构

```
GPUI 桌面 │ Ratatui TUI │ WASM Web │ iOS/Android 原生壳 │ VS Code 扩展
                        │   Chorus Wire Protocol v1（WS 二进制 CBOR + REST）
        ┌───────────────▼───────────────┐      ┌───────────────────────────┐
        │ chorus-daemon（每台 Host 一个） │◄────►│ chorus-server（可选控制面） │
        │ 会话池 / PTY / 事件日志 /       │ 事件 │ 汇聚 / 跨机调度 / 设备认证  │
        │ workspace / 插件宿主 / 注册表   │ 上行 │ 凭据 E2EE 中继             │
        └───────────────┬───────────────┘      └───────────────────────────┘
                        │ native + WASM 插件
   Agent 适配器 │ 模型 provider │ 通知 │ 看板 │ 成本 │ 语音 │ Git/PR
```

## 仓库结构

```
crates/            Rust workspace（core / proto / daemon / host / plugin-host / plugins / cli）
crates/            UI：ui-kit / desktop(GPUI) / tui(ratatui) / web(WASM)
crates/mobile-core uniffi 导出 Swift/Kotlin 绑定
platforms/ios      SwiftUI 薄壳
platforms/android  Compose 薄壳
clients/vscode     TS 薄扩展
docs/adr          架构决策记录（0001–0019）
docs/plan         方案清单
spikes/           M0 技术验证工程
```

## 文档

- [方案清单](docs/plan/chorus-solution.md)
- [架构决策记录](docs/adr/0001-naming-and-positioning.md)
- [贡献指南](CONTRIBUTING.md)
- [安全策略](SECURITY.md)
- [商标说明](TRADEMARKS.md)

## 许可证

MIT 或 Apache-2.0，任选其一。商标不在授权范围内，见 [TRADEMARKS.md](TRADEMARKS.md)。
