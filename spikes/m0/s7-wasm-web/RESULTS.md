# S7 · 浏览器端 WASM 客户端（WS + NDJSON，手写胶水）

> 后续进展：已提升为正式 crate `crates/chorus-wasm`（含构建脚本、体积门禁、E2E），
> 本 spike 保留为历史记录，不再由 CI 执行。

目标：验证「WASM 直接在浏览器里说 Chorus 协议」可行（ADR-0013 的 WASM web 方向）。

## 做法

- `wasm32-unknown-unknown` cdylib，不依赖 wasm-bindgen：
  - Rust 侧：保存 token、JSON 解析、状态机（hello → list），通过 `alloc/dealloc` 暴露内存；
  - JS 侧：WebSocket 收发 + 内存读写（`js_ws_open/js_ws_send/js_log` 导入）。
- 页面加载 wasm 后连接 daemon 的 `--ws` 端点：**控制通道**负责 hello/list/input，
  **事件通道**负责 hello+subscribe（daemon 会把该连接独占用于推送）；
  把 replay/事件里的 `PtyChunk` 字节拼进输出缓冲，由 JS 渲染会话数、事件数、输出标记与输入回显。
- 消息在通道未 OPEN 时排队，避免首包丢失。

## 结果（2026-12-10）

```
CDP-PASS dom value="WASM-WEB-PASS wire=ws-ndjson sessions=1 events=3 marker=true echo=true"
```

（`echo=true`：页面把 `wasm-input` 写入会话，PTY 回显 `echo:wasm-input` 被事件通道读到）

- 多会话切换（2026-12-10 扩展）：列表就绪后自动订阅首个会话；`select_session` 清空输出并请求
  JS 重建事件通道（daemon 的 subscribe 独占连接，切换必须重连）；页面每 100ms 轮询 `want_event`。
- 双会话验证：
  ```
  CDP-PASS script result="step-alpha,step-echo1,step-beta,step-echo2 | S7 sessions=2 current=1 ..."
  ```
  即：会话 0 收到 marker-alpha → 输入回显 → 切到会话 1 收到 marker-beta → 再输入回显。
- 二进制帧（2026-12-10）：hello 声明 `frames: true`，事件流由 daemon 发 `chorus-proto` v1 帧，
  wasm 侧用 `decode_record` 解出 `PtyChunk`（与原生传输共用编解码）。
- 自动重连（2026-12-10）：通道关闭时 wasm 置 `want_ctrl/want_event`，JS 轮询重建连接并重新认证；
  wasm 保存当前会话 id，重连后按 id 找回并重新订阅（replay），输出与输入能力自动恢复。
  验证：主动断开两条通道 → `reconnects=1`、`marker-alpha` 重新出现、重连后输入仍回显。
- 体积：`opt-level="z"` + `lto="fat"` + `codegen-units=1` + `panic="abort"` + `strip` 后
  **357 KB → 209 KB**；`run.sh` 内置 260 KB 体积回归阈值。

## 结论

- WASM 客户端可以直接复用协议/JSON 逻辑在浏览器里工作，与原生/其它壳共用同一控制面；
- 未覆盖：浏览器端 UI 框架、订阅事件流、重连；后续可在 `chorus-web` 里做正式 WASM 壳。
