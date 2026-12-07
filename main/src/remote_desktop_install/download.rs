use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::anyhow;
use futures::AsyncReadExt;
use gpui::http_client::{AsyncBody, HttpClient, Method, Request, http};
use rust_i18n::t;
use tokio::fs;
use tokio::io::AsyncWriteExt;

const BUFFER_SIZE: usize = 8192;

pub(crate) struct DownloadedPackage {
    pub path: PathBuf,
    _directory: tempfile::TempDir,
}

/// 下载远程桌面插件包到临时目录并校验 SHA256，返回本地文件路径。
pub(crate) async fn download_package(
    http_client: Arc<dyn HttpClient>,
    url: &str,
    expected_sha256: &str,
    mut on_progress: impl FnMut(u64, Option<u64>) + Send,
) -> anyhow::Result<DownloadedPackage> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("omnihub-provider-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let directory = builder.tempdir()?;
    let download_path = directory.path().join(package_file_name(url)?);

    if let Err(error) = download_to_file(http_client, url, &download_path, &mut on_progress).await {
        let _ = fs::remove_file(&download_path).await;
        return Err(error);
    }
    if let Err(error) = crate::update::download::verify_sha256_background(
        download_path.clone(),
        expected_sha256.to_string(),
    )
    .await
    {
        let _ = fs::remove_file(&download_path).await;
        return Err(anyhow!(error));
    }
    Ok(DownloadedPackage {
        path: download_path,
        _directory: directory,
    })
}

async fn download_to_file(
    http_client: Arc<dyn HttpClient>,
    url: &str,
    download_path: &Path,
    on_progress: &mut impl FnMut(u64, Option<u64>),
) -> anyhow::Result<()> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(url)
        .header("Accept", "application/octet-stream")
        .body(AsyncBody::empty())
        .map_err(|error| {
            anyhow!(
                "{}",
                t!(
                    "RemoteDesktopInstall.build_download_request_failed",
                    error = error.to_string()
                )
            )
        })?;
    let response = http_client.send(request).await.map_err(|error| {
        anyhow!(
            "{}",
            t!(
                "RemoteDesktopInstall.send_download_request_failed",
                error = error.to_string()
            )
        )
    })?;
    if !response.status().is_success() {
        anyhow::bail!(
            "{}",
            t!(
                "RemoteDesktopInstall.provider_package_download_failed",
                status = response.status().to_string()
            )
        );
    }

    let total_bytes = response
        .headers()
        .get(http::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());

    if total_bytes.is_some_and(|size| size > crate::update::bounded::MAX_PACKAGE_BYTES) {
        anyhow::bail!("provider package exceeds 2 GiB");
    }
    let mut body = response.into_body();
    let mut file = fs::File::create(download_path).await.map_err(|error| {
        anyhow!(
            "{}",
            t!(
                "RemoteDesktopInstall.create_provider_package_file_failed",
                error = error.to_string()
            )
        )
    })?;
    let mut downloaded = 0;
    let mut buffer = vec![0u8; BUFFER_SIZE];
    loop {
        let read = body.read(&mut buffer).await.map_err(|error| {
            anyhow!(
                "{}",
                t!(
                    "RemoteDesktopInstall.read_provider_package_data_failed",
                    error = error.to_string()
                )
            )
        })?;
        if read == 0 {
            break;
        }
        if downloaded + read as u64 > crate::update::bounded::MAX_PACKAGE_BYTES {
            anyhow::bail!("provider package exceeds 2 GiB");
        }
        file.write_all(&buffer[..read]).await.map_err(|error| {
            anyhow!(
                "{}",
                t!(
                    "RemoteDesktopInstall.write_provider_package_file_failed",
                    error = error.to_string()
                )
            )
        })?;
        downloaded += read as u64;
        on_progress(downloaded, total_bytes);
    }
    file.flush().await.map_err(|error| {
        anyhow!(
            "{}",
            t!(
                "RemoteDesktopInstall.flush_provider_package_file_failed",
                error = error.to_string()
            )
        )
    })?;
    file.sync_all().await.map_err(|error| {
        anyhow!(
            "{}",
            t!(
                "RemoteDesktopInstall.sync_provider_package_file_failed",
                error = error.to_string()
            )
        )
    })?;
    Ok(())
}

fn package_file_name(url: &str) -> anyhow::Result<String> {
    let uri = http::Uri::try_from(url).map_err(|error| {
        anyhow!(
            "{}",
            t!(
                "RemoteDesktopInstall.provider_package_url_invalid",
                error = error.to_string()
            )
        )
    })?;
    uri.path()
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .map(|name| name.to_string())
        .ok_or_else(|| {
            anyhow!(
                "{}",
                t!(
                    "RemoteDesktopInstall.provider_package_url_missing_filename",
                    url = url.to_string()
                )
            )
        })
}

#[cfg(test)]
// Test setup and assertions must fail fast if their prerequisites are violated.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::update::test_support::FakeHttpClient;
    use sha2::{Digest, Sha256};

    #[tokio::test]
    async fn package_directory_is_private_and_removed_on_drop() {
        let client = Arc::new(FakeHttpClient::new(vec![FakeHttpClient::response(
            200, "payload",
        )]));
        let digest = format!("{:x}", Sha256::digest(b"payload"));
        let package = download_package(
            client,
            "https://example.invalid/provider.zip",
            &digest,
            |_, _| {},
        )
        .await
        .unwrap();
        let directory = package.path.parent().unwrap().to_owned();
        assert_eq!(std::fs::read(&package.path).unwrap(), b"payload");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        drop(package);
        assert!(!directory.exists());
    }
}
