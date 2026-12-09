# 贡献指南

## 分支

trunk-based：`main` 始终可构建；所有改动走短分支后 squash 合并。

| 前缀 | 用途 |
| --- | --- |
| `feat/<slug>` | 新功能 |
| `fix/<slug>` | 缺陷修复 |
| `docs/<slug>` | 文档 / ADR |
| `chore/<slug>` | 构建、依赖、工具链 |
| `spike/<slug>` | M0 技术验证（只允许文档 + 最小验证工程，合入后删除） |

## 提交

Conventional Commits，scope 取 crate 名：

```
feat(core): append-only session event log
fix(host): reap process group on windows conpty
docs(adr): add 0018 wire protocol v1
```

type：`feat|fix|refactor|perf|docs|test|build|ci|chore|spike`
scope：`core|proto|daemon|host|plugin-host|plugins|sign|secrets|wasm|ui-kit|desktop|tui|term|web|mobile|vscode|cli|client|repo|deps|release|adr|plan`，spike 提交额外允许 `s1..s5(-<slug>)`（允许 s1b 这类变体）与 `e2e`

## 本地钩子

仓库使用 `.githooks`（已通过 `core.hooksPath` 绑定）：

- `commit-msg`：校验提交格式与长度。
- `pre-commit`：拒绝 `.DS_Store`/`target`，扫描凭据，检查 `cargo fmt`。
- `pre-push`：`cargo clippy -- -D warnings` + `cargo test`。

克隆后执行一次：

```bash
git config core.hooksPath .githooks
```

> 未安装 Rust 工具链时，Rust 相关钩子会告警跳过；M0 安装后自动生效。

## 架构决策

任何影响协议、数据模型、插件边界、平台策略的改动，先写 ADR（`docs/adr/0000-template.md`），
再改代码。ADR 一旦 Accepted 不修改内容，只追加「Superseded by」。

## 合并与发布

- 合并方式：squash，保持 `main` 线性历史。
- 发布：`release/v0.x` 分支 + `vX.Y.Z` 标签；`CHANGELOG.md` 按 Keep a Changelog 更新。
- PR 必须说明：变更摘要、关联 ADR/Issue、测试方式、是否涉及协议变更。
