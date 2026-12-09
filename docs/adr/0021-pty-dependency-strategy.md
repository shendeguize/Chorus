# 0021 — PTY 依赖策略：vendor vs 替换

- 状态：Proposed
- 日期：2026-12-10
- 决策者：项目负责人
- 依据：`spikes/m0/s2-pty/RESULTS.md`

## 背景

`portable-pty 0.9` 满足 S2 全部用例（I/O、resize、进程树、22 MiB/s），但自 2025-02 停更；Windows ConPTY 与 Unix 分支都需要长期维护。

## 决策

M1 前二选一：A) vendor `portable-pty` 进 `chorus-host`（保留 API，自行修 ConPTY 与进程组问题）；B) 切换到 `pty-process`（更活跃，但 API 与平台覆盖需重新验证）。默认倾向 A（改动最小、已验证），在 CI 补齐 Windows 结果后定稿。

## 后果

A：维护成本转移到我们；B：需重跑 S2 全量用例并确认 spawn 语义。无论哪种，`chorus-host` 对外只暴露自有 trait，便于替换。

## 备选方案

自己基于 `nix`/`windows-sys` 从零实现（成本最高，但完全可控）。
