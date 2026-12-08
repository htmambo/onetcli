use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy)]
pub(crate) enum ExportFormat {
    Csv,
    InsertSql,
}

#[cfg(test)]
#[path = "grid_export_tests.rs"]
mod tests;

pub(crate) struct ExportFile {
    target: PathBuf,
    writer: BufWriter<NamedTempFile>,
    format: ExportFormat,
    cancel: CancellationToken,
    rows: usize,
    insert_prefix: String,
}

impl ExportFile {
    pub(crate) fn new(
        target: &Path,
        format: ExportFormat,
        cancel: CancellationToken,
    ) -> std::io::Result<Self> {
        let parent = target.parent().unwrap_or(Path::new("."));
        let file = NamedTempFile::new_in(parent)?;
        Ok(Self {
            target: target.to_owned(),
            writer: BufWriter::new(file),
            format,
            cancel,
            rows: 0,
            insert_prefix: String::new(),
        })
    }

    pub(crate) fn columns(&mut self, columns: &[String]) -> std::io::Result<()> {
        if matches!(self.format, ExportFormat::Csv) {
            self.write_csv(columns.iter().map(String::as_str))?;
        }
        Ok(())
    }

    pub(crate) fn insert_prefix(&mut self, prefix: String) {
        self.insert_prefix = prefix;
    }

    pub(crate) fn row(
        &mut self,
        row: &[db::TableExportValue],
        plugin: Option<&dyn db::DatabasePlugin>,
    ) -> std::io::Result<()> {
        if self.cancel.is_cancelled() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "export cancelled",
            ));
        }
        if self.rows > 0 || matches!(self.format, ExportFormat::Csv) {
            self.writer.write_all(b"\n")?;
        }
        match self.format {
            ExportFormat::Csv => {
                let values: Vec<_> = row
                    .iter()
                    .map(|value| match value {
                        db::TableExportValue::Null => std::borrow::Cow::Borrowed("NULL"),
                        db::TableExportValue::Text(value) | db::TableExportValue::Number(value) => {
                            std::borrow::Cow::Borrowed(value.as_str())
                        }
                        db::TableExportValue::Binary(value) => {
                            std::borrow::Cow::Owned(format!("0x{}", encode_hex(value)))
                        }
                    })
                    .collect();
                self.write_csv(values.iter().map(|value| value.as_ref()))?
            }
            ExportFormat::InsertSql => {
                let values = row
                    .iter()
                    .map(|value| match value {
                        db::TableExportValue::Null => "NULL".to_owned(),
                        db::TableExportValue::Number(value) => value.clone(),
                        db::TableExportValue::Text(value) => sql_text_literal(value, plugin),
                        db::TableExportValue::Binary(value) => {
                            let hex = encode_hex(value);
                            if plugin.is_some_and(|plugin| {
                                plugin.name() == one_core::storage::DatabaseType::PostgreSQL
                            }) {
                                format!("decode('{hex}', 'hex')")
                            } else {
                                format!("X'{hex}'")
                            }
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(self.writer, "{}({});", self.insert_prefix, values)?;
            }
        }
        self.rows += 1;
        Ok(())
    }

    fn write_csv<'a>(&mut self, values: impl IntoIterator<Item = &'a str>) -> std::io::Result<()> {
        let line = values
            .into_iter()
            .map(|value| {
                if value.contains([',', '"', '\n', '\r']) {
                    format!("\"{}\"", value.replace('"', "\"\""))
                } else {
                    value.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join(",");
        self.writer.write_all(line.as_bytes())
    }

    pub(crate) fn finish(mut self) -> std::io::Result<bool> {
        if self.cancel.is_cancelled() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "export cancelled",
            ));
        }
        if self.rows == 0 {
            return Ok(false);
        }
        self.writer.flush()?;
        let file = self.writer.into_inner().map_err(|err| err.into_error())?;
        file.persist_noclobber(&self.target)
            .map_err(|err| err.error)?;
        Ok(true)
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 15) as usize] as char);
    }
    output
}

fn sql_text_literal(value: &str, plugin: Option<&dyn db::DatabasePlugin>) -> String {
    use one_core::storage::DatabaseType;
    match plugin.map(db::DatabasePlugin::name) {
        Some(DatabaseType::MySQL) if value.contains(['\\', '\0']) => {
            format!("CONVERT(X'{}' USING utf8mb4)", encode_hex(value.as_bytes()))
        }
        Some(DatabaseType::PostgreSQL) if value.contains('\\') => {
            format!("E'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
        }
        Some(DatabaseType::SQLite) if value.contains('\0') => {
            format!("CAST(X'{}' AS TEXT)", encode_hex(value.as_bytes()))
        }
        _ => format!("'{}'", value.replace('\'', "''")),
    }
}
