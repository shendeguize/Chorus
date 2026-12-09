# 0017 — 本地 git 流程

- 状态：Accepted
- 日期：2026-12-10
- 决策者：项目负责人

## 背景

项目起步阶段的版本管理约定。

## 决策

trunk-based；`main` 始终可构建；短分支 `feat|fix|docs|chore|spike/<slug>`；squash 合并保持线性。提交遵循 Conventional Commits（scope 为 crate）。钩子放在 `.githooks`（`core.hooksPath`），commit-msg 校验格式、pre-commit 校验格式与凭据、pre-push 跑 clippy/test。发布用 `release/v0.x` 分支 + `vX.Y.Z` 标签。

## 后果

历史干净、可自动化生成 changelog；单人开发也不失去规范。

## 备选方案

Git Flow（分支过重，不适合小团队与 trunk 模式）；无钩子纯靠自觉（质量不可控）。
