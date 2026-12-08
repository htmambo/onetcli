use super::*;
use crate::table_data::export_file::{ExportFile, ExportFormat as FileFormat};
use crate::table_data::shared_rows::SharedRows;
use std::io::Write;
use std::path::{Path, PathBuf};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

type ExportResult = anyhow::Result<bool>;
const XLSX_MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;

enum Source {
    Snapshot {
        rows: SharedRows,
        columns: Vec<SharedString>,
    },
    Table(TableDataRequest),
}

struct ExportRequest {
    source: Source,
    format: ExportFormat,
    metadata: TableMetadata,
    filename: String,
}

type StreamSource = (
    mpsc::Receiver<db::TableExportChunk>,
    oneshot::Receiver<anyhow::Result<()>>,
);
type ExportPlugin = Option<Arc<dyn db::DatabasePlugin>>;

struct StreamJob {
    path: PathBuf,
    format: ExportFormat,
    source: StreamSource,
    metadata: TableMetadata,
    plugin: ExportPlugin,
    cancel: CancellationToken,
}

impl DataGrid {
    pub(super) fn export_result_set(
        &self,
        scope: ExportScope,
        format: ExportFormat,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.table.read(cx).delegate().is_loading() || self.export.borrow().is_some() {
            window.push_notification(t!("TableDataGrid.export_loading").to_string(), cx);
            return;
        }
        let request = self.export_request(scope, format, cx);
        let global = cx.global::<GlobalDbState>().clone();
        let connection = self.config.connection_id.clone();
        let plugin = global
            .db_manager
            .get_plugin(&self.config.database_type)
            .ok();
        let window_id = cx.active_window();
        let active = self.export.clone();
        let cancel = CancellationToken::new();
        *active.borrow_mut() = Some(cancel.clone());
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t!("TableDataGrid.select_export_directory").into()),
        });
        cx.spawn(async move |cx: &mut AsyncApp| {
            let path = match prompt.await {
                Ok(Ok(Some(paths))) => paths
                    .into_iter()
                    .next()
                    .map(|dir| dir.join(&request.filename)),
                _ => None,
            };
            let Some(path) = path else {
                active.borrow_mut().take();
                return;
            };
            let ExportRequest {
                source,
                format,
                metadata,
                ..
            } = request;
            let result = match source {
                Source::Snapshot { rows, columns } => {
                    let output = path.clone();
                    cx.background_spawn(async move {
                        write_snapshot(&output, (rows, columns), (format, metadata, cancel))
                    })
                    .await
                }
                Source::Table(table) => {
                    let exclude_generated = matches!(format, ExportFormat::InsertSql);
                    let (sender, receiver) = mpsc::channel(2);
                    let (finished, status) = oneshot::channel();
                    let producer = cx.spawn(async move |cx: &mut AsyncApp| {
                        let result = global
                            .stream_table_export(cx, connection, table, exclude_generated, sender)
                            .await;
                        let _ = finished.send(result);
                    });
                    let output = path.clone();
                    let result = cx
                        .background_spawn(async move {
                            write_stream(StreamJob {
                                path: output,
                                format,
                                source: (receiver, status),
                                metadata,
                                plugin,
                                cancel,
                            })
                            .await
                        })
                        .await;
                    producer.await;
                    result
                }
            };
            active.borrow_mut().take();
            if let Some(window_id) = window_id {
                let _ = cx.update_window(window_id, |_, window, cx| {
                    notify_export(window, cx, result, path)
                });
            }
        })
        .detach();
    }

    fn export_request(&self, scope: ExportScope, format: ExportFormat, cx: &App) -> ExportRequest {
        let table = &self.config.table_name;
        let database = &self.config.database_name;
        let info = self.table_data_info.read(cx);
        let delegate = self.table.read(cx).delegate();
        let source = match (scope, &self.config.usage) {
            (ExportScope::All, DataGridUsage::TableData) => {
                let mut request = TableDataRequest::new(database, table)
                    .with_where_clause(self.filter_editor.read(cx).get_where_clause(cx))
                    .with_order_by_clause(self.filter_editor.read(cx).get_order_by_clause(cx));
                request.schema.clone_from(&self.config.schema_name);
                Source::Table(request)
            }
            _ => Source::Snapshot {
                rows: delegate.export_snapshot(),
                columns: delegate
                    .columns
                    .iter()
                    .map(|column| column.name.clone())
                    .collect(),
            },
        };
        let scope = match scope {
            ExportScope::All => "all".to_owned(),
            ExportScope::CurrentPage => format!("page-{}", info.current_page),
        };
        let base = if table.is_empty() {
            "result_set"
        } else {
            table
        };
        let base = if database.is_empty() {
            base.to_owned()
        } else {
            format!("{database}_{base}")
        };
        let base = base.replace(['/', '\\', ':', '\0'], "_");
        let now = Local::now().format("%Y-%m-%d_%H-%M-%S");
        let filename = format!("{base}_{scope}_{now}.{}", format.extension());
        ExportRequest {
            source,
            format,
            filename,
            metadata: delegate.get_table_metadata(),
        }
    }
}

fn notify_export(window: &mut Window, cx: &mut App, result: ExportResult, path: PathBuf) {
    let message = match result {
        Ok(true) => t!("TableDataGrid.export_complete", path = path.display()),
        Ok(false) => t!("TableDataGrid.no_data_to_export"),
        Err(error) => t!("TableDataGrid.export_failed", error = error),
    };
    window.push_notification(message.to_string(), cx);
}

#[path = "grid_export_write.rs"]
mod writer;
use writer::{write_snapshot, write_stream};
