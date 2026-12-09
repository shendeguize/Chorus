//! 插件签名：复用 `chorus-sign`（保持既有调用路径）。

pub use chorus_sign::{
    parse_public_key, public_key_hex, sign_wasm, signing_key_from_seed, verify_wasm,
};
