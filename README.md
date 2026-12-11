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

> 状态：v0（M1 收尾 / M2 进行中）。已落地：事件日志（批量落盘 + 崩溃恢复 + 压缩/LogTruncated）、会话管理、
> daemon 控制面（Unix + TCP + WS，强制配对鉴权 + 设备吊销）、客户端、TUI、CLI、Web 壳、WASM 客户端、
> 插件宿主（capability manifest + WASM 沙箱 + 签名/多信任根 + 审计轮转）、凭据保险库（X25519+AEAD，
> Ed25519 签名、seq 防重放、LWW 合并、主密钥轮换与 epoch 广播）。
>
> 三个薄壳（TUI / Web / WASM）已对齐同一套能力：会话、配对、凭据、插件、同步状态。
> 真实 `claude` CLI 已验证到「信任提示 → 按键 → 进入 REPL」的交互闭环（不发模型 prompt）。
> S1（GPUI）已解锁：Xcode 27 + Metal Toolchain 下窗口可创建（`--gpui` 冒烟，非默认 CI）。
>
> 运维：`doctor`（10 项自检）/`diagnostics` 诊断包/`config` 配置快照/`storage`+自动清理，CLI/TUI/Web/WASM 同源。
>
> 验证规模：**140 个测试**、**78 组 E2E**（含 4 组真实 claude）、**6 个 spike**，本地跑
> `scripts/ci.sh --cross --spikes --e2e --real-agent`。Web 壳：`chorus-daemon --http 127.0.0.1:8080
> --ws 127.0.0.1:8081 --token <t>` 后打开 `http://127.0.0.1:8080/`（支持 `?token=<t>&demo=1`）。

![Chorus Web 壳](docs/assets/web-shell.png)

见 [验证日志](docs/plan/verification-log.md)。

### 桌面壳（macOS）

```bash
./scripts/build-macos-app.sh --install     # 生成并安装 ~/Applications/Chorus.app
open ~/Applications/Chorus.app             # 双击同样可以
```

没有 daemon 时窗口也会打开并提示「未连接 daemon」，启动 daemon 后按 `r` 重试即可。

## 运维快速上手

```bash
# 1) 一条命令看健康（10 项检查；CLI 另含 IPC 延迟与协议匹配）
./target/debug/chorus-cli --socket /tmp/chorus.sock doctor

# 2) 收集诊断包（CLI/TUI 按 x/Web 下载按钮/WASM 运维区都能取）
./target/debug/chorus-cli --socket /tmp/chorus.sock diagnostics --to chorus-diagnostics.json

# 3) 查看实际生效配置（含默认值、合法性与「需重启生效」标注）
./target/debug/chorus-cli --socket /tmp/chorus.sock config

# 4) 稳定性体检：重复跑 CI 并汇总每轮结果（失败自动保留日志）
./scripts/ci-repeat.sh 3 --strict-latency
```

常见现象对照：

| 现象 | 先看 | 常见原因 |
| --- | --- | --- |
| 连不上 daemon | `doctor` 的 `server`/`data_dir_writable` | socket 路径过长、目录不可写、权限非 0600 |
| 会话没起来/没退出 | `diagnostics.event_tails` | 卡在 `AgentSpawned`（spawn 失败）或长时间 `PtyChunk`（等待输入） |
| 界面提示协议不兼容 | `doctor` 的 `proto_match` | daemon 与 CLI/页面/WASM 版本不一致，需升级一端 |
| 磁盘将满 | `doctor` 的 `disk_space` + `storage` | 设 `CHORUS_DISK_MIN_FREE_MB` 或 `prune --keep` 清理旧退出会话 |
| 改了配置不生效 | `config` 的 `restart_required` | 配置在启动时读取，改完需重启 daemon |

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
crates/            Rust workspace
  chorus-proto     协议 v1（CBOR 帧编解码）
  chorus-core      事件日志 / 会话管理
  chorus-host      PTY / 进程树回收
  chorus-daemon    daemon（Unix/TCP/WS 控制面、Web 壳、插件、凭据、同步）
  chorus-client    daemon 客户端
  chorus-cli       CLI
  chorus-tui       ratatui TUI
  chorus-term      终端仿真
  chorus-plugin-host / chorus-plugins-official
  chorus-sign      ed25519 插件签名
  chorus-secrets   凭据保险库 + 设备 E2EE
  chorus-wasm      浏览器 WASM 客户端（cdylib，构建产物在 www/）
  chorus-ui-kit / chorus-desktop(GPUI, 阻塞) / chorus-web / chorus-mobile-core
platforms/ios      SwiftUI 薄壳
platforms/android  Compose 薄壳
clients/vscode     TS 薄扩展
docs/adr          架构决策记录（0001–0023）
docs/plan         方案清单 + 验证日志
spikes/           M0 技术验证工程（s1–s7）
```

## 文档

- [方案清单](docs/plan/chorus-solution.md)
- [架构决策记录](docs/adr/0001-naming-and-positioning.md)
- [贡献指南](CONTRIBUTING.md)
- [安全策略](SECURITY.md)
- [商标说明](TRADEMARKS.md)

## 许可证

MIT 或 Apache-2.0，任选其一。商标不在授权范围内，见 [TRADEMARKS.md](TRADEMARKS.md)。
