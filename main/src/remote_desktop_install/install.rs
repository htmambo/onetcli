use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use remote_desktop::{
    PROVIDER_MANIFEST_FILE, RemoteDesktopProtocol, RemoteDesktopProviderManifest,
};
use rust_i18n::t;

use crate::update::extract::{ExtractionLimits, extract_archive_with_limits, private_temp_dir};
use crate::update::util::parse_version;

const PROVIDER_LIMITS: ExtractionLimits = ExtractionLimits {
    entry_bytes: 256 * 1024 * 1024,
    total_bytes: 512 * 1024 * 1024,
    entries: 4096,
};
const MAX_PROVIDER_MANIFEST_BYTES: u64 = 2 * 1024 * 1024;

/// 用户级远程桌面插件目录，必须与 remote_desktop crate 的默认目录保持一致。
pub(crate) fn default_providers_root() -> anyhow::Result<PathBuf> {
    Ok(one_core::storage::get_config_dir()?
        .join("extensions")
        .join("remote_desktop_providers"))
}

pub(crate) fn install_provider_from_archive(
    archive: &Path,
    providers_root: &Path,
    protocol: RemoteDesktopProtocol,
    version: &str,
) -> anyhow::Result<PathBuf> {
    let staging = private_temp_dir("omnihub-provider-extract-", None).with_context(|| {
        t!(
            "RemoteDesktopInstall.create_staging_dir_failed",
            path = std::env::temp_dir().display().to_string()
        )
        .to_string()
    })?;
    install_from_staging(
        archive,
        staging.path(),
        providers_root,
        protocol,
        version,
        PROVIDER_LIMITS,
    )
}

fn install_from_staging(
    archive: &Path,
    staging: &Path,
    providers_root: &Path,
    protocol: RemoteDesktopProtocol,
    version: &str,
    limits: ExtractionLimits,
) -> anyhow::Result<PathBuf> {
    let payload = staging.join("payload");
    extract_archive_with_limits(archive, &payload, limits).with_context(|| {
        t!(
            "RemoteDesktopInstall.unpack_provider_archive_failed",
            path = payload.display().to_string()
        )
        .to_string()
    })?;
    let package_root = locate_package_root(&payload)?;
    validate_provider(&package_root, protocol, version)?;

    fs::create_dir_all(providers_root).with_context(|| {
        t!(
            "RemoteDesktopInstall.create_provider_dir_failed",
            path = providers_root.display().to_string()
        )
        .to_string()
    })?;
    let transaction = private_temp_dir(".omnihub-provider-install-", Some(providers_root))?;
    let prepared = transaction.path().join("new");
    copy_dir_recursive(&package_root, &prepared)?;

    // Keep the lock file in place so concurrent processes lock the same file.
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(providers_root.join(".install-lock"))?;
    lock.lock()?;
    let target = providers_root.join(protocol.provider_id());
    replace_provider(&prepared, &target, transaction)?;
    Ok(target)
}

fn replace_provider(
    prepared: &Path,
    target: &Path,
    transaction: tempfile::TempDir,
) -> anyhow::Result<()> {
    let backup = transaction.path().join("previous");
    let had_previous = match fs::symlink_metadata(target) {
        Ok(_) => {
            fs::rename(target, &backup).with_context(|| {
                t!(
                    "RemoteDesktopInstall.backup_existing_provider_failed",
                    path = target.display().to_string()
                )
                .to_string()
            })?;
            true
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => false,
        Err(err) => return Err(err.into()),
    };
    if let Err(error) = fs::rename(prepared, target) {
        if had_previous {
            if let Err(restore_error) = fs::rename(&backup, target) {
                // Leave the backup available for recovery if the filesystem rejects the rollback.
                let _ = transaction.keep();
                return Err(anyhow!(
                    "install failed: {error}; failed to restore provider from {}: {restore_error}",
                    backup.display()
                ));
            }
        }
        return Err(error.into());
    }
    Ok(())
}

fn validate_provider(
    package_root: &Path,
    protocol: RemoteDesktopProtocol,
    version: &str,
) -> anyhow::Result<()> {
    let path = package_root.join(PROVIDER_MANIFEST_FILE);
    let mut content = Vec::new();
    File::open(&path)?
        .take(MAX_PROVIDER_MANIFEST_BYTES + 1)
        .read_to_end(&mut content)?;
    if content.len() as u64 > MAX_PROVIDER_MANIFEST_BYTES {
        anyhow::bail!("provider manifest exceeds 2 MiB");
    }
    let manifest: RemoteDesktopProviderManifest =
        serde_json::from_slice(&content).with_context(|| {
            t!(
                "RemoteDesktopInstall.parse_provider_manifest_failed",
                path = path.display().to_string()
            )
            .to_string()
        })?;
    manifest.validate()?;
    if manifest.id != protocol.provider_id() || manifest.protocol != protocol {
        anyhow::bail!(
            "provider manifest does not match the selected id and protocol ({})",
            protocol.provider_id()
        );
    }
    let version =
        parse_version(version).ok_or_else(|| anyhow!("invalid selected provider version"))?;
    let manifest_version = semver::Version::parse(manifest.version.trim())
        .map_err(|error| anyhow!("invalid provider manifest version: {error}"))?;
    if manifest_version != version {
        anyhow::bail!(
            "provider manifest version {} does not match the selected version {version}",
            manifest.version
        );
    }
    Ok(())
}

fn locate_package_root(staging: &Path) -> anyhow::Result<PathBuf> {
    if staging.join(PROVIDER_MANIFEST_FILE).exists() {
        return Ok(staging.to_path_buf());
    }
    let mut candidates = Vec::new();
    for entry in std::fs::read_dir(staging)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || is_ignored_name(&entry.file_name()) {
            continue;
        }
        if entry.path().join(PROVIDER_MANIFEST_FILE).exists() {
            candidates.push(entry.path());
        }
    }
    match candidates.as_slice() {
        [dir] => Ok(dir.clone()),
        [] => Err(anyhow!(
            t!(
                "RemoteDesktopInstall.package_missing_manifest",
                file = PROVIDER_MANIFEST_FILE
            )
            .to_string()
        )),
        _ => Err(anyhow!(
            t!("RemoteDesktopInstall.package_multiple_provider_dirs").to_string()
        )),
    }
}

fn is_ignored_name(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    name == ".DS_Store" || name == "__MACOSX" || name.starts_with("._")
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dst).with_context(|| {
        t!(
            "RemoteDesktopInstall.create_directory_failed",
            path = dst.display().to_string()
        )
        .to_string()
    })?;
    for entry in std::fs::read_dir(src).with_context(|| {
        t!(
            "RemoteDesktopInstall.read_directory_failed",
            path = src.display().to_string()
        )
        .to_string()
    })? {
        let entry = entry?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        let metadata = std::fs::symlink_metadata(&path).with_context(|| {
            t!(
                "RemoteDesktopInstall.read_file_metadata_failed",
                path = path.display().to_string()
            )
            .to_string()
        })?;
        if metadata.file_type().is_symlink() {
            anyhow::bail!(
                t!(
                    "RemoteDesktopInstall.symlink_copy_rejected",
                    path = path.display().to_string()
                )
                .to_string()
            );
        }
        if metadata.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else {
            std::fs::copy(&path, &target).with_context(|| {
                t!(
                    "RemoteDesktopInstall.copy_file_failed",
                    path = path.display().to_string()
                )
                .to_string()
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn install_provider_from_archive_installs_and_replaces() {
        let temp = tempfile::TempDir::new().unwrap();
        let archive = build_provider_archive(temp.path(), "vnc", Some(provider_json()));
        let providers_root = temp.path().join("providers");

        let target = install_provider_from_archive(
            &archive,
            &providers_root,
            RemoteDesktopProtocol::Vnc,
            "1.2.3",
        )
        .unwrap();

        assert!(target.join(PROVIDER_MANIFEST_FILE).exists());
        let loaded = remote_desktop::RemoteDesktopProviderRegistry::load_provider_from_dir(&target)
            .unwrap()
            .expect("插件应能加载");
        assert_eq!("vnc", loaded.id);
        assert_eq!("1.2.3", loaded.version);

        // 重复安装走替换路径，也应成功
        let target = install_provider_from_archive(
            &archive,
            &providers_root,
            RemoteDesktopProtocol::Vnc,
            "1.2.3",
        )
        .unwrap();
        assert!(target.join(PROVIDER_MANIFEST_FILE).exists());
        let loaded =
            remote_desktop::RemoteDesktopProviderRegistry::load_provider_from_dir(&target).unwrap();
        assert!(loaded.is_some());
    }

    #[test]
    fn install_provider_from_archive_rejects_package_without_manifest() {
        let temp = tempfile::TempDir::new().unwrap();
        let archive = build_provider_archive(temp.path(), "vnc", None);
        let providers_root = temp.path().join("providers");

        assert!(
            install_provider_from_archive(
                &archive,
                &providers_root,
                RemoteDesktopProtocol::Vnc,
                "1.2.3"
            )
            .is_err()
        );
    }

    #[test]
    fn install_provider_rejects_mismatched_package_and_preserves_files() {
        let temp = tempfile::TempDir::new().unwrap();
        let providers_root = temp.path().join("providers");
        let archive = build_provider_archive(temp.path(), "vnc", Some(provider_json()));
        let target = install_provider_from_archive(
            &archive,
            &providers_root,
            RemoteDesktopProtocol::Vnc,
            "1.2.3",
        )
        .unwrap();
        let helper = target.join("omnihub-vnc-helper");
        std::fs::write(&helper, b"installed version").unwrap();

        let manifests = [
            provider_json().replace("1.2.3", "unknown"),
            provider_json().replace("\"version\": \"1.2.3\"", "\"version\": \"v1.2.3\""),
            provider_json().replace("1.2.3", "1.2.4"),
            provider_json().replace(r#""id": "vnc""#, r#""id": "rdp""#),
            provider_json().replace(r#""protocol": "vnc""#, r#""protocol": "rdp""#),
        ];
        for manifest in manifests {
            let archive = build_provider_archive(temp.path(), "vnc", Some(&manifest));
            assert!(
                install_provider_from_archive(
                    &archive,
                    &providers_root,
                    RemoteDesktopProtocol::Vnc,
                    "1.2.3"
                )
                .is_err()
            );
            assert_eq!(fs::read(&helper).unwrap(), b"installed version");
        }
        assert!(!providers_root.join("rdp").exists());
    }

    #[test]
    fn replacement_failure_restores_provider_and_removes_staging() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("vnc");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("helper"), b"installed version").unwrap();
        let transaction = private_temp_dir("provider-transaction-", Some(temp.path())).unwrap();
        let transaction_path = transaction.path().to_owned();
        let prepared = transaction_path.join("unavailable");

        assert!(replace_provider(&prepared, &target, transaction).is_err());
        assert_eq!(
            fs::read(target.join("helper")).unwrap(),
            b"installed version"
        );
        assert!(!transaction_path.exists());
    }

    #[test]
    fn provider_zip_installs_from_the_archive_root() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("provider.zip");
        let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
        zip.start_file(PROVIDER_MANIFEST_FILE, options).unwrap();
        zip.write_all(provider_json().as_bytes()).unwrap();
        zip.start_file("omnihub-vnc-helper", options).unwrap();
        zip.write_all(b"helper").unwrap();
        zip.finish().unwrap();

        let target = install_provider_from_archive(
            &archive,
            &temp.path().join("providers"),
            RemoteDesktopProtocol::Vnc,
            "v1.2.3",
        )
        .unwrap();

        assert_eq!(
            fs::read(target.join("omnihub-vnc-helper")).unwrap(),
            b"helper"
        );
        let entries = fs::read_dir(target.parent().unwrap()).unwrap().count();
        assert_eq!(
            entries, 2,
            "only the installed provider and the lock should remain"
        );
    }

    fn provider_json() -> &'static str {
        r#"{
            "id": "vnc",
            "name": "VNC",
            "description": "VNC provider",
            "version": "1.2.3",
            "protocol": "vnc",
            "entry": { "command": "./omnihub-vnc-helper" },
            "capabilities": { "resize": "remote_resize", "clipboard_text": true, "cursor_shape": true, "audio": false, "file_transfer": false }
        }"#
    }

    fn build_provider_archive(dir: &Path, id: &str, manifest: Option<&str>) -> PathBuf {
        let archive_path = dir.join(format!("{id}-provider.tar.gz"));
        let file = std::fs::File::create(&archive_path).unwrap();
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        if let Some(manifest) = manifest {
            append_file(
                &mut builder,
                &format!("{id}/{PROVIDER_MANIFEST_FILE}"),
                manifest.as_bytes(),
            );
        }
        append_file(
            &mut builder,
            &format!("{id}/omnihub-{id}-helper"),
            b"helper",
        );
        let encoder = builder.into_inner().unwrap();
        encoder.finish().unwrap();
        archive_path
    }

    fn append_file<W: Write>(builder: &mut tar::Builder<W>, name: &str, bytes: &[u8]) {
        let mut header = tar::Header::new_gnu();
        header.set_path(name).unwrap();
        header.set_size(bytes.len() as u64);
        header.set_cksum();
        builder.append(&header, bytes).unwrap();
    }
}
