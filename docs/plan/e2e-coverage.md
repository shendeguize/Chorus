# E2E 覆盖矩阵

共 **90** 个 E2E 脚本，分三层：
- `./scripts/ci.sh --e2e` 运行 **81** 个（默认本地门禁）
- 另有 **6** 个在 `--gpui` / `--real-agent` 分支（按需：要 Metal 工具链或真实 agent 额度）
- 另有 **3** 个不在本地 `ci.sh` 里 —— 其中 `1` 个由 GitHub Actions 的 `docs` job 运行，
  `2` 个需手动触发（见文末）

> 这三个数字由 `check-docs.sh` 校验（按 `--e2e` 分支的代码块统计，而不是全文 grep）。

> 这里的数字由 `check-docs.sh` 校验：脚本总数必须等于下表条数。

| 脚本 | 类别 | 覆盖点 | 运行方式 |

> 「运行方式」列：**是** = `./scripts/ci.sh --e2e` 默认跑；
> **按需** = 只在 `--gpui` / `--real-agent` 分支（要 Metal 工具链或真实 agent 额度）；
> **否** = 不在本地 `ci.sh`（以及原因见文末）。三档数量与真实分支一致，由 `check-docs` 校验。

| 脚本 | 类别 | 覆盖点 | 运行方式 |
| --- | --- | --- | --- |
| `e2e-approval-policy-ui.sh` | 审批 | 审批策略 UI：TUI --policy 展示规则，Web 页面可添加/移除规则。 | 是 |
| `e2e-approval-policy.sh` | 审批 | 审批自动通过策略：白名单工作区的审批自动批准（保留 request 审计），规则持久化，移除后恢复人工。 | 是 |
| `e2e-approval-watch.sh` | 审批 | 审批自动探测：agent 输出信任提示 → daemon 自动发 ApprovalRequested（去重）→ TUI 显示 → CLI 审批写回。 | 是 |
| `e2e-agents.sh` | 协议与事件 | agent 目录 E2E：8 适配器自动识别、refresh 强制重探测、未安装 agent 拒建。 | 是 |
| `e2e-audit-filter.sh` | 运维与安全 | 审计筛选与导出：--source 过滤来源，--export 导出 JSONL。 | 是 |
| `e2e-audit-retention.sh` | 运维与安全 | 审计保留策略：统一上限（CHORUS_AUDIT_MAX_BYTES），策略/凭据审计超限后自动裁剪且不影响查询。 | 是 |
| `e2e-audit-ui.sh` | 运维与安全 | 统一审计 UI：TUI --audit 与 Web 安全审计区展示策略/轮换合并时间线。 | 是 |
| `e2e-audit-unified.sh` | 运维与安全 | 统一安全审计：策略变更、密钥轮换、插件加载合并为一条时间线（时间倒序）。 | 是 |
| `e2e-audit-window.sh` | 运维与安全 | 审计时间窗口：--since/--until 支持 epoch ms 与相对时间（30s/5m/2h/7d）。 | 是 |
| `e2e-claude-trust.sh` | 运维与安全 | 真实 claude 交互闭环：等待信任提示 → Down+Enter 选择「信任」→ 断言进入 REPL。 | 按需 |
| `e2e-cli-resume-last.sh` | 会话生命周期 | CLI resume --last：daemon 重启后自动选择最近的中断会话恢复。 | 是 |
| `e2e-cli.sh` | 界面与搜索 | 端到端：chorus-cli 通过 Unix socket 与 TCP+token 操作 daemon。 | 是 |
| `e2e-credential-audit.sh` | 运维与安全 | 凭据操作审计：vault-set/export/import 与配对发起进入统一审计时间线（不含敏感值）。 | 是 |
| `e2e-cross-shell-audit.sh` | 四端一致性 | 跨壳审计一致性：同一 daemon 下 CLI/TUI/Web/WASM 看到相同的审计来源与动作集合。 | 是 |
| `e2e-cross-shell-events.sh` | 协议与事件 | 跨壳事件一致性：同一会话的事件内容（PTY 输出）在 CLI/TUI/Web/WASM 四端一致。 | 是 |
| `e2e-cross-shell-health.sh` | 四端一致性 | 跨壳一致性：同一会话的「成果数 / 审批提示 / 健康徽章」在 CLI/桌面/TUI/Web/WASM 五端一致。 | 是 |
| `e2e-cross-shell-ops.sh` | 四端一致性 | 跨壳运维视图一致性：同一 daemon 下 CLI/TUI/Web/WASM 的监听端点、存储会话数、自检 fail 数一致。 | 是 |
| `e2e-cross-shell-reconnect.sh` | 会话生命周期 | 跨壳重连一致性：同一 daemon 重启后，TUI/Web/WASM 各自恢复自己的会话并继续输入。 | 是 |
| `e2e-cross-shell-resume.sh` | 会话生命周期 | 跨壳中断一致性：daemon 重启后 TUI/Web/WASM 都看到 interrupted；CLI resume 后新会话三壳可见。 | 是 |
| `e2e-cross-shell-sessions.sh` | 会话生命周期 | 跨壳会话状态一致性：CLI/TUI/Web/WASM 看到的会话集合与状态一致。 | 是 |
| `e2e-cross-shell.sh` | 四端一致性 | 跨壳一致性：同一 daemon 下 CLI/TUI/Web/WASM 看到同一份同步与配对状态。 | 是 |
| `e2e-desktop-bundle.sh` | 界面与搜索 | 桌面壳打包验收：生成 .app、校验 Info.plist/图标、用打包后的可执行文件跑 probe 与开窗冒烟。 | 按需 |
| `e2e-desktop-exited.sh` | 会话生命周期 | 已结束会话的回放处理：桌面启动时只收尾一次，不反复重订阅。 | 是 |
| `e2e-desktop.sh` | 界面与搜索 | 桌面壳（GPUI）：probe 模式验证 daemon 集成；GUI 模式（有 Metal 时）验证真实开窗。 | 是 |
| `e2e-doctor.sh` | 运维与安全 | doctor 自检：正常环境无 fail；数据目录不可写时 fail 且退出码非 0；配置异常给出 warn。 | 是 |
| `e2e-event-seq.sh` | 协议与事件 | 事件序号连续性：普通会话的 seq 从 1 连续递增、无空洞，snapshot.last_seq 与最后一条一致。 | 是 |
| `e2e-events.sh` | 协议与事件 | tool.call / approval 事件：CLI 写入 → TUI/Web 展示 → Web 按钮审批 → 事件闭环。 | 是 |
| `e2e-exit-latency.sh` | 运维与安全 | 退出可见性：会话退出后应快速在 list/snapshot 可见（收尾压缩不再阻塞 ~3s）， | 是 |
| `e2e-gpui-spike.sh` | 界面与搜索 | S1 GPUI 冒烟：编译并提供真实窗口（需要完整 Xcode + Metal Toolchain + 图形登录会话）。 | 按需 |
| `e2e-late-start.sh` | 会话生命周期 | 后启动首屏一致性：审批与输出在会话已产生后，各壳首次打开仍能看到（回放解释一致）。 | 是 |
| `e2e-latency.sh` | 运维与安全 | 端到端性能基线：命令 RTT、输入→回显延迟、5MB 输出读取+压缩耗时。 | 是 |
| `e2e-pairing.sh` | 运维与安全 | 设备配对端到端：双 daemon 互相发起 → 比对 SAS → 确认 → 交换加密凭据 → 双向可用。 | 是 |
| `e2e-plugin-sign.sh` | 运维与安全 | 插件签名端到端：CLI 生成密钥/签名 → daemon --plugin-pubkey 只接受合法签名的插件。 | 是 |
| `e2e-plugin-trust.sh` | 运维与安全 | 插件信任根：--plugin-pubkey + <data>/trusted-keys.txt 多信任根 + 审计日志轮转。 | 是 |
| `e2e-policy-audit-ui.sh` | 审批 | 策略变更审计展示：TUI 策略面板与 Web 策略区显示最近变更。 | 是 |
| `e2e-policy-audit.sh` | 审批 | 审批策略变更审计：allow/deny 均留痕（JSONL），撤回不存在的规则不记录。 | 是 |
| `e2e-prune-sessions.sh` | 会话生命周期 | 会话日志保留：prune 删除旧退出会话，保留最新；运行中/可恢复会话不受影响。 | 是 |
| `e2e-real-agent-binary.sh` | 真实 agent | 真实 agent 二进制启动验证：通过 Chorus PTY 运行 `claude --version` / `codex --version`。 | 是 |
| `e2e-real-agent-prompt.sh` | 真实 agent | 真实 claude 完整链路：信任页 → REPL → prompt → 模型回复 → 成果导出。**需 `CHORUS_REAL_PROMPT=1`（消耗额度）**。 | 否 |
| `e2e-real-agent.sh` | 真实 agent | 真实 agent 冒烟：只启动 claude、采集数秒输出、断言出现信任/工作区提示，然后终止。 | 按需 |
| `e2e-resize.sh` | 协议与事件 | resize 语义：CLI 调整 PTY 尺寸 → 会话内 stty 看到新尺寸、事件被记录、snapshot 反映 rows/cols。 | 是 |
| `e2e-resume-idempotent.sh` | 会话生命周期 | resume 幂等：同一中断会话重复 resume 返回同一新会话，不重复创建。 | 是 |
| `e2e-share.sh` | 成果与分享 | 只读分享链接：CLI 生成 → 无需鉴权 curl 可取到自包含 HTML → 无效 token 404。 | 是 |
| `e2e-shell-results.sh` | 成果与分享 | Web / WASM 成果面板：daemon 的 results 命令 + 两壳渲染一致性。 | 是 |
| `e2e-storage-autoprune.sh` | 会话生命周期 | 磁盘水位自动清理：日志总量超过 CHORUS_STORAGE_MAX_BYTES 时自动清理最旧的已退出会话。 | 是 |
| `e2e-storage.sh` | 运维与安全 | 存储统计：storage 命令反映会话数与字节；prune 后统计下降。 | 是 |
| `e2e-truncated-seq.sh` | 协议与事件 | 压缩后序号语义：LogTruncated 标记序号 = 被丢弃的最后一条，其后事件序号继续递增； | 是 |
| `e2e-tui-claude-drive.sh` | 界面与搜索 | TUI 原始按键模式驱动真实 claude：在 TUI 里 Ctrl+B 开原始模式 → Down+Enter 接受信任 → 断言进入 REPL。 | 按需 |
| `e2e-tui-claude.sh` | 界面与搜索 | TUI + 真实 claude：创建会话 → 等待信任提示 → 用 TUI 快照渲染 → 断言「输出 + 提示高亮」。 | 按需 |
| `e2e-tui-diagnostics.sh` | 界面与搜索 | TUI 一键诊断包：按 x 导出 chorus-diagnostics-*.json，内容包含 doctor/storage/event_tails。 | 是 |
| `e2e-daemon-flags.sh` | 启动参数 | daemon 的 `--data-dir` / `--static-dir` / `--token` / `--plugin-pubkey` 与 `CHORUS_STORAGE_KEEP` / `CHORUS_AUDIT_MAX_BYTES` / `CHORUS_STORAGE_MAX_BYTES` 都用对照实验验证有真实行为差异（参数失效时程序不报错，只能靠对照发现）。 | 否（仅 CI docs job 跑） |
| `e2e-perf.sh` | 性能 | 真实强度负载（3 会话×每 5ms 一行）下 list health 最大 ≤ 60ms；不用极端洪泛做基准。 | 否（手动跑） |
| `e2e-tui-export.sh` | 成果与分享 | 成果导出：CLI 与 TUI（E 键）都能把当前会话导出为 Markdown。 | 是 |
| `e2e-tui-filter.sh` | 界面与搜索 | TUI 会话过滤：--filter 快照只显示匹配行；交互模式 `/` 输入过滤后不崩溃。 | 是 |
| `e2e-tui-pair-complete.sh` | 界面与搜索 | TUI 配对完整闭环：p → i 输入对端公钥 → c 确认生成密文 → o 导入对端密文 → 凭据出现且 peers 记录对端。 | 是 |
| `e2e-tui-pairing.sh` | 界面与搜索 | TUI 配对面板快照验证：显示本机设备公钥与面板标题。 | 是 |
| `e2e-tui-plugins.sh` | 界面与搜索 | TUI 插件面板快照：带合法签名插件启动 daemon，面板应列出插件 id/kind/status。 | 是 |
| `e2e-tui-reconnect.sh` | 会话生命周期 | TUI 断线重连：daemon 被杀后自动重连、刷新列表、重新订阅，输入仍可达会话。 | 是 |
| `e2e-tui-recovery.sh` | 会话生命周期 | TUI 冷恢复端到端：长输出触发日志压缩 → 快照填屏（不回放全部历史）。 | 是 |
| `e2e-tui-resume.sh` | 会话生命周期 | TUI 中断会话可见与恢复：重启 daemon 后会话标记 interrupted，按 r 恢复。 | 是 |
| `e2e-tui-sync-keys.sh` | 界面与搜索 | TUI 交互式同步面板：真实按键 v → r（轮换）→ 关闭；以及 p → i 输入对端公钥发起配对。 | 是 |
| `e2e-tui-sync.sh` | 界面与搜索 | TUI 同步面板快照：显示版本/条数/epoch；轮换后 epoch 递增。 | 是 |
| `e2e-tui.sh` | 界面与搜索 | 端到端：daemon + ratatui TUI（快照模式）+ 真实 PTY 会话 | 是 |
| `e2e-vault-merge.sh` | 运维与安全 | 凭据冲突合并（last-write-wins）：按条目更新时间合并，旧值不会覆盖新值。 | 是 |
| `e2e-vault-sync-auto.sh` | 运维与安全 | 凭据自动同步（共享目录）+ 本地主密钥轮换。 | 是 |
| `e2e-vault-sync-network.sh` | 运维与安全 | 凭据网络自动同步：两台 daemon 经 HTTP（POST /sync）推送加密快照，配对时交换地址。 | 是 |
| `e2e-vault-sync-replay.sh` | 协议与事件 | 同步包防重放：手动 POST 同一个 bundle 两次，第二次必须被拒绝；单调序号的新包可接受。 | 是 |
| `e2e-vault-sync.sh` | 运维与安全 | 凭据 E2EE 同步端到端：A 设备加密导出 → B 设备解密导入（本地，无网络）。 | 是 |
| `e2e-worktree.sh` | 会话生命周期 | git worktree 并行隔离：两会话独立目录、主仓库不污染、prune 回收。 | 是 |
| `e2e-login-url.sh` | 界面与搜索 | 折行登录链接：cursor-agent 的登录 URL 超宽被折断，验证 TUI 给出复制提示、桌面拼回完整形式。 | 是 |
| `e2e-vscode-extension.sh` | 界面与搜索 | VSCode 扩展：tsc 严格编译 + 与真实 daemon 的 FIFO 协议交互（list health / snapshot）。 | 是 |
| `e2e-mobile-bindings.sh` | 四端一致性 | 移动端绑定：uniffi 生成 Swift/Kotlin，Swift 侧真实连 daemon 列会话读输出。 | 是 |
| `e2e-wasm-approval.sh` | 审批 | WASM 审批闭环：收到 ApprovalRequested 显示按钮 → 点击批准 → ApprovalResolved 清除。 | 是 |
| `e2e-wasm-audit.sh` | 界面与搜索 | WASM 壳统一审计：展示策略/轮换合并时间线，可手动刷新。 | 是 |
| `e2e-wasm-client.sh` | 界面与搜索 | 正式 WASM 客户端端到端：浏览器内双通道 WS（控制 JSON + 事件二进制帧）、输入回显、会话切换、断线重连。 | 是 |
| `e2e-wasm-ops.sh` | 界面与搜索 | WASM 壳运维视图：存储统计与运行时自检可见、可刷新。 | 是 |
| `e2e-wasm-policy.sh` | 审批 | WASM 壳审批策略管理：展示规则，页面可添加/移除。 | 是 |
| `e2e-wasm-reconnect.sh` | 会话生命周期 | WASM 壳断线重连：daemon 重启（同端口）后页面自动重连、状态刷新、interrupted 可恢复并继续输入。 | 是 |
| `e2e-wasm-resize.sh` | 协议与事件 | WASM 壳 resize：订阅后按窗口尺寸同步 PTY，并展示 SessionResized 的尺寸。 | 是 |
| `e2e-wasm-resume.sh` | 会话生命周期 | WASM 壳：daemon 重启后会话显示 interrupted，页面按钮恢复并订阅新会话。 | 是 |
| `e2e-web-browser.sh` | 界面与搜索 | Web 壳浏览器端到端：无头 Chrome 打开页面（token+demo 参数自动连接/建会话），断言 DOM 渲染出会话与输出。 | 是 |
| `e2e-web-pairing-browser.sh` | 界面与搜索 | 浏览器内真实配对交互：CDP 驱动 Web 页点击「发起配对 → 确认 → 导入」，断言 SAS 与凭据导入。 | 是 |
| `e2e-web-reconnect.sh` | 会话生命周期 | Web 断线重连：daemon 重启后页面显示断开/已重连提示，并恢复会话列表与订阅。 | 是 |
| `e2e-web-resize-browser.sh` | 协议与事件 | Web 壳 resize：页面订阅后按输出区域同步 PTY 尺寸，并展示 SessionResized 事件里的尺寸。 | 是 |
| `e2e-web-resume-browser.sh` | 会话生命周期 | Web 壳：daemon 重启后会话显示 interrupted，点击即恢复并订阅新会话。 | 是 |
| `e2e-web-scroll.sh` | 界面与搜索 | Web 会话切换：切走再切回时保持各自的阅读位置（不强制贴底）。 | 是 |
| `e2e-web-session-browser.sh` | 会话生命周期 | 浏览器内真实会话交互：CDP 点击新建演示会话 → 看到输出 → 输入并看到 PTY 回显 → 保存凭据并验证脱敏。 | 是 |
| `e2e-web-sync-panel-browser.sh` | 界面与搜索 | Web 壳同步状态面板：显示版本/条数/epoch，点击「轮换密钥」后 epoch 递增。 | 是 |
| `e2e-web.sh` | 界面与搜索 | Web 壳端到端：静态页面可访问 + WebSocket 控制面（认证/列表/创建/订阅/输入）。 | 是 |
| `e2e-tcp-portable.sh` | 跨平台 | **不依赖 Unix socket**，Linux/macOS/Windows 都跑：TCP daemon 启动、token 校验、建会话收输出、日志落盘、重启恢复。这是唯一覆盖 Windows 运行期行为的检查。 | 是 |

## 类别统计

- 界面与搜索：24
- 运维与安全：18
- 会话生命周期：18
- 协议与事件：9
- 审批：7
- 四端一致性：5
- 真实 agent：3
- 成果与分享：3
- 启动参数：1
- 性能：1
- 跨平台：1

合计 **90** 个（与上表条数一致；由 `check-docs` 逐类校验）。

## 未自动运行的脚本

以下 3 个脚本不在 `./scripts/ci.sh --e2e` 里，各有明确原因：

- `e2e-daemon-flags.sh` —— 在 GitHub Actions 的 `docs` job 里跑（三平台矩阵成本高，CI 覆盖即可）
- `e2e-perf.sh` —— 性能基线测量，耗时且对机器负载敏感；改动性能相关代码时手动跑，
  结果记入 `performance-baseline.md`
- `e2e-real-agent-prompt.sh` —— **会真实调用模型、消耗额度**，只在显式开关下运行

除这三个之外，其余 81 个都在 `--e2e` 路径上；另有 6 个在 `--gpui` / `--real-agent` 分支。
