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

### 每帧都重算的登录链接扫描（v0.9.152 修）

`TUI` 的 `render()` 每帧都会走 `status_line()` → `login_url()`，而后者要
`from_utf8_lossy(64KB output)` + `extract_url` + `reflow_urls` **两次**。

实测（64 KB output，200 次 `status_line()`）：**500 ms → 2.5 ms/次**；
缓存（按 output 世代）后 **200 次 8 µs**（约 **30000×**）。
缓存键是 `output_gen`：`PtyChunk` / `SessionResized` / `seed_screen` / `clear_output`
都会 `bump`，输出变了立刻失效（单测 `login_url_cache_invalidates_when_output_changes`）。

### 同一个世代缓存的第二层：`output_text()` 和 prompt 检测（v0.9.153）

抽查 `apply()`（每个 PtyChunk）发现它每次都要：

| 每 PtyChunk 的工作 | 实测 |
| --- | --- |
| `emulator.feed` | 126 µs |
| `output_text()`（= `emulator.screen_text()`，66 KB） | 122 µs |
| `detect_prompt_hint`（= `strip_ansi` 39 µs + normalize 等） | 90 µs |
| 其余（`output.extend` + `drain(..cut)`） | ~76 µs |
| **合计** | **~322 µs/chunk** |

- `output_text()` 也用同一个 `output_gen` 缓存 → 同世代连续读 **24 ms → 16 µs**（200 次）。
  `terminal.draw` 一帧 **237 → 208 ms/200**（约 -12%）。
- `detect_prompt_hint` 走**纯文本快路径**：`output_text()` 是终端仿真器渲染出的纯文本，
  不含 ESC（实测 screen.contains('\x1b') == false）；`strip_ansi` 只是白重建一遍 String。
  含 ESC 时才 strip（保留对原始流调用的兼容）—— 90 µs → 49 µs。
- 新增单测：`output_text_cache_invalidates_when_screen_changes`
  与 `detect_prompt_hint_strips_ansi_when_present`；测试数 245 → **247**。

## 回归复测（v0.9.130，2026-12-16）

代码经过 150+ 轮改动后重新实测，确认基线仍成立：

| 指标 | 基线记录 | 本轮实测 | 结论 |
| --- | --- | --- | --- |
| daemon 空闲 | 0.0% | 0.0% / 5 MB | 一致 |
| 桌面空闲 | 0.4% / ≈95 MB | 0.0–0.1% / 92 MB | 略优 |
| TUI 空闲 | 0.0% | 0.1% / 4 MB | 一致 |
| Web | 无长任务 / 堆 ≈1 MB | 0 长任务 / 1 MB / 161 节点 | 一致 |
| `list health`（40 会话） | 0.5ms | daemon 端中位 0.56ms / 最大 7.7ms | 一致 |

> **口径提醒**：`list health` 的数字要区分「daemon 端」与「CLI 端」。
> 直接对 daemon 发请求实测中位 **0.56ms**；通过 `chorus-cli` 命令行测则是 **4.4ms**
> —— 差值几乎全是**进程启动开销**，不是 daemon 变慢。基线记的 0.5ms 是前者。

### 新发现：洪泛输出下的瞬态尖峰

3 个会话持续高速输出时，`list health` 出现**偶发 200ms 级尖峰**
（20 次调用里 19 次 0ms、1 次 200ms 左右）。深入测量后定位：

- **不是**成果计数的重解析（实测每会话仅 1.95ms，3 会话合计 ≈6ms）
- **不是**连接建立开销（复用单连接结果相同）
- **不是**持续退化（洪泛结束后立即回落到 0.9ms）

结论：这是日志批刷/压缩在瞬时高压下的**一次性开销**，属于可接受的瞬态尖峰，
不是持续性能问题。已把成果计数的重解析下限从「序号变化即重算」改为
「序号变化且距上次解析 ≥2s」，避免高频轮询在洪泛时反复解析。

> 注意：这项改动**没有**消除尖峰（尖峰来自日志落盘而非解析），
> 它只是减少了无谓的重解析。如实记录，不夸大效果。

#### 尖峰的真正成因（v0.9.40 追查结论）

进一步测量把成因确定下来了 —— **是 CPU 资源竞争，不是代码路径问题**：

| 输出强度 | daemon CPU | `list health` 最大延迟 |
| --- | --- | --- |
| 极端洪泛（3 会话无 sleep 循环 echo） | 200–390%（多核饱和） | **314ms** |
| 中等强度（3 会话每 5ms 一行，接近真实 agent） | 2% | **8.6ms** |
| 真实 claude-acp 单会话对话 | 0.0% | **0.4ms** |

结论：尖峰只在**人为把机器 CPU 打满**时出现，真实使用（包括真实 agent 对话）
完全碰不到。这也解释了为什么调阈值对它无效 —— 延迟来自调度等待，不是解析开销。

> 因此不再针对此尖峰做优化：它对应的场景不具代表性，
> 继续调参只是拿真实场景的性能去换一个虚构场景的数字。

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
| `realistic-load-ok` | 3 会话×每 5ms 一行时，`list health` 最大 ≤ 60ms | `scripts/e2e-perf.sh` |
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
