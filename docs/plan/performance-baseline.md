# 性能基线（可复现）

本文件记录**实测**的性能数字与测量方法。所有数字都来自本仓库脚本或命令，
不是估算。回归门禁见文末。

> 环境：macOS 26.2 / Apple Silicon arm64，debug 构建（生产为 release，实际更优）。
> 采样方式：`pgrep -x <进程名>` 精确取进程，`ps -o rss,%cpu` 多点采样。

## 空闲 CPU / 内存

| 组件 | 空闲 CPU | 内存 | 状态 |
| --- | --- | --- | --- |
| daemon | 0.0% | — | 一直良好 |
| 桌面 GPUI | 0.4% | ≈ 95 MB | v0.8.5 优化（原 4–5%） |
| TUI | 0.0% | ≈ 4.4 MB | v0.8.6 优化（原 7%） |
| Web（浏览器页） | 无长任务 | JS 堆 ≈ 1 MB | 5s 内 9 次 DOM 变动（2s 轮询） |
| WASM | 已节流 | — | agents 5s / results 1s 且仅事件数变化时 |

### 两个已修复的空转缺陷

| 组件 | 缺陷 | 修复 |
| --- | --- | --- |
| 桌面 | 轮询循环空闲时每 200ms **无条件** `cx.notify()`（每秒 5 次全窗口重绘）；`poll()` 也只对 `sessions.len()` 判变化 | `poll()` 返回 changed；`health`/`agents` 用排序哈希摘要比较；空闲间隔 500ms |
| TUI | 主循环每轮开头**无条件** `terminal.draw()`，配 50ms poll 等于每秒 20 次全屏重绘 | 跨轮 `pending_dirty` 门控；仅事件/静默推进/按键时重绘 |

## 大输出场景

| 组件 | 输出规模 | 结果 |
| --- | --- | --- |
| TUI | 3000 行（≈ 25 MB RSS） | 静止 0.0%，滚动峰值 **1.3%** |
| 桌面 | 3000 行 | **0.4–1.0%**，RSS ≈ 95 MB |
| Web | 截断到最后 20,000 字符 | 无长任务 |

## daemon 侧

| 场景 | 指标 |
| --- | --- |
| `list`（40 会话） | 0.8 ms |
| `list health`（40 会话，**优化前**） | 43.6 ms |
| `list health`（40 会话，**优化后**） | **0.5 ms**（内存序号缓存，87×） |
| 持续 500k 行输出 | RSS 稳定 **49 MB**，日志 1.5–4 MB 震荡（压缩生效） |
| daemon 重启（30 会话） | **88 ms** |

## 回归门禁

| 断言 | 阈值 | 位置 |
| --- | --- | --- |
| `idle-cpu-ok`（桌面） | 3 次采样中位数 ≤ 3% | `scripts/e2e-desktop.sh` |
| `tui-idle-cpu-ok`（TUI） | 3 次采样中位数 ≤ 3% | `scripts/e2e-tui-export.sh` |

阈值依据：优化后实测 0.0–1.2%；若退回「无条件重绘」，桌面回到 4–5%、TUI 回到 7%。

## 复现方式

```bash
# 桌面空闲 CPU
./target/debug/chorus-daemon --socket /tmp/p.sock --data-dir /tmp/pdata &
./target/debug/chorus-cli --socket /tmp/p.sock create --program sh --arg -c \
  --arg "printf 'hi\n'; sleep 300" --agent idle --workspace /tmp
./target/debug/chorus-desktop --socket /tmp/p.sock --auto-quit-ms 40000 &
sleep 10 && ps -o %cpu= -p "$(pgrep -x chorus-desktop)"

# TUI 空闲 CPU（需伪终端）
script -q /dev/null sh -c "stty rows 34 cols 120; exec ./target/debug/chorus-tui --socket /tmp/p.sock"
# 另开终端：ps -o %cpu= -p "$(pgrep -x chorus-tui)"
```

或用一条命令跑门禁：`./scripts/e2e-desktop.sh` / `./scripts/e2e-tui-export.sh`。
