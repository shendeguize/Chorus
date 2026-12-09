# S1b 结果：Slint 后端编译验证（ADR-0013 回退路径）

- 日期：2026-12-10
- 目的：确认在「无 Xcode / 无 Metal」的机器上，Slint 的 winit + femtovg 后端能否编译
- 依赖：`slint 1.x`（`backend-winit`, `renderer-femtovg`, `std`）

## 结果

（等待构建结果回填）

## 用途

若 GPUI 因环境或稳定性不可用，按 ADR-0013 切换到 Slint；需同时评估商业授权（Royalty-free 2.0
禁止对外暴露 Slint API，插件 SDK 场景大概率需要商业许可）。
