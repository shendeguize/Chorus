# 0002 — 全栈 Rust，仅两处宿主语言例外

- 状态：Accepted
- 日期：2026-12-10
- 决策者：项目负责人

## 背景

要求「全量 Rust、全功能覆盖」，但移动端 UI 与 VSCode 扩展受平台生态约束。

## 决策

核心、协议、daemon、插件宿主、桌面 UI、TUI、Web（WASM）全部 Rust。仅允许两处例外且无业务逻辑：① 移动端 UI 壳（SwiftUI/Compose），通过 uniffi 调用 Rust 内核；② VSCode 扩展（TypeScript），通过协议调用 daemon。

## 后果

技术栈中不存在 Node/Electron/Python 运行时；移动端与 VSCode 侧需维护薄壳，但逻辑零重复。

## 备选方案

字面全 Rust（移动用 Dioxus/Slint，VSCode 仍无法 Rust 化，且移动 IME/无障碍代价高）；或 Rust 核心 + TS Web（引入第二套前端栈）。
