# 0010 — VSCode 薄扩展与 IDE 能力收敛

- 状态：Accepted
- 日期：2026-12-10
- 决策者：项目负责人

## 背景

“可选内置 VSCode 接入”的实现方式。

## 决策

VSCode 扩展只做面板与命令，全部状态来自 daemon；IDE 能力（LSP/DAP、文件、diff）收敛到核心服务，供任意编辑器消费。不自研编辑器内核。

## 后果

一套 IDE 能力可被 VSCode/Neovim/JetBrains 复用；扩展随协议升级即可。

## 备选方案

自研编辑器内核（Zed 级投入，不做）；把 VSCode 当后端（受其扩展 API 约束）。
