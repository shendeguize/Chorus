# 安全策略

## 报告漏洞

请勿在公开 issue 中披露安全问题。发送邮件至安全联系人（占位：security@example.com），
或在私有渠道联系维护者。我们会在 72 小时内确认。

## 设计边界

- 凭据只存 OS Keychain（macOS Keychain / Windows Credential Manager / Secret Service），
  仓库、日志、事件流中不得出现明文密钥。
- 跨设备凭据同步使用 Argon2id 派生密钥 + X25519，服务端仅保存密文。
- 插件遵循能力清单（fs/net/proc/ui/model/notify），默认拒绝。
- 配对码一次性、5 分钟过期、限速；设备证书可吊销。
- 传输仅 TLS；本地回环网关不代理出网。

## 支持版本

v0.x 阶段仅支持最新 release。
