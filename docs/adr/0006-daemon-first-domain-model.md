# 0006 — daemon-first 与五层领域模型

- 状态：Accepted
- 日期：2026-12-10
- 决策者：项目负责人

## 背景

多机多环境管理的抽象与权威源。

## 决策

每台 Host 运行 daemon，daemon 是会话权威；领域模型固定为 Host → Environment → Workspace → Session → Task 五层；server 是控制面（事件汇聚、跨机调度、设备认证），不在 server 上执行 agent。

## 后果

单机可不装 server；server 故障不影响本机会话；会话不迁移，跨机只重建。

## 备选方案

以 server 为执行面（代码与进程上云，违背本地优先）；无 daemon 的纯客户端（无法远程接管）。
