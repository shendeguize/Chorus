# S1 结果：GPUI 桌面底座（macOS aarch64）

- 日期：2026-12-10
- 状态：**阻塞（环境）** —— 本机无法编译 GPUI 0.2.2
- 依赖：`gpui 0.2.2`

## 现象

```
error: metal shader compilation failed:
xcrun: error: unable to find utility "metal", not a developer tool or in PATH
```

## 环境核查

| 项 | 结果 |
| --- | --- |
| `xcode-select -p` | `/Library/Developer/CommandLineTools`（仅命令行工具） |
| `/Applications/Xcode.app` | 不存在 |
| `xcrun -f metal` | 找不到 `metal` 工具 |
| `clang` | 存在（CLT 自带） |

结论：GPUI 的 macOS 构建依赖 Metal 着色器编译器，**只有完整 Xcode 才自带 `metal`**；仅安装
Command Line Tools 不足以编译 GPUI。这不是 GPUI 本身的问题，而是本机缺少构建前置。

## 解除阻塞的两条路径

1. **本机安装 Xcode**（约 10 GB）：App Store 或 developer.apple.com 下载 → 启动一次接受协议 →
   `sudo xcode-select -s /Applications/Xcode.app` → 重新 `cargo build`。需要用户操作（下载/管理员权限）。
2. **在 Linux CI 验证**：GPUI README 支持 Linux（Vulkan/Wayland 路径，不依赖 Metal）。
   CI 需要额外系统包（`libxkbcommon-dev`、`libwayland-dev`、`libvulkan-dev` 等），且窗口用例需 Xvfb。
   可先验证「编译通过 + 启动到窗口创建」的最小目标。

## 一旦环境就绪的验收清单（需真人执行）

- [ ] CJK 输入法：中文/日文/韩文输入法在文本框内无丢字、候选框位置正确
- [ ] 10 万行虚拟列表：滚动 ≥ 60 fps（`uniform_list` 已写好，见 `src/main.rs`）
- [ ] 窗口/菜单/托盘/文件对话框：与系统原生行为一致
- [ ] WASM 目标：首屏 < 2 s、输入延迟 < 50 ms（`wasm32-unknown-unknown` 构建）
- [ ] 冷启动：进程启动 → 首个可交互窗口 < 800 ms

## 当前代码

`src/main.rs` 已按 GPUI 0.2 API 写好窗口 + `uniform_list(100_000)` + 4 秒自动退出的用例，
环境就绪后直接 `cargo run --release` 即可跑；当前仅卡在 shader 编译。

## 备选方案进展

见 `spikes/m0/s1b-slint/RESULTS.md`（Slint 后端编译验证，作为 ADR-0013 的回退路径）。
