//! Signed release metadata. Trust roots are pinned at build time, never read from the feed.
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::signature::{self, UnparsedPublicKey};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: String,
    signature: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    product: String,
    version: String,
    target: String,
    sha256: String,
    expires_at: u64,
}

pub(crate) fn configured_keys() -> &'static str {
    option_env!("OMNIHUB_RELEASE_PUBLIC_KEYS").unwrap_or("")
}

pub(crate) struct ReleaseIdentity<'a> {
    pub product: &'a str,
    pub version: &'a str,
    pub minimum: &'a str,
    pub target: &'a str,
    pub hash: &'a str,
}

pub(crate) fn verify_manifest(
    bytes: &[u8],
    keys: &str,
    identity: ReleaseIdentity<'_>,
    now: u64,
) -> Result<u64, String> {
    let ReleaseIdentity {
        product,
        version,
        minimum,
        target,
        hash,
    } = identity;
    if bytes.len() > 64 * 1024 {
        return Err("release signature exceeds size limit".into());
    }
    let envelope: Envelope =
        serde_json::from_slice(bytes).map_err(|_| "invalid release signature envelope")?;
    let payload = STANDARD
        .decode(&envelope.payload)
        .map_err(|_| "invalid signed payload")?;
    let sig = STANDARD
        .decode(&envelope.signature)
        .map_err(|_| "invalid signature encoding")?;
    let mut verified = false;
    for key in keys.split(',').filter(|key| !key.trim().is_empty()) {
        let key = STANDARD
            .decode(key.trim())
            .map_err(|_| "invalid release trust key")?;
        if key.len() != 32 {
            return Err("invalid release trust key length".into());
        }
        verified |= UnparsedPublicKey::new(&signature::ED25519, key)
            .verify(&payload, &sig)
            .is_ok();
    }
    if !verified {
        return Err("untrusted release signature".into());
    }
    let manifest: Manifest =
        serde_json::from_slice(&payload).map_err(|_| "invalid signed manifest")?;
    let parse = |v: &str| semver::Version::parse(v.trim_start_matches('v'));
    let actual = parse(&manifest.version).map_err(|_| "invalid manifest version")?;
    let expected = parse(version).map_err(|_| "invalid release version")?;
    let floor = parse(minimum).map_err(|_| "invalid minimum release version")?;
    if manifest.schema != 1
        || manifest.product != product
        || manifest.target != target
        || actual != expected
        || actual < floor
        || manifest.expires_at <= now
        || hash.len() != 64
        || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        || !manifest.sha256.eq_ignore_ascii_case(hash)
    {
        return Err("signed release metadata mismatch or expiry".into());
    }
    Ok(manifest.expires_at)
}

#[cfg(test)]
// Test setup and assertions must fail fast if their prerequisites are violated.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    fn signed(changes: impl FnOnce(&mut serde_json::Value)) -> (Vec<u8>, String) {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap();
        let mut value = serde_json::json!({"schema":1,"product":"omnihub","version":"2.0.0","target":"test-target","sha256":"a".repeat(64),"expires_at":200});
        changes(&mut value);
        let payload = serde_json::to_vec(&value).unwrap();
        (serde_json::to_vec(&serde_json::json!({"payload":STANDARD.encode(&payload),"signature":STANDARD.encode(pair.sign(&payload).as_ref())})).unwrap(), STANDARD.encode(pair.public_key().as_ref()))
    }
    fn verify(bytes: &[u8], keys: &str) -> Result<u64, String> {
        verify_manifest(
            bytes,
            keys,
            ReleaseIdentity {
                product: "omnihub",
                version: "2.0.0",
                minimum: "1.0.0",
                target: "test-target",
                hash: &"a".repeat(64),
            },
            100,
        )
    }
    #[test]
    fn accepts_signed_manifest_and_key_rotation() {
        let (bytes, key) = signed(|_| {});
        assert!(verify(&bytes, &key).is_ok());
        assert!(verify(&bytes, &format!("{},{}", STANDARD.encode([0; 32]), key)).is_ok());
    }
    #[test]
    fn rejects_tampered_wrong_or_expired_metadata() {
        let (bytes, key) = signed(|_| {});
        assert!(verify(&bytes, "").is_err());
        assert!(verify(&bytes, &STANDARD.encode([0; 32])).is_err());
        assert!(verify(b"{}", &key).is_err());
        for field in ["product", "version", "target", "sha256"] {
            let (bytes, key) = signed(|value| value[field] = "wrong".into());
            assert!(verify(&bytes, &key).is_err(), "{field}");
        }
        let (bytes, key) = signed(|value| value["expires_at"] = 100.into());
        assert!(verify(&bytes, &key).is_err());
    }
    #[test]
    fn rejects_rollback_below_minimum() {
        let (bytes, key) = signed(|_| {});
        assert!(
            verify_manifest(
                &bytes,
                &key,
                ReleaseIdentity {
                    product: "omnihub",
                    version: "2.0.0",
                    minimum: "3.0.0",
                    target: "test-target",
                    hash: &"a".repeat(64)
                },
                100
            )
            .is_err()
        );
    }
}
