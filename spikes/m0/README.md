# M0 技术验证（门禁）

四项 spike 必须给出「通过/失败 + 数据」才能进入 M1；任一失败按 ADR-0013 / ADR-0019 的回退路径处理。

| # | Spike | 验证内容 | 通过标准 | 失败回退 |
| --- | --- | --- | --- | --- |
| S1 | GPUI 桌面 | CJK 输入法、10 万行文件滚动、窗口/托盘/菜单、WASM 首屏与输入延迟 | 输入无丢字；10 万行滚动 ≥ 60 fps；WASM 首屏 < 2 s | 切 Slint（商业授权） |
| S2 | PTY / ConPTY | macOS/Linux pty、Windows ConPTY、进程组回收、8 小时长会话 | 三个平台均可启动/回收 agent 进程；无僵尸进程 | 改用 `pty-process` 或 vendor wezterm |

> S2 状态：macOS aarch64 **PASS**（12/12，见 `s2-pty/RESULTS.md`）；Linux/Windows 待 CI。
>
> S4 状态：**PASS**（5/5，见 `s4-proto/RESULTS.md`）——10k 事件回放 3.66 ms。
>
> S3 状态：**PASS**（6/6，见 `s3-wasm/RESULTS.md`）——能力拒绝/trap/燃料/内存上限全部生效，调用开销 0.10 µs。
>
> E2E 状态：**PASS**（5/5，见 `e2e-pipeline/RESULTS.md`）——1000 行 PTY 输出 → 983 事件无损回放，续传一致，p95 追加延迟 709 ns。
>
> S5 状态：**PASS（Swift）/ 部分（Kotlin）**（见 `s5-uniffi/RESULTS.md`）——Swift 绑定生成 + `swiftc -parse` 通过；Kotlin 需 JDK 才能编译验证。
| S3 | 插件沙箱 | wasmtime + WASI 0.3 组件、能力清单拦截、trap 隔离 | 越权用例 100% 拒绝；trap 不影响宿主 | 降级为进程插件（JSON-RPC） |
| S4 | 协议与事件 | CBOR 帧、10k 事件回放、断线续传 | 回放 < 1.5 s；续传零丢事件 | 调整分段策略 |

另有 S5（uniffi Swift/Kotlin 绑定冒烟）作为 M4 前置，不阻塞 M1。

每个 spike 单独目录，包含 `README.md`（结论与数据）、最小可运行工程与测量脚本；结论回填本表。
- `s6-wasm-client`：浏览器端 WASM 复用协议层（Node + Chrome 无头验证，见该目录 RESULTS.md）
- `s7-wasm-web`：浏览器端 WASM 客户端（手写胶水，WS+NDJSON 连 daemon；见该目录 RESULTS.md）
