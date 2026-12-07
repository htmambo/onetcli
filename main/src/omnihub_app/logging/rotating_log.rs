use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub struct RotatingLog {
    path: PathBuf,
    file: Option<File>,
    bytes: u64,
    max_bytes: u64,
    backups: usize,
}

fn private_bounded_file(path: &Path, max_bytes: u64) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path)?;
    #[cfg(unix)]
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    let len = file.metadata()?.len();
    if len > max_bytes {
        // Retain the newest bytes using bounded memory, including old unbounded logs.
        let start = len - max_bytes;
        let mut copied = 0;
        let mut buffer = [0u8; 64 * 1024];
        while copied < max_bytes {
            let count = (max_bytes - copied).min(buffer.len() as u64) as usize;
            file.seek(SeekFrom::Start(start + copied))?;
            file.read_exact(&mut buffer[..count])?;
            file.seek(SeekFrom::Start(copied))?;
            file.write_all(&buffer[..count])?;
            copied += count as u64;
        }
        file.set_len(max_bytes)?;
    }
    file.seek(SeekFrom::End(0))?;
    Ok(file)
}

impl RotatingLog {
    pub fn with_limits(path: &Path, max_bytes: u64, backups: usize) -> io::Result<Self> {
        if max_bytes == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "log size must be positive",
            ));
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent)?;
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing log filename"))?;
        let prefix = format!("{}.", name.to_string_lossy());
        for entry in std::fs::read_dir(parent)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if let Some(index) = name
                .strip_prefix(&prefix)
                .and_then(|v| v.parse::<usize>().ok())
            {
                if !entry.file_type()?.is_file() {
                    continue;
                }
                if index == 0 || index > backups || name != format!("{prefix}{index}") {
                    std::fs::remove_file(entry.path())?;
                } else {
                    private_bounded_file(&entry.path(), max_bytes)?;
                }
            }
        }
        let file = private_bounded_file(path, max_bytes)?;
        let bytes = file.metadata()?.len();
        Ok(Self {
            path: path.to_path_buf(),
            file: Some(file),
            bytes,
            max_bytes,
            backups,
        })
    }

    fn backup_path(&self, index: usize) -> PathBuf {
        let mut path = self.path.as_os_str().to_os_string();
        path.push(format!(".{index}"));
        path.into()
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.flush()?;
        self.file.take();
        let result = (|| {
            for index in (1..=self.backups).rev() {
                let target = self.backup_path(index);
                if index == self.backups && target.exists() {
                    std::fs::remove_file(&target)?;
                }
                let source = if index == 1 {
                    self.path.clone()
                } else {
                    self.backup_path(index - 1)
                };
                match std::fs::rename(source, target) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            if self.backups == 0 {
                std::fs::remove_file(&self.path)?;
            }
            Ok(())
        })();
        let file = private_bounded_file(&self.path, self.max_bytes)?;
        self.bytes = file.metadata()?.len();
        self.file = Some(file);
        result
    }
}

impl Write for RotatingLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        if self.bytes >= self.max_bytes {
            self.rotate()?;
        }
        let count = bytes.len().min((self.max_bytes - self.bytes) as usize);
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("log file unavailable"))?;
        let written = file.write(&bytes[..count])?;
        self.bytes += written as u64;
        Ok(written)
    }
    fn flush(&mut self) -> io::Result<()> {
        match self.file.as_mut() {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
// Test setup and assertions must fail fast when their prerequisites are violated.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "t3-rotation-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn rotations_bound_total_size_and_keep_newest_bytes() {
        let dir = TestDir::new();
        let path = dir.0.join("app.log");
        let mut log = RotatingLog::with_limits(&path, 8, 2).unwrap();
        log.write_all(b"00000000111111112222222233333333").unwrap();
        log.flush().unwrap();
        let files: Vec<_> = std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|e| e.unwrap())
            .collect();
        assert_eq!(files.len(), 3);
        assert!(files.iter().all(|e| e.metadata().unwrap().len() <= 8));
        assert_eq!(std::fs::read(&path).unwrap(), b"33333333");
        assert_eq!(std::fs::read(dir.0.join("app.log.1")).unwrap(), b"22222222");
        assert_eq!(std::fs::read(dir.0.join("app.log.2")).unwrap(), b"11111111");
    }

    #[test]
    fn noncanonical_backup_numbers_do_not_bypass_retention() {
        let dir = TestDir::new();
        let path = dir.0.join("app.log");
        for name in ["app.log.01", "app.log.001", "app.log.1"] {
            std::fs::write(dir.0.join(name), b"old").unwrap();
        }
        let _log = RotatingLog::with_limits(&path, 8, 1).unwrap();
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 2);
    }

    #[test]
    fn reopening_bounds_legacy_files_and_prunes_expired_backups() {
        let dir = TestDir::new();
        let path = dir.0.join("app.log");
        std::fs::write(&path, b"old dataLATEST!!").unwrap();
        std::fs::write(dir.0.join("app.log.1"), b"legacy oversized backup").unwrap();
        std::fs::write(dir.0.join("app.log.7"), b"expired").unwrap();
        let _log = RotatingLog::with_limits(&path, 8, 2).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"LATEST!!");
        assert!(std::fs::metadata(dir.0.join("app.log.1")).unwrap().len() <= 8);
        assert!(!dir.0.join("app.log.7").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for file in std::fs::read_dir(&dir.0).unwrap() {
                assert_eq!(
                    file.unwrap().metadata().unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        }
    }
}
