use gpui::http_client::{AsyncBody, HttpClient, Method, Request};
use std::sync::Arc;

/// Sidecar is bound to the selected archive; mirrors cannot supply a different hash.
pub(crate) async fn authorize_release(
    client: Arc<dyn HttpClient>,
    url: &str,
    product: &str,
    version: &str,
    minimum: &str,
    sha256: &str,
) -> Result<Option<u64>, String> {
    authorize_release_with_keys(
        client,
        url,
        product,
        version,
        minimum,
        sha256,
        super::trust::configured_keys(),
    )
    .await
}

async fn authorize_release_with_keys(
    client: Arc<dyn HttpClient>,
    url: &str,
    product: &str,
    version: &str,
    minimum: &str,
    sha256: &str,
    keys: &str,
) -> Result<Option<u64>, String> {
    if keys.trim().is_empty() {
        return Ok(None);
    }
    let mut sidecar = gpui::http_client::Url::parse(url).map_err(|e| e.to_string())?;
    if sidecar.scheme() != "https" {
        return Err("signed release requires HTTPS".into());
    }
    sidecar.set_path(&format!("{}.manifest.json", sidecar.path()));
    sidecar.set_query(None);
    sidecar.set_fragment(None);
    let request = Request::builder()
        .method(Method::GET)
        .uri(sidecar.as_str())
        .body(AsyncBody::empty())
        .map_err(|e| e.to_string())?;
    let response = client.send(request).await.map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err("release signature is required".into());
    }
    let bytes = super::bounded::read_metadata(response.into_body())
        .await
        .map_err(|e| e.to_string())?;
    let target =
        super::custom_api::platform_download_keys_for(std::env::consts::OS, std::env::consts::ARCH)
            .first()
            .copied()
            .ok_or("unsupported signed release target")?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    super::trust::verify_manifest(
        &bytes,
        keys,
        super::trust::ReleaseIdentity {
            product,
            version,
            minimum,
            target,
            hash: sha256,
        },
        now,
    )
    .map(Some)
}

/// Check again at installation time; an open dialog must not extend signed validity.
pub(crate) fn check_expiry(expiry: Option<u64>, now: u64) -> Result<(), String> {
    if expiry.is_some_and(|expiry| expiry <= now) {
        Err("release signature expired; check for updates again".into())
    } else {
        Ok(())
    }
}
#[cfg(test)]
// Test setup and assertions must fail fast when their prerequisites are violated.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::update::test_support::FakeHttpClient;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ring::signature::{Ed25519KeyPair, KeyPair};

    const PACKAGE_URL: &str = "https://example.test/release.tar.gz?token=test#archive";
    const SIDECAR_URL: &str = "https://example.test/release.tar.gz.manifest.json";

    fn signed_sidecar(valid_signature: bool) -> (String, String, u64) {
        let trusted = Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap();
        let untrusted = Ed25519KeyPair::from_seed_unchecked(&[43; 32]).unwrap();
        let signer = if valid_signature {
            &trusted
        } else {
            &untrusted
        };
        let target = super::super::custom_api::platform_download_keys_for(
            std::env::consts::OS,
            std::env::consts::ARCH,
        )[0];
        let expiry = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3600;
        let payload = serde_json::to_vec(&serde_json::json!({
            "schema": 1, "product": "omnihub", "version": "2.0.0",
            "target": target, "sha256": "a".repeat(64), "expires_at": expiry,
        }))
        .unwrap();
        let envelope = serde_json::json!({
            "payload": STANDARD.encode(&payload),
            "signature": STANDARD.encode(signer.sign(&payload).as_ref()),
        })
        .to_string();
        (
            envelope,
            STANDARD.encode(trusted.public_key().as_ref()),
            expiry,
        )
    }

    async fn authorize(client: Arc<FakeHttpClient>, keys: &str) -> Result<Option<u64>, String> {
        authorize_release_with_keys(
            client,
            PACKAGE_URL,
            "omnihub",
            "2.0.0",
            "1.0.0",
            &"a".repeat(64),
            keys,
        )
        .await
    }

    #[tokio::test]
    async fn strict_mode_accepts_signed_http_sidecar() {
        let (body, keys, expiry) = signed_sidecar(true);
        let client = Arc::new(FakeHttpClient::new(vec![FakeHttpClient::response(
            200, &body,
        )]));
        assert_eq!(authorize(client.clone(), &keys).await, Ok(Some(expiry)));
        let requests = client.take_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, Method::GET);
        assert_eq!(requests[0].uri, SIDECAR_URL);
    }

    #[tokio::test]
    async fn strict_mode_rejects_missing_http_sidecar() {
        let (_, keys, _) = signed_sidecar(true);
        let client = Arc::new(FakeHttpClient::new(vec![FakeHttpClient::response(
            404, "missing",
        )]));
        assert_eq!(
            authorize(client.clone(), &keys).await,
            Err("release signature is required".into()),
        );
        assert_eq!(client.take_requests().len(), 1);
    }

    #[tokio::test]
    async fn strict_mode_rejects_wrong_http_signature() {
        let (body, keys, _) = signed_sidecar(false);
        let client = Arc::new(FakeHttpClient::new(vec![FakeHttpClient::response(
            200, &body,
        )]));
        assert_eq!(
            authorize(client.clone(), &keys).await,
            Err("untrusted release signature".into()),
        );
        assert_eq!(client.take_requests().len(), 1);
    }

    #[tokio::test]
    async fn empty_keys_preserve_sha_mode_without_http_request() {
        let client = Arc::new(FakeHttpClient::new(vec![]));
        for keys in ["", " \t\n"] {
            assert_eq!(authorize(client.clone(), keys).await, Ok(None));
        }
        assert!(client.take_requests().is_empty());
    }

    #[test]
    fn expiry_is_enforced_at_install_time() {
        assert!(super::check_expiry(Some(200), 199).is_ok());
        assert!(super::check_expiry(Some(200), 200).is_err());
        assert!(super::check_expiry(Some(200), 201).is_err());
        assert!(super::check_expiry(None, 201).is_ok());
    }
}
