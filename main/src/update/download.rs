use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::bounded::MAX_PACKAGE_BYTES;
use futures::AsyncReadExt;
use gpui::http_client::{AsyncBody, HttpClient, Method, Request, http};
use rust_i18n::t;
use sha2::{Digest, Sha256};
use tokio::fs;
use tokio::io::AsyncWriteExt;

pub(crate) async fn download_update_file<F>(
    http_client: Arc<dyn HttpClient>,
    download_url: &str,
    download_path: &Path,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u64, Option<u64>),
{
    if let Some(parent) = download_path.parent() {
        fs::create_dir_all(parent).await.map_err(|err| {
            t!(
                "UpdateDownload.create_download_dir_failed",
                err = err.to_string()
            )
            .to_string()
        })?;

        // 设置目录权限为仅当前用户可访问，防止 TOCTOU 攻击
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let permissions = std::fs::Permissions::from_mode(0o700);
            std::fs::set_permissions(parent, permissions).map_err(|err| {
                t!(
                    "UpdateDownload.set_download_dir_permissions_failed",
                    err = err.to_string()
                )
                .to_string()
            })?;
        }

        // 清理目录中超过 7 天的旧下载文件
        cleanup_old_downloads(parent).await;
    }

    let request = Request::builder()
        .method(Method::GET)
        .uri(download_url)
        .header("Accept", "application/octet-stream")
        .body(AsyncBody::empty())
        .map_err(|err| {
            t!(
                "UpdateDownload.build_download_request_failed",
                err = err.to_string()
            )
            .to_string()
        })?;

    let response = http_client.send(request).await.map_err(|err| {
        t!(
            "UpdateDownload.send_download_request_failed",
            err = err.to_string()
        )
        .to_string()
    })?;

    if !response.status().is_success() {
        return Err(t!(
            "UpdateDownload.update_package_download_failed",
            status = response.status().to_string()
        )
        .to_string());
    }

    let total_bytes = response
        .headers()
        .get(http::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());

    let mut body = response.into_body();
    if total_bytes.is_some_and(|size| size > MAX_PACKAGE_BYTES) {
        return Err("update package exceeds 2 GiB".into());
    }
    let mut file = fs::File::create(download_path).await.map_err(|err| {
        t!(
            "UpdateDownload.create_update_file_failed",
            err = err.to_string()
        )
        .to_string()
    })?;

    let mut downloaded = 0;
    let mut buffer = vec![0u8; 8192];

    loop {
        let read = body.read(&mut buffer).await.map_err(|err| {
            t!(
                "UpdateDownload.read_update_data_failed",
                err = err.to_string()
            )
            .to_string()
        })?;
        if read == 0 {
            break;
        }

        if downloaded + read as u64 > MAX_PACKAGE_BYTES {
            return Err("update package exceeds 2 GiB".into());
        }
        file.write_all(&buffer[..read]).await.map_err(|err| {
            t!(
                "UpdateDownload.write_update_file_failed",
                err = err.to_string()
            )
            .to_string()
        })?;

        downloaded += read as u64;
        on_progress(downloaded, total_bytes);
    }

    file.flush().await.map_err(|err| {
        t!(
            "UpdateDownload.flush_update_file_failed",
            err = err.to_string()
        )
        .to_string()
    })?;
    file.sync_all().await.map_err(|err| {
        t!(
            "UpdateDownload.sync_update_file_failed",
            err = err.to_string()
        )
        .to_string()
    })?;

    Ok(())
}

pub(crate) async fn download_update_file_from_sources<F>(
    http_client: Arc<dyn HttpClient>,
    download_urls: &[String],
    download_path: &Path,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u64, Option<u64>),
{
    let mut last_error = None;
    for download_url in download_urls {
        match download_update_file(
            http_client.clone(),
            download_url,
            download_path,
            |done, total| {
                on_progress(done, total);
            },
        )
        .await
        {
            Ok(()) => return Ok(()),
            Err(err) => {
                let _ = std::fs::remove_file(download_path);
                last_error = Some(err);
            }
        }
    }

    Err(last_error.unwrap_or_else(|| t!("UpdateDownload.no_download_source_available").to_string()))
}

pub(crate) fn build_download_path(
    version: &str,
    download_url: &str,
) -> Result<(PathBuf, tempfile::TempDir), String> {
    let file_name = download_file_name(version, download_url);
    // Private unpredictable directory prevents another local user precreating
    // a symlink/file at the installer path. The caller holds the directory guard.
    let mut builder = tempfile::Builder::new();
    builder.prefix("omnihub-update-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir().map_err(|error| error.to_string())?;
    Ok((dir.path().join(file_name), dir))
}

fn download_file_name(version: &str, download_url: &str) -> String {
    let parsed = http::Uri::try_from(download_url).ok();
    let extension = parsed
        .and_then(|uri| uri.path().rsplit('/').next().map(|path| path.to_string()))
        .map(|name| archive_extension(&name))
        .unwrap_or_default();

    let base_name = format!("omnihub-update-{}", version.replace('/', "-"));
    if extension.is_empty() {
        base_name
    } else {
        format!("{base_name}{extension}")
    }
}

fn archive_extension(file_name: &str) -> String {
    if file_name.ends_with(".tar.gz") {
        return ".tar.gz".to_string();
    }

    if file_name.ends_with(".tgz") {
        return ".tgz".to_string();
    }

    if file_name.ends_with(".zip") {
        return ".zip".to_string();
    }

    Path::new(file_name)
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default()
}

/// 校验下载文件的 SHA256 哈希值。
/// 固定内存分块读取；必须从 blocking worker 调用。
pub(crate) fn verify_sha256(path: &Path, expected: &str) -> Result<(), String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|err| {
        t!(
            "UpdateDownload.read_download_file_failed",
            err = err.to_string()
        )
        .to_string()
    })?;

    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let count = file.read(&mut buffer).map_err(|err| err.to_string())?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > MAX_PACKAGE_BYTES {
            return Err("update package exceeds 2 GiB".into());
        }
        hasher.update(&buffer[..count]);
    }
    let hash = hasher.finalize();
    let actual = format!("{:x}", hash);
    let expected_lower = expected.trim().to_lowercase();

    if actual != expected_lower {
        return Err(t!(
            "UpdateDownload.sha256_mismatch",
            expected = expected_lower,
            actual = actual
        )
        .to_string());
    }

    Ok(())
}

pub(crate) async fn verify_sha256_background(
    path: PathBuf,
    expected: String,
) -> Result<(), String> {
    smol::unblock(move || verify_sha256(&path, &expected)).await
}

async fn cleanup_old_downloads(dir: &Path) {
    let Ok(mut entries) = fs::read_dir(dir).await else {
        return;
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path.is_file() {
            if let Ok(metadata) = fs::metadata(&path).await {
                if let Ok(modified) = metadata.modified() {
                    if let Ok(age) = modified.elapsed() {
                        if age > std::time::Duration::from_secs(7 * 24 * 3600) {
                            let _ = fs::remove_file(&path).await;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
// Test setup and assertions must fail fast if their prerequisites are violated.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::sync::Arc;

    use gpui::http_client::HttpClient;

    use super::{download_file_name, download_update_file_from_sources};
    use crate::update::test_support::FakeHttpClient;

    #[test]
    fn download_directory_is_private_unique_and_removed_on_drop() {
        let (path, directory) =
            super::build_download_path("1.0", "https://example.invalid/a.zip").unwrap();
        let (other, other_directory) =
            super::build_download_path("1.0", "https://example.invalid/a.zip").unwrap();
        assert_ne!(path, other);
        assert_eq!(path.parent(), Some(directory.path()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(directory.path())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        let parent = directory.path().to_owned();
        drop(directory);
        assert!(!parent.exists());
        assert!(other_directory.path().exists());
    }

    #[test]
    fn download_file_name_preserves_tar_gz_suffix() {
        let file_name = download_file_name(
            "0.3.2",
            "https://example.com/omnihub-x86_64-apple-darwin.tar.gz",
        );

        assert_eq!(file_name, "omnihub-update-0.3.2.tar.gz");
    }

    #[test]
    fn download_file_name_preserves_zip_suffix() {
        let file_name = download_file_name(
            "0.3.2",
            "https://example.com/omnihub-x86_64-pc-windows-msvc.zip",
        );

        assert_eq!(file_name, "omnihub-update-0.3.2.zip");
    }

    #[tokio::test]
    async fn download_update_file_from_sources_falls_back_to_second_url() {
        let temp_dir = tempfile::TempDir::new().expect("创建临时目录失败");
        let download_path = temp_dir.path().join("omnihub.tar.gz");
        let client = Arc::new(FakeHttpClient::new(vec![
            FakeHttpClient::response(503, "unavailable"),
            FakeHttpClient::response(200, "payload-ok"),
        ]));
        let http_client: Arc<dyn HttpClient> = client.clone();

        download_update_file_from_sources(
            http_client,
            &[
                "https://primary.example/omnihub.tar.gz".to_string(),
                "https://fallback.example/omnihub.tar.gz".to_string(),
            ],
            &download_path,
            |_, _| {},
        )
        .await
        .expect("第二源应下载成功");

        let content = std::fs::read_to_string(&download_path).expect("读取下载文件失败");
        assert_eq!(content, "payload-ok");
        assert_eq!(client.take_requests().len(), 2);
    }
}

#[cfg(test)]
// Test setup and assertions must fail fast if their prerequisites are violated.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod integrity_tests {
    use super::*;
    #[test]
    fn hashing_covers_multiple_buffers_and_rejects_tampering() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("archive");
        let bytes = vec![0x5a; 3 * 64 * 1024 + 1];
        std::fs::write(&path, &bytes).unwrap();
        let expected = format!("{:x}", Sha256::digest(&bytes));
        assert!(verify_sha256(&path, &expected).is_ok());
        std::fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
        assert!(verify_sha256(&path, &expected).is_err());
    }
}
