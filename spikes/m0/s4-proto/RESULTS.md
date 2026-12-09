# S4 结果：协议帧与事件回放（macOS aarch64）

- 日期：2026-12-10
- 环境：Rust 1.100.1，`ciborium 0.2`，`serde_bytes 0.11`
- 命令：`cargo run --release`
- 结论：**PASS**（5/5）

## 实测数据

| 检查 | 结果 | 数据 |
| --- | --- | --- |
| 10k 事件编码 + 落盘 | PASS | 8,726,747 bytes（8.3 MiB），4.04 ms ≈ **2,059 MiB/s** |
| 10k 事件读回 + 回放 | PASS | 3.66 ms，**2.7M events/s**（目标 < 1.5 s，余量 400 倍） |
| 损坏帧（翻转字节） | PASS | 返回 `truncated payload` 错误，无 panic |
| 截断帧 | PASS | 返回 `truncated header` 错误 |
| 1000 个随机帧 | PASS | panic=0，误接受=0 |

事件规模：50 个 session、5,000 条 PTY chunk（每条约 1–2 KiB）、500 次审批请求，
平均帧 873 bytes，接近真实 agent 会话的混合比例。

## 对设计的影响

- **回放不是瓶颈**：即使 10 万事件也在 ~40 ms 量级，`last_event_id` 续传与冷启动回放可放心使用。
- **CBOR 体积可控**：8.3 MiB/10k 事件 ≈ 0.87 KiB/事件，SQLite 分段 + 快照策略足够。
- **健壮性**：长度前缀 + 魔数能在解码前拒绝绝大多数损坏数据；`chorus-proto` 可在此基础上加 CRC32C（可选）。
- 真实网络传输需再测：帧大小 > 64 KiB 时应分片，或对 PTY chunk 做批量合并（M1 调整）。

## 待办

- [ ] 在 `chorus-proto` 里落地为正式类型（含 `proto_major` 与 schema 导出）
- [ ] 增加 TCP/WebSocket 端到端吞吐与背压测试（M1）
- [ ] 评估给帧加 CRC32C 的成本（8.3 MiB 数据约 +4 bytes/帧）
