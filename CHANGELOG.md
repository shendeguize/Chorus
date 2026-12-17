# Changelog

格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [Semantic Versioning](https://semver.org/lang/zh-CN/)。

## [Unreleased]

## [0.9.170] - 2026-12-17

### Fixed
- **新用户第一次跑 `doctor` 必然看到 2 条 `[warn]`**（`plugins` / `plugin_trust`）——
  而插件是**可选**能力，干净环境本应全是 `ok`。新用户容易以为环境坏了。
  ```
  [warn] plugins: audit_entries=0 trust_roots=0
  [warn] plugin_trust: 未配置插件签名信任根（--plugin-pubkey / trusted-keys.txt）
  ```
  - `doctor_report` 按 `plugins.list().len()` 分叉：无插件 → 两行 `ok` 并注明
    「未安装插件（可选）/ 无需签名信任根」；装了插件但没信任根 → 仍 `[warn] plugin_trust`
  - `e2e-doctor` 旧断言（要求出现「未配置插件签名信任根」）改为断言
    `[ok] plugin_trust: 未安装插件…` 且无 warn；并**新增**「装插件无信任根仍 warn」场景
  - getting-started 补一句：全新环境应 0 条 warn
  - 248 测试 ✓ check-docs ✓ audit 20/20 ✓ e2e-doctor 通过

## [0.9.169] - 2026-12-17

### Fixed
- **check-claims 的 README CLI 子命令检查是白名单 —— 写个 `boguscmd` 也 OK**：
  ```bash
  for cmd in $(grep -oE 'chorus-cli[^|`]*' README.md | grep -oE '\b(list|create|...|pair)\b')
  ```
  它只抓**已知**子命令名；在「常用 CLI」一节里插一行 `chorus-cli ... boguscmd` 仍 ok。
  第 5 节对 getting-started 早就用的是非白名单的「真提取」，注释还写着
  「不能用白名单——那会漏掉文档瞎写了一个命令」。
  - 修复：第 1 节改成同款真提取（python，扫 bash 代码块，`chorus-cli` 后第一个
    非选项词 → 对 `crates/chorus-cli/src/main.rs` 的 `"<cmd>" =>` 匹配）
  - 注意 README:78 有**反斜杠续行**（子命令在下一行）→ 先拼行
  - 反向验证：README 插 `boguscmd` → `FAIL README 提到但 CLI 未实现的子命令:boguscmd`

## [0.9.168] - 2026-12-17

### Fixed
- **桌面快捷键检查只看最后一个字母 —— 假造的 `Cmd+Shift+X` 也能通过**：
  check-claims 第 2 节只做 `grep -q "\"$last\"" app.rs`（最后字母出现过即可），
  而 app.rs 里 `"x"` 这类普通键字面量到处都是 → 编一个 README 没有的 Cmd+Shift+X 也通过。
  - 改成 **modifier 精确判定**：Cmd → `modifiers.platform`，Shift → `modifiers.shift`，
    要求**同一行**同时含两者的条件与 `key == "x"`（或 `"x" if ...` 形式）
  - 排除 `!event.keystroke.modifiers.platform` 的否定形式（实测 Cmd+F 曾误通过 ——
    它匹配到了 `"f" if !event.keystroke.modifiers.platform =>` 那行）
  - 中途踩一次：`Cmd+Shift+X` 的 `parts[1:-1]` 里没有 platform（Cmd 是 parts[0]）→
    落 else 被当 ok；把 parts[0]=='cmd' 映射成 platform 才对
  - 反向验证：假 `Cmd+Shift+X` → FAIL；假 `Cmd+F` → FAIL；正常 5 个组合 → ok
  - 248 测试 ✓ check-docs ✓ audit 20/20 ✓

## [0.9.167] - 2026-12-17

### Fixed
- **check-claims 的 TUI 按键检查只抓到一个键**（README 里有 13 个）。
  ```bash
  tui_line=$(grep -oE 'TUI 对应按键：[^\n]*' README.md | head -1)
  ```
  - **根因**：POSIX ERE 里 `[^\n]` 是「不是反斜杠、也不是字母 n」，不是「到行尾」；
    它在第一行「选 agent」的 **n** 处就截断了 → `tui_line` 只有 18 字符
    `TUI 对应按键：`a` 选 age` → 只抓到 `a` 一个键
  - 后果：README 的 TUI 按键是三行 13 个键（a Ctrl+F E H y n d Ctrl+G Ctrl+U R S L X），
    检查只看 1 个；实测把 README 的 `R` 改成未绑定的 `z`，旧版仍打印
    `ok README 中的 TUI 按键均已绑定`
  - 修复：`awk '/^TUI 对应按键：/{f=1} f&&NF==0{exit} f'` 把整段拼起来（13 个键）；
    反向验证：R→z → `FAIL README 声明但 TUI 未绑定的按键: z`
  - 再给提取加**数量下限**：<5 个键就 FAIL（「提取可能被截断」）——
    实改回旧 grep 立即报「只提取到 1 个键」
- 全仓扫了其他 `[^\n]`：只剩注释和 Python（语义正确）

## [0.9.166] - 2026-12-17

### Fixed
- **`audit-gates.sh` 的「项数自洽」检查是真空的**：它用
  `grep -oE 'ok   [^（]*（[0-9]+ (项|类)'` **从源码**抽数字，但三个门禁
  （parity / reachability / hints）的 ok 行现在是 `${item_count}` 动态变量 →
  源码里 grep 不到 → `claimed` 永远为空 → 每项都打印「✓ 项数自洽」。**它从来不会失败。**
  - 反向验证（修前）：把 check-parity 的 ok 行写死「99 项」→ audit-gates 仍 ✓
  - 修复：**运行门禁并解析真实的 ok 行输出**；解析不到数字也明确报错
  - 反向验证（修后）：写死 99 → `✗ 声称与实际不符: check-parity.sh 声称 99，实际矩阵 11 条`
  - audit-gates 20/20 仍有效；248 测试 ✓ check-docs ✓

## [0.9.165] - 2026-12-17

### Fixed
- **ubuntu CI 偶发失败**：`trust_prompt_emits_single_approval_request`
  `assertion left == right failed: resolve 之后再次出现提示应重新发审批请求  left: 1 right: 2`。
  v0.9.164 发布后 `rust (ubuntu-latest)` 红在这里（该轮没改 Rust 代码 → flaky）。
  - **根因（时序竞争）**：测试脚本 `printf 提示; sleep 0.4; printf 提示; sleep 30`
    靠 0.4 秒定时出第二条提示；若 CI 上首条提示被检测得晚（>0.4s），第二条已进
    `output_bytes` → `resolve` 把 `resolved_at_bytes = output_bytes` → 之后没有新输出
    → `output_bytes <= resolved_at` → 不再触发第二个审批 → total=1
  - 修复：脚本改成 `printf 提示; while read l; do printf 提示; done`，
    测试在 `emit_approval_resolved` 之后**显式写一行**触发第二条（不再依赖定时），
    并轮询等 total>=2（替代固定 sleep 800ms）
  - 本地连跑 5 次全过；session_e2e 17 个全过；248 测试 ✓

## [0.9.164] - 2026-12-17

### Fixed
- **`check-docs` 的 `exit 1` 在第 783 行 —— 后面 9 道门禁失败了也只打印 OK**。
  `if [ "$fail" -ne 0 ]; then … exit 1; fi` 是 v0.9.132 加在**当时**的末尾的；
  之后 v0.9.139–164 陆续加的门禁（四端矩阵交叉校验 / 类别统计 / 运行方式列 /
  提取锚点…）都接在它**之后** —— `fail=1` 没人再看，脚本照旧 `echo check-docs OK` + exit 0。
  - 修复：exit-1 块移到**脚本最末尾**
  - 新增「提取锚点存在」门禁：check-docs 十几处「grep 文档数字再比对」，
    措辞一变（如「8 个 spike」→「八个 spike」）就抓不到、**静默跳过**
    → 逐个断言 5 个关键锚点必须能提取到
  - 反向验证：改 spike 措辞 → FAIL 且 **rc=1**（修前 rc=0）；改类别统计 → rc=1
  - `audit-gates` 加 probe「check-docs 末段门禁（exit 之后）」→ **19 → 20 项，20/20**
    （原「末段门禁」probe 破坏的是 spike 数 —— 它在 exit 块**之前**，测的其实不是末段）
  - 对比证据：旧版 check-docs 同一破坏 → rc=0；新版 → rc=1

## [0.9.163] - 2026-12-17

### Fixed
- **`cdp-drive.mjs` 不检查脚本返回的 `FAIL` —— 44/79 处 E2E 的失败分支从来没让 CI 红过**。
  script 模式只检查 `mustContain` 子串；调用方 79 处里 **44 处传空 mustContain**（`""`），
  于是 289 处 `return 'FAIL ...'` 被原样打印成 `CDP-PASS script result="FAIL ..."` 并 **exit 0**
  - 判定抽成纯函数 `judgeScriptResult(text, mustContain)`：`/^FAIL\b/` → 失败
  - 加 `--self-test`（不依赖 Chrome，6 case）；新增 `scripts/check-cdp-drive.sh` 接进 check-docs；
    audit-gates 加 probe（**18 → 19 项，19/19 有效**）
  - 修完跑了 13 个 cdp-drive 相关 E2E（wasm×8 / cross-shell×5 / share / storage /
    doctor / web-reconnect）**全部通过** —— 没有历史失败被这个洞掩盖
- **WASM 创建会话后状态文案永停「正在创建…」**（与上轮 Web prune 同坑）：
  改成用 create 响应（`worktree`+`session` 字段）驱动状态更新；
  `e2e-cross-shell-health` 加 `step-wasm-create-status` 断言
  - 中途先试过 tick 轮询 `LAST_SESSION` —— 那是共享状态（results 轮询也写），
    时序上会错过 → 3 次里失败 1 次。改响应驱动后连跑 3 次通过

## [0.9.162] - 2026-12-17

### Added
- **WASM 的「清理已退出会话」prune 按钮**（reachability 里最后一个 WASM 已声明缺口）
  - 页面加 `prune-btn` / `prune-status`；`s7_prune(keep)` 发 `{cmd:"prune",keep}`；
    onmessage 按 `"removed"` + `"keep"` 特征路由 → 显示「已清理 N 个…」并刷新存储
  - reachability「清理已退出」WASM 列 `-` → `${WASM}:prune-btn`；
    parity 加「清理已退出」行（11 项 × 4 端）；snapshot 四端矩阵加 prune 行
  - **WASM 已声明缺口清零**（reachability 22 项 × 5 端全部有证据）

### Fixed
- **Web 的 prune 按钮文案永远停在「正在清理…」**：点击后发 `prune` 但**没有任何响应处理**。
  加 `msg.removed` / `msg.keep` 分支 → 显示结果并发 `storage` 刷新。
  这也解释了为什么之前没人注意：只验「发出去」不验「回信被处理」。

### Verified
- `e2e-storage.sh` 新增：造 22 个已退出会话 → Web 点 prune → exited 22→20；
  再造 5 个 → WASM 点 prune → exited 25→20。**都断言真的删除**（第一版只断言文案，
  实测显示「已清理 0 个」—— 文案对了但什么都没删）

## [0.9.161] - 2026-12-17

### Added
- **WASM 的分享链接**（TUI `S`/`L`/`X`、桌面命令面板、Web `results-share` 都有；WASM 没有）：
  - 页面 JS 走控制通道 JSON（与全局搜索同款，**不增 wasm 字节**）：
    `results-share` / `share-url` / `share-list` / `share-refresh` DOM +
    `s7_share_create()` / `s7_share_list()` / `s7_share_revoke()`
  - onmessage 按响应特征路由（`/share/` 或 `"token_prefix"`）
  - `e2e-share.sh`（原只有 CLI+Web）加 WASM 场景：生成 → curl 200 → 撤销 → 404
    → **`CDP-PASS wasm-share-ok` / `wasm-share-revoke-ok`**
  - `check-reachability` 分享三行 WASM 列 → 有证据；`check-parity` 分享行 → WASM；
    snapshot 四端矩阵的 WASM「—」→ ✅；WASM 已声明缺口只剩「清理已退出」

### 调试记录
响应匹配写成 `includes('"/share/"')`（带引号）永远不命中 → 改 `includes('/share/')`；
新加载的 WASM 页不自动拉分享列表 → revoke 场景先点「刷新分享列表」。

## [0.9.160] - 2026-12-17

### Added
- **WASM 的「含历史」会话开关**（TUI `--all` / 桌面 `SetHistory` / Web `session-all` 都有）：
  - lib.rs：`INCLUDE_HISTORY` 状态 + `set_include_history()` / `include_history()` 导出；
    `sessions_refresh()` 发 `all:true`；历史会话行加 `| 历史` 标记
  - **踩坑**：`all:true` 的 list 发出后，**另两处硬编码的 list 请求**（建会话后刷新、
    认证后拉列表）又把列表覆盖成不含历史的 → 统一抽出 `send_list()` 读 `INCLUDE_HISTORY`
  - 页面加「含历史」复选框；`e2e-wasm-resume.sh` 加历史场景：
    等会话真正退出 → 重启 daemon → 默认不含历史 → 勾上 → 出现 `wasm-history` +「历史」
    → **`CDP-PASS step-history-checkbox,step-history-visible`**
  - `check-reachability` 的「历史会话」WASM 列从 `-` 改 `${WASM}:session-all`；
    `check-parity` 加「历史会话」行（10 项 × 4 端）
  - wasm 产物体积 250,836 → **251,029**（+193），同步 README/snapshot 的数字

## [0.9.159] - 2026-12-17

### Fixed
- **另外两道同类的门禁也不看 WASM**（上轮只修了 check-parity）：
  - `check-reachability.sh`：22 项矩阵是 `CLI|桌面|Web|TUI` 四列，**没有 WASM** ——
    它却是「命令可达性」的主门禁
  - `check-interactive.sh` 第 1 节（Web 按钮必须有 onclick 处理器）**只读 Web 页**，
    WASM 页 17 个按钮从未被检查
  - 修复：
    - reachability 加 **第 6 列 WASM**（22 项 × 5 端）：17 项真实证据 +
      5 项已声明缺口（历史会话 / 清理已退出 / 分享链接 / 分享列表 / 分享撤销）
    - check-interactive 加 1b 节：WASM 页每个 `<button id>` 都必须有 onclick 绑定
  - 反向验证：WASM 审计标志改 nonexistent → `FAIL 安全审计：WASM 没有入口`；
    interrupt handler 改名 → `FAIL WASM 按钮没有处理器: ['interrupt']`

## [0.9.158] - 2026-12-17

### Fixed
- **`check-parity` 矩阵只有 TUI / 桌面 / Web 三列 —— WASM 从不在门禁里**。
  连续四轮的 WASM 缺口（prompt hint / 静默提示 / 断连提示 / 中断入口）都是
  人工逐项比对发现的，因为矩阵根本不看第四端。
  - 矩阵加 **第 5 列 WASM**（9 项 × 4 端）：4 项有证据（跨会话搜索 / 成果导出 Markdown /
    会话中断 / agent 面板），5 项已声明缺口 `-`（审批 diff 展开 / worktree 预览 /
    worktree 合并 / 成果导出 HTML / 分享链接）
  - **改列数后踩了自己的坑**：check-docs 的交叉校验写死 `len(parts) == 4` →
    列数变 5 后**一行都解析不到、静默变成 0 行不检查**（还打印 OK）。
    已改 5 列 + 加「解析出的行数不能为 0」自检 + 把 WASM 列纳入交叉校验
  - 反向验证：把 WASM 搜索标志改成 nonexistent →
    `FAIL 跨会话搜索：WASM 缺少入口`
  - 顺带：status-snapshot 四端能力矩阵**没有「会话中断」这一行**（两个矩阵都没收），
    补上该行并在 check-docs 的 alias 里打通与 check-parity 的交叉校验

## [0.9.157] - 2026-12-17

### Fixed
- **WASM 没有「中断」入口**（TUI / 桌面 / Web 都有，check-parity 的「会话中断」
  行只列三端）。
  - WASM 页加「中断」按钮（与 Web 同款二次确认：首点变「再点确认中断」，3 秒内再点）
    + `s7_interrupt()`；发 Ctrl+C 用单独的 `wasmSendInterrupt`（不能走 `s7_send_to` ——
    它会补 `\n`，变成 Ctrl+C + 回车）
  - `e2e-wasm-client.sh` 第五场景：`trap '' INT` 会话 → 点两次 → 见 `^C` →
    `got:after-int` → **`CDP-PASS step-interrupt-armed,step-interrupt-after`**
  - `check-hints.sh` 第 7 节：四端都要有中断入口 + Web/WASM 必须二次确认
    反向验证：删掉 WASM 的 interrupt 按钮 → `FAIL WASM 中断: 缺少会话中断入口`

## [0.9.156] - 2026-12-17

### Fixed
- **WASM 还缺静默提示和断连提示**（另三端都有）：
  TUI 状态栏 / 桌面横幅 / Web 的 `#quiet-hint` / `#conn-banner` 都有，WASM 页 0 处。
  - 把 Web 的 `renderQuiet` / `showConnBanner` 逻辑搬到 WASM 页：
    `wasmLastOutputAt`（按 event_count 变化重置）、`wasmRenderQuiet()`（20s/180s 两档，
    180s 时按屏幕内容给出 Esc / Ctrl+C 中断键）、`ws.onclose/onopen` 钩子
  - 新增 DOM `#quiet-hint` / `#conn-banner` + getter；`e2e-wasm-reconnect.sh`
    加 `step-reconnected-banner`（重连后出现「已重连（中断 Ns）」）→ 实测通过
  - `check-hints.sh` 第 6 节：四端都必须有静默 + 断连提示
    反向验证：删掉 WASM 的文案 → 两条 FAIL

## [0.9.155] - 2026-12-17

### Fixed
- **WASM 页没有「信任/登录提示」**（上轮补了桌面，第四端仍缺）：
  TUI 状态栏 / 桌面横幅 / Web `#prompt-hint` 都有，只有 WASM 什么都不说。
  - 页面层复制 Web 的 `detectPromptHint` 逻辑（同一套 pattern 与文案）+
    `<div id="prompt-hint">` + 200ms tick 调用 `renderPromptHint()`
    （不增 wasm 字节 —— 是 HTML/JS 层）
  - `e2e-wasm-ops.sh` 加第二轮：`Do you trust this folder?` 会话 → `s7_select` →
    断言 `s7_prompt_hint()` 含「是否信任目录」→ **`CDP-PASS step-wasm-prompt-hint`**
  - `check-hints.sh` 加第 5 节：四端都必须有**可见的** prompt hint 渲染
    （TUI `prompt_hint_active` / 桌面 `else if let Some(hint) = &self.prompt_hint` /
     Web、WASM `id="prompt-hint"`）
    反向验证：删掉 WASM 的 DOM → `FAIL WASM: 缺少 CLI 前置提示的界面渲染`
  - README 的 Agent 前置提示 bullet 纳入 WASM

## [0.9.154] - 2026-12-17

### Fixed
- **桌面的「信任/登录提示」只检测不显示**（TUI 状态栏 / Web `#prompt-hint` 都有）：
  - `prompt_hint` 在桌面上**只在 Cmd+Shift+U 复制 URL 时被读取**，界面从不渲染
  - 流式 `PtyChunk` 分支**不调用 `detect_hint`** —— 只有订阅回放那两处检测，
    因此运行中才出现的提示永远看不到
  - 修复：流式路径补 `detect_hint`；render 的 banner 链加 `prompt_hint` 横幅分支；
    `--probe` 输出 `prompt_hint`；`e2e-desktop.sh` 加 `prompt-hint-ok` 断言
  - `check-hints` 加门禁：桌面必须有渲染 `prompt_hint` 的分支
    （反向验证：删掉分支 → `FAIL 桌面：prompt_hint 有检测但没在界面上渲染`）
  - 新单测 `prompt_hint_text_for_trust_and_login`；测试数 247 → **248**
  - README 四壳 bullet 补「Agent 前置提示」（TUI / Web / 桌面；WASM 仍未做）

## [0.9.153] - 2026-12-17

### Performance
- **TUI `apply()` 每 PtyChunk 322µs** —— 拆出来 `output_text()` 122µs、
  `detect_prompt_hint` 90µs 也在每个 chunk 重复算：
  | 每 PtyChunk | 实测 |
  | --- | --- |
  | `emulator.feed` | 126 µs |
  | `output_text()`（66 KB screen） | 122 µs |
  | `detect_prompt_hint`（strip_ansi 39µs + normalize） | 90 µs |
  | 其余（extend + drain） | ~76 µs |
  - `output_text()` 复用上轮的 `output_gen` 世代缓存：同世代连续读
    **24 ms → 16 µs**（200 次）；`terminal.draw` 一帧 237 → 208 ms/200（-12%）
  - `detect_prompt_hint` 加**纯文本快路径**：`output_text()` 来自终端仿真器，
    本就没有 ESC（实测 `screen.contains('\x1b') == false`）；含 ESC 才 `strip_ansi`
    → **90 µs → 49 µs**
  - 新增单测 `output_text_cache_invalidates_when_screen_changes`、
    `detect_prompt_hint_strips_ansi_when_present`；测试数 245 → **247**
  - 反向验证：去掉 PtyChunk 的 bump → 3 个测试 FAIL

## [0.9.152] - 2026-12-17

### Performance
- **TUI 每帧都在重算登录链接扫描**：`render()` → `status_line()` → `login_url()`，
  后者 `from_utf8_lossy(64KB output)` → `extract_url` → `reflow_urls` **两次**。
  `pending_dirty` 门控只管「不重绘」；**重绘时**这个扫描每帧都重来。
  - 实测（64 KB output，200 次 `status_line()`）：**500 ms（2.5 ms/次）**
  - 修复：按 **output 世代**缓存 `login_url()` 结果
    （`output_gen: Cell<u64>` + `login_url_cache: RefCell<…>`；`PtyChunk` /
    `SessionResized` / `resize_emulator` / `seed_screen` / `clear_output` 都会 bump）
  - 缓存后 **200 次 8.2 µs**（约 **30000×**）
  - 新增单测 `login_url_cache_invalidates_when_output_changes`；
    反向验证：去掉 `PtyChunk` 的 bump → 测试 FAIL
  - `e2e-tui-export.sh` 通过（`tui-idle-cpu-ok: 空闲 CPU 0.0%`）；测试数 245

## [0.9.151] - 2026-12-17

### Fixed
- **v0.9.150 的快照提交数门禁是自指的**：写成 1261 → 为改文档再 commit 一次 →
  提交数变 1263 → `check-docs` 立刻 FAIL。**文档里的数字只能描述它被提交前的世界。**
  - 数字锚定到一个具体提交：`1263 / 331（截至 e42ffee）`
  - 门禁改为 `git rev-list --count <anchor>` + `git ls-tree -r <anchor> | wc -l`
  - 锚点是历史事实，后来再提交也不影响
  - 反向验证：把 1263 改成 1261 → `FAIL ... 与锚点 e42ffee 的实际 1263 不符`
- v0.9.150 的 tag 本机 check-docs 会 FAIL（1261 vs 1263，CI 浅克隆跳过了这项校验）；
  本版（0.9.151）带上锚定修复。

### Note
这轮把 status-snapshot 里 4 个「从来没被校验」的字段（提交数 / 文件数 / 验证记录 / E2E 分解）
接上了门禁；验证记录索引从手工 264 条改为 `gen-verification-index.sh` 自动生成（660 条）。

## [0.9.150] - 2026-12-17

### Fixed
- **status-snapshot 的 4 项指标全是旧数字**（只查「有没有」不查「对不对」）：
  | 字段 | 文档 | 实际 |
  | --- | --- | --- |
  | 提交数 | 1199 | **1261** |
  | 验证记录 | 264 | **658** |
  | E2E 分解 | `--e2e` 运行 **87** + 仅 CI 1 + 手动 2 | 运行 **81** + 按需 6 + 仅 CI 1 + 手动 2 |
  | 快照日期 | 2026-12-15 | 2026-12-17 |
  - 根因：check-docs 只校验测试数/E2E 总数/wasm 体积/ADR 尾号，其余字段没进门禁
- **验证记录索引停在 264 条**（日志已 657 条）：它是 2026-12-11 手工建的静态列表，
  之后 393 条从未补进去。改为 `scripts/gen-verification-index.sh` 从日志标题按日期生成
  （`--check` 供门禁比对），重生成 658 条 / 6 个日期。
- check-docs 新增门禁：提交数 + 受版本文件数（**浅克隆下跳过** —— CI 的
  checkout@v4 默认 depth=1，`rev-list --count` 只会数到 1）、验证记录数三处一致、
  索引与日志同步、E2E 分解与真实分支一致。
  反向验证 4 条全部触发。

## [0.9.149] - 2026-12-17

### Fixed
- **续订回放的断言太严**：v0.9.148 的 release 校验失败在同一测试的另一行：
  ```
  从 last_seq+1 续订不应有旧回放: {"replay":[{"event":{"SessionExited":{"code":0}},"seq":6}]}
  ```
  `snap_last` 是快照时的 seq（5），之后 shell 退出产生了 `SessionExited` seq 6 ——
  从 `last_seq+1` 订阅**当然**会回放它。那不是「重复旧事件」，是正确续订。
  - 断言改为「回放里**没有 seq <= snap_last 的旧事件**」
  - 本地连跑 8 次 `web_e2e` 全过

### Note
v0.9.147 / v0.9.148 两次 release 都是被这一个 web_e2e 测试拦下的
（先是 10 秒 deadline 暴露同连接第二个 subscribe，再是过严的回放断言）。
超时 deadline 让第一处从「无限挂」变成「10 秒后报错」——快了，但也让问题可见了。

## [0.9.148] - 2026-12-17

### Fixed
- **上轮加的超时生效了：ws 测试失败在「10 秒内没有收到 JSON 响应」**
  （不再是无限挂起）。根因是**测试自己的竞态**：同一条 WS 连接上发了**第二个**
  `subscribe`，而 daemon 的 `Outcome::Stream` 让 `handle_ws` 订阅后进入
  「转发事件直到连接结束」的循环，**不再读该连接上的后续命令** → 永远等不到回复。
  原先能过只是「事件流恰好没到」的运气（本地 5/5 通过，CI 偶发）。
  - 修复：第二个 `subscribe` 另开一条连接（hello → subscribe → 读 replay）
  - 本地 `cargo test -p chorus-daemon --test web_e2e` 5/5 通过（0.66s）
  - 同步 `Cargo.lock` 里 workspace 各 crate 的版本（bump 提交只改了 Cargo.toml）

### Note
cargo 1.100 的**自动缓存 GC**（`cache.auto-clean-frequency` 默认 1 天）会把刚下载的
crate 判成未使用而删除 → 本机 registry 缓存反复从 1000+ 掉到 400 个。
本地跑 cargo 时设 `CARGO_CACHE_AUTO_CLEAN_FREQUENCY=never` 规避。

## [0.9.147] - 2026-12-16

### Fixed
- **README 说「四个壳（桌面/TUI/Web/WASM）……都在常规 CI 里做端到端验证」——
  桌面壳其实从来没在 CI 里验过**。最近一次成功 CI 的 docs job 日志写着：
  ```
  （跳过桌面 probe：本平台无桌面壳）
  CDP-PASS script result="step-web-health,step-web-search"
  CDP-PASS script result="step-wasm-health"
  ```
  `e2e-cross-shell-health.sh` 只在 **ubuntu 的 docs job** 跑；那里没有桌面壳，
  所以桌面 probe 永远被跳过。macOS runner 上从没跑过它。
  - 本地实测该脚本在 macOS 上确实会跑桌面 probe（`desktop-health-ok`，73 秒）
  - 在 rust job 加 `if: runner.os == 'macOS'` 的 step「跨壳一致性（含桌面 probe）」
  - 实测 CI：**`desktop-health-ok: results=2`** 出现在 macOS runner 日志里，
    整次 run 全绿
  - 新增门禁：README 说「都在常规 CI 里做端到端验证」时，ci.yml 必须有带 macOS
    条件的跨壳一致性 step；反向验证有效

## [0.9.146] - 2026-12-16

### Fixed
- **四端能力矩阵说 TUI 没有分享链接 —— 可 TUI 早就有了**：
  ```
  | 只读分享链接 | ✅ 命令面板 | — | ✅ 生成/列表/撤销 | — |
                               ↑ TUI 写着「—」
  ```
  源码里 TUI 明明有 `S` 生成 / `L` 列出 / `X` 撤销（`share-create` / `share-list` /
  `share-revoke`）。这份矩阵是 v0.9.11 写下后**一直没更新**，也**从没被任何门禁读过**。
  - 矩阵 TUI 格改为 `✅ S 生成 · L 列出 · X 撤销`
  - README 的 TUI 按键行补上 `S` / `L` / `X`（原来完全没提，用户根本不知道）
  - 新增门禁：① 「—」单元必须真的在代码里没有该能力；
    ② **与 check-parity 矩阵交叉校验**（parity 说某端有 → 快照不能标「—」）
  - 反向验证：把 TUI 分享格改回「—」→
    `FAIL 只读分享链接 / TUI: 快照标「—」但 check-parity 说该端有`

### Note
本机 cargo registry 缓存被清空，`cargo test -- --list` 卡在下载依赖；
`cargo fetch` 约 40 分钟补回 917 个 crate 后恢复正常。

## [0.9.145] - 2026-12-16

### Fixed
- **WASM 漏了「日志已压缩」提示**（四端里唯一没有的）：
  ```
  TUI:  历史日志已压缩（丢弃到 seq N）
  桌面: 成果 · N（日志已压缩，早期可能缺失）
  Web:  已从快照恢复（历史被压缩）
  WASM: 什么都没有 ← on_ws_binary 的 `_ => {}` 把 LogTruncated 静默丢掉
  ```
  - 加 `TRUNCATED_TEXT` 状态（启动、切会话时清空），匹配 `Event::LogTruncated`
    写入与 TUI 相同的文案；导出 `truncated_text_ptr/len`；www 页加 `#truncated-notice`
  - 重建 wasm 产物（250,836 字节）并同步 status-snapshot 里的体积数字

### Added
- `check-hints` 第 4 节：**「日志已压缩」四端都必须有** + WASM 必须显式匹配 LogTruncated。
  （`check-parity` 只列 TUI/桌面/Web 三端，**WASM 不在矩阵里** ——
  这类「三端有、第四端没有」的缺口以前没有任何门禁发现）
  反向验证：删掉那个 match 分支 →
  `FAIL WASM 的事件分派未处理 LogTruncated（会静默丢掉「历史已压缩」）`

## [0.9.144] - 2026-12-16

### Fixed
- **上轮的压缩修复语义不对**。v0.9.143 为越界 panic 加的守卫是
  `if tail_start >= records.len() { return Ok(None); }` —— 不 panic 了，但
  **当最后一条记录比 `keep_bytes` 大时，压缩永远返回 None，日志只增不减**。
  而测试里 `keep_bytes=8 KB`、`PtyChunk` 单条最大 32 KB，这个分支会**经常**走到
  （分片大小随机 → CI 上偶发）。
  - 改成**至少保留最后一条**：`tail_start = len - 1`，旧记录仍被丢弃、
    `LogTruncated` 标记照常写入，且不越界
  - 单测断言更新为「返回 `Some` + 保留最后一条 PtyChunk + 出现压缩标记」
  - 全仓 244 测试全过

### Note
生产默认 `keep_bytes = 1 MB`、chunk ≤ 32 KB，本来不会走到这个分支；
但**代码对任意 `keep_bytes` 都该正确** —— 测试配置（8 KB）正是在考这一点。

## [0.9.143] - 2026-12-16

### Fixed
- **日志压缩会越界 panic（CI 偶发）**。v0.9.142 的 release 失败在：
  ```
  test long_session_compacts_and_replays_truncation_marker ... FAILED
  panicked at crates/chorus-core/src/log.rs:308   ts_ms: records[tail_start].ts_ms
  ```
  本地跑一次就过（0.69s），**复现不了**。
  - **根因**：`compact()` 从尾部累计 `keep_bytes` 决定保留边界，
    只挡了 `tail_start == 0`（整段都在保留范围内）。
    **最后一条记录本身就比 keep_bytes 大**时循环一次都不走，`tail_start` 停在
    `records.len()` → `records[tail_start]` 越界。
    CI 上 `PtyChunk` 合并后的单条记录能超过 8 KB，所以偶尔中招。
  - 修复：`if tail_start >= records.len() { return Ok(None); }`（无可保留尾部 → 本次不压缩）
  - 新增单测：单条 64 KB chunk + keep_bytes=1 KB → `Ok(None)` 且日志仍可读
  - 测试数 243 → **244**

## [0.9.142] - 2026-12-16

### Fixed
- **覆盖矩阵文末的「类别统计」合计 81，而矩阵实际 90**：
  | 类别 | 文档 | 矩阵实际 |
  | --- | --- | --- |
  | 界面与搜索 | 22 | **24** |
  | 会话生命周期 | 17 | **18** |
  | 协议与事件 | 8 | **9** |
  | 四端一致性 | 4 | **5** |
  | 真实 agent | 2 | **3** |
  | 启动参数 / 性能 / 跨平台 | **缺失** | 各 1 |

  - **根因**：这一节从来没被任何门禁读过（`类别统计` 在 check-docs 里 0 处）
  - 按矩阵重算（11 类 / 90 条）并补一行合计
  - 新增门禁：**逐类别比对「类别统计」与矩阵类别列**（少计、缺失都报）
    反向验证：把「界面与搜索 24」改回 22 → `FAIL 界面与搜索: 文档 22 / 矩阵 24`

### Note
至此 E2E 覆盖矩阵的三处数字（头行 / 表内「运行方式」列 / 文末「类别统计」）全部对齐。

## [0.9.141] - 2026-12-16

### Fixed
- **覆盖矩阵的「运行方式」列也错了**（上一版只改了头行）：
  | 项 | 文档 | 实际 |
  | --- | --- | --- |
  | 矩阵中「是」的行数 | **83** | `--e2e` 分支 **81** |
  | 误标的两行 | `e2e-daemon-flags` / `e2e-perf` 标「是」 | 一个只在 CI docs job 跑、一个手动跑 |
  | 文末 | 「除这三个之外，其余 **87** 个」 | **81** 个（另有 6 个按需分支） |

  - 两行改为「否（仅 CI docs job 跑）/ 否（手动跑）」
  - 表头补三档图例（是 = `--e2e`；按需 = `--gpui`/`--real-agent`；否 = 不在本地 `ci.sh`）
  - 现矩阵自洽：**81 + 6 + 3 = 90**
  - 门禁：**逐条比对「运行方式」列与真实分支归属**；反向验证有效

## [0.9.140] - 2026-12-16

### Fixed
- **发布被 job 超时取消**：v0.9.139 的 release 跑到「发布前校验」时变 `cancelled`——
  测试步骤运行 **20m14s** 后被杀，正是 v0.9.131 我自己加的 `timeout-minutes: 20`。
  - **测试侧根因**：`crates/chorus-daemon/tests/web_e2e.rs` 的 `read_message` /
    `recv_json` 在 `WouldBlock` 时 **`continue` 死循环** —— 而 `set_read_timeout(5s)`
    只让单次 read 返回 WouldBlock，**原先的 5 秒超时形同虚设**：
    服务器不回应就永久挂住（本地 5 次都通过，CI 偶发）。
    → 改为**带 deadline** 的循环（5s / 10s，超时 panic）
  - **配置侧根因**：verify job 的注释自己写着「无缓存冷编译要 **25 分钟以上**」，
    而 `timeout-minutes` 只有 **20**，两个数字互相矛盾。
    → 20 提到 **45**（冷编译 25 分钟 + 测试/门禁，留余量）
- 验证：`cargo test -p chorus-daemon --test web_e2e` 5/5 通过（0.63s）；243 测试全过。

## [0.9.139] - 2026-12-16

### Fixed
- **真跑全量 CI：实测 24m48s，而文档写「约 7 分钟」**。README 推荐的全量命令
  `./scripts/ci.sh --cross --spikes --e2e` → rc=0，**1488 秒**。
- **E2E 覆盖数算错**：`e2e-coverage.md` 头行写「`--e2e` 运行 **87** 个」，
  实际 **81** 个。另 6 个只在 `--gpui` / `--real-agent` 分支里
  （gpui-spike / desktop-bundle / claude-trust / real-agent / tui-claude / tui-claude-drive）。
  - **根因**：`check-docs` 的覆盖门禁做**全文 grep**（`grep -q "$b" scripts/ci.sh`），
    把其他分支的 6 个也算成「`--e2e` 覆盖」→ 文档跟着写 87
  - 头行改为三层：`--e2e` **81** + 按需分支 **6** + 本地不跑 **3**（仅 CI 1、手动 2）
  - 门禁改为**从 `if [ "$with_e2e" = 1 ]` 分支块里抽调用**（去重），并同时校验另两层
  - 耗时改为「实测 24m48s / 2026-12-16」，加门禁要求**必须标「实测 <时长>」**
    （门禁跑不起 25 分钟，但可以要求它标明是测量快照而非持续承诺）

### Note（写门禁又踩两次）
1. `grep -oE '[0-9]+'` 从「ci.sh --e2e 运行 **81**」先抓到了 `--e2e` 的 `2` → 误报「文档写 2 个」
2. 「不在本地 3 个」一度拿「仅 CI 1 个」去比 → 误报；改为按 总数−两层 计算

## [0.9.138] - 2026-12-16

### Fixed
- **README 的「稳定性体检」命令跑了 2 分钟，一个 E2E 都没跑**。
  原文写 `scripts/ci-repeat.sh 2 --strict-latency`，实测它只做了 fmt/clippy/test。
  - 根因：`--strict-latency` 只在 **`--e2e` 分支**里被消费（`ci.sh:114` 传 LATENCY_STRICT）；
    单独传它不触发任何分支；而 `ci-repeat` 的规则是「有参数就不补默认 `--cross --spikes --e2e`」
  - README 两处命令补上 `--e2e`，并注明「必须带」
  - `ci.sh` 参数解析后加守卫：只给 `--strict-latency` 不给 `--e2e` 时
    报错并退出 2（实测 `错误：--strict-latency 需要同时传 --e2e`）

### Verified
- README 的完整命令 `ci.sh --cross --spikes --e2e` 三段全部实测通过
  （`--cross` 6 个目标 / `--spikes` 5 个 / `--e2e` 90 个）
- 单独跑 `LATENCY_STRICT=1 ./scripts/e2e-latency.sh` 通过
  （rtt_avg=34ms echo=15ms stream=12ms tui_ready=264ms）

### Added
- 门禁：README 的 ci-repeat 命令用 `--strict-latency` 必须带 `--e2e`；
  反向验证有效

## [0.9.137] - 2026-12-16

### Fixed
- **真跑 `--e2e`：第 12 步就断 —— `e2e-doctor` 的断言写死了旧的字节格式**。
  ```
  磁盘空间检查缺失: ... [ok] disk_space: free=216.9 GiB
  ```
  v0.9.101 把字节格式化统一成 `human_bytes`（大盘输出 `216.9 GiB`），
  而 `e2e-doctor.sh:34` 的断言还是 `free=[0-9]* MiB`。
  **这个 E2E 自 v0.9.101 起就是坏的**，因为 `--e2e` 这条 87 步的路径一直没人跑过。
  - 断言改为量级无关：`free=[0-9.]+ (B|KiB|MiB|GiB|TiB)`
  - 修完再逐个跑完**剩余 77 个 E2E**：**77/77 全过**
  - 至此确认：90 个 E2E 里被 `--e2e` 覆盖的部分，现在全部能跑通

## [0.9.136] - 2026-12-16

### Fixed
- **7 个 E2E 脚本全坏：`lib-timeout.sh` 被 source 进了命令替换（子 shell）**。
  v0.9.123 批量接入可移植 timeout 时写成了：
  ```bash
  repo="$(cd "$(dirname "$0")/.."
  . ./scripts/lib-timeout.sh && pwd)"
  ```
  `run_with_timeout` 只在**子 shell** 里定义，父进程调用时 `command not found`。
  - 实测 `e2e-desktop.sh` 跑 63 秒后 rc=143，末行报 `line 111: run_with_timeout: command not found`
  - 影响 7 个脚本（desktop / desktop-exited / desktop-bundle / gpui-spike / late-start /
    login-url / real-agent-prompt），其中 6 个在 `ci.sh --e2e` 里 ——
    **`--e2e` 在 `set -e` 下第一个失败就中断，这条路一直走不完**
  - 修复：7 处改为「先算 repo，再在顶层 `. ./scripts/lib-timeout.sh`」
  - 实测：`e2e-desktop.sh` 通过（183s，含 GUI 开窗）、`e2e-desktop-exited.sh` 通过

### Added
- 门禁：禁止在命令替换里 source `lib-timeout.sh`。
  （第一版正则只匹配单行、原 bug 跨两行 → 反向验证没触发；改用签名 `lib-timeout.sh && pwd)` 后有效）

## [0.9.135] - 2026-12-16

### Fixed
- **CI 连红三轮：此前几轮加的门禁/测试自己坏了**（本地 macOS 全绿，只在别的平台暴露）。
  | 失败 job | 根因 |
  | --- | --- |
  | `rust (windows-latest)` | v0.9.132 的 ACP 超时测试用 `/bin/sh` 假脚本，**没加 `#[cfg(unix)]`** |
  | `docs hygiene` | v0.9.130 的 wasm 体积门禁做**精确比对**：本地 250584 字节，CI 重新 `build.sh` 后 250356（差 0.09%）→ 连红三轮 |
  - ACP 超时测试加 `#[cfg(unix)]`
  - wasm 体积门禁改为**容差 ±2%**（工具链浮动通常 <1%；仍能拦住体积显著变大的真实回归）
  - 验证：把 snapshot 改成 290584 → `FAIL ... 相差超过 2%`；小幅漂移照常通过

### Note
另有一个 `rust (ubuntu-latest)` 的 test 步骤卡了 40 分钟被**上轮加的超时保护**自动切断，
`gh run rerun --failed` 后通过 —— 再次证明「偶发挂起」需要超时兜底。

## [0.9.134] - 2026-12-16

### Fixed
- **README 把插件「骨架」写成了「全功能预装交付，可逐项禁用」**：
  | 说法 | 实际 |
  | --- | --- |
  | 官方插件集「全功能」 | `chorus-plugins-official` 自述「**骨架**」，只有 agent 适配器探测/启动规格 |
  | 「预装交付」 | 它是**编译进 daemon 的 Rust crate**，不是 `<data>/plugins` 里的产物 |
  | 「可逐项禁用」 | 全仓无 disable/enable 开关 |
  | 第三方跑 WASM 沙箱 | ✅ 这条是真的（`WasmPlugin::load` 存在） |

  - README 改为「插件化交付（部分）」，如实写明骨架状态与「尚无逐项禁用机制」
  - 写门禁时自己先说错一次：先写「能逐项加载/卸载」，查代码发现连 unload API 也没有

### Added
- `check-claims-readme` 新增**能力动词门禁**：README 出现「可逐项禁用」这类承诺时，
  `crates/` 里必须有对应实现，否则附近必须标注「尚未/规划」。
  - 反向验证：把旧句加回 README →
    `FAIL README 声称「插件可逐项禁用」但 crates/ 里找不到对应实现`
  - 第一版证据正则用 `disabled` 被 HTML 的 `option.disabled` 误匹配，已收紧为插件子系统

## [0.9.133] - 2026-12-16

### Fixed
- **两个门禁在失败时会打印 ok 行，并用未赋值的变量把 FAIL 信息顶掉**
  （`check-hints.sh`、`check-reachability.sh`）：
  ```bash
  [ "$fail" = "0" ] && item_count=$(awk ...)      # 失败时这行被短路
  echo "ok   用户提示一致性（${item_count} 类 × 3 端）"   # 仍展开 → set -u 报 unbound
  ```
  实测破坏 Web 的 `detectPromptHint` 后，输出只有
  `line 44: item_count: unbound variable` —— **看不到真正的 FAIL**。
  - 两处改成 `if [ "$fail" = "0" ]; then ... fi`
  - 实测失败时只输出 FAIL、退出码 1、无 unbound

- 顺带核对其余门禁：8 个 `[ "$fail" = "0" ] && echo "ok ..."` 都不展开变量，安全；
  `check-parity` / `check-dead-code` / `check-quickstart` 用 `if fail != 0 → exit 1`，也安全。

### Added
- 门禁：检测「条件赋值 + 下一行展开该变量」模式。
  反向验证：改回旧写法 → `FAIL 这些门禁在失败时会用未赋值的变量打印 ok 行：check-hints.sh:44`

## [0.9.132] - 2026-12-16

### Fixed
- **门禁脚本 `check-docs.sh` 有两个结构性 bug，导致 24 个门禁拦不住**（本轮最重要的发现）：
  1. **结尾没有 `exit $fail`** —— 第 457 行之后的门禁即使输出 `FAIL`，
     脚本退出码仍是 0。实测：把 README 的 spike 数改回 6，它报
     `FAIL README 说 6 个 spike` 但 `$?` 是 **0**。CI 与 ci.sh 都只看退出码，
     **此时后半段 24 个门禁全部形同虚设**。
  2. 第 457 行有一处 `exit 1` 在 24 个门禁**之前** —— 前面任一检查失败，
     后面一次都不会执行，诊断被截断。
  - 修复：结尾补 `exit "$fail"`；删掉那处提前 `exit 1`。
  - 验证：同时制造「测试数错 + spike 数错」→ 现在两条都报出且退出码 1。
- **ACP 握手没有超时**：`call_sync` 是**无界阻塞读**（子进程不回话就永远等），
  这正是 v0.9.131 那次 release 挂 85 分钟的根因。
  - 改为「读线程 + channel + `recv_timeout`」，加常量 `ACP_HANDSHAKE_TIMEOUT`（60s）
  - 新增单测：假脚本（只读 stdin 不回话）在 2 秒内按超时失败返回

### Added
- 审计新增 probe：**专门破坏末段门禁**，确认退出码确实非零
  （审计 17 → **18 项**）。

## [0.9.131] - 2026-12-16

### Fixed
- **workflow 全都没有超时保护**。v0.9.131 首次发布时，release 的「发布前校验」
  卡在**测试步骤 85 分钟**没有任何更新（正常 2–3 分钟）。
  - 两个 workflow 的 `timeout-minutes` 数都是 **0** —— 卡住的步骤会占住 runner
    直到 GitHub 默认的 6 小时，期间发布无限期挂起
  - `acp.rs` 的 `read_line` 是阻塞读、无超时（ACP 子进程不回话就一直等）
  - 处置：取消卡住的 run（确认无产物、无 release），给 **8 个 job 全部加超时**
    （release 20/50/40/15、ci 40/30/30/30），重打 tag 后发布成功
  - 新增门禁：每个 workflow job 必须有 `timeout-minutes`
    反向验证：删掉 `rust` job 那行 → `FAIL 这些 job 没有 timeout-minutes: ci.yml:rust`
  - 重打后同一套测试 2–3 分钟就过了 —— 上次是偶发挂起；
    **但「偶发」不等于「不用防」：没有超时，偶发一次就挂 6 小时**

- **性能基线的复测点停在 91 个版本前**。`performance-baseline.md` 被 README 引用、
  自称「所有数字都来自实测」，但复测记录停在 **v0.9.39**，而当前 v0.9.130。
  - **先验证数据本身**（不预设它过期）：daemon 空闲 0.0% / RSS 5 MB、
    TUI 0.1% / 4 MB、`list health` daemon 端中位 0.56ms —— **全部与基线一致**
  - 所以真问题不是数据，是**复测机制缺位**
  - 重新实测并把复测点推进到 v0.9.130；新增门禁：
    **复测版本与当前版本的 patch 差超过 60 就报错**
  - 反向验证：改回 v0.9.39 → `FAIL 性能基线复测点在 v0.9.39，当前 v0.9.130（差 91 个 patch）`

### Note（一个测量口径的坑）
先用 `chorus-cli list --health` 命令行测得中位 **4.4ms**，看起来比基线差 9 倍；
直接对 daemon 发请求才看清是 **0.56ms** —— 差值几乎全是 **CLI 进程启动开销**。
已在文档里补上口径提醒。

## [0.9.130] - 2026-12-15

### Fixed
- **一份被 README 引用的文档整份过期，从没人校验**。
  `docs/plan/status-snapshot.md`（「能力现状与限制的一页式总览」）日期停在 2026-12-11，
  指标表**五项全错**：
  | 项 | 文档 | 实际 |
  | --- | --- | --- |
  | 单元/集成测试 | 144 | **242** |
  | E2E 脚本 | 81 | **90** |
  | 提交数 | 661 | **1199** |
  | wasm 体积 | 249,257 | **250,584** |
  | 验证记录 | 277 条 | **264** 条 |

  - **根因**：`check-docs` 对这份文档的引用数是 **0**。它校验 README 与 e2e-coverage
    的数字，但**完全没管 status-snapshot**。文档一旦离开门禁视野，就只会单向变旧
  - 全部指标更新到当前值；新增门禁校验该文档的测试数 / E2E 数 / wasm 体积 / ADR 末位

### Note（写门禁又踩一坑）
`grep 'E2E 脚本 | **N**'` 把同行里 `` `ci.sh --e2e` `` 的 `2` 也提取出来了（得到「2 90」），
改为「取该行第一个加粗数字」才对。

## [0.9.129] - 2026-12-15

### Fixed
- **README 同一份里 90 与 81 并存**：
  ```
  README:37  ... **90 组 E2E** ...
  README:61  E2E 覆盖清单见 ...（81 个脚本，含运行方式与覆盖点）
  ```
  实际是 **90 个脚本 / 90 条矩阵**。
  - **为什么门禁没抓到**：`check-docs` 只抓 `**N 组 E2E**` 与矩阵条目两种写法，
    **抓不到「（N 个脚本）」这种括号写法** —— 所以 81 一直留在那里
  - README:61 的 81 → 90；新增门禁覆盖括号写法
  - 写门禁时踩了一坑：`grep -oE '覆盖矩阵[^）]{0,30}（[0-9]+ 个脚本'` 把链接
    `e2e-coverage.md` 里的 `2` 也提取出来（得到「2 90」），门禁误报；
    改为只取括号内紧贴「个脚本」的数字
  - 反向验证：改回 81 → `FAIL README 里「81 个脚本」与实际 E2E 数 90 不符`

### Verified
顺带核了「内置 8 适配器目录」：catalog 里确实是 8 个（claude-code / codex / claude-acp /
cursor-cli / opencode / gemini-cli / crush / goose），准确。

## [0.9.128] - 2026-12-15

### Fixed
- **README 说「6 个 spike」，实际 8 个**。`spikes/m0/s*/` 下有
  s1-gpui / s1b-slint / s2-pty / s3-wasm / s4-proto / s5-uniffi /
  s6-wasm-client / s7-wasm-web，而 `spikes/m0/README.md` 里还写着「**四项** spike」。
  两处数字都不符合现状。
  - README 改为「**8 个 spike**（`ci.sh --spikes` 运行其中 5 个）」
  - spike README 的「四项」改为「每个 spike」（不再固定数字）

### Verified（这一轮逐项核实了 README 的数字承诺）
| 承诺 | 实际 | 结论 |
| --- | --- | --- |
| 6 个 spike | 8 个目录 | ❌ 已修 |
| 4 组真实 claude 链路 | 覆盖矩阵恰好 4 条 | ✅ |
| 264 条验证记录 | 索引条目 264 = 各分节之和 | ✅ |
| 242 个测试 / 90 组 E2E | 已有门禁校验 | ✅ |

### Added
- 门禁：README 声称的 spike 数必须等于 `spikes/m0/s*/` 的实际目录数。
  反向验证：改回 6 → `FAIL README 说 6 个 spike，实际 spikes/m0/s*/ 有 8 个`

## [0.9.127] - 2026-12-15

### Fixed
- **`doctor` 说「10 项」而用户看到 12 行**。核实来源：
  - daemon 的 `doctor` 返回 **10 项**
    （`data_dir_writable/storage/config/audit_limit/disk_space/server/session_logs/plugins/plugin_trust/vault`）
  - 客户端（CLI）**再补 2 项**：`ipc_rtt`、`proto_match`
  - **所以「10 项」原本是对的**。第一反应把它改成 12 反而改错了 ——
    正解是**消除歧义**：三处文档改为「daemon 侧 10 项自检 + 客户端 2 项」

### Added
- 门禁：文档里 doctor 的项数必须与实际一致。
  - 实际数从 `doctor_report()` 里抽 `push("name"` 的**唯一名字**（含多行形式）
  - **不能数 `push(` 出现次数** —— 那是 12 次（成功/失败等分支各一次），
    会把分支数当成检查项数
  - 第一版门禁只打印比对结果、**没设 `fail=1`**，反向验证时「发现不一致却报 ok」；
    补上 fail 后才真正拦得住

## [0.9.126] - 2026-12-15

### Fixed
- **第二个 ACP 测试也裸用 expect 调上游 API**（`acp_session_id_recorded_at_creation`），
  pre-push 时随机红（`API error: 500 providers query failed`）——
  **同类问题第 4 次**（v0.9.86 / v0.9.98 / v0.9.123 各修一次）。
  给 `AcpSession::spawn` 的两个调用点都加上跳过保护。
  - 新增门禁（写了三版才生效）：逐行 grep 漏多行链式调用 → 文件级 `xargs` 踩
    `set -o pipefail`（无匹配时 xargs 返回非零，整条管道被判未命中）→ 改用显式 `for` 循环
  - 反向验证：造一个含裸 expect 的测试文件 →
    `FAIL 测试里 AcpSession::spawn 裸用 expect`

- **`clean-cache.sh` 没覆盖新的跨平台 target**。加了 iOS/wasm 构建后 target 涨到 8.7 GB：
  | 目录 | 大小 |
  | --- | --- |
  | debug | 3.1G |
  | aarch64-apple-darwin | 2.0G |
  | release | 1.8G |
  | **aarch64-apple-ios-sim** | **1.5G** |
  | wasm32 | 197M |
  | windows | 194M |

  而 `clean-cache.sh` 的 grep 结果里 **0 处**提到这些目录 —— 它只清 `target/debug/build`
  的历史哈希。细看 iOS 那 1540M：`build/` 占 **1254M**（历史哈希）、`incremental` 77M，
  全是可安全删除的中间缓存。
  - 增加 `target/*/debug/build` 与 `target/*/debug/incremental` 的清理（只留最新哈希）
  - 实测：**8960M → 7387M**，其中 iOS target **1540M → 695M**
- `ci.sh` 的 target 体积提醒阈值 **8 GB → 6 GB**：本地现在要跑 5 个平台 target，
  正常一轮就到 7 GB 上下，8 GB 提醒太晚。

### Added
- 门禁：`clean-cache.sh` 必须含 `target/*/debug/build`（覆盖跨平台目录）。
  反向验证：改掉该模式 → `FAIL clean-cache.sh 未覆盖跨平台 target 目录`

### Note
写这段清理时被 `audit-shell-vars` **第 3 次**抓到：
`echo "  将删除 $inc（…）"` 又是变量紧邻中文 → 运行时报 unbound variable。

## [0.9.125] - 2026-12-15

### Fixed
- **本地 `ci.sh` 又落后于 CI**。实测只跑 **7 步**：
  ```
  cargo fmt / clippy / test / docs facts / gate self-audit / Windows 交叉检查 / ok
  ```
  而 v0.9.118–124 期间 CI 陆续加了 **wasm 构建、uniffi 绑定生成、iOS 壳** 三项 ——
  **本地「全绿」依旧不含它们**。（和 v0.9.94「门禁藏在 --cross 后面」是同一个病。）
  - `ci.sh` 默认路径补三步，实测跑通：
    ```
    ==> WASM 构建        build-wasm OK (final=250584, limit 260000)
    ==> 移动端绑定生成    ok uniffi swift（3 个）/ kotlin（1 个）
    ==> iOS 薄壳          ios-shell-verify OK: 模拟器内的壳真实连上 daemon
    ```

### Added
- 门禁：`ci.sh` 必须包含 `crates/chorus-wasm/build.sh`、`chorus-uniffi-bindgen`、
  `ios-shell.sh` 三个 token。反向验证：改掉其一 →
  `FAIL scripts/ci.sh 缺少交付产物步骤: chorus-uniffi-bindgen`

### Changed
- 统一 iOS 步骤的失败策略：`--e2e` 分支里是「失败则提示跳过」，新加的那步却是 `exit 1`。
  改为一致 —— iOS 依赖模拟器/SDK，缺了不该判失败；真正的可用性由 CI 的 macOS runner 兜底。

## [0.9.124] - 2026-12-15

### Fixed
- **Windows 和 macOS 的 CI 各自卡在不同地方**（前面几版修完后失败点都变了）：
  | 平台 | 之前 | 现在 | 处置 |
  | --- | --- | --- | --- |
  | Windows | clippy（cfg / dead_code） | **上手命令可跑性** | 该检查测 Unix socket 链路，Windows 上 daemon 本就未实现（ADR 0020）→ 加平台 SKIP |
  | macOS | 上手命令（缺 timeout） | **iOS 薄壳步骤** | `ios-shell.sh` 用 `aarch64-apple-ios-sim` 构建，CI 没装该 target → 脚本内幂等 `rustup target add`，装不上则 SKIP |

- **CI 现在 9/9 全绿**，三平台首次同时通过：
  ```
  rust (ubuntu-latest): success    rust (macos-latest): success
  rust (windows-latest): success   docs hygiene: success
  cross-check ×3: success          spikes ×2: success
  ```

### Note
这几轮连续修的三个问题（cfg 缺保护 / cfg 桩 dead_code / 缺 GNU timeout），
共同点都是 **本地环境比 CI 环境更"齐全"** ——
本机装了 coreutils、装了时间戳工具、装了 iOS target，CI 上都没有。
**"本地全绿"只对本地环境成立。**

## [0.9.123] - 2026-12-15

### Fixed
- **macOS CI 失败：runner 上没有 `timeout` 命令**。日志铁证：
  ```
  FAIL 空状态提示不清晰：check-quickstart.sh: line 105: timeout: command not found
  ```
  **GitHub 的 `macos-latest` runner 不装 GNU coreutils，没有 `timeout`。**
  而本机 `/usr/bin/timeout` 存在（额外装的），所以本地 100% 通过 ——
  这类差异**只在 CI 上暴露**。
  - 新增 `scripts/lib-timeout.sh` 提供 `run_with_timeout`：
    有 `timeout` 就用；没有则退化为后台 + 轮询，超时返回 124
  - **10 个依赖它的脚本**全部接入

### Added
- 门禁：脚本不得直接调用 `timeout N`，必须走 `run_with_timeout`。
  反向验证：往 `check-docs.sh` 塞一行 `timeout 5 true` →
  `FAIL check-docs.sh 直接调用 GNU timeout（macOS runner 没有该命令）`

### Note
这轮和 v0.9.120 的 cfg 问题、v0.9.122 的 dead_code 问题属于同一类：
**本地环境比 CI 环境更"齐全"，于是本地全绿而 CI 红。**
本机装了 coreutils、装了时间戳工具、装了 binaryen —— CI 上都没有。

## [0.9.122] - 2026-12-15

### Fixed
- **上版的 Windows 修复不完整**。v0.9.121 给 `socket_alive` 补了 cfg 后推上去，
  Windows clippy **仍然红**：
  ```
  error: function `find_running_daemons` is never used
  error: function `socket_alive` is never used
  ```
  根因：新加的 `#[cfg(not(unix))]` 桩版本，在那个分支下**调用方整个被 cfg 排除**，
  桩函数没有任何调用点 → `clippy -D warnings` 报 dead_code。
  **本地是 macOS，根本看不到这个分支。**
  - 给三处 `not(unix)` 桩加 `#[allow(dead_code)]`
  - 顺带查出**第三处既有遗漏**：`autospawn_daemon` 的桩也缺

### Added
- `check-cfg-gates.sh` 第二条检查：`#[cfg(not(...))]` 的**非 pub 桩函数**
  必须带 `allow(dead_code)`。写时连踩四轮误报并逐一收紧：
  1. `pub fn` 不会 dead_code → 只查非 pub
  2. `examples/` 不参与该检查 → 排除
  3. `main()` 不报 dead_code → 排除
  4. 整体被 cfg 排除的模块（Windows 上的 `mod server`）→ 跳过
  - 反向验证：去掉桩的 allow → `FAIL ... 缺 allow(dead_code)`

## [0.9.121] - 2026-12-15

### Fixed
- **CI 在 Windows 上红了：unix-only API 少了 cfg 保护**。
  ```
  error[E0433]: cannot find `unix` in `os`
    --> crates/chorus-desktop/src/app.rs:5224
  5224 |     std::os::unix::net::UnixStream::connect(socket).is_ok()
  ```
  v0.9.113 加 `daemon_candidate_paths` 时给那个函数加了 `#[cfg(unix)]`，
  但**紧邻的 `socket_alive` 忘了加**。macOS 上编译正常，Windows 上直接失败。
  - 补 `#[cfg(unix)]` + `#[cfg(not(unix))]` 恒 false 的版本

### Added
- **门禁 `check-cfg-gates.sh`**（审计 16 → **17 项**）：扫描所有
  `std::os::unix` / `std::os::windows` 用法，检查是否有 cfg 保护。
  能识别「模块级 cfg」（`#[cfg(windows)] mod win_job;`）与
  「函数级 cfg」（`#[cfg(unix)] pub fn connect_unix`）。

- iOS 壳的**跳过逻辑**：原来只查 `uname`，缺 Xcode 或无模拟器运行时都算失败；
  改为明确 `SKIP`，避免把环境缺失当成产品回归。

### Note（写这个检查时踩的三个坑，都是误报）
1. 只往上看紧邻行 → `#[cfg]` 与 `use` 隔了 3 行就漏判
2. 遇到 `fn` 就停 → `connect_unix` 的 cfg 标在函数头、`use` 在函数体内，漏判
3. **不设 fn 边界 → 把上一个函数的 cfg 当成本函数的保护**，
   **反向验证时不报错**才发现 —— 这是最危险的一种：检查器假绿

## [0.9.120] - 2026-12-15

### Fixed
- **iOS 壳的承诺从未在 CI 里验证过**。README 写着 iOS 壳「**可构建、可安装**」、
  「`./scripts/ios-shell.sh verify` **可复现**」，但 CI 里 0 处提及它。
  - 实测该脚本：**44 秒，完全可用**
    ```
    ==> 4/4 打包 .app
    ios-launch-ok: 已装入并启动
    ios-shell-connected-ok: ios-e2e state=running results=1
    ios-shell-verify OK: 模拟器内的壳真实连上 daemon 并取到会话
    ```
  - 接入前先补**跳过逻辑**：原来只检查 `uname` 是 Darwin，缺 Xcode 或
    无 iOS 模拟器运行时都算失败。改为明确 `SKIP`（退出 0），
    避免把环境缺失当成产品回归
  - 接入 `ci.yml` 的 rust job（`runner.os == 'macOS'` 才跑）

### Verified（README 承诺的交付产物，现在逐个有 CI 步骤）
| 承诺 | CI 验证 |
| --- | --- |
| wasm 包可构建 | ✅ v0.9.118 |
| uniffi Swift / Kotlin 绑定 | ✅ v0.9.119 |
| iOS 壳可构建可安装 | ✅ 本版 |
| 真实 agent 完整链路 | ⚠️ 故意不接（消耗模型额度） |

## [0.9.119] - 2026-12-15

### Fixed
- **移动端绑定从不在 CI 里验证**。`cargo test --workspace` 覆盖了全部 crate 的
  编译与单测，但**交付产物**另说：
  | 产物 | CI 是否验证 |
  | --- | --- |
  | wasm 包 | v0.9.118 刚接入 |
  | **uniffi Swift / Kotlin 绑定** | **从未验证**（0 处提及 bindgen） |

  而 README 明确承诺「Swift 与 Kotlin 绑定均可生成」—— **这条承诺没有任何自动化支撑**。
  - `ci.yml` 的 docs job 新增「移动端绑定生成（Swift + Kotlin）」：
    构建 `chorus-mobile-core` → 找到 dylib → 两种语言各生成一次 → 断言产物非空
  - 本地模拟同一段脚本：**swift 3 个文件（.swift/.h/.modulemap）、
    kotlin 1 个 1878 行的 .kt**

### Note
和 v0.9.118 的 wasm 是同一类问题：**只测「能编译」，不测「产物能产出来」**。
README 里承诺的每一样交付物，都该有一条 CI 步骤真的把它产出来一次。

## [0.9.118] - 2026-12-15

### Fixed
- **CI 从不构建 wasm target** —— 这就是上一个缺陷（v0.9.101–v0.9.117 期间
  `chorus-wasm` 引用了不存在的依赖）能存活 16 个版本的根因。
  - `ci.yml` 的 docs job 新增 **WASM 构建步骤**
  - apt 安装加 `binaryen` —— 否则 CI 上没有 `wasm-opt`，未优化的 304 KB
    会直接超过 260 KB 阈值
  - `check-docs.sh` 新增 **wasm 产物新鲜度检查**：产物比源码旧就报错，
    否则体积门禁验的是一个过期文件
  - 反向验证：把产物时间改旧 → `FAIL wasm 产物比源码旧（体积门禁验的是过期文件）`

### Verified
| 项 | 状态 |
| --- | --- |
| CI 里的 wasm32 构建 | **原来 0 处**，现已接入 |
| `crates/chorus-wasm/build.sh` | 存在且可用：`raw=304553 final=250584`（阈值 260000） |
| 3 个 E2E 依赖它 | `e2e-wasm-policy` / `e2e-wasm-client` / `e2e-cross-shell-reconnect` |
| 提交里的 wasm 产物 | 12-14 的旧构建，源码此后一直在变 |

## [0.9.117] - 2026-12-15

### Fixed
- **WASM 目标一直是编译不过的，没人发现**。
  ```
  $ cargo build -p chorus-wasm --target wasm32-unknown-unknown
  error[E0433]: cannot find module or crate `chorus_core` in this scope
      --> crates/chorus-wasm/src/lib.rs:1011
  ```
  v0.9.101 统一字节格式化时，在 wasm 里写了 `chorus_core::report::human_bytes`，
  但 `chorus-wasm` 没有这个依赖。**默认 `cargo build` 不构建 wasm32 目标，
  所以本地和 CI 都一直没报** —— 只在真的按 WASM 目标构建时才炸。
  - 直接加依赖不可行：`chorus-core` → `chorus-host` → `serial2`，**serial2 不能编译到 wasm**
  - 修复：把**纯格式化函数**（`human_bytes` / `age_label`）从 `chorus-core::report`
    移到 `chorus-proto`（依赖只有 serde/ciborium，wasm 已经在用它），5 处调用同步更新

### Verified（本轮健壮性核查，三项均健康）
| 检查项 | 结果 |
| --- | --- |
| 协议畸形请求（未知命令 / 空对象 / `cmd: null`） | 全部返回明确错误，无 panic |
| **50 并发 × 3 轮 = 150 次** | 150/150 成功，fd 数稳定 8（无泄漏） |
| 强杀 daemon 后 resume | 能看到崩溃前的输出 |

### Note
迁移时自己踩了一坑：清理 core 里的旧测试时误删 3 个与「多生态成果识别」相关的测试，
靠 `git show HEAD:文件 | comm` 对比才发现并恢复。

## [0.9.116] - 2026-12-15

### Fixed
- **`share --ttl` 的两个问题**：
  1. **`--ttl abc` 不报错**，照常生成链接 —— 静默回落到默认 24 小时，
     用户会以为设成了自己写的值
  2. **`--ttl 1h` 不能用**：这里用 `parse::<u64>()` 只认纯数字，
     而 `audit --since 1h` 用 `parse_time_ms` 支持单位 ——
     **同一个 CLI 里两套时间写法**
  - 新增 `parse_duration_seconds()`（相对时长：秒 / s / m / h / d，`checked_mul` 防溢出），
    与 `parse_time_ms()`（绝对时间戳）语义分开但**单位写法统一**
  - `--ttl` 解析失败改为**报错**而不是回落默认值

  | 输入 | 结果 |
  | --- | --- |
  | `3600` / `1h` / `2h` / `30m` / `1d` | 正常生成 |
  | `abc` / `1y` / 空值 | `无法解析 --ttl ...（支持纯秒数或 30s/5m/2h/1d）` |

### Verified
顺带测了 `prune --keep` 的边界（0 / -1 / 超大），都安全降级、无崩溃。

### Test
测试数 241 → **242**。

## [0.9.115] - 2026-12-15

### Fixed
- **`resize` 接受 0×0，会话卡在零尺寸终端上**。
  ```
  $ chorus-cli resize <id> 0 0     → ok
  $ chorus-cli snapshot <id>       → "cols": 0
  ```
  0×0 被照收，后续渲染行为不可预期。
- 同处的**静默截断**：`as u16` —— 传 65536 会变成 0。
- 修复：daemon 侧校验 `1..=65535`，越界直接报错并回显收到的值：
  ```
  0x0         → resize 尺寸必须在 1..=65535 之间（收到 rows=0 cols=0）
  65535x65535 → ok
  ```

### Verified
顺带核对了 `EventRecord` 的长度字段：`payload.len() as u32` 前有 `MAX_FRAME_LEN` 校验，
安全，无需改动。协议层与 UI 的取模运算（`% 2` / `% 3`）也都检查过，无问题。

## [0.9.114] - 2026-12-15

### Fixed
- **配对码有模偏差：0–5 比 6–9 更容易出现**。
  ```rust
  Ok(buf.iter().map(|b| char::from(b'0' + (b % 10))).collect())
  ```
  **256 不是 10 的倍数**，实测分布：
  ```
  0-5 : 26/256 = 10.156%
  6-9 : 25/256 =  9.766%
  ```
  这是 **6 位设备配对码**（`random_digits(6)`），取值空间被系统性削弱约 4%。
  - 改用**拒绝采样**（只接受 `< 250` 的字节，250 = 10×25，余数均匀）
  - 补两个测试：6 万样本下每位偏离期望不超过 15%；长度与字符集正确

### Added
- `chorus-client`（798 行、**此前零测试**）补 6 个协议测试：
  `read_line` 跨 read 分片拼接、空行、超长行拒绝（8 MiB 上限）、
  `ensure_ok` 只认 `ok: true`、缺字段不得当成功。

### Test
测试数 233 → **241**。

## [0.9.113] - 2026-12-15

### Fixed
- **CLI 的 `--ttl` 遇到大数值会 panic**。`parse_time_ms` 用
  `amount * 24 * 60 * 60 * 1000` 直接做 u64 乘法 ——
  用户输入 `--ttl 999999999999999999d` 时，debug 构建下 **panic 把 CLI 打崩**，
  release 下静默回绕成荒谬的过去时间。
  - 改用 `checked_mul`，超出范围视为无效输入（CLI 正常报参数错误）
  - 真实 CLI 实测：极大 TTL 现在输出 `pair-init 需要 --peer <pubkey>`，不再 panic

### Test
- `crates/chorus-cli` 此前**一个测试都没有**（`grep -c '#[test]'` = 0）。
  给 `parse_time_ms` 补 4 个测试后**立刻炸出**上述缺陷。测试数 229 → **233**。

### Note（写测试也踩了一次）
最初用 `now_unix() * 1000` 做基准，但 `now_unix()` 只有秒精度、
`parse_time_ms` 内部用毫秒，差了 12~169ms 导致假失败。
容差放宽到 2 秒才稳定 —— **测试写错也会报「产品有 bug」**。

## [0.9.112] - 2026-12-15

### Added
- **覆盖「双击 `.app` 后怎么找到 daemon」这条关键路径**。
  `autospawn_daemon` 的候选路径逻辑原来内联在函数里，**只能靠真的启动 GUI 才能验证** ——
  而无窗口会话的环境里 GPUI 跑不起来，等于没有自动验证。
  - 抽成纯函数 `daemon_candidate_paths()`，补 4 个断言：

    | 场景 | 断言 |
    | --- | --- |
    | 打包后的 `.app` | daemon 与 desktop 同目录时排在**第一顺位** |
    | 另一种布局 | 也覆盖 `../MacOS/chorus-daemon` |
    | 开发场景 | 同时覆盖 `target/debug` 与 `target/release` |
    | 取不到 cwd | 不 panic，至少保留 bundle 内两个候选 |
  - 测试数 225 → **229**

### Note
这版没有修 bug（逻辑本身是对的），价值在**把不可验证的东西变成可验证的**：
原来是「只能人工双击试一次」，现在是每次 CI 都会跑的 4 个断言。

## [0.9.111] - 2026-12-15

### Fixed
- **包内「先读我」把用户指向不存在的 ADR**。下载 Windows 包解压，第一眼看到的是
  `先读我-WINDOWS-NOT-READY.txt`，其中写：
  1. 「Windows 需 Job Object，**见 ADR-0021**」—— 与 README 同一个错误
     （Job Object 在 **0020**，0021 讲的是 PTY 选型）
  2. 「详见 **docs/adr/0021**」—— 但**包里只有 ADR 0001**，用户按提示找不到

  - Windows 说明改为 `ADR 0020`，并去掉指向包内不存在路径的表述
  - Linux 说明同样把 `docs/adr/0013` 改成不依赖包内路径的写法

### Added
- `check-adr-refs.sh` **补扫 `docs/*.txt`** —— 原来只扫 `*.md`，
  而平台说明恰好都是 `.txt`。补上后立刻报出
  `「Job Object」应指向 ADR 0020，实际写的是 0021`
  反向验证：改回 0021 → 被精确拦下

## [0.9.110] - 2026-12-15

### Fixed
- **上版补全了一级链接，二级引用仍然漏**。v0.9.109 已让 README 直接链接的
  14 个文件全部进包，但 `docs/plan/status-snapshot.md` 内部引用的
  `functional-walkthrough-2026-12-11.md` 依然缺 —— **只走了一步**。
  - 实测：从 README 出发**递归可达 15 个文件**，而清单只有 13 个
  - 修复：新增 `scripts/pack-docs.sh` 计算**传递闭包**（顺着链接一直走直到没有新的），
    `release.yml` 与 `verify-artifact.sh` 共用它
  - 验证：v0.9.109 已发布包 → `FAIL 这些文档在包内缺失: docs/plan/functional-walkthrough-2026-12-11.md`；
    按闭包模拟打包 → 全部可打开（21 文件 / 18 MB）

### Fixed（被自己的门禁抓到的两处）
1. `check-worktree-safety.sh` 把 `audit-gates.sh` 里**故意写的** probe 字符串
   误判成真在跑 `git checkout` —— 加了排除规则
2. README 的 `chorus-ui-kit 占位 crate` 标注**又丢了**（v0.9.103 加过，
   后来被 `git checkout` 冲掉）—— 门禁如实报了 `FAIL`

### Note
「手写清单」的教训出现了第三层：**清单 → 一级链接 → 传递闭包**。
每修一层都会发现「还有更深一层」。**从源头推导要推到底**。

## [0.9.109] - 2026-12-15

### Fixed
- **上一版只补了 5 份文档，包内仍有 8 个 404**。把 README 里所有相对链接逐个比对包内容：
  ```
  CONTRIBUTING.md  SECURITY.md  TRADEMARKS.md
  docs/adr/0001-naming-and-positioning.md
  docs/assets/desktop-shell.png  docs/assets/web-shell.png   ← 产品截图
  docs/plan/status-snapshot.md   docs/plan/verification-log.md
  ```
  - **根因是「硬编码清单会长歪」**：上一版我挑了 5 份「觉得重要的」，而 README 实际引用 13 个
  - 修复两侧都改成**从 README 推导**而不是手写清单：
    1. `release.yml` 按完整清单逐个复制（缺文件时打印警告）
    2. `verify-artifact.sh` 改为**遍历 README 里每一个相对链接**逐个验证
  - 验证：v0.9.108 已发布的包 → 列出 8 个缺失、体检未通过；
    按新逻辑模拟打包 → 全部可打开、体检通过（19 MB）

### Note
同一个教训已经出现三次（v0.9.108 补 5 份、本轮发现还有 8 个、以及此前多轮「修一处漏一处」）：
**手写清单 vs 从源头推导**。后者不会漏。

## [0.9.108] - 2026-12-15

### Fixed
- **包里没有 `docs/` 目录，而 README 里 10 个链接点开全是 404**。
  下载 v0.9.107 的包解压只有：
  ```
  CHANGELOG.md  LICENSE-APACHE  LICENSE-MIT  README.md
  chorus-cli    chorus-daemon  chorus-tui
  ```
  但包内 README 链接到 `docs/getting-started.md`（上手文档）、
  `docs/plan/chorus-solution.md`、`docs/assets/*.png` 等 —— **点开直接 404**。
  - `release.yml` 打包时带上用户真要看的几份：上手文档、架构方案、性能基线、
    E2E 矩阵、验证日志索引
  - `verify-artifact.sh` 新增检查：README 链接到的关键文档必须在包内
  - 验证（两侧都做）：v0.9.107 旧包 → `FAIL 缺 docs/getting-started.md` ×2；
    按新逻辑模拟打包 → 体检通过

### Note
`audit-shell-vars.sh` 又抓到一次「变量紧邻中文」（第 3 次在生产中生效）——
新写的 `echo "FAIL 缺 $doc（…"` 实际运行会 `unbound variable`。

## [0.9.107] - 2026-12-15

### Added
- **门禁：验证脚本不得丢弃未提交改动**（`scripts/check-worktree-safety.sh`，接入 `check-docs`）。
  静态扫描所有 `scripts/*.sh`，出现 `git checkout --` / `git restore` / `git reset --hard`
  就报错。审计 15 → **16 项**。
  - 这是把 v0.9.106 的根因（probe 用 `git checkout --` 恢复，三轮修正因此丢失）
    变成机器可查的规则，而不是只靠记性

### Verified
| 检查 | 结果 |
| --- | --- |
| 跑完全套检查后仓库是否干净 | ✓ 干净（无残留文件） |
| **有未提交改动时跑全套检查** | ✓ 改动保留 |

### Note（写这个检查时踩的两个坑）
1. 第一版把「跑一遍审计看改动还在不在」写成审计脚本内部的第 7 项自检 ——
   **审计调用自己 → 无限递归**，跑了约两分钟才被发现并终止。改为独立脚本做静态检查
2. probe 的恢复命令用了 `head -n -3`（GNU 语法），**macOS 的 BSD head 不支持负数**，
   把 `check-claims.sh` 改坏、还留下 `.tmp` 残留。改为「造一个临时脚本」而不是改真实文件

## [0.9.106] - 2026-12-15

### Fixed
- **门禁审计会冲掉未提交的修改——三轮修正都是这样丢的**。
  `audit-gates.sh` 的 probe 用 `git checkout -- <文件>` 恢复被破坏的文件，
  而 `git checkout` 会**丢掉所有未提交的修改**，包括正要提交的那份。
  更糟的是它发生在 commit 之前，于是**提交进去的就是被还原后的旧内容**。
  - 实测复现：改好 README（含 `ADR 0020`）→ 跑一次 `audit-gates.sh`
    → **README 变回 `ADR 0021`**
  - 影响 3 个 probe：`check-claims-readme`、`check-quickstart`、`check-adr`
  - 修复：全部改为 `cp` 备份 + `mv` 恢复，不触碰 git 状态
  - 验证：README 修正后跑 audit **仍保持 0020**；审计 15/15、无残留备份；
    提交后用 `git show HEAD:README.md` 复核确认这次真的进去了

- 补上 v0.9.104/105 三轮都没提交成功的 README 修正（`ADR 0021` → `ADR 0020`）。

### Note
这是本轮最有价值的发现：**整整三轮的「修正」都被自己的工具吃掉了**，
而每次我都以为是别的环节吞的。

## [0.9.105] - 2026-12-15

### Fixed
- **上轮的 ADR 修正其实没进入提交**。v0.9.104 改了 README 的
  `Job Object 见 ADR 0021` → `0020`，但 `git show HEAD:README.md` 显示提交里**仍是 0021**
  —— 后续的 `git checkout` 把工作区改回去了。本轮补上。
  **教训：修完要用 `git show HEAD:<文件>` 复核，不能只看当前工作区。**
- **同一条错误还存在于代码里**，而且用户会直接看到：
  ```rust
  // crates/chorus-daemon/src/main.rs（Windows 上运行 daemon 时打印）
  eprintln!("chorus-daemon: 当前平台尚未实现（Windows 需 Job Object，见 ADR-0021）");
  ```

### Added
- `scripts/check-adr-refs.sh`：把「编号对但内容错」这类问题变成可自动化的。两层判据：
  1. 从引用处提取主题词，比对目标 ADR 是否出现
  2. **对高风险术语做精确核对**（`Job Object`→0020、`凭据同步`→0015、`插件签名`→0008 …）
  - **第 1 层单独不够用**：把 README 改回错误的 0021 后检查器仍报 ok ——
    因为 ADR 0021 正文里（「与本 ADR 的 PTY 选型无关」那句）也出现了「进程树回收」，
    主题词比对误通过。加第 2 层后反向验证才真正拦住
  - 接入 `check-docs`；补 `audit-gates` 的 probe（审计 14 → **15 项**）

## [0.9.104] - 2026-12-15

### Fixed
- **README 引用了错误的 ADR 编号**。Windows 限制写「需要 Job Object，见 **ADR 0021**」，
  而 Job Object 实际在 **ADR 0020**（标题就叫「进程树回收语义：进程组 / Job Object」）。
  ADR 0021 讲的是 PTY 依赖 vendor vs 替换，与 Job Object 无关。
- **ADR 0021 是一个悬空了一年多的决策**。它标 `Proposed`、正文写「M1 前二选一」，
  而项目早已过 M1。核实实现：`chorus-host` 仍是 `portable-pty.workspace = true` ——
  **A（vendor）和 B（切换到 pty-process）都没做**，实际走的是第三种状态：沿用原依赖。
  - 状态改为 `Accepted（部分落地）`，补「当前实施状态」一节，
    如实写明「A/B 都还没执行，是权衡而非遗忘」以及真正的触发条件

### Added
- `check-adr` 第 3 项：**状态仍是 `Proposed` 的 ADR 必须写明「当前实施状态」或「复核」记录**。
  反向验证：把 0021 改回 Proposed 并清掉复核词 →
  `FAIL 0021-pty-dependency-strategy.md 状态仍是 Proposed 但没有复核记录`

### Note
README 里「编号存在但内容不符」这类错误**无法自动检测**（编号本身是有效的），
只能靠人工核对 —— 本轮就是这样发现的。

## [0.9.103] - 2026-12-15

### Fixed
- **两个空 crate 被当成已实现**。
  1. `crates/chorus-web/src/lib.rs` 注释写「当前为骨架，接口将在 M1 落地」——
     那是 M1 之前的状态，**真实 Web 壳早已在 `crates/chorus-daemon/web/index.html`
     完整实现**（1237 行，HTTP 200 / 54 KB / 本地 1 ms）。注释会让人以为 Web 端还没做
  2. README 目录树把 `chorus-ui-kit` / `chorus-web` 与完整可用的桌面壳并列，
     **看不出其中两个是空的**（`chorus-ui-kit` 6 行、0 个 pub API、零依赖零引用）

### Added
- 门禁：**空 crate（<12 行且 0 个 pub API）必须在 README 里逐条标注「占位 crate」**。
  - 这个门禁自己踩了一个坑：最初写成「全 README grep 占位标注」，
    因为 `chorus-web` 那行已标注过，导致**所有空 crate 都被放行** ——
    反向验证时才发现。改为检查「这个 crate 自己那一行」
  - 反向验证：去掉 ui-kit 的标注 → `FAIL 这些空 crate 未在 README 标注为占位: chorus-ui-kit`

### Verified
Web 壳本身健康：check-parity 要求的 9 项 Web 能力逐个 grep 全部存在；
`worktree-merge` 的点击处理确实绑定；token 不匹配时有明确文案。

## [0.9.102] - 2026-12-15

### Changed
- **`age_label`（相对时间）移入 core，两端共享**。它此前在 desktop 与 tui
  各有一份**逐字相同**的实现 —— 眼下没分叉，但和 v0.9.101 的字节格式化是同一类风险：
  只要未来某次只改一边，两端就会显示不同的「多久以前」。
  - 结果：**0 处本地实现、10 处调用**
  - 单测锁定行为：`0 → 空串`、未来时间 → `now`、3 分钟前 → `3m`、2 小时前 → `2h`、2 天前 → `2d`

### Verified
顺带核对 `format_ts_ms`（desktop 本地实现）：core 的 `format_timestamp` 输出
`YYYY-MM-DD HH:MM:SS UTC`，desktop 输出 `MM-DD HH:MM` ——
**用途不同（完整时间戳 vs 表格紧凑列）**，是合理差异，不做合并。

### Test
测试数 224 → **225**。

## [0.9.101] - 2026-12-15

### Fixed
- **字节格式化三处各一份，单位和上限都不一样**：
  | 位置 | 单位 | 上限 |
  | --- | --- | --- |
  | desktop `human_bytes` | `KB/MB/GB`（十进制名） | GB |
  | tui `human_bytes` | `KiB/MiB` | **只到 MiB** |
  | wasm 内联闭包 | `KiB/MiB` | **只到 MiB** |

  **实际影响**：TUI/WASM 下 20 GB 显示成 **`20480.0 MiB`**（数字没法读）；
  同一个字节数在桌面端显示 `GB`、在 TUI 显示 `MiB` —— 跨端不一致。
  - 修复：新增 `chorus_core::report::human_bytes`（二进制单位，覆盖 B/KiB/MiB/GiB/TiB），
    三处本地实现全部删除；顺带统一 daemon `doctor` 里的 `free={} MiB`
  - 结果：**0 处本地实现、8 处调用**

### Test
- 单测锁定六个量级：512 B / 1.5 KiB / 2.0 MiB / 5.0 GiB / 3.0 TiB / **20.0 GiB**
  （最后这个正是此前显示成 `20480.0 MiB` 的）。测试数 223 → **224**。

### Note
顺带发现 `age_label` 在 desktop 与 tui 各有一份逐字相同的实现 ——
目前没分叉，但存在同样的风险。

## [0.9.100] - 2026-12-15

### Fixed
- **同一个会话状态在不同端显示矛盾**。状态文案 `已退出（code=` 在 **6 处**各自拼装：
  | 位置 | 有 interrupted 分支？ |
  | --- | --- |
  | desktop / cli（2 处）/ tui | ✅ |
  | **daemon（2 处）** | ❌ **漏了** |

  后果：`daemon` 重启后待恢复的会话，**导出报告里写成「运行中」**，
  而桌面/TUI 状态栏写「可恢复（daemon 重启过）」—— 用户看到两个互相矛盾的状态。
  - 修复：新增 `chorus_core::report::session_state_label(exit_code, interrupted)`，
    `SessionSnapshot` 补上 `interrupted` 字段，6 处全部改为调用
  - 验证：0 处残留拼装、7 处调用；daemon 重启后的会话现在导出为「可恢复」

### Verified
顺带核对 `results_count`：6 个 crate 都出现，但**只有 daemon 计算、其余都是读取** ——
v0.9.99 收敛后它们全部自动受益，无需改动。

### Note
这轮的做法直接来自上轮的教训：**不等到第三次撞见，而是主动列出「同一个量的所有计算点」比对。**

## [0.9.99] - 2026-12-15

### Fixed
- **侧栏成果徽章的数字一直偏小**（第三处同源缺陷）。`results_count` 用
  `manager.snapshot(id, 8 * 1024)` + 40 行终端还原计算 —— 实测 200 条成果的会话，
  徽章只显示 **40**。这正是「徽章数字」与「导出条数」长期对不上的原因。
- **修复方式不是再抄一遍，而是收敛**：新增
  `chorus_core::report::results_from_tail(tail)`，导出 / 搜索 / 徽章三处统一调用。
  **同一个缺陷发作三次的根本原因是三处各实现了一遍**；收敛后「改对一处」等于「三处都对」。
  - 验证（200 条成果的会话）：**徽章 200 = 导出 200 = 原始日志 200**

### Changed
- `e2e-worktree` 的 ACP 段依赖上游模型可用性，抖动时会红。新增 `CHORUS_SKIP_ACP=1` 开关；
  **跳过时不声称验证过 ACP**（成功文案按是否跳过分别输出）。冒烟脚本默认跳过 ACP。

### Verified
逐个核查全部 12 处 `Emulator::new(40`：另 9 处确认是**纯显示用途**
（渲染预览、命令卡计数），保留不动。

## [0.9.98] - 2026-12-15

### Fixed
- **搜索也只扫 40 行屏幕**。造 2000 行含关键词的输出，搜索只报 **39 处命中**。
  根因与 v0.9.97 的成果丢失**完全同源**：
  ```rust
  let mut emulator = Emulator::new(40, 200);   // 只有 40 行
  for line in emulator.screen_text().lines()   // 只扫屏幕残留
  ```
  **把「显示用的屏幕还原」拿来当「检索的数据源」，长会话的搜索形同虚设。**
  - 修复：搜索直接扫原始文本（`\r\n` 归一化后按行）
  - 实测：**39 → 200 处**（全部命中）
- **搜不到已退出的会话**。搜索用 `manager.list()` 只返回活跃会话 ——
  会话一跑完就搜不到了（实测「扫描 0 个会话」），
  而「跨会话搜索历史输出」正是该功能的主要用途。
  - 改为扫描磁盘 `.meta.json`（与 `list --all` 一致）

### Note
同一个病根（用 40 行终端仿真当数据源）连续两轮在两处发作：
成果导出（v0.9.97）、搜索（本版）。

## [0.9.97] - 2026-12-15

### Fixed
- **长会话的成果会随滚动永久消失**。成果提取走的是「终端屏幕还原」：
  ```rust
  let mut emulator = Emulator::new(40, 160);   // 只有 40 行
  emulator.feed(tail);
  parse_blocks(&emulator.screen_text())        // 只看到最后 40 行
  ```
  而 tail 里明明有全部 200 条 `test result: ok`（801 行）。
  **对「强成果展示」是硬伤** —— 会话跑得越久，能看到的成果越少。
  - 修复：**双路解析** —— 屏幕还原（负责被光标序列打散的排版）
    + 原始文本（补回滚出屏幕的部分），按 `title+detail` 去重合并
  - 实测：**10 条 → 60 条**
- **会话退出后完全无法导出成果**。`export-results` 用 `client.list()` 只拿到活跃会话，
  实测报「没有该会话」，而该会话明明在 `list --all` 里。
  改用 `list_all()`。

### Note（过程中纠正了两次自己的误判）
1. 先用 `title` 去重，把 200 条同名成果并成 10 条 —— 应改为 `title+detail`
2. 我先改的是 daemon 的 `results` 分支，但 **CLI 的 `export-results` 是本地解析**，
   根本不走那条路；改对了地方才生效

### Verified
这一轮先测了性能，结论是**不需要优化**：
冷启动 26ms、带 50 个历史会话启动 46ms、1.3MB 会话 snapshot 40ms、100 会话 list 21ms。

## [0.9.96] - 2026-12-15

### Added
- **发布前冒烟（端到端）**。`release.yml` 的 `verify` job 此前只有
  「单测 + 门禁 + 两项自审计」，**一个 E2E 都没有** —— 单测全绿、门禁全绿，
  但跨壳协同坏了、启动参数失效了，包照样会发出去。
  - 新增 `scripts/smoke-release.sh`，挑三个最快且覆盖「用户拿到包会立刻走到」的链路：

    | 链路 | 覆盖 | 耗时 |
    | --- | --- | --- |
    | `e2e-daemon-flags` | 每个启动参数必须能观测到真实差异 | 15s |
    | `e2e-cross-shell-health` | CLI / TUI / Web 三端都能连上 | 62s |
    | `e2e-worktree` | worktree 合并闭环（含冲突回滚） | 106s |

  - 接入 release 的 `verify` job；反向验证：把某个 E2E 改成 `exit 1` → 冒烟红

### Fixed
- **`e2e-worktree` 的 ACP 段在 API 抖动时会随机失败**（`-32603 Couldn't confirm model`）。
  改为创建失败时整段跳过（与 v0.9.86 修的同类问题一致），
  并把 `acp-resume-ok` 的成功打印收进 `if` 内（否则跳过时仍会打印成功）。

### Note
冒烟脚本第一次运行就抓到两个真问题（二进制过旧、ACP 抖动未处理）——
这恰好说明了它要防的是什么。

## [0.9.95] - 2026-12-15

### Fixed
- **E2E 覆盖矩阵的头行数字与实际不符**。文档写「共 87 个，常规 CI 运行 79 个，
  按需 6 个」，而实际核对：
  | 项 | 数字 |
  | --- | --- |
  | 仓库脚本总数 | **90** |
  | 矩阵表格条目 | 90（完整，一一对应） |
  | `ci.sh --e2e` 覆盖 | 87 |
  | CI `docs` job 覆盖 | 1（`e2e-daemon-flags`） |
  | 手动触发 | 2（`e2e-perf`、`e2e-real-agent-prompt`） |

  **头行的 87 与 79/6 都对不上任何真实数字。**
  - 改为「共 90 个，`--e2e` 运行 87 个；另外 3 个不在本地默认路径上（1 仅 CI + 2 手动）」
  - 文末补「未自动运行的脚本」，逐条说明原因
    （性能测量耗时且对负载敏感、真实 prompt 会消耗额度）

### Added
- 门禁：**`ci.sh` 覆盖数 + 文档声明的「不在默认路径」数必须自洽**。
  ```
  ok   E2E 自动运行覆盖（总 90 = 本地 87 + 仅CI 1 + 手动 2）
  ```
  反向验证：从 `ci.sh` 摘掉一个脚本 → `FAIL ... 即 4 个不在默认路径，但文档声明 3 个`

### Note（修门禁时自己踩的两个坑）
1. 用 `grep -q "$b"` 子串匹配，`e2e-approval-policy.sh` 会被
   `e2e-approval-policy-ui.sh` 的存在误判为已覆盖
2. 文档措辞从「另有」改成「另外」后正则不再匹配，`declared` 为空导致门禁**静默失效**
   —— 若不反向验证就发现不了

## [0.9.94] - 2026-12-15

### Fixed
- **14 道门禁全在 `--cross` 分支里，本地默认一道都不跑**。
  `check-docs.sh` 与 `audit-gates.sh` 在 `ci.sh` 里各只出现一次，都在
  `if [ "$with_cross" = 1 ]` 内。实测默认 `./scripts/ci.sh` 只跑 5 步：
  ```
  cargo fmt / cargo clippy / cargo test / Windows 交叉检查 / ok
  ```
  **14 道门禁一道都不跑** —— 这就是为什么文档不一致、数字漂移这类问题
  总要等到推送 CI 才暴露：我本地那套「全绿」根本不含门禁。
  - 修复：门禁与门禁自审计提到默认路径，现在默认跑 **7 步**，含 `有效 14 / 假绿 0`

- **门禁自审计的破坏命令写死了数字**：probe 用 `s/219 个测试/999 个测试/`，
  而测试数早已涨到 223 —— 破坏命令匹配不到任何内容，破坏失效，
  于是把本来正常的 `check-docs` **误报成「假绿」**。
  改为 `s/[0-9]+ 个测试/99999 个测试/`（数字无关），审计恢复 14/14。

### Note
同一个病根（硬编码数字）在同一天以三种形态出现：
门禁输出写死项数（v0.9.85）、审计破坏命令写死数字（本版）、文档写死测试数。

## [0.9.93] - 2026-12-15

### Fixed
- **「daemon 尚未启动」是错的 —— 它其实在别的 socket 上跑**。
  daemon 监听 `/tmp/d1/real.sock` 时，用错路径的 CLI 会说：
  ```
  daemon 尚未启动。
  ```
  **它明明在跑。** 用户照这句话会再起一个 daemon，越搞越乱。
  - 修复：连接失败时扫描本机常见 socket 位置（`/tmp`、`$TMPDIR` 及一层子目录、
    `~/.chorus`），逐个探测，找到就直接告诉用户「它在那边，改用这个路径」
  - **探测必须验协议，不能只看 connect 成功** —— 实测 `/tmp` 下有别的工具的
    `rpc.sock` 也能 connect，最初版本把它也列了出来且排第一。
    改为真的发一次 `doctor` 请求，要求返回 `proto` 与 `checks` 才算 Chorus

  | 场景 | 输出 |
  | --- | --- |
  | daemon 在别处 | `这个路径上没有 daemon，但本机有正在运行的：/tmp/d1/real.sock` + `改用：…` |
  | 确实没有 daemon | 仍是 `daemon 尚未启动。` + 启动命令 |

## [0.9.92] - 2026-12-15

### Fixed
- **新用户第一次失败时，提示里没有任何出路**。用 `env -i` 构造「本机没装任何 agent」的
  首次启动，创建会话只得到一行：
  ```
  chorus-cli: agent 未安装: claude-code（program=claude）
  ```
  **没有说明怎么装、还有哪些可用、能不能先不装就跑通。**
  而 `getting-started` 里明明写了「没装也能用 shell 会话先跑通」——
  **这句引导在错误发生的那一刻反而不出现。**
  - daemon 侧改为可直接执行的下一步：
    ```
    agent 未安装: claude-code（program=claude）
    建议：
    1) 先装好该 CLI 并登录，再运行 chorus-cli agents --refresh 重新探测
    2) 换一个已安装的 agent（见下）
    3) 只想先验证链路，用 shell 会话（不需要任何 agent）

    本机已安装: cursor-cli
    shell 会话示例：
      chorus-cli create --program sh --arg -c --arg "echo ok" --agent shell --workspace /tmp
    ```
    已安装列表是**运行时探测**出来的，不是写死的
  - TUI 状态栏改为「按 a 看本机已装哪些；或用 CLI 建 shell 会话」

### Note（一次自我纠正）
我最初在 TUI 提示里写「按 s 用 shell 会话」，核实按键后发现有误 ——
`s` 是 ping，不是建会话。**差点给出错误指引。**

## [0.9.91] - 2026-12-15

### Added
- **成果识别覆盖常见生态**。此前识别规则只认 Rust 与本项目专属输出
  （`test result: ok` / `check-docs OK` / `build-wasm OK` / `error:`），
  **用 Python / Go / Node 项目的用户，成果面板永远是空的** ——
  而产品定位是「强成果展示」。这是功能层面的真缺口。

  | 生态 | 成功 | 失败 |
  | --- | --- | --- |
  | pytest | `passed in` | `failed` |
  | jest | `passed, ` | — |
  | mocha | `passing` | — |
  | tsc | `Found 0 errors` | — |
  | maven / gradle | `BUILD SUCCESS` | `BUILD FAILURE` |
  | go | `ok  <包路径>` | `FAIL\t` |
  | eslint | — | `problems (` |

  - 实测：造三种非 Rust 输出（pytest / go build / eslint），**修复前成果 0 条，修复后 3 条**
  - go 的成功行要求路径里含 `/` 或 `.`，避免普通英文里的 "ok" 被误判

### Test
- 单测 +2（九种生态的判定方向 + 普通英文不得误判：
  `looks ok to me`、`I passed by the store` 都必须返回 None）。测试数 221 → **223**。

## [0.9.90] - 2026-12-15

### Fixed
- **Rust 编译错误全部漏检**。成果提取只匹配 `error:`，而
  **Rust 编译器几乎总是输出 `error[E0599]:` 这种带错误码的形式** ——
  实测 `"error:" in "error[E0599]: ..."` 为 **False**，于是绝大多数编译失败
  都不会进成果面板。
  - 造了三种输出（Rust 测试通过 / Rust 编译失败 / npm 测试通过）验证：
    **修复前只提取到 2 条，修复后 3 条**，第三条正确显示 `❌ 执行失败`
  - 改为 `contains("error:") || contains("error[")`
- 单测 +2（带错误码识别、纯 `error:` 回归保护），测试数 219 → **221**

### Note（一次自我修正）
我最初以为漏的是 `npm test` 的 `✓ 12 passing`，还花时间改了 `classify_result`
做逐行匹配 —— 实测后才发现那条本来就能识别（标题是「全部通过」），
真正漏的是 Rust 错误码。**先验证是哪一条漏了，再改代码。**

## [0.9.89] - 2026-12-15

### Added
- **设计方向核对**（`scripts/check-design-intent.sh`，接入 `check-docs`）。
  产品定位是「弱代码、强对话与成果展示」—— 这条方向必须在界面上可验证，
  而不是只写在文档里。五项判据：

  | 判据 | 实现 |
  | --- | --- |
  | 对话区占主区 | `id("conversation")` + `flex_1()`，侧栏固定 260px |
  | 成果栏默认折叠 | `right_collapsed: true`（有意为之的「对话优先」） |
  | **折叠时仍看得到成果数** | 侧栏 `health.results > 0` → 绿底 `✓ N` 徽章 |
  | 代码块与正文分离 | `CODE_BG` 独立底色，视觉上让代码淡出 |
  | 成果栏快捷键已文档化 | README 写明 `Cmd+J` |

  反向验证：把徽章条件改成 `> 999` → `FAIL 成果栏折叠后看不到成果数`。

### Note（一次差点改坏正确设计的误判）
我先看到「成果栏默认折叠」，一度判断为「成果被藏起来，不符合方向」。
继续查才发现侧栏有 `✓ N` 徽章 —— 折叠只是收起右栏，成果数量一直可见。
**差点把一个正确的设计改成错误的。**

### Note（上轮门禁立刻生效）
新加的 check 脚本随即被「每个 check 必须被反向验证」的门禁拦下，
补了 probe 后审计从 13 项增至 **14 项**。

## [0.9.88] - 2026-12-15

### Fixed
- **门禁审计只覆盖了 7/10 个门禁**。仓库里有 10 个 `check-*.sh`，`audit-gates.sh`
  只 probe 了 7 个 —— 漏掉的 3 个都是后来新增的
  （`check-adr` v0.9.56、`check-claims-readme` v0.9.57、`check-quickstart` v0.9.79）。
  **新加门禁时没同步补审计**，又是「修一处漏一处」。
  - 补齐三个 probe（各自用最小破坏验证能否拦住）：
    | 门禁 | 破坏方式 |
    | --- | --- |
    | check-adr | 往 ADR 塞「本项目使用 SQLite 做持久化」 |
    | check-quickstart | 往 README 塞「chorus-cli doctor / config / storage」 |
    | check-claims-readme | 往 README 塞「凭据只存 OS Keychain」 |
  - 审计从 7 项增至 **13 项**（10 个门禁 + 3 项自洽检查）

### Added
- 门禁：**每个 `check-*.sh` 都必须在 `audit-gates.sh` 里有对应 probe**。
  反向验证：造一个未审计的 check 脚本 → `FAIL 这些门禁未被反向验证`。
  `audit-*.sh` 三个脚本属自审类（审计自己会循环），不纳入该要求。

## [0.9.87] - 2026-12-15

### Fixed
- **门禁审计自己会把「破坏失败」误报成「门禁无效」**。`audit-gates.sh` 的 `probe()` 执行破坏命令后
  **不检查它是否成功**：
  ```bash
  eval "$breakcmd" >/dev/null 2>&1
  if eval "./$gate" ...; then echo "✗ 假绿: ..."   # 破坏没生效也会走到这里
  ```
  实测把一个破坏命令改成 `true`（什么都不做）后，审计报
  `✗ 假绿: check-parity —— 破坏后仍通过` —— **门禁明明是好的，被误判成无效**。
  这会让人去改本来正确的代码。
  - 修复：`probe()` 增加两道前置判定
    1. 破坏命令退出码非 0 → 报「破坏命令执行失败，无法判定」
    2. 破坏前门禁本来就通过不了 → 报「前置不通过，无法判定」
  - 只有「破坏前通过 + 破坏成功 + 破坏后失败」才算 `✓ 有效`
  - 验证：破坏命令改 `false` → `? check-parity —— 破坏命令执行失败（rc=1），无法判定`

### Note
一个验证脚本如果连「我有没有真的破坏成功」都不检查，
它给出的「有效/无效」结论同样不可信。
[[page::continues]]

## [0.9.86] - 2026-12-15

### Fixed
- **一个单元测试依赖了上游模型 API**。`resume_preserves_acp_backend` 只跳过
  「agent 未安装」的情况；一旦装了 `claude-agent-acp`，它就会**真的调上游 API**
  完成 `session/new` 握手 —— API 抖动时随机失败（**实测失败率约 1/3**）：
  ```
  ACP session/new 未返回 sessionId:
    -32603 Internal error: Couldn't confirm model "deepseek-v4-pro" with the API
  ```
  - 测试目的是「验证 resume 按 meta 里的协议选后端」，不需要模型可用
  - 修复：ACP 握手失败改为**跳过并打印原因**，而不是失败
  - 验证：连跑 6 次全过

### Fixed（死代码扫描覆盖不全）
- `check-dead-code.sh` 用 `crates/*/src/**/*.rs`，而 **bash 3.2（macOS 自带）未开
  globstar 时 `**` 只匹配一层** —— 实测只覆盖 **40/56** 个文件，漏掉 `tests/` 与 `examples/`。
  - 当前漏掉的文件恰好没有 `pub fn`（核实过 0 个），所以结论没错
  - 但这是隐患：将来有人在 tests 里写 pub fn 就会漏。已改用 `find` 覆盖所有深度
  - 反向验证：在 `tests/` 里塞一个未调用的 `pub fn` → 现在能被抓到（此前漏）
  - 门禁：扫描必须使用 `find crates -name '*.rs'`

### Note
前几轮我把「`cargo test` 偶尔报 1 个失败」归因为并发干扰、重跑就过 ——
**那会掩盖真实的脆弱测试**。这轮连跑 5 次抓到真实报错才看清根因。

## [0.9.85] - 2026-12-14

### Fixed
- **门禁自己声称的项数与实际不符**。`check-reachability.sh` 输出「**12 项** × 4 端」，
  而矩阵里实际有 **22 条** —— 扩充矩阵后忘了改输出文字，
  **覆盖率被低估近一半，而且没人会发现**。
  - 三个门禁（parity / reachability / hints）的项数改为**从矩阵动态统计**
  - 现分别输出 9 / 22 / 9，与实际一致

### Added
- `audit-gates.sh` 第 6 项：**门禁声称的项数必须与实际矩阵条目一致**。
  审计从 7 项增至 10 项（7 道门禁 + 3 项自洽检查）。

### Note
- 写这个新检查时，**被上轮刚做的 `audit-shell-vars.sh` 当场抓到**：
  `FAIL ... audit-gates.sh:90: $gate 后紧跟非 ASCII 字符`。
  这是那个检查第一次在真实场景里立即生效 —— 说明「把错误交给机器」确实有用。
- 顺带踩了三个平台兼容坑（都已修）：
  1. macOS bash 3.2 **没有 `declare -A`**
  2. macOS awk 对正则里的 `\|` 处理不同（`illegal primary in regular expression`）
  3. **管道会让 `while` 在子 shell 里跑**，`pass/fail` 自增丢失（显示 10 个 ✓ 却只记 7）

## [0.9.84] - 2026-12-14

### Fixed
- **README 里有一行把 4 条命令塞在一起**：
  ```
  chorus-cli --socket /tmp/chorus.sock doctor / diagnostics --to diag.json / config / storage
  ```
  用 `/` 分隔多条命令，**照抄必然失败**。已拆成 4 行并各自注明作用。

### Added
- **`check-quickstart.sh` 补上真正的文档检查层**。此前它名义上是
  「把文档里的命令逐字照抄执行」，**实际是硬编码的 4 步、根本不读文档** ——
  文档改了它完全不知道。**名不副实的检查比没有检查更危险**（给人以已验证的错觉）。
  - 新结构层：从 `README` / `getting-started` / 发布页模板提取所有 `chorus-cli` 开头的行，
    校验「一条命令一行」（禁止用 `/` 拼接多条已知子命令）
  - 原 4 步执行检查保留为第二层

### Verified
反向验证：把 README 改回多命令一行 →
`FAIL README.md:217: 一条命令里塞了多条（用 / 分隔），照抄会失败`。
两层检查均在三平台 CI 中执行。

### Note
统计发现「修一处漏一处 / 只改了一半」在验证日志里出现 **11 次**，是最高频的错误类型。

## [0.9.83] - 2026-12-14

### Added
- **「没 rebuild 就测」的机器防范**。这个错误犯过 3 次（读到旧二进制后误判修复无效，
  每次都要重排半天）。上版只给 3 个新写的 E2E 加了保护，覆盖不全。
  - 核对：89 个 E2E 里 88 个自己 `cargo build`（均有 `set -euo pipefail`，
    build 失败会中断，安全）
  - 唯一例外 `e2e-desktop-bundle.sh` 走 `build-macos-app.sh` 间接构建，已补显式 `_ensure_fresh`
  - 门禁：任何 `scripts/e2e-*.sh` 必须包含 `_ensure_fresh` / `cargo build` /
    `build-macos-app` 之一
  - 反向验证：造一个只有 `chorus-cli --help` 的脚本 →
    `FAIL 这些 E2E 脚本既不自建也不检查二进制新鲜度`

### Verified
89 个 E2E 现全部有构建或新鲜度保护。`cargo test --workspace` 219 全过。

## [0.9.82] - 2026-12-14

### Fixed
- **README 里同样的坏示例没跟着改**。上轮修了 `getting-started` 的
  `--verify "cargo test"`，但 README 第 68 行的同一个问题还在
  —— 修一处漏一处的老毛病。现改为「`<你的测试命令>`」并列出各语言写法。
- **`clients/vscode` 版本漂移**：`package.json` 是 `0.4.0`，而 `package-lock.json`
  一直是 `0.0.0`（自实现扩展那次就漂移了）。虽不导致 `npm ci` 失败，但会误导排查的人。
  已提交同步后的 lock，并加门禁。

### Added
- **把「踩了 10 次的老毛病」做成自动检查**：`scripts/audit-shell-vars.sh` 扫描
  「`$var` 紧邻非 ASCII 字符」的写法（`echo "…（$var）"` 会被解析成变量 `var）`）。
  - 第一次运行就查出 **14 处**（含 7 处尚未触发的隐患），全部修正为 `${var}`
  - 接入 `check-docs`，这个错误类型从此不会再出现

### Verified
README 的 bash 代码块逐个验证：`build-macos-app.sh --install`、
mobile-core 的 uniffi-bindgen（生成 .swift/.h/.modulemap）、
VSCode 扩展 `npm install && npm run compile` 均通过。

## [0.9.81] - 2026-12-14

### Fixed
- **上手文档的 worktree 示例是「必然失败」的命令**。原文写：
  ```bash
  --verify "cargo test"
  ```
  在**非 Rust 项目**里 `cargo test` 直接报「找不到 Cargo.toml」→ 每次合并都被回滚，
  读者会以为 Chorus 的合并功能坏了。
  - 示例改为 `make test`，并列出 Rust/Node/Python 各自该写什么
  - 补充建议：「先不带 `--verify` 合并一次，确认无误，再逐步加上校验」
- **「校验命令不存在」与「校验真的失败」提示完全相同**：
  ```
  命令不存在: 合并后校验失败，已回滚主仓库：校验命令返回非 0
  真的失败:   合并后校验失败，已回滚主仓库：校验命令返回非 0
  ```
  用户无法区分「我命令写错了」和「我的代码坏了」。
  - 修复：用退出码 127 / `command not found` 判定，前者提示
    「校验命令无法执行（命令不存在或不在 PATH 中）：<cmd>」

### Added
- E2E `verify-missing-cmd-ok`：断言两种情况的提示不同，且真失败不被误报成「无法执行」。

### Verified
照抄 worktree 段走通的：`worktree-status`（改动文件数 + shortstat）、
`worktree-merge --verify`、校验失败自动回滚主仓库。

## [0.9.80] - 2026-12-14

### Fixed（照抄 getting-started 的 10 个代码块，查出两处不符）
- **`diagnostics --to diag.zip` 其实写出的是 JSON 文本**（`file` 确认 `JSON data`）。
  用户按 zip 解压会失败。改为 `diag.json` 并标注「JSON 文本，非 zip」。
- **「可 Ctrl+C 中断」写死了 Ctrl+C**，而实现早在 v0.9.32 就改成
  **按 agent 屏幕内容判断**（claude 提示 `esc to interrupt` 时是 `Esc`，多数 CLI 是 `Ctrl+C`）。
  改为「显示 `<按键> 中断`，按键按屏幕判断，别照抄文档」。

### Added
- `check-claims` 第 7 项：文档里 `--to <文件>` 的**扩展名必须与真实输出格式一致**
  （`diagnostics`→json、`export-html`→html）。
  反向验证：改回 `.zip` → `FAIL 扩展名 .zip 与真实格式 json 不符`。

### Note
写检查时踩坑：正则 `--to\s+(\S+)` 会把反引号和中文括号一起吞进文件名
（`diag.json`（**JSON`）。收紧为只匹配「字母数字/斜杠/点/横线」的路径段。

## [0.9.79] - 2026-12-14

### Fixed
- **发布页的「三分钟上手」照抄会失败**。三条命令逐字执行，最后一条直接报错：
  ```
  chorus-tui failed: 没有会话；用 --demo 自动创建，或先通过 daemon 创建
  ```
  发布页**漏了「创建会话」这一步** —— 读代码时每一步都正确，只有真的照抄才会撞到。
  - 改为四步（起内核 / 看 agents / **建会话** / 开界面），显式标注「第 3 步不能省」
  - 补充 `--demo` 的生效条件（仅在没有任何会话时生效）
- **空状态提示两套说法**：`chorus-tui --snapshot` 无会话时只打印英文 `no sessions`，
  而交互模式给的是中文可操作提示。已统一，并补上具体命令。

### Added
- `scripts/check-quickstart.sh`（接入三平台 CI）：**逐字照抄**四步执行，
  并检查空状态提示是否可用。实测五项全过。

## [0.9.78] - 2026-12-14

### Added
- **CI 环境前提门禁**：凡是 job 里用到 `git describe/tag/log`，该 job 的 checkout
  必须 `fetch-depth: 0`（默认浅克隆既无父提交也无历史 tag）。
  这条来自 v0.9.72–v0.9.77 连续五轮的排查 —— 前四轮都在改逻辑，真因是浅克隆。
  **把教训变成机制，而不是只写在文档里。**

### Verified
- 反向验证：删掉 `fetch-depth: 0` → `FAIL 发布 job 的 checkout 未设 fetch-depth: 0`
- 顺带核对其余 3 个 checkout（verify / build-cli / build-macos-app）：
  都只跑测试与构建，版本号从 `Cargo.toml` 读，**确实不需要完整历史**
- 全量验证：fmt ✓ clippy ✓ 219 tests ✓ 门禁审计 7/7 ✓ 产物体检审计 5/5 ✓

### Note
写这个检查时踩了一个坑：**不能在 bash heredoc 里的 Python 正则中直接写 `\n`** ——
会被外层 shell 吃掉转义，报 `SyntaxError: unterminated string literal`。
改用 `chr(10)` / `chr(92)` 拼接才通过。

## [0.9.77] - 2026-12-14

### Fixed
- **发布页「本次变更」连续 5 轮为空**。前四轮我依次怀疑并修改了：
  `describe HEAD^` 取错、空 `GITHUB_REF_NAME`、Python `replace` 静默失败、
  tag 已存在后 `describe` 返回当前 tag。**这四个都不是根因。**
  - 真因：`actions/checkout` **默认浅克隆（depth=1）**，
    CI 里既没有父提交、也没有历史 tag —— 所有 tag 范围计算都必然失效。
  - 修复：发布 job 的 checkout 设 `fetch-depth: 0`。
- 门禁新增：release workflow 必须有 `fetch-depth: 0`。反向验证：删掉 → FAIL。

### Note
这处连续错了五轮，前四轮都在**逻辑层**找原因，而问题在**环境层**。
教训：当「逻辑看起来完全正确但结果仍是空」时，应该去验证
**输入数据是否真的存在**（这里：CI 里有没有父提交和 tag），
而不是继续在逻辑里打转。

## [0.9.76] - 2026-12-14

### Fixed
- **发布页「本次变更」仍然只有 1 条**（第四轮）。这次读发布页原始字节才看清：
  正文末尾是 `- 9d1261e chore(release): bump to 0.9.75` 且**没有换行**，
  说明 `prev` 又等于 `cur`。
  - 根因：**tag 打上之后**再用 `git describe --tags --abbrev=0` 取 `cur`，
    它会返回当前 tag；于是 `prev` 的过滤条件 `grep -v "^${cur}$"` 也没能排除它的同义项。
  - 修复：`prev` 先由 **`HEAD^`** 推导（父提交的最近 tag），
    若仍等于 `cur` 再从 tag 列表按版本取上一个。
  - 本地在「tag 已存在」的上下文模拟：`v0.9.74 → v0.9.76`，2 条提交。

### Note
这处连续错了四轮，根因各不相同（`describe HEAD^` / 空 `GITHUB_REF_NAME` /
`replace` 静默失败 / tag 已存在后再 describe）。
**唯一可靠的验证方式是不停在本地复现「CI 运行时的仓库状态」。**

## [0.9.75] - 2026-12-14

### Fixed
- **发布页「本次变更」连续三轮为空**。这次不再猜测，直接读 CI 日志才看清：
  CI 跑的还是**旧代码**——我前两轮用 Python `replace` 改 workflow，
  **目标文本不匹配时它静默返回未修改**，而我只看脚本打印的「fixed」就提交了。
  两次提交实际都是空操作。
  - 改为按行定位替换整段
  - 提交前 `grep` 确认文件内容 + 本地模拟生成正文（`对比 v0.9.73 → v0.9.74：` + 2 条提交）

### Added
- 门禁两条，覆盖两个已知坑：
  1. 不得再用 `describe --tags --abbrev=0 HEAD^` 找上一个 tag（tag 上下文中会退化成当前 tag）
  2. `cur` 必须对空 `GITHUB_REF_NAME` 做回退
  反向验证：写回旧逻辑 → `FAIL 发布说明用 describe HEAD^ 找上一个 tag`。

### Note
**`replace` 找不到目标时不会报错。** 连续三轮「修复」中有两轮是空操作，
而我以为改好了 —— 验证必须看**目标文件的当前内容**，不能看脚本的成功输出。

## [0.9.74] - 2026-12-14

### Fixed
- **发布页「本次变更」仍为空**（v0.9.73 修复后依旧）。
  根因：`GITHUB_REF_NAME` 在该发布 job 上下文里**为空**，
  于是 `prev` 取到了当前 tag 自己，范围退化为空。
  - 改为 `cur="${GITHUB_REF_NAME:-$(git describe --tags --abbrev=0)}"`
  - 本地两场景复现：空 → prev 是自己、0 条；`v0.9.73` → prev 是 `v0.9.72`、3 条

### Note
连续两轮都栽在同一处（先是 `describe HEAD^`，再是空变量）。
原因是我每次只验证「逻辑对不对」，没验证「变量在真实上下文里有没有值」。
这类问题 **workflow 全绿、只有读发布页正文才能发现**。

## [0.9.73] - 2026-12-14

### Fixed
- **发布页的「本次变更」只列出 1–3 条提交**。根因是用
  `git describe --tags --abbrev=0 HEAD^` 找上一个 tag ——
  **tag 刚打上时，`HEAD^` 的最近 tag 仍是当前 tag**，范围退化成几乎为空。
  - 改为按版本排序取「比当前小的最大 tag」：
    `git tag --sort=-v:refname | grep -v "^${cur}$" | head -1`
  - 实测：`cur=v0.9.72` → `prev=v0.9.71` → 4 条提交（此前 1~3 条）

### Note
这类「在 tag 上下文中算 tag 范围」的坑，只有真正读一遍**发布页正文**才能发现 ——
又一次印证「看产物本身，而不是看流程日志」。

## [0.9.72] - 2026-12-14

### Fixed
- **发布页正文只有一行 changelog 链接**。打开 Releases 页看到的是 5 个名字相似的
  压缩包 + 一行 `Full Changelog` 链接：
  ```
  Chorus-macos-app.zip / chorus-aarch64-apple-darwin.tar.gz /
  chorus_x86_64-apple-darwin.tar.gz / chorus-x86_64-unknown-linux-gnu.tar.gz /
  chorus-x86_64-pc-windows-msvc.tar.gz
  ```
  **用户不知道该下哪个，也不知道 Windows 那个不能用。**
  - 根因：`generate_release_notes: true` 只生成变更列表，不含任何指引
  - 修复：新增 `docs/RELEASE-NOTES-HEADER.md`，发布页正文 =
    **下载指引 + 变更列表**，含「下载哪个」对照表、三分钟上手、各平台前提

### Added
- 发布步骤自检：正文必须含「下载哪个」，否则发布失败
  （防止有人改回 `generate_release_notes` 让发布页退化）
- 门禁：release workflow 必须使用该模板且模板含对照表。反向验证：移走模板 → FAIL

## [0.9.71] - 2026-12-14

### Added
- **产物体检脚本的有效性审计**（`scripts/audit-verify-artifact.sh`，接入 release 的 verify job）。
  故意造坏包，确认 `verify-artifact.sh` 会红。五个场景全部拦住（有效 5 / 假绿 0）：
  缺可执行文件 / 缺文档 / Linux 包缺说明 / Windows 包缺说明 / 空包。

### Verified
- **真实回归**：下载 v0.9.68 的 Linux 包（GLIBC 2.39），脚本输出
  `FAIL chorus-daemon 要求 GLIBC_2.39，高于 2.35` ×2（daemon 与 tui）→ 体检未通过。
  即它能拦住**真实发生过**的那个回归，不只是人造坏包。

### Note
产物体检是发版前的最后一道闸门：它绿了就意味着「包没问题」。
一旦它自己有 bug（本轮写脚本时就踩过「比较写反」「模式漏星号」），
坏包就会被直接发出去 —— 所以它本身必须被反向验证。

## [0.9.70] - 2026-12-14

### Added
- **发布产物体检自动化**（`scripts/verify-artifact.sh`，在**每个平台的构建 job 里就地跑**）。
  前五版（v0.9.65–v0.9.69）发现的打包问题全靠人工下载检查，不可持续。
  - 三个可执行文件在（Windows 带 `.exe`）、四份文档在、平台专属说明在
  - **Linux 的 glibc 下限 ≤ 2.35**（`strings` 查符号版本）
  - **真的跑一次**：从包内二进制起 daemon（TCP）→ 建会话 → 收到输出
  - 本机不能执行该平台二进制时明确打印「跳过实际运行」，而不是静默通过

### Verified（双向验证）
| 产物 | 结果 |
| --- | --- |
| v0.9.68 Linux（GLIBC 2.39） | `体检未通过` ✓ 被拦住 |
| v0.9.69 Linux（GLIBC 2.34） | `体检通过` ✓ |
| v0.9.69 aarch64 macOS | `体检通过`，且**实际启动 daemon 并拿到会话输出** ✓ |

### Note（写脚本时连踩三个自己的坑）
1. 架构模式写成 `aarch64-*`，而包名是 `chorus-aarch64-...` → 漏了前导 `*`
2. glibc 比较方向写反（`sort -V | head -1 == ver`），把 2.39 判成 ok
3. **第 8、9 次中文紧邻变量名**：`TCP $port）`、`要求 $top，` → `unbound variable`

## [0.9.69] - 2026-12-14

### Fixed
- **Linux 产物要求 `GLIBC_2.39`，Ubuntu 22.04 / Debian 12 都跑不了**。
  逐项体检 5 个发布产物时用 `strings` 查出符号版本：

  | 二进制 | 最高 GLIBC |
  | --- | --- |
  | chorus-daemon | 2.39 |
  | chorus-cli | 2.34 |
  | chorus-tui | 2.39 |

  - 根因：release 用 `ubuntu-latest`（= 24.04，glibc 2.39）构建，
    版本下限被写进产物
  - 修复：Linux 构建固定 `ubuntu-22.04`（glibc 2.35，覆盖 Ubuntu 22.04+ / Debian 12+）
- **README 完全没写系统要求**。现补「各平台运行前提」表：
  macOS 13+ / Rosetta 2 / **glibc ≥ 2.35** / Windows 不可用。

### Added
- 门禁：Linux 产物构建必须固定在 `ubuntu-22.04`，且 README 必须写明 glibc 前提。
  反向验证：改回 `ubuntu-latest` → `FAIL Linux 发布构建未固定在 ubuntu-22.04`。

### Verified（5 个产物逐个体检）
- aarch64 macOS 包**实测完整可用**：daemon 启动、建会话、`snapshot` 见输出、`doctor` 10 项 ok
- Windows 包 `PE32+ x86-64`，含说明文件；Linux 包 `ELF 64-bit`，含说明文件
- x86_64 macOS 包在本机**无法实测**（未装 Rosetta，`Bad CPU type`）—— 环境限制，已在 README 注明

## [0.9.68] - 2026-12-14

### Fixed
- **macOS `.app` 里没有 `chorus-daemon`，双击后后端起不来**。
  桌面壳的 `autospawn_daemon` 在**自己所在目录**找 `chorus-daemon` 拉起后端，
  而 `.app/Contents/MacOS/` 里只有 `chorus-desktop` —— 用户下载 zip 双击必然失败。
  - `build-macos-app.sh` 一起构建并打入 daemon
  - release 打包步骤加**自检**：`.app` 内没有 daemon 直接失败
- **Gatekeeper 会拦且包内无说明**。实测 `codesign -dv` → `flags=0x2(adhoc)`、
  `spctl -a` → **rejected**。现于 zip 顶层附 `首次打开请看-README.txt`：
  右键→打开 / 系统设置「仍要打开」/ `xattr -dr com.apple.quarantine`。

### Added
- 门禁：打包脚本必须拷贝 daemon，且首次打开说明必须存在。
  反向验证：删掉那行 `cp` → `FAIL macOS .app 打包未包含 chorus-daemon`。

### Verified
重打 `.app` 后目录内两个二进制齐全，启动 **174ms**，且 **daemon 被自动拉起**（socket 存在）。

### Note
至此三个平台的包都说明了「这个包能做什么 / 不能做什么 / 怎么开始用」：
macOS（首次打开说明）、Linux（无桌面壳但 TUI/Web 可用）、Windows（daemon 未实现）。

## [0.9.67] - 2026-12-14

### Fixed
- **Linux 包没有桌面壳，但 README 和包内都没说**。下载 Linux 包只看到
  daemon / cli / tui 三个可执行文件，README 的「已知限制」里完全没提 Linux，
  用户会疑惑「GUI 呢」。
  - README 已知限制补充：Linux 无桌面壳（`xattr 0.2.3` 编译失败，ADR 0013），
    但 daemon / CLI / TUI / Web 四件完整可用
  - Linux 包内附 `LINUX-先读我-无桌面壳.txt` —— 关键是**给出「怎么用」**：
    TUI 与 Web 壳的启动命令、token 说明，而不只是说「没有」

### Added
- 门禁：README 声明 Linux 无桌面壳时，Linux 包必须附带该说明。
  反向验证：移走模板 → `FAIL 缺少 docs/LINUX-NO-DESKTOP.txt`。

### Note
两个平台的说明文件风格一致：**先说现状，再说「那我能用什么」**。
只告诉用户「不可用」而不给替代方案，等于把人挡在门口。

## [0.9.66] - 2026-12-14

### Fixed
- **Windows 包会发布，但里面的 daemon 一运行就退出**，而用户解压后大概率直接
  双击 exe、不会先读 281 行的 README —— 合理推断会是「下载损坏 / 被杀毒拦了」。
  - 打包时在 Windows 包内附带**同目录、中文文件名、开头即结论**的说明：
    `先读我-WINDOWS-NOT-READY.txt`
  - 内容：现状（能编译但一运行就退出）、原因（Job Object，ADR 0021）、
    现在能用什么（macOS 完整 / Linux 完整无桌面壳）、**为什么仍然发布**
    （让「能编译」保持可验证，而不是让人以为能用）

### Added
- 门禁：README 声明 Windows 不可用时，release 必须附带该说明且模板必须存在。
  反向验证：移走模板 → `FAIL 缺少 docs/WINDOWS-NOT-READY.txt`。

### Note
- 最初想在 workflow 里内联 heredoc 写这份说明，**两次把 YAML 弄坏**
  （多层引号嵌套）。改成独立模板文件 + `cp` 后一次通过。

## [0.9.65] - 2026-12-14

### Added
- **跨平台 TCP E2E**（`scripts/e2e-tcp-portable.sh`），接入 `rust` 三平台矩阵。
  此前 90 个 E2E **没有一个能在 Windows 上跑**（几乎都依赖 Unix socket，
  Windows 没有），windows runner 只验证「能编译」。
  本套件不依赖 Unix socket，覆盖：TCP daemon 启动 / token 校验 / 建会话收输出 /
  日志落盘 / 重启恢复。

### Found（加了 Windows E2E 后立刻暴露）
- **Windows 上 daemon 根本未实现**：
  ```
  chorus-daemon: 当前平台尚未实现（Windows 需 Job Object，见 ADR-0021）
  ```
  二进制能编译，但**一运行就退出**。

### Changed
- **README 的限制说明从含蓄改为如实**。原话「Windows 仅 CI 编译验证（未真机跑）」
  会让读者以为「没测过」，实际是「不能用」。改为：
  > Windows 上 daemon 尚未实现（需要 Job Object，见 ADR 0021），
  > 二进制能编译但一运行就退出 —— 目前无法实际使用，只有 CI 的编译验证。

### Verified
- CI 9/9 job 全绿（Windows 上 TCP E2E 按已知限制跳过，不再是红）。

## [0.9.64] - 2026-12-14

### Fixed
- **release workflow 发布前不做任何校验**。`release.yml` 的发布 job 只依赖构建产物，
  没有任何门禁或测试前置 —— **门禁红了，tag 一推照样发布**。
  - 新增 `verify` job（ubuntu），在构建之前执行：
    1. `cargo test --workspace --exclude chorus-desktop`
    2. `check-docs.sh`（9 道门禁，`CHORUS_SKIP_DESKTOP_TESTS=1`）
    3. `audit-gates.sh`（门禁自审计，`CHORUS_CI=1`）
  - 依赖链改为 `verify` → `build-cli` / `build-macos-app` → `publish`，
    校验不过则后续全部跳过。

### Verified
- 本地模拟 verify job：175 tests 全过 / check-docs OK / 门禁审计 7/7。
- CI 9/9 job 全绿。

## [0.9.63] - 2026-12-14

### Changed
- **9 道门禁 + 门禁自审计 + 3 个跨端 E2E 现在都在 CI 上运行**。
  此前 `docs` job 只查 ADR 文件存在性与个人绝对路径 —— 门禁只在本地跑，
  CI 上是敞开的。

### Fixed（连续 5 个「本地通过、CI 失败」的缺陷）
| 现象 | 根因 |
| --- | --- |
| `FAIL 单元/集成测试数: 实际=0` | docs job 只 build，测试未编译 |
| `could not compile chorus-desktop (test)` | `--workspace` 会编 desktop，Linux 无 gpui |
| E2E 步骤报 `unresolved crate gpui` | 脚本无条件 build desktop |
| `Web 健康一致性失败` | cdp-drive 硬编码 macOS Chrome 路径 |
| `agents 命令缺少 claude-code` | 断言写死 `\t` 与本机 agent 名，CI 上全 missing |

- 每个都是「本地一定通过、CI 一定失败」——**这正是把门禁接入真实 CI 的价值**。
- 顺带修两个自身 bug：`cdp-drive.mjs` 在 ESM 里用 `require`；
  清理脚本用了 macOS bash 3.2 不支持的 `mapfile`。

### Verified
`gh run view` → **`conclusion: success`（9/9 job）**。

### Added
- `CHORUS_NO_CHROME=1` 开关（可在任何机器上验证「无浏览器」跳过逻辑）；
  `CHORUS_SKIP_DESKTOP_TESTS=1`（在编不了桌面壳的平台跳过测试数核对）；
  `CHORUS_CI=1`（允许门禁自审计在 CI 上运行）。

## [0.9.62] - 2026-12-14

### Added
- **构建缓存体积提示**：`ci.sh` 结束时若 `target` ≥ 8 GB，提示运行
  `./scripts/clean-cache.sh`。**不自动删** —— 避免把正在跑的任务依赖的文件删掉。

### Verified
- `clean-cache.sh` **二次运行可重复**：又删 1442 个过期哈希目录，`target` 再降 6 GB，
  构建仍只需 **5.8s**（证明删的是过期缓存而非当前产物依赖）。
- 顺带核实 `/private/tmp/chorus-*` 残留：仅 13 个目录、约 0.5 MB，
  属 E2E 正常清理后的极少量残留，无需处理。

## [0.9.61] - 2026-12-14

### Added
- **缓存清理脚本** `scripts/clean-cache.sh`（三档：`--dry-run` / 默认 / `--aggressive`）。
  Cargo 会为依赖的每个构建脚本保留**历史哈希目录**，反复构建/切分支后累积。
  本项目曾累积到 **77 GB 并写满磁盘**，导致 daemon 静默失败、E2E 报出无关错误。
  - 默认档：每个 crate 的 `build/<hash>` 只保留最新一个 + 删 `incremental`，
    **不影响已构建产物**
  - 实测：`target` **11 GB → 2.8 GB**（释放 8 GB），清理后增量构建仍只需 **9s**

### Changed
- **本地 CI 默认不再重复 CI 的工作**。`scripts/ci.sh` 明确「跨平台构建以
  GitHub Actions 为准」，本地默认只跑 fmt/clippy/test/docs：

  | 模式 | 耗时 |
  | --- | --- |
  | 本地默认 | **137s** |
  | `--cross --spikes --e2e`（等价全量） | **15min+** |

### Fixed
- **macOS 自带 bash 3.2 没有 `mapfile`** —— 写清理脚本时踩到，改用 `for h in $(ls ...)`。

### Note
构建与本地存储策略已写入 `docs/plan/quality-report.md` 第七节，作为长期约定。

## [0.9.60] - 2026-12-14

### Changed
- **轮询等待推广到 `e2e-desktop.sh` 与 `e2e-tui-export.sh`**：
  等 `desktop-marker` 出现、等 `test result: ok. 133 passed`，
  替代原来的 `sleep 0.6` / `sleep 1`。

### Fixed
- **`list --json` 实际输出 TSV 而非 JSON**。我用它取会话 id，Python 解析失败 →
  `_tui_sid` 为空 → 轮询空转到超时。改为 `list | tail -1 | cut -f1`。

### Note（同一个错误第二次）
替换 `cd "$(dirname "$0")/.."` 时把命令截断，这次表现是
`wait_until_sh: command not found`（库没 source 成功）；
上一轮 worktree 脚本是静默跑错。**同一个手法，两次都把自己坑了。**
教训：批量给多个脚本插入 `source` 时，不要对 `$(...)` 内部的换行做文本替换。

### Verified
固定 sleep 497 → 494（本轮只改 3 处关键等待）；两个脚本都通过。

## [0.9.59] - 2026-12-14

### Fixed
- **一个会「空过」的 E2E 断言**：`e2e-perf.sh` 的 `realistic-load-ok`
  只比较 `list health` 延迟是否 < 60ms，**没有验证负载真的存在**。
  实测零会话时延迟 0.6ms —— 门限轻松通过，等于什么都没验证。
  - 已加前置：至少 3 个会话且处于 `running`，否则报「负载未建立」并退出
  - 反向验证：把门限调高到 999 → 立刻失败

### Added
- **E2E 轮询等待库**（`scripts/lib-e2e.sh`）：`wait_until` / `wait_until_sh` / `wait_gone`，
  语义是「等到条件成立，最多 N 秒」。

### Verified
全仓库 **497 处 `sleep N`，只有 1 个脚本用轮询等待**。固定 sleep 在慢机器上
等不够会**假失败**（难与真实回归区分），快机器上则白等。
先用它改造最脆弱的 `e2e-worktree.sh` 两处关键等待（等文件写出、等 prune 回收）：

```
改造前（固定 sleep）：98s
改造后（轮询等待）：  89s
```

### Note
改造时把自己的脚本搞坏了一次：替换 `cd "$(dirname "$0")/.."` 时把命令截断，
`bash -n` 语法检查通过、断言也「失败」了，但原因是 `cd` 坏了 —— 靠人工看头部才发现。

## [0.9.58] - 2026-12-14

### Added
- **CHANGELOG 引用有效性检查**（`check-claims.sh` 第 6 项）：
  CHANGELOG 里引用的仓库文件必须存在（裸文件名允许在 `scripts`/`crates`/`docs`
  内解析；`.json` 视为运行时产物跳过）。反向验证：插入不存在的脚本路径 → 立刻 FAIL。

### Verified（三个角度核对，结论是 CHANGELOG 可靠）
1. **引用的文件**：34 个路径里只有 `meta.json` 找不到 ——
   它是运行时产物（`<session>.meta.json`），不是仓库文件。**全部准确**。
2. **脚本是否被引用**：`scripts/*.sh` 全部在某处被调用，**无孤立脚本**。
3. **E2E 断言名**：57 个里只有 `acp-rejected-ok` 找不到，而原文写的是
   「`acp-dialog-ok`（替换上轮的 `acp-rejected-ok`）」—— 历史记录本该保留，不是缺陷。

### Note
**这轮没有查出产品问题。** 如实记录，不把「加了一条检查」包装成「修了一个 bug」。

## [0.9.57] - 2026-12-14

### Fixed（README 面向用户的两处夸大）
| README 原文 | 实际 | 性质 |
| --- | --- | --- |
| 「凭据**只存 OS Keychain**」 | 本地 `master.key` + `vault.enc` 加密文件，**无 keychain 依赖** | 说法与实际相反 |
| 架构图画 `chorus-server（可选控制面）` | **无此 crate**，也未标注未实现 | 读者会以为有控制面 |

- 凭据改为「加密存于本地数据目录（`master.key` + `vault.enc`）」
- 架构图下加「↑ 尚未实现（ADR 0006 的规划）」；顶部要点同步注明

### Added
- **README 技术断言检查**（`scripts/check-claims-readme.sh`，接入 `check-docs`）：
  README 里的技术名词（keychain/sqlite/postgres/chorus-server）必须有实现，
  或在**附近 ±5 行**标注未实现/规划 —— 架构图这类排版标注不会与名词同行。
  另禁止「只存 OS Keychain」这类绝对表述而没有实现。

### Verified
反向验证：删掉架构图的「尚未实现」标注 → 立刻 FAIL。门禁数 8 → 9。

### Note
README 比 ADR 更容易误导人 —— 用户第一眼就看它，而 ADR 只有维护者会翻。

## [0.9.56] - 2026-12-14

### Fixed（ADR 审计：三处文档与实现不符）
| ADR | 问题 | 性质 |
| --- | --- | --- |
| 0009 | 写「本地 SQLite / server Postgres」，实现是**分段文件**，从未用关系库 | 决策被放弃但文档未改 |
| 0013 | 写桌面「受环境（缺 Metal）阻塞」，实际**早已可用** | 状态过时 |
| 0014 | 写「v1 支持 L1 容器/devcontainer」，**全仓库无容器代码** | **说了没做** |

第三处最危险：读者会据此认为容器隔离可用。
已在原文直接标注「计划中、尚未实现」，状态改为 `Accepted（L0 已实现；L1 未实现）`。

### Added
- **ADR 一致性检查**（`scripts/check-adr.sh`，接入 `check-docs`）：
  - 肯定式断言（「使用/采用/基于/依赖 + 名词」）必须在依赖或代码里找到对应实现
  - 每个 ADR 必须有合法「状态：」行

### Note（写检查时我自己踩的两个坑）
1. 中文紧邻变量名（第 6 次）→ `unbound variable`
2. 过滤规则两次都不对：先太宽（否定语境没排除，漏判），后太严
   （修订说明里「引入 SQLite 只会增加依赖」被当成肯定断言，误报）。
  最终改写 ADR 措辞才稳定。

## [0.9.55] - 2026-12-14

### Added
- **门禁自审计进 CI**（`scripts/ci.sh --cross`）。上一版质量报告的第 1 条建议：
  每轮确认门禁没有退化。

### Fixed
- **`audit-gates.sh` 会用 `git checkout` 丢弃未提交改动**。它恢复 dead-code 探针时
  用 `git checkout <file>`，会清掉该文件里 in-progress 的工作。
  - 改为 `cp` 备份恢复
  - 工作树不干净时直接拒绝运行（退出码 2）
- **4 个新 E2E 脚本没有二进制新鲜度检查**。89 个脚本里 85 个自己 `cargo build`，
  但我最近 10 轮写的 4 个没有 —— 正是"改完没 rebuild 就测"的复发条件（已犯 3 次）。
  给 3 个加了 `_ensure_fresh`：二进制比任何 `crates/**/*.rs` 都新才继续。

### Verified
```
touch crates/chorus-core/src/lib.rs
→ 二进制比源码旧，请先 cargo build    （被拒绝）
cargo build 后 → 正常通过
```

### Note
这一版的三件事都不是"修产品功能"，而是**防止我自己的流程性错误**。


## [0.9.54] - 2026-12-14

### Added
- **质量报告**（`docs/plan/quality-report.md`）：复盘 467 条验证记录，
  归纳缺陷分布与成因。

### Fixed
- **门禁脚本自身的 2 处真实 bug**（shellcheck `SC1087`）：
  - `check-claims.sh`：`^$dir[[:space:]]` 被当成**数组下标**
  - `check-docs.sh`：`^ *$cmd[ \t]` 同上
  这类问题属于「检查脚本自己有 bug」，人工 review 几乎看不出。

### Verified
- `shellcheck -S error` 接入 `check-docs`，反向验证有效；修复后 error 级归零。
- 门禁审计仍 7/7 有效。

### 复盘结论
产品缺陷集中在三类，**共同点是「程序不报错」**：
1. 某端缺失 / 只做了一半
2. 参数 / 配置不生效
3. 提示与事实不符

我自己的错误也集中在三类：改完没 rebuild（3 次）、探针写错（5 次）、
中文紧邻变量名不写花括号（5 次）。

## [0.9.53] - 2026-12-14

### Added
- **桌面多设备配对信息**（`A` 运维面板）。桌面此前 `pair` 引用为 0，
  而 daemon 有 4 个配对命令、Web 与 TUI 都有入口。
  - `[pair] 本机公钥 e5f17ccd…`（发起配对时要把这段给对方）
  - `[pair] 已配对 1b9c3153…`，无设备时提示用 `chorus-cli pair-init` 发起

### Verified
用**双 daemon 环境**实测：先让两台 daemon 完成配对（短码一致、互相记录），
再让桌面连上其中一台，确认能读到「已配对」而非空列表。桌面启动 318ms。

### Note（同一探针坑第 5 次）
我用一个 socket 连发 `device-pubkey` 和 `peers`，第二条读到第一条的残留缓冲，
误以为 `peers` 不返回数组。换新连接后字段完全正确。
**这类错误已出现 5 次，必须固定做法：一个命令一个连接。**

## [0.9.52] - 2026-12-14

### Fixed
- **daemon 的两个 vault 迁移命令在 CLI 里没有入口**。CLI 的 `vault-export` /
  `vault-import` 被**离线文件模式**分支无条件截获（强制要求 `--dir`），
  永远不会走到 daemon 分支：
  ```
  $ chorus-cli vault-export --to <pubkey>
  chorus-cli: vault-export 需要 --dir      ← 能力存在但用户用不到
  ```
  直接调 daemon 命令是好的（返回 276 字符密封数据）。
  修复：两个分支改为仅在给了 `--dir` 时走离线模式。

### Added
- **多设备配对首次端到端验证**（`scripts/e2e-pairing.sh`）。
  用两个独立 daemon + loopback TCP 模拟两台设备，加密与短码校验走真实路径。

### Verified
| 断言 | 结果 |
| --- | --- |
| 双方公钥不同 | ✓ |
| **双方算出同一短码**（防中间人依据） | ✓ `191190` |
| 配对后互相记录对方公钥 | ✓ |
| **配对后凭据可跨设备迁移** | ✓ `hello-from-a` A → B |

### Note
- 同一个 shell 坑**第 5 次**：`echo "…（${code_a}）"` 里中文括号紧邻变量名，
  不写花括号会报 `unbound variable`。

## [0.9.51] - 2026-12-14

### Added
- **桌面配置查看**（`A` 运维面板）。`config` 在桌面此前为 0 ——
  排障时看不到自己到底设了哪些环境变量。
  - 显示 `[config] 已设置: CHORUS_STORAGE_KEEP=5`
  - 非法值单独列出并标红

### Verified
- 设 `CHORUS_STORAGE_KEEP=5` 后 CLI `config` 显示该值，桌面启动 435ms。
- 可达性门禁新增「配置查看」行，反向验证有效；门禁审计 7/7 仍有效。

### Note
- **这项没有查到缺陷** —— 只是补齐入口，能力本身在 daemon 侧一直正常。
  如实说明，不把「补入口」包装成「修 bug」。

## [0.9.50] - 2026-12-14

### Added
- **桌面凭据管理**（`A` 运维面板）。此前桌面 vault 完全空白，
  而 Web 有 6 个控件、TUI 有引用。
  - 显示 `[vault] version=2 count=2 epoch=0` 与凭据名列表
  - **只列名字不取值** —— 值可能是敏感凭据，不应在运维面板里平铺

### Verified
- 存两个 key 后桌面启动 341ms、`vault-status` 显示 `count=2`。
- 可达性门禁新增「凭据管理」行，反向验证有效；门禁审计 7/7 仍有效。

### Note（探针第 4 次出错）
`vault-set` 取**位置参数** `vault-set <name> <value>`，我传成 `--name X --value Y`
→ 键名被存成字面量 `--name`，`vault-get` 便报「凭据不存在」。
一度以为是"存了取不出来"的真缺陷，用正确用法后 存/list/get/status 全部正常。
**又一次「工具用错伪装成产品缺陷」。**

## [0.9.49] - 2026-12-14

### Added
- **分享链接的列表与撤销**（此前只有创建 —— 能发不能收）。
  - **桌面**：`A` 运维面板显示 `[share] token · session · 剩余`，
    **数字键 1-9 撤销对应序号**（`Request::ShareList` / `ShareRevoke`）
  - **TUI**：`L` 列出有效分享与剩余时间，`X` 撤销最近一个

### Fixed
- **字段名错配**：`share-list` 返回的是 `token_prefix` 不是 `token`，
  桌面和 TUI 一开始都显示 `-`。实测响应后修正。

### Verified
```
CLI：share 3 个 → share-list 3 → share-revoke → 2
TUI：按 L 显示「有效分享1 个: 0af54d26(86398s)」
```
- E2E：`tui-share-list-ok`
- 门禁审计：7/7 仍有效

### Note
- **门禁同时查出 TUI 也缺这两项**（`分享列表：TUI 没有入口`）——
  说明加能力时「另一端怎么办」已经形成条件反射。

## [0.9.48] - 2026-12-14

### Added
- **门禁自审计**（`scripts/audit-gates.sh`）。上一版发现 `check-parity` 检查了
  错误的名字（`share-create` vs `share`）—— **绿色不代表检查有效**。
  这个脚本对每个门禁做「故意破坏 → 必须变红 → 恢复」的验证。

### Verified
**7 个门禁全部有效**（有效 7 / 假绿 0）：
```
✓ check-dead-code      ✓ check-parity      ✓ check-reachability
✓ check-hints          ✓ check-interactive ✓ check-docs
✓ check-claims
```
审计后 `git status` 干净、无残留改动。用法：`./scripts/audit-gates.sh`
（不进 `check-docs`，因为它在仓库里制造临时改动）。

### Note（反向验证本身也会写错）
初版审计用 `sed` 把文档里的 `list` 改成不存在的命令，但 getting-started 里
**根本没有 `list` 示例**，改动等于没做 → 误报「check-claims 假绿」。
换成真实存在的 `agents` 后立刻报
`FAIL 上手文档引用了不存在的 CLI 命令:bogus-cmd-xyz`。
—— 这是本轮最值得记的一点。

## [0.9.47] - 2026-12-14

### Fixed
- **分享链接在未开 `--http` 时只给相对路径** `/share/xxx`，用户复制后打不开，
  而且不知道原因。现在补一句「daemon 未开 --http，此路径需拼到监听地址后」。
- **门禁漏检 share**：`check-parity` 里 CLI 的标志写的是 `share-create`
  （那是 **daemon 命令名**），而 CLI 的真实子命令是 `share` ——
  **门禁一直在检查一个不存在于该端的名字，等于没检查**。
  `check-reachability` 增加 share 行并使用真实子命令名，反向验证有效。

### Verified（发布包端到端验收 12 步）
用 `v0.9.46` 的 macOS arm64 包，**只用包里的东西**走完整流程：

| 步骤 | 结果 |
| --- | --- |
| daemon `--help` / 启动 | ✓ |
| `agents` 探测 | ✓ 3 个已装 |
| `cli --help` | ✓ 24 个子命令 |
| **真实 claude-acp 改代码** | ✓ **9 秒改好，`AssertionError` → `PASSED`** |
| Markdown / HTML 导出 | ✓ |
| `share` / `doctor` / `storage` | ✓ |
| Web 壳页面 | ✓ HTTP 200 |

### Note（我自己的验收脚本错了两处）
- `share-create` 报「未知子命令」是我用错（CLI 是 `share`）
- 分享 URL curl 返回 000 是我把 `http://` 前缀拼了两次

都不是产品缺陷 —— 记下来是因为这类错误很容易被误报成 bug。

## [0.9.46] - 2026-12-14

### Fixed
- **存储超限提示会误导用户**。`CHORUS_STORAGE_MAX_BYTES=1024` + `CHORUS_STORAGE_KEEP=2`
  时会话清到 2 个就停住（保留下限优先，逻辑正确），但 doctor 一直报
  `[warn] storage: … 超过上限 1024`，**不说明已经无法再清**。
  用户看到 warn 会以为系统坏了，实际是设计如此。
  - 现在补一句：「但已退出会话数（2）未超过保留下限 2，需调小
    CHORUS_STORAGE_KEEP 或手动 prune」

### Verified（存储阈值变量对照结果）
| 变量 | 对照实验 | 结果 |
| --- | --- | --- |
| `CHORUS_STORAGE_MAX_BYTES` + `KEEP=0` | 造 5 个大会话 | ✓ 自动清空到 0 |
| `CHORUS_DISK_MIN_FREE_MB=9999999` | 必然低于阈值 | ✓ 立即触发清理 |
| `CHORUS_STORAGE_INTERVAL_MS=200` | 观察清理时机 | ✓ 生效 |
| `CHORUS_WORKTREE_REPO` | 查调用点 | 仅桌面演示辅助，非用户配置 |

- E2E 新增 `storage-max-ok` / `storage-warn-explain-ok`（共 8 条断言）。

### Note
- `CHORUS_WORKTREE_REPO` 曾让我误以为是用户配置，核对后确认是桌面 E2E 演示的辅助变量
  —— **变量名看不出作用域，必须看调用点**。

## [0.9.45] - 2026-12-14

### Fixed
- **`CHORUS_STORAGE_KEEP` 设了完全没用**（两处独立原因）：
  1. CLI 的 `prune` 自己写死 `unwrap_or(100)`，根本不给 daemon 决定的机会
  2. daemon 端的该变量只在**同时**设了 `CHORUS_STORAGE_MAX_BYTES` 或
     `CHORUS_DISK_MIN_FREE_MB` 时才被读取
  - 用户明确写了「保留 2 个」，实际一个都没清理。修复后：
    ```
    CHORUS_STORAGE_KEEP=2 → prune removed=6，8 → 2 ✓
    不设该变量            → removed=0（3 个会话都在 20 以内，正确）✓
    ```

### Added
- `e2e-daemon-flags.sh` 增加 `storage-keep-ok` 与 `audit-rotate-ok` 两条环境变量断言。

### Verified（其余环境变量对照结果）
| 变量 | 对照实验 | 结果 |
| --- | --- | --- |
| `CHORUS_AUDIT_MAX_BYTES` | 设 100 字节，写 5 条审计 | ✓ 生成 `audit.log.1` |
| `CHORUS_SESSION_RETENTION` | 设 2，重启 | ✓ 只留 2 个会话 |
| `CHORUS_EXPORT_DIR` | 查使用路径 | ✓ 仅桌面导出用，CLI 走 stdout（符合设计） |

## [0.9.44] - 2026-12-14

### Added
- **daemon 启动参数对照验证**（`scripts/e2e-daemon-flags.sh`）。
  上一版发现 TUI 面板参数「名存实亡」，这版用同样方法查 daemon 参数。
  参数失效时程序**正常启动、不报任何错**，只能靠「开/关对照」发现行为差异。

### Verified（9 个参数全部有效）
| 参数 | 对照实验 | 结果 |
| --- | --- | --- |
| `--data-dir` | 建会话后看指定目录 | ✓ 3 个文件 |
| `--static-dir` | HTTP 取 `probe.txt` | ✓ 200 + 正确内容 |
| `--token` | 错/空/对三种 token | ✓ 前两者拒绝 |
| `--plugin-pubkey` | 配公钥 vs 不配，同一未签名插件 | ✓ `error` vs `ready` |
| `--sync-dir` | 建配对后看目录 | ✓ 无配对时不写（符合预期） |
| `--socket` / `--tcp` / `--http` / `--ws` | 传输可用性 | ✓ 均连通 |

### Note（两次探针误报，都值得记）
1. `vault-set` 我传 `key`/`value`，实际字段是 `name`/`value` → 返回 `count: 0`
2. 用同一 socket 连发多命令，响应错位，误以为字段缺失

两次都是**探针错误**，不是产品缺陷。改用 CLI 复核后一切正常。

## [0.9.43] - 2026-12-14

### Fixed
- **TUI 的 8 个面板参数名存实亡**。逐个实测 `--policy` / `--audit` / `--plugins` /
  `--pairing` / `--sync` / `--agents` / `--results` / `--prune`：
  - 非 tty 下全部报 `Device not configured (os error 6)`
  - tty 下全部只显示普通界面，**一个面板都没打开**
  - 根因：面板渲染被包在 `if snapshot { … }` 里，而面板参数**不隐含 snapshot**
  - 修复：8 个面板参数任一为真即自动 `snapshot = true`

### Verified
修复后不带 `--snapshot` 四个面板都正确渲染：
```
--policy  → ┌审 批 策 略 ─…┐
--audit   → ┌安 全 审 计 ─…┐
--plugins → ┌插 件 ─…┐（没有可用插件）
--agents  → 选择 agent（↑/↓ 移动 · Enter 创建 · Esc 关闭）
```
- `check-interactive.sh` 增加第 4 项：每个面板参数必须出现在「隐含 snapshot」判定块里。

### Note（一次检查写错的教训）
反向验证时发现初版检查**有漏洞**：它只查变量是否出现在整个文件里，
删掉 `policy_panel` 后仍报通过。改为「定位判定块 → 块内必须含该变量」后才抓到
（`FAIL TUI 面板参数不可达`）。**第一次写对检查不代表检查是对的。**

## [0.9.42] - 2026-12-14

### Added
- **交互元素可达性门禁**（`scripts/check-interactive.sh`，第 7 道）。
  上一版的教训是「存在 ≠ 可达」，这轮把它做成检查：
  1. **Web**：每个 `<button id="x">` 必须有 `onclick` 处理器（认 `$()` 与 `getElementById()` 两种写法）
  2. **桌面**：同名单字母键不能绑定两次（后写分支不可达）
  3. **TUI**：同一 guard 条件下的同键不能重复（不同 guard 属状态机，允许）

### Verified
```
ok   Web 按钮全部有处理器（29 个）
ok   桌面单字母键无冲突（15 个）
ok   TUI 按键无同 guard 冲突（40 个绑定）
```
- 反向验证：去掉 `prune-btn` 绑定 → `FAIL`；插入重复 `H` → `FAIL {'H': 2}`。

### Note（一次自查纠错）
初版正则只认 `$("x").onclick`，漏掉 `getElementById("x").onclick`，
**误报 5 个按钮「未绑定」**。核对后确认它们都绑了 —— 是我的检查写窄了，不是产品缺陷。

另外发现：TUI 检索到 10 个「同字母多次」但**都有 guard 区分**
（如 `d` 分别是 `policy_panel.is_some()` 与 `pending_approval.is_some()`），
说明 TUI 的状态机设计比桌面严谨 —— 桌面此前是没有 guard 的裸绑定。

## [0.9.41] - 2026-12-14

### Fixed
- **按键冲突让「历史会话」在桌面完全失效**。`H` 键被绑定两次：
  - 第一次 `H` → 导出 HTML
  - 第二次 `H` → 切换历史会话
  - **后写的分支永远不可达**，上一版辛苦补的「历史会话可见」在桌面根本用不了。
    编译器和 clippy 都不报警（两条是独立的 if-guard 分支，不是 match arm 的重复 pattern）。
  - 修复：历史会话改用 `L`（list），`H` 保留导出 HTML
- `D` 键分支整段重复（同一动作写了两遍），删掉一份。

### Added
- 门禁 `no_duplicate_single_letter_bindings`：扫描源码里所有 `"X" if shortcut_ok`，
  同一字母出现两次即失败。反向验证：故意插入重复的 `H` → 立刻报 `["H x2"]`。

### Note
- 这个缺陷的教训：上一版我「补了历史会话入口」并按可达性门禁跑通了，
  但**门禁只看字符串是否存在**，看不出这个分支被前面的同名键挡住了。
  **端到端能用 ≠ 代码里存在**。

## [0.9.40] - 2026-12-14

### Changed
- **性能回归改用真实负载**。上一版我推测 300ms 尖峰来自「日志批刷」，
  这轮把它测实了 —— 成因是 **CPU 被压满后的调度等待，不是代码路径**：

  | 输出强度 | daemon CPU | `list health` 最大 |
  | --- | --- | --- |
  | 极端洪泛（3 会话无 sleep echo 循环） | 200–390% | **314ms** |
  | 中等强度（3 会话每 5ms 一行） | 2% | **8.6ms** |
  | 真实 claude-acp 单会话对话 | 0.0% | **0.4ms** |

  这也解释了上一版调 500ms/2s 阈值为何对尖峰无效 —— 延迟根本不在那条路径上。

### Added
- `scripts/e2e-perf.sh`：以真实强度（3 会话 × 每 5ms 一行）做回归，
  门限 `list health` 最大 ≤ 60ms。实测 5.6ms。Fixtures 88 条。

### Note（一个明确的取舍）
- **不再针对那个尖峰优化**。它只在人为把机器 CPU 打满时出现，
  真实使用碰不到；继续调参只是拿真实场景的性能去换虚构场景的数字。
  脚本注释里写明了为什么不用极端洪泛做基准。

## [0.9.39] - 2026-12-14

### Changed
- **成果计数重解析下限 2s**。原逻辑「事件序号一变就重解析」在高频轮询 +
  高速输出时会做大量无谓解析。现在要求「序号变化且距上次解析 ≥2s」。

### Verified（性能基线回归复测）
70+ 轮改动后重新实测，**四项核心指标全部仍成立**：

| 指标 | 基线记录 | 本轮实测 |
| --- | --- | --- |
| daemon 空闲 | 0.0% | 0.0% / 4.8 MB |
| 桌面空闲 | 0.4% / ≈95 MB | 0.0–0.1% / 92 MB |
| TUI 空闲 | 0.0% | 0.0% |
| Web | 无长任务 / 堆 ≈1 MB | 0 长任务 / 1 MB / 161 节点 |
| `list health`（40 会话） | 0.5ms | 中位 0.0ms / 最大 11.7ms |

### Note（一次没达成的优化，如实记录）
发现洪泛输出下 `list health` 有约 200ms 的**瞬态尖峰**（20 次里 1 次）。逐步排除：
1. 不是成果计数解析 —— 实测每会话仅 1.95ms
2. 不是连接开销 —— 复用单连接结果相同
3. 不是持续退化 —— 洪泛结束立即回落 0.9ms

→ 归因于日志批刷/压缩的一次性开销。**2s 阈值的改动没有消除这个尖峰**
（先试 500ms 反而测到 242ms），它只是减少无谓重解析。不夸大效果。

## [0.9.38] - 2026-12-14

### Added
- **桌面显示插件与已配对设备**（补齐上一版如实标注的两个待做项）。
  - `A` 运维面板显示 `[plugins]` 与 `[devices]`，读取失败标红、空态灰显
- **命令可达性 16 项 × 4 端全绿**。上一版在门禁里注释掉的那两行
  恢复为真实检查。

### Verified
- `plugins ok: true`、`devices ok: true`；桌面启动 354ms。

### Note
- **一次自我误判**：一开始用同一个 socket 连接连发 `plugins`/`peers`/`devices`，
  三条都返回 `"plugins": []`，我一度以为是 daemon 的分支复制粘贴 bug。
  换成每条新建连接后结果全对 —— **是我的探测脚本复用连接导致响应错位**。
  教训：探测多命令时每条单独连接，别复用缓冲区。

## [0.9.37] - 2026-12-14

### Added
- **桌面自检面板与诊断包导出**（出问题时的第一入口，此前只有 CLI 有）。
  - `A` 运维面板自动拉 `doctor`，按状态着色（fail 红 / warn 黄 / ok 灰）
  - `D` 键导出诊断包到临时目录（2.5 KB 聚合 JSON，13 个字段）
- 可达性门禁从 12 项扩到 16 项。

### Verified
- doctor 返回 10 项检查；诊断包 13 个 key、`ok: true`；桌面启动 132ms。
- **穷举测试第 6 次拦下遗漏**：新增的 `D` 是裸绑定，立刻报
  「这些单字母绑定未加入 reserved_letter: ['D']」。

### Note
- **结构性缺口仍在**：桌面只有 19 个 `Request`，而 CLI 有 51 个子命令 ——
  约 35 个能力桌面不可达。本轮补了最要紧的两个（doctor / diagnostics），
  `plugins`（插件列表）与 `pair`（多设备配对）仍无入口。
  我没有把它们写进矩阵假装通过，而是在 `check-reachability.sh` 里注释掉并注明原因 ——
  **门禁应当反映现状，不是粉饰现状**。
- 一次返工：`git checkout` 单文件时把本轮未提交的 `Doctor` 变体一起回退了。
  教训：回退前先确认该文件里本轮有哪些增量。

## [0.9.36] - 2026-12-14

### Added
- **命令可达性门禁**（`scripts/check-reachability.sh`，12 项能力 × 4 端，接入 check-docs）。
  把「我的自查总是只跑 CLI」这条反思变成机制：
  枚举 daemon 的 50+ 命令后按「用户能不能在该端触发」判定，不按命令名
  （桌面用 `CreateSession` / `SendRaw` 等别名调底层命令，只看字符串会误判）。

### Fixed（门禁查出）
- **`prune`（清理已退出会话）只有 CLI 有**。磁盘写满会让 daemon 静默失败
  （本项目踩过 3 次），这个能力对图形界面用户同样重要。
  - 桌面：`A` 面板加「清理已退出会话」按钮 + `Request::Prune`
  - Web：`#prune-btn`
  - TUI：`--prune [N]`
- **TUI `--prune` 报 `Device not configured`**：它被放在 TUI 初始化之后，
  而 prune 是纯命令行操作不需要 tty。移到任何初始化之前即可。

### Verified
```
桌面路径 prune keep=20：25 → 20（removed=5）
TUI --prune 3：8 → 3（removed=5）
```
- 顺带修 3 处写错的标志串（`--all` / `ApprovalResolved` / `approval-policy`），
  它们有功能只是字符串不匹配。

## [0.9.35] - 2026-12-14

### Fixed
- **历史会话只有 CLI 能看**。第 69 轮为「重启后看不到已退出会话」加了 `list --all`，
  但**只加在 CLI 上** —— TUI / 桌面 / Web 三端都没有入口。
  对图形界面用户来说，那个修复等于不存在。
  - **TUI**：`--all` 参数（`RunOptions.include_history`）
  - **桌面**：`H` 键切换 + `Request::SetHistory`
  - **Web**：`#session-all` 复选框，列表里给历史会话打「历史」标签

### Added
- `check-hints.sh` 从 5 类扩到 **9 类**（新增断连提示、审批提示、审批改动摘要、
  历史会话可见）。**扩完立刻查出上面这个缺口。**

### Verified
- `list --all` 实测返回历史会话（`exit=0`）。
- 一次自我误判：中途看到 `all=True` 返回 0 条，以为合并逻辑丢失；
  加调试后发现是**我 pkill 太快**、meta 还没落盘。功能本身一直是对的。

## [0.9.34] - 2026-12-14

### Added
- **用户提示一致性门禁**（`scripts/check-hints.sh`，5 类 × 3 端，接入 `check-docs`）。
  `check-parity` 只管「有没有入口」，这个管「提示对不对」——
  上两轮发现的问题（信任页提示错、退出后只说 I/O error、中断键提示错、
  静默提示只有 TUI 有）都属于「Chorus 知道真实情况，但告诉用户的是另一件事」。

### Fixed（门禁立刻查出的两处）
- **Web 壳完全没有信任/登录提示**。TUI 与桌面都走 `chorus_core::prompt`，
  Web 是 JS 所以整套逻辑缺失 —— 用户在 Web 上遇到信任页完全不知所措。
  - 用 JS 实现同一套判断：`detectPromptHint` / `looksLikeLoginUrl` / `extractHintUrl`
  - 渲染到 `#prompt-hint`
- **桌面 `Cmd+Shift+U` 复制「第一个 URL」**，屏幕同时有文档链接时会复制错。
  改用共享的 `chorus_core::prompt::extract_url`（优先登录链接）。

### Verified
```
信任页 → "agent 在询问是否信任目录：用 ↑/↓ 选中「Yes」后回车（Esc 会取消退出）"
登录页 → "agent 需要登录：在浏览器打开 https://example.com/loginDeepControl?challenge=abc"
```
两处文案与 TUI/桌面完全一致（CDP 实测）。
- 反向验证：改动任一标志立刻报错。
- E2E：`web-prompt-hint-ok`

## [0.9.33] - 2026-12-14

### Fixed
- **多 URL 时选错登录链接**。`extract_url` 只按**长度取最长**：屏幕同时有
  `cursor.com/loginDeepControl?challenge=…`（登录）与
  `code.claude.com/docs/…`（文档，更长）时，选中的是文档链接 ——
  用户复制后根本登不进去。
  修复：优先「像登录链接」的 URL，同类/同非登录链接时才比长度。
- **静默提示只有 TUI 有**。实测 claude 卡死 10 分钟，TUI 正确显示
  「已静默 7m50s · agent 可能已卡住」，而**桌面和 Web 完全看不出异常** ——
  用户只能以为是自己操作没生效。
  - 桌面补 `quiet_suffix()`（20s 起提示、180s 起警示），渲染进状态栏
  - Web 补 `#quiet-hint` 容器 + `renderQuiet()`，按屏幕判断中断键

### Verified
- 单测 +2（登录链接优先于更长的文档链接、无登录特征时仍取最长），216 → 218。
- E2E：`desktop-quiet-hint-ok` / `web-quiet-hint-ok`
- Web 实测：静默 25s 正确显示「已静默 25s」

### Note
- 测试字符串用 `\` 续行导致空格数与真实场景不同，误判修复无效 —— 换成 `concat!` 后通过。
- Web 计时初版放在 `render()` 里被高频调用反复重置（`elapsed` 永远 2s），
  改到**事件处理**里按「输出是否真的增长」刷新。

## [0.9.32] - 2026-12-14

### Fixed
- **三处提示与实际不符**（完整走一遍真实任务时发现）。
- **信任提示与屏幕矛盾**：屏幕写 `Enter to confirm · Esc to cancel`，
  状态栏却写「按 i 输入回答后回车（如 1/2 或 y）」—— 按提示操作会失败。
  根因：`trust_hint()` 硬编码了输入式作答，而 claude 是方向键式。
  修复：按屏幕文本区分（含 `enter to confirm` → 提示 ↑/↓ 选择）。
- **会话退出后输入报「I/O error」**：Esc 取消信任页导致会话退出后，
  再 `send` 返回 `Input/output error (os error 5)`，用户不知道发生了什么。
  修复：识别 EBADF/EIO 时先查状态，回
  「该会话已退出（exit=1），无法再输入。用 `resume …` 继续，或用 `create` 新建」。
- **卡住时提示的按键是错的**：状态栏建议「可 Ctrl+C 中断」，
  而 claude 屏幕写的是 `esc to interrupt`（实测 Ctrl+C 无效）。
  修复：新增 `prompt::interrupt_key_hint()`，按屏幕判断是 Esc 还是 Ctrl+C。

### Verified
- 状态栏从「可 Ctrl+C 中断」变为「可 Esc 中断」，与屏幕一致。
- 单测 +2（中断按键跟随屏幕、信任提示与 UI 形态匹配），测试数 214 → 216。

### Note
- 本轮 claude 又一次卡死（CPU 0%、0 个 TCP 连接、10 分钟无输出）。
  **Chorus 的静默判读是准确的** —— 问题在 claude 侧。

## [0.9.31] - 2026-12-14

### Fixed
- **重启后已退出的会话被误标为 interrupted**。长跑后 `kill -9` daemon 再重启，
  `exit=0` 的会话变成了 `interrupted`，用户会以为它被异常中断。
  - 根因与上一版 prune 完全同源：`recover_interrupted` 也**只看日志里的 `SessionExited`**，
    而日志压缩已把它丢掉；`meta.exit_code = 0` 明明写着却没被读
  - 修复：抽出 `persisted_exit_code()`，`recover_interrupted` 与 `prune` 共用
- **重启后已退出会话在 `list` 里彻底消失**。内存为空，只有 interrupted 会被重新装载，
  已退出的会话不可见但日志还在 —— 用户会以为"会话丢了"。
  - 修复：`list` 支持 `all: true`，从磁盘 `*.meta.json` 补出历史会话并标 `historical`；
    CLI 加 `--all`

### Verified
```
重启后 list      → alive interrupted（正确）
重启后 list --all → alive interrupted + bulk exit=0（历史可见）
```
- E2E：`restart-recovery-ok`

### Note
- 同一个坑**第 3 次**：改完源码没 rebuild 就测，读到旧二进制
  （`chorus-daemon` 02:45 早于源码 02:58），一度以为修复无效。

## [0.9.30] - 2026-12-14

### Fixed
- **磁盘泄漏：压缩后的会话永远回收不掉**。压测（6 个会话各输出数十万行）发现
  `prune --keep 1` 返回 `removed=0`，一个都删不掉，磁盘只增不减。
  - 三层根因：`prune` 靠日志里的 `SessionExited` 判定退出 →
    日志压缩（4 MiB 触发、只留尾部 1 MiB）把它一起丢了 →
    `meta.json` 里**根本没存 `exit_code`**，无从旁证
  - 高强度输出的会话因此永远"看起来在运行"，永久滞留
  - 修复：`SessionMeta` 增加 `exit_code`（退出时写入），
    `prune` 的退出判定改为「内存状态 / meta.exit_code / 日志事件」三者任一
- 实测修复后：`meta exit_code=0`、`prune --keep 1 → removed=2`、日志目录 6 → 1。

### Verified（压测结果）
| 指标 | 结果 |
| --- | --- |
| daemon 内存（60 万行输出） | 72 → 84 MB，**无线性增长** |
| 单会话日志 | ~16 MB → **1.0 MB**（压缩生效） |
| `results` 压缩标记 | `log_truncated: true`、`tail_bytes: 65536` |
| 空闲 CPU | 0.0% |

- E2E：`prune-after-compaction-ok`

### Note
- 同一个 shell 坑**第 4 次**：`echo "…（removed=$removed）"` 里中文括号紧邻变量名，
  被解析成变量 `removed：` → `unbound variable`。必须写 `${removed}`。

## [0.9.29] - 2026-12-14

### Added
- **冲突解决路径**（`--take-theirs`）。上一版修好了「冲突只回滚自己」，
  但冲突后**只报错、不给出路**：用户拿着一个还有 `3.0` 的 worktree，不知道下一步做什么。
  - 报错里补上主仓库状态（是否还有已暂存的先前合并）与 worktree 绝对路径
  - 给出三条出路：手动对齐后重合并 / `worktree-status` 看差异 / 直接采用该版本
  - `worktree-merge --take-theirs`：冲突时直接用 worktree 版本覆盖主仓库
    （「以这个 agent 的版本为准」是最常见的诉求，不该逼用户去 rebase）

### Fixed
- **重复合并误报失败**：worktree 改动已提交后再次合并，`git commit` 报
  `nothing to commit` 但写在 **stdout**，代码只查 stderr → 误报「git commit 失败」。
  改为同时检查两路输出。
- **`--take-theirs` 覆盖 0 个文件**：原本用 `status --porcelain` 找差异，
  但此时改动已 commit、工作区干净 → 拿到 0 个文件。
  改为用 worktree commit 的 parent 做 `diff --name-only`。

### Verified
```
--take-theirs → 已用 worktree 版本覆盖主仓库 1 个文件（冲突放弃，改动已暂存）
主仓库 return "3.0"（正是 worktree 的版本）
重复合并 → worktree 没有改动，无需合并
```
- E2E：`worktree-take-theirs-ok`

## [0.9.28] - 2026-12-14

### Fixed
- **冲突回滚越界，会抹掉其他 agent 的成果**（数据丢失）。
  真实场景：两个 claude-acp 会话把同一行 `return "1.0"` 分别改成 `"2.0"` 与 `"3.0"`。
  - 合并 A 成功（主仓库 `2.0`），合并 B 正确报冲突
  - **但冲突后主仓库退回 `1.0`** —— A 已合并的 `2.0` 被一起抹掉
  - 根因：冲突分支里无脑 `git reset --hard`，把整个工作区+暂存区清零，
    连之前成功合并的改动也一起撤销
  - 修复：cherry-pick 前用 `git stash create` 记录快照；冲突时先
    `reset --hard HEAD` 清掉这次尝试，再 `stash apply --index` 恢复快照 ——
    只撤销「本次」，不动「之前」

### Verified
| | 修复前 | 修复后 |
| --- | --- | --- |
| 冲突后主仓库 | `1.0`（A 的成果丢失） | **`2.0`（保住）** |
| 冲突标记残留 | 0 | 0 |

- E2E：`worktree-conflict-scoped-rollback-ok`

## [0.9.27] - 2026-12-14

### Fixed
- **并行工作流走不通**：两个 agent 在各自 worktree 改同一文件的**不同函数**，
  合并 A 后主仓库变成 `M  app.py`（已暂存），再合并 B 被
  「主仓库有未提交改动，拒绝合并」挡住。
  - 这条检查的**设计意图是对的**（不把用户正在做的事卷进来），
    但它把**工具自己刚留下的暂存改动**也当成用户改动
  - 先独立验证 git 本身行为：在已暂存改动上跑 `git merge --no-commit --no-ff`
    **成功**，两处改动同时保留 —— 所以拒绝是过度保守
  - 修复：只拒绝「工作区仍有改动（第二列非空）」或「未跟踪文件」，纯暂存状态放行

### Verified
- 真实并行实测（两个 claude-acp 会话，同一仓库不同 worktree）：
  ```
  A 的 worktree: greet → "hello, world"，farewell 未动
  B 的 worktree: farewell → "goodbye"，greet 未动
  先后合并 → 主仓库同时包含两处改动
  ```
- E2E：`worktree-sequential-merge-ok`

### Note
- CLI 用法差异：`worktree-merge` 的会话 id 是**位置参数**，不接受 `--session`。
  我一开始传错，误以为 daemon 有问题。

## [0.9.26] - 2026-12-14

### Added
- **真实 agent 完整闭环的 E2E**（`real-agent-fix-ok`）：agent 改代码 → 跑测试 → 测试真通过。
  流程：建一个 `add(a,b)` 写成 `a - b` 的仓库 → 启动 claude-acp → 派活 →
  逐条批准（Edit 含 diff / Bash）→ 断言文件真改且测试由失败转通过。

### Changed（认知修正）
- **前几轮「真实 agent 干不了活」的判断是错的**。真实原因是：
  **ACP 会请求审批，而我从未批准**，agent 一直卡在等待。
  审批 diff 功能（v0.9.12–v0.9.13 做的）正是在这个环节发挥作用：
  ```
  -     return a - b
  +     return a + b
  ```
- **codex 不适合作为端到端测试载体**：它一启动就自动 `npm install -g @openai/codex`
  自更新，按 enter 本意是「跳过更新」却触发了更新，卡两分钟以上；也没有跳过检查的参数。

### Verified
- 闭环实测：`git status` 显示 `M calc.py`，`test_calc.py` 输出 `PASSED: 2 tests`，
  `export-results` 可正常导出。

## [0.9.25] - 2026-12-14

### Fixed
- **「agent 需要登录」是误报**。这是在跑真实任务（让 claude 修一个失败的测试）时发现的：
  状态栏显示「需要登录」，但屏幕上**没有任何登录提示**。
  - 根因：`status_line()` 只要缓冲区里找到 URL 就无条件显示「需要登录」
  - claude 的账单说明里带了一个普通文档链接
    `https://code.claude.com/docs/en/auto-mode-classifier-billing`，
    见到 URL 就喊登录 —— 误报
  - 修复：新增 `prompt::looks_like_login_url`，只有链接含
    `login` / `signin` / `authorize` / `oauth` / `/auth` / `sso` /
    `device-code` / `challenge=` / `redirect_uri` 之一时才认定为登录链接
- 修复后同一会话状态栏变为「已就绪（已静默 9m27s · agent 可能已卡住）」——
  既准确，又给出了更有用的信息。

### Verified
- 单测 2 个：文档链接不误报（3 例）、真实登录链接能识别（4 例）。测试数 212 → 214。

### Note
- 真实任务本身**没有完成**：claude 卡在 `Bash(...) Waiting…`（它自身状态问题），
  208 秒未产出。但过程中的这个误报是 Chorus 的真实缺陷，值得单独修。

## [0.9.24] - 2026-12-13

### Fixed
- **daemon 崩溃时桌面静默冻结**。`kill -9` daemon 后，worker 只做
  `eprintln!("desktop worker list failed")` 然后不停重试 ——
  **不通知界面**。用户看到的画面冻结在最后一次成功抓取的状态，
  会以为是自己操作卡住或程序死了。
  - 断连时写入快照 notice 并 publish，状态栏显示
    「daemon 连接断开（Broken pipe (os error 32)），正在重连…」

### Verified
- 实测（`CHORUS_DESKTOP_DEBUG=1`）确认 notice 确实发布到 UI。
- E2E：`daemon-disconnect-hint-ok`（起会话 → 开桌面 → `kill -9` daemon → 断言记录断连）。

### Note
- 一次自我误判：我先在 stderr 里找「daemon 连接断开」没找到，以为没生效；
  实际 notice 只进 UI 状态、不写日志 —— 是**我找错了地方**。

## [0.9.23] - 2026-12-13

### Fixed
- **「agent 没安装」的错误信息把整条 PATH 灌给用户**。
  `portable-pty` 会把完整 PATH 与每个失败候选拼进错误，一串几十个目录：
  ```
  spawn failed: Unable to spawn x because:
  No viable candidates found in PATH "/Users/…/.cargo/bin:/opt/homebrew/bin:…"
  ```
  真正的信息只有「找不到这个程序」。现在收敛为可操作提示：
  ```
  无法启动 `nonexistent-agent`：可执行文件不在 PATH 中。
  请先安装它，或用 `chorus-cli agents` 检查是否被识别；也可以直接传绝对路径作为 --program。
  ```
  只在错误来自 portable-pty 的解析失败时改写，其它 spawn 错误原样透传。

### Verified
- E2E：`spawn-error-ok`（含「不在 PATH 中」、不含 `viable candidates`、总长 < 400 字符）。
- 顺带确认桌面空态：无会话时有引导文案与「新建会话（N）」按钮；
  无 daemon 时自动拉起（首次 482ms / 再次 103ms）。

## [0.9.22] - 2026-12-13

### Fixed
- **`chorus-daemon --help` 报「未知参数」**。这是新用户必经的第一步（先起 daemon），
  却连用法都看不到，只能去翻 README 猜参数。现在输出完整用法：
  传输选项、常用选项、以及本地壳 / Web 壳两组完整示例。
- **token 从哪来完全没说清**。文档写 `--token <token>`，新用户会以为有生成命令。
  实际是**自己随便设一个字符串**，壳用同一个值连。两处改进：
  - `--help` 明确写「自己设定任意字符串，不是自动生成的」，
    并给出 `--token mytoken` → `?token=mytoken` 的对应示例
  - Web 页面遇到 `unauthorized` 时给出可操作提示：
    「token 由启动 daemon 时的 --token 指定（例如 --token mytoken），
    浏览器地址里要用同一个值：?token=mytoken」
    此前只有一句 `错误: unauthorized`

### Verified
- CDP 实测：错误 token 时状态区显示上述完整提示。
- E2E：`daemon-help-ok`（退出码 0、含 `--token` 说明与 `mytoken` 示例）。

## [0.9.21] - 2026-12-13

### Fixed
- **CLI 看输出是乱码堆叠**（用发布包从零走上手文档时发现）。
  `snapshot` 与 `tail` 输出的是**原始 PTY 字节流**，其中大量光标移动序列
  在真实终端里表现为：
  ```
  [2GAccessing[12Gworkspace:
  [2G/private/tmp/ux
  [2GQuick[8Gsafety[15Gcheck...
  ```
  CLI 是最基础的使用方式，新用户大概率先敲这条命令 —— **第一印象就是坏的**。
  - `tail` 新增 `--screen`：用终端仿真器渲染**当前屏幕**再输出
  - 保留原流式语义（不加 `--screen` 仍是原始流转发，适合管道/自动化）

### Changed
- `docs/getting-started.md` 的「看输出」改用 `tail --screen`，
  并明确写出「`snapshot` 与不带 `--screen` 的 `tail` 是原始字节流，直接看会是乱码」。

### Verified
- E2E：`cli-tail-screen-ok`（输出不含控制序列且含可见字符）
- 附带确认：TUI 一直是正确渲染的（`--snapshot` 走仿真器），问题只在 CLI 路径。

## [0.9.20] - 2026-12-13

### Added
- **存储统计暴露磁盘剩余空间**。`storage` 命令此前只有会话数与占用字节，
  没有「还剩多少」。而磁盘写满会让 daemon **静默失败** —— 本项目已经踩过 3 次
  （`target/debug/build` 累积到 67 GB，导致 E2E 报出各种看似无关的失败）。
  - `storage` 新增 `disk_free_bytes`
  - 桌面 `A` 运维面板显示：`N 个会话 · 占用 X · 磁盘剩余 Y`
  - 同时补上 `human_bytes`（B/KB/MB/GB）

### Verified
- E2E：`storage-disk-free-ok`（实测返回剩余 29 GB）
- 桌面实测启动 `384ms`

### Note
- 这轮没有新增按键 —— 复用上一版的 `A` 运维面板，
  因此穷举测试没有触发（它在新增裸绑定键时才发挥作用）。

## [0.9.19] - 2026-12-13

### Added
- **桌面壳审批策略面板**（`P` 键）。上一版补齐了审计，这轮补安全相关的第二项：
  哪些工作区前缀可以**自动通过**工具审批。
  - 面板列出当前前缀；输入框输入后 `Enter` 添加，点击行删除
  - `Request::PolicyList` / `Request::PolicyToggle` 两个 worker 分支
  - 增删都会写审计（上一版补的 `record_security_audit`）

### Verified
- E2E：`policy-toggle-ok` —— allow 后出现在 list，deny 后消失。
- **穷举测试第 5 次拦下遗漏**：新增的 `P` 是裸绑定，测试立刻报
  「这些单字母绑定未加入 reserved_letter: ['P']」。

### Note
- 一次自我误判：我最初用脚本连续对**同一前缀**先 allow 再 deny，
  结果 `policy` 变成 `[]`，一度以为策略没生效。实际是 deny 把它删掉了 ——
  用 CLI 单独验证才看清。**测试写法错误会伪装成产品缺陷。**
- 一次脚本编辑事故：把 `kill` 与 `echo` 移进 Python heredoc 内部，
  导致 E2E 超时；修正 heredoc 边界后恢复。

## [0.9.18] - 2026-12-13

### Fixed
- **安全审计实际是空的**（两层原因，都不是笔误）：
  1. **写入缺失**：`audit.log` 只记录**插件加载**。策略变更、设备配对、分享创建
     **完全没有审计记录** —— 对大多数用户审计面板永远是空的。
     现补上 `record_security_audit`：`approval-policy` 的 allow/deny 会写盘。
  2. **读取用错来源**：`audit()` 读的是**启动时装载的内存副本**，
     之后追加到文件的内容看不到。改为以磁盘 `audit.log` 为准。
  3. 顺带修 `unified` 转换：它把每条记录都改写成 `source: "plugin"`，
     策略记录的真实来源被覆盖。
- **审计字段约定**：`action` 只放动作名，其余进 `detail`。我最初把
  workspace 拼进 `action`（`allow workspace=/tmp`），被跨壳审计比对 E2E 抓到不一致。

### Added
- 桌面壳 `A` 键打开安全审计面板。桌面此前**没有任何运维能力**
  （`Request` 枚举只有 13 个变体，`policy`/`doctor`/`config`/`plugins`/`audit`/`storage`
  在桌面代码里出现次数全为 0，而 TUI 与 Web 都有）。
- E2E：`audit-write-ok`（策略变更写入并可查询）。

### Note
- **诊断工具也会误导**：我用裸 socket 调 `{"cmd":"audit"}` 得到 `unified: 0`，
  一度以为是产品问题；实际是 CLI 的 `audit` 需要 `--unified`，脚本没走那条分支。
- 磁盘第 3 次写满（`target/debug/build` 67 GB），清理后恢复 35 GB。

## [0.9.17] - 2026-12-13

### Added
- **TUI 分享链接**（`S` 键）。TUI 此前**完全没有**分享功能（`grep -c share` = 0），
  而 Web / 桌面 / CLI 都有。实测生成真实链接：
  ```
  分享链接（24h）: http://127.0.0.1:53381/share/95df26e5f50088b2aa28e1d9376d9d1b
  ```
- **Web 中断入口**（`#interrupt` 按钮）。Web 此前只有 `interrupted` 状态显示，
  没有中断入口。
  - 按 **Ctrl+C 语义**发送 `\u0003`（与终端一致），而不是直接 kill 进程
  - **破坏性操作二次确认**：首次点击按钮变「再点确认中断」，3 秒内再点才执行
  - 实测：`首次点击 → 再点确认中断`，`二次点击 → 会话已退出 code=1`

### Verified
- E2E：`tui-share-ok` / `web-interrupt-ok`
- **跨端能力矩阵现为 0 处缺口**：
  ```
  ok   跨端能力对齐（9 项 × 3 端，其中 0 处为已声明缺口）
  ```

### Note
- 提交时把 TUI 与 Web 的改动混在一个 `feat(tui)` 里（scope 只能有一个）。
  内容完整，但提交信息不够准确 —— 记下来提醒自己：跨端改动应分开提交。

## [0.9.16] - 2026-12-13

### Added
- **跨端能力对齐检查**（`scripts/check-parity.sh`，接入 `check-docs` 与 CI）。
  前四版（v0.9.12–v0.9.15）补的都是同一类缺口：某端有、另一端完全没有，
  而 89 组 E2E 一直全绿 —— 因为它们只验单端内部一致，**不验跨端对齐**。
  - 矩阵：`能力名 | TUI 标志 | 桌面标志 | Web 标志`，标志写成 `文件:字符串`
    （`grep -F` 精确匹配）
  - 某端**确实没有**该能力时写 `-`，计为「已声明缺口」——
    缺口不会被无视，也不会伪装成通过
  - 共 9 项能力 × 3 端

### Found（本轮新查出的 2 处真实缺口）
| 能力 | 缺口 |
| --- | --- |
| 分享链接 | **TUI 完全没有**（`grep -c share` = 0） |
| 会话中断 | **Web 没有入口**（只有 interrupted 状态显示，没有中断按钮） |

### Verified
- 反向验证：把 Web 的 `worktree-merge` 标志改成不存在的串 → 立刻报
  `FAIL worktree 合并：Web 缺少入口`；恢复后通过。
- 过程中**修正了 6 处凭记忆写错的标志串** —— 矩阵必须对着真实代码填，
  凭印象写会得到大量假失败。

### Note
- 两个 shell 坑（同类第 3 次）：CJK 紧邻变量名必须 `${var}`；
  heredoc 加引号（`<<'X'`）会阻止 `${VAR}` 展开。

## [0.9.15] - 2026-12-13

### Added
- **Web 壳的 worktree 合并入口**（三端对齐的最后一块）。Web 与上一版的桌面一样，
  只有 worktree **创建**入口却没有合并入口。
  - `#worktree-preview` / `#worktree-merge` 两个按钮 + `#worktree-status` 状态行
  - `renderWorktreeStatus` / `renderWorktreeMerged`（daemon 不回显请求 id，
    按返回字段区分：`files` → 预览，`message`/`error` → 合并结果）
  - 主仓库路径从 worktree 路径推导（去掉 `/.chorus/worktrees/<name>`）
- 实测（CDP 点击真实按钮）：
  ```
  预览：1 个文件改动（1 file changed, 1 insertion(+), 1 deletion(-)）
  确认：已合并 4569acf…（改动已暂存到主仓库，未自动提交）
  主仓库 a.py 确实变为 v = 999
  ```
- E2E：`web-worktree-merge-ok`。

### Note
- **同一个坑第 4 次**：改完 HTML 直接测试，页面始终没有绑定 ——
  因为 `web.rs` 用 `include_str!("../web/index.html")` 把页面**编译进二进制**，
  我测的是旧 daemon。重新 `cargo build` 后立刻正常。
- worktree 合并入口至此三端齐全：TUI `W` / 桌面 `W` / Web 按钮。

## [0.9.14] - 2026-12-13

### Added
- **桌面壳的 worktree 合并 UI**。逐端对比发现一个「功能只做了一半」的缺口：
  `--worktree` 在桌面有创建入口，但**改完怎么合并**在主力界面完全没有 ——
  TUI 有 `W` 键，桌面只能敲 CLI 命令。
  - `Request::WorktreeStatus` / `Request::WorktreeMerge` 两个 worker 分支
  - `W` 键**两段式**（与 TUI 一致，避免误合并）：
    第一次预览改动（状态栏显示「N 个文件改动（shortstat）」），**再按一次**才真正合并
  - 主仓库路径由 worktree 路径推导（`<repo>/.chorus/worktrees/<name>` → `<repo>`）
  - 设置了 `CHORUS_VERIFY_CMD` 时合并自动带上校验（失败自动回滚）
- 单测 2 个（预览判定「有改动」才进入待确认、worktree 路径推导），测试数 210 → 212。

### Verified
- **穷举测试第三次发挥作用**：新增的 `W` 是裸绑定，测试立刻报
  「这些单字母绑定未加入 reserved_letter: ['W']」。
  该测试自 v0.9.7 加入以来已拦下 `N`、`d`、`W` 三次遗漏。
- 桌面实测启动 `428ms`。

## [0.9.13] - 2026-12-13

### Fixed
- **Web 壳的审批 diff 被压成一行**。上一版修了桌面壳，本轮查 Web 发现同构缺陷：
  Web 把整段 `detail` 拼进一行状态文本，`log()` 只写 `#status.textContent`，
  换行天然丢失：
  ```
  需审批: … · 新增 …（0 → 2 行） + hello + world tool=Write id=0
  ```
  用户看不出哪行是新增、哪行是元信息。
  - 新增 `#approval-detail` 容器 + `renderApprovalDetail(detail)` 逐行渲染
    （`+` 绿 / `-` 红 / 其他灰），状态栏只保留**首行摘要**
  - 审批结论后清空并隐藏

### Verified
- CDP 读取真实 DOM 确认：
  ```
  lines: ["新增 …（0 → 2 行）" 灰, "+ alpha" 绿, "+ beta" 绿, "tool=Write id=0" 灰]
  status: 只含摘要
  ```
- E2E：`web-approval-detail-ok`（检查容器、渲染函数、`+` 着色三处）。
  第一版用 HTTP 抓页面 —— 失败，因为 daemon 未指定 `--static-dir` 时不提供页面；
  改为检查源文件本身。

### Note
- **同一缺陷的第三个端**：TUI（v0.8.3 已有）→ 桌面（v0.9.12 补）→ Web（本版补）。
  三端 UI 技术栈完全不同（ratatui / GPUI / DOM），但「多行数据被压平」重复出现两次。
  这类问题单测抓不到，只能逐端对比。

## [0.9.12] - 2026-12-13

### Fixed
- **桌面壳审批时看不到 diff**。TUI 早就有 `d` 键展开「待审批改动」，
  而桌面壳的 `approval_detail` 字段**只在快照里存着、从未同步到 UI 状态**
  （`grep` 找不到赋值语句），更没有渲染入口 ——
  桌面用户批准写文件时只能看到「需要你确认 · Write /path」。
  - `poll()` 补上 `assign_changed!(approval_detail, ...)`
  - `d` 键切换「待审批改动」面板（`+` 绿 / `-` 红着色，最多 20 行）
  - 审批结论后自动收起

### Verified
- **上一版加的穷举测试当场又抓到问题**：新增的 `d` 是裸绑定，测试立刻报
  「这些单字母绑定未加入 reserved_letter: ['d']」。换成手工列举我会再次漏掉。
- 单测 2 个（面板守卫、预览取行与 `+` 前缀）。桌面实测启动 `500ms`。
- 测试数 208 → 210。

### Note
- 本轮一度把测试数写成 211（多算了 1），`check-docs` 立刻报
  「文档=211 实际=210」—— 数字门禁也起了作用，没有让错误数字进仓库。

## [0.9.11] - 2026-12-13

### Fixed
- **另外三个输入框同样缺光标与中间编辑**。上一版修完主输入框后按「同类审计」继续查，
  发现命令面板、全局搜索、输出过滤的筛选框**都有同一个问题** ——
  只有尾部追加与尾部退格，左右方向键未绑定。
  - 这次没有逐个再补，而是抽出可复用结构 `LineEditor { text, cursor }`
    （`crates/chorus-desktop/src/line_edit.rs`），三个筛选框的字段直接换成它
  - 补齐 `←`/`→`/`Home`/`End`/`Delete`
  - **渲染也修了**：原先把光标标记 `▌` 永远画在末尾，与真实插入点不符；
    新增 `render_with_cursor(text, cursor)` 按真实位置渲染

### Added
- 单测 6 个：中间编辑 / 边界安全 / CJK 按字符编辑 / 光标标记位置（含越界夹紧），
  测试数 202 → 208。桌面实测启动 `483ms`。

### Note
- **方法论**：同类缺陷出现**第二次**时就该抽公共结构，而不是第三次再补。
  上一版修主输入框时若直接抽 `LineEditor`，本轮的三个重复问题就不会存在。

## [0.9.10] - 2026-12-13

### Fixed
- **输入法候选窗不跟随光标**：上一版 `bounds_for_range` 返回整行范围，
  候选窗永远贴在输入框一边。
  - `ImeInputElement::prepaint` 现在把排版几何（元素 bounds、行高、
    **每个字节位置的 x 偏移**）写回 `Desktop.ime_geometry`
  - `bounds_for_range` 用它换算精确矩形，垂直范围取「当前行」而非整个输入区
  - 首帧尚未 prepaint 时退化为整行（不影响功能）
- **不支持鼠标点选定位**：`character_index_for_point` 原先直接返回 `None`。
  现在用 x 偏移反查最近的字节位置，再经 `floor_char_boundary` 退到字符起点
  （避免在中文/emoji 中间切出半个字符）。

### Added
- 单测 4 个：`x_for_byte` 越界夹紧 / 空偏移表返回 0 /
  `floor_char_boundary` 对多字节与 ASCII 的行为（测试数 198 → 202）。
- 桌面实测启动正常：`window opened in 531ms`。

### Note
- 至此桌面输入框的三层问题都补齐了：**吞字符**（v0.9.5/0.9.7）→
  **粘贴与光标**（v0.9.6）→ **系统输入法**（v0.9.8/0.9.9/本版）。

## [0.9.9] - 2026-12-13

### Added
- **桌面壳真正接上系统输入法**。上一版只做了 UTF-16 换算与组字语义，输入法仍不工作。
  本轮补齐最后一块：
  - **关键约束**：GPUI 的 `window.handle_input()` 内部有 `debug_assert_paint()`，
    **只能在 paint 阶段调用** —— 普通 `div` 无法挂载输入法，必须实现自己的 `Element`
  - `crates/chorus-desktop/src/ime_input.rs`：`ImeInputElement` 的
    `request_layout` → `prepaint`（shape 文本、算光标矩形、组字区加下划线）
    → `paint`（注册 `ElementInputHandler`）
  - `impl EntityInputHandler for Desktop`（8 个方法），UTF-16 与字符索引互转
  - 输入区末尾挂 1px 的 `ImeInputElement` 作为挂载点，不改变视觉布局

### Known limitation（明确写出，不假装完整）
- `bounds_for_range` 返回**整行范围**，不做字符级定位 ——
  输入法候选窗贴在输入框附近，**不精确跟随光标**
- `character_index_for_point` 返回 `None` —— **不支持鼠标点选定位**

### Verified
- 桌面启动正常：`window opened in 506ms`，无 panic
- 单测 11 个，新增 `composition_then_commit_sequence`：
  模拟中文输入法的「z → zhong → 中」完整一轮（组合、替换组字区、上屏清标记）

### Note
- 上一版删掉的两个 UTF-16 区间转换函数，本轮**因为它们真的被用到了才加回来**。
  这正是「不留备用 API」应有的状态：需要时再加，而不是先占位。

## [0.9.8] - 2026-12-13

### Added
- **中文输入法（IME）的地基**：GPUI 的 `EntityInputHandler` 是 macOS
  `NSTextInputClient` 的封装，回调里所有区间都是 **UTF-16 code unit** 索引，
  而我们的输入状态用**字符**索引 —— 没有这层换算，中文/emoji 会切出半个字符。
  - `crates/chorus-desktop/src/ime.rs`：`char_to_utf16` / `utf16_to_char` +
    `replace_range` / `commit_replacement`
  - **组字区语义**：`marked` 区间表示「输入法正在组合、尚未上屏」；
    组合中按 `Esc` **只取消组合**（不清空整段输入），组合中按 `Enter` **不作为发送**
  - 状态栏在组合中显示「输入法组合中…（Esc 取消）」
- 单测 10 个：CJK/emoji 索引换算、UTF-16 往返稳定、
  **索引落在代理对中间不切半字符**、选区替换删除、组字区覆盖、上屏清除标记、
  乱序/越界区间夹紧（测试数 187 → 197）。

### Known limitation
- **系统输入法仍未真正工作**：需要实现 `EntityInputHandler`（8 个方法，
  `bounds_for_range` 还要接入文本布局坐标；官方参考实现 746 行）。
  本轮只完成了换算层与组字语义。**中文用户请先用 TUI / Web 壳输入中文** ——
  已写入 README，不假装解决。

### Note
- 过程中删掉了两个「为将来准备」但当前无调用的区间转换函数：
  与其留着备用 API（还要 `allow(dead_code)` 绕过检查），不如真正接入时再加。

## [0.9.7] - 2026-12-13

### Fixed
- **上一版的修复漏了 5 个键**。上版修「单字母快捷键吞输入」时，我**手工列举**了
  `j/k/f/y/n/q/x` 七个键并加了守卫 —— 本轮发现 `r`（刷新）、`e`（导出）、
  `g`/`G`（滚到顶/底）、`H`（导出 HTML）同样是裸绑定，**全被漏掉**。
  用户打 `report`、`error`、`export` 时字母照样被吞。
- 补齐这 5 个键；随后**新写的完整性测试又抓到第 6 个漏网的 `N`**（搜索跳转）。
  现在 12 个单字母快捷键都在守卫内。

### Added
- 测试 `every_bare_letter_binding_is_reserved`：用 `include_str!("app.rs")` 扫描源码里
  所有形如 `"x" =>` 的裸字母绑定（排除带 `modifiers` 的组合键），
  断言每一个都在 `reserved_letter` 集合里。
- 测试数 186 → 187。

### Note
- **根因不是手误，是方法错了**：靠人列举「哪些键是快捷键」永远会漏。
  这条测试在写完后立即抓到我自己又漏掉的 `N`，证明让机器穷举才可靠。
- 本轮**没有**实现完整的中文输入法（IME）支持：GPUI 需要实现
  `EntityInputHandler`（8 个方法、官方参考实现 746 行），
  工作量超出单轮稳妥交付范围。已记入已知限制，不假装解决。

## [0.9.6] - 2026-12-13

### Added
- **桌面输入框：粘贴**。GPUI 不会自动把剪贴板送进输入框，必须显式读取 ——
  此前按 `Cmd+V` **毫无反应**。粘贴一段报错日志去问 agent 是极常见操作，
  等于这条路径完全不通。现在 `Cmd/Ctrl+V` 在光标处插入，换行保留（多行任务描述）。
- **桌面输入框：光标编辑**。此前只有尾部追加与退格：
  左右方向键**完全没有绑定**，无法在文本中间插入/删除，编辑超过一行基本不可用。
  现在支持 `←`/`→`/`Home`/`End`，渲染时在插入点显示 `▌` 标记。
- 单测 5 个：`char_to_byte` UTF-8 安全 / `cursor_line_col` 跨行定位 /
  中间插入删除 / 边界 no-op / **在中文中间插入 `X` → `中X文`**（测试数 181 → 186）。

### Note
- 编辑逻辑抽成纯函数（`edit_insert` / `edit_backspace` / `edit_delete`），
  这样能在无 GUI 环境下测试 —— 桌面方法退化为「调纯函数 + 赋值」。
- 连续两轮都在「输入通道」上找问题：上一轮是单字母吞字符，本轮是粘贴与光标。
  共同点是**这些路径没有任何 E2E 覆盖**。

## [0.9.5] - 2026-12-13

### Fixed
- **桌面壳：单字母快捷键吞掉文本输入**（严重可用性缺陷）。
  `j/k`（切会话）、`f`（成果过滤）、`y/n`（审批）、`q`（退出）、`x`（中断）
  都是**无修饰单字母**，与输入框直接冲突 ——
  用户在输入框里打 `json`、`query`、`function`、`cargo` 时，
  字母会被当作快捷键吞掉：`j` 切走会话、**`q` 直接退出程序**。
  对一个「面向对话的 ADE」来说，这几乎等于输入框不可用。
  - 抽出纯函数 `should_handle_as_shortcut(key, input_is_empty, modifiers_modified)`：
    输入框非空时保留字母**不做快捷键**，交给文本输入
  - 真实按键处理改用该函数（不是只在测试里用）
  - **Ctrl+Y / Ctrl+N** 作为审批键始终可用 —— 输入到一半也能立刻批准/拒绝
  - 非保留键（`enter`/`tab`/`escape`/方向键）不受影响
- 单测 4 个覆盖三个分支：输入有内容不抢字符 / 输入为空仍是快捷键 /
  Ctrl 组合始终可用 / 非保留键放行（测试数 177 → 181）。

### Note
- 该缺陷是排查「键盘覆盖」时发现的 ——
  26 项桌面 E2E 全部通过，但**没有任何一项测过「往输入框打字」**。
  覆盖率高不等于覆盖对地方。

## [0.9.4] - 2026-12-13

### Added
- **`docs/getting-started.md`（五分钟上手）**：40 轮后 README 是 265 行功能罗列，
  **没有「第一次怎么用」的路径**。新文档覆盖
  daemon 启动 → 建会话 → 看输出 → 让 agent 干活 → 取成果 → 多 agent worktree →
  图形界面 → **卡住了怎么办（故障对照表）**，每条命令都实跑验证过。
  README 顶部加了入口。

### Fixed
- **首次使用障碍**：不指定 socket 时 CLI 只报 `Connection refused (os error 61)`，
  新用户完全不知道该先启动 daemon。更糟的是残留 socket 文件（daemon 被杀但文件还在）
  会报 `Connection refused` 而非「文件不存在」，更难判断。现在区分两种情况：
  ```
  连接 daemon 失败（/tmp/chorus.sock）：Connection refused (os error 61)
  socket 文件存在但没有 daemon 在监听（可能是残留文件）。
  先删除它再启动：rm -f /tmp/chorus.sock
  启动方式：chorus-daemon --socket /tmp/chorus.sock --data-dir ~/.chorus/data
  ```

### Changed
- `check-claims.sh` 新增第 5 项：上手文档里的 CLI 子命令必须真实存在，
  防止写出跑不通的教程。

### Note
- 该检查**反向验证连挂两次**（累计第 4 次）：第一版用白名单只查已知命令，
  注入 `magic-command` 时没拦住；第二版正则把参数当命令产生误报；
  第三版限定「bash 代码块内、行首为 chorus-cli」才通过。
  **教训：检查必须「提取全部再逐个核对」，白名单只能证明已知项存在。**
- CI 首次失败与代码无关：`target/debug/build` 累积了 **1249 个 hash 目录**（77 GB），
  磁盘只剩 116 MB。清理陈旧产物后恢复到 40 GB。

## [0.9.3] - 2026-12-13

### Changed
- **清理死代码**：`pub fn` 定义了但仓库内零调用的一律删除 ——
  它们看起来可用、实际是误导：
  - `AcpSession::try_permission` / `reader_finished`（实际走 trait 的 `take_permission`；
    后者是上一版为消 clippy 警告而加的，本身就是坏味道）
  - `SessionManager::session_exists_in_log`
  - `LogStats::appends` getter（字段仍被内部递增）
  - `Client::audit_unified` / `audit_unified_filtered`（CLI 用的是 `_window`）
  - `Emulator::screen_text_reflowed`（`prompt.rs` 直接用 `reflow_urls`）

### Added
- `scripts/check-dead-code.sh`（接入 `check-docs` 与 CI）：扫描所有 `pub fn`，
  仓内零调用即报错（`mobile-core` 除外 —— 它的函数由 Swift/Kotlin 经 uniffi 调用）。
  clippy 的 `dead_code` 只查 private，**查不到 `pub`**，这个盲区由此补上。

### Verified
- **覆盖审计**：13 处「daemon 命令无 E2E 引用」经核实全是**误报** ——
  CLI 子命令名与 daemon 命令名不同（`share-create` ↔ `share`、`pairing-code` ↔ `pair-init`），
  配对另有 4 个专门脚本。功能覆盖是完整的。
- **门禁反向验证**：注入一个无调用的 `pub fn` → 脚本报
  `FAIL 发现未被调用的 public 函数`。首版正则只匹配缩进的 `pub fn`、漏检顶层自由函数，
  注入时**没拦住**，修正后重测通过。

## [0.9.2] - 2026-12-13

### Added
- **合并后校验**：上一版补上了 worktree 合并，但留了一个缺口 ——
  **两个 agent 改同一文件的不同部分时，git 说「无冲突」，逻辑上却可能矛盾**。
  这类问题 git 永远发现不了。
  - `worktree-merge ... --verify "cargo test"`：合并成功后执行校验命令
  - **失败则 `git reset --hard HEAD` 把主仓库恢复到合并前**；
    worktree 里的改动**保留**（那是 agent 的产出，不该被连带清掉）
  - TUI 设置 `CHORUS_VERIFY_CMD` 后，`W` 确认合并会自动带上校验
  ```
  worktree-merge-verify-rollback-ok: 改动破坏校验 → 已回滚，主仓库仍是 value = 1
  worktree-merge-verify-ok:          新增文件不破坏校验 → 校验通过，extra.py 保留
  ```

### Note
- 设计取舍：**只跑用户指定的命令，不自动猜项目怎么测**。
  猜错的代价是误回滚，比不校验更糟 —— 所以默认不校验，由调用方显式给出。

## [0.9.1] - 2026-12-13

### Added
- **worktree 合并闭环**：上一版验证了「两个 agent 各自 worktree 并行改同一仓库」，
  但改完之后**没有合并路径** —— 隔离解决了冲突，用户却还得手工 merge。
  - `worktree-status <id>`：预览改动（文件数 / `git diff --shortstat` / 逐文件状态）
  - `worktree-merge <id> --workspace <repo>`：合并回主仓库
  - TUI：`W` 键**两段式** —— 第一次显示改动摘要并记下待合并会话，再按一次才真正合并
- **安全策略（宁可不合并，也不破坏主仓库）**：
  1. 主仓库有未提交改动 → 直接拒绝
  2. worktree 先 `git add -A -- . :(exclude).chorus` 并 commit 成临时提交
  3. 主仓库 `cherry-pick --no-commit`；冲突则 `--abort` + `reset --hard` **完全回滚**
  4. 合并成功也**不自动提交**，改动停在暂存区由用户确认

### Fixed
- `git add -A` 会把 `.chorus/`（内含 worktree 自身）加进索引，触发「嵌套 git 仓库」告警。
  改为 `:(exclude).chorus`，并在创建 worktree 时写 `.chorus/.gitignore`。

### Verified
```
worktree-merge-preview-ok:  改动文件: 1 / 1 file changed, 1 insertion(+), 1 deletion(-)
worktree-merge-ok:          已合并 <sha>
worktree-merge-conflict-ok: 两个 worktree 改同一行 → 冲突被识别并拒绝
worktree-merge-rollback-ok: 冲突后主仓库内容与 git status 均干净
worktree-merge-dirty-ok:    主仓库有未提交文件 → 拒绝合并
```

## [0.9.0] - 2026-12-13

### Fixed
- **agent 卡住时界面显示「已就绪」，用户看不出问题**（真实双 agent 并行场景暴露）：
  两个 claude agent 并行改同一仓库的不同文件，跑到一半双双停住
  （一个 `Gitifying…`、一个 `Effecting…`），进程仍是 `running`、事件序号不再增长，
  而 **TUI 状态栏显示「已就绪」** —— 实测卡了 **14 分 49 秒**才被察觉。
  - 根因：静默时长用的是「本地收到输出的时刻」，而订阅回放历史时每条旧事件都会
    刷新它 → 永远显示「刚刚有输出」
  - 修复：改用事件自带的 `ts_ms`（真实发生时间）推算 `silent_secs()`
  - 提示分级：≥20s「已静默 Ns」；**≥180s「已静默 Nm Ns · agent 可能已卡住，可 Ctrl+C 中断」**
  - 修复后该卡死会话显示：`已就绪（已静默 14m49s · agent 可能已卡住，可 Ctrl+C 中断）`

### Verified（核心价值主张的端到端验证）
- 两个真实 claude agent 各自**独立 worktree** 并行改同一仓库的不同文件：
  ```
  claude-code -> .chorus/worktrees/claude-code-1797122987493
  claude-code -> .chorus/worktrees/claude-code-1797122987553
  ```
  主仓库未被污染（`git status` 只有 `.chorus/` 目录本身）。**隔离机制成立。**

### Added
- 单测 2 个：`silence_uses_event_timestamp_not_local_receive_time` /
  `fresh_output_clears_silence`（测试数 175 → 177）。

### Note
- 教训：「最近一次活动时间」这类状态必须用**事件自己的时间戳**，
  不能用本地处理时间 —— 一旦有回放/补发，后者会系统性失真。

## [0.8.7] - 2026-12-13

### Added
- **`docs/plan/performance-baseline.md`**：四端 + daemon 的实测性能基线，
  含测量方法、复现命令与门禁阈值依据。此前的性能数字散落在验证日志里，
  这份文档是唯一的汇总结论。

### Verified（本轮补齐的测量）
- **Web**（CDP 注入测量）：空闲**无 long task**；5 秒内 **9 次 DOM 变动**
  （对应 2s 一次的状态刷新）；JS 堆 ≈ 1 MB；输出截断到最后 20,000 字符。
  **无需改动** —— 没有桌面/TUI 那种「无条件重绘」问题。
- **WASM**：复核 V-290 的节流仍在（agents 5s / results 1s 且仅事件数变化时刷新）。
- **大输出场景**（此前只测空闲）：
  ```
  TUI  3000 行: 静止 0.0%，连续滚动峰值 1.3%，RSS 25 MB
  桌面 3000 行: 0.4–1.0%，RSS 95 MB
  ```

### 全量基线

| 组件 | 空闲 CPU | 内存 |
| --- | --- | --- |
| daemon | 0.0% | — |
| 桌面 GPUI | 0.4% | ≈ 95 MB |
| TUI | 0.0% | ≈ 4.4 MB |
| Web | 无 long task | JS 堆 ≈ 1 MB |

### Note
- 性能这条线到此收尾：四端均已量化且有两道 CPU 门禁。
  后续若要继续，应换维度（首帧时间、内存增长曲线），而不是继续测 CPU。

## [0.8.6] - 2026-12-13

### Performance
- **TUI 空闲 CPU 7% → 0%（同一类缺陷的第二个壳）**：
  ```
  优化前 空载: CPU 7.1% / 7.5% / 7.9% / 6.9%，RSS ≈ 5.1 MB
  优化后 空载: CPU 0.0% / 0.0% / 0.0% / 1.2%，RSS ≈ 4.4 MB
        持续输出: CPU 1.0–2.3%，画面 tick 正常显示（响应性未降）
  ```
  - 根因：主循环每轮开头**无条件 `terminal.draw()`**，配合 `event::poll(50ms)`
    等于每秒 20 次全屏重绘
  - 修复：`dirty` 门控 —— 只在「收到事件 / 静默秒数推进 / 有按键」时重绘

### Fixed
- **节流引入的两处回归**（都是「状态变了但没请求重绘」）：
  1. `dirty` 最初写成循环内局部变量，而按键处理在 `draw` **之后**，
     那次输入带来的界面变化会丢到下一轮 → 改为**跨轮 `pending_dirty`**
     （表现为 `e2e-tui-export` 报「全局搜索缺失」）
  2. 重连/断开分支只改 `app.status`，没有事件触发重绘 → 四个重连分支 +
     订阅失败 + 连接断开共六处显式置位
     （表现为 `e2e-tui-reconnect` 报「未显示重连状态」）
- E2E 新增 `tui-idle-cpu-ok`（中位数 ≤3%，实测 0.0%）。

### Note
- 这类「无条件重绘」缺陷已在桌面（v0.8.5）与 TUI（本版）各出现一次，
  两端现在都有 CPU 门禁。

## [0.8.5] - 2026-12-13

### Performance
- **桌面壳空闲空转重绘：CPU 4–5% → 0.4%（约 10 倍）**。首次对桌面 GUI 做定量测量：
  ```
  优化前  空载:  CPU 3.8% / 5.4% / 5.1%，RSS ≈ 91 MB
          12 会话: CPU 7.8–12.2%
  daemon 侧 CPU 全程 0.0%  ← 开销全在桌面壳
  优化后  空载:  CPU 0.4% / 1.0% / 0.4%
          持续输出: CPU 0.4–1.4%
  ```
  - 根因：轮询循环空闲时每 **200ms 无条件 `cx.notify()`**（每秒 5 次全窗口重绘），
    而 `poll()` 也只对 `sessions.len()` 判变化，其余字段全部无条件替换
  - 修复：`poll()` 返回「内容是否真的变了」；`health`/`agents` 无 `PartialEq`，
    改用排序哈希摘要比较；空闲间隔 200ms → **500ms**（等待 agent 时仍 40ms）；
    仅在「内容变化 / 静默秒数推进 / 正在等 agent」时重绘
- E2E 新增 `idle-cpu-ok`（3 次采样取中位数 ≤3%；回归到旧逻辑会回到 4–5%）。

### Note
- 首次全量 CI 因**磁盘满**失败（`No space left on device`）：`target/debug/incremental`
  占了 34 GB。清理后可用空间 296 MB → 19 GB，CI 恢复全绿。
  这类失败与代码无关，但会伪装成 E2E 失败，已记录。

## [0.8.4] - 2026-12-13

### Fixed
- **两处过时/自相矛盾的文档**（31 个版本后做系统性回顾时查出）：
  - README 仍写「`platforms/ios` 与 `platforms/android` 的 UI 壳仍是占位目录」，
    但 **iOS 早在 v0.6.0 就已实现并验证**
  - 同一份 README 的目录清单写 `platforms/android Compose 薄壳`，与正文「仍是占位目录」
    **自相矛盾**
- 补记两处实现后未写入文档的入口：`Cmd+Shift+U`（复制登录链接）、
  TUI 的 `d`（查看改动）/`Ctrl+G`（跨会话搜索）/`Ctrl+U`（复制链接）。

### Added
- `scripts/check-claims.sh`（接入 `check-docs` 与 CI），4 项机器检查：
  1. README 提到的 CLI 子命令必须存在
  2. README 表格里的 `Cmd+X` 必须在桌面壳有绑定
  3. README 列出的 TUI 按键必须在 main.rs 有绑定
  4. 平台目录「有代码却标占位 / 是占位却未说明」都要报错
- **两个方向都做了反向验证**：塞入不存在的快捷键 → 报错；
  把 android 改成非占位 → 报错；恢复后 4 项全 ok。
  （第一版占位检查把整行文本当匹配依据，反向验证时没拦住，已修正为只看目录清单首字段。）

### Note
- 全量 CI 首次跑出现 `FAIL web-create`，单独重跑通过、再次全量也通过 ——
  属并发下的偶发，与本轮改动无关。

## [0.8.3] - 2026-12-13

### Added
- **ACP 审批面板：看得到具体改动行**。上一版把「新增 X（0 → 2 行）」放进了审批摘要，
  但 `AcpDiff::preview()` 只在单测里被调用过 —— 用户仍然看不到改的是什么。
  - 审批 `detail` 追加每处改动的预览（最多 12 行，`+`/`-` 前缀）
  - TUI：`approval_detail` 与状态栏摘要**分离**（多行不能挤进单行状态栏）；
    新增 `d` 键打开「待审批改动」面板，`+` 绿 / `-` 红着色
  - 桌面：banner 只取首行摘要，完整内容存 `approval_detail` 供面板展开
  ```
  新增 /private/tmp/pv-ws/p.txt（0 → 2 行）
  + alpha
  + beta
  ```
- E2E：`acp-approval-panel-ok` —— **走真实按键路径**（按 d 打开），不靠环境变量绕过。
- 单测 `approval_detail_is_split_from_status_line`（状态栏不含 diff 行、detail 单独保存、
  d 键可切换、审批后清空），测试数 174 → 175。

### Fixed
- 测试设计问题：首版面板检查里顺手按了 `n`（拒绝），把后面的「批准后执行」用例
  消耗掉了。同一会话不能同时用于两条互斥断言，已改为只按 `d`。

## [0.8.2] - 2026-12-13

### Added
- **ACP 审批显示「会改什么」**：上一版把 ACP 工具审批接进了审批流，但 detail 只有
  `tool=Write id=0` —— 用户看到「Write /path/x.txt」就要决定批准，**等于盲签**。
  ACP 的 `toolCall.content` 其实带着完整 diff，现在解析出来：
  ```
  新增 /private/tmp/demo3.txt（0 → 1 行）
  tool=Write id=0
  ```
  - `AcpDiff { path, old_text, new_text }` + `summary()`（新增/修改 + 行数变化）
    + `preview(limit)`（`-`/`+` 行预览，供后续面板展开）
  - TUI 状态栏直接可见：`需审批: … Write …/t.txt · 新增 …/t.txt（0 → 1 行）`
- 单测 2 个（`parses_diff_from_permission_request` / `diff_summary_marks_modification`），
  测试数 172 → 174。
- E2E：`acp-approval-diff-ok`。

### Note
- 本轮**第二次**踩到「改完代码忘了 `cargo build` 就验证」的坑（读旧二进制导致误判
  diff 未生效）。已写进验证日志作为流程约束。

## [0.8.1] - 2026-12-13

### Fixed
- **ACP 工具调用绕过了审批流**：ACP agent 执行工具前会发 `session/request_permission`
  （JSON-RPC 请求），而 Chorus 完全没处理 —— agent 一直阻塞等待，界面上表现为「卡住」，
  **且没有任何审批提示**。这既是体验问题也是安全问题。
  - `parse_permission()` 识别该方法，抽出 tool / title / rpc_id / options
  - `AcpSession` 增 `permissions` 通道；读线程把权限请求**单独上报**（不混进文本流）
  - `AgentBackend` 增 `take_permission()` / `reply_permission()`
  - 会话监控线程轮询并转成统一的 `ApprovalRequested` 事件
  - `emit_approval_resolved` **先回写 ACP 再发事件** —— 用户看到「已批准」
    就代表 agent 已收到结论
- 实测（真实 claude-agent-acp）：
  ```
  请求工具 → ApprovalRequested 出现，文件未创建（agent 在等）
  批准     → 文件写入 "hello"，模型回复 "Created ..."
  拒绝     → 文件未创建，模型回复 "The write was declined"
  ```

### Added
- E2E：`acp-approval-request-ok` / `acp-approval-allow-ok` / `acp-approval-deny-ok`
- 单测 2 个（`parses_permission_request` / `ignores_non_permission_methods`），
  测试数 170 → 172。

## [0.8.0] - 2026-12-13

### Added
- **ACP 对话上下文可跨进程恢复**：此前 ACP 会话 resume 只是重新 `session/new`，
  连接可用但**模型忘了之前说过什么**，而用户完全看不出来。
  - `AcpSession::spawn_resuming`：有上次 id 时先 `session/load`，失败再 `session/new`
  - `SessionMeta` 增 `acp_session` 字段；**创建时即记录**（只写 resume 路径不够 ——
    那样第一次 resume 拿不到可 load 的 id，这个疏漏被新增的审计测试当场抓到）
  - `resume` 把 `meta.acp_session` 传给 `spawn_resuming` 并写回新 id
- 实测依据（`claude-agent-acp` 0.100.3，`loadSession = True`）：
  进程 1 说暗号 `BANANA42` 后退出，进程 2 `session/load` 同一 id 再问，模型准确复述。
- E2E：`acp-context-restore-ok` —— 重启两次后仍记得暗号（`ZEBRA55`）。

### Changed
- 协议审计测试扩到 4 例：新增 `acp_session_id_recorded_at_creation`，
  `resume_preserves_acp_backend` 追加「`acp_session` 必须非空」断言。
- 测试数 169 → 170。

## [0.7.4] - 2026-12-13

### Added
- **协议一致性审计测试**（`crates/chorus-core/tests/protocol_consistency.rs`，3 例）：
  把「新增承载方式时必须检查所有创建入口」这条教训固化成机器门禁，
  避免 ACP 那类缺陷第三次出现。
  1. `session_meta_records_protocol`：任何会话的 `meta.json` 必须含 `protocol`
  2. `legacy_meta_without_protocol_is_readable`：手工删掉该字段后仍能识别为中断会话并
     resume（保证升级不砸历史数据）
  3. `resume_preserves_acp_backend`：ACP 会话 resume 后协议仍是 `acp`
- 已做**反向验证**：临时注入 `if false && protocol == "acp"` 后该用例准确失败，
  恢复后全通过 —— 证明这不是「恒真测试」。
- 在 `SessionManager::create` 上写明契约：非 PTY 承载方式必须走
  `create_with_backend_protocol` 并显式传协议名。

### Changed
- 测试数 166 → 169。

## [0.7.3] - 2026-12-13

### Fixed
- **ACP 会话 resume 后变成「running 但永远没有输出」的空会话**：
  `SessionMeta`（持久化的会话元信息）**没有记录协议**，`resume` 一律按 PTY 路径重启，
  于是 ACP agent 被当成终端程序启动，什么都不会输出。
  - `SessionMeta` 新增 `protocol` 字段（`serde(default = "cli")`，旧数据自动兼容）
  - 拆出 `create_with_backend_protocol`，创建时写入协议
  - daemon 对 ACP 写 `"acp"`；`resume` 按 `meta.protocol` 选择后端
  ```
  acp-resume-ok: ACP 会话重启后 resume 仍可对话
  ```
- 单测 2 个：`meta_without_protocol_defaults_to_cli`（旧数据回落）/
  `meta_roundtrips_acp_protocol`（测试数 164 → 166）。

### Note
- 这是同一类缺陷**第二次出现**（上一版修的是「创建」路径，这次是「resume」路径）。
  教训：新增一种承载方式时，必须检查**所有创建会话的入口**，而不只是主路径。

## [0.7.2] - 2026-12-13

### Fixed
- **桌面创建的 cursor 会话秒退**（上轮遗留的未定位问题，本轮查到根因）：
  桌面壳调用 `CreateSession` 时传的是**空参数数组**，而 `cursor` 必须先带 `agent`
  子命令才进入终端交互模式；不带子命令时它打开编辑器后静默 `exit=0`。
  - 新增 `AgentAdapter::default_args()`（默认空），`CursorCli` 返回 `["agent"]`
  - daemon `create`：**args 为空时套用适配器默认参数**
  - 这是架构缺陷：trait 只有固定空 args 的 `spawn_spec()`，没有任何「默认参数」概念，
    所以任何需要子命令的 CLI 都会在「不显式传 args」的调用方那里失效。
- 排查过程（已排除的三个假设，记录在验证日志）：
  PATH 缺 nvm（把 cursor 放到同样 PATH 下行为一致）、数据目录、TTY。
  决定性对比是「同一个 autospawn daemon 上，CLI 建的会话正常、桌面建的不正常」。

### Added
- 单测 `cursor_adapter_needs_agent_subcommand` / `other_adapters_have_no_default_args`
  （测试数 162 → 164）。
- E2E `adapter-default-args-ok`。

## [0.7.1] - 2026-12-13

### Fixed
- **折行的登录链接无法复制**（真实 cursor-agent 体检暴露）：`cursor agent` 的登录
  URL 远超终端宽度，被硬折行 + 被 TUI 边框裁切，用户既点不了也复制不全。
  - `chorus_term::reflow_urls`：把被折行断开的长 URL 拼回一行
  - `chorus_core::prompt`：把「信任/登录提示识别 + URL 提取」抽成共享模块，
    **TUI 与桌面同一份逻辑**（此前桌面完全没有登录提示检测）
  - TUI 状态栏折叠成「按 u 复制链接（N 字符）」，`Ctrl+U` 经 `pbcopy` 复制
  - 桌面状态栏显示完整链接，`Cmd+Shift+U` 复制到剪贴板
  ```
  tui-login-hint-ok: 状态栏给出复制提示（含完整长度）
  desktop-login-url-ok: 192 字符
  ```

### Added
- `e2e-login-url.sh`（macOS + Cursor）：验证折行链接在 TUI 与桌面均被正确处理。
- 测试数 157 → 162。

### Known limitation
- 桌面 autospawn 场景下 cursor 会话会立刻 `exit=0`（同一命令经 CLI 起的 daemon 正常）。
  已排除 PATH 与 stderr 丢失，根因未定位；不影响本文修复的能力。

## [0.7.0] - 2026-12-13

### Added
- **ACP（Agent Client Protocol）真正接入**：`claude-acp` 等 stdio JSON-RPC agent
  现在可以像 CLI agent 一样创建会话、发 prompt、收回复。
  - 新增 `AgentBackend` trait，把「agent 进程」从 PTY 中解耦
    （`Session` 从 `Mutex<PtySession>` 改为 `Mutex<Box<dyn AgentBackend>>`）
  - 新增 `chorus_core::acp::AcpSession`：同步握手 `initialize` → `session/new`，
    之后由读线程把 `session/update` 的 `agent_message_chunk` 转成文本字节，
    推入与会话内核约定的同一条输出通道；用户输入按行包装成 `session/prompt`
  - 按 id 跳过通知；错误响应转成 `[ACP 错误] ...`，不静默吞掉
- **前端零改动**：桌面 / TUI / Web / WASM 只消费事件流，ACP 输出天然可见。
  实测 TUI 直接显示出 ACP 回复、`export-results` 与桌面 probe 均正常。
- 单测 3 个（`parses_agent_message_chunk` / `ignores_non_text_updates` /
  `surfaces_error_responses`），测试数 154 → 157。
- E2E：`acp-dialog-ok`（替换上轮的 `acp-rejected-ok`）。

### Changed
- TUI agent 面板对 ACP 适配器显示 `版本 · ACP`（不再标注「未接入」）。
- README 更新 ACP 说明：由 daemon 的 ACP 后端承载，输出汇入统一事件流。

### Note
- 上一版（v0.6.3）的选择是「先诚实拒绝」。本版把债还上：抽象出后端 trait 后
  ACP 成为与 PTY 平级的承载方式，而不是补丁式特例。

## [0.6.3] - 2026-12-12

### Fixed
- **ACP agent 会产出「永远没有输出的空会话」**：`claude-acp` 走 stdio JSON-RPC，
  必须依次发 `initialize` → `session/new` → `session/prompt`；daemon 里没有任何该协议处理，
  直接启动只会得到一个显示 `running` 但毫无输出的会话。
  - daemon `create` 现在**明确拒绝** ACP agent，并说明原因与替代方案（用 CLI 适配器）
  - TUI agent 面板对该适配器显示 `已安装 · ACP 未接入`
  - E2E：`acp-rejected-ok`

### Verified（ACP 协议实测，本机 claude-agent-acp 0.100.3）
- `initialize` 返回 capabilities；`session/new` 返回 sessionId（前置会先来
  `_auth/status_update` 通知，必须按 id 匹配跳过通知）；`session/prompt` 返回
  `{stopReason:"end_turn"}`，期间 `session/update` 的 `agent_message_chunk` 携带文本。
- **本轮不实现 ACP**：完整接入需改动会话内核（当前强绑 PTY）并增加 JSON→文本转换层，
  属结构性改动。半成品会被包装成「支持 ACP」，那正是本项目要避免的；
  因此改为诚实拒绝 + 文档标注。

### Changed
- README 明确标注 `claude-acp` 协议未接入。

## [0.6.2] - 2026-12-12

### Added
- **静默提示**（TUI + 桌面）：agent 最后一次输出超过 **20 秒**时，状态栏追加
  `（已静默 Ns）`。起因是真机实测：codex 首次启动会自行执行
  `npm install -g @openai/codex` 升级，界面长时间**没有任何输出**，用户完全无法区分
  「在等」和「卡死」。
  ```
  quiet-hint-ok: 静默 22s 已识别（>=20s 阈值）
  tui-quiet-hint-ok: 长时间无输出时显示静默秒数
  ```
- 单测 `quiet_indicator_appears_after_long_silence`（测试数 153 → 154）。

### Verified（真实 codex 体检结论）
- codex 启动即进 REPL（**无信任页**，与 claude 不同），能正常接收输入。
- 报 `Missing environment variable: OPENAI_API_KEY` 是其**自身 provider 配置**问题
  —— 直接 `codex exec` 同样报错，不是 Chorus 的缺陷。
- daemon **正确透传环境变量**到 PTY（用 `CHORUS_TEST_VAR` 实测验证）。

## [0.6.1] - 2026-12-12

### Fixed
- **TUI 状态栏永久卡在「按 i 输入回答」**（真实 claude 链路实测暴露）：
  确认信任目录、进入 REPL 后，状态栏仍然一直提示要回答信任问题。两层根因：
  1. 原实现扫描「尾部 4000 字符」历史，信任页滚出屏幕后仍留在历史里 →
     改为扫描**当前屏幕**。
  2. 清除条件用 `status.starts_with("agent 在询问")` **匹配中文文案**，
     文案对不上就永不清理 → 改为**显式标记字段** `prompt_hint_active`。
  修后状态栏正确恢复为「已就绪」。

### Added
- `scripts/e2e-real-agent-prompt.sh`：真实 claude **完整链路**端到端 ——
  信任页 → REPL → 发 prompt → 模型回复 → 成果导出，全部自动化断言。
  **默认 SKIP**（消耗模型额度），需 `CHORUS_REAL_PROMPT=1` 才运行，故不进常规 CI。
  实测通过：
  ```
  real-prompt-trust-hint-ok / real-prompt-repl-ok / real-prompt-hint-cleared-ok
  real-prompt-reply-ok: 模型回复了 CHORUS_REAL_PROMPT_OK
  real-prompt-results-ok
  ```
- 单测 `clears_prompt_hint_once_prompt_leaves_screen`（测试数 152 → 153）。

### Changed
- README 移除「真实 agent 完整 prompt 流程尚未验证」这条已知限制（现已验证）。

## [0.6.0] - 2026-12-12

### Added
- **iOS SwiftUI 薄壳可构建、可安装、已在模拟器实测连上 daemon**
  （此前 `platforms/ios` 只有占位 README）：
  - `platforms/ios/ChorusApp/ChorusApp.swift`（189 行）：会话列表（agent / 状态 /
    成果数 / 需审批）、点击读输出、滑动批准/拒绝、连接地址可编辑
  - `scripts/ios-shell.sh`：`build` / `run` / `verify` 三种模式。
    **不引入 `.xcodeproj`** —— 薄壳只有一个 Swift 文件，`swiftc` 直接编译 + 手工打 `.app`
    即可，完全可脚本化、可在 CI 里断言（二进制工程文件难 review、易冲突）。

### Fixed
- **iOS 白屏**：`connect()` 是同步阻塞的 uniffi 调用，最初在 `MainActor` 上直接调用
  导致主线程卡在网络 I/O、界面完全不绘制。改为 `Task.detached` + 回主线程更新。
  该约束已写进 `chorus-mobile-core` 文档注释（Kotlin 侧对应 `Dispatchers.IO`）。
- **iOS 端口写死**：改为从 `CHORUS_IOS_ADDR` 环境变量读取（脚本用 `SIMCTL_CHILD_` 注入）。
- **验证脚本假阳性**：`verify` 最初先启动壳再起 daemon（必然连不上），且会读到上一轮
  残留状态文件。改为先起 daemon、清旧状态文件、加就绪断言；负面测试（端口占用）已确认
  会正确失败。

### Known limitation
- 仅 **iOS 模拟器**验证；真机需签名证书。
- 未实现：推送通知、多 Host 管理、diff 视图、断线自动重连。
- iOS 沙盒**不能**访问宿主机 Unix socket，移动端必须 TCP + 配对 token（也符合远程部署）。

## [0.5.0] - 2026-12-12

### Added
- **移动端内核可用**（此前 `chorus-mobile-core` 只有 6 行骨架）：通过 uniffi 导出最小 API，
  保持 ADR-0002「移动端只做薄壳、无业务逻辑」的定位：
  - `ChorusTarget`（Socket / Tcp+token）→ `connect()` 返回可复用 `ChorusHandle`
  - `sessions()` → `SessionSummary{id,agent,workspace,state,results_count,approval_pending}`
  - `session_output(session, tailBytes)`、`approve(session)`、`deny(session)`
  - `ChorusError`（uniffi Error）、`proto_major()` 握手校验
- **绑定链路已实测**：`chorus-uniffi-bindgen` 生成 Swift 1157 行 / Kotlin 1878 行；
  写了一个 Swift 可执行文件用生成的绑定**连真实 daemon** → 列会话 → 读输出：
  ```
  swift-session-ok: swift-test state=running results=1
  swift-output-ok: 42 chars（含 "test result: ok"）
  ```
- `e2e-mobile-bindings`：绑定生成 + Swift 真实调用（macOS+swiftc 时运行），接入常规 CI。

### Known limitation
- `platforms/ios` / `platforms/android` 的 **UI 壳仍是占位目录**（M4 计划）。
  本版交付的是「移动端可用的内核 API + 已验证的绑定链路」，不是可安装的 App。
- Kotlin 侧本机无 JDK，仅验证生成（与 S5 spike 结论一致）。

## [0.4.0] - 2026-12-12

### Added
- **VSCode 扩展从占位变成可用客户端**：此前 `extension.ts` 只有 15 行占位（两个命令弹
  「将在 M5 接入」），从未编译、从未连过 daemon。
  - 侧栏「Chorus」会话树：agent · 状态 · 需审批 · ✓成果数，点击查看输出
  - 输出通道展示会话 `snapshot` tail
  - 命令：刷新 / 批准 / 拒绝 / 切换 Host（多 Host 配置）
  - 配置：`chorus.socket`（本地）/ `chorus.host` + `port` + `token`（远程）
  - 协议细节：daemon **不回显请求 id**，扩展用 **FIFO 队列**匹配响应
- `e2e-vscode-extension`：`tsc` 严格模式编译 + 用**与扩展相同的 FIFO 逻辑**连真实 daemon
  验证 `list health` 与 `snapshot`（不是 mock），接入常规 CI。

### Changed
- `.gitignore` 忽略 `clients/vscode/{node_modules,dist}`；README 增 VSCode 扩展使用说明。
- E2E 87 组（新增 1 组）。

### Known limitation
- VSCode 宿主无法无头启动，「命令在编辑器里点击生效」仍未自动化验证；
  已自动化的是「代码能编译」+「它用的协议真的跑通」。

## [0.3.5] - 2026-12-12

### Changed
- 覆盖率补强：worktree 会话在 daemon 重启后 `resume` 回到**同一 worktree**
  （改动上下文不丢）此前无 E2E 覆盖，现新增 `worktree-resume-ok` 断言。

### Verified（边界体检结论，无代码改动）
- 持续 500k 行输出下 daemon 内存稳定在 **49 MB**，日志在 1.5–4 MB 间震荡（压缩生效，无泄漏）。
- 30 个已退出会话不会被误判为中断；只有 daemon 被 SIGKILL 时会话仍在跑才标记 `interrupted`。
- daemon 被 SIGKILL 后 PTY 子进程无残留（`pgrep sleep` = 0）。

## [0.3.4] - 2026-12-12

### Performance
- **`list health` 87× 提速**：桌面每 200ms 轮询该命令，daemon 原本对每个会话读 8 KiB tail
  并用终端仿真器重新解析成果 —— 40 会话时 43.6ms/次（约单核 20%）。
  改为新增 `SessionManager::current_seq()`（纯内存事件序号）做缓存键：
  **43.6ms → 0.5ms**。缓存失效正确性有 E2E 覆盖（追加成果后计数 1 → 2）。

### Added
- CLI `list --health`：列出会话并附带成果数（脚本化健康检查用）。

### Fixed
- `agents` 命令存在但 `--help` 未列出（文档缺失）。
- `check-docs` 新增 **CLI 子命令完整性**门禁：`--help` 必须列出核心子命令，
  防止大段误删（本轮开发中曾误删 591 行，靠 `git checkout` 恢复）。

## [0.3.3] - 2026-12-12

### Fixed
- **部分成果被当成完整成果（诚实性缺陷）**：大输出触发日志压缩后，桌面完全不知道
  `truncated=True`，成果栏照常显示「成果 · 1」，用户会误以为早期没有成果；
  daemon `results` 也只取 64 KiB tail 且不返回任何完整性信号。
  - daemon `results` 现在返回 `tail_bytes / log_truncated / last_seq`
  - 桌面 worker 记录 `snapshot.truncated`，成果栏标题显示
    「成果 · N（日志已压缩，早期可能缺失）」
  - E2E：`truncation-hint-ok`（5 MB 压缩场景实测）

## [0.3.2] - 2026-12-12

### Fixed
- **会话侧栏溢出（会话多时看不到）**：侧栏容器用的是 `overflow_hidden()`，会话一多
  超出的部分直接消失，既不能滚动也无法保证选中项可见。
  改为 `overflow_y_scroll()` + 独立滚动句柄，切换会话时自动滚到选中项。
  实测 8 个会话全部可见（截图 `docs/assets/desktop-session-scroll.png`）。

### Changed
- `check-docs` 新增**文件名合法性**门禁：含换行/引号/反斜杠的文件名会让 Windows
  `git checkout` 失败（v0.3.1 的 release 曾因此挂掉）。已实测能拦住故意构造的非法名。

## [0.3.1] - 2026-12-12

### Added
- **跨会话搜索补齐 Web 与 WASM**，至此五端（CLI / 桌面 / TUI / Web / WASM）一致：
  - Web：「跨会话搜索」区，命中行可点击跳转到对应会话
  - WASM：受体积门禁约束不新增 wasm 导出，页面直接经控制通道发 `search`
    并在 `ws.onmessage` 嗅探渲染 —— **wasm 体积零增长（250,458 字节不变）**
- E2E：`e2e-cross-shell-health` 增 `step-web-search`；`e2e-wasm-client` 增 `step-global-search`。

## [0.3.0] - 2026-12-12

### Added
- **跨会话全局搜索**：此前搜索只作用于当前会话，多 agent 并行时无法回答
  「哪个会话出现过这个错误」。现在：
  - daemon 新增 `search` 命令：扫描全部（或指定）会话的最近输出
    （256 KiB/会话，命中上限 200），返回会话/agent/行号/文本与扫描计数
  - CLI：`search <关键词> [--session ID] [--max N] [--json]`
  - 桌面：`Cmd+Shift+F` 搜索浮层 → 结果渲染在右栏，点击跳转到命中会话
  - TUI：`Ctrl+G` 全局搜索面板（`Esc` 关闭，显示「扫描 N 会话，M 处命中」）

## [0.2.3] - 2026-12-12

### Added
- TUI 会话隔离 E2E 断言：`--session` 指定两个会话时输出互不串扰（A 不串 B、B 不串 A）。

### Changed
- `CHORUS_TUI_DEBUG` 从写 stderr 改为写文件（TTY 下 stderr 会被全屏画面覆盖，此前实际看不到日志）。
- 排查结论记录：桌面「切换会话内容不跟随」缺陷（v0.2.2 已修）在 Web 与 TUI **不存在**
  —— Web 的点击直接重订阅，TUI 主循环按 `active != subscribed` 重建订阅。

## [0.2.2] - 2026-12-12

### Fixed
- **切换会话后内容不跟随（严重交互缺陷）**：`select()` / `select_index()` 只更新本地
  选中态，从未通知后台 worker —— worker 仍订阅旧会话，新会话输出永远不出现。
  用户点侧栏另一个会话，看到的还是上一个会话的内容。现通过 `Request::Select`
  通知 worker 切换订阅。

### Added
- **成果栏三态过滤**：全部 / 仅成功 / 仅失败（`f` 键循环，头部可点击状态 chip），
  成果多时能快速定位失败项。

## [0.2.1] - 2026-12-12

### Added
- **worktree 入口铺到四端**：v0.2.0 只有 CLI 能用，现在
  - 桌面：新建会话对话框「☑ 独立 git worktree（多 Agent 并行）」
  - TUI：agent 面板 `☐/☑` 行 + `w` 键切换
  - Web：新建面板 `独立 git worktree` 复选框
  三端复用同一条 daemon create 路径，无分叉逻辑。

## [0.2.0] - 2026-12-12

### Added
- **每会话 git worktree（多 Agent 并行隔离）**：`create --worktree` 让每个会话在
  `<repo>/.chorus/worktrees/<agent>-<ts>`（detached HEAD）里工作，同一仓库多个 agent
  互不覆盖；`resume` 回到同一目录，`prune` 自动 `git worktree remove` 回收。
  非 git 仓库明确报错。
  此前 README 声称支持 worktree 但代码零实现，本版补齐并修正文案。

### Fixed
- **`--workspace` 此前未生效为 cwd（重要）**：`create` 的 `spec.cwd` 只取请求的 `cwd` 字段，
  缺省时继承 daemon 自身工作目录。现在默认 `cwd = workspace`，所有会话都在用户指定目录里运行。

### Changed
- E2E 83 组（新增 `e2e-worktree`），单测 150。

## [0.1.4] - 2026-12-12

### Changed（布局与排版：对话优先）
- **成果栏默认收起、会话栏可折叠**：此前 1180px 窗口下固定面板占 45% 宽度，对话区只剩 55%。
  现在默认对话区 **648px → 920px（+42%）**。快捷键 `Cmd+B`（会话栏）/ `Cmd+J`（成果栏），
  顶栏也有「☰ 会话」「◧ 成果」按钮，不必记快捷键。
- **中文行高**：对话正文与输入预览 `20px → 24px`（1.43 → 1.71 倍行距）。
- **窗口尺寸自适应**：首次启动按主屏 85% 计算并夹在 `[1180×780, 1600×1100]`；
  有保存尺寸时仍用上次的。

### Fixed
- `j/k` 与 `Cmd+J` 键位冲突（`j/k` 增加 `!platform` 守卫）。

## [0.1.3] - 2026-12-12

### Fixed
- **桌面「Agent 思考中」指示从不出现**：`send()` 从未设置等待态；且 PTY 回显会在毫秒级
  清除它。现在记录发送时的区块基线，只有「新增区块 + 1200ms 静默窗口」才算 agent 回复
  （30s 超时兜底）。等待期间轮询自动切到 40ms，回复更跟手。
- **UI 辅助文字对比度不达标**：`FAINT`（会话 id / 时间戳 / 辅助提示）在深色背景上
  `3.15–3.35:1`，低于 WCAG AA 的 4.5:1。提升到 `0x828d99`，实测 `4.69–5.72:1`。
  新增单测 `theme_contrast_meets_wcag_aa` 对 TEXT/MUTED/FAINT × 5 个背景面逐一断言，
  后续调色若破坏对比度会直接测试失败。
- **WASM 控制面刷新洪水**（V-290 根因）：100ms 循环无条件刷新 agents（每次都让 daemon
  重新探测 8 个 agent CLI）与 results，40 秒内 213 + 218 次请求；现节流为
  agents 5s、results 1s 且仅事件计数变化时刷新。

### Changed
- 桌面新增 `--await-demo` 与对应 E2E 断言；`e2e-desktop` 覆盖「等待指示」场景。
- `e2e-wasm-client` / `e2e-wasm-reconnect` 从 CI 的 known-flaky 豁免中移除，恢复正常运行。

## [0.1.2] - 2026-12-12

### Fixed
- **WASM 壳输入丢失（V-290，重要）**：100ms 循环**无条件**刷新 agents（`refresh:true`，
  每次都让 daemon 重新探测 8 个 agent CLI）与 results，实测 40 秒内 213 + 218 次请求，
  把控制通道占满，导致壳内输入排在这些请求之后被丢弃。
  现在 agents 节流 5s、results 节流 1s 且仅在事件计数变化时刷新。
  - `e2e-wasm-client`、`e2e-wasm-reconnect` 已从 CI 的 known-flaky 豁免中移除，恢复正常运行。
  - 顺带收益：WASM 壳空闲 IPC 请求量从 ~10/秒 降到 ~0.3/秒。

## [0.1.1] - 2026-12-12

### Added
- **四端会话年龄**：`list` 暴露 `created_ms`，桌面 / TUI / Web 侧栏显示 `12s / 5m / 3h / 2d`，
  便于分辨哪些会话是新的。
- 桌面 `age_label` 单测覆盖 0/now/s/m/h/d 六种边界。

### Fixed
- **桌面性能**：`render()` 每帧都 spawn 一个轮询循环，多条循环叠加导致 CPU 空转与快照抢占；
  改为一次性启动 + 自适应间隔（等 agent 输出 40ms、空闲 200ms）。实测 release 构建：
  开窗 124ms、空闲 CPU 1.6%。
- **桌面 poll 降耗**：会话/健康/agent 列表仅在内容变化时替换，不再每 200ms 全量 clone。
- **WASM 会话解析**：`current_session_id` 以 `CURRENT_ID` 为权威，列表重排后不再把输入
  发到旧会话；新增页面侧 `__currentSessionId` 与 `s7_select_by_id`。
- **WASM 控制通道自愈**：通道处于 CLOSING/CLOSED 时重建并 flush 滞留消息，
  避免输入被塞进 `pendingSends` 后静默丢失。
- daemon 新增 `CHORUS_INPUT_DEBUG`（环境变量门控）用于定位输入是否到达。

### Known issues
- WASM 壳在 `drop → 重连 → create → send` 序列下首条输入仍可能丢失（V-290）。
  相关 E2E（`e2e-wasm-client`、`e2e-wasm-reconnect`）在常规 CI 中显式 skip 并标注缺陷编号，
  可用 `CHORUS_RUN_KNOWN_FLAKY=1` 强制运行。

### CI
- Linux 上 GPUI 桌面壳不参与构建（上游 `xattr 0.2` 无法在 Linux 编译，ADR-0007）。
- cross-check 增加 aarch64 交叉链接器；docs hygiene 校验相对链接与个人绝对路径。

## [0.1.0] - 2026-12-12

首个可发布版本（M1 收尾基线 `v0.1.0-m1` 之后的公开版本）。

### Added

- **内核与协议**：事件日志（批量落盘 + 崩溃恢复 + 压缩/LogTruncated）、会话管理、
  二进制线协议 v1（`[0xC1][len u32 BE][CBOR]`，`PROTO_MAJOR=1`）。
- **daemon 控制面**：Unix socket / TCP / WebSocket 三通道，强制配对鉴权 + 设备吊销；
  Web 壳自带 HTTP 服务（页面 / 静态资源 / 只读分享链接）。
- **四端交互面**：
  - GPUI 桌面壳（macOS/Windows）：会话侧栏 + 对话流 + 输入历史 + 搜索高亮 `n/N` +
    命令面板 `Cmd+K` + 字号缩放 `Cmd +/-` + 窗口尺寸记忆 + 新建会话对话框（8 适配器探测）+
    审批卡片（含结论反馈条）+ 成果面板 + 一键导出/分享 + 未连接时自动拉起 daemon。
  - TUI：会话/输出/成果/审计/策略/插件/agent 选择面板；`Ctrl+F` 搜索 + 高亮 + 跳转；
    导出 Markdown/HTML；真实 Claude 已被 TUI 按键驱动进入 REPL。
  - Web 壳：会话与运维面板、输出搜索、断线重连横幅 + 自动重订阅、成果导出（MD/HTML）、
    分享链接生成/列表/撤销、agent 选择与工作区输入。
  - WASM 客户端：浏览器内直连 daemon（体积 250KB 内），终端视图 + 搜索、成果、
    审批按钮、agent 选择、运维面板；审计筛选本地即时渲染。
- **多 Agent**：8 个适配器目录（claude-code / codex / claude-acp / cursor-cli /
  opencode / gemini-cli / crush / goose），自动探测已安装项；跨 PATH 解析
  （登录 shell / nvm / `Applications/*.app` 内置 bin），GUI 场景也能找到 agent。
- **成果与分享**：成果自动汇总（命令/测试/构建/文档检查）、Markdown 与自包含 HTML 导出、
  24h 只读分享链接（随机 token、可列表与撤销）。
- **插件与凭据**：WASM 沙箱插件宿主（capability manifest + 签名/多信任根 + 审计）；
  OS Keychain 凭据保险库（X25519+AEAD、Ed25519 签名、seq 防重放、LWW 合并、主密钥轮换）。
- **运维**：`doctor`（10 项自检）、`diagnostics` 诊断包、`config` 配置快照、
  `storage`/自动清理、`audit` 统一安全审计时间线。

### Changed

- 验证规模：**221 单元/集成测试**、**85 组 E2E**、6 个 spike；文档事实门禁
  （`scripts/check-docs.sh`）校验测试数/E2E 数/ADR/覆盖矩阵/相对链接/wasm 体积。

### Known limitations

- Windows 仅 CI 交叉编译验证，未真机跑；Kotlin/Android 绑定未构建（缺 JDK）。
- Linux 上 GPUI 桌面壳不可用（上游 `xattr 0.2` 构建失败），交互面用 TUI / Web。
- WASM 体积接近门禁（250KB/260KB），新能力优先 Web 壳。
- 真实 agent 的完整 prompt 流程未在仓库自动验证（额度原因）；
  「启动 → 信任提示 → 按键 → REPL」链路已实测。

## [0.0.0] - 2026-12-10

- 项目启动。
