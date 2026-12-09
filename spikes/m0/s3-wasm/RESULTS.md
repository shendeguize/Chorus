# S3 结果：WASM 插件沙箱（macOS aarch64）

- 日期：2026-12-10
- 环境：Rust 1.100.1，`wasmtime 51.0.1`（cranelift/runtime/wat/std，无默认特性）
- 命令：`cargo run --release`
- 结论：**PASS**（6/6）

## 实测数据

| 检查 | 结果 | 数据 |
| --- | --- | --- |
| 已授权能力（fs_read） | PASS | 宿主向 guest memory 写入 20 bytes 并返回长度 |
| 未授权能力（net_fetch） | PASS | `unknown import: chorus::net_fetch has not been defined`（默认拒绝） |
| `unreachable` trap 隔离 | PASS | `Trap::UnreachableCodeReached`；宿主继续执行后续调用（`ok()==42`） |
| 燃料上限 | PASS | 死循环插件触发 `Trap::OutOfFuel`，不拖垮宿主 |
| 内存上限 | PASS | `memory minimum size of 2 pages exceeds memory limits`（limit=64 KiB） |
| 跨边界调用开销 | PASS | 10,000 次调用 991 µs ≈ **0.10 µs/call** |

## 对设计的影响

- **ADR-0008 的能力清单模型可落地**：缺失 import 即实例化失败，天然实现“默认拒绝”；
  `chorus-plugin-host` 只需按 manifest 动态注册 `linker.func_wrap`。
- **资源上限有效**：fuel 提供 CPU 时间片（可按调用计费/限流），memory limiter 拒绝超额内存插件。
- **调用开销可忽略**：0.1 µs/次，插件化不会成为会话热路径瓶颈；真正的成本在插件本身。
- **待补**：组件模型（WASI 0.3）与 `component-model` 特性尚未验证；本 spike 用 core module 验证了宿主语义，
  M1 需补一个真实 component 的 ABI 冒烟（含 `wit-bindgen` 双向调用）。

## 复现

```bash
cd spikes/m0/s3-wasm
cargo run --release     # 首次构建约 5 分钟（wasmtime）
```

## 待办

- [ ] 组件模型（WASI 0.3）示例与 ABI 版本协商
- [ ] 插件清单解析与签名校验（M5）
- [ ] 长时运行插件的内存/句柄泄漏检测（M5）
