use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::{cell::Cell, fs};

use super::limits::ExtractionBudget;
use super::{ExtractionLimits, output_path, write_file};

pub(super) fn extract<R: Read + Seek>(
    mut reader: R,
    dest: &Path,
    limits: ExtractionLimits,
) -> io::Result<()> {
    let (directory_start, count) = check_directory(&mut reader, limits.entries)?;
    let reading_directory = Cell::new(true);
    let reader = ArchiveReader {
        reader,
        directory_start,
        reading_directory: &reading_directory,
    };
    let mut archive = zip::ZipArchive::with_config(
        zip::read::Config {
            archive_offset: zip::read::ArchiveOffset::Known(0),
        },
        reader,
    )
    .map_err(io::Error::other)?;
    if archive.len() != count
        || (count != 0 && archive.central_directory_start() != directory_start)
    {
        return Err(io::Error::other(
            "ZIP central directory does not match its footer",
        ));
    }
    reading_directory.set(false);
    let mut budget = ExtractionBudget::new(limits);
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(io::Error::other)?;
        let size = entry.size();
        budget.charge_entry(size)?;
        let relative = entry
            .enclosed_name()
            .ok_or_else(|| io::Error::other("invalid archive path"))?;
        let path = output_path(dest, &relative)?;
        if entry.is_symlink() {
            return Err(io::Error::other("archive link entry is not allowed"));
        }
        if entry.is_dir() {
            fs::create_dir_all(path)?;
        } else if path != dest {
            let mode = entry.unix_mode();
            write_file(&path, &mut entry, size, mode)?;
        } else {
            return Err(io::Error::other("archive file has an empty path"));
        }
    }
    Ok(())
}

const FOOTER: &[u8; 4] = b"PK\x05\x06";
const FOOTER_SIZE: usize = 22;

fn check_directory(reader: &mut (impl Read + Seek), limit: usize) -> io::Result<(u64, usize)> {
    let end = reader.seek(SeekFrom::End(0))?;
    let tail_len = end.min((FOOTER_SIZE + u16::MAX as usize) as u64) as usize;
    let mut tail = vec![0; tail_len];
    reader.seek(SeekFrom::Start(end - tail_len as u64))?;
    reader.read_exact(&mut tail)?;
    let invalid = || io::Error::other("invalid or unsupported ZIP central directory");
    let (pos, footer) = tail
        .windows(FOOTER_SIZE)
        .enumerate()
        .rev()
        .find(|(pos, footer)| {
            footer.starts_with(FOOTER)
                && *pos + FOOTER_SIZE + usize::from(u16::from_le_bytes([footer[20], footer[21]]))
                    == tail_len
        })
        .ok_or_else(invalid)?;
    let count = u16::from_le_bytes([footer[10], footer[11]]);
    let size = u32::from_le_bytes([footer[12], footer[13], footer[14], footer[15]]) as usize;
    let start = u32::from_le_bytes([footer[16], footer[17], footer[18], footer[19]]) as u64;
    let footer_at = end - (tail_len - pos) as u64;
    if usize::from(count) > limit {
        return Err(io::Error::other("archive exceeds entry count limit"));
    }
    if footer[4..8] != [0; 4]
        || footer[8..10] != footer[10..12]
        || count == u16::MAX
        || size > 16 * 1024 * 1024
        || start + size as u64 != footer_at
        || size < usize::from(count) * 46
    {
        return Err(invalid());
    }
    let mut directory = vec![0; size];
    reader.seek(SeekFrom::Start(start))?;
    reader.read_exact(&mut directory)?;
    if directory
        .windows(4)
        .chain(tail[pos + FOOTER_SIZE..].windows(4))
        .any(|bytes| bytes == FOOTER)
    {
        return Err(invalid());
    }
    Ok((start, usize::from(count)))
}

// Release archives have one classic directory. While zip parses it, mask the
// payload so a malformed directory cannot trigger a fallback to a second footer.
struct ArchiveReader<'a, R> {
    reader: R,
    directory_start: u64,
    reading_directory: &'a Cell<bool>,
}

impl<R: Read + Seek> Read for ArchiveReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.reading_directory.get() {
            let pos = self.reader.stream_position()?;
            if pos < self.directory_start {
                let gap = self.directory_start - pos;
                if gap > 128 * 1024 {
                    return Err(io::Error::other("ZIP parser left the central directory"));
                }
                let n = gap.min(buf.len() as u64) as usize;
                buf[..n].fill(0);
                self.reader.seek(SeekFrom::Start(pos + n as u64))?;
                return Ok(n);
            }
        }
        self.reader.read(buf)
    }
}

impl<R: Seek> Seek for ArchiveReader<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.reader.seek(pos)
    }
}
