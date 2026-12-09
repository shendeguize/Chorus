## 变更摘要

<!-- 一两句话说明改了什么、为什么 -->

## 关联

- ADR：docs/adr/____
- Issue：

## 检查项

- [ ] 提交信息符合 Conventional Commits
- [ ] 涉及架构/协议变更已更新 ADR
- [ ] 本地通过 `cargo fmt --all -- --check` 与 `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] 新增/修改逻辑有对应测试（或说明为何不需要）
- [ ] 无凭据、密钥、个人绝对路径入库
