# 0009 — 事件日志 + 快照的同步模型

- 状态：Accepted
- 日期：2026-12-10
- 决策者：项目负责人

## 背景

多端同频的权威状态与断线恢复。

## 决策

每个 Session 一条 append-only 事件流（CBOR），分段落盘（本地 SQLite / server Postgres），按事件数或时间打快照；客户端只发命令、按 `last_event_id` 续传并回放事件推导状态。

## 后果

天然支持回放、审计、成本归因、断线续传；事件 schema 必须版本化且只增不改。

## 备选方案

CRDT 多端对等（单写者场景无收益、调试成本高）；客户端持有权威状态（多端冲突不可解）。

## 实现进展（2026-12-10）

- 日志：分段 CBOR 帧、批量 flush、退出先 fsync、崩溃容忍半帧。
- 截断/快照：`EventLog::compact(session, keep_bytes)` 保留首部元信息 + 尾部约 keep_bytes，
  插入 `LogTruncated` 事件（序号取丢弃段最后一条，回放单调）；`SessionManager` 每 256 个 PTY 分片检查体积并按阈值自动压缩。
- 待办：把「输出快照」做成可渲染的 UI 状态（当前尾部原始 chunk 已足够 TUI 恢复近期输出）。

## 实现进展补充（2026-12-10）

- 新增 `SessionManager::snapshot(id, tail_bytes)`：返回 agent/workspace/pid/exit、`last_seq`、`truncated` 标记与最近输出；
  daemon `snapshot` 命令与 CLI 已接入，压缩后的客户端可一次性恢复 UI 而不回放全部历史。
