# S2 结果：PTY / 进程回收（macOS aarch64）

- 日期：2026-12-10
- 环境：macOS 26（Apple Silicon），Rust 1.100.1，`portable-pty 0.9.0`
- 命令：`cargo run --release`（见 `src/main.rs`，12 项检查）
- 结论：**PASS（本机）**；Windows ConPTY / Linux 待 CI 执行

## 实测数据

| 检查 | 结果 | 数据 |
| --- | --- | --- |
| PTY 输入输出往返 | PASS | 写入 `ping` 后读回 `echo:ping` |
| 退出码传递 | PASS | 子进程 `exit 7` → `status=7` |
| resize 放大/缩小 | PASS | 40×120、10×40 均无错误 |
| 直接子进程回收 | PASS | `kill()` + `wait()` 后 `kill(pid,0)` = ESRCH |
| 朴素 kill 的孤儿风险 | PASS（无孤儿） | 普通孙进程随会话终止被 SIGHUP 带走 |
| SIGHUP 免疫进程逃逸 | **PASS（确认逃逸）** | `trap '' HUP` 的孙进程在 kill 父进程后仍存活，`same_pgid=true` |
| 进程组 kill 回收 | PASS | `killpg(-pgid, SIGKILL)` 后孙进程消失 |
| 吞吐 | PASS | 256 KiB → 349,530 bytes（base64 膨胀），14.98 ms，≈22.3 MiB/s |
| 冷启动延迟 | PASS | 20 次 spawn→首字节：p50 2.28 ms，p95 6.32 ms |

## 对 ADR 的影响

- **ADR-0014（隔离）** 与 `chorus-host` 设计确认：必须实现「进程组 / Windows Job Object」级回收，不能只 `kill(pid)`。
  证据：忽略 SIGHUP 的子进程会在父进程被杀后逃逸（本机复现，`escaped=true`），而 `killpg` 可回收。
- `portable-pty 0.9` 满足 PTY 基础能力，但自 2025-02 停更；**建议 vendor 或改用 `pty-process`**，M1 前决策（记入风险）。
- 冷启动 ~2 ms 意味着「每会话一进程」的架构不会成为瓶颈；吞吐 22 MiB/s 远高于 agent 输出需求。

## 复现

```bash
cd spikes/m0/s2-pty
cargo run --release          # 输出 CHECK/SUMMARY，fail>0 时退出码 1
```

## 待办

- [ ] Linux（pty）与 Windows（ConPTY）在 CI 跑同一用例，补齐跨平台结论
- [ ] 增加 8 小时长会话与 100 万行输出测试（M1 前）
- [ ] 决策：vendor `portable-pty` vs 切换 `pty-process`
