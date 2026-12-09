# 0020 — 进程树回收语义：进程组 / Job Object

- 状态：Accepted
- 日期：2026-12-10
- 决策者：项目负责人
- 依据：`spikes/m0/s2-pty/RESULTS.md`

## 背景

S2 实测：`portable-pty` 的 `Child::kill()` 只杀死直接子进程；`trap '' HUP` 的孙进程在父进程被杀后仍存活（`escaped=true`），只有 `killpg(-pgid, SIGKILL)` 才能回收整棵树。Windows 需要 Job Object 等价能力。

## 决策

`chorus-host` 在 spawn 时把 agent 进程设为独立进程组/会话（Unix `setsid`+`setpgid`，Windows 使用 Job Object 并设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`）；终止会话时一律回收整棵树，而非单 pid；daemon 退出时兜底清理所有未回收的进程组。

## 后果

避免 orphan agent 进程占端口/写文件；需要处理 agent 自行 `setsid` 逃逸的极端情况（M1 用 cgroup/任务树巡检兜底）；SIGTERM → 超时 → SIGKILL 的两段式回收。

## 备选方案

只 kill(pid)（实测会漏，弃用）；依赖 CLI 自己退出（不可控）；容器化隔离（L1 可用，但 L0 仍需要进程树回收）。

## 实现进展（2026-12-10）

- Unix：进程组 `SIGTERM → 宽限期 → SIGKILL`，`killpg` 回收；S2/E2E 已验证。
- Windows：每个会话创建 Job Object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`），以 pid 打开进程并
  `AssignProcessToJobObject`；终止时 `TerminateJobObject`，Job 关闭时整棵树结束。
  交叉编译与 clippy（windows 目标）通过，运行时待 Windows 真机/CI。
