# Chorus

[![ci](https://github.com/shendeguize/Chorus/actions/workflows/ci.yml/badge.svg)](https://github.com/shendeguize/Chorus/actions/workflows/ci.yml)
[![release](https://img.shields.io/github/v/release/shendeguize/Chorus?include_prereleases&label=release)](https://github.com/shendeguize/Chorus/releases)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)

**多端同频、多 Agent 合奏的跨端 Agent 开发环境。**

Chorus 是一个全栈 Rust 的 Agent 编排与管控层：它不提供模型、不转售 token、不自研 agent，
而是把你自己已经订阅、已经安装的 Agent CLI 与模型供给，组织成可在桌面、终端、浏览器与手机上
统一观察与接管的会话集群。

- **同一份状态**：daemon 权威 + append-only 事件日志，桌面 / TUI / Web / 手机看到同一条事件流。
- **多机多环境**：每台机器一个 daemon；Agent 永远跑在它所在的 Host 上。跨机控制面（server）仍是规划，当前未实现。
- **多 Agent 并行**：每个 Agent 独立 PTY、独立事件日志、独立审批，互不干扰；
  可选 `--worktree` 为每个会话建独立 git worktree（同一仓库并行改动互不冲突）。
  内置 8 适配器目录（claude-code / codex / claude-acp / cursor-cli / opencode / gemini-cli / crush / goose），
  自动识别已安装项，GUI 场景也能找到 nvm 等非默认 PATH 里的可执行文件。
  **其中 `claude-acp` 使用 ACP（stdio JSON-RPC）协议**：由 daemon 的 ACP 后端承载
  （握手 initialize/session-new，用户输入包装为 session/prompt），输出同样汇入统一事件流，
  因此桌面 / TUI / Web / WASM 无需差异处理。
- **插件化交付（部分）**：第三方插件跑在 WASM 沙箱里（签名可选校验，启动时从
  `<data>/plugins` 扫描加载）。官方插件集 `chorus-plugins-official` 目前是**骨架**
  （只实现 agent 适配器的探测与启动规格，编译进 daemon），模型 provider / 通知 / 看板等
  仍在 M2；**尚无「逐项禁用」的机制**（启动时统一加载，没有启停开关）。
- **自带供给**：凭据加密存于本地数据目录（`master.key` + `vault.enc`，AES 加密），跨设备同步走端到端加密，服务端不见明文。

> 状态：v0（M1 收尾 / M2 进行中）。四个壳（桌面 / TUI / Web / WASM）已对齐同一套能力，
> 并且都在常规 CI 里做端到端验证：
>
> - **会话**：实时输出、断线重连、daemon 重启自动续接、历史待审批回放
> - **新建会话**：四端均可选择本机探测到的 agent（claude / codex）与工作区
> - **搜索**：桌面 `/` 过滤 + 命中高亮 + `n/N` 跳转；TUI `Ctrl+F` + 高亮 + `n/N`；Web/WASM 输出搜索
> - **成果**：成果面板（四端）+ Markdown/HTML 导出 + **只读分享链接**（24h、免鉴权打开）
> - **健康与审批**：会话行显示成果数/待审批；审批卡片带触发上下文，结论有绿/红反馈条
> - **Agent 前置提示**：信任目录 / 登录提示在 TUI 状态栏、Web 与 WASM 提示条、桌面横幅都显示（同一份 `chorus_core::prompt::detect_hint`）
> - **体验**：桌面命令面板（`Cmd+K`）、UI 字号缩放（`Cmd +/-`）、窗口尺寸记忆、空态引导
>
> 运维：`doctor`（daemon 侧 10 项自检 + 客户端 2 项）/`diagnostics` 诊断包/`config` 配置快照/`storage`+自动清理，CLI/TUI/Web/WASM 同源。
>
> 验证规模：**248 个测试**、**90 组 E2E**（含 4 组真实 claude 二进制链路）、**8 个 spike**（`ci.sh --spikes` 运行其中 5 个）。本地门禁：
> `scripts/ci.sh --cross --spikes --e2e`；稳定性体检：`scripts/ci-repeat.sh 2 --e2e --strict-latency`（**必须带 `--e2e`**，否则 `--strict-latency` 不生效）。
> 验证记录索引见 [verification-log-index.md](docs/plan/verification-log-index.md)（676 条）。
>
> **已知限制**：**Windows 上 daemon 尚未实现**（需要 Job Object 做进程树回收，见 ADR 0020），
> 二进制能编译但**一运行就退出**并打印说明 —— 即 Windows 目前无法实际使用，
> 只有 CI 的编译验证。
> **Linux 上没有桌面壳**（GPUI 的传递依赖 `xattr 0.2.3` 在 Linux 编译失败，
> 见 ADR 0013）：daemon / CLI / TUI / Web 四件都完整可用，只是没有原生窗口界面。
> Kotlin/Android 绑定未构建（缺 JDK）；
> WASM 体积接近门禁（249KB/260KB），新能力优先走 Web 壳。
>
> **桌面壳中文输入法（IME）已接通**：自定义 Element + `EntityInputHandler`，
> 系统输入法可工作（组合中 Esc 取消、Enter 不误发送、组字区下划线），
> **候选窗跟随光标**（用排版几何把字符位置换算成屏幕坐标），支持**鼠标点选定位**。
>
> **真实 agent 完整链路已实测**：`scripts/e2e-real-agent-prompt.sh` 走完
> 「信任页 → REPL → 发 prompt → 模型回复 → 成果导出」全程（需 `CHORUS_REAL_PROMPT=1`，
> 会消耗模型额度，故默认不进 CI）。

![Chorus Web 壳](docs/assets/web-shell.png)

见 [验证日志](docs/plan/verification-log.md) 与 [验证记录索引](docs/plan/verification-log-index.md)；
性能实测基线见 [性能基线](docs/plan/performance-baseline.md)；
E2E 覆盖清单见 [E2E 覆盖矩阵](docs/plan/e2e-coverage.md)（90 个脚本，含运行方式与覆盖点）；
能力现状与限制的一页式总览见 [状态快照](docs/plan/status-snapshot.md)。

### 多 Agent 并行：git worktree

同一仓库开多个 agent 会话时，加 `--worktree` 让每个会话在自己的 `git worktree` 里工作。
改完之后用 `worktree-status` 预览、`worktree-merge` 合并回主仓库（冲突会完全回滚，
主仓库不干净时会拒绝合并）。加 `--verify "<你的测试命令>"` 可在合并后跑校验，
**失败自动回滚** —— 这是 git 抓不到的语义冲突的最后防线。
命令按项目来：Rust 用 `cargo test`、Node 用 `npm test`、Python 用 `python -m pytest`；
**写成该项目里不存在的命令会导致每次合并都被回滚**。

```bash
./target/release/chorus-cli --socket /tmp/chorus.sock \
  create --program claude --agent claude-code --workspace ~/repo --worktree
```

- worktree 建在 `<repo>/.chorus/worktrees/<agent>-<ts>`，detached HEAD，不占用分支名
- 会话的 `meta.json` 记录该路径，`resume` 会回到同一目录（改动上下文不丢）
- 会话被 `prune` 清理时自动 `git worktree remove`，不会泄漏磁盘
- 非 git 仓库会明确报错，不会静默降级

### 移动端内核（iOS / Android）

`crates/chorus-mobile-core` 通过 uniffi 导出最小 API（连接 / 会话列表 / 输出 / 审批），
Swift 与 Kotlin 绑定均可生成；Swift 侧已实测可连 daemon 取数据。

```bash
cargo build -p chorus-mobile-core
cargo run -p chorus-mobile-core --bin chorus-uniffi-bindgen -- \
  generate --library target/debug/libchorus_mobile_core.dylib --language swift --out-dir out/swift
```

**iOS**：`platforms/ios/ChorusApp` 是**可构建、可安装**的 SwiftUI 薄壳
（约 190 行），已在模拟器实测连上 daemon 取数据；用 `./scripts/ios-shell.sh verify` 可复现。

**Android**：`platforms/android` **仍是占位目录**（未实现）。本机无 JDK，尚未构建验证；
交付的只有 Kotlin 绑定的生成（1878 行，未编译）。

### VSCode 扩展

```bash
cd clients/vscode && npm install && npm run compile
# 在 VSCode 里以「扩展开发宿主」打开 clients/vscode 即可加载
```

侧栏「Chorus」视图列出会话（agent · 状态 · 需审批 · ✓成果数），点击查看输出；
命令：刷新 / 批准 / 拒绝 / 切换 Host。连接配置在设置里：`chorus.socket`（默认
`/tmp/chorus.sock`）或 `chorus.host` + `chorus.port` + `chorus.token`（远程）。

### 桌面壳（macOS）

![Chorus 桌面壳](docs/assets/desktop-shell.png)

```bash
./scripts/build-macos-app.sh --install     # 生成并安装 ~/Applications/Chorus.app
open ~/Applications/Chorus.app             # 双击同样可以
```

没有 daemon 时窗口也会打开并提示「未连接 daemon」，启动 daemon 后按 `r` 重试即可。

#### 分发签名与公证（Developer ID）

打包脚本会自动选择签名方式：

| 条件 | 结果 |
| --- | --- |
| 钥匙串有 `Developer ID Application` 证书 | 用该证书签名（hardened runtime + timestamp） |
| 未安装证书 | 退回 **ad-hoc**（本机自用可用，对外分发会被 Gatekeeper 提示） |
| 设置了 `CHORUS_SIGN_IDENTITY` | 强制使用指定身份 |
| 额外设置 `CHORUS_NOTARY_PROFILE` | 自动提交公证并装订票据（仅 Developer ID 时） |

首次准备（只需一次，需 Apple Developer 账号）：

```bash
# 1) 在 Xcode > Settings > Accounts 登录开发者账号，Manage Certificates 创建
#    "Developer ID Application" 证书（或从 developer.apple.com 下载 .cer 导入钥匙串）
security find-identity -v -p codesigning      # 应能看到 Developer ID Application

# 2) 保存公证凭据（app-specific password 在 appleid.apple.com 生成）
xcrun notarytool store-credentials chorus-notary \
  --apple-id "<AppleID>" --team-id "<TEAMID>" --password "<app-specific-password>"

# 3) 带公证打包
CHORUS_NOTARY_PROFILE=chorus-notary ./scripts/build-macos-app.sh --release --install
```

验签与公证结果：

```bash
codesign -dv --verbose=2 ~/Applications/Chorus.app
spctl -a -vv ~/Applications/Chorus.app      # Developer ID + 公证后应为 accepted
xcrun stapler validate ~/Applications/Chorus.app
```

常用按键：

| 按键 | 作用 |
| --- | --- |
| `N` | 新建会话（对话框：↑↓ 选 agent，Tab 切工作区） |
| `Cmd+K` | 命令面板（新建 / 刷新 / 导出 / 分享 / 搜索 / 退出） |
| `/` · `n`/`N` | 搜索对话 · 在命中之间跳转 |
| `e` / `H` | 导出成果 Markdown / HTML |
| `y` / `n` | 批准 / 拒绝待审批 |
| `Cmd +/-` / `Cmd+0` | 调整 / 复位 UI 字号 |
| `Cmd+B` / `Cmd+J` | 折叠会话栏 / 展开成果栏（对话优先布局） |
| `Cmd+Shift+F` | 跨会话全局搜索（扫描所有会话的最近输出） |
| `Cmd+Shift+U` | 复制状态栏里的登录链接（agent 登录 URL 常超宽折行） |
| `A` | 打开/关闭运维面板（安全审计 + 存储占用与磁盘剩余） |
| `P` | 打开/关闭审批策略（哪些工作区前缀可自动通过审批） |
| `D` | 导出诊断包到临时目录（排障时一次性收集） |
| `L` | 切换会话列表是否包含历史会话（重启后已退出的） |

TUI 对应按键：`a` 选 agent 创建会话、`Ctrl+F` 搜索、`E`/`H` 导出、`y`/`n` 审批、
`d` 查看待审批改动的 diff、`Ctrl+G` 跨会话搜索、`Ctrl+U` 复制登录链接、`R` 成果面板、
`S` 生成只读分享链接、`L` 列出有效分享、`X` 撤销最近一次分享。

## 第一次用

**五分钟上手：[docs/getting-started.md](docs/getting-started.md)**
（daemon 启动 → 建会话 → 看输出 → 让 agent 干活 → 取成果，每步都实测过）

## 下载与安装

从 [Releases](https://github.com/shendeguize/Chorus/releases) 获取：
- `Chorus-macos-app.zip`：macOS 桌面壳（解压后拖入「应用程序」；未签名版本首次打开需右键 → 打开）
- `chorus-<target>.tar.gz`：daemon + CLI + TUI 三件套（macOS arm64/intel、Linux x86_64、Windows x86_64）

**各平台运行前提**：

| 包 | 前提 |
| --- | --- |
| `Chorus-macos-app.zip` | macOS 13+；未签名，首次打开需右键 → 打开（包内有说明） |
| `chorus-aarch64-apple-darwin` | Apple Silicon |
| `chorus-x86_64-apple-darwin` | Intel Mac，或 Apple Silicon + Rosetta 2 |
| `chorus-x86_64-unknown-linux-gnu` | **glibc ≥ 2.35**（Ubuntu 22.04+ / Debian 12+）；更老的发行版需自行从源码构建 |
| `chorus-x86_64-pc-windows-msvc` | **当前不可用**（daemon 未实现，包内有说明） |

从源码：

```bash
cargo build --release -p chorus-daemon -p chorus-cli -p chorus-tui
./scripts/build-macos-app.sh --release --install   # 仅 macOS
```

## 常用 CLI

```bash
chorus-cli --socket /tmp/chorus.sock list                 # 会话列表
chorus-cli --socket /tmp/chorus.sock agents               # 探测本机 agent（8 适配器目录）
chorus-cli --socket /tmp/chorus.sock create --program claude --agent claude-code --workspace /tmp
chorus-cli --socket /tmp/chorus.sock create --program claude --agent claude-code --workspace ~/repo --worktree
chorus-cli --socket /tmp/chorus.sock events <id> --json   # 事件负载（JSONL）
chorus-cli --socket /tmp/chorus.sock export-results --to report.md
chorus-cli --socket /tmp/chorus.sock export-html --to report.html
chorus-cli --socket /tmp/chorus.sock share <id> --ttl 86400   # 输出只读分享链接
chorus-cli --socket /tmp/chorus.sock search E0599            # 跨会话搜索输出（支持 --session/--json）
chorus-cli --socket /tmp/chorus.sock doctor              # 10 项 daemon 自检 + 2 项客户端检查
chorus-cli --socket /tmp/chorus.sock diagnostics --to diag.json   # 诊断包（JSON 文本）
chorus-cli --socket /tmp/chorus.sock config              # 生效中的环境变量
chorus-cli --socket /tmp/chorus.sock storage             # 会话体积与磁盘剩余
```

## 运维快速上手

```bash
# 1) 一条命令看健康（10 项检查；CLI 另含 IPC 延迟与协议匹配）
./target/debug/chorus-cli --socket /tmp/chorus.sock doctor

# 2) 收集诊断包（CLI/TUI 按 x/Web 下载按钮/WASM 运维区都能取）
./target/debug/chorus-cli --socket /tmp/chorus.sock diagnostics --to chorus-diagnostics.json

# 3) 查看实际生效配置（含默认值、合法性与「需重启生效」标注）
./target/debug/chorus-cli --socket /tmp/chorus.sock config

# 4) 稳定性体检：重复跑 CI 并汇总每轮结果（失败自动保留日志）
./scripts/ci-repeat.sh 3 --e2e --strict-latency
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
                                                 ↑ 尚未实现（ADR 0006 的规划）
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
  chorus-desktop    GPUI 桌面壳（阻塞式，完整可用）
  chorus-mobile-core  uniffi 移动端内核（Swift/Kotlin 绑定）
  chorus-web        占位 crate，真实 Web 壳在 crates/chorus-daemon/web/index.html
  chorus-ui-kit     占位 crate（跨端共享 UI 组件，尚未落地）
platforms/ios      SwiftUI 薄壳（可构建、模拟器已验证）
platforms/android  占位目录（未实现，缺 JDK）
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
