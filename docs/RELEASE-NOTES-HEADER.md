## 下载哪个？

| 你的机器 | 下载这个 | 说明 |
| --- | --- | --- |
| **macOS**（Apple Silicon / Intel 均可） | **`Chorus-macos-app.zip`** | 桌面 App，双击即用（首次打开需右键 → 打开）。**已自带 daemon** |
| Linux x86_64（Ubuntu 22.04+ / Debian 12+） | `chorus-x86_64-unknown-linux-gnu.tar.gz` | daemon + CLI + TUI。**无桌面壳**，用 TUI 或 Web |
| macOS 命令行用户 | `chorus-aarch64-apple-darwin.tar.gz`（M 系）<br>`chorus-x86_64-apple-darwin.tar.gz`（Intel） | daemon + CLI + TUI，不含桌面 App |
| Windows | ⚠️ `chorus-x86_64-pc-windows-msvc.tar.gz` | **当前不可用**：daemon 尚未实现，一运行就退出（见包内说明） |

## 三分钟上手

```bash
# macOS 桌面版：解压 zip，把 Chorus.app 拖进「应用程序」，双击运行
# 命令行 / Linux：
tar -xzf chorus-*.tar.gz && cd chorus-*/
./chorus-daemon --socket /tmp/chorus.sock &
./chorus-tui --socket /tmp/chorus.sock
```

完整步骤见 [docs/getting-started.md](https://github.com/shendeguize/Chorus/blob/main/docs/getting-started.md)（每一步都实测过）。

## 各平台前提

- **macOS 13+**；未签名，首次打开需右键 → 打开（包内有说明）
- **Linux**：glibc ≥ 2.35；无桌面壳（GPUI 的 xattr 依赖不支持 Linux），用 TUI / Web
- **Windows**：daemon 未实现，暂不可用

---

## 本次变更
