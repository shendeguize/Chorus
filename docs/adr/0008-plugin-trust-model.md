# 0008 — 插件双层信任模型

- 状态：Accepted
- 日期：2026-12-10
- 决策者：项目负责人

## 背景

能力插件化与安全隔离的矛盾。

## 决策

官方/内置插件编译进发行版（Rust trait，受信）；第三方插件以 WebAssembly 组件运行，通过能力清单（fs/net/proc/ui/model/notify/session.observe）授权，默认拒绝。PTY/进程类能力只允许 native 受信插件。

## 后果

扩展性与安全兼得；需要签名、清单校验与宿主 API 版本化；WASM 插件性能受限但足够。

## 备选方案

仅编译期插件（用户无法扩展）；原生动态库插件（无隔离，崩溃即核心崩溃）。

## 实现进展（2026-12-10）

- `chorus-plugin-host`：`Manifest`（id/version/kind/capabilities）+ `NativeRegistry` + `WasmPlugin`。
- WASM import 按清单动态注入（`chorus:net/fetch`、`chorus:fs/read`、`chorus:proc/spawn`），
  未声明能力的 import 会让实例化失败（默认拒绝）；燃料 10M、内存 64 MiB 默认上限。
- 待办：签名校验（官方 native 包/第三方 wasm 签名）、权限审计日志、`session.observe` 等事件类能力的实际注入。

## 实现进展补充（2026-12-10）

- 签名：清单 `signature`（ed25519 over `plugin.wasm` 字节）；daemon `--plugin-pubkey` 启用强制校验，
  非法/缺失签名记为 `error` 且不加载；工具 `chorus-cli plugin-keygen` / `plugin-sign`。
- 待办：签名审计日志、信任根/密钥轮换与分发、官方 native 包签名流程。
