# 0013 — 桌面 GPUI、Web 复用 WASM

- 状态：Accepted
- 日期：2026-12-10
- 决策者：项目负责人

## 背景

桌面 UI 底座与 Web 端复用。

## 决策

桌面使用 GPUI（Apache-2.0，三平台 + WASM），Web 复用同一 UI 代码的 WASM 构建；M0 设 2 周 spike（CJK 输入法、10 万行文件滚动、WASM 首屏与输入延迟），失败则切 Slint 并接受商业授权预算。

## 后果

一套 Rust UI 代码覆盖桌面与 Web；需自建约 15 个基础控件，并承受 GPUI pre-1.0 的破坏性变更。

## 备选方案

Slint（成熟但需商业授权，Royalty-free 2.0 限制对外暴露 API）；iced（无移动、无无障碍）；egui（工具级，不适合产品 UI）。

## 实现进展（2026-12-10）

- 桌面端：GPUI 受环境（缺 Metal 工具链）阻塞，Slint 回退已验证；TUI 已是可用主入口。
- Web 端：先落 **HTML + WebSocket 直连 daemon** 的 MVP（`--http` / `--ws`），验证跨设备可视与协议复用；
  WASM 化（同一 UI 代码编译到浏览器）仍按原计划推进。

## 实现进展补充（2026-12-10）

- WASM 协议层已在 `wasm32-unknown-unknown` 验证（S6：Node + Chrome 无头，帧往返与魔数一致），
  浏览器 WS 网络栈与 UI 渲染仍是后续工作。
