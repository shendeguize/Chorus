# S1 结果：GPUI 桌面底座（macOS aarch64）

- 日期：2026-12-10
- 状态：**已解锁（本机可编译 + 可创建真实窗口）**
- 依赖：`gpui 0.2.2`
- 环境：Xcode 27.2（Build 27B52）+ **Metal Toolchain 27B47**（`xcrun -f metal` 可用）

## 从阻塞到解锁的过程

1. 初测：仅有 Command Line Tools，`xcrun -f metal` 不存在 → GPUI 着色器编译失败。
2. 安装完整 Xcode 后仍失败：Xcode 27 的 Metal 编译器改为**按需下载组件**：
   ```
   error: cannot execute tool 'metal' due to missing Metal Toolchain;
          use: xcodebuild -downloadComponent MetalToolchain
   ```
3. 执行下载（约 839 MB）：
   ```
   xcodebuild -downloadComponent metaltoolchain
   ```
   完成后 `xcrun -f metal` 指向
   `/var/run/com.apple.security.cryptexd/.../Metal.xctoolchain/usr/bin/metal`。
4. `cargo build`：`Finished dev profile`（约 15s，含 gpui/gpui_media 编译）。
5. `cargo run`：真实窗口创建成功并自动退出。

## 实测数据（debug 构建，本机 aarch64）

| 指标 | 值 |
| --- | --- |
| 窗口创建耗时（首次，冷） | 669.8ms |
| 窗口创建耗时（热） | 123.4ms |
| 10 万行虚拟列表 | 已挂载（`uniform_list`） |
| 进程退出 | code 0，4s 自动退出，窗口存活期间无 panic |

## 可自动化验收（已加入脚本）

```bash
./scripts/e2e-gpui-spike.sh     # 无 Xcode/Metal 时 SKIP；CI 用 --gpui 显式开启
```

断言：进程 60s 内退出、退出码 0、输出包含 `window opened` 与 `auto-quit after 4s`。

## 仍需真人验收（无法自动化）

- [ ] CJK 输入法：中文/日文/韩文输入法在文本框内无丢字、候选框位置正确
- [ ] 10 万行列表滚动 ≥ 60 fps（需真人观察/帧率抓取工具）
- [ ] 窗口/菜单/托盘/文件对话框与系统原生行为一致
- [ ] 冷启动「进程启动 → 首个可交互窗口」< 800ms（当前热启动 123ms，冷启动 670ms，含首次着色器编译）
- [ ] 休眠唤醒/多显示器/触控板手势

## 后续

- `chorus-desktop` 目前仍是占位入口；下一步按 ADR-0013 实现最小壳（连接 daemon → 会话列表 → 终端视图），
  并复用 `chorus-client`；渲染层与 TUI/Web 共享语义。
