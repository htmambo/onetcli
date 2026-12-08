use super::*;
use crate::table_export_stream::{build_export_select, receiver_closed};

impl GlobalDbState {
    pub async fn stream_table_export(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        request: crate::TableDataRequest,
        exclude_generated: bool,
        sender: mpsc::Sender<crate::TableExportChunk>,
    ) -> anyhow::Result<()> {
        let database = request.database.clone();
        with_plugin_session_db!(self, cx, connection_id, database, |plugin, conn| {
            async {
                let columns = tokio::select! {
                    _ = sender.closed() => return Err(receiver_closed().into()),
                    result = plugin.list_columns(&*conn, &request.database, request.schema.clone(), &request.table) => result?,
                };
                anyhow::ensure!(!columns.is_empty(), "Missing export column metadata");
                let sql = build_export_select(plugin.as_ref(), &request, &columns, exclude_generated);
                conn.stream_table_export(&sql, sender).await?;
                Ok::<_, anyhow::Error>(())
            }.await
        })
    }
}
