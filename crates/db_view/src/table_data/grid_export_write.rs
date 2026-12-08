use super::*;

pub(super) fn write_snapshot(
    path: &Path,
    (rows, columns): (SharedRows, Vec<SharedString>),
    (format, metadata, cancel): (ExportFormat, TableMetadata, CancellationToken),
) -> ExportResult {
    if matches!(format, ExportFormat::Xlsx) {
        check_xlsx_budget(rows.iter())?;
    }
    let rows = rows.iter().cloned().collect();
    let bytes = build_export_bytes(format, rows, columns, metadata).map_err(anyhow::Error::msg)?;
    write_bytes(path, bytes, &cancel)
}

fn write_bytes(path: &Path, bytes: Option<Vec<u8>>, cancel: &CancellationToken) -> ExportResult {
    let Some(bytes) = bytes else {
        return Ok(false);
    };
    anyhow::ensure!(!cancel.is_cancelled(), "Export cancelled");
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    temp.write_all(&bytes)?;
    anyhow::ensure!(!cancel.is_cancelled(), "Export cancelled");
    temp.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(true)
}

fn xlsx_row_bytes(row: &[Option<String>]) -> usize {
    row.iter().fold(0usize, |bytes, cell| {
        bytes
            .saturating_add(std::mem::size_of::<Option<String>>())
            .saturating_add(cell.as_ref().map_or(0, String::len))
    })
}

fn check_xlsx_budget<'a>(
    rows: impl Iterator<Item = &'a Vec<Option<String>>>,
) -> anyhow::Result<()> {
    let mut bytes = 0usize;
    for (index, row) in rows.enumerate() {
        bytes = bytes.saturating_add(xlsx_row_bytes(row));
        enforce_xlsx_budget(index + 1, bytes)?;
    }
    Ok(())
}

fn enforce_xlsx_budget(rows: usize, bytes: usize) -> anyhow::Result<()> {
    anyhow::ensure!(
        rows < MAX_XLSX_EXPORT_ROWS && bytes <= XLSX_MAX_INPUT_BYTES,
        "XLSX export is limited to 99,999 data rows and 32 MiB of input; use CSV or SQL for larger exports"
    );
    Ok(())
}

pub(super) async fn write_stream(job: StreamJob) -> ExportResult {
    if matches!(job.format, ExportFormat::Xlsx) {
        return collect_xlsx(job).await;
    }
    let StreamJob {
        path,
        format,
        source: (mut chunks, completed),
        metadata,
        plugin,
        cancel,
    } = job;
    let file_format = match format {
        ExportFormat::Csv => FileFormat::Csv,
        _ => FileFormat::InsertSql,
    };
    let mut output = ExportFile::new(&path, file_format, cancel.clone())?;
    while let Some(chunk) = next_chunk(&mut chunks, &cancel).await? {
        match chunk {
            db::TableExportChunk::Columns(columns) => {
                let names: Vec<_> = columns.into_iter().map(|col| col.name).collect();
                output.columns(&names)?;
                if let FileFormat::InsertSql = file_format {
                    let plugin = plugin
                        .as_deref()
                        .ok_or_else(|| anyhow::anyhow!("Export database type is unavailable"))?;
                    let table = plugin.quote_identifier(&metadata.table_name);
                    let columns = names
                        .iter()
                        .map(|name| plugin.quote_identifier(name))
                        .collect::<Vec<_>>()
                        .join(", ");
                    output.insert_prefix(format!("INSERT INTO {table} ({columns}) VALUES "));
                }
            }
            db::TableExportChunk::Rows(rows) => {
                for row in rows {
                    output.row(&row, plugin.as_deref())?;
                }
            }
        }
    }
    completed.await??;
    output.finish().map_err(Into::into)
}

async fn collect_xlsx(job: StreamJob) -> ExportResult {
    let StreamJob {
        path,
        format,
        source: (mut chunks, completed),
        metadata,
        cancel,
        ..
    } = job;
    let mut rows = Vec::new();
    let mut columns = Vec::new();
    let mut bytes = 0usize;
    while let Some(chunk) = next_chunk(&mut chunks, &cancel).await? {
        match chunk {
            db::TableExportChunk::Columns(header) => {
                columns = header
                    .into_iter()
                    .map(|col| SharedString::from(col.name))
                    .collect();
            }
            db::TableExportChunk::Rows(batch) => {
                for row in batch {
                    let row = row
                        .into_iter()
                        .map(db::TableExportValue::display)
                        .collect::<Vec<_>>();
                    bytes = bytes.saturating_add(xlsx_row_bytes(&row));
                    enforce_xlsx_budget(rows.len() + 1, bytes)?;
                    rows.push(row);
                }
            }
        }
    }
    completed.await??;
    let bytes = build_export_bytes(format, rows, columns, metadata).map_err(anyhow::Error::msg)?;
    write_bytes(&path, bytes, &cancel)
}

async fn next_chunk(
    chunks: &mut mpsc::Receiver<db::TableExportChunk>,
    cancel: &CancellationToken,
) -> anyhow::Result<Option<db::TableExportChunk>> {
    tokio::select! {
        _ = cancel.cancelled() => Err(anyhow::anyhow!("Export cancelled")),
        chunk = chunks.recv() => Ok(chunk),
    }
}
