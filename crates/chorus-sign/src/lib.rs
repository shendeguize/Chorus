//! 插件签名：ed25519 签名 `plugin.wasm` 字节，daemon 用公钥校验（ADR-0008 的签名切面）。

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

/// 签名层错误。
#[derive(Debug, thiserror::Error)]
pub enum SignatureError {
    /// 公钥/签名格式或校验失败。
    #[error("signature error: {0}")]
    Signature(String),
}

/// 解析公钥（32 字节 hex）。
pub fn parse_public_key(hex: &str) -> Result<VerifyingKey, SignatureError> {
    let bytes =
        decode_hex(hex).ok_or_else(|| SignatureError::Signature("公钥不是合法 hex".into()))?;
    let array: [u8; 32] = bytes
        .try_into()
        .map_err(|_| SignatureError::Signature("公钥长度应为 32 字节".into()))?;
    VerifyingKey::from_bytes(&array).map_err(|e| SignatureError::Signature(e.to_string()))
}

/// 校验 wasm 字节的签名。
pub fn verify_wasm(
    public_key: &VerifyingKey,
    signature_hex: &str,
    wasm: &[u8],
) -> Result<(), SignatureError> {
    let bytes = decode_hex(signature_hex)
        .ok_or_else(|| SignatureError::Signature("签名不是合法 hex".into()))?;
    let array: [u8; 64] = bytes
        .try_into()
        .map_err(|_| SignatureError::Signature("签名长度应为 64 字节".into()))?;
    let signature = Signature::from_bytes(&array);
    public_key
        .verify_strict(wasm, &signature)
        .map_err(|e| SignatureError::Signature(e.to_string()))
}

/// 用私钥对 wasm 字节签名，返回 hex（发布工具/测试用）。
pub fn sign_wasm(signing_key: &SigningKey, wasm: &[u8]) -> String {
    encode_hex(&signing_key.sign(wasm).to_bytes())
}

/// 生成固定种子的私钥（测试/文档示例用，**不要**用于生产）。
pub fn signing_key_from_seed(seed: &[u8; 32]) -> SigningKey {
    SigningKey::from_bytes(seed)
}

fn decode_hex(input: &str) -> Option<Vec<u8>> {
    let input = input.trim();
    if input.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(input.len() / 2);
    let bytes = input.as_bytes();
    for pair in bytes.chunks(2) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push((high * 16 + low) as u8);
    }
    Some(out)
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 公钥 hex（发布工具/测试用）。
pub fn public_key_hex(signing_key: &SigningKey) -> String {
    encode_hex(&signing_key.verifying_key().to_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_roundtrip() {
        let key = signing_key_from_seed(&[7u8; 32]);
        let pubkey = parse_public_key(&public_key_hex(&key)).expect("pubkey");
        let wasm = b"(module)";
        let signature = sign_wasm(&key, wasm);
        assert!(verify_wasm(&pubkey, &signature, wasm).is_ok());
    }

    #[test]
    fn tampered_wasm_fails() {
        let key = signing_key_from_seed(&[9u8; 32]);
        let pubkey = parse_public_key(&public_key_hex(&key)).expect("pubkey");
        let signature = sign_wasm(&key, b"(module)");
        assert!(verify_wasm(&pubkey, &signature, b"(module ;; tampered)").is_err());
    }

    #[test]
    fn bad_hex_is_rejected() {
        assert!(parse_public_key("zz").is_err());
        assert!(parse_public_key("abcd").is_err());
        let key = signing_key_from_seed(&[1u8; 32]);
        let pubkey = parse_public_key(&public_key_hex(&key)).expect("pubkey");
        assert!(verify_wasm(&pubkey, "not-hex", b"(module)").is_err());
    }
}
