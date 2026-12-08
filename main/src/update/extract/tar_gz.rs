use std::borrow::Cow;
use std::fs;
use std::io::{self, Read};
use std::path::Path;

use super::limits::ExtractionBudget;
use super::{ExtractionLimits, output_path, write_file};

// A separate cap keeps pathname and PAX metadata small even for large app updates.
const MAX_TAR_METADATA_BYTES: u64 = 1024 * 1024;
const MAX_TAR_TRAILER_BYTES: u64 = 64 * 1024;

pub(super) fn extract<R: Read>(reader: R, dest: &Path, limits: ExtractionLimits) -> io::Result<()> {
    let decoder = flate2::read::GzDecoder::new(reader);
    let mut archive = tar::Archive::new(decoder);
    let mut budget = ExtractionBudget::new(limits);
    let mut long_name = None;
    let mut pax = None;
    // Raw iteration lets us charge metadata headers before tar reads their data.
    for item in archive.entries()?.raw(true) {
        let mut entry = item?;
        let size = entry.size();
        budget.charge_entry(size)?;
        let kind = entry.header().entry_type();
        if kind.is_gnu_longname()
            || kind.is_pax_local_extensions()
            || kind.is_pax_global_extensions()
        {
            if size > MAX_TAR_METADATA_BYTES {
                return Err(io::Error::other("tar metadata exceeds size limit"));
            }
            let mut metadata = Vec::new();
            entry.read_to_end(&mut metadata)?;
            if metadata.len() as u64 != size {
                return Err(io::Error::other("truncated tar metadata"));
            }
            if kind.is_pax_global_extensions() {
                let _ = pax_path(&metadata, None)?;
                continue;
            }
            let field = if kind.is_gnu_longname() {
                &mut long_name
            } else {
                &mut pax
            };
            if field.replace(metadata).is_some() {
                return Err(io::Error::other("duplicate tar metadata entry"));
            }
            continue;
        }
        if kind.is_gnu_sparse() || kind.is_symlink() || kind.is_hard_link() {
            return Err(io::Error::other(
                "archive link or sparse entry is not allowed",
            ));
        }
        let name = long_name.take();
        let metadata = pax.take();
        let extended = metadata
            .as_deref()
            .map(|data| pax_path(data, Some(size)))
            .transpose()?
            .flatten();
        let relative = if let Some(bytes) = name.as_deref() {
            path_from_archive_bytes(bytes.strip_suffix(&[0]).unwrap_or(bytes))?
        } else if let Some(bytes) = extended {
            path_from_archive_bytes(bytes)?
        } else {
            entry.path()?
        };
        let path = output_path(dest, &relative)?;
        if kind.is_dir() {
            fs::create_dir_all(path)?;
        } else if kind.is_file() && path != dest {
            let mode = entry.header().mode().ok();
            write_file(&path, &mut entry, size, mode)?;
        } else {
            return Err(io::Error::other("unsupported tar entry type or path"));
        }
    }
    if long_name.is_some() || pax.is_some() {
        return Err(io::Error::other("tar metadata is missing its entry"));
    }
    // Tar ends at the first zero block. Finish the gzip member to check its trailer.
    let mut trailer = archive.into_inner().take(MAX_TAR_TRAILER_BYTES + 1);
    let mut padding = [0; 8192];
    loop {
        let read = trailer.read(&mut padding)?;
        if read == 0 {
            break;
        }
        if padding[..read].iter().any(|&byte| byte != 0) || trailer.limit() == 0 {
            return Err(io::Error::other("invalid tar trailer"));
        }
    }
    Ok(())
}

fn pax_path(metadata: &[u8], size: Option<u64>) -> io::Result<Option<&[u8]>> {
    let mut path = None;
    for field in tar::PaxExtensions::new(metadata) {
        let field = field?;
        let key = field.key_bytes();
        let value = field.value_bytes();
        if key.starts_with(b"GNU.sparse.")
            || (key == b"size"
                && size.is_none_or(|size| {
                    std::str::from_utf8(value)
                        .ok()
                        .and_then(|size| size.parse::<u64>().ok())
                        != Some(size)
                }))
        {
            return Err(io::Error::other("tar metadata overrides the entry size"));
        }
        if key == b"path" && size.is_some() {
            path = Some(value);
        }
    }
    Ok(path)
}

fn path_from_archive_bytes(bytes: &[u8]) -> io::Result<Cow<'_, Path>> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(Cow::Borrowed(Path::new(std::ffi::OsStr::from_bytes(bytes))))
    }
    #[cfg(not(unix))]
    {
        let path = std::str::from_utf8(bytes).map_err(io::Error::other)?;
        Ok(Cow::Borrowed(Path::new(path)))
    }
}
