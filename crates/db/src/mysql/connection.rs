use crate::query_log;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use mysql_async::{Conn, Opts, OptsBuilder, SslOpts, Value, prelude::*};
use one_core::storage::DbConnectionConfig;
use rust_i18n::t;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Mutex;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tracing::{debug, info};

use crate::connection::{DbConnection, DbError, StreamingProgress};
use crate::executor::{
    ExecOptions, ExecResult, QueryColumnMeta, QueryResult, RowCap, SqlErrorInfo, SqlResult,
    SqlSource, apply_query_max_rows,
};
use crate::rustls_provider::ensure_rustls_crypto_provider;
use crate::ssh_tunnel::{resolve_connection_target, resolve_tunnel_destination};
use crate::{DatabasePlugin, format_message};
use ssh::LocalPortForwardTunnel;

fn is_mysql_access_denied(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("access denied for user")
}

pub struct MysqlDbConnection {
    config: DbConnectionConfig,
    conn: Arc<Mutex<Option<Conn>>>,
    tunnel: Option<LocalPortForwardTunnel>,
    /// 连接上是否有活动事务（由脚本里的 BEGIN/COMMIT/ROLLBACK 推导）
    transaction_active: AtomicBool,
}

impl MysqlDbConnection {
    pub fn new(config: DbConnectionConfig) -> Self {
        Self {
            config,
            conn: Arc::new(Mutex::new(None)),
            tunnel: None,
            transaction_active: AtomicBool::new(false),
        }
    }

    /// 依据脚本里的事务控制语句更新事务状态。
    ///
    /// 入参必须是驱动解析器切分后的语句，不能是原始脚本文本。
    fn update_transaction_state(&self, statements: &[String]) {
        if let Some(active) = crate::connection::infer_transaction_state(statements) {
            self.transaction_active.store(active, Ordering::Relaxed);
        }
    }

    fn build_ssl_opts(config: &DbConnectionConfig) -> Option<SslOpts> {
        ensure_rustls_crypto_provider();

        let require_ssl = config.get_param_bool("require_ssl");
        let verify_ca = config
            .get_param("verify_ca")
            .map(|value| value != "false")
            .unwrap_or(true);
        let verify_identity = config
            .get_param("verify_identity")
            .map(|value| value != "false")
            .unwrap_or(true);
        let root_cert_path = config
            .get_param("ssl_root_cert_path")
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());
        let hostname_override = config
            .get_param("tls_hostname_override")
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());

        if !require_ssl && verify_ca && verify_identity && root_cert_path.is_none() {
            return None;
        }

        let mut ssl_opts = SslOpts::default();
        if let Some(root_cert_path) = root_cert_path {
            ssl_opts = ssl_opts.with_root_certs(vec![PathBuf::from(root_cert_path).into()]);
        }
        if !verify_ca {
            ssl_opts = ssl_opts.with_danger_accept_invalid_certs(true);
        }
        if !verify_identity {
            ssl_opts = ssl_opts.with_danger_skip_domain_validation(true);
        }
        if let Some(hostname_override) = hostname_override {
            ssl_opts =
                ssl_opts.with_danger_tls_hostname_override(Some(hostname_override.to_string()));
        }

        Some(ssl_opts)
    }

    fn build_init_commands(config: &DbConnectionConfig) -> Result<Vec<String>, DbError> {
        let charset = config
            .get_param("charset")
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());
        let collation = config
            .get_param("collation")
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());

        let mut commands: Vec<String> = Vec::new();

        // B1：默认开启 NO_BACKSLASH_ESCAPES，把现有 sql_mode 作为卷接基础
        // 保留用户的其他 sql_mode 设置；NO_BACKSLASH_ESCAPES 让客户端的
        // 反斜杠不再被 MySQL 当作转义符，避免导入/编辑含 `\` 的值时
        // 破坏字符串字面量边界。
        commands.push("SET sql_mode = CONCAT(@@sql_mode, ',NO_BACKSLASH_ESCAPES')".to_string());

        if charset.is_none() && collation.is_none() {
            return Ok(commands);
        }

        let charset = charset.ok_or_else(|| {
            DbError::connection("collation requires charset for MySQL connection".to_string())
        })?;

        Self::validate_mysql_identifier("charset", charset)?;
        let mut command = format!("SET NAMES {}", charset);

        if let Some(collation) = collation {
            Self::validate_mysql_identifier("collation", collation)?;
            command.push_str(&format!(" COLLATE {}", collation));
        }
        commands.push(command);

        Ok(commands)
    }

    fn validate_mysql_identifier(field_name: &str, value: &str) -> Result<(), DbError> {
        if value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            return Ok(());
        }

        Err(DbError::connection(format!(
            "invalid MySQL {}: only letters, numbers, and underscores are allowed",
            field_name
        )))
    }

    fn enrich_connect_error_message(config: &DbConnectionConfig, message: &str) -> String {
        if !config.get_param_bool("ssh_tunnel_enabled") || !is_mysql_access_denied(message) {
            return message.to_string();
        }

        let destination = resolve_tunnel_destination(config);
        format!(
            "{message}. SSH tunnel target is {}:{}. Check that the MySQL user host grants allow this source, for example `{}@localhost`, `{}@127.0.0.1`, or `{}@%`.",
            destination.host, destination.port, config.username, config.username, config.username
        )
    }

    /// Extract value from mysql_async::Value
    /// For SQL client display, similar to Navicat behavior:
    /// - NULL -> None (displayed as NULL in UI)
    /// - Binary data -> hex string with prefix (0x...)
    /// - Text -> UTF-8 string
    /// - DateTime -> ISO format with microseconds when present
    fn extract_value(value: &Value) -> Option<String> {
        match value {
            Value::NULL => None,
            Value::Bytes(b) => Some(Self::format_bytes(b)),
            Value::Int(i) => Some(i.to_string()),
            Value::UInt(u) => Some(u.to_string()),
            Value::Float(f) => Some(f.to_string()),
            Value::Double(d) => Some(d.to_string()),
            Value::Date(year, month, day, hour, min, sec, micro) => Some(Self::format_datetime(
                *year, *month, *day, *hour, *min, *sec, *micro,
            )),
            Value::Time(is_neg, days, hours, minutes, seconds, micros) => Some(Self::format_time(
                *is_neg, *days, *hours, *minutes, *seconds, *micros,
            )),
        }
    }

    fn format_bytes(bytes: &[u8]) -> String {
        if bytes.is_empty() {
            return String::new();
        }
        if Self::is_valid_utf8_text(bytes) {
            String::from_utf8_lossy(bytes).into_owned()
        } else {
            Self::format_as_hex(bytes)
        }
    }

    fn is_valid_utf8_text(bytes: &[u8]) -> bool {
        match std::str::from_utf8(bytes) {
            Ok(s) => s
                .chars()
                .all(|c| !c.is_control() || c == '\n' || c == '\r' || c == '\t'),
            Err(_) => false,
        }
    }

    fn format_as_hex(bytes: &[u8]) -> String {
        const MAX_HEX_DISPLAY: usize = 1024;
        let display_bytes = if bytes.len() > MAX_HEX_DISPLAY {
            &bytes[..MAX_HEX_DISPLAY]
        } else {
            bytes
        };
        let hex: String = display_bytes.iter().map(|b| format!("{:02X}", b)).collect();
        if bytes.len() > MAX_HEX_DISPLAY {
            format!("0x{}... ({} bytes)", hex, bytes.len())
        } else {
            format!("0x{}", hex)
        }
    }

    fn format_datetime(
        year: u16,
        month: u8,
        day: u8,
        hour: u8,
        min: u8,
        sec: u8,
        micro: u32,
    ) -> String {
        if year == 0 && month == 0 && day == 0 {
            return String::from("0000-00-00");
        }
        if hour == 0 && min == 0 && sec == 0 && micro == 0 {
            format!("{:04}-{:02}-{:02}", year, month, day)
        } else if micro == 0 {
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                year, month, day, hour, min, sec
            )
        } else {
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:06}",
                year, month, day, hour, min, sec, micro
            )
        }
    }

    fn format_time(
        is_neg: bool,
        days: u32,
        hours: u8,
        minutes: u8,
        seconds: u8,
        micros: u32,
    ) -> String {
        let sign = if is_neg { "-" } else { "" };
        let total_hours = (days * 24) + hours as u32;
        if micros == 0 {
            format!("{}{}:{:02}:{:02}", sign, total_hours, minutes, seconds)
        } else {
            format!(
                "{}{}:{:02}:{:02}.{:06}",
                sign, total_hours, minutes, seconds, micros
            )
        }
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

    async fn process_query_result<'a, 't, P>(
        mut query_result: mysql_async::QueryResult<'a, 't, P>,
        sql: String,
        elapsed_ms: u128,
        max_rows: Option<usize>,
    ) -> Result<SqlResult, DbError>
    where
        P: Protocol,
    {
        let columns_arc = query_result.columns();
        let affected_rows = query_result.affected_rows();

        if columns_arc.is_none()
            || columns_arc
                .as_ref()
                .map_or(true, |cols: &Arc<[mysql_async::Column]>| cols.is_empty())
        {
            return Ok(Self::build_exec_result(sql, affected_rows, elapsed_ms));
        }

        let columns_arc = columns_arc.unwrap();
        let columns: Vec<String> = columns_arc
            .iter()
            .map(|col: &mysql_async::Column| col.name_str().to_string())
            .collect();

        let column_meta: Vec<QueryColumnMeta> = columns_arc
            .iter()
            .map(|col: &mysql_async::Column| {
                let name = col.name_str().to_string();
                let db_type = format!("{:?}", col.column_type());
                QueryColumnMeta::new(name, db_type)
            })
            .collect();

        // 游标级行数上限：最多物化 N 行、最多读取 N+1 行。
        // 上游注入的是探针 LIMIT N+1（见 apply_query_max_rows），
        // 第 N+1 行可达，truncated 由 RowCap 派生。
        //
        // 提前 break 后残留结果集的清理（mysql_async 0.36.1 已从源码核实）：
        // QueryResult 持有的是对连接的借用，drop 不会动连接；同一条连接
        // 发送下一条命令前，`Conn::write_command` 会先调 `clean_dirty()`
        // （conn/mod.rs）→ `drop_result()` 把剩余行排空——连接协议状态
        // 安全，后续查询不受污染。代价：服务端仍会推送剩余行，省的是
        // 客户端物化内存，不省网络 I/O。
        let mut cap = RowCap::new(max_rows);
        let mut all_rows = Vec::new();
        while let Some(row) = query_result
            .next()
            .await
            .map_err(|e| DbError::query_with_source("failed to fetch row", e))?
        {
            if !cap.admit() {
                break;
            }
            let row_data: Vec<Option<String>> = (0..row.len())
                .map(|i| Self::extract_value(&row[i]))
                .collect();
            all_rows.push(row_data);
        }
        let truncated = cap.truncated();

        Ok(SqlResult::Query(QueryResult {
            sql,
            columns,
            column_meta,
            rows: all_rows,
            elapsed_ms,
            truncated,
        }))
    }

    async fn execute_single(
        conn: &mut Conn,
        sql: &str,
        max_rows: Option<usize>,
    ) -> Result<SqlResult, DbError> {
        let start = Instant::now();
        let sql_string = sql.to_string();
        let query_fingerprint = query_log::fingerprint(&sql);
        debug!(database = "mysql", %query_fingerprint, "executing query");

        match conn.query_iter(sql).await {
            Ok(query_result) => {
                let elapsed_ms = start.elapsed().as_millis();
                debug!("[MySQL] Query submitted successfully, processing result...");
                Self::process_query_result(query_result, sql_string, elapsed_ms, max_rows).await
            }
            Err(e) => {
                query_log::failure("mysql", "query", Some(&sql));
                Ok(SqlResult::Error(SqlErrorInfo {
                    sql: sql_string,
                    message: e.to_string(),
                }))
            }
        }
    }
}

#[async_trait]
impl DbConnection for MysqlDbConnection {
    async fn stream_table_export(
        &self,
        sql: &str,
        sender: mpsc::Sender<crate::TableExportChunk>,
    ) -> Result<(), DbError> {
        use crate::table_export_stream::{
            ExportBatch, TableExportChunk, TableExportValue, receiver_closed,
        };

        let mut guard = self.conn.lock().await;
        let conn = guard.as_mut().ok_or(DbError::NotConnected)?;
        let error = |e| DbError::query_with_source("table export failed", e);
        let mut rows = tokio::select! {
            _ = sender.closed() => return Err(receiver_closed()),
            result = conn.exec_iter(sql, ()) => result.map_err(error)?,
        };
        let columns = rows
            .columns()
            .ok_or_else(|| DbError::Internal("Missing export columns".into()))?;
        let header = columns
            .iter()
            .map(|column| {
                QueryColumnMeta::new(
                    column.name_str().into_owned(),
                    format!("{:?}", column.column_type()),
                )
            })
            .collect();
        sender
            .send(TableExportChunk::Columns(header))
            .await
            .map_err(|_| receiver_closed())?;
        let mut batch = ExportBatch::default();
        loop {
            let row = tokio::select! {
                _ = sender.closed() => return Err(receiver_closed()),
                result = rows.next() => result.map_err(error)?,
            };
            let Some(row) = row else { break };
            let values = (0..row.len())
                .map(|index| match &row[index] {
                    Value::NULL => TableExportValue::Null,
                    Value::Int(value) => TableExportValue::Number(value.to_string()),
                    Value::UInt(value) => TableExportValue::Number(value.to_string()),
                    Value::Float(value) => TableExportValue::Number(value.to_string()),
                    Value::Double(value) => TableExportValue::Number(value.to_string()),
                    Value::Bytes(value) if row.columns_ref()[index].character_set() != 63 => {
                        match std::str::from_utf8(value) {
                            Ok(text) => TableExportValue::Text(text.to_owned()),
                            Err(_) => TableExportValue::Binary(value.clone()),
                        }
                    }
                    Value::Bytes(value) => TableExportValue::Binary(value.clone()),
                    value => TableExportValue::Text(Self::extract_value(value).unwrap_or_default()),
                })
                .collect();
            if let Some(chunk) = batch.push(values)? {
                sender.send(chunk).await.map_err(|_| receiver_closed())?;
            }
        }
        if let Some(chunk) = batch.take() {
            sender.send(chunk).await.map_err(|_| receiver_closed())?;
        }
        Ok(())
    }

    /// 事务状态由脚本里的 BEGIN/COMMIT/ROLLBACK 推导：
    /// 没有显式开启事务时无需在会话释放时再发一次 ROLLBACK。
    async fn has_active_transaction(&self) -> bool {
        self.transaction_active.load(Ordering::Relaxed)
    }

    fn config(&self) -> &DbConnectionConfig {
        &self.config
    }

    fn set_config_database(&mut self, database: Option<String>) {
        self.config.database = database;
    }

    async fn connect(&mut self) -> Result<(), DbError> {
        let config = &self.config;
        info!("[MySQL] Connecting to {}:{}", config.host, config.port);
        let target = resolve_connection_target(config).await?;
        self.tunnel = target.tunnel;

        let mut opts_builder = OptsBuilder::default()
            .ip_or_hostname(&target.host)
            .tcp_port(target.port)
            .user(Some(&config.username))
            .pass(Some(&config.password))
            // 禁用 prefer_socket：远程数据库管理工具始终走 TCP,
            // 同时避免驱动在握手后查询 `@@socket`,从而兼容 StarRocks/Doris
            // 等不支持该系统变量的 MySQL 协议兼容引擎(GitHub issue #36)。
            .prefer_socket(false);

        if let Some(ref db) = config.database {
            opts_builder = opts_builder.db_name(Some(db));
            debug!("[MySQL] Using database: {}", db);
        }

        if let Some(ssl_opts) = Self::build_ssl_opts(config) {
            opts_builder = opts_builder.ssl_opts(ssl_opts);
            debug!("[MySQL] SSL/TLS enabled");
        }

        let init_commands = Self::build_init_commands(config)?;
        if !init_commands.is_empty() {
            debug!(
                database = "mysql",
                count = init_commands.len(),
                "applying init commands"
            );
            opts_builder = opts_builder.init(init_commands);
        }

        // 获取连接超时，默认 30 秒
        let connect_timeout_secs = config.get_param_as::<u64>("connect_timeout").unwrap_or(30);

        debug!(
            "[MySQL] Establishing connection with timeout {}s...",
            connect_timeout_secs
        );
        let opts = Opts::from(opts_builder);

        // 使用 tokio::timeout 包装连接操作
        let conn_result = timeout(Duration::from_secs(connect_timeout_secs), Conn::new(opts)).await;

        let conn = match conn_result {
            Ok(Ok(conn)) => conn,
            Ok(Err(e)) => {
                query_log::failure("mysql", "connection", None);
                let message = Self::enrich_connect_error_message(config, &e.to_string());
                return Err(DbError::Connection {
                    message: format!("failed to connect: {message}"),
                    source: Some(Box::new(e)),
                });
            }
            Err(_) => {
                query_log::failure("mysql", "connection_timeout", None);
                return Err(DbError::connection(format!(
                    "connection timed out after {}s",
                    connect_timeout_secs
                )));
            }
        };

        {
            let mut guard = self.conn.lock().await;
            *guard = Some(conn);
        }

        info!("[MySQL] Connected successfully");
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<(), DbError> {
        debug!("[MySQL] Disconnecting...");
        let conn_opt = {
            let mut guard = self.conn.lock().await;
            guard.take()
        };

        if let Some(conn) = conn_opt {
            conn.disconnect().await.map_err(|e| {
                query_log::failure("mysql", "connection", None);
                DbError::connection_with_source("failed to disconnect", e)
            })?;
        }

        info!("[MySQL] Disconnected");
        self.tunnel = None;
        Ok(())
    }

    async fn execute(
        &self,
        plugin: &dyn DatabasePlugin,
        script: &str,
        options: ExecOptions,
    ) -> Result<Vec<SqlResult>, DbError> {
        debug!(
            "[MySQL] execute() called, transactional={}, stop_on_error={}",
            options.transactional, options.stop_on_error
        );
        let mut guard = self.conn.lock().await;
        let conn = guard.as_mut().ok_or(DbError::NotConnected)?;

        let parser = plugin
            .create_parser(SqlSource::Script(script.to_string()))
            .map_err(|e| DbError::query(format!("Failed to create parser: {}", e)))?;
        let statements: Vec<String> = parser
            .filter_map(|r| r.ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        debug!("[MySQL] Split into {} statement(s)", statements.len());
        let mut results = Vec::new();

        if options.transactional {
            debug!("[MySQL] Starting transaction...");
            let mut tx = conn
                .start_transaction(Default::default())
                .await
                .map_err(|e| {
                    query_log::failure("mysql", "transaction", None);
                    DbError::transaction_with_source("failed to begin transaction", e)
                })?;

            for (idx, sql) in statements.iter().enumerate() {
                let sql = sql.trim();
                if sql.is_empty() {
                    continue;
                }

                let sql_to_execute = apply_query_max_rows(
                    plugin.name(),
                    sql,
                    options.max_rows,
                    plugin.is_query_statement(sql),
                );
                let sql_to_execute = sql_to_execute.as_ref();
                let query_fingerprint = query_log::fingerprint(&sql_to_execute);
                debug!(
                    "[MySQL] TX executing statement {}/{}: {}",
                    idx + 1,
                    statements.len(),
                    query_fingerprint
                );
                let start = Instant::now();

                let result = match tx.query_iter(sql_to_execute).await {
                    Ok(query_result) => {
                        let elapsed_ms = start.elapsed().as_millis();
                        match Self::process_query_result(
                            query_result,
                            sql.to_string(),
                            elapsed_ms,
                            options.max_rows,
                        )
                        .await
                        {
                            Ok(result) => result,
                            Err(e) => {
                                query_log::failure("mysql", "query", Some(&sql_to_execute));
                                SqlResult::Error(SqlErrorInfo {
                                    sql: sql.to_string(),
                                    message: e.to_string(),
                                })
                            }
                        }
                    }
                    Err(e) => {
                        query_log::failure("mysql", "query", Some(&sql_to_execute));
                        SqlResult::Error(SqlErrorInfo {
                            sql: sql.to_string(),
                            message: e.to_string(),
                        })
                    }
                };

                let is_error = result.is_error();
                results.push(result);

                if is_error {
                    debug!(
                        "[MySQL] TX statement {}/{} returned error, will rollback",
                        idx + 1,
                        statements.len()
                    );
                    break;
                }
            }

            let has_error = results.iter().any(|r| r.is_error());
            if has_error {
                debug!("[MySQL] Rolling back transaction...");
                tx.rollback().await.map_err(|e| {
                    query_log::failure("mysql", "rollback", None);
                    DbError::transaction_with_source("failed to rollback", e)
                })?;
                debug!("[MySQL] Transaction rolled back");
            } else {
                debug!("[MySQL] Committing transaction...");
                tx.commit().await.map_err(|e| {
                    query_log::failure("mysql", "commit", None);
                    DbError::transaction_with_source("failed to commit", e)
                })?;
                debug!("[MySQL] Transaction committed");
            }
        } else {
            for (idx, sql) in statements.iter().enumerate() {
                let sql = sql.trim();
                if sql.is_empty() {
                    continue;
                }

                debug!(
                    "[MySQL] Executing statement {}/{}",
                    idx + 1,
                    statements.len()
                );
                let sql_to_execute = apply_query_max_rows(
                    plugin.name(),
                    sql,
                    options.max_rows,
                    plugin.is_query_statement(sql),
                );
                let result =
                    Self::execute_single(conn, sql_to_execute.as_ref(), options.max_rows).await?;

                let is_error = result.is_error();
                if is_error {
                    debug!(
                        "[MySQL] Statement {}/{} returned error",
                        idx + 1,
                        statements.len()
                    );
                }
                results.push(result);

                if is_error && options.stop_on_error {
                    debug!("[MySQL] Stopping execution due to error (stop_on_error=true)");
                    break;
                }
            }
        }

        // 记录脚本执行完毕后的事务状态，供会话释放时判断是否需要 ROLLBACK。
        // 驱动事务模式（options.transactional）由驱动自己提交/回滚，结束后没有活动事务。
        if options.transactional {
            self.transaction_active.store(false, Ordering::Relaxed);
        } else {
            self.update_transaction_state(&statements);
        }

        debug!(
            "[MySQL] execute() completed with {} result(s)",
            results.len()
        );
        Ok(results)
    }

    async fn query(&self, query: &str) -> Result<SqlResult, DbError> {
        debug!("[MySQL] query() called");
        let mut guard = self.conn.lock().await;
        let conn = guard.as_mut().ok_or(DbError::NotConnected)?;
        // 有意无界：query() 服务导出与表数据分页，不得加帽
        // （max_rows 由上层 exec 路径的 ExecOptions 携带，见 RowCap 语义）。
        Self::execute_single(conn, query, None).await
    }

    async fn current_database(&self) -> Result<Option<String>, DbError> {
        debug!("[MySQL] Querying current database");
        let mut guard = self.conn.lock().await;
        let conn = guard.as_mut().ok_or(DbError::NotConnected)?;

        let result: Option<Option<String>> =
            conn.query_first("SELECT DATABASE()").await.map_err(|e| {
                query_log::failure("mysql", "query", None);
                DbError::query_with_source("failed to get current database", e)
            })?;

        let db = result.flatten();
        debug!("[MySQL] Current database: {:?}", db);
        Ok(db)
    }

    async fn switch_database(&self, database: &str) -> Result<(), DbError> {
        debug!("[MySQL] Switching to database: {}", database);
        let mut guard = self.conn.lock().await;
        let conn = guard.as_mut().ok_or(DbError::NotConnected)?;

        let sql = format!("USE `{}`", database.replace("`", "``"));
        debug!(query_fingerprint = %query_log::fingerprint(&sql), "changing database");
        conn.query_drop(&sql).await.map_err(|e| {
            query_log::failure("mysql", "query", Some(&sql));
            DbError::query_with_source("failed to switch database", e)
        })?;

        info!("[MySQL] Switched to database: {}", database);
        Ok(())
    }

    async fn execute_streaming(
        &self,
        plugin: &dyn DatabasePlugin,
        source: SqlSource,
        options: ExecOptions,
        sender: mpsc::Sender<StreamingProgress>,
    ) -> Result<(), DbError> {
        debug!(
            "[MySQL] execute_streaming() called, transactional={}, streaming={}",
            options.transactional, options.streaming
        );
        let mut guard = self.conn.lock().await;
        let conn = guard.as_mut().ok_or(DbError::NotConnected)?;

        let total_size = source.file_size().unwrap_or(0);
        let is_file_source = source.is_file();

        let mut parser = plugin
            .create_parser(source)
            .map_err(|e| DbError::query(format!("Failed to create parser: {}", e)))?;

        if options.streaming || is_file_source {
            let mut current = 0usize;
            let mut has_error = false;

            if options.transactional {
                debug!("[MySQL] Starting transaction for streaming...");
                let mut tx = conn
                    .start_transaction(Default::default())
                    .await
                    .map_err(|e| {
                        query_log::failure("mysql", "transaction", None);
                        DbError::transaction_with_source("failed to begin transaction", e)
                    })?;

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
                    debug!("[MySQL] Streaming TX statement {}", current);
                    let start = Instant::now();

                    let result = match tx
                        .query_iter(
                            apply_query_max_rows(
                                plugin.name(),
                                &sql,
                                options.max_rows,
                                plugin.is_query_statement(&sql),
                            )
                            .as_ref(),
                        )
                        .await
                    {
                        Ok(query_result) => {
                            let elapsed_ms = start.elapsed().as_millis();
                            match Self::process_query_result(
                                query_result,
                                sql.clone(),
                                elapsed_ms,
                                options.max_rows,
                            )
                            .await
                            {
                                Ok(result) => result,
                                Err(e) => {
                                    query_log::failure("mysql", "query", Some(&sql));
                                    SqlResult::Error(SqlErrorInfo {
                                        sql: sql.clone(),
                                        message: e.to_string(),
                                    })
                                }
                            }
                        }
                        Err(e) => {
                            query_log::failure("mysql", "query", Some(&sql));
                            SqlResult::Error(SqlErrorInfo {
                                sql: sql.clone(),
                                message: e.to_string(),
                            })
                        }
                    };

                    let is_error = result.is_error();
                    if is_error {
                        has_error = true;
                    }

                    let progress = StreamingProgress::with_file_progress(
                        current, result, bytes_read, total_size,
                    );
                    if sender.send(progress).await.is_err() {
                        // 接收端关闭视为取消，事务型流式执行必须回滚已执行前缀。
                        has_error = true;
                        break;
                    }

                    if is_error {
                        break;
                    }
                }

                if has_error {
                    tx.rollback().await.map_err(|e| {
                        DbError::transaction_with_source(
                            "failed to rollback streaming transaction",
                            e,
                        )
                    })?;
                } else {
                    tx.commit().await.map_err(|e| {
                        DbError::transaction_with_source(
                            "failed to commit streaming transaction",
                            e,
                        )
                    })?;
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
                    debug!("[MySQL] Streaming statement {}", current);

                    let result = match Self::execute_single(
                        conn,
                        apply_query_max_rows(
                            plugin.name(),
                            &sql,
                            options.max_rows,
                            plugin.is_query_statement(&sql),
                        )
                        .as_ref(),
                        options.max_rows,
                    )
                    .await
                    {
                        Ok(r) => r,
                        Err(e) => {
                            query_log::failure("mysql", "query", Some(&sql));
                            SqlResult::Error(SqlErrorInfo {
                                sql: sql.clone(),
                                message: e.to_string(),
                            })
                        }
                    };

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
            debug!("[MySQL] Streaming {} statement(s)", total);

            if total == 0 {
                debug!("[MySQL] No statements to execute");
                return Ok(());
            }

            if options.transactional {
                debug!("[MySQL] Starting transaction for streaming...");
                let mut tx = conn
                    .start_transaction(Default::default())
                    .await
                    .map_err(|e| {
                        query_log::failure("mysql", "transaction", None);
                        DbError::transaction_with_source("failed to begin transaction", e)
                    })?;

                let mut has_error = false;

                for (index, sql) in statements.into_iter().enumerate() {
                    let current = index + 1;
                    debug!("[MySQL] Streaming TX statement {}/{}", current, total);
                    let start = Instant::now();

                    let result = match tx
                        .query_iter(
                            apply_query_max_rows(
                                plugin.name(),
                                &sql,
                                options.max_rows,
                                plugin.is_query_statement(&sql),
                            )
                            .as_ref(),
                        )
                        .await
                    {
                        Ok(query_result) => {
                            let elapsed_ms = start.elapsed().as_millis();
                            match Self::process_query_result(
                                query_result,
                                sql.clone(),
                                elapsed_ms,
                                options.max_rows,
                            )
                            .await
                            {
                                Ok(result) => result,
                                Err(e) => {
                                    query_log::failure("mysql", "query", Some(&sql));
                                    SqlResult::Error(SqlErrorInfo {
                                        sql: sql.clone(),
                                        message: e.to_string(),
                                    })
                                }
                            }
                        }
                        Err(e) => {
                            query_log::failure("mysql", "query", Some(&sql));
                            SqlResult::Error(SqlErrorInfo {
                                sql: sql.clone(),
                                message: e.to_string(),
                            })
                        }
                    };

                    let is_error = result.is_error();
                    if is_error {
                        has_error = true;
                    }

                    let progress = StreamingProgress::new(current, total, result);
                    if sender.send(progress).await.is_err() {
                        // 接收端关闭视为取消，事务型流式执行必须回滚已执行前缀。
                        has_error = true;
                        break;
                    }

                    if is_error {
                        break;
                    }
                }

                if has_error {
                    tx.rollback().await.map_err(|e| {
                        DbError::transaction_with_source(
                            "failed to rollback streaming transaction",
                            e,
                        )
                    })?;
                } else {
                    tx.commit().await.map_err(|e| {
                        DbError::transaction_with_source(
                            "failed to commit streaming transaction",
                            e,
                        )
                    })?;
                }
            } else {
                for (index, sql) in statements.into_iter().enumerate() {
                    let current = index + 1;
                    debug!("[MySQL] Streaming statement {}/{}", current, total);

                    let result = match Self::execute_single(
                        conn,
                        apply_query_max_rows(
                            plugin.name(),
                            &sql,
                            options.max_rows,
                            plugin.is_query_statement(&sql),
                        )
                        .as_ref(),
                        options.max_rows,
                    )
                    .await
                    {
                        Ok(r) => r,
                        Err(e) => {
                            query_log::failure("mysql", "query", Some(&sql));
                            SqlResult::Error(SqlErrorInfo {
                                sql: sql.clone(),
                                message: e.to_string(),
                            })
                        }
                    };

                    let is_error = result.is_error();
                    let progress = StreamingProgress::new(current, total, result);
                    if sender.send(progress).await.is_err() {
                        break;
                    }

                    if is_error && options.stop_on_error {
                        break;
                    }
                }
            }
        }

        debug!("[MySQL] execute_streaming() completed");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use one_core::storage::DatabaseType;

    fn build_config(extra_params: &[(&str, &str)]) -> DbConnectionConfig {
        DbConnectionConfig {
            id: String::new(),
            database_type: DatabaseType::MySQL,
            name: "mysql".to_string(),
            host: "localhost".to_string(),
            port: 3306,
            username: "root".to_string(),
            password: String::new(),
            database: None,
            service_name: None,
            sid: None,
            credential_ref: None,
            ssh_tunnel_credential_ref: None,
            workspace_id: None,
            extra_params: extra_params
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
        }
    }

    #[test]
    fn build_ssl_opts_returns_none_when_ssl_not_requested() {
        let config = build_config(&[]);

        assert!(MysqlDbConnection::build_ssl_opts(&config).is_none());
    }

    #[test]
    fn build_ssl_opts_enables_tls_for_custom_settings() {
        let config = build_config(&[
            ("require_ssl", "true"),
            ("verify_ca", "false"),
            ("verify_identity", "false"),
            ("ssl_root_cert_path", "/tmp/ca.pem"),
            ("tls_hostname_override", "db.internal"),
        ]);

        let ssl_opts = MysqlDbConnection::build_ssl_opts(&config).expect("SSL 配置应被构造出来");

        assert!(ssl_opts.accept_invalid_certs());
        assert!(ssl_opts.skip_domain_validation());
        assert_eq!(ssl_opts.root_certs().len(), 1);
        assert_eq!(ssl_opts.tls_hostname_override(), Some("db.internal"));
    }

    #[test]
    fn build_init_commands_uses_charset_only_when_collation_absent() {
        let config = build_config(&[("charset", "gbk")]);

        let commands =
            MysqlDbConnection::build_init_commands(&config).expect("charset should be valid");

        // B1：首条固定为 NO_BACKSLASH_ESCAPES 的 sql_mode 卷接
        assert_eq!(
            commands,
            vec![
                "SET sql_mode = CONCAT(@@sql_mode, ',NO_BACKSLASH_ESCAPES')".to_string(),
                "SET NAMES gbk".to_string()
            ]
        );
    }

    #[test]
    fn build_init_commands_includes_collation_when_provided() {
        let config = build_config(&[("charset", "gbk"), ("collation", "gbk_chinese_ci")]);

        let commands =
            MysqlDbConnection::build_init_commands(&config).expect("charset should be valid");

        assert_eq!(
            commands,
            vec![
                "SET sql_mode = CONCAT(@@sql_mode, ',NO_BACKSLASH_ESCAPES')".to_string(),
                "SET NAMES gbk COLLATE gbk_chinese_ci".to_string()
            ]
        );
    }

    #[test]
    fn build_init_commands_rejects_collation_without_charset() {
        let config = build_config(&[("collation", "gbk_chinese_ci")]);

        let error = MysqlDbConnection::build_init_commands(&config)
            .expect_err("collation alone should fail");

        assert!(error.to_string().contains("collation requires charset"));
    }

    #[test]
    fn build_init_commands_rejects_invalid_charset_identifier() {
        let config = build_config(&[("charset", "gbk;drop")]);

        let error = MysqlDbConnection::build_init_commands(&config)
            .expect_err("invalid charset should fail");

        assert!(error.to_string().contains("invalid MySQL charset"));
    }

    #[test]
    fn enrich_connect_error_mentions_ssh_target_for_access_denied() {
        let config = build_config(&[
            ("ssh_tunnel_enabled", "true"),
            ("ssh_target_host", "127.0.0.1"),
            ("ssh_target_port", "3306"),
        ]);

        let message = MysqlDbConnection::enrich_connect_error_message(
            &config,
            "Access denied for user 'root'@'localhost' (using password: YES)",
        );

        assert!(message.contains("Access denied for user 'root'@'localhost'"));
        assert!(message.contains("SSH tunnel target is 127.0.0.1:3306"));
        assert!(message.contains("MySQL user host grants"));
        assert!(!message.contains("Navicat"));
    }

    #[test]
    fn enrich_connect_error_keeps_non_tunnel_errors_unchanged() {
        let config = build_config(&[]);
        let message = "Access denied for user 'root'@'localhost'";

        assert_eq!(
            message,
            MysqlDbConnection::enrich_connect_error_message(&config, message)
        );
    }

    #[test]
    fn enrich_connect_error_keeps_non_access_denied_tunnel_errors_unchanged() {
        let config = build_config(&[("ssh_tunnel_enabled", "true")]);
        let message = "Lost connection to MySQL server during query";

        assert_eq!(
            message,
            MysqlDbConnection::enrich_connect_error_message(&config, message)
        );
    }
}
