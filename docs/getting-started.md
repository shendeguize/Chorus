# 五分钟上手

本文是**从零到第一个会话**的最短路径。每一步都在本仓库实测过。

## 前提

- macOS 或 Linux（Windows 为 beta，仅编译验证）
- 已安装至少一个 agent CLI（`claude` / `codex` …）。没装也能用 `shell` 会话先跑通。

检查：

```bash
chorus-cli agents        # 列出 8 个适配器与本机安装情况
```

## 第 1 步：启动 daemon

Chorus 的所有状态都在 daemon 里，壳只是观察者。**必须先起 daemon。**

```bash
chorus-daemon --socket /tmp/chorus.sock --data-dir ~/.chorus/data &
```

看到 `READY /tmp/chorus.sock` 即为就绪。

> **常见错误**：`Connection refused` 或 `No such file or directory`。
> 前者通常是 socket 文件残留（daemon 已被杀但文件还在）：`rm -f /tmp/chorus.sock` 后重启。
> CLI 的错误信息里会直接给出这两条提示。

自检：

```bash
chorus-cli --socket /tmp/chorus.sock doctor    # 10 项 daemon 自检 + 2 项客户端检查
```

全新环境（还没装插件）应看到 **0 条 `[warn]`**：插件是可选的，`plugins` / `plugin_trust`
两行会写成 `[ok] 未安装插件（可选）`。装了插件却没配信任根时才 `[warn]`。

## 第 2 步：创建一个会话

先用 `shell` 排除 agent 因素，确认链路通畅：

```bash
chorus-cli --socket /tmp/chorus.sock create \
  --program sh --arg -c --arg "printf 'hello\n'; sleep 60" \
  --agent shell --workspace /tmp
```

返回一个会话 id（如 `s18f0b1e76c5d52c80`）。

换成真实 agent 只需改 `--program`：

```bash
chorus-cli --socket /tmp/chorus.sock create \
  --program claude --agent claude-code --workspace ./my-repo
```

## 第 3 步：看输出

```bash
chorus-cli --socket /tmp/chorus.sock tail <sid> --screen   # 当前屏幕（可读文本）
chorus-tui  --socket /tmp/chorus.sock --session <sid>      # 交互界面（推荐）
```

> **注意**：`snapshot` 与不带 `--screen` 的 `tail` 输出的是**原始字节流**
> （含大量光标控制序列），直接看会是乱码堆叠。想看人能读的内容用 `--screen`，
> 那是用终端仿真器还原后的屏幕文本。

TUI 里 `i` 输入、回车发送；`j/k` 切换会话；`q` 退出。

## 第 4 步：让 agent 干活

在 TUI 里按 `i`，输入任务，回车。例如：

```
修复 math.py 里 add() 的 bug，改完回复 DONE
```

**注意看状态栏**：

- 有输出时正常滚动
- 超过 20 秒无输出 → 显示「已静默 Ns」
- 超过 3 分钟 → 显示「可能已卡住，可 <按键> 中断」
  —— 按键**按 agent 屏幕内容判断**：claude 提示 `esc to interrupt` 时显示 `Esc`，
  多数 CLI 显示 `Ctrl+C`。别照抄文档，看状态栏写的是哪个。

如果 agent 要执行工具（写文件/跑命令），会弹出**审批**：`y` 批准、`n` 拒绝、
`d` 展开看具体会改哪些行。

## 第 5 步：取成果

```bash
chorus-cli --socket /tmp/chorus.sock export-results --session <sid>   # Markdown
chorus-cli --socket /tmp/chorus.sock export-html --session <sid> --to out.html
```

成果指的是会话里的测试/构建/文档检查结论，不是原始输出。

## 可选：多 agent 并行（worktree）

两个 agent 同时改同一个仓库时，让它们各用独立 worktree，改动互不可见：

```bash
# 各自独立目录
chorus-cli --socket /tmp/chorus.sock create \
  --program claude --agent claude-code --workspace ./my-repo --worktree
chorus-cli --socket /tmp/chorus.sock create \
  --program claude --agent claude-code --workspace ./my-repo --worktree

# 改完之后：先看有什么改动
chorus-cli --socket /tmp/chorus.sock worktree-status <sid>

# 合并回主仓库，并跑项目自己的测试；测试失败会自动回滚
chorus-cli --socket /tmp/chorus.sock worktree-merge <sid> \
  --workspace ./my-repo --verify "make test"

# 校验命令要按你的项目来：Rust 用 "cargo test"、Node 用 "npm test"、
# Python 用 "python -m pytest"。**写成该项目里不存在的命令会必然失败**，
# 于是每次合并都被回滚（实测：在非 Rust 项目里写 cargo test 就是这个结果）。
# 先不带 --verify 合并一次、确认无误，再逐步加上校验。
```

安全行为：

- 主仓库有未提交改动 → **拒绝合并**
- 合并冲突 → **完全回滚**，主仓库保持原样
- 合并后校验失败 → **回滚主仓库**，但 worktree 里 agent 的产出保留
- 合并成功也**不自动提交**，改动停在暂存区由你确认

## 用图形界面

```bash
open /Applications/Chorus.app          # macOS 桌面壳（会自动拉起 daemon）
```

或用 Web 壳（浏览器里操作，适合远程）：

```bash
chorus-daemon --http 127.0.0.1:8080 --ws 127.0.0.1:8081 --token mytoken &
# 浏览器打开 http://127.0.0.1:8080/?token=mytoken
```

> **token 是自己设的**：`--token` 后面填任意字符串（上面用 `mytoken`），
> 不是自动生成的。浏览器地址里的 `?token=` 必须与它一致。
> 两边不一致会显示「连接被拒绝：token 不匹配」并提示怎么改。

不确定 daemon 支持哪些参数时：`chorus-daemon --help`。

## 卡住了怎么办

| 现象 | 处理 |
| --- | --- |
| `Connection refused` | socket 残留：`rm -f /tmp/chorus.sock` 后重启 daemon |
| `agent 未安装` | 先在该终端装好 agent 并登录，再 `chorus-cli agents --refresh` |
| 状态栏「可能已卡住」 | 按状态栏给出的键中断（Esc 或 Ctrl+C，按 agent 而定），再问 agent 换个思路 |
| 审批弹窗看不懂 | 按 `d` 展开 diff，看清具体改哪些行再决定 |
| 想收集问题现场 | `chorus-cli --socket /tmp/chorus.sock diagnostics --to diag.json`（**JSON 文本**，非 zip） |

## 下一步

- 完整功能与设计：[README](../README.md)
- 性能实测数字：[性能基线](plan/performance-baseline.md)
- 每个功能的验证记录：[验证日志](plan/verification-log.md)
