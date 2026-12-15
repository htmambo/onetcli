use super::*;
use crate::connection::DbConnection;
use crate::executor::QueryResult;
use crate::executor::{ExecOptions, ExecResult, SqlErrorInfo, SqlSource};
use async_trait::async_trait;
use one_core::storage::DatabaseType;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::mpsc;

struct MockConnection {
    config: DbConnectionConfig,
    healthy: bool,
    disconnect_count: Arc<AtomicUsize>,
    /// 测试用：注入 verify 失败（`current_database` 返回 Err），
    /// 使 `release_session_internal` 的 verify 阶段返回非 NotFound 错误，
    /// 让 `SessionGuard::finish` 的降级路径（ReleaseForReuse → Close）可达
    verify_should_fail: bool,
}

impl MockConnection {
    fn new(config: DbConnectionConfig, healthy: bool) -> Self {
        Self {
            config,
            healthy,
            disconnect_count: Arc::new(AtomicUsize::new(0)),
            verify_should_fail: false,
        }
    }

    fn with_disconnect_count(
        config: DbConnectionConfig,
        healthy: bool,
        disconnect_count: Arc<AtomicUsize>,
    ) -> Self {
        Self {
            config,
            healthy,
            disconnect_count,
            verify_should_fail: false,
        }
    }

    /// 测试用构造器：组合 `with_disconnect_count` + verify 错误注入。
    /// 让 `current_database` 返回 Err（verify 失败），同时暴露 disconnect_count
    /// 给测试断言"连接被真正关闭"。
    fn with_disconnect_count_and_verify_error(
        config: DbConnectionConfig,
        disconnect_count: Arc<AtomicUsize>,
    ) -> Self {
        Self {
            config,
            healthy: true,
            disconnect_count,
            verify_should_fail: true,
        }
    }

    /// 测试用构造器：让 `current_database` 返回 Err，使
    /// `verify_and_sync_database` 失败。仅注入**一种**失败模式
    /// （verify 失败），保持 `healthy: true` 不变以避免测试路径重叠。
    /// （`healthy: false` 会触发另一条错误路径，可能让测试因错误分支通过。）
    fn with_verify_error(config: DbConnectionConfig) -> Self {
        Self {
            config,
            healthy: true,
            disconnect_count: Arc::new(AtomicUsize::new(0)),
            verify_should_fail: true,
        }
    }
}

#[async_trait]
impl DbConnection for MockConnection {
    fn config(&self) -> &DbConnectionConfig {
        &self.config
    }

    fn set_config_database(&mut self, database: Option<String>) {
        self.config.database = database;
    }

    async fn connect(&mut self) -> Result<(), DbError> {
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<(), DbError> {
        self.disconnect_count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn execute(
        &self,
        _plugin: &dyn DatabasePlugin,
        _script: &str,
        _options: ExecOptions,
    ) -> Result<Vec<SqlResult>, DbError> {
        Ok(Vec::new())
    }

    async fn query(&self, query: &str) -> Result<SqlResult, DbError> {
        if self.healthy {
            Ok(SqlResult::Exec(ExecResult {
                sql: query.to_string(),
                rows_affected: 0,
                elapsed_ms: 0,
                message: None,
            }))
        } else {
            Ok(SqlResult::Error(SqlErrorInfo {
                sql: query.to_string(),
                message: "connection closed".to_string(),
            }))
        }
    }

    async fn current_database(&self) -> Result<Option<String>, DbError> {
        if self.verify_should_fail {
            Err(DbError::Internal(
                "mock verify failure: current_database forced error".to_string(),
            ))
        } else {
            Ok(self.config.database.clone())
        }
    }

    async fn switch_database(&self, _database: &str) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_streaming(
        &self,
        _plugin: &dyn DatabasePlugin,
        _source: SqlSource,
        _options: ExecOptions,
        _sender: mpsc::Sender<StreamingProgress>,
    ) -> Result<(), DbError> {
        Ok(())
    }
}

fn test_config(id: &str) -> DbConnectionConfig {
    DbConnectionConfig {
        id: id.to_string(),
        database_type: DatabaseType::PostgreSQL,
        name: "test".to_string(),
        host: "localhost".to_string(),
        port: 5432,
        username: "user".to_string(),
        password: "password".to_string(),
        database: Some("postgres".to_string()),
        service_name: None,
        sid: None,
        credential_ref: None,
        ssh_tunnel_credential_ref: None,
        workspace_id: None,
        extra_params: Default::default(),
    }
}

mod cancellation;
mod drop_guard;
mod finish;
mod guard;
mod release_errors;
mod session_errors;
mod sessions;
mod writeback;

/// 测试用 MockConnection 子类：跟踪 ROLLBACK 调用次数
struct MockConnectionWithRollback {
    config: DbConnectionConfig,
    rollback_count: Arc<AtomicUsize>,
}

#[async_trait]
impl DbConnection for MockConnectionWithRollback {
    fn config(&self) -> &DbConnectionConfig {
        &self.config
    }

    fn set_config_database(&mut self, database: Option<String>) {
        self.config.database = database;
    }

    async fn connect(&mut self) -> Result<(), DbError> {
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute(
        &self,
        _plugin: &dyn DatabasePlugin,
        _script: &str,
        _options: ExecOptions,
    ) -> Result<Vec<SqlResult>, DbError> {
        Ok(Vec::new())
    }

    async fn query(&self, query: &str) -> Result<SqlResult, DbError> {
        if query == "ROLLBACK" {
            self.rollback_count.fetch_add(1, Ordering::SeqCst);
        }
        Ok(SqlResult::Exec(ExecResult {
            sql: query.to_string(),
            rows_affected: 0,
            elapsed_ms: 0,
            message: None,
        }))
    }

    async fn current_database(&self) -> Result<Option<String>, DbError> {
        Ok(self.config.database.clone())
    }

    async fn switch_database(&self, _database: &str) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_streaming(
        &self,
        _plugin: &dyn DatabasePlugin,
        _source: SqlSource,
        _options: ExecOptions,
        _sender: mpsc::Sender<StreamingProgress>,
    ) -> Result<(), DbError> {
        Ok(())
    }
}

/// 只有查询结果时不需要清空表行数缓存
mod cleanup;
