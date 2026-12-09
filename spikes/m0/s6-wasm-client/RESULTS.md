# S6 · 浏览器端 WASM 复用协议层

目标：验证「同一份 Rust 协议代码可编译到 wasm32 并在浏览器里运行」这一关键假设（ADR-0002/ADR-0013）。

## 做法

- `chorus-proto` 直接作为依赖，编译到 `wasm32-unknown-unknown`（`cdylib`）。
- 导出 C ABI：`proto_major()`、`encode_sample(seq)`（把 `EventRecord` 编码成帧写入静态缓冲）、
  `decode_ok(len)`（解码并校验 seq/payload），以及缓冲指针/容量。
- 两条验证路径：
  1. Node（`test.mjs`）：`WebAssembly.instantiate` 后调用导出函数；
  2. Chrome 无头（`run.sh`）：静态页面 `page.html` 加载 wasm 后把结果写入 DOM。

## 结果（2026-12-10）

```
== node
PASS proto=1 frame_len=69 head=c1 00 00 00 40 a3 63 73
== chrome headless
WASM-PASS proto=1 len=69
```

- 帧头首字节 `c1` 与原生 `FRAME_MAGIC` 一致，`decode_ok` 通过（含截断帧拒绝）。
- wasm 产物 297 KB（release, lto, opt-level=s）。

## 结论

- 协议层「一份 Rust 多端」成立，后续 WASM web 壳可直接复用 `chorus-proto`（以及未来的 core 客户端逻辑）。
- 未覆盖：浏览器 WS 网络栈（web-sys/浏览器 API）与 UI 框架；这些仍按 ADR-0013 迭代。
