# Chorus 方案清单（v1）

> 依据 238 个 ADE 项目全量字段分析 + 83 个仓库 README 实测，以及 23 项已确认决策（ADR-0001…ADR-0023）。决策细节见 `docs/adr/`。

## 1. 定位

全栈 Rust、daemon 权威、插件化交付的跨端 Agent 开发环境：桌面（macOS/Linux/Windows）与 TUI 为主入口，
Web 与移动端为远程管控壳；接入用户自带的 Agent CLI 与模型供给；不自研 Agent、不转售 Token、不自研编辑器。

## 2. 北极星与验收

一个人在三台机器上同时跑 10+ Agent 会话，手机审批、桌面审 diff、TUI 接管，全程同一份事件状态。

- 单机 20 并发会话，常驻 < 2 GB，10k 事件回放 < 1.5 s
- 桌面冷启动 < 800 ms；WASM Web 首屏（LAN）< 2 s
- 手机审批往返（LAN）< 200 ms
- daemon 崩溃 5 s 内重连，会话标记 `interrupted` 且可 `resume`（CLI 支持 `resume --last`；`resume` 幂等，重复调用返回同一恢复会话；映射随会话退出/启动清理）
- 服务端无明文凭据（自动校验）
- 插件越权 100% 拦截；WASM `trap` 不影响核心
- Top5 Agent CLI 各 2 个版本兼容矩阵通过

## 3. 决策台账

| # | 决策 | 后果 |
| --- | --- | --- |
| 1 | 个人 + 小团队；楔子=多机多 Agent + 手机接管 + 成本可见 | 企业 RBAC 后置 |
| 2 | 全栈 Rust、全功能、不以工期为约束 | 靠 M0 门禁控风险 |
| 3 | 单一内核 + 多薄壳，协议是唯一契约 | 壳可独立发布 |
| 4 | 不做商业化；用户自带订阅/Key；不代理模型 | ToS 风险最低 |
| 5 | 不自研 Agent，只做 CLI 适配器 + ACP | 核心中立轻量 |
| 6 | daemon-first；Host/Environment/Workspace/Session/Task 五层 | server 只做控制面 |
| 7 | macOS+Linux 首发，Windows beta，iOS 先行，Android 二期 | 测试矩阵按此排 |
| 8 | 插件双层：官方 native + 第三方 WASM（能力清单） | PTY/进程必须 native |
| 9 | 事件日志 + 快照，daemon 权威 | 断线续传/审计/成本归因 |
| 10 | VSCode 薄扩展；IDE 能力收敛到核心 LSP/DAP | 不做编辑器内核 |
| 11 | 核心最小化，全功能=官方插件集预装 | 裁剪版=换插件集 |
| 12 | 远程只做直连，relay 留接口 | 无网络运营负担 |
| 13 | 桌面 GPUI，Web 复用 WASM；spike 失败切 Slint | 需自建约 15 控件 |
| 14 | v1 只做 L0 本机进程 + L1 容器 | 云沙箱留接口 |
| 15 | 单用户多设备；配对码 + 设备证书 + Keychain + E2EE | 多用户 P1 |
| 16 | 功能冻结线与四项不做 | 范围争议以此为准 |
| 17 | trunk-based + Conventional Commits + 钩子 | 见 CONTRIBUTING |
| 18 | 协议 v1：WS 二进制 CBOR + REST；只增不改 | 壳/插件独立发布 |
| 19 | 测试与 M0 门禁 | 见 ADR-0019 |
| 20 | 进程树回收（进程组 / Windows Job Object） | 见 ADR-0020 |
| 21 | PTY 依赖策略（portable-pty） | 见 ADR-0021 |

## 4. 架构

```
GPUI 桌面 │ Ratatui TUI │ WASM Web │ iOS/Android 原生壳 │ VS Code 扩展
                    │  Chorus Wire Protocol v1
        ┌───────────▼───────────┐      ┌──────────────────────┐
        │ chorus-daemon（每 Host）│◄────►│ chorus-server（可选）  │
        └───────────┬───────────┘      └──────────────────────┘
                    │ native + WASM 插件
   Agent 适配器 │ 模型 provider │ 通知 │ 看板 │ 成本 │ 语音 │ Git/PR
```

Cargo workspace：`chorus-core`、`chorus-proto`、`chorus-daemon`、`chorus-host`、`chorus-plugin-host`、
`chorus-plugins-official`、`chorus-sign`、`chorus-secrets`、`chorus-wasm`、`chorus-ui-kit`、`chorus-desktop`、
`chorus-tui`、`chorus-term`、`chorus-web`、`chorus-mobile-core`、`chorus-client`、`chorus-cli`；
另有 `clients/vscode`（TS 薄扩展）。

## 5. 关键设计

- **事件**：`session.created / agent.spawned / pty.chunk / session.resized / tool.call / approval.requested /
  file.changed / session.exited / session.interrupted / approval.resolved`；CBOR；每 500 事件或 60 s 快照；
  `last_event_id` 续传；tool.call/approval 已由 CLI/壳打通（适配器可直接调用 core 注入）；
  读取线程自动探测信任/审批/登录提示（先剥离 ANSI）并写 `approval.requested`（去重）；
  真实 claude 信任提示已验证会自动进入事件流。
- **多机**：Host 以 mTLS + host token 注册；server 只存事件索引、Host 元数据、凭据密文；会话不迁移，只重建。
- **Agent 接入**：适配器契约 `spawn/parse/probe/health`；P0 五个 CLI，P1 扩至 10+ 并接 ACP。
- **模型/订阅**：注册表 + Keychain + 运行时注入；用量解析 + 本机回环只读网关做预算熔断。
- **插件**：清单 `id/version/kind/capabilities/contributes/signature`；能力 `fs/net/proc/ui/model/notify/session.observe`。
- **安全**：进程组/Job Object 回收；daemon panic 由 supervisor 重启；会话 `interrupted → resume`；日志脱敏；
  配对码一次性 5 分钟；iOS 只管控不执行。

## 6. 功能冻结线

**核心**：会话/PTY 池、事件日志、协议、认证/配对、插件宿主、模型与凭据注册表、workspace/worktree、LSP/DAP、遥测（默认关）。

**官方插件**：Agent 适配器、模型 provider、看板、成本、通知（Slack/Telegram/Webhook/APNs/FCM）、移动审批、
VSCode 桥、语音、Git/PR、浏览器预览、容器隔离、云沙箱（预留）。

**不做**：自研 Agent runtime、转售 Token、自研编辑器内核、云托管 SaaS、团队 RBAC。

## 7. 里程碑

| 阶段 | 周期 | 交付 | 门禁 |
| --- | --- | --- | --- |
| P0 | 1–2 天 | git 流程、ADR、workspace 骨架、CI | 提交规范 + 钩子生效 |
| M0 | 2–3 周 | GPUI/PTY/wasmtime/uniffi/协议 五项 spike | 失败→Slint 或换 PTY 库 |
| M1 | 8–10 周 | 内核 + daemon + TUI + 3 适配器 + CLI | 20 会话压测 |
| M2 | 10–12 周 | GPUI 桌面、控件库、diff、看板、成本、8 适配器 | 冷启动 < 800 ms |
| M3 | 8–10 周 | server 控制面、多 Host、E2EE 凭据同步、WASM Web | 跨机事件 < 500 ms |
| M4 | 8 + 6 周 | iOS / Android 壳 | LAN 审批 < 200 ms |
| M5 | 8 周 | 插件 SDK、官方插件包、VSCode 桥 | 越权 100% 拦截 |
| M6 | 持续 | a11y、i18n、打包、性能、安全审计 | 三平台可复现构建 |

## 7.5 验证进展（M0）

| Spike | 状态 | 关键数据 | 结论 |
| --- | --- | --- | --- |
| S2 PTY / 进程树 | PASS（macOS aarch64） | 12/12；22.3 MiB/s；冷启动 p50 2.3 ms；SIGHUP 免疫进程可逃逸 | 必须进程组/Job Object 回收（ADR-0020） |
| S4 协议 / 回放 | PASS | 10k 事件 8.3 MiB；回放 3.66 ms（目标 <1.5 s）；损坏帧零 panic | 回放与续传方案可行（ADR-0018） |
| S3 WASM 沙箱 | PASS | 6/6；未授权 import 拒绝；trap/燃料/内存上限生效；0.10 µs/call | 能力清单模型可落地（ADR-0008） |
| S1 GPUI | **阻塞（环境）** | 缺少 Metal 编译器（仅 CLT，无 Xcode） | 装 Xcode / Linux CI；回退 Slint 已验证可运行 |
| S5 uniffi | PASS（Swift）/ 部分（Kotlin） | Swift 绑定生成 + parse 通过；Kotlin 无 JDK 未编译 | 接口链路可用，完整验证留到 M4 |
| E2E 心跳 | PASS | 1000 行→983 事件无损；续传一致；p95 709 ns | PTY→事件→回放链路成立 |
| S7 WASM 客户端 | PASS | 双通道 WS + `chorus-proto` 二进制帧；浏览器内输入/切换/重连/配对/插件/同步 | WASM 壳与原生壳共用协议（产物 ~248 KB） |

## 7.6 已完成收敛（M0 → M1）

- `chorus-proto`：Event + 帧编解码 + 5 个单测（来自 S4）
- `chorus-host`：PtySession + 进程树终止 + 7 个测试（含 Windows Job Object 运行时测试）；
  `openpty` 资源紧张时 3 次重试（并发压测复现后修复）
- 跨目标编译：macOS x86_64 / Linux x86_64+aarch64 / Windows msvc 全部通过
- `chorus-core`：`EventLog`（分段 CBOR 日志、截断容忍、断点续传）+ `SessionManager`（真实 PTY → 事件 → 多订阅者、冷会话回放、进程树回收）
- `chorus-daemon`：Unix socket + NDJSON 控制面（create/subscribe/input/resize/kill/list/resume），
  端到端测试覆盖「创建→交互→退出→重启回放」；daemon 重启后未结束会话标记 `interrupted` 并可 `resume`（CLI 支持 `resume --last`；`resume` 幂等，重复调用返回同一恢复会话；映射随会话退出/启动清理）
- `chorus-client`：daemon 客户端（控制连接 + 独立订阅连接，避免事件流阻塞命令）
- `chorus-tui`：ratatui 会话列表 + 输出面板 + 状态栏；支持交互模式与 `--snapshot` 无 TTY 渲染
- `chorus-plugins-official`：Agent 适配器契约（id/program/detect/spawn_spec），已真实探测 claude / codex
- 传输层：Unix socket + TCP 双传输（同一 NDJSON 协议），TUI 支持 `--socket` / `--tcp`
- 真实 agent 冒烟：`claude` 已在 PTY 会话中启动并渲染信任确认界面（未发送 prompt、未消耗额度）
- 安全：TCP 控制面强制配对鉴权（一次性配对码 → 设备 token，仅存 SHA-256 摘要）；Unix socket 0600
- 落盘：事件日志批量 flush（64 条/50 ms + 后台每 50 ms 定时 flush，避免空闲缓冲永不落盘），
  退出事件先 fsync 再广播；崩溃恢复 E2E 通过
- Windows：Job Object（KILL_ON_JOB_CLOSE）整树回收已实现，交叉编译通过（运行时待真机）
- TUI：切换/新建会话时自动重新订阅（此前会停留在旧会话事件流）
- 插件宿主 MVP：能力清单（fs/net/proc/ui/model/notify/session.observe）+ native 注册表 + WASM 沙箱（默认拒绝、燃料/内存上限、trap 隔离）
- daemon 装配：扫描 `<data>/plugins/<id>/{manifest.json,plugin.wasm}`，`plugins` 命令列出状态、`plugin-run` 执行 wasm；清单损坏/能力被拒都不影响 daemon 主流程
- 日志压缩：超阈值后保留首部元信息 + 尾部 `keep_bytes`，插入 `LogTruncated`；长会话日志有界
- 真实 agent 脚本：`scripts/e2e-real-agent.sh` 启动 claude、断言信任提示、安全终止（不发 prompt）
- TUI + 真实 claude：`scripts/e2e-tui-claude.sh` 渲染信任界面并命中「信任」引导；TUI 已剥离 ANSI、跨分片识别提示
- 设备管理：命名设备、`devices` 列表、`device-revoke` 前缀吊销（立即失效 + 持久化）
- `chorus-cli`：list/create/send/tail/kill/plugins/plugin-run/devices/revoke，支持 Unix socket 与 TCP+token，`--json`
- 真实验证发现的开放问题：agent TUI 需要**终端仿真层**才能交互（claude 会等待终端能力查询应答），已排入下一优先级
  - **已更新**（V-29）：该判断是误诊；真实根因是会话读取线程在空闲 200ms 后退出，已修复并加三处回归测试
- 真实 claude 交互闭环：信任提示 → Down+Enter → 进入 REPL（`scripts/e2e-claude-trust.sh`，不发 prompt）
- TUI 已接入终端仿真（屏幕状态渲染 + 终端查询应答）与原始按键模式（`Ctrl+B`），可完整驱动真实 agent
- TUI 内驱动 claude 进入 REPL 的 E2E：`scripts/e2e-tui-claude-drive.sh`
- Web 壳 MVP：daemon `--http` 静态页面 + `--ws` WebSocket 控制面（共享命令执行、强制 token 鉴权），E2E 覆盖页面与 WS 会话流
- Web 壳真实浏览器验证：无头 Chrome 渲染出会话列表与输出（桌面/移动两种视口截图），支持 `?token=&demo=1` 与断线重连
- Web 多会话 UI（输出缓存/退出状态/2s 刷新/localStorage token）+ daemon `info`（版本/协议/计数）
- WASM 协议层验证（S6）：同一份 `chorus-proto` 在 wasm32 + 浏览器中完成帧往返（Node/Chrome 双验证）
- WASM 浏览器客户端（正式 crate `crates/chorus-wasm`）：经 WS（控制 JSON + 事件 **chorus-proto 二进制帧**），双通道实现
  （产物 ~235 KB（`wasm-opt -Oz` 二次优化后；无 binaryen 时为 ~285 KB），CI 有 260 KB 体积阈值）
  **列会话 + 订阅输出 + 写入输入 + 新建会话 + 多会话切换 + 断线重连 + 错误提示 +
  配对/凭据面板 + 插件面板 + 同步状态面板**（CDP 验证）
- Web 插件面板：列出插件状态，可触发 `plugin-run`（浏览器 DOM 已验证）
- 插件执行闭环：浏览器 `?runplugin=<id>` 自动执行并显示返回值（DOM 断言 `插件返回: 200`）
- 会话快照：`snapshot` 命令返回元信息 + `last_seq` + `truncated` + 最近输出，供压缩后的 UI 恢复（core/daemon/client/CLI 全链路）
- 插件签名：`chorus-sign`（ed25519）+ 清单 `signature` + daemon `--plugin-pubkey` 强制校验；CLI 提供 keygen/sign 工具，signed/unsigned/tampered 三态 E2E
- 插件审计：加载结果写 `audit.log` 并可经 `audit` 命令/CLI 查询（含 signature_verified）；
  超过阈值自动轮转为 `audit.log.1`
- 插件信任根：`--plugin-pubkey` 可重复 + `trusted-keys.txt`，任一信任根验签通过即可
- 凭据保险库 + 设备间 E2EE 同步原型（`chorus-secrets` + CLI + 双设备 E2E）
- daemon 凭据服务：vault 读写/导出/导入命令 + 配对短码（SAS，防中间人比对）
- daemon 静态资源托管：`--static-dir` 提供 `/static/*`（WASM 页面/资源）；
  Web 壳页面外置为 `crates/chorus-daemon/web/index.html`（`include_str!` 编入）
- 配对工作流：pair-initiate/confirm/complete/status 状态机（未确认拒绝、完成即失效），双向凭据交换 E2E
- 凭据自动同步：`--sync-dir` 共享目录 + HTTP `POST /sync`（配对时交换地址，E2EE 密文载荷；
  同步包带 Ed25519 签名 + 单调 seq 防重放/防伪造；条目按时间戳 last-write-wins 合并），
  `vault-status`（含 conflicts/epoch）/`peers`/`peers-json`/`vault-rotate`（epoch 广播 + 即时同步）/`sync-bundle`
- TUI 配对面板：设备公钥/SAS 展示，面板内发起/确认/导入（`p` 打开）
- TUI 插件面板：`l` 列出插件、↑/↓ 选择、`r` 运行并显示结果
- TUI/Web/WASM 插件面板支持过滤；TUI 同步面板：`v` 显示版本/条数/冲突/epoch 与已配对设备，`r` 轮换密钥
- TUI 中断会话：列表标记 `interrupted`，`r` 一键恢复并切换到新会话
- TUI 断线重连：daemon 重启后自动重连、刷新并**自动 resolve 恢复 interrupted 会话**（`CHORUS_TUI_DEBUG=1` 可看健康检查日志）
- Web 中断会话：会话行显示「interrupted（点击恢复）」，点击恢复并订阅新会话
- Web 断线重连：daemon 重启（同端口）后页面自动重连并刷新列表；重连路径有 E2E 覆盖
- WASM 断线重连：自动重连 + 状态刷新 + 自动 resume；三壳重连路径均有 E2E；运维视图（端点/存储/自检/诊断包）、会话状态、事件内容均有跨壳一致性 E2E，
  且有一个「单次重启后三壳同时恢复」的跨壳 E2E
- WASM 中断会话：会话列表 interrupted 行带「恢复」按钮，恢复后自动订阅新会话
- 桌面壳（GPUI）：深色工作台布局（头部品牌/daemon 状态、会话卡片+状态胶囊+健康徽章（成果数/待审批）、终端输出+输入条、
  审批横幅+按钮、底部快捷键与操作状态），**成果卡**突出最终态结果、右侧成果面板/只读分享链接（可列表与撤销）可汇总定位、命令/日志折叠可展开、
对话区可滚动并自动贴底；连续输出按「一轮 agent 输出 = 一条消息」分组，长会话仅渲染最近 200 块；
输入框支持多行（Shift+Enter）、↑↓ 历史、Esc 清空与「思考中」提示；
支持点击切换会话/刷新/新建 shell/退出；`/` 搜索过滤对话（命中高亮、`n/N` 跳转）、`e` 键导出会话成果 Markdown；CLI/TUI 共用 `chorus_core::report`
（`export-results` / TUI `E` 键）；TUI `E/H` 成果导出（Markdown/HTML）、`a` agent 选择面板（可编辑工作区）、`R` 成果面板/只读分享链接（可列表与撤销）、`Ctrl+F` 搜索高亮 + `n/N` 跳转；daemon `results` 命令供 Web/WASM 成果面板/只读分享链接（可列表与撤销）与导出使用（含 markdown 字段，五端同源）；
  刷新以事件驱动为主、低频轮询兜底；四端会话列表显示健康徽章（✓成果数/需审批）；桌面/Web/WASM 支持按探测结果选择 agent 新建会话（TUI `c` 直接 Claude）；Web/WASM 输出区支持搜索高亮、Web 保持阅读位置（UTF-8 增量解码）；WASM 补齐终端视图；`scripts/build-macos-app.sh` 可打包为双击启动的 `.app`；截图见
  `docs/assets/desktop-shell.png`
- 三壳审批入口：TUI `y/n`、Web 批准/拒绝按钮、WASM 批准/拒绝按钮（自动探测的审批事件）
- 审批策略：工作区白名单自动通过（落盘 `approval-policy.json`，保留 request 审计）；
  CLI `policy allow/deny`、TUI `o` 面板、Web/WASM 列表管理；变更留审计（`approval-policy.log`），
  TUI/Web 展示最近变更；`audit --unified [--source s] [--since t] [--until t] [--export f]` 合并策略/轮换/插件/凭据操作，
可按来源与时间窗口过滤并导出；
TUI `f` 切换来源 / `t` 切换时间窗口、Web/WASM 下拉过滤来源与时间窗口；Web/WASM 可导出 JSONL；跨壳审计集合一致性有 E2E 守护，
  TUI `u` 面板 / Web「安全审计」区 / WASM 审计区展示（断线重连后自动刷新状态）
- Web 配对/凭据面板：本机公钥、发起配对（id+SAS）、确认生成密文、粘贴导入、凭据保存/列表
- Web 同步状态面板：保险库版本/条数/冲突/epoch、已配对设备与对端 epoch、一键轮换密钥
- 三壳 resize：TUI（终端尺寸）、Web（输出区域）、WASM（窗口）自动同步远端 PTY，并展示 SessionResized 尺寸
- 浏览器内配对交互经 CDP 真实点击验证（SAS 一致、密文生成、凭据导入）
- 浏览器内会话交互经 CDP 验证：建会话→看输出→输入回显→凭据保存（值脱敏）
- TUI/Web/WASM 同步面板与跨壳一致性 E2E：CLI 轮换→TUI/Web 可见，Web 轮换→CLI/TUI 可见，配对后三壳均显示对端
- TUI 面板真实按键（PTY）验证：轮换（epoch=1）与配对发起（SAS）；TUI 配对完整闭环（确认→导入→凭据/peers 生效）
- CLI 健壮性：stdout 提前关闭（broken pipe）不再 panic；有 E2E 断言
- TUI 冷恢复：`snapshot` 填屏 + 从 `last_seq+1` 续订；退出时排空读取线程并无条件压缩，5 MB 会话日志稳定 ~1.05 MB
- Web 冷恢复：页面订阅前先取 `snapshot`，truncated 时填屏再续订（`?session=<id>` 可直达）；协议级测试验证续订无重复回放
- `chorus-term`：基于 vt100 的屏幕状态 + 终端查询应答（DA1/DA2/DSR/kitty/XTVERSION/OSC），已用于 `interactive_probe`
  （早期「真实 claude 拒绝按键」的结论已由 V-29 纠正：根因是会话读取线程空闲退出，修复后 TUI 可驱动真实 claude）
- TUI 会识别 agent 的信任/登录提示并引导用户输入

## 7.7 可观测与运维（M1 持续补齐）

运维能力按「能在出事时快速定位」组织，CLI/TUI/Web/WASM 共用同一数据源：

- `doctor` 自检（10 项）：数据目录可写、存储水位、配置生效、审计上限、磁盘空间（statvfs，
  <256MiB 告警）、监听端点与 socket 权限（非 0600 告警）、会话日志可解码、插件载荷与**信任根来源细分**
  （`--plugin-pubkey` / `trusted-keys.txt` 计数）、保险库状态、客户端/daemon 协议兼容；CLI 另含 IPC 往返延迟
- `diagnostics` 诊断包：`version/proto/uptime_ms/started_ms/endpoints/doctor/storage/`
  `session_summaries/event_tails/audit/config`，可 `--to <file>` 落盘；TUI 按 `x`、Web 下载按钮、WASM 运维区均可获取
- `config` 命令与三壳配置摘要/明细：7 个开关的 raw/value/default/min/valid，并标注 `restart_required`
- 容量治理：`storage` 统计；`prune --keep N` 手动清理；`CHORUS_SESSION_RETENTION` 启动清理；
  后台线程按 `CHORUS_STORAGE_MAX_BYTES` 或 `CHORUS_DISK_MIN_FREE_MB` 自动清理（日志 `over_bytes/low_disk`），
  清理后可用 `doctor` 复检
- 运行信息：`info`/`diagnostics` 提供 uptime 与启动时间；三壳运维区显示监听端点、运行时长、daemon 版本/协议、
  配置摘要与刷新时间戳；Web/WASM 回到前台自动刷新（2s 节流）
- 过滤检索：会话按文本+状态（TUI `/`、Web/WASM 输入框+下拉）、审计按来源/时间窗口/关键字、插件按关键字
- 跨壳一致性 E2E 五类：审计（条目集合+导出内容）、运维（端点/存储/自检/诊断包/版本/uptime/配置）、
  会话状态、事件内容、重连恢复
- 当前规模：**117 个测试 / 70 组 E2E（含 4 组真实 claude）/ 6 个 spike / ADR 0001–0023**

## 8. 风险

GPUI pre-1.0（锁版本 + Slint 兜底；本机已解锁并可开窗，见 spike s1 RESULTS）；移动双栈（uniffi 单一契约）；iOS 不能执行本机进程（产品边界）；
macOS 不上 MAS（notarized DMG）；CLI 版本漂移（探测 + 矩阵 + 回滚）；Rust 人才（结对 + 收窄 API）；
无商业化（开源 + 社区插件）；插件安全（WASM + 能力清单 + 签名）。
