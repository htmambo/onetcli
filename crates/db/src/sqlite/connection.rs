use crate::query_log;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use rust_i18n::t;
use tokio::sync::mpsc;
use tokio::task::spawn_blocking;
use tracing::{debug, info};

use crate::connection::{DbConnection, DbError, StreamingProgress};
use crate::executor::{
    ExecOptions, ExecResult, QueryColumnMeta, QueryResult, RowCap, SqlErrorInfo, SqlResult,
    SqlSource, apply_query_max_rows,
};
use crate::{DatabasePlugin, format_message};
use one_core::storage::DbConnectionConfig;

pub struct SqliteDbConnection {
    config: DbConnectionConfig,
    connection: Arc<Mutex<Option<Connection>>>,
}

impl SqliteDbConnection {
    pub fn new(config: DbConnectionConfig) -> Self {
        Self {
            config,
            connection: Arc::new(Mutex::new(None)),
        }
    }

    fn extract_value(value: ValueRef<'_>, decl_type: Option<&str>) -> Option<String> {
        match value {
            ValueRef::Null => None,
            ValueRef::Integer(i) => {
                let type_upper = decl_type.map(|t| t.to_uppercase());
                let is_datetime = type_upper.as_ref().map_or(false, |t| {
                    t.contains("DATE") || t.contains("TIME") || t.contains("TIMESTAMP")
                });

                if is_datetime {
                    let is_millis = i > 1_000_000_000_000;
                    if is_millis {
                        if let Some(dt) = chrono::DateTime::from_timestamp_millis(i) {
                            return Some(dt.format("%Y-%m-%d %H:%M:%S").to_string());
                        }
                    } else {
                        if let Some(dt) = chrono::DateTime::from_timestamp(i, 0) {
                            return Some(dt.format("%Y-%m-%d %H:%M:%S").to_string());
                        }
                    }
                }
                Some(i.to_string())
            }
            ValueRef::Real(f) => Some(f.to_string()),
            ValueRef::Text(t) => String::from_utf8(t.to_vec()).ok(),
            ValueRef::Blob(b) => {
                if let Ok(s) = String::from_utf8(b.to_vec()) {
                    Some(s)
                } else {
                    Some(format!("0x{}", hex::encode(b)))
                }
            }
        }
    }

    fn build_query_result(
        columns: Vec<String>,
        column_types: Vec<Option<String>>,
        rows: Vec<Vec<Option<String>>>,
        sql: String,
        elapsed_ms: u128,
        truncated: bool,
    ) -> SqlResult {
        let column_meta: Vec<QueryColumnMeta> = columns
            .iter()
            .zip(column_types.iter())
            .map(|(name, decl_type)| {
                QueryColumnMeta::new(
                    name.clone(),
                    decl_type.clone().unwrap_or_else(|| "TEXT".to_string()),
                )
            })
            .collect();

        SqlResult::Query(QueryResult {
            sql,
            columns,
            column_meta,
            rows,
            elapsed_ms,
            truncated,
        })
    }

    fn build_exec_result(sql: String, rows_affected: u64, elapsed_ms: u128) -> SqlResult {
        let message = format_message(&sql, rows_affected);
        SqlResult::Exec(ExecResult {
            sql,
            rows_affected,
            elapsed_ms,
            message: Some(message),
        })
    }

    fn stream_export_rows(
        conn: &Connection,
        sql: &str,
        sender: &mpsc::Sender<crate::TableExportChunk>,
    ) -> Result<(), DbError> {
        use crate::table_export_stream::{
            ExportBatch, TableExportChunk, TableExportValue, receiver_closed,
        };
        let error = |e| DbError::query_with_source("table export failed", e);
        let mut stmt = conn.prepare(sql).map_err(error)?;
        if !stmt.readonly() || stmt.column_count() == 0 {
            return Err(DbError::Internal("Expected a read-only table query".into()));
        }
        let columns = stmt.columns();
        let column_count = columns.len();
        let header = columns
            .iter()
            .map(|column| {
                QueryColumnMeta::new(
                    column.name().to_owned(),
                    column.decl_type().unwrap_or("").to_owned(),
                )
            })
            .collect();
        let send = |chunk| sender.blocking_send(chunk).map_err(|_| receiver_closed());
        send(TableExportChunk::Columns(header))?;
        let mut batch = ExportBatch::default();
        let mut rows = stmt.query([]).map_err(error)?;
        while let Some(row) = rows.next().map_err(error)? {
            if sender.is_closed() {
                return Err(receiver_closed());
            }
            let values = (0..column_count)
                .map(|index| {
                    Ok(match row.get_ref(index).map_err(error)? {
                        ValueRef::Null => TableExportValue::Null,
                        ValueRef::Integer(value) => TableExportValue::Number(value.to_string()),
                        ValueRef::Real(value) if value == f64::INFINITY => {
                            TableExportValue::Number("9.0e999".into())
                        }
                        ValueRef::Real(value) if value == f64::NEG_INFINITY => {
                            TableExportValue::Number("-9.0e999".into())
                        }
                        ValueRef::Real(value) => TableExportValue::Number(format!("{value:?}")),
                        ValueRef::Text(value) => TableExportValue::Text(
                            std::str::from_utf8(value)
                                .map_err(|error| {
                                    DbError::query_with_source(
                                        "invalid UTF-8 in SQLite text column",
                                        error,
                                    )
                                })?
                                .to_owned(),
                        ),
                        ValueRef::Blob(value) => TableExportValue::Binary(value.to_vec()),
                    })
                })
                .collect::<Result<_, DbError>>()?;
            if let Some(chunk) = batch.push(values)? {
                send(chunk)?;
            }
        }
        if let Some(chunk) = batch.take() {
            send(chunk)?;
        }
        Ok(())
    }

    fn execute_statement(
        conn: &Connection,
        sql: &str,
        start: Instant,
        max_rows: Option<usize>,
    ) -> SqlResult {
        match conn.prepare(sql) {
            Ok(mut stmt) => {
                let column_count = stmt.column_count();

                if column_count == 0 {
                    match conn.execute(sql, []) {
                        Ok(rows_affected) => {
                            let elapsed_ms = start.elapsed().as_millis();
                            debug!(
                                "[SQLite] Execute completed: {} rows affected, {}ms",
                                rows_affected, elapsed_ms
                            );
                            Self::build_exec_result(
                                sql.to_string(),
                                rows_affected as u64,
                                elapsed_ms,
                            )
                        }
                        Err(e) => {
                            query_log::failure("sqlite", "query", Some(&sql));
                            SqlResult::Error(SqlErrorInfo {
                                sql: sql.to_string(),
                                message: e.to_string(),
                            })
                        }
                    }
                } else {
                    let stmt_columns = stmt.columns();
                    let columns: Vec<String> =
                        stmt_columns.iter().map(|c| c.name().to_string()).collect();

                    let column_types: Vec<Option<String>> = stmt_columns
                        .iter()
                        .map(|c| c.decl_type().map(|s| s.to_string()))
                        .collect();

                    let rows_result: Result<(Vec<Vec<Option<String>>>, bool), rusqlite::Error> =
                        stmt.query([]).and_then(|mut rows| {
                            // 游标级行数上限：最多物化 N 行、最多读取 N+1 行。
                            // 上游注入的是探针 LIMIT N+1（见 apply_query_max_rows），
                            // 因此第 N+1 行可达，truncated 由 RowCap 派生。
                            let mut cap = RowCap::new(max_rows);
                            let mut data_rows = Vec::new();
                            while let Some(row) = rows.next()? {
                                if !cap.admit() {
                                    break;
                                }
                                let row_data: Vec<Option<String>> = (0..column_count)
                                    .map(|i| {
                                        let decl_type =
                                            column_types.get(i).and_then(|t| t.as_deref());
                                        row.get_ref(i)
                                            .ok()
                                            .and_then(|v| Self::extract_value(v, decl_type))
                                    })
                                    .collect();
                                data_rows.push(row_data);
                            }
                            Ok((data_rows, cap.truncated()))
                        });

                    match rows_result {
                        Ok((data_rows, truncated)) => {
                            let elapsed_ms = start.elapsed().as_millis();
                            debug!(
                                "[SQLite] Query completed: {} rows, {} columns, {}ms, truncated={}",
                                data_rows.len(),
                                columns.len(),
                                elapsed_ms,
                                truncated
                            );
                            Self::build_query_result(
                                columns,
                                column_types,
                                data_rows,
                                sql.to_string(),
                                elapsed_ms,
                                truncated,
                            )
                        }
                        Err(e) => {
                            query_log::failure("sqlite", "query", Some(&sql));
                            SqlResult::Error(SqlErrorInfo {
                                sql: sql.to_string(),
                                message: e.to_string(),
                            })
                        }
                    }
                }
            }
            Err(e) => {
                query_log::failure("sqlite", "prepare", Some(&sql));
                SqlResult::Error(SqlErrorInfo {
                    sql: sql.to_string(),
                    message: e.to_string(),
                })
            }
        }
    }
}

#[async_trait]
impl DbConnection for SqliteDbConnection {
    /// SQLite 能直接读出事务状态（autocommit 关闭即处于事务中）。
    ///
    /// 非事务上下文下发送 ROLLBACK 会直接报错，这里先判断一次，
    /// 省掉一次无谓的语句执行与告警。
    async fn has_active_transaction(&self) -> bool {
        let connection = Arc::clone(&self.connection);
        spawn_blocking(move || {
            let Ok(guard) = connection.lock() else {
                // 锁中毒时按保守策略处理，仍然发送 ROLLBACK
                return true;
            };
            match guard.as_ref() {
                Some(conn) => !conn.is_autocommit(),
                None => false,
            }
        })
        .await
        .unwrap_or(true)
    }

    fn config(&self) -> &DbConnectionConfig {
        &self.config
    }

    fn set_config_database(&mut self, database: Option<String>) {
        self.config.database = database;
    }

    fn supports_database_switch(&self) -> bool {
        false
    }

    async fn connect(&mut self) -> Result<(), DbError> {
        let config = self.config.clone();

        let database_path = if !config.host.is_empty() {
            config.host.clone()
        } else {
            config
                .database
                .clone()
                .ok_or_else(|| DbError::connection("database path is required for SQLite"))?
        };

        info!("[SQLite] Connecting to {}", database_path);

        let conn = spawn_blocking(move || {
            Connection::open_with_flags(
                &database_path,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_FULL_MUTEX,
            )
        })
        .await
        .map_err(|e| {
            query_log::failure("sqlite", "task_join", None);
            DbError::Internal(format!("task join error: {}", e))
        })?
        .map_err(|e| {
            query_log::failure("sqlite", "connection", None);
            DbError::connection_with_source("failed to connect", e)
        })?;

        debug!("[SQLite] Setting pragmas...");
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(|e| {
            query_log::failure("sqlite", "query", None);
            DbError::connection_with_source("failed to set pragmas", e)
        })?;

        {
            let mut guard = self
                .connection
                .lock()
                .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
            *guard = Some(conn);
        }

        info!("[SQLite] Connected successfully");
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<(), DbError> {
        debug!("[SQLite] Disconnecting...");
        let conn_opt = {
            let mut guard = self
                .connection
                .lock()
                .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
            guard.take()
        };

        if let Some(conn) = conn_opt {
            spawn_blocking(move || drop(conn)).await.map_err(|e| {
                query_log::failure("sqlite", "connection", None);
                DbError::Internal(format!("task join error: {}", e))
            })?;
        }

        info!("[SQLite] Disconnected");
        Ok(())
    }

    async fn execute(
        &self,
        plugin: &dyn DatabasePlugin,
        script: &str,
        options: ExecOptions,
    ) -> Result<Vec<SqlResult>, DbError> {
        debug!(
            "[SQLite] execute() called, stop_on_error={}",
            options.stop_on_error
        );
        let parser = plugin
            .create_parser(SqlSource::Script(script.to_string()))
            .map_err(|e| DbError::query(format!("Failed to create parser: {}", e)))?;
        let statements: Vec<String> = parser
            .filter_map(|r| r.ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        debug!("[SQLite] Split into {} statement(s)", statements.len());
        let mut results = Vec::new();
        let transactional = options.transactional;
        // 语句执行过程中的致命错误（锁中毒 / 连接丢失 / 任务 panic）
        let mut exec_error: Option<DbError> = None;

        if transactional {
            debug!("[SQLite] Starting transaction...");
            let connection = Arc::clone(&self.connection);
            spawn_blocking(move || {
                let guard = connection
                    .lock()
                    .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
                let conn = guard.as_ref().ok_or(DbError::NotConnected)?;
                conn.execute("BEGIN", []).map_err(|e| {
                    DbError::transaction_with_source("failed to begin transaction", e)
                })?;
                Ok::<_, DbError>(())
            })
            .await
            .map_err(|e| {
                query_log::failure("sqlite", "task_join", None);
                DbError::Internal(format!("task join error: {}", e))
            })??;
        }

        for (idx, sql) in statements.iter().enumerate() {
            let sql = sql.trim();
            if sql.is_empty() {
                continue;
            }

            debug!(
                "[SQLite] Executing statement {}/{}",
                idx + 1,
                statements.len()
            );
            let start = Instant::now();
            let sql_owned = apply_query_max_rows(
                plugin.name(),
                sql,
                options.max_rows,
                plugin.is_query_statement(sql),
            )
            .into_owned();
            let connection = Arc::clone(&self.connection);

            // 语句执行失败时不能提前返回：事务已经开启，
            // 直接返回会把连接留在"事务未结束"的状态。
            // 这里把错误记下来，交由事务收尾逻辑统一处理。
            let result = match spawn_blocking(move || {
                let guard = connection
                    .lock()
                    .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
                let conn = guard.as_ref().ok_or(DbError::NotConnected)?;

                Ok(Self::execute_statement(
                    conn,
                    &sql_owned,
                    start,
                    options.max_rows,
                ))
            })
            .await
            {
                Ok(Ok(result)) => result,
                Ok(Err(e)) => {
                    exec_error = Some(e);
                    break;
                }
                Err(e) => {
                    query_log::failure("sqlite", "task_join", None);
                    exec_error = Some(DbError::Internal(format!("task join error: {}", e)));
                    break;
                }
            };

            let is_error = result.is_error();
            if is_error {
                debug!(
                    "[SQLite] Statement {}/{} returned error",
                    idx + 1,
                    statements.len()
                );
            }
            results.push(result);

            // 事务模式下与 PostgreSQL / MySQL 保持一致：首条出错即中止并回滚
            if is_error && (options.stop_on_error || transactional) {
                debug!("[SQLite] Stopping execution due to error");
                break;
            }
        }

        if transactional {
            // 出错时（含致命错误）一律回滚，保证连接不会停留在未结束的事务里
            let has_error = exec_error.is_some() || results.iter().any(|r| r.is_error());
            let command = if has_error { "ROLLBACK" } else { "COMMIT" };
            debug!("[SQLite] Finishing transaction with {}", command);
            let connection = Arc::clone(&self.connection);
            spawn_blocking(move || {
                let guard = connection
                    .lock()
                    .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
                let conn = guard.as_ref().ok_or(DbError::NotConnected)?;
                conn.execute(command, []).map_err(|e| {
                    DbError::transaction_with_source(
                        format!("failed to {}", command.to_lowercase()),
                        e,
                    )
                })?;
                Ok::<_, DbError>(())
            })
            .await
            .map_err(|e| {
                query_log::failure("sqlite", "task_join", None);
                DbError::Internal(format!("task join error: {}", e))
            })??;
        }

        if let Some(e) = exec_error {
            return Err(e);
        }

        debug!(
            "[SQLite] execute() completed with {} result(s)",
            results.len()
        );
        Ok(results)
    }

    async fn query(&self, query: &str) -> Result<SqlResult, DbError> {
        debug!("[SQLite] query() called");
        let start = Instant::now();
        let query_owned = query.to_string();
        let connection = Arc::clone(&self.connection);

        let result = spawn_blocking(move || {
            let guard = connection
                .lock()
                .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
            let conn = guard.as_ref().ok_or(DbError::NotConnected)?;

            // 有意无界：query() 服务导出与表数据分页，不得加帽
            // （max_rows 由上层 exec 路径的 ExecOptions 携带，见 RowCap 语义）。
            Ok(Self::execute_statement(conn, &query_owned, start, None))
        })
        .await
        .map_err(|e| {
            query_log::failure("sqlite", "task_join", None);
            DbError::Internal(format!("task join error: {}", e))
        })??;

        Ok(result)
    }

    async fn stream_table_export(
        &self,
        sql: &str,
        sender: mpsc::Sender<crate::TableExportChunk>,
    ) -> Result<(), DbError> {
        let sql = sql.to_owned();
        let connection = Arc::clone(&self.connection);
        spawn_blocking(move || {
            let guard = connection
                .lock()
                .map_err(|e| DbError::Internal(e.to_string()))?;
            let conn = guard.as_ref().ok_or(DbError::NotConnected)?;
            let cancel = sender.clone();
            const CANCEL_CHECK_OPS: i32 = 1_000;
            let error = |e| DbError::query_with_source("table export failed", e);
            conn.progress_handler(CANCEL_CHECK_OPS, Some(move || cancel.is_closed()))
                .map_err(error)?;
            let result = Self::stream_export_rows(conn, &sql, &sender);
            let clear = conn
                .progress_handler(0, None::<fn() -> bool>)
                .map_err(error);
            result.and(clear)
        })
        .await
        .map_err(|e| DbError::Internal(e.to_string()))?
    }

    async fn current_database(&self) -> Result<Option<String>, DbError> {
        Ok(self.config.database.clone())
    }

    async fn switch_database(&self, _database: &str) -> Result<(), DbError> {
        Err(DbError::NotSupported(
            "SQLite does not support switching databases. Each database is a separate file connection.".to_string()
        ))
    }

    async fn execute_streaming(
        &self,
        plugin: &dyn DatabasePlugin,
        source: SqlSource,
        options: ExecOptions,
        sender: mpsc::Sender<StreamingProgress>,
    ) -> Result<(), DbError> {
        debug!(
            "[SQLite] execute_streaming() called, transactional={}, streaming={}",
            options.transactional, options.streaming
        );

        let total_size = source.file_size().unwrap_or(0);
        let is_file_source = source.is_file();

        let mut parser = plugin
            .create_parser(source)
            .map_err(|e| DbError::query(format!("Failed to create parser: {}", e)))?;

        if options.streaming || is_file_source {
            let mut current = 0usize;

            if options.transactional {
                debug!("[SQLite] Starting transaction for streaming...");
                {
                    let connection = Arc::clone(&self.connection);
                    spawn_blocking(move || {
                        let guard = connection
                            .lock()
                            .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
                        let conn = guard.as_ref().ok_or(DbError::NotConnected)?;
                        conn.execute("BEGIN", []).map_err(|e| {
                            DbError::transaction_with_source("failed to begin transaction", e)
                        })?;
                        Ok::<_, DbError>(())
                    })
                    .await
                    .map_err(|e| DbError::Internal(format!("task join error: {}", e)))??;
                }

                let mut has_error = false;

                while let Some(stmt_result) = parser.next() {
                    let bytes_read = parser.bytes_read();
                    let sql = match stmt_result {
                        Ok(s) if !s.trim().is_empty() => s,
                        Ok(_) => continue,
                        Err(e) => {
                            let progress = StreamingProgress::with_file_progress(
                                current,
                                SqlResult::Error(SqlErrorInfo {
                                    sql: String::new(),
                                    message: t!("Error.parse_error", error = e.to_string())
                                        .into_owned(),
                                }),
                                bytes_read,
                                total_size,
                            );
                            let _ = sender.send(progress).await;
                            has_error = true;
                            break;
                        }
                    };

                    current += 1;
                    debug!("[SQLite] Streaming TX statement {}", current);
                    let start = Instant::now();
                    let sql_owned = apply_query_max_rows(
                        plugin.name(),
                        &sql,
                        options.max_rows,
                        plugin.is_query_statement(&sql),
                    )
                    .into_owned();
                    let connection = Arc::clone(&self.connection);

                    let result = spawn_blocking(move || {
                        let guard = connection
                            .lock()
                            .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
                        let conn = guard.as_ref().ok_or(DbError::NotConnected)?;
                        Ok(Self::execute_statement(
                            conn,
                            &sql_owned,
                            start,
                            options.max_rows,
                        ))
                    })
                    .await
                    .map_err(|e| DbError::Internal(format!("task join error: {}", e)))??;

                    let is_error = result.is_error();
                    if is_error {
                        has_error = true;
                    }

                    let progress = StreamingProgress::with_file_progress(
                        current, result, bytes_read, total_size,
                    );
                    if sender.send(progress).await.is_err() {
                        has_error = true;
                        break;
                    }

                    if is_error {
                        break;
                    }
                }

                {
                    let connection = Arc::clone(&self.connection);
                    let command = if has_error { "ROLLBACK" } else { "COMMIT" };
                    spawn_blocking(move || {
                        let guard = connection
                            .lock()
                            .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
                        let conn = guard.as_ref().ok_or(DbError::NotConnected)?;
                        conn.execute(command, []).map_err(|e| {
                            DbError::transaction_with_source(
                                format!("failed to {}", command.to_lowercase()),
                                e,
                            )
                        })?;
                        Ok::<_, DbError>(())
                    })
                    .await
                    .map_err(|e| DbError::Internal(format!("task join error: {}", e)))??;
                }
            } else {
                while let Some(stmt_result) = parser.next() {
                    let bytes_read = parser.bytes_read();
                    let sql = match stmt_result {
                        Ok(s) if !s.trim().is_empty() => s,
                        Ok(_) => continue,
                        Err(e) => {
                            let progress = StreamingProgress::with_file_progress(
                                current,
                                SqlResult::Error(SqlErrorInfo {
                                    sql: String::new(),
                                    message: t!("Error.parse_error", error = e.to_string())
                                        .into_owned(),
                                }),
                                bytes_read,
                                total_size,
                            );
                            let _ = sender.send(progress).await;
                            if options.stop_on_error {
                                break;
                            }
                            continue;
                        }
                    };

                    current += 1;
                    debug!("[SQLite] Streaming statement {}", current);
                    let start = Instant::now();
                    let sql_owned = apply_query_max_rows(
                        plugin.name(),
                        &sql,
                        options.max_rows,
                        plugin.is_query_statement(&sql),
                    )
                    .into_owned();
                    let connection = Arc::clone(&self.connection);

                    let result = spawn_blocking(move || {
                        let guard = connection
                            .lock()
                            .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
                        let conn = guard.as_ref().ok_or(DbError::NotConnected)?;
                        Ok(Self::execute_statement(
                            conn,
                            &sql_owned,
                            start,
                            options.max_rows,
                        ))
                    })
                    .await
                    .map_err(|e| DbError::Internal(format!("task join error: {}", e)))??;

                    let is_error = result.is_error();
                    let progress = StreamingProgress::with_file_progress(
                        current, result, bytes_read, total_size,
                    );
                    if sender.send(progress).await.is_err() {
                        break;
                    }

                    if is_error && options.stop_on_error {
                        break;
                    }
                }
            }
        } else {
            let statements: Vec<String> = parser
                .filter_map(|r| r.ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            let total = statements.len();
            debug!("[SQLite] Streaming {} statement(s)", total);

            if options.transactional {
                debug!("[SQLite] Starting transaction for streaming...");
                {
                    let connection = Arc::clone(&self.connection);
                    spawn_blocking(move || {
                        let guard = connection
                            .lock()
                            .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
                        let conn = guard.as_ref().ok_or(DbError::NotConnected)?;
                        conn.execute("BEGIN", []).map_err(|e| {
                            DbError::transaction_with_source("failed to begin transaction", e)
                        })?;
                        Ok::<_, DbError>(())
                    })
                    .await
                    .map_err(|e| DbError::Internal(format!("task join error: {}", e)))??;
                }

                let mut has_error = false;

                for (index, sql) in statements.into_iter().enumerate() {
                    let current = index + 1;
                    debug!("[SQLite] Streaming TX statement {}/{}", current, total);
                    let start = Instant::now();
                    let sql_owned = apply_query_max_rows(
                        plugin.name(),
                        &sql,
                        options.max_rows,
                        plugin.is_query_statement(&sql),
                    )
                    .into_owned();
                    let connection = Arc::clone(&self.connection);

                    let result = spawn_blocking(move || {
                        let guard = connection
                            .lock()
                            .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
                        let conn = guard.as_ref().ok_or(DbError::NotConnected)?;
                        Ok(Self::execute_statement(
                            conn,
                            &sql_owned,
                            start,
                            options.max_rows,
                        ))
                    })
                    .await
                    .map_err(|e| DbError::Internal(format!("task join error: {}", e)))??;

                    let is_error = result.is_error();
                    if is_error {
                        has_error = true;
                    }

                    let progress = StreamingProgress::new(current, total, result);
                    if sender.send(progress).await.is_err() {
                        has_error = true;
                        break;
                    }

                    if is_error {
                        break;
                    }
                }

                {
                    let connection = Arc::clone(&self.connection);
                    let command = if has_error { "ROLLBACK" } else { "COMMIT" };
                    spawn_blocking(move || {
                        let guard = connection
                            .lock()
                            .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
                        let conn = guard.as_ref().ok_or(DbError::NotConnected)?;
                        conn.execute(command, []).map_err(|e| {
                            DbError::transaction_with_source(
                                format!("failed to {}", command.to_lowercase()),
                                e,
                            )
                        })?;
                        Ok::<_, DbError>(())
                    })
                    .await
                    .map_err(|e| DbError::Internal(format!("task join error: {}", e)))??;
                }
            } else {
                for (index, sql) in statements.into_iter().enumerate() {
                    let current = index + 1;
                    debug!("[SQLite] Streaming statement {}/{}", current, total);
                    let start = Instant::now();
                    let sql_owned = apply_query_max_rows(
                        plugin.name(),
                        &sql,
                        options.max_rows,
                        plugin.is_query_statement(&sql),
                    )
                    .into_owned();
                    let connection = Arc::clone(&self.connection);

                    let result = spawn_blocking(move || {
                        let guard = connection
                            .lock()
                            .map_err(|e| DbError::Internal(format!("lock poisoned: {}", e)))?;
                        let conn = guard.as_ref().ok_or(DbError::NotConnected)?;
                        Ok(Self::execute_statement(
                            conn,
                            &sql_owned,
                            start,
                            options.max_rows,
                        ))
                    })
                    .await
                    .map_err(|e| DbError::Internal(format!("task join error: {}", e)))??;

                    let is_error = result.is_error();
                    let progress = StreamingProgress::new(current, total, result);
                    if sender.send(progress).await.is_err() {
                        // 非事务模式无需回滚，直接停止发送。
                        break;
                    }

                    if is_error && options.stop_on_error {
                        break;
                    }
                }
            }
        }

        debug!("[SQLite] execute_streaming() completed");
        Ok(())
    }
}

#[cfg(test)]
#[path = "streaming_cancellation_tests.rs"]
mod streaming_cancellation_tests;

#[cfg(test)]
#[path = "row_cap_tests.rs"]
mod row_cap_tests;

#[cfg(test)]
// Test setup and assertions must fail fast if their prerequisites are violated.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod sensitive_log_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tracing::{
        Event, Metadata, Subscriber,
        field::{Field, Visit},
        span::{Attributes, Id, Record},
    };

    #[derive(Clone)]
    struct CapturedLogs(Arc<Mutex<String>>);
    impl Visit for CapturedLogs {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            use std::fmt::Write;
            let _ = write!(self.0.lock().unwrap(), "{}={:?} ", field.name(), value);
        }
    }
    impl Subscriber for CapturedLogs {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            Id::from_u64(NEXT.fetch_add(1, Ordering::Relaxed))
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            event.record(&mut self.clone());
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }

    #[test]
    fn failed_query_logs_omit_sql_and_error_literals_but_ui_keeps_diagnostics() {
        let logs = CapturedLogs(Arc::new(Mutex::new(String::new())));
        let conn = Connection::open_in_memory().unwrap();
        let secret = "FAKE_TOKEN_do_not_log_8264";
        let sql = format!("SELECT * FROM {secret}");
        let result = tracing::subscriber::with_default(logs.clone(), || {
            SqliteDbConnection::execute_statement(&conn, &sql, Instant::now(), Some(1))
        });
        let SqlResult::Error(error) = result else {
            panic!("query must fail")
        };
        assert!(error.message.contains(secret));
        assert_eq!(error.sql, sql);
        let output = logs.0.lock().unwrap();
        assert!(!output.contains(secret), "sensitive log: {output}");
        assert!(!output.contains("SELECT *"), "raw query: {output}");
        assert!(output.contains("database"));
        assert!(output.contains("fingerprint"));
        assert!(output.contains("error_category"));
    }
}
