use crate::{ColumnInfo, DatabasePlugin, DbError, QueryColumnMeta, TableDataRequest};

pub(crate) fn build_export_select(
    plugin: &dyn DatabasePlugin,
    request: &TableDataRequest,
    columns: &[ColumnInfo],
    exclude_generated: bool,
) -> String {
    let table =
        plugin.format_table_reference(&request.database, request.schema.as_deref(), &request.table);
    let primary_keys: Vec<_> = columns
        .iter()
        .filter(|col| col.is_primary_key)
        .map(|col| plugin.quote_identifier(&col.name))
        .collect();
    let mut order = Vec::new();
    if let Some(clause) = request
        .order_by_clause
        .as_deref()
        .map(str::trim)
        .filter(|clause| !clause.is_empty())
    {
        order.push(clause.to_owned());
    }
    if primary_keys.is_empty() {
        match plugin.name() {
            one_core::storage::DatabaseType::PostgreSQL => {
                let relation = plugin.quote_identifier(&request.table);
                order.push(format!("ROW({relation}.*)::text COLLATE \"C\""));
            }
            one_core::storage::DatabaseType::MySQL => order.extend(columns.iter().map(|column| {
                format!("CAST({} AS BINARY)", plugin.quote_identifier(&column.name))
            })),
            _ => order.extend(
                columns
                    .iter()
                    .map(|column| plugin.quote_identifier(&column.name)),
            ),
        }
    } else {
        order.extend(primary_keys);
    }
    let postgres = plugin.name() == one_core::storage::DatabaseType::PostgreSQL;
    let projection = export_columns(plugin, columns, exclude_generated);
    let mut sql = if postgres {
        format!("SELECT * FROM {table}")
    } else {
        format!("SELECT {projection} FROM {table}")
    };
    if let Some(clause) = request
        .where_clause
        .as_deref()
        .map(str::trim)
        .filter(|clause| !clause.is_empty())
    {
        sql.push_str(" WHERE ");
        sql.push_str(clause);
    }
    if !order.is_empty() {
        sql.push_str(" ORDER BY ");
        sql.push_str(&order.join(", "));
    }
    if postgres {
        // Sort the native values before the export projection casts them to text.
        format!("SELECT {projection} FROM ({sql}) AS omnihub_export")
    } else {
        sql
    }
}

fn export_columns(
    plugin: &dyn DatabasePlugin,
    columns: &[ColumnInfo],
    exclude_generated: bool,
) -> String {
    if plugin.name() == one_core::storage::DatabaseType::PostgreSQL {
        // Let PostgreSQL serialize its native types. The UI decoder supports a
        // smaller type set and may round or replace values for display.
        return columns
            .iter()
            .filter(|column| !exclude_generated || !column.is_generated)
            .map(|column| {
                let name = plugin.quote_identifier(&column.name);
                format!("{name}::text AS {name}")
            })
            .collect::<Vec<_>>()
            .join(", ");
    }
    if !exclude_generated || !columns.iter().any(|column| column.is_generated) {
        return "*".into();
    }
    columns
        .iter()
        .filter(|column| !column.is_generated)
        .map(|column| plugin.quote_identifier(&column.name))
        .collect::<Vec<_>>()
        .join(", ")
}

pub const EXPORT_BATCH_ROWS: usize = 256;
const EXPORT_BATCH_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const CANCEL_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

pub enum TableExportChunk {
    Columns(Vec<QueryColumnMeta>),
    Rows(Vec<Vec<TableExportValue>>),
}

pub enum TableExportValue {
    Null,
    Text(String),
    Number(String),
    Binary(Vec<u8>),
}

impl TableExportValue {
    pub fn display(self) -> Option<String> {
        match self {
            Self::Null => None,
            Self::Text(value) | Self::Number(value) => Some(value),
            Self::Binary(bytes) => Some(format!("0x{}", hex::encode(bytes))),
        }
    }
}

#[derive(Default)]
pub(crate) struct ExportBatch {
    rows: Vec<Vec<TableExportValue>>,
    bytes: usize,
}

impl ExportBatch {
    pub(crate) fn push(
        &mut self,
        row: Vec<TableExportValue>,
    ) -> Result<Option<TableExportChunk>, DbError> {
        let bytes = row.iter().fold(0usize, |size, value| {
            size.saturating_add(std::mem::size_of::<TableExportValue>())
                .saturating_add(match value {
                    TableExportValue::Null => 0,
                    TableExportValue::Text(value) | TableExportValue::Number(value) => value.len(),
                    TableExportValue::Binary(value) => value.len(),
                })
        });
        if bytes > EXPORT_BATCH_BYTES {
            return Err(DbError::Internal(
                "A row exceeds the 8 MiB export budget".into(),
            ));
        }
        let ready =
            if self.rows.len() == EXPORT_BATCH_ROWS || self.bytes + bytes > EXPORT_BATCH_BYTES {
                self.take()
            } else {
                None
            };
        self.bytes += bytes;
        self.rows.push(row);
        Ok(ready)
    }

    pub(crate) fn take(&mut self) -> Option<TableExportChunk> {
        self.bytes = 0;
        (!self.rows.is_empty()).then(|| TableExportChunk::Rows(std::mem::take(&mut self.rows)))
    }
}

pub(crate) fn receiver_closed() -> DbError {
    DbError::Internal("Table export was cancelled".into())
}
