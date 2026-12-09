# E2E 结果：PTY → 事件日志 → 回放 / 断点续传（macOS aarch64）

- 日期：2026-12-10
- 环境：Rust 1.100.1，`portable-pty 0.9` + `ciborium 0.2`
- 命令：`cargo run --release`
- 结论：**PASS**（5/5）；这是 M1 的最小心跳链路

## 实测数据

| 检查 | 结果 | 数据 |
| --- | --- | --- |
| 无损采集 | PASS | 子进程 1000 行 / 24,000 bytes → 983 个 PTY chunk，拼接结果与原始输出逐字节一致 |
| 顺序性 | PASS | seq 1..983 单调、无空洞 |
| 断点续传 | PASS | 客户端从第 500 个事件续传，终态与全量回放完全一致 |
| 采集延迟 | PASS | chunk → 事件日志 p50 292 ns，p95 709 ns（内存追加，不含 fsync） |
| 退出码保真 | PASS | 子进程 `exit 3` → 事件 `SessionExited{code:3}` |

## 对设计的影响

- PTY 输出是**流式分片**的（1000 行 → 983 chunks），事件日志按 `pty.chunk` 逐块记录是自然映射；
  客户端必须按序拼接，不能假设“一行一事件”。
- 事件追加的 CPU 成本可忽略（亚微秒级），瓶颈在磁盘 fsync 与网络广播；M1 决定批量落盘策略（每 32 事件或 50 ms）。
- 断点续传语义成立：只要客户端保存 `last_seq`，回放即可重建完整输出。
- 未覆盖：崩溃恢复（daemon 被杀后 PTY 不复活）、多客户端并发订阅、网络传输；M1 补。

## 复现

```bash
cd spikes/m0/e2e-pipeline
cargo run --release
```
