use futures::{AsyncRead, AsyncReadExt};

pub(crate) const MAX_PACKAGE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_METADATA_BYTES: u64 = 2 * 1024 * 1024;

pub(crate) async fn read_metadata(body: impl AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    body.take(MAX_METADATA_BYTES + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > MAX_METADATA_BYTES {
        return Err(std::io::Error::other("release metadata exceeds 2 MiB"));
    }
    Ok(bytes)
}

#[cfg(test)]
// Test setup and assertions must fail fast if their prerequisites are violated.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    #[test]
    fn metadata_reader_rejects_large_body() {
        futures::executor::block_on(async {
            assert_eq!(read_metadata(&b"ok"[..]).await.unwrap(), b"ok");
            assert!(
                read_metadata(&vec![0; MAX_METADATA_BYTES as usize + 1][..])
                    .await
                    .is_err()
            );
        });
    }
}
