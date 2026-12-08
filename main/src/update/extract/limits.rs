use std::io;

#[derive(Clone, Copy)]
pub(crate) struct ExtractionLimits {
    pub(crate) entry_bytes: u64,
    pub(crate) total_bytes: u64,
    pub(crate) entries: usize,
}

pub(super) struct ExtractionBudget {
    limits: ExtractionLimits,
    bytes: u64,
    entries: usize,
}

impl ExtractionBudget {
    pub(super) fn new(limits: ExtractionLimits) -> Self {
        Self {
            limits,
            bytes: 0,
            entries: 0,
        }
    }

    pub(super) fn charge_entry(&mut self, size: u64) -> io::Result<()> {
        if self.entries >= self.limits.entries {
            return Err(io::Error::other("archive exceeds entry count limit"));
        }
        if size > self.limits.entry_bytes {
            return Err(io::Error::other("archive exceeds per-entry size limit"));
        }
        if size > self.limits.total_bytes - self.bytes {
            return Err(io::Error::other(
                "archive exceeds total extraction size limit",
            ));
        }
        self.entries += 1;
        self.bytes += size;
        Ok(())
    }
}
