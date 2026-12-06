//! 同步 bundle AEAD 信封（6.1）
//!
//! 对 BlobVault 后端存储的整体同步 bundle 提供端到端 AEAD 保护。
//!
//! ## 格式（V2 信封）
//!
//! ```text
//! OMNIHUB_SYNC_BUNDLE:V2: || base64(nonce(12) || AES-256-GCM ciphertext)
//! ```
//!
//! - 密钥：argon2id(master_key, 应用级 salt)（与 V3 写入路径共享派生缓存）
//! - AAD：`omnihub.sync-bundle.v2‖owner_id‖bundle_key`
//!   绑定用户身份与存储键，防止 bundle 被挪到其他用户/其他存储键下解密。
//!
//! ## 历史明文（V1）迁移
//!
//! 旧版本以明文 JSON 直接上传 bundle。下载端检测到明文时返回
//! [`BundleAeadError::LegacyPlaintext`]，仅在调用方显式开启迁移信任开关时
//! 接受旧数据，并在本次同步内立即以 V2 信封重加密上传（见 blob_vault_driver）。
//!
//! ## 防回滚
//!
//! AEAD 只保护单条 bundle 的机密性与完整性；针对"用旧备份覆盖新 bundle"的
//! 回滚/重放攻击，由 [`crate::cloud_sync::blob_vault_driver::BundleMeta`] 的
//! 单调 `sequence` 字段 + 本地持久化 last_seen 检查兜底（客户端侧 best-effort）。

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use rand::RngCore;

use crate::crypto::{self, CryptoError};

use aes_gcm::{
    Aes256Gcm, Key, Nonce,
    aead::{Aead, KeyInit, Payload},
};

/// V2 bundle 信封前缀
pub(crate) const BUNDLE_ENVELOPE_PREFIX_V2: &str = "OMNIHUB_SYNC_BUNDLE:V2:";

/// AAD 域分隔符（与格式版本一起构成域分离的 AAD）
const AAD_PREFIX: &str = "omnihub.sync-bundle.v2";
/// AAD 分隔符（U+2016，双竖线；与格式版本一起构成域分离的 AAD）
const AAD_SEPARATOR: &str = "\u{2016}";

/// bundle AEAD 错误类型
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum BundleAeadError {
    /// 信封前缀不是 V2 格式
    UnsupportedEnvelope,
    /// base64 解码失败或载荷长度不合法
    InvalidEnvelope,
    /// AEAD 解密失败（密钥错误、AAD 不匹配或密文被篡改）
    DecryptionFailed,
    /// AEAD 加密失败（理论上仅内部错误会触发）
    EncryptionFailed,
    /// 检测到历史明文 bundle（V1），需要显式迁移信任流程
    LegacyPlaintext,
}

impl std::fmt::Display for BundleAeadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BundleAeadError::UnsupportedEnvelope => write!(f, "unsupported bundle envelope"),
            BundleAeadError::InvalidEnvelope => write!(f, "invalid bundle envelope"),
            BundleAeadError::DecryptionFailed => write!(f, "bundle decryption failed"),
            BundleAeadError::EncryptionFailed => write!(f, "bundle encryption failed"),
            BundleAeadError::LegacyPlaintext => write!(f, "legacy plaintext bundle"),
        }
    }
}

/// 构造 bundle AEAD 的 AAD（绑定格式版本、用户身份与存储键）
pub(crate) fn bundle_aad(owner_id: &str, bundle_key: &str) -> Vec<u8> {
    format!("{AAD_PREFIX}{AAD_SEPARATOR}{owner_id}{AAD_SEPARATOR}{bundle_key}").into_bytes()
}

/// 加密 bundle 明文 JSON 为 V2 信封
///
/// - `master_key`：用户主密钥（argon2id 派生后作为 AES-256-GCM 密钥）
/// - `owner_id`：当前用户身份（未登录时为空串），进入 AAD 绑定
/// - `bundle_key`：BlobVault 存储键，进入 AAD 绑定
pub(crate) fn encrypt_bundle(
    plaintext: &str,
    master_key: &str,
    owner_id: &str,
    bundle_key: &str,
) -> Result<String, BundleAeadError> {
    let key = crypto::derive_sync_bundle_key(master_key);
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key));

    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);

    let aad = bundle_aad(owner_id, bundle_key);
    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plaintext.as_bytes(),
                aad: &aad,
            },
        )
        .map_err(|_| BundleAeadError::EncryptionFailed)?;

    let mut combined = Vec::with_capacity(12 + ciphertext.len());
    combined.extend_from_slice(&nonce_bytes);
    combined.extend_from_slice(&ciphertext);

    Ok(format!(
        "{BUNDLE_ENVELOPE_PREFIX_V2}{}",
        BASE64.encode(&combined)
    ))
}

/// 解密 V2 信封为 bundle 明文 JSON
///
/// `owner_id` / `bundle_key` 必须与加密时一致（进入 AAD），否则解密失败。
pub(crate) fn decrypt_bundle(
    envelope: &str,
    master_key: &str,
    owner_id: &str,
    bundle_key: &str,
) -> Result<String, BundleAeadError> {
    let encoded = envelope
        .strip_prefix(BUNDLE_ENVELOPE_PREFIX_V2)
        .ok_or(BundleAeadError::UnsupportedEnvelope)?;

    let combined = BASE64
        .decode(encoded)
        .map_err(|_| BundleAeadError::InvalidEnvelope)?;

    // V2 载荷：nonce(12) + ciphertext
    if combined.len() < 12 {
        return Err(BundleAeadError::InvalidEnvelope);
    }
    let nonce = Nonce::from_slice(&combined[..12]);
    let ciphertext = &combined[12..];

    let key = crypto::derive_sync_bundle_key(master_key);
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key));

    let aad = bundle_aad(owner_id, bundle_key);
    let plaintext = cipher
        .decrypt(
            nonce,
            Payload {
                msg: ciphertext,
                aad: &aad,
            },
        )
        .map_err(|_| BundleAeadError::DecryptionFailed)?;

    String::from_utf8(plaintext).map_err(|_| BundleAeadError::InvalidEnvelope)
}

/// 判断下载到的 blob 是否为历史明文 JSON bundle（V1 时代产物）
///
/// 以 `{` 开头（忽略首部空白）即视为明文 JSON；V2 信封必然以固定前缀开头。
pub(crate) fn looks_like_legacy_plaintext(data: &[u8]) -> bool {
    let trimmed = String::from_utf8_lossy(data);
    trimmed.trim_start().starts_with('{')
}

/// 将 [`BundleAeadError`] 映射为 [`CryptoError`]（供云同步错误链复用）
impl From<BundleAeadError> for CryptoError {
    fn from(e: BundleAeadError) -> Self {
        match e {
            BundleAeadError::LegacyPlaintext => CryptoError::InvalidDataFormat,
            _ => CryptoError::DecryptionFailed,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;

    const TEST_KEY: &str = "test-bundle-master-key";
    const TEST_OWNER: &str = "user-42";
    const TEST_BUNDLE_KEY: &str = "omnihub-vault.bundle";

    #[test]
    fn roundtrip_encrypt_decrypt() {
        let plaintext = r#"{"meta":{"version":1,"timestamp":123,"type_timestamps":{}}}"#;
        let envelope = encrypt_bundle(plaintext, TEST_KEY, TEST_OWNER, TEST_BUNDLE_KEY).unwrap();
        assert!(envelope.starts_with(BUNDLE_ENVELOPE_PREFIX_V2));
        // 明文不得出现在信封中
        assert!(!envelope.contains("type_timestamps"));

        let decrypted = decrypt_bundle(&envelope, TEST_KEY, TEST_OWNER, TEST_BUNDLE_KEY).unwrap();
        assert_eq!(plaintext, decrypted);
    }

    #[test]
    fn wrong_master_key_fails() {
        let plaintext = "{}";
        let envelope = encrypt_bundle(plaintext, TEST_KEY, TEST_OWNER, TEST_BUNDLE_KEY).unwrap();
        assert_eq!(
            decrypt_bundle(&envelope, "wrong-key", TEST_OWNER, TEST_BUNDLE_KEY),
            Err(BundleAeadError::DecryptionFailed)
        );
    }

    #[test]
    fn wrong_owner_id_fails() {
        // AAD 绑定用户：换一个 owner_id 必须解密失败（跨用户重放防护）
        let plaintext = "{}";
        let envelope = encrypt_bundle(plaintext, TEST_KEY, TEST_OWNER, TEST_BUNDLE_KEY).unwrap();
        assert_eq!(
            decrypt_bundle(&envelope, TEST_KEY, "attacker-user", TEST_BUNDLE_KEY),
            Err(BundleAeadError::DecryptionFailed)
        );
        // 未登录（空 owner）上下文也无法解密为其他用户加密的 bundle
        assert_eq!(
            decrypt_bundle(&envelope, TEST_KEY, "", TEST_BUNDLE_KEY),
            Err(BundleAeadError::DecryptionFailed)
        );
    }

    #[test]
    fn wrong_bundle_key_fails() {
        // AAD 绑定存储键：把 bundle 挪到其他 key 下必须解密失败
        let plaintext = "{}";
        let envelope = encrypt_bundle(plaintext, TEST_KEY, TEST_OWNER, TEST_BUNDLE_KEY).unwrap();
        assert_eq!(
            decrypt_bundle(&envelope, TEST_KEY, TEST_OWNER, "other-bundle.key"),
            Err(BundleAeadError::DecryptionFailed)
        );
    }

    #[test]
    fn tampered_ciphertext_fails() {
        let plaintext = "{}";
        let envelope = encrypt_bundle(plaintext, TEST_KEY, TEST_OWNER, TEST_BUNDLE_KEY).unwrap();
        let mut bytes = envelope.into_bytes();
        // 翻转 base64 载荷最后一个字符（保持长度合法）
        let last = bytes.len() - 1;
        bytes[last] = if bytes[last] == b'A' { b'B' } else { b'A' };
        assert_eq!(
            decrypt_bundle(
                std::str::from_utf8(&bytes).unwrap(),
                TEST_KEY,
                TEST_OWNER,
                TEST_BUNDLE_KEY
            ),
            Err(BundleAeadError::DecryptionFailed)
        );
    }

    #[test]
    fn unsupported_and_malformed_envelopes() {
        assert_eq!(
            decrypt_bundle(
                "OMNIHUB_SYNC_BUNDLE:V9:AAAA",
                TEST_KEY,
                TEST_OWNER,
                TEST_BUNDLE_KEY
            ),
            Err(BundleAeadError::UnsupportedEnvelope)
        );
        assert_eq!(
            decrypt_bundle(
                &format!("{BUNDLE_ENVELOPE_PREFIX_V2}!!!not-base64!!!"),
                TEST_KEY,
                TEST_OWNER,
                TEST_BUNDLE_KEY
            ),
            Err(BundleAeadError::InvalidEnvelope)
        );
        // 过短载荷（只有 nonce 没有 ciphertext 也解不出合法密文）
        assert_eq!(
            decrypt_bundle(
                &format!("{BUNDLE_ENVELOPE_PREFIX_V2}{}", BASE64.encode([0u8; 4])),
                TEST_KEY,
                TEST_OWNER,
                TEST_BUNDLE_KEY
            ),
            Err(BundleAeadError::InvalidEnvelope)
        );
    }

    #[test]
    fn legacy_plaintext_detection() {
        assert!(looks_like_legacy_plaintext(br#"{"meta":{}}"#));
        assert!(looks_like_legacy_plaintext(b"  \n {\"meta\":{}}"));
        assert!(!looks_like_legacy_plaintext(b"OMNIHUB_SYNC_BUNDLE:V2:AAAA"));
        assert!(!looks_like_legacy_plaintext(b""));
    }

    #[test]
    fn encrypt_is_nondeterministic() {
        // 随机 nonce：同一明文两次加密产生不同信封
        let plaintext = "{}";
        let a = encrypt_bundle(plaintext, TEST_KEY, TEST_OWNER, TEST_BUNDLE_KEY).unwrap();
        let b = encrypt_bundle(plaintext, TEST_KEY, TEST_OWNER, TEST_BUNDLE_KEY).unwrap();
        assert_ne!(a, b);
    }
}
