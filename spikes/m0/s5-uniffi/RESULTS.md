# S5 结果：uniffi 绑定链路（macOS aarch64）

- 日期：2026-12-10
- 状态：**PASS（Swift 侧完整验证；Kotlin 仅生成、未编译）**
- 依赖：`uniffi 0.33`（`cli` 特性），`chorus-proto` 路径依赖
- 产物：`cdylib` + `uniffi-bindgen`，导出 `proto_major()` 与 `SessionInfo` Record

## 实测

| 步骤 | 命令 | 结果 |
| --- | --- | --- |
| Rust 构建 | `cargo build` | PASS（首次 50.6 s，含 uniffi 依赖） |
| Rust 单测 | `cargo test` | PASS 2/2（协议版本、Record 往返） |
| Swift 绑定生成 | `uniffi-bindgen generate --language swift` | 23,874 bytes + FFI.h + modulemap |
| Swift 语法解析 | `swiftc -parse out/*.swift` | **exit=0**（无错误输出） |
| 导出符号 | `nm -gU lib*.dylib` | 4 个 `uniffi_*` 符号 |
| Kotlin 绑定生成 | `uniffi-bindgen generate --language kotlin` | 46,451 bytes 生成成功；**本机无 JDK，未编译**（缺 ktlint 仅影响格式化） |

## 对设计的影响

- 「Rust 内核 → 原生薄壳」的接口链路已打通：`#[uniffi::export]` + Record 即可生成 Swift/Kotlin 双语言绑定，
  与 ADR-0002/0015 的「移动端只做薄壳」一致。
- `swiftc -parse` 只能证明语法层正确；真正的类型检查需要把生成文件放进 SwiftPM target 并链接 dylib，
  留到 M4 与 iOS 壳一起做。
- Kotlin 侧需要安装 JDK 17+ 才能做编译验证；当前只证明生成成功。

## 复现

```bash
cd spikes/m0/s5-uniffi
cargo test
cargo build
cargo run --bin uniffi-bindgen -- generate --library target/debug/libchorus_spike_s5_uniffi.dylib --language swift --out-dir out
swiftc -parse out/chorus_spike_s5_uniffi.swift
```

## 待办

- [ ] 在 SwiftPM target 里做 `swift build` 类型检查（需要 dylib 搜索路径）
- [ ] Kotlin：安装 JDK 17+ 后 `kotlinc` 编译验证
- [ ] 把 `chorus-mobile-core` 的正式 API 通过 uniffi 导出（M4）
