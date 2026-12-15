# 0021 — PTY 依赖策略：vendor vs 替换

- 状态：Accepted（部分落地：仍在使用上游 `portable-pty`，尚未 vendor 也未切换）
- 日期：2026-12-10
- 复核：2026-12-15（v0.9.103）
- 决策者：项目负责人
- 依据：`spikes/m0/s2-pty/RESULTS.md`

## 背景

`portable-pty 0.9` 满足 S2 全部用例（I/O、resize、进程树、22 MiB/s），但自 2025-02 停更；Windows ConPTY 与 Unix 分支都需要长期维护。

## 决策

M1 前二选一：A) vendor `portable-pty` 进 `chorus-host`（保留 API，自行修 ConPTY 与进程组问题）；B) 切换到 `pty-process`（更活跃，但 API 与平台覆盖需重新验证）。默认倾向 A（改动最小、已验证），在 CI 补齐 Windows 结果后定稿。

## 后果

A：维护成本转移到我们；B：需重跑 S2 全量用例并确认 spawn 语义。无论哪种，`chorus-host` 对外只暴露自有 trait，便于替换。

## 当前实施状态（2026-12-15 复核）

- `chorus-host/Cargo.toml` 仍然是 `portable-pty.workspace = true` —— **上游依赖，未 vendor、未切换**。
- 也就是说 A / B 都还没执行，处于「沿用原依赖」的第三种状态。
- **这不是遗忘，而是权衡**：`portable-pty 0.9` 目前在各平台工作正常，
  vendor 或替换都要付出验证成本而没有直接收益。
- 真正的触发条件是**上游出问题时**（停更已一年多，若遇到需要自行修的 bug）再做 A；
  或需要更强平台覆盖时做 B。
- `chorus-host` 的对外 trait 抽象已经就位（见 `src/`），替换的成本被控制住了。
- **独立于本决策的 Windows 限制**：daemon 在 Windows 上仍不可用，
  原因是进程树回收需要 Job Object，那属于 **ADR 0020**，与本 ADR 的 PTY 选型无关
  （README 此前误引为 0021，已修正）。

## 备选方案

自己基于 `nix`/`windows-sys` 从零实现（成本最高，但完全可控）。
