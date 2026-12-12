# iOS 薄壳

SwiftUI 壳，经 uniffi 调用 `chorus-mobile-core`。只做 UI、列表、审批与输出阅读，
不含业务逻辑（ADR-0002 / ADR-0010）。

## 现状

**可构建、可安装、已在模拟器实测连上 daemon 取到数据。**

- 代码：`ChorusApp/ChorusApp.swift`（约 190 行 SwiftUI）
- 构建：`./scripts/ios-shell.sh build` → `target/ios/ChorusApp.app`
- 运行：`./scripts/ios-shell.sh run`
- 验证：`./scripts/ios-shell.sh verify 127.0.0.1:7071`
  → 断言壳真的从 daemon 取到会话（读沙盒状态文件，不靠肉眼看截图）

不引入 `.xcodeproj`：薄壳只有一个 Swift 文件，`swiftc` 直接编译 + 手工打 `.app`
即可，且完全可脚本化、可在 CI 里断言（二进制工程文件难 review、易冲突）。

## 连接方式

iOS 沙盒**不能**访问宿主机的 Unix socket，因此**必须走 TCP + 配对 token**：

```
host:port   → TCP（token 走 CHORUS_IOS_ADDR 环境变量 / 界面输入）
其它字符串   → Unix socket（仅 macOS 侧调试）
```

## 已知限制

- 仅在 **iOS 模拟器**验证；真机需要签名证书与 Developer 账号，本仓库未做。
- 未实现：推送通知、多 Host 管理、diff 视图、断线自动重连。
- Swift 6 并发警告（`SendableClosureCaptures`）存在但不影响运行；
  阻塞的 uniffi 调用已全部移到 `Task.detached`，主线程不再被阻塞（曾有白屏缺陷，已修）。
