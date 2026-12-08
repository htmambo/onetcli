mod limits;
mod tar_gz;
mod zip_archive;

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use rust_i18n::t;

pub(crate) use limits::ExtractionLimits;

const UPDATE_LIMITS: ExtractionLimits = ExtractionLimits {
    entry_bytes: 1024 * 1024 * 1024,
    total_bytes: 2 * 1024 * 1024 * 1024,
    entries: 16_384,
};

pub(crate) fn private_temp_dir(
    prefix: &str,
    parent: Option<&Path>,
) -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    match parent {
        Some(path) => builder.tempdir_in(path),
        None => builder.tempdir(),
    }
}

pub(crate) fn extract_archive(archive: &Path, dest_dir: &Path) -> Result<(), String> {
    let is_zip = archive
        .extension()
        .is_some_and(|extension| extension == "zip");
    if is_zip && !cfg!(target_os = "windows") {
        return Err(t!("UpdateExtract.zip_unsupported_on_platform").to_string());
    }
    extract_archive_with_limits(archive, dest_dir, UPDATE_LIMITS).map_err(|err| {
        if is_zip {
            t!(
                "UpdateExtract.extract_zip_update_failed",
                err = err.to_string()
            )
            .to_string()
        } else {
            t!("UpdateExtract.extract_tar_gz_failed", err = err.to_string()).to_string()
        }
    })
}

pub(crate) fn extract_archive_with_limits(
    archive: &Path,
    dest_dir: &Path,
    limits: ExtractionLimits,
) -> io::Result<()> {
    let name = archive
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let extract = if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        tar_gz::extract
    } else if name.ends_with(".zip") {
        zip_archive::extract
    } else {
        return Err(io::Error::other(
            t!(
                "UpdateExtract.unsupported_archive_format",
                path = archive.display().to_string()
            )
            .to_string(),
        ));
    };
    let file = File::open(archive)?;
    // The caller owns a private outer directory. Create a new extraction tree
    // so that archived paths cannot encounter pre-existing files or links.
    fs::create_dir(dest_dir)?;
    extract(file, dest_dir, limits)
}

fn output_path(dest_dir: &Path, path: &Path) -> io::Result<PathBuf> {
    let mut output = dest_dir.to_path_buf();
    for (depth, component) in path.components().enumerate() {
        match component {
            Component::Normal(name) if depth < 64 => {
                #[cfg(windows)]
                if invalid_windows_name(&name.to_string_lossy()) {
                    return Err(io::Error::other("invalid Windows archive path"));
                }
                output.push(name);
            }
            Component::CurDir => {}
            _ => {
                return Err(io::Error::other(
                    "archive path escapes its destination or is too deep",
                ));
            }
        }
    }
    Ok(output)
}

#[cfg(windows)]
fn invalid_windows_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    name.ends_with(['.', ' '])
        || name.contains([':', '<', '>', '"', '|', '?', '*'])
        || matches!(
            stem.trim_end(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.trim_end().strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
}

fn write_file(path: &Path, mut input: impl Read, size: u64, mode: Option<u32>) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("archive file has no parent"))?;
    fs::create_dir_all(parent)?;
    let mut output = File::options().write(true).create_new(true).open(path)?;
    if io::copy(&mut input.by_ref().take(size), &mut output)? != size {
        return Err(io::Error::other(
            "archive entry is shorter than its declared size",
        ));
    }
    // Consume the decoder's end-of-file and checksum without writing beyond the budget.
    if input.read(&mut [0])? != 0 {
        return Err(io::Error::other(
            "archive entry is longer than its declared size",
        ));
    }
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        output.set_permissions(fs::Permissions::from_mode((mode & 0o777) | 0o600))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn extract_archive_unpacks_tar_gz_contents() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("update.tar.gz");
        let dest = temp.path().join("dest");
        let binary = "OmniHub.app/Contents/MacOS/omnihub";
        let resource = format!("OmniHub.app/Contents/Resources/{}.txt", "a".repeat(100));
        write_tar_gz(&archive, &[(binary, b"binary"), (&resource, b"theme")]);

        extract_archive(&archive, &dest).unwrap();
        assert_eq!(fs::read(dest.join(binary)).unwrap(), b"binary");
        assert_eq!(fs::read(dest.join(resource)).unwrap(), b"theme");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(dest.join(binary))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
        }
    }

    #[test]
    fn extract_archive_enforces_each_budget_for_tar_and_zip() {
        let temp = tempfile::tempdir().unwrap();
        let entries = [
            ("app/first", b"one".as_slice()),
            ("app/second", b"two".as_slice()),
        ];
        let tar = temp.path().join("package.tgz");
        let zip = temp.path().join("package.zip");
        write_tar_gz(&tar, &entries);
        write_zip(&zip, &entries);
        let limits = ExtractionLimits {
            entry_bytes: 3,
            total_bytes: 6,
            entries: 2,
        };
        for archive in [tar, zip] {
            let staging = private_temp_dir("extract-test-", Some(temp.path())).unwrap();
            let path = staging.path().to_owned();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                    0o700
                );
            }
            let dest = path.join("valid");
            extract_archive_with_limits(&archive, &dest, limits).unwrap();
            assert_eq!(fs::read(dest.join("app/second")).unwrap(), b"two");

            let cases = [
                (
                    "per-entry",
                    ExtractionLimits {
                        entry_bytes: 2,
                        ..limits
                    },
                ),
                (
                    "total",
                    ExtractionLimits {
                        total_bytes: 5,
                        ..limits
                    },
                ),
                (
                    "count",
                    ExtractionLimits {
                        entries: 1,
                        ..limits
                    },
                ),
            ];
            for (name, limits) in cases {
                let dest = path.join(name);
                let error = extract_archive_with_limits(&archive, &dest, limits).unwrap_err();
                assert!(error.to_string().contains(name), "{error}");
                assert!(!dest.join("app/second").exists());
            }
            drop(staging);
            assert!(!path.exists());
        }
    }

    fn write_tar_gz(archive: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(archive).unwrap();
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        for (path, contents) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(contents.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, path, *contents).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
    }

    fn write_zip(archive: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(File::create(archive).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(0o755);
        for (path, contents) in entries {
            zip.start_file(*path, options).unwrap();
            zip.write_all(contents).unwrap();
        }
        zip.finish().unwrap();
    }
}
