# 0001 — 项目命名与定位：Chorus

- 状态：Accepted
- 日期：2026-12-10
- 决策者：项目负责人

## 背景

项目需要一个内部代号与统一命名前缀：多端同频、多 Agent 合奏的跨端 Agent 开发环境。

## 决策

项目命名为 **Chorus**；crate 前缀 `chorus-`，二进制 `chorus`，协议称 Chorus Wire Protocol。定位为「用户自带 Agent 与模型供给的编排与管控层」，不提供模型、不转售 token。

## 后果

所有包名、配置目录（`~/.chorus`）、协议命名空间统一使用 chorus；对外发布前需检查 crates.io / 应用商店重名。

## 备选方案

沿用 ADE 作为通用词（已被广泛占用，无法区分）；或以功能命名（orchestrator，过于泛化）。
