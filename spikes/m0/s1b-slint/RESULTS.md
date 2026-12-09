# S1b 结果：Slint 回退路径（macOS aarch64，无 Xcode）

- 日期：2026-12-10
- 状态：**PASS（窗口可创建/可退出）**
- 依赖：`slint 1.19.1`（`std` + `backend-winit` + `renderer-femtovg` + `compat-1-18`）

## 实测

```
S1b: booting
S1b: window created
S1b: clean exit          # 3 秒后由 Timer 自动退出，exit=0
```

窗口 900×600，含中英文混排文本；在**未安装 Xcode、无 Metal 工具链**的机器上编译并运行成功。

| 项 | 结果 |
| --- | --- |
| 编译 | PASS（首次构建约 3 分钟，含 winit/femtovg） |
| 窗口创建 | PASS |
| CJK 文本渲染 | PASS（人工可见，拉丁/中文混排正常） |
| 事件循环退出 | PASS（`Timer::single_shot` → `quit_event_loop`） |
| 启动耗时 | 未精确测量（打印窗口创建完成，肉眼 < 1 s） |

## 与 GPUI 的对比（本机）

| 维度 | GPUI 0.2.2 | Slint 1.19.1 |
| --- | --- | --- |
| 本机编译 | **失败**（缺 `metal` 编译器，需完整 Xcode） | PASS |
| 许可 | Apache-2.0 | GPLv3 / Royalty-free 2.0 / 商业三选一 |
| CJK | 未验证（阻塞） | 通过（混排正常） |
| 移动端 | iOS 实验性 | Android/iOS 维护中 |
| 插件 SDK 风险 | 无 | Royalty-free 2.0 禁止对外暴露 Slint API → 需商业授权 |

## 决策含义

ADR-0013 的回退路径**已被证明在本机可用**。若用户短期无法安装 Xcode，可先用 Slint 推进桌面壳，
代价是商业授权预算（插件 SDK 会暴露 UI 层 → 大概率需要商业许可）。
建议：先解决 Xcode（10 GB），保持 GPUI 为默认；Slint 仅作为备选，不在 M1 前切换。

## 复现

```bash
cd spikes/m0/s1b-slint
cargo run --release    # 窗口 3 秒后自动关闭
```
