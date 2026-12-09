# 0015 — 身份：单用户多设备、配对码与 E2EE 凭据

- 状态：Accepted（MVP 已实现配对码 + 设备 token；E2EE 凭据同步待做）
- 日期：2026-12-10
- 决策者：项目负责人

## 背景

无账号体系下的多设备信任。

## 决策

配对码（一次性、5 分钟、限速）+ 设备证书 + 每 Host token；传输 TLS；本机 mTLS 可选。凭据仅存 Keychain，跨设备同步使用 Argon2id 派生密钥 + X25519，服务端只见密文。多用户（owner/member）延后到 P1。

## 后果

无账号/支付依赖；设备吊销与密钥轮换必须有明确流程。

## 备选方案

引入账号体系（违背不做商业化）；明文同步凭据（不可接受）。

## 实现进展（2026-12-10）

- 已落地：TCP 控制面强制认证；`--token` 引导 token；启动打印一次性 `PAIRING <6位码>`（10 分钟有效）；
  `pair` 换取 32 字节设备 token，服务端仅存 SHA-256 摘要（`<data>/tokens.json`，文件 0600）。
- Unix socket 视为本地可信，socket 文件权限收紧为 `0600`（依赖文件系统隔离）。
- 尚未落地：设备证书/mTLS、E2EE 凭据同步、设备吊销与轮换、多用户。

## 实现进展补充（2026-12-10）

- 设备注册表升级为命名设备（`{hash, name, created_at_ms}`，v1 存储兼容），新增 `devices` / `device-revoke` 命令；
  按 12 hex 前缀吊销，吊销即失效并持久化。
- 仍待办：设备证书/mTLS、E2EE 凭据同步、多用户与角色。

## 实现进展补充（2026-12-10）

- 凭据同步原型：`chorus-secrets`（ChaCha20-Poly1305 保险库 + X25519 封包），CLI `vault-*` / `device-keygen`；
  双设备 E2E 验证「A 导出 → B 导入」且密文无明文、错误设备被拒。
- 仍未做：配对确认 UX（防中间人）、密钥轮换/撤销、基于 daemon 的自动同步与冲突合并策略。

## 实现进展补充 2（2026-12-10）

- daemon 提供 `device-pubkey` / `pairing-code` / `vault-set|get|list` / `vault-export` / `vault-import`；
  跨 daemon E2E 验证「A 导出 → B 导入」与配对短码一致。
- 仍未做：配对确认的 UI 流程、基于 daemon 的自动同步调度与冲突合并、密钥轮换/撤销。

## 实现进展补充 3（2026-12-10）

- 配对状态机落地：`pair-initiate`（SAS）/`pair-confirm`/`pair-complete`/`pair-status`；
  未确认不可完成、完成后配对失效；双 daemon E2E 完成双向凭据交换。
- 仍未做：TUI/Web 的配对界面、自动同步调度、密钥轮换/撤销、中间人确认的 UX 引导。

## 实现进展补充 4（2026-12-10）

- 自动同步：daemon `--sync-dir` 共享目录（轮询导出/导入，配对后自动记录 peers）；本机双 daemon E2E 验证双向同步。
- 主密钥轮换：`vault-rotate` 重加密保险库并记录 `rotation.log`，设备身份不变。
- 仍未做：真实网络端到端同步（当前是共享目录）、冲突合并策略（后写覆盖）、配对确认 UI 流程。

## 实现进展补充 5（2026-12-10）

- 网络同步：daemon HTTP `POST /sync/<pubkey>` 接收封给本机的凭据密文；配对时交换地址，后台按间隔双向推送。
- 已知限制：`/sync` 未鉴权、缺少防重放（序号/时间戳），后续补强。
