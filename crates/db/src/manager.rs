use crate::cache::CacheContext;
use crate::cache_manager::GlobalNodeCache;
use crate::connection::{DbConnection, DbError, StreamingProgress};
use crate::import_export::{
    ExportConfig, ExportProgressSender, ExportResult, ImportConfig, ImportResult,
};
use crate::mysql::MySqlPlugin;
use crate::plugin::DatabasePlugin;
use crate::plugin_manifest::DatabaseCapabilities;
use crate::postgresql::PostgresPlugin;
use crate::sqlite::SqlitePlugin;
use crate::{
    DbNode, DbNodeType, ExecOptions, SqlErrorInfo, SqlResult, SqlSource, TableSaveResponse,
};
use dashmap::DashMap;
use gpui::{AppContext, AsyncApp, Global};
use one_core::connection_notifier::{ConnectionDataEvent, GlobalConnectionNotifier};
use one_core::gpui_tokio::Tokio;
use one_core::storage::{DatabaseType, DbConnectionConfig};
use rust_i18n::t;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::RwLock;
use tokio::sync::mpsc;
use tokio::time::sleep;
use tracing::{debug, error, info, warn};

const BUSY_CLOSE_ON_RELEASE_RETRY_DELAY: Duration = Duration::from_millis(10);

/// 判断 DbError 是否为 "session 不存在" 错误（**变体级**）。
///
/// Round 13 重构：移除 Internal 字符串兜底分支（IPC 不通过 Display 序列化
/// DbError，兜底是投机兼容），仅匹配结构化 `DbError::SessionNotFound` 变体。
/// 优势：编译器保证穷尽匹配、无消息格式耦合、可读性更好。
pub(crate) fn is_session_not_found(err: &crate::connection::DbError) -> bool {
    use crate::connection::DbError;
    matches!(err, DbError::SessionNotFound(_))
}

/// Macro to reduce boilerplate for plugin operations with session management
macro_rules! with_plugin_session {
    ($self:expr, $cx:expr, $connection_id:expr, |$plugin:ident, $conn:ident| $body:expr) => {{
        let config = $self.get_config(&$connection_id);
        if config.is_none() {
            error!(
                "with_plugin_session: Connection not found: {}",
                $connection_id
            );
        }
        let config =
            config.ok_or_else(|| anyhow::anyhow!("Connection not found: {}", $connection_id))?;

        let clone_self = $self.clone();
        Tokio::spawn_result($cx, async move {
            let $plugin = clone_self.get_plugin(&config.database_type)?;
            info!(
                "with_plugin_session: creating session for config_id={}",
                config.id
            );
            let session_id = clone_self
                .connection_manager
                .create_session(config.clone(), &clone_self.db_manager)
                .await?;
            info!("with_plugin_session: session created: {}", session_id);

            // SessionGuard 保护 session（默认保守 Close）；覆盖 panic/cancel/get_session 失败
            let mut guard = SessionGuard::new(
                clone_self.connection_manager.clone(),
                session_id.clone(),
                SessionReleaseAction::Close,
            );

            let result = {
                let mut conn_guard = clone_self
                    .connection_manager
                    .get_session_connection(&session_id)
                    .await?;
                let $conn = conn_guard
                    .connection()
                    .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;
                $body.map_err(|e| anyhow::anyhow!("{}", e))
            };

            // 单源决策：业务成功 → ReleaseForReuse；失败 → Close（防脏复用）
            let action = SessionGuard::action_for(&result);
            guard.finish_with(action).await;

            result
        })
        .await
    }};
}

/// Macro with database parameter for PostgreSQL and other databases that require connection-level database selection
macro_rules! with_plugin_session_db {
    ($self:expr, $cx:expr, $connection_id:expr, $database:expr, |$plugin:ident, $conn:ident| $body:expr) => {{
        let config = $self.get_config(&$connection_id);
        if config.is_none() {
            error!(
                "with_plugin_session_db: Connection not found: {}",
                $connection_id
            );
        }
        let mut config = config
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", $connection_id))?
            .clone();
        config.database = Some($database.to_string());

        let clone_self = $self.clone();
        Tokio::spawn_result($cx, async move {
            let $plugin = clone_self.get_plugin(&config.database_type)?;
            let session_id = clone_self
                .connection_manager
                .create_session(config, &clone_self.db_manager)
                .await
                .map_err(|e| anyhow::anyhow!("{}", e))?;

            let mut guard = SessionGuard::new(
                clone_self.connection_manager.clone(),
                session_id.clone(),
                SessionReleaseAction::Close,
            );

            let result = {
                let mut conn_guard = clone_self
                    .connection_manager
                    .get_session_connection(&session_id)
                    .await
                    .map_err(|e| anyhow::anyhow!("{}", e))?;
                let $conn = conn_guard
                    .connection()
                    .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;
                $body.map_err(|e| anyhow::anyhow!("{}", e))
            };

            let action = SessionGuard::action_for(&result);
            guard.finish_with(action).await;

            result
        })
        .await
    }};
}

#[path = "manager_table_export.rs"]
mod table_export;

async fn cached_foreign_keys(
    cx: &mut AsyncApp,
    cache: GlobalNodeCache,
    connection_id: &str,
    database: &str,
    schema: Option<&str>,
    table: &str,
) -> anyhow::Result<Vec<crate::types::ForeignKeyDefinition>> {
    let conn_id = connection_id.to_string();
    let db = database.to_string();
    let sch = schema.map(str::to_string);
    let tbl = table.to_string();
    Tokio::spawn_result(cx, async move {
        cache
            .get_foreign_keys(&conn_id, &db, sch.as_deref(), &tbl)
            .await
            .ok_or_else(|| anyhow::anyhow!("Cache miss"))
    })
    .await
}

/// Database manager - creates database plugins
pub struct DbManager {
    mysql: Arc<dyn DatabasePlugin>,
    postgresql: Arc<dyn DatabasePlugin>,
    sqlite: Arc<dyn DatabasePlugin>,
}

impl DbManager {
    pub fn new() -> Self {
        Self {
            mysql: Arc::new(MySqlPlugin::new()),
            postgresql: Arc::new(PostgresPlugin::new()),
            sqlite: Arc::new(SqlitePlugin::new()),
        }
    }

    pub fn get_plugin(&self, db_type: &DatabaseType) -> Result<Arc<dyn DatabasePlugin>, DbError> {
        match db_type {
            DatabaseType::MySQL => Ok(Arc::clone(&self.mysql)),
            DatabaseType::PostgreSQL => Ok(Arc::clone(&self.postgresql)),
            DatabaseType::SQLite => Ok(Arc::clone(&self.sqlite)),
            // 外部驱动子系统已移除；External 仅为存量数据反序列化兜底保留，不可连接
            DatabaseType::External => Err(DbError::NotSupported(
                t!("Error.external_drivers_unsupported").to_string(),
            )),
        }
    }
}

impl Default for DbManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for DbManager {
    fn clone(&self) -> Self {
        Self {
            mysql: Arc::clone(&self.mysql),
            postgresql: Arc::clone(&self.postgresql),
            sqlite: Arc::clone(&self.sqlite),
        }
    }
}

/// Lifecycle state for a connection session in the pool.
///
/// - `Active`: session is either idle in the pool or in use; new `get_session_connection` allowed.
/// - `Closing`: release/close/remove in progress; the inner mutex is reserved for the
///   verifier/closer. `get_session_connection` rejects this state.
/// - `Closed`: terminal — the connection has been disconnected and the session is
///   waiting to be dropped (the Arc may still be referenced by external holders).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionState {
    Active,
    Closing,
    Closed,
}

/// Connection session - represents a single database connection
struct ConnectionSession {
    connection: Box<dyn DbConnection + Send + Sync>,
    /// 创建时从 ConnectionLifecycle 固化，避免释放路径依赖连接对象动态判断。
    close_on_release: bool,
    last_active: Instant,
    created_at: Instant,
    session_id: String,
    in_use: bool,
    state: SessionState,
}

impl ConnectionSession {
    fn new(
        connection: Box<dyn DbConnection + Send + Sync>,
        session_id: String,
        close_on_release: bool,
    ) -> Self {
        let now = Instant::now();
        Self {
            connection,
            close_on_release,
            last_active: now,
            created_at: now,
            session_id,
            in_use: false,
            state: SessionState::Active,
        }
    }

    fn mark_in_use(&mut self) {
        self.in_use = true;
        self.update_last_active();
    }

    fn release(&mut self) {
        self.in_use = false;
        self.update_last_active();
    }

    fn update_last_active(&mut self) {
        self.last_active = Instant::now();
    }

    fn is_expired(&self, timeout: Duration) -> bool {
        if self.in_use || self.state != SessionState::Active {
            return false;
        }
        self.last_active.elapsed() > timeout
    }

    fn is_lifetime_expired(&self, max_lifetime: Duration) -> bool {
        self.state == SessionState::Active && self.created_at.elapsed() > max_lifetime
    }

    /// Check if current database matches config database
    /// Returns Ok(true) if consistent, Ok(false) if updated config, Err if check failed
    async fn verify_and_sync_database(&mut self) -> Result<bool, DbError> {
        // Skip check for databases that don't support switching
        if !self.connection.supports_database_switch() {
            return Ok(true);
        }

        let config_db = self.connection.config().database.clone();
        let current_db = self.connection.current_database().await?;

        if config_db == current_db {
            Ok(true)
        } else {
            // Database changed, update config
            self.connection.set_config_database(current_db.clone());
            info!(
                "Session {} database changed: {:?} -> {:?}",
                self.session_id, config_db, current_db
            );
            Ok(false)
        }
    }

    async fn close(&mut self) {
        if self.state == SessionState::Closed {
            return;
        }
        // Phase 3: best-effort rollback 防止未提交事务状态泄漏到池/下一个使用者。
        // 失败仅 warn（连接可能已损坏），不阻塞 disconnect。
        if let Err(e) = self.connection.rollback_if_active().await {
            warn!(
                "Best-effort rollback failed for session {}: {} — proceeding with disconnect",
                self.session_id, e
            );
        }
        if let Err(e) = self.connection.disconnect().await {
            error!("Failed to disconnect session {}: {}", self.session_id, e);
        } else {
            info!("Closed session: {}", self.session_id);
        }
        self.state = SessionState::Closed;
    }
}

/// Connection manager - manages database connections for a client application
pub struct ConnectionManager {
    /// config_id -> list of sessions for that config
    ///
    /// Each session is wrapped in an `Arc<AsyncMutex<…>>` so that DB operations
    /// can hold the per-session lock across `.await` without blocking other
    /// sessions or pool mutations. The outer `RwLock` only protects the map
    /// structure and never spans an `.await`.
    sessions: Arc<RwLock<HashMap<String, Vec<Arc<AsyncMutex<ConnectionSession>>>>>>,
    /// 单文件驱动物理打开互斥锁：同一 lock key 串行化 create_connection。
    physical_open_locks: Arc<AsyncMutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
    /// Connection idle timeout (default: 5 minutes)
    idle_timeout: Duration,
    /// Maximum connection lifetime (default: 30 minutes)
    max_lifetime: Duration,
    /// Session counter for generating unique IDs
    /// 单调递增计数，Relaxed 即可（仅用于生成唯一 ID，不参与控制流）。
    session_counter: Arc<AtomicU64>,
    /// **可观测性**（Round 28）：verify 失败累计计数。
    /// 释放流程（`release_session_internal` Phase 3）的 verify_and_sync_database
    /// 失败时递增。可通过 [`verify_failure_count`](Self::verify_failure_count)
    /// 读取——用于生产环境监控/告警 + 测试断言。
    ///
    /// **为什么 AtomicU64**：失败计数跨多线程 release 调用，单调递增，
    /// 不需要锁。Relaxed 内存序即可（计数仅供监控，不参与控制流决策）。
    verify_failure_count: Arc<AtomicU64>,
    /// **泄漏 session 集合**（Round 30）：Drop 在无 tokio runtime 内时
    /// 推送 session_id 到此集合。下一次 `cleanup_expired_sessions` 周期
    /// 优先清理这些 session，避免 idle timeout 长窗口（默认 5min）的泄漏。
    ///
    /// **为何用 std::sync::Mutex 而非 tokio::Mutex**：Drop 是同步析构，
    /// 无 runtime 时无法 await。`std::sync::Mutex::lock()` 同步阻塞，
    /// 不依赖 runtime——可在任何 Drop 上下文调用。
    leaked_sessions: Arc<std::sync::Mutex<HashSet<String>>>,
}

mod session_cleanup;
mod session_release;

impl ConnectionManager {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
            physical_open_locks: Arc::new(AsyncMutex::new(HashMap::new())),
            idle_timeout: Duration::from_secs(300), // 5 minutes
            max_lifetime: Duration::from_secs(1800), // 30 minutes
            session_counter: Arc::new(AtomicU64::new(0)),
            verify_failure_count: Arc::new(AtomicU64::new(0)),
            leaked_sessions: Arc::new(std::sync::Mutex::new(HashSet::new())),
        }
    }

    pub fn with_config(idle_timeout: Duration, max_lifetime: Duration) -> Self {
        Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
            physical_open_locks: Arc::new(AsyncMutex::new(HashMap::new())),
            idle_timeout,
            max_lifetime,
            session_counter: Arc::new(AtomicU64::new(0)),
            verify_failure_count: Arc::new(AtomicU64::new(0)),
            leaked_sessions: Arc::new(std::sync::Mutex::new(HashSet::new())),
        }
    }

    /// 读取 verify 失败累计计数（Round 28）。
    ///
    /// 用法：生产环境定期采样 + 告警（如 >10/min 触发严重告警），
    /// 或测试断言 verify 失败路径被走到。
    pub fn verify_failure_count(&self) -> u64 {
        self.verify_failure_count.load(Ordering::Relaxed)
    }

    /// 读取当前泄漏待清理的 session 数（Round 30）。
    ///
    /// **场景**：Drop 在无 tokio runtime 内时无法 await release_session，
    /// 会把 session_id 推入 leaked_sessions 集合——下一次 cleanup 周期
    /// 优先清理。返回值用于监控/测试断言。
    pub fn leaked_session_count(&self) -> usize {
        self.leaked_sessions
            .lock()
            .expect("leaked_sessions mutex poisoned")
            .len()
    }

    /// **同步**标记 session 泄漏（Round 30）：Drop 在同步析构时调用，
    /// 把 session_id 推入 leaked_sessions 集合。
    ///
    /// **为什么同步**：Drop 是同步析构函数，无法 await。
    /// std::sync::Mutex::lock() 同步阻塞——不依赖 tokio runtime。
    ///
    /// **重复标记**：若 session_id 已在集合中，跳过（幂等）。
    pub(crate) fn mark_session_leaked_sync(&self, session_id: String) {
        let mut leaked = self
            .leaked_sessions
            .lock()
            .expect("leaked_sessions mutex poisoned");
        leaked.insert(session_id);
    }

    /// **异步**清理泄漏 session（Round 30）：从 leaked_sessions 取出所有
    /// session_id，调用 `close_session` 强制清理并从池中移除。
    ///
    /// 由 `cleanup_expired_sessions` Phase 0 调用——优先于 idle/lifetime 过期清理。
    /// 返回值：**成功清理数**（NotFound 不计数、视为无需重试；close 失败
    /// 重标记的同样不计入），供上层日志如实汇报。
    pub(crate) async fn cleanup_leaked_sessions(&self) -> usize {
        let leaked_ids: Vec<String> = {
            let mut leaked = self
                .leaked_sessions
                .lock()
                .expect("leaked_sessions mutex poisoned");
            leaked.drain().collect::<Vec<String>>()
        };
        let mut cleaned = 0;
        for id in leaked_ids {
            match self.close_session(&id).await {
                Ok(()) => cleaned += 1,
                // 非 NotFound 失败：重新标记，下一 cleanup 周期重试；
                // 否则该 id 永久丢失，回退到 idle timeout 兜底
                Err(e @ DbError::SessionNotFound(_)) => {
                    warn!(
                        target: "db::session",
                        session_id = %id,
                        "cleanup_leaked_sessions: session already gone: {e}"
                    );
                }
                Err(e) => {
                    warn!(
                        target: "db::session",
                        session_id = %id,
                        "cleanup_leaked_sessions: close_session failed: {e}, \
                         re-marked for retry on next cleanup cycle"
                    );
                    self.mark_session_leaked_sync(id);
                }
            }
        }
        cleaned
    }

    async fn acquire_physical_open_lock(
        &self,
        key: Option<String>,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let key = key?;
        let lock = {
            let mut locks = self.physical_open_locks.lock().await;
            locks
                .entry(key)
                .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                .clone()
        };
        Some(lock.lock_owned().await)
    }

    /// Generate unique session ID
    fn generate_session_id(&self, config_id: &str) -> String {
        let next = self.session_counter.fetch_add(1, Ordering::Relaxed) + 1;
        format!("{}:session:{}", config_id, next)
    }

    /// Create a new connection session
    pub(crate) async fn create_session(
        &self,
        config: DbConnectionConfig,
        db_manager: &DbManager,
    ) -> Result<String, DbError> {
        let config_id = config.id.clone();

        // Try to acquire an existing session and switch database if needed
        if let Some(session_id) = self.try_acquire_session(&config).await? {
            return Ok(session_id);
        }

        let plugin = db_manager.get_plugin(&config.database_type)?;
        let lifecycle = plugin.connection_lifecycle(&config);
        // 单文件驱动：串行化物理打开，避免并发 open 同一路径
        let _physical_guard = self
            .acquire_physical_open_lock(lifecycle.physical_open_lock_key.clone())
            .await;

        // 拿到物理锁后再尝试复用（可能已有其他会话建好）
        if let Some(session_id) = self.try_acquire_session(&config).await? {
            return Ok(session_id);
        }

        let session_id = self.generate_session_id(&config_id);

        // Create new connection (slow path: outside any global lock)
        let connection = plugin.create_connection(config.clone()).await?;
        info!(
            "Created new session: {} (database: {:?})",
            session_id, config.database
        );

        // Store session under a brief global write lock
        let mut session =
            ConnectionSession::new(connection, session_id.clone(), lifecycle.close_on_release);
        session.mark_in_use();
        let new_arc = Arc::new(AsyncMutex::new(session));

        let mut sessions = self.sessions.write().await;
        sessions
            .entry(config_id)
            .or_insert_with(Vec::new)
            .push(new_arc);

        Ok(session_id)
    }

    /// Get mutable access to a session's connection.
    ///
    /// Clones the session `Arc` under a read lock, drops the lock, then locks
    /// the per-session mutex. Rejects if the session is not `Active`.
    pub(crate) async fn get_session_connection(
        &self,
        session_id: &str,
    ) -> Result<SessionConnectionGuard, DbError> {
        // Phase 1: locate and clone the Arc under a read lock.
        // We use a non-blocking try_lock to peek at session_id/state without
        // holding the inner mutex across the global lock scope. The lock guard
        // is dropped before the Arc is cloned so the returned Arc is not
        // associated with a held lock.
        let arc = {
            let sessions = self.sessions.read().await;
            let mut found: Option<Arc<AsyncMutex<ConnectionSession>>> = None;
            'outer: for list in sessions.values() {
                for arc in list.iter() {
                    if let Ok(guard) = arc.try_lock() {
                        let matches =
                            guard.session_id == session_id && guard.state == SessionState::Active;
                        drop(guard);
                        if matches {
                            found = Some(Arc::clone(arc));
                            break 'outer;
                        }
                    }
                }
            }
            found.ok_or_else(|| DbError::SessionNotFound(session_id.to_string()))?
        };
        // Phase 2: acquire the inner mutex and confirm state under the lock.
        let guard = arc.lock_owned().await;
        if guard.state != SessionState::Active {
            return Err(DbError::Internal(format!(
                "session not active: {}",
                session_id
            )));
        }
        Ok(SessionConnectionGuard { inner: guard })
    }

    fn db_equals(db1: &DbConnectionConfig, db2: &DbConnectionConfig) -> bool {
        db1.database.is_some() && db1.database == db2.database
    }

    /// Try to acquire an existing idle session with matching database.
    ///
    /// Uses a non-async claim under the global write lock (`try_lock` on each
    /// session's inner mutex). The slow ping runs only after the global lock
    /// has been released. On ping failure, the session is re-removed and
    /// closed outside any lock.
    async fn try_acquire_session(
        &self,
        config: &DbConnectionConfig,
    ) -> Result<Option<String>, DbError> {
        loop {
            // Phase 1: claim idle matching session, or detect busy close_on_release.
            enum ClaimOutcome {
                Idle(Arc<AsyncMutex<ConnectionSession>>, String),
                BusyCloseOnRelease,
                NoneAvailable,
            }

            let claim = {
                let sessions = self.sessions.write().await;
                let mut found: Option<(Arc<AsyncMutex<ConnectionSession>>, String)> = None;
                let mut has_busy_close_on_release = false;

                if let Some(session_list) = sessions.get(&config.id) {
                    for arc in session_list.iter() {
                        let Ok(guard) = arc.try_lock() else {
                            continue;
                        };
                        if guard.state != SessionState::Active {
                            drop(guard);
                            continue;
                        }
                        if !Self::db_equals(guard.connection.config(), config) {
                            drop(guard);
                            continue;
                        }
                        if !guard.in_use {
                            found = Some((Arc::clone(arc), guard.session_id.clone()));
                            drop(guard);
                            break;
                        }
                        if guard.close_on_release {
                            has_busy_close_on_release = true;
                        }
                        drop(guard);
                    }
                }

                if let Some((arc, session_id)) = found {
                    ClaimOutcome::Idle(arc, session_id)
                } else if has_busy_close_on_release {
                    ClaimOutcome::BusyCloseOnRelease
                } else {
                    ClaimOutcome::NoneAvailable
                }
            };

            let (claimed_arc, claimed_session_id) = match claim {
                ClaimOutcome::Idle(arc, session_id) => (arc, session_id),
                ClaimOutcome::BusyCloseOnRelease => {
                    // 单连接文件库：占用中的 close_on_release 会话未释放前，禁止返回 None
                    // 以免 create_session 再开第二条物理连接。
                    sleep(BUSY_CLOSE_ON_RELEASE_RETRY_DELAY).await;
                    continue;
                }
                ClaimOutcome::NoneAvailable => return Ok(None),
            };

            // Phase 2: ping outside any global lock. If it fails, remove and close.
            let ping_ok = {
                let mut guard = claimed_arc.lock().await;
                if guard.state != SessionState::Active {
                    drop(guard);
                    return Ok(None);
                }
                match guard.connection.ping().await {
                    Ok(()) => {
                        guard.mark_in_use();
                        true
                    }
                    Err(error) => {
                        warn!(
                            "Discarding stale session {} before reuse: {}",
                            guard.session_id, error
                        );
                        guard.state = SessionState::Closing;
                        false
                    }
                }
            };

            if ping_ok {
                debug!(
                    "Reusing session: {} (database: {:?})",
                    claimed_session_id, config.database
                );
                return Ok(Some(claimed_session_id));
            }

            {
                let mut sessions = self.sessions.write().await;
                if let Some(list) = sessions.get_mut(&config.id) {
                    list.retain(|s| {
                        s.try_lock()
                            .map(|g| g.session_id != claimed_session_id)
                            .unwrap_or(true)
                    });
                }
            }
            {
                let mut guard = claimed_arc.lock().await;
                guard.close().await;
            }
            return Ok(None);
        }
    }
}

/// Guard that holds the per-session mutex and provides access to its connection.
///
/// Obtained from `ConnectionManager::get_session_connection`. The guard owns
/// the inner `MutexGuard`, so dropping it releases the per-session lock. The
/// global pool lock is never held by this guard.
pub struct SessionConnectionGuard {
    inner: tokio::sync::OwnedMutexGuard<ConnectionSession>,
}

/// 释放策略：业务闭包结束后如何处理 session
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionReleaseAction {
    /// 直接从池中移除并关闭物理连接（dump 类操作结束默认）
    Close,
    /// 归还连接回池（保留 id 供下次复用）
    Release,
    /// 归还连接回池 + 显式清理会话态（事务回滚 / 临时表 / 会话变量），
    /// 仅当业务结果明确成功时才走这条路径（避免脏会话进入复用池）
    ReleaseForReuse,
}

/// Session 防泄漏 guard。
///
/// 业务闭包应通过 `ConnectionManager::with_session_guard` 间接使用本类型：
/// 闭包结束后 `finish` 会被调用并清空 session，guard 正常 drop 时
/// `Option::take` 返回 `None`，`Drop` 兜底逻辑 no-op。
///
/// 但若业务闭包 panic、future 被 drop / cancel、或忘记调 finish，
/// `Drop` 会**通过 tokio runtime Handle spawn 一个 best-effort release 任务**，
/// 把泄漏的 session 按**原始 action** 释放（Close / Release / ReleaseForReuse）
/// 并 error 日志，**不会阻塞 drop 路径**。
///
/// # 取消安全
///
/// `finish(&mut self)` **不先 take** session，而是 **release 成功后才清空**。
/// 这样若 `finish` future 在 `await release` 中途被 cancel：
/// - session 仍然在 Option 中
/// - Drop 兜底能识别并 spawn 重试 release
///
/// 不变量：release 调用成功与清空 session 之间**不得再插入任何 `.await`**，
/// 否则会重新打开取消窗口。当前实现严格遵守。
///
/// # NotFound 视为成功
///
/// `release(id, action)` 内部统一处理：服务端返回 NotFound（session 已释放）
/// 一律映射为 `Ok(())`，避免 transport 层失败但服务端实际已关闭造成的
/// 虚假失败。这要求 finish 与 Drop 共享同一 helper。
///
/// # 不可观测性
///
/// - `Handle::try_current()` 失败（guard 在非 runtime 线程被 drop）时
///   输出含 session_id 的 warn 日志，泄漏由 idle timeout 兜底
/// - `spawn` 返回 Err（runtime shutdown 期）→ warn 日志，不 panic
/// - spawned release 任务内部捕获错误并 warn，不静默丢弃
///
/// # runtime shutdown 残余泄漏
///
/// Detached spawn 在 runtime 关闭时 task 直接被丢弃不执行。best-effort
/// 接受；进程退出时不可避免的 session 泄漏是设计取舍。SessionManager
/// 端已有 60 秒周期 `cleanup_expired_sessions` 兜底回收（不在本次 PR 范围）。
pub struct SessionGuard {
    manager: ConnectionManager,
    /// 释放状态机（Round 32）：单一 enum 替代原 `session: Option<(id, action)>` 与
    /// `last_release_id: Option<String>` 两个字段，非法组合（Pending 与
    /// Released 并存）类型层面不可表达。语义见 [`GuardReleaseState`]。
    state: GuardReleaseState,
}

// 禁止 Clone：两个 guard 各自 Drop 会导致 double release
// 通过不实现 Clone 达到；负 impl `impl !Clone` 是 nightly feature。
#[allow(dead_code)]
const _ASSERT_NOT_CLONE: fn() = || {
    fn assert_not_clone<T: Clone>() {}
    // 编译期断言 SessionGuard: !Clone —— 故意调用时编译失败
};

/// Release 意图：合并"哪个入口"与"是否覆盖"两个独立维度为单一参数，
/// 让非法状态（如 `Finish` + override action、`FinishWith` + 无 action）
/// **编译期不可表达**。
///
/// - `Finish`：使用 `session` 字段内存储的 action（`SessionGuard::finish`）
/// - `FinishWith(action)`：调用方一次性 override（`SessionGuard::finish_with`）
///
/// Err 写回语义（方案 B：override 视为最新意图）详见
/// [`SessionGuard::perform_release`] 处的权威 doc，本 enum 不重复定义。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReleaseIntent {
    /// `finish()`：使用 session 存储的 action
    Finish,
    /// `finish_with(action)`：调用方 override
    FinishWith(SessionReleaseAction),
}

impl ReleaseIntent {
    /// 日志前缀 + 调试用短标签（与 ReleasePath 兼容）
    const fn as_str(self) -> &'static str {
        match self {
            Self::Finish => "finish",
            Self::FinishWith(_) => "finish_with",
        }
    }

    /// 本次生效的 action（override 优先，否则为 stored）
    const fn resolved_action(self, stored: SessionReleaseAction) -> SessionReleaseAction {
        match self {
            Self::Finish => stored,
            Self::FinishWith(action) => action,
        }
    }
}

/// SessionGuard 释放状态机（Round 31-32）：将原 `session: Option<(id, action)>`
/// 与 `last_release_id: Option<String>` 两个独立 Option 隐含的不变量合并为
/// 单一枚举，让非法组合（如 Pending 与 Released 并存）在类型层面不可表达。
///
/// 状态语义：
/// - `Idle`：未持有 session 且从未释放（Drop 提交后的终态）
/// - `Pending { id, action }`：持有待释放的 session（`current_action` /
///   `drop_release_action` 仅在此状态有意义）
/// - `Released { id }`：已成功释放（原 `last_release_id` 语义收拢于此）
///
/// **落地方式**：Round 31 先以"派生只读视图"（`release_state()` 从两个字段
/// 推导）验证设计，Round 32 将字段替换为单一 `state: GuardReleaseState`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GuardReleaseState {
    /// 未持有 session 且从未释放
    Idle,
    /// 持有待释放的 session
    Pending {
        id: String,
        action: SessionReleaseAction,
    },
    /// 已成功释放（记录 last_release_id）
    Released { id: String },
}

impl SessionGuard {
    /// 只读状态视图（Round 32）：直接返回内部状态的引用。
    ///
    /// **Round 31 兼容**：Round 31 阶段本方法从两个字段派生状态；字段替换后
    /// 退化为引用返回，调用方语义不变。
    #[cfg_attr(not(test), allow(dead_code))] // 仅供测试断言，Round 32 后保留
    pub(crate) fn release_state(&self) -> &GuardReleaseState {
        &self.state
    }

    /// 测试用：读取当前 session 持有的 release action（用于验证降级逻辑）
    #[cfg_attr(not(test), allow(dead_code))] // 仅供测试断言
    pub(crate) fn current_action(&self) -> Option<SessionReleaseAction> {
        match &self.state {
            GuardReleaseState::Pending { action, .. } => Some(*action),
            _ => None,
        }
    }

    /// 测试用 + Drop 共用：返回 Drop 路径将使用的 release_action。
    ///
    /// **等价契约**（Round 21 P2-2 钉死）：本函数与 `Drop::drop` 中调用的
    /// 计算逻辑**完全相同**，保证测试读到的值就是 Drop 实际传给 release_session
    /// 的值——若未来 Drop 偏离本函数语义，本测试会自动失败（同时 Drop 也会
    /// 偏离 Finish 路径规范）。
    ///
    /// 用途：
    /// - 测试验证 Drop ≡ Finish 等价性
    /// - 可观测性：在 Drop 触发前读回即将使用的 action（用于上层决策）
    pub(crate) fn drop_release_action(&self) -> Option<SessionReleaseAction> {
        match &self.state {
            GuardReleaseState::Pending { action: stored, .. } => Some(
                Self::compute_writeback_action(ReleaseIntent::Finish, *stored),
            ),
            _ => None,
        }
    }

    /// Err 路径写回策略计算：**纯函数**。给定 `intent` + 原始 `stored_action`，
    /// 返回 Err 后应当写回的降级后 action（被 `perform_release` Err 分支
    /// 直接 in-place 写入调用，Round 23 起不再依赖 `write_back_session_slot`）。
    ///
    /// **提取动机**（Round 18 接线测试）：
    /// - `perform_release` Err 分支的写回值计算此前分散在两处（warn 日志 +
    ///   `write_back_session_slot` 内部），有重复且不易测试
    /// - 抽出本纯函数后，12 种 intent × stored 组合可表驱动穷举测试钉死
    ///   "override 视为最新意图"（方案 B）的全部边界
    ///
    /// **方案 B 语义**（详见 `perform_release` doc）：override 优先，再降级。
    ///
    /// # 输出域不变量（Round 20 P2-A 文档化 + Round 21 P2-1 定式收紧）
    ///
    /// **`ReleaseForReuse` 永久塌缩为 `Close`**——本函数的输出域 ⊆ {Close, Release}，
    /// 永远不会输出 `ReleaseForReuse`。**这是有意的安全策略，不是 bug**：
    ///
    /// **统一原则**：本函数是降级/回写路径，**无法提供"连接干净"的正面证明**，
    /// 而 `ReleaseForReuse` 的兑现恰恰需要正面证明（业务成功 + 连接状态可信 +
    /// 池侧卫生流程），因此**一律不兑现**——同时覆盖：
    /// - 失败重试（连接状态已不可信：未决事务 / 临时表 / SESSION 变量 / verify 失败）
    /// - 隐式 Drop（作用域退出时业务可能未跑完，状态未确认）
    ///
    /// **权衡**：宁可错杀（多付一次建连成本），不可放过（脏连接进池污染后续使用者）。
    ///
    /// **塌缩目标是 Close 而非 Release**：
    /// - `Release` 仍允许连接进池（仅靠池侧卫生流程兜底）
    /// - `Close` 强制断连，从源头杜绝污染——降级路径无调用方背书、无卫生流程，
    ///   必须选最严格策略
    ///
    /// 因此：无论 stored 是 RfR 还是 override=RfR，经过 downgrade 都会塌缩为 Close；
    /// `FinishWith(ReleaseForReuse)` 行与 `FinishWith(Close)` 行**完全等价**——
    /// 调用方显式请求 reuse，失败后回写时一律给 Close（不允许兑现复用标记）。
    pub(crate) fn compute_writeback_action(
        intent: ReleaseIntent,
        stored_action: SessionReleaseAction,
    ) -> SessionReleaseAction {
        let resolved = intent.resolved_action(stored_action);
        Self::downgrade_action_on_failure(resolved)
    }

    /// Slot 写入 helper：**测试专用 + 未来调用方保留**。
    ///
    /// **Round 23 起**：perform_release 不再使用本函数——改用 in-place mutation
    /// (`*current_action = downgraded`) 保留 cancel-safe 语义。本 helper 现仅供：
    /// - 测试（`write_back_session_slot_semantics` / `_rejects_double_write_in_debug`）
    /// - 未来需要"清空后重新写入"的调用方
    ///
    /// **语义**：仅做 slot 写入，不做降级。降级由调用方通过
    /// [`compute_writeback_action`](Self::compute_writeback_action) 完成
    /// 后传入本函数。
    ///
    /// **不变量**：调用前状态不得为 `Pending`（即未持有待释放 session）；
    /// 函数后状态为 `Pending { id, action }`。**双层保护**：debug_assert 在
    /// dev/test 立即失败；error! 在 release 构建下生产可观测——避免静默覆盖
    /// 已存在的另一会话记录（资源泄漏风险）。
    ///
    /// **可测试**：纯函数（无 IO）。
    #[allow(dead_code)] // perform_release 不再使用，保留供测试 + 未来调用方
    pub(crate) fn write_back_session_slot(
        state: &mut GuardReleaseState,
        id: String,
        action: SessionReleaseAction,
    ) {
        if matches!(state, GuardReleaseState::Pending { .. }) {
            error!(
                target: "db::session",
                current = ?state,
                new_id = %id,
                "write_back_session_slot: 状态非 Idle/Released，写回将覆盖既有条目（契约违约）"
            );
            debug_assert!(
                false,
                "write_back_session_slot: slot must be None before write-back"
            );
        }
        *state = GuardReleaseState::Pending { id, action };
    }
}

impl SessionGuard {
    pub fn new(
        manager: ConnectionManager,
        session_id: String,
        action: SessionReleaseAction,
    ) -> Self {
        Self {
            manager,
            state: GuardReleaseState::Pending {
                id: session_id,
                action,
            },
        }
    }

    /// `finish` 失败时计算降级 action：**保守策略**。
    ///
    /// 失败语义：服务端返回非 NotFound 错误（如 verify 失败、连接断等），
    /// 调用方对 session 真实状态无信心：
    /// - `ReleaseForReuse` 失败 → 降级为 `Close`，**禁止脏会话复用进池**
    ///   （防止下次使用者拿到带未决事务/临时表/SESSION 变量的脏连接）
    /// - `Close` / `Release` 失败 → 不变（已经是最保守策略；改变会引入
    ///   无端的 close_on_release 行为差异）
    ///
    /// 提取为命名函数以便单测验证决策表（见 `downgrade_action_mapping_is_correct`）。
    pub(crate) fn downgrade_action_on_failure(
        action: SessionReleaseAction,
    ) -> SessionReleaseAction {
        match action {
            SessionReleaseAction::ReleaseForReuse => SessionReleaseAction::Close,
            other => other,
        }
    }

    /// 覆盖 release action。
    ///
    /// 用途：业务闭包完成后，根据业务结果**事后决策**释放策略：
    /// - 业务成功 → ReleaseForReuse（乐观，允许复用）
    /// - 业务失败 → Close（保守，禁止脏复用）
    ///
    /// 若 guard 已被 finish 清空或 Drop 已触发（状态非 Pending），
    /// 该方法为 no-op。
    pub fn set_action(&mut self, action: SessionReleaseAction) {
        if let GuardReleaseState::Pending { action: act, .. } = &mut self.state {
            *act = action;
        }
    }

    /// 业务完成后显式结束 guard；action 由调用方根据业务结果决定。
    ///
    /// **API 设计**：消除 `set_action + finish` 两步可变状态，决策与释放
    /// 合一。`finish_with` 与 `finish` 互斥——后者使用 guard 创建时的初始
    /// action（保留向后兼容，主要用于 Drop 路径）。
    ///
    /// **取消安全**：与 `finish` 相同——不先 take，仅 release 成功后清空。
    /// cancel 中途 Drop 兜底使用降级 action 重试。
    ///
    /// **失败保守降级**：release 返回 Err 时 action 由
    /// `downgrade_action_on_failure` 降级后保留在 Pending 状态，
    /// Drop 兜底继续处理。
    ///
    /// **幂等性**：第二次调用为 no-op（状态已转移为 Released）。
    /// 这种 no-op 是**显式可观测**的（debug 日志记录 caller 位置 +
    /// requested_action），便于排查"双重 release"类 bug，包括
    /// Close-after-Reuse 冲突检测（首次 Reuse 已成功 → 二次 Close 应被
    /// 记录为 warn）。
    ///
    /// **注**：`#[track_caller]` 在 `async fn` 上不会传入 caller 位置
    /// （rust-lang/rust#87441）。这里用 sync-wrapper + `impl Future` 模式
    /// 在同步序言内固化 caller 位置，使 async body 内可读到真实调用位置。
    #[track_caller]
    pub fn finish_with(
        &mut self,
        action: SessionReleaseAction,
    ) -> impl std::future::Future<Output = ()> + '_ {
        let caller = std::panic::Location::caller();
        async move {
            // 非 Pending 路径由调用方处理协议违规检测；
            // 这里直接 hard no-op。
            if !matches!(self.state, GuardReleaseState::Pending { .. }) {
                Self::handle_double_finish_with(action, caller, &self.state);
                return;
            }
            Self::perform_release(
                &self.manager,
                &mut self.state,
                ReleaseIntent::FinishWith(action),
            )
            .await;
        }
    }

    /// 根据业务结果计算 release action 的单点决策函数。
    ///
    /// 收敛于一处：业务成功 → `ReleaseForReuse`（允许复用）；
    /// 业务失败 → `Close`（保守关闭，防止脏复用）。
    /// 调用点统一调用 `guard.finish_with(action_for(&result)).await`。
    #[inline]
    pub fn action_for<T, E>(result: &Result<T, E>) -> SessionReleaseAction {
        if result.is_ok() {
            SessionReleaseAction::ReleaseForReuse
        } else {
            SessionReleaseAction::Close
        }
    }

    /// 释放 session；重复调用是 no-op（幂等）。
    ///
    /// **取消安全**：仅 release 成功后清空 session；cancel 时 session
    /// 保留，Drop 兜底能重试。
    ///
    /// **失败保守降级**：release 返回 Err 时，**如果原 action 是 `ReleaseForReuse`**，
    /// 自动降级为 `Close` —— 状态未知的会话不应被复用进池（避免下次使用者
    /// 拿到有未决事务/临时表/SESSION 变量的脏连接）。`Close`/`Release`
    /// 失败时 action 不变（已经是最保守策略）。
    ///
    /// **注**：`#[track_caller]` 在 `async fn` 上不会传播（rust#87441）。
    /// 这里 `finish` 是 sync-wrapper 模式不可行的（async 复杂度更高），但
    /// `finish` 主要给 Drop 路径 + 旧测试用，**生产路径请用 `finish_with`**——
    /// `finish_with` 才有完整的 sync-wrapper + caller 传播 + last_release_id
    /// 协议违规检测。
    pub async fn finish(&mut self) {
        // 非 Pending 路径：与 finish_with 不同，**静默** no-op
        // （保留向后兼容，主要给 Drop 路径 + 旧测试用）
        if !matches!(self.state, GuardReleaseState::Pending { .. }) {
            debug!(
                "SessionGuard::finish on already-finished guard — no-op (state={:?})",
                self.state
            );
            return;
        }
        // Finish intent 表示使用 state 内存储的 action（区别于 finish_with 的 override）
        Self::perform_release(&self.manager, &mut self.state, ReleaseIntent::Finish).await;
    }

    /// 共享 release 路径：读 Pending 快照 → `release_session` → 处理结果。
    /// 由 `finish_with` 与 `finish` 调用，消除两处重复实现。
    ///
    /// # 契约（Round 32 起基于 [`GuardReleaseState`]）
    ///
    /// - **Ok 路径**：`Pending → Released { id }`（action 语义上"清空 session +
    ///   保存 last_release_id"合并为单次状态转移，类型层面保证互斥）
    /// - **Err 路径**：**保留** `Pending`，把本次生效的 action 降级后写回
    ///   （不是原始 stored，是 override 或 stored 的解析值）——让 Drop 兜底 /
    ///   重试可以拿到更新后的 action
    /// - 调用方必须在调用前确保状态为 `Pending`（否则由调用方处理协议违规）
    ///
    /// # 不变量
    ///
    /// - release 调用成功与状态转移（Pending → Released）之间不得再插入任何 `.await`
    /// - Err 路径写回降级 action 是 Drop 兜底能 retry 的关键，不能漏
    ///
    /// # Err 写回语义（方案 B：override 视为最新意图）—— 权威定义
    ///
    /// 失败的 override 会成为该 session 的持久 action。即：
    /// `stored=Release`、`finish_with(Close)` 失败 → 写回 `(id, Close)`，
    /// Drop 兜底将用 Close 重试而非原始 Release。
    ///
    /// **钉死依据**（避免后续重新翻案为方案 A）：
    /// - 这是 Round 15 重构前原有行为的延续（finish_with Err 分支对 override
    ///   降级），非语义漂移
    /// - **否决方案 A（失败回退 stored）**：Drop 兜底将执行一个调用方刚明确
    ///   否决的动作（override=Close 失败却回退到 Release，可能把处于失败/未知
    ///   状态的资源按旧意图归还复用），违反"调用方最新意图优先"原则
    /// - 降级阶梯（ReleaseForReuse→Close→Close/Release→Release）保证重试逐级
    ///   减弱，不会原地打转
    ///
    /// # 接线契约（Round 18 P1-1 钉死）
    ///
    /// Err 分支的写回值由 [`compute_writeback_action`](Self::compute_writeback_action)
    /// 单一计算点产出，禁止在分支内重复 `downgrade_action_on_failure` 调用，
    /// 否则日志与 slot 写回可能分叉。
    ///
    /// **Err 路径覆盖说明**（Round 19 P2-3）：
    /// - 计算接线（`compute → writeback_value`）：12 组合矩阵 + 字面量规格测试
    /// - slot 接线（`writeback_value → slot`）：`write_back_session_slot_semantics`
    /// - **真实调用链**（`perform_release → compute → writeback → slot`）：因
    ///   `release_session` NotFound→Ok 转换，Err 路径在生产中**几乎不可达**，
    ///   未注入 mock 也未做失败注入测试——Err 分支靠**纯函数单测 + 源代码审计**
    ///   保证。若未来需要端到端 Err 测试，建议引入 `#[cfg(test)]` release_fn
    ///   seam（注入 mock 失败）。
    async fn perform_release(
        manager: &ConnectionManager,
        state: &mut GuardReleaseState,
        intent: ReleaseIntent,
    ) {
        // **Cancel safety 关键**（Round 23 P3-5）：不在 await 前转移状态——
        // 只读出 id+stored 的副本，若 future 在 await 点被取消，本地副本丢弃
        // 但 self.state 仍为 Pending，Drop 兜底仍可基于原 stored_action 重试。
        // 之前的 take-then-await 模式存在取消窗口：take 后 Drop no-op，
        // session 永久泄漏（直到 idle timeout 服务端清理）。
        let GuardReleaseState::Pending {
            id,
            action: stored_action,
        } = state
        else {
            // 调用方漏检契约违约：debug_assert 让 dev/test 立即失败。
            // release 路径仍输出 warn（生产可观测）：assert 在 release 构建下
            // 被静默跳过，无 warn 的话契约违约将无任何痕迹。
            warn!(
                target: "db::session",
                intent = ?intent,
                "perform_release 契约违约：调用方应在非 Pending 路径前置处理 \
                 (release 构建下 debug_assert 被跳过，必须依赖此 warn 排查)"
            );
            debug_assert!(
                false,
                "perform_release 契约违约：调用方应在非 Pending 路径前置处理（{intent:?}）"
            );
            return;
        };
        let id = id.clone();
        let stored_action = *stored_action;
        let action = intent.resolved_action(stored_action);
        match release_session(manager, &id, action).await {
            Ok(()) => {
                // **取消安全 Ok 路径**：await 已完成才转移状态，无取消窗口
                // 单次转移合并原"take session + 保存 last_release_id"两步
                *state = GuardReleaseState::Released { id };
            }
            Err(e) => {
                // **取消安全 Err 路径**：state 仍为 Pending（未转移），更新 action
                // 即可。Drop 兜底即便在 await 取消后仍可读到最新 downgraded action。
                let downgraded = Self::compute_writeback_action(intent, stored_action);
                warn!(
                    "{}: failed to release session {}: {}, \
                     action {:?} -> downgraded to {:?}",
                    intent.as_str(),
                    id,
                    e,
                    action,
                    downgraded,
                );
                // Round 32：Pending 状态由类型保证存在，原"session 意外为 None"
                // 防御分支随字段替换消失
                if let GuardReleaseState::Pending {
                    action: current_action,
                    ..
                } = state
                {
                    *current_action = downgraded;
                }
            }
        }
    }

    /// 处理 finish_with 二次调用 / 不可达分支（**hard no-op + error 日志 + debug_assert**）。
    ///
    /// **公共错误处理**：单一来源避免 `finish_with` 内部错误日志分散。
    fn handle_double_finish_with(
        action: SessionReleaseAction,
        caller: &std::panic::Location<'static>,
        state: &GuardReleaseState,
    ) {
        match state {
            GuardReleaseState::Released { id } => {
                error!(
                    target: "db::session",
                    session_id = %id,
                    requested_action = ?action,
                    caller = ?caller,
                    "finish_with called after successful release — second call is hard no-op, \
                     requested action NOT applied"
                );
                debug_assert!(
                    false,
                    "finish_with called twice (session_id={id}, caller={caller:?})"
                );
            }
            other => {
                error!(
                    target: "db::session",
                    current_state = ?other,
                    caller = ?caller,
                    requested_action = ?action,
                    "finish_with on guard with no session and no release record — invariant violated"
                );
                debug_assert!(
                    false,
                    "finish_with on non-Pending/non-Released guard — should be unreachable \
                     (state={other:?}, caller={caller:?})"
                );
            }
        }
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        // **Panic guard**（Round 29 P3-4 修复）：
        // Drop 可能在 panic 展栈期间执行（future cancel / 业务 panic），
        // 用 std::panic::catch_unwind 包住——避免 Drop 内部意外 panic 升级为 abort。
        // 捕获到 panic 后只记 error（best-effort 观测），不再传播。
        //
        // **为何不调 AssertUnwindSafe**：本函数内仅有：
        // - 同步字段访问（self.state 转移 / drop_release_action / self.manager.clone）
        // - tracing warn 宏（无条件）
        // - tokio Handle 捕获
        // - handle.spawn（异步，不在 catch_unwind 范围内）
        // 全是 unwind-safe 操作，无需 AssertUnwindSafe 包装。
        let drop_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.drop_inner();
        }));
        if let Err(payload) = drop_result {
            // Drop 内部 panic（不期望发生但保险起见捕获）
            // payload 通常是 &str / String，无法安全 downcast 但可显示 debug
            tracing::error!(
                target: "db::session",
                payload = ?payload,
                "SessionGuard::drop panicked during best-effort release — \
                 session will leak until idle timeout"
            );
        }
    }
}

impl SessionGuard {
    /// Drop 的实际逻辑（Round 29 拆分）：catch_unwind 包住本函数。
    fn drop_inner(&mut self) {
        // 仅在 finish 未被调用 / 未成功完成时（panic / future drop / cancel / finish Err）兜底
        // 先快照 release_action（borrow checker 要求），再取出 id 并置 Idle（等价原 take）
        let Some(release_action) = self.drop_release_action() else {
            return;
        };
        let GuardReleaseState::Pending { id, .. } = &self.state else {
            // 极端：drop_release_action 返回 Some 但状态非 Pending——
            // 不应发生（两者都读 self.state），但保守防御
            return;
        };
        let id = id.clone();
        // 等价原 `self.session.take()`：置 Idle 保证 Drop 一次性（no double release）
        self.state = GuardReleaseState::Idle;
        // 统一入口（Round 20 P3-A + Round 21 P2-2 防语义分叉）：
        // Drop 没有 caller intent，按契约等价于 `ReleaseIntent::Finish`。
        // 通过 `drop_release_action` 访问器计算——本函数同时给测试使用，
        // 保证 Drop 实际传给 release_session 的值与测试读到的值**完全一致**。
        // 若未来 Finish 语义演化（如增加日志、调整格），Drop 与测试同步。
        //
        // **release 模式双重写行为**（Round 21 P3-1 文档化）：
        // `write_back_session_slot` 在 release 构建下若 slot 已 Some，
        // 仅记 error! 后**覆盖**旧值（不保留旧 id/action）——可能造成另一
        // 会话记录丢失。但 Drop 路径下我们先快照再 take，不存在 slot 非空
        // 场景，此处不受影响。
        //
        // **双重 panic 安全**（Round 27 P3-4 文档化）：
        // Drop 在 panic 展栈期间也可能执行（future cancel / 业务 panic），
        // 此时若 Drop 内部再 panic → 双重 panic → abort。
        // 本函数路径**不调任何 debug_assert!**（drop_release_action 链路全
        // 是纯函数 + 同步操作，无 panic 源）；release 构建下仅记 warn/error，
        // 行为降级但不会 panic。**未来若有人加 debug_assert 到 downgrade 或
        // compute_writeback_action，需特别小心**——会触发此双重 panic 风险。
        //
        // **Panic guard**（Round 29）：上层 `Drop::drop` 用 catch_unwind 包住本函数。
        warn!(
            target: "db::session",
            session_id = %id,
            release_action = ?release_action,
            "SessionGuard dropped without finish() — spawning best-effort release"
        );
        let manager = self.manager.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                // spawn 返回 JoinHandle 不返回 Result；drop JoinHandle 让
                // task 继续运行到完成。runtime shutdown 期 task 可能被丢弃，
                // 但 best-effort 接受 —— 服务端 idle timeout 是最终兜底
                // （见类型 rustdoc 注释）
                handle.spawn(async move {
                    if let Err(e) = release_session(&manager, &id, release_action).await {
                        warn!(
                            target: "db::session",
                            session_id = %id,
                            "Best-effort release in Drop failed: {e}"
                        );
                    }
                });
            }
            Err(_) => {
                // 不在 tokio runtime 内（如同步析构）：泄漏不可避免，
                // 但 Round 30 改进：把 session_id 推入 manager 的 leaked_sessions
                // 集合——下一次 cleanup 周期优先清理，避免 idle timeout（默认 5min）
                // 长窗口泄漏。mark_session_leaked_sync 是 std::sync::Mutex 同步 API，
                // 不依赖 tokio runtime，可在 Drop 同步上下文调用。
                self.manager.mark_session_leaked_sync(id.clone());
                warn!(
                    target: "db::session",
                    session_id = %id,
                    leaked_session_count = self.manager.leaked_session_count(),
                    "SessionGuard dropped outside tokio runtime — \
                     session marked as leaked, will be cleaned up on next cleanup cycle"
                );
            }
        }
    }
}

// 测试 mock 存储（Round 26）：允许测试通过 `set_test_release_result` 注入
// 下一次 `release_session` 调用的返回值（一次性的）。mock 注入生产构建下
// 编译期擦除——零运行开销。
//
// **设计选择**：
// - 一次性（take 而非持久）：避免测试间相互污染——每次 mock 调用都需重设
// - thread-local：tokio 多线程 runtime 下，每个测试线程独立持有 mock
// - 仅 cfg(test)：生产代码路径不受任何影响
#[cfg(test)]
thread_local! {
    static TEST_RELEASE_RESULT: std::cell::RefCell<Option<Result<(), crate::connection::DbError>>> =
        const { std::cell::RefCell::new(None) };
}

/// 测试 helper：注入 `release_session` 下一次调用的返回值。
/// **一次性**——take 后需重新调用才能再次注入。
#[cfg(test)]
pub(crate) fn set_test_release_result(result: Result<(), crate::connection::DbError>) {
    TEST_RELEASE_RESULT.with(|c| *c.borrow_mut() = Some(result));
}

/// 测试 helper：取出当前注入的 release result（若有）。
/// 返回 Some(_) 表示当前调用应返回该值；None 表示无注入、走真实实现。
#[cfg(test)]
fn take_test_release_result() -> Option<Result<(), crate::connection::DbError>> {
    TEST_RELEASE_RESULT.with(|c| c.borrow_mut().take())
}

/// 共享的 release 路径：finish 与 Drop 都通过此 helper 执行实际释放。
///
/// 把 NotFound 视为 Ok(())：服务端说 session 不存在 = 已被释放，
/// 调用的目标（释放该 session）已经达成。transport 层失败但服务端实际
/// 已关闭的场景下，调用方不应收到虚假失败。
///
/// **NotFound 匹配精度**：仅匹配变体级 `DbError::Internal` 且 message
/// 严格以 `"session not found: "` 开头（close_session / release_session 内部
/// 的固定格式 `format!("session not found: {session_id}")`）。其他错误必须
/// 传播，否则网络/协议错误会被静默吞掉、造成 session 泄漏且无可观测告警。
///
/// **测试 seam**（Round 26）：`#[cfg(test)]` 下允许通过 thread-local mock 注入
/// 自定义 release 行为——用于端到端测试 Err 路径（mock 返回非 NotFound 错误）。
/// 生产构建下 mock 路径被编译期擦除，零运行开销。
async fn release_session(
    manager: &ConnectionManager,
    session_id: &str,
    action: SessionReleaseAction,
) -> Result<(), crate::connection::DbError> {
    // 测试 mock 拦截（编译期擦除）
    #[cfg(test)]
    {
        if let Some(result) = take_test_release_result() {
            return result;
        }
    }

    let result = match action {
        SessionReleaseAction::Close => manager.close_session(session_id).await,
        SessionReleaseAction::Release => manager.release_session(session_id).await,
        SessionReleaseAction::ReleaseForReuse => {
            manager.release_session_for_reuse(session_id).await
        }
    };
    match result {
        Ok(()) => Ok(()),
        Err(e) if is_session_not_found(&e) => {
            // session 已不在池中（其他路径已释放）→ 视为成功
            // debug 日志：与正常路径可区分，便于排查误吞
            tracing::debug!(
                target: "db::session",
                session_id = %session_id,
                "release_session: session not found, treated as success"
            );
            Ok(())
        }
        Err(e) => Err(e),
    }
}

impl SessionConnectionGuard {
    /// Get mutable reference to the connection and update last active time.
    ///
    /// Returns `None` if the underlying session has been concurrently marked
    /// `Closed`. Callers should treat this as a session-loss error and let
    /// the outer release/close path clean up.
    pub fn connection(&mut self) -> Option<&mut (dyn DbConnection + Send + Sync)> {
        if self.inner.state == SessionState::Closed {
            return None;
        }
        self.inner.mark_in_use();
        Some(&mut *self.inner.connection)
    }
}

impl ConnectionManager {
    /// Get session config
    pub async fn get_session_config(&self, session_id: &str) -> Option<DbConnectionConfig> {
        // Phase 1: find Arc under read lock.
        let arc = {
            let sessions = self.sessions.read().await;
            sessions.values().find_map(|list| {
                list.iter()
                    .find(|s| {
                        s.try_lock()
                            .map(|g| g.session_id == session_id)
                            .unwrap_or(false)
                    })
                    .cloned()
            })
        }?;
        // Phase 2: read config under inner lock.
        let guard = arc.lock().await;
        Some(guard.connection.config().clone())
    }

    /// Get connection statistics
    pub async fn stats(&self) -> ConnectionStats {
        let sessions = self.sessions.read().await;
        let mut total = 0;
        let mut in_use_count = 0;

        for session_list in sessions.values() {
            for arc in session_list.iter() {
                total += 1;
                if let Ok(guard) = arc.try_lock() {
                    if guard.in_use {
                        in_use_count += 1;
                    }
                }
            }
        }

        ConnectionStats {
            total_sessions: total,
            active_sessions: in_use_count,
            configs_with_sessions: sessions.len(),
        }
    }

    /// List all sessions for a config
    pub async fn list_sessions(&self, config_id: &str) -> Vec<SessionInfo> {
        let sessions = self.sessions.read().await;
        let Some(list) = sessions.get(config_id) else {
            return Vec::new();
        };
        list.iter()
            .map(|s| {
                if let Ok(g) = s.try_lock() {
                    SessionInfo {
                        session_id: g.session_id.clone(),
                        database: g.connection.config().database.clone(),
                        in_use: g.in_use,
                        idle_time: g.last_active.elapsed(),
                        lifetime: g.created_at.elapsed(),
                    }
                } else {
                    SessionInfo {
                        session_id: String::new(),
                        database: None,
                        in_use: true,
                        idle_time: Duration::ZERO,
                        lifetime: Duration::ZERO,
                    }
                }
            })
            .collect()
    }
}

impl Default for ConnectionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for ConnectionManager {
    fn clone(&self) -> Self {
        Self {
            sessions: Arc::clone(&self.sessions),
            physical_open_locks: Arc::clone(&self.physical_open_locks),
            idle_timeout: self.idle_timeout,
            max_lifetime: self.max_lifetime,
            session_counter: Arc::clone(&self.session_counter),
            verify_failure_count: Arc::clone(&self.verify_failure_count),
            leaked_sessions: Arc::clone(&self.leaked_sessions),
        }
    }
}

/// Connection statistics
#[derive(Debug, Clone)]
pub struct ConnectionStats {
    pub total_sessions: usize,
    pub active_sessions: usize,
    pub configs_with_sessions: usize,
}

/// Session information
#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub session_id: String,
    pub database: Option<String>,
    pub in_use: bool,
    pub idle_time: Duration,
    pub lifetime: Duration,
}

/// Connection pool compatibility layer
#[derive(Clone)]
pub struct ConnectionPool {
    db_manager: DbManager,
}

impl ConnectionPool {
    pub fn new(db_manager: DbManager) -> Self {
        Self { db_manager }
    }

    pub async fn get_connection(
        &self,
        config: DbConnectionConfig,
        _db_manager: &DbManager,
    ) -> anyhow::Result<Arc<RwLock<Box<dyn DbConnection + Send + Sync>>>> {
        let plugin = self.db_manager.get_plugin(&config.database_type)?;
        let connection = plugin.create_connection(config).await?;
        Ok(Arc::new(RwLock::new(connection)))
    }
}

/// Global database state - stores DbManager and ConnectionManager
///
/// 所有字段均已 Arc 包装，`Clone` 仅增加引用计数，不会复制底层数据。
#[derive(Clone)]
pub struct GlobalDbState {
    pub db_manager: DbManager,
    pub connection_manager: ConnectionManager,
    pub connection_pool: ConnectionPool,
    /// connection_id -> config mapping
    connections: Arc<DashMap<String, DbConnectionConfig>>,
}

/// 判断一次执行结果里是否可能发生了写操作。
///
/// 只有查询（`SqlResult::Query`）不会影响表的行数；
/// 出现 `Exec`（INSERT/UPDATE/DELETE/DDL 等）或 `Error`（语句可能已部分生效）
/// 时都按"可能写入了"处理，宁可多清一次缓存，也不要展示过期行数。
fn results_may_have_written(results: &[SqlResult]) -> bool {
    results
        .iter()
        .any(|result| !matches!(result, SqlResult::Query(_)))
}

impl GlobalDbState {
    pub fn new() -> Self {
        let manager = ConnectionManager::new();
        let db_manager = DbManager::new();

        Self {
            db_manager: db_manager.clone(),
            connection_manager: manager,
            connection_pool: ConnectionPool::new(db_manager),
            connections: Arc::new(DashMap::new()),
        }
    }

    /// Start the cleanup task (should be called after Tokio runtime is available)
    pub fn start_cleanup_task<C>(&self, cx: &mut C)
    where
        C: AppContext,
    {
        let manager = Arc::new(self.connection_manager.clone());
        // 使用 .detach() 保持任务运行，避免 Task 被 drop 时立即 abort
        Tokio::spawn(cx, async move {
            let mut interval = tokio::time::interval(Duration::from_secs(60));
            loop {
                interval.tick().await;
                manager.cleanup_expired_sessions().await;
            }
        })
        .detach();
    }

    /// Internal method for get_config
    pub fn get_config(&self, connection_id: &str) -> Option<DbConnectionConfig> {
        let config_ref = self.connections.get(connection_id);
        if let Some(config) = config_ref {
            return Some(config.value().clone());
        }
        None
    }

    pub fn get_plugin(
        &self,
        database_type: &DatabaseType,
    ) -> Result<Arc<dyn DatabasePlugin>, DbError> {
        self.db_manager.get_plugin(database_type)
    }

    fn wrapper_result(result: Vec<SqlResult>) -> anyhow::Result<SqlResult> {
        match result.into_iter().next() {
            Some(re) => Ok(re),
            None => Err(anyhow::anyhow!("No result returned")),
        }
    }

    pub async fn drop_database(
        &self,
        cx: &mut AsyncApp,
        config_id: String,
        database_name: String,
    ) -> anyhow::Result<SqlResult> {
        let config = self
            .get_config(&config_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", config_id))?;
        let plugin = self.get_plugin(&config.database_type)?;
        let sql = plugin.drop_database(&database_name);

        let result = self.execute_with_session(cx, config, sql, None).await?;

        Self::wrapper_result(result)
    }

    /// Drop table
    pub async fn drop_table(
        &self,
        cx: &mut AsyncApp,
        config_id: String,
        database: String,
        schema: Option<String>,
        table_name: String,
    ) -> anyhow::Result<SqlResult> {
        let mut config = self
            .get_config(&config_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", config_id))?;
        let plugin = self.get_plugin(&config.database_type)?;
        let sql = plugin.drop_table(&database, schema.as_deref(), &table_name);

        config.database = Some(database);

        // Pass schema to switch before executing
        let result = self
            .execute_with_session_internal(cx, config, sql, None, schema)
            .await?;

        Self::wrapper_result(result)
    }

    /// Truncate table
    pub async fn truncate_table(
        &self,
        cx: &mut AsyncApp,
        config_id: String,
        database: String,
        table_name: String,
    ) -> anyhow::Result<SqlResult> {
        self.truncate_table_with_schema(cx, config_id, database, None, table_name)
            .await
    }

    /// Truncate table with an optional schema.
    pub async fn truncate_table_with_schema(
        &self,
        cx: &mut AsyncApp,
        config_id: String,
        database: String,
        schema: Option<String>,
        table_name: String,
    ) -> anyhow::Result<SqlResult> {
        let mut config = self
            .get_config(&config_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", config_id))?;
        let plugin = self.get_plugin(&config.database_type)?;
        let sql = plugin.truncate_table_with_schema(&database, schema.as_deref(), &table_name);

        config.database = Some(database);

        let result = self
            .execute_with_session_internal(cx, config, sql, None, schema)
            .await?;

        Self::wrapper_result(result)
    }

    /// Rename table
    pub async fn rename_table(
        &self,
        cx: &mut AsyncApp,
        config_id: String,
        database: String,
        old_name: String,
        new_name: String,
    ) -> anyhow::Result<SqlResult> {
        let config = self
            .get_config(&config_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", config_id))?;
        let plugin = self.get_plugin(&config.database_type)?;
        let sql = plugin.rename_table(&database, &old_name, &new_name);

        let result = self.execute_with_session(cx, config, sql, None).await?;

        Self::wrapper_result(result)
    }

    /// Drop view
    pub async fn drop_view(
        &self,
        cx: &mut AsyncApp,
        config_id: String,
        database: String,
        view_name: String,
    ) -> anyhow::Result<SqlResult> {
        let config = self
            .get_config(&config_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", config_id))?;
        let plugin = self.get_plugin(&config.database_type)?;
        let sql = plugin.drop_view(&database, &view_name);

        let result = self.execute_with_session(cx, config, sql, None).await?;

        Self::wrapper_result(result)
    }

    /// Register a connection configuration
    pub fn register_connection(&mut self, config: DbConnectionConfig) {
        self.connections.insert(config.id.clone(), config);
    }

    pub async fn update_connection(
        &mut self,
        cx: &mut AsyncApp,
        config: DbConnectionConfig,
    ) -> anyhow::Result<()> {
        self.unregister_connection(cx, config.id.clone()).await?;
        self.register_connection(config);
        Ok(())
    }

    /// Unregister a connection configuration
    pub async fn unregister_connection(
        &mut self,
        cx: &mut AsyncApp,
        connection_id: String,
    ) -> anyhow::Result<()> {
        self.connections.remove(&connection_id);
        let clone_self = self.clone();
        // Remove from registry
        Tokio::spawn_result(cx, async move {
            // Close all sessions for this connection
            clone_self
                .connection_manager
                .remove_all_sessions(&connection_id)
                .await;
            Ok(())
        })
        .await
    }

    /// Create a new session for executing queries
    pub async fn create_session(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: Option<String>,
    ) -> anyhow::Result<String> {
        let clone_self = self.clone();
        let mut config = self
            .get_config(&connection_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", connection_id))?;

        // Override database if specified
        if let Some(db) = database {
            config.database = Some(db);
        }
        Tokio::spawn_result(cx, async move {
            clone_self
                .connection_manager
                .create_session(config, &clone_self.db_manager)
                .await
                .map_err(|e| anyhow::anyhow!("{}", e))
        })
        .await
    }

    /// Execute SQL  (simplified - creates session per execution)
    pub async fn execute_single(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        script: String,
        database: Option<String>,
        opts: Option<ExecOptions>,
    ) -> anyhow::Result<SqlResult> {
        let result = self
            .execute_script(cx, connection_id, script, database, None, opts)
            .await?;
        Self::wrapper_result(result)
    }

    /// Execute SQL script (simplified - creates session per execution)
    pub async fn execute_script(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        script: String,
        database: Option<String>,
        schema: Option<String>,
        opts: Option<ExecOptions>,
    ) -> anyhow::Result<Vec<SqlResult>> {
        //  Get config
        let mut config = self
            .get_config(&connection_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", connection_id))?;

        // Schema to switch before executing
        let schema_to_switch = schema;

        if let Some(db) = database {
            config.database = Some(db);
        }

        self.execute_with_session_internal(cx, config, script, opts, schema_to_switch)
            .await
    }

    /// Execute script with existing session (for transaction scenarios)
    pub async fn execute_with_session(
        &self,
        cx: &mut AsyncApp,
        config: DbConnectionConfig,
        script: String,
        opts: Option<ExecOptions>,
    ) -> anyhow::Result<Vec<SqlResult>> {
        self.execute_with_session_internal(cx, config, script, opts, None)
            .await
    }

    async fn execute_with_session_internal(
        &self,
        cx: &mut AsyncApp,
        config: DbConnectionConfig,
        script: String,
        opts: Option<ExecOptions>,
        schema_to_switch: Option<String>,
    ) -> anyhow::Result<Vec<SqlResult>> {
        // 获取缓存实例用于 DDL 失效
        let cache = cx.update(|cx| cx.try_global::<GlobalNodeCache>().cloned());

        let cache_ctx = cx.update(|cx| {
            cx.try_global::<GlobalDbState>()
                .and_then(|state| state.get_config(&config.id))
                .map(|cfg| CacheContext::from_config(&cfg))
        });

        let notifier = cx.update(|cx| cx.try_global::<GlobalConnectionNotifier>().cloned());

        let clone_self = self.clone();
        let config_id = config.id.clone();
        let current_database = config.database.clone().unwrap_or_default();
        let current_schema = schema_to_switch.clone();
        let script_for_ddl = script.clone();

        let result = Tokio::spawn_result(cx, async move {
            // Create session
            let session_id = clone_self
                .connection_manager
                .create_session(config.clone(), &clone_self.db_manager)
                .await?;

            // Execute query on session
            let opts = opts.unwrap_or_default();
            let is_transactional = opts.transactional;

            let plugin = clone_self.get_plugin(&config.database_type)?;

            let mut result = {
                let mut guard = clone_self
                    .connection_manager
                    .get_session_connection(&session_id)
                    .await?;
                let conn = guard
                    .connection()
                    .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;

                // Switch schema before executing
                if let Some(schema) = &schema_to_switch {
                    conn.switch_schema(schema)
                        .await
                        .map_err(|e| anyhow::anyhow!("Failed to switch schema: {}", e))?;
                }

                conn.execute(plugin.as_ref(), &script, opts.clone()).await?
            };

            // 只有真的执行了写语句才清空行数缓存；
            // 纯查询脚本（SQL 编辑器里跑 SELECT）不该让表格翻页重新统计。
            if results_may_have_written(&result) {
                if let Some(count_cache) = plugin.table_count_cache() {
                    count_cache.clear();
                }
            }

            opts.truncate_results(&mut result);

            // Determine if session should stay open based on script content
            let upper_script = script.to_uppercase();
            let has_begin =
                upper_script.contains("BEGIN") || upper_script.contains("START TRANSACTION");
            let has_commit = upper_script.contains("COMMIT");
            let has_rollback = upper_script.contains("ROLLBACK");

            // Keep session open if: in transactional mode, or has BEGIN without COMMIT/ROLLBACK
            let keep_session = is_transactional || (has_begin && !has_commit && !has_rollback);

            if keep_session {
                // Release but don't close - session can be reused later
                clone_self
                    .connection_manager
                    .release_session_for_reuse(&session_id)
                    .await?;
            } else {
                // Close session completely
                clone_self
                    .connection_manager
                    .close_session(&session_id)
                    .await?;
            }

            Ok(result)
        })
        .await?;

        // 执行成功后，处理 DDL 缓存失效
        if let Some(cache) = cache {
            let ddl_info = Tokio::spawn_result(cx, async move {
                Ok(cache
                    .process_sql_for_invalidation(
                        &config_id,
                        &script_for_ddl,
                        &current_database,
                        current_schema.as_deref(),
                        cache_ctx.as_ref(),
                    )
                    .await)
            })
            .await;

            // 如果检测到 DDL 变更，发射 SchemaChanged 事件
            if let Ok(Some((conn_id, database, schema))) = ddl_info {
                if let Some(notifier) = notifier {
                    cx.update(|cx| {
                        notifier.0.update(cx, |_, cx| {
                            cx.emit(ConnectionDataEvent::SchemaChanged {
                                connection_id: conn_id,
                                database,
                                schema,
                            });
                        });
                    });
                }
            }
        }

        Ok(result)
    }

    /// Execute SQL with streaming progress (supports both script string and file)
    /// Returns a receiver that will receive progress updates for each statement
    /// For file source, the file is read incrementally to avoid loading the entire file into memory
    pub fn execute_streaming(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        source: SqlSource,
        database: Option<String>,
        schema: Option<String>,
        opts: Option<ExecOptions>,
    ) -> anyhow::Result<mpsc::Receiver<StreamingProgress>> {
        let (tx, rx) = mpsc::channel::<StreamingProgress>(100);
        let mut config = self
            .get_config(&connection_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", connection_id))?;

        let schema_to_switch = schema;

        if let Some(db) = database {
            config.database = Some(db);
        }

        let mut opts = opts.unwrap_or_default();
        if source.is_file() {
            opts.streaming = true;
        }

        let clone_self = self.clone();
        Tokio::spawn(cx, async move {
            let plugin = match clone_self.get_plugin(&config.database_type) {
                Ok(c) => c,
                Err(_) => return,
            };

            let session_result = clone_self
                .connection_manager
                .create_session(config.clone(), &clone_self.db_manager)
                .await;

            let session_id = match session_result {
                Ok(id) => id,
                Err(e) => {
                    let total_size = source.file_size().unwrap_or(0);
                    let progress = StreamingProgress::with_file_progress(
                        0,
                        SqlResult::Error(SqlErrorInfo {
                            sql: String::new(),
                            message: format!("Failed to create session: {}", e),
                        }),
                        0,
                        total_size,
                    );
                    let _ = tx.send(progress).await;
                    return;
                }
            };

            let exec_result = async {
                let mut guard = clone_self
                    .connection_manager
                    .get_session_connection(&session_id)
                    .await?;
                let conn = guard
                    .connection()
                    .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;

                if let Some(schema) = &schema_to_switch {
                    conn.switch_schema(schema)
                        .await
                        .map_err(|e| anyhow::anyhow!("Failed to switch schema: {}", e))?;
                }

                conn.execute_streaming(plugin.as_ref(), source, opts, tx)
                    .await
                    .map_err(|e| anyhow::anyhow!("{}", e))?;
                Ok::<_, anyhow::Error>(())
            }
            .await;

            let _ = clone_self
                .connection_manager
                .close_session(&session_id)
                .await;

            if exec_result.is_err() {
                error!(operation = "execute_streaming", "Database execution failed");
            }
        })
        .detach();

        Ok(rx)
    }

    pub async fn with_session_connection<R, F>(
        &self,
        cx: &mut AsyncApp,
        config: DbConnectionConfig,
        f: F,
    ) -> anyhow::Result<R>
    where
        R: Send + 'static,
        F: FnOnce(&dyn DatabasePlugin, &mut (dyn DbConnection + Send + Sync)) -> anyhow::Result<R>
            + Send
            + 'static,
    {
        let clone_self = self.clone();
        Tokio::spawn_result(cx, async move {
            let plugin = clone_self.get_plugin(&config.database_type)?;
            let session_id = clone_self
                .connection_manager
                .create_session(config.clone(), &clone_self.db_manager)
                .await?;

            let result = {
                let mut guard = clone_self
                    .connection_manager
                    .get_session_connection(&session_id)
                    .await?;
                let conn = guard
                    .connection()
                    .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;
                f(&*plugin, conn)
            };

            clone_self
                .connection_manager
                .close_session(&session_id)
                .await?;

            result
        })
        .await
    }

    /// Get connection statistics
    pub async fn stats(&self, cx: &mut AsyncApp) -> anyhow::Result<ConnectionStats> {
        let clone_self = self.clone();
        Tokio::spawn_result(cx, async move {
            Ok(clone_self.connection_manager.stats().await)
        })
        .await
    }

    /// List all sessions for a connection
    pub async fn list_sessions(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
    ) -> anyhow::Result<Vec<SessionInfo>> {
        let clone_self = self.clone();
        Tokio::spawn_result(cx, async move {
            Ok(clone_self
                .connection_manager
                .list_sessions(&connection_id)
                .await)
        })
        .await
    }

    /// Close a specific session
    pub async fn close_session(&self, cx: &mut AsyncApp, session_id: String) -> anyhow::Result<()> {
        let clone_self = self.clone();
        Tokio::spawn_result(cx, async move {
            clone_self
                .connection_manager
                .close_session(&session_id)
                .await
                .map_err(|e| anyhow::anyhow!("{}", e))
        })
        .await
    }

    /// Disconnect all sessions for a connection
    pub async fn disconnect_all(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
    ) -> anyhow::Result<()> {
        let clone_self = self.clone();
        Tokio::spawn_result(cx, async move {
            clone_self
                .connection_manager
                .remove_all_sessions(&connection_id)
                .await;
            Ok(())
        })
        .await
    }

    /// Query table data
    pub async fn query_table_data(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        request: crate::types::TableDataRequest,
    ) -> anyhow::Result<crate::types::TableDataResponse> {
        info!("query_table_data: connection_id={}", connection_id);
        let database = request.database.clone();
        with_plugin_session_db!(self, cx, connection_id, database, |plugin, conn| {
            plugin.query_table_data(&*conn, request).await
        })
    }

    pub async fn query_table_page(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        request: crate::types::TableDataRequest,
    ) -> anyhow::Result<crate::types::TableDataResponse> {
        let database = request.database.clone();
        with_plugin_session_db!(self, cx, connection_id, database, |plugin, conn| {
            plugin.query_table_page(&*conn, &request).await
        })
    }

    pub async fn count_table_rows(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        request: crate::types::TableDataRequest,
    ) -> anyhow::Result<usize> {
        let database = request.database.clone();
        with_plugin_session_db!(self, cx, connection_id, database, |plugin, conn| {
            plugin.count_table_rows(&*conn, &request).await
        })
    }

    fn cached_children_ready(cached: &DbNode) -> bool {
        cached.children_loaded
    }

    /// Load node children for tree view
    pub async fn load_node_children(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        node: DbNode,
    ) -> anyhow::Result<Vec<DbNode>> {
        // 获取连接配置
        let mut config = self
            .get_config(&connection_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", connection_id))?
            .clone();

        // 创建缓存上下文
        let cache_ctx = crate::CacheContext::from_config(&config);

        // 获取缓存实例
        let cache = cx.update(|cx| cx.try_global::<crate::GlobalNodeCache>().cloned());

        // For Database and Schema nodes, we need to connect to the specific database
        // This is especially important for PostgreSQL which doesn't support database switching
        let target_database = node.get_database_name();

        if let Some(db) = target_database {
            config.database = Some(db);
        }

        let clone_self = self.clone();
        let node_clone = node.clone();

        Tokio::spawn_result(cx, async move {
            // 尝试从缓存获取
            if let Some(ref cache) = cache {
                if let Some(cached) = cache.get_node(&cache_ctx, &node_clone.id).await {
                    if Self::cached_children_ready(&cached) {
                        tracing::debug!("Cache hit for node: {}", node_clone.id);
                        return Ok(cached.children);
                    }
                }
            }

            // 缓存未命中，从数据库加载
            tracing::debug!(
                "Cache miss for node: {}, loading from database",
                node_clone.id
            );

            let plugin = clone_self.get_plugin(&config.database_type)?;
            let session_id = clone_self
                .connection_manager
                .create_session(config.clone(), &clone_self.db_manager)
                .await?;

            let mut guard = SessionGuard::new(
                clone_self.connection_manager.clone(),
                session_id.clone(),
                SessionReleaseAction::Close,
            );

            let result = {
                let mut conn_guard = clone_self
                    .connection_manager
                    .get_session_connection(&session_id)
                    .await?;
                let conn = conn_guard
                    .connection()
                    .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;
                plugin
                    .load_node_children(&*conn, &node_clone)
                    .await
                    .map_err(|e| anyhow::anyhow!("{}", e))
            };

            let action = SessionGuard::action_for(&result);
            guard.finish_with(action).await;

            // 如果加载成功，缓存结果
            if let Ok(ref children) = result {
                if let Some(ref cache) = cache {
                    let mut node_with_children = node_clone.clone();
                    node_with_children.children = children.clone();
                    node_with_children.children_loaded = true;

                    cache
                        .cache_node(&cache_ctx, &node_with_children.id, &node_with_children)
                        .await;
                    tracing::debug!(
                        "Cached node: {} with {} children",
                        node_with_children.id,
                        children.len()
                    );
                }
            }

            result
        })
        .await
    }

    /// Apply table changes
    pub async fn apply_table_changes(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        request: crate::types::TableSaveRequest,
    ) -> anyhow::Result<TableSaveResponse> {
        let database = request.database.clone();
        with_plugin_session_db!(self, cx, connection_id, database, |plugin, conn| {
            let mut success_count = 0;
            let mut errors = Vec::new();

            // 汇总成单条脚本 + 单个事务：一次往返，且任意一条失败整批回滚
            let statements: Vec<String> = request
                .changes
                .iter()
                .filter_map(|change| plugin.build_table_change_sql(&request, change))
                .collect();

            if statements.is_empty() {
                return anyhow::Ok(TableSaveResponse {
                    success_count,
                    errors,
                });
            }

            let script = statements.join(";\n") + ";";
            let options = ExecOptions {
                stop_on_error: true,
                transactional: true,
                max_rows: None,
                streaming: false,
            };

            match conn.execute(plugin.as_ref(), &script, options).await {
                Ok(results) => {
                    // 事务模式下任意一条失败都会整批回滚，
                    // 此时前面的"成功"并没有真正落库，不能计入成功数。
                    let rolled_back = results.iter().any(|r| r.is_error());
                    for result in results {
                        match result {
                            SqlResult::Exec(_) => {
                                if !rolled_back {
                                    success_count += 1;
                                }
                            }
                            SqlResult::Error(err) => {
                                errors.push(err.message);
                            }
                            _ => {}
                        }
                    }
                }
                Err(e) => {
                    errors.push(e.to_string());
                }
            }

            // 写操作后清空表行数缓存，避免翻页时复用过期行数
            if let Some(count_cache) = plugin.table_count_cache() {
                count_cache.clear();
            }

            anyhow::Ok(TableSaveResponse {
                success_count,
                errors,
            })
        })
    }

    /// List databases (with caching)
    pub async fn list_databases(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
    ) -> anyhow::Result<Vec<String>> {
        // 获取缓存实例
        let cache = cx.update(|cx| cx.try_global::<GlobalNodeCache>().cloned());

        // 尝试从缓存获取
        if let Some(cache) = cache.clone() {
            let conn_id = connection_id.clone();
            let result = Tokio::spawn_result(cx, async move {
                if let Some(databases) = cache.get_databases(&conn_id).await {
                    tracing::debug!("Cache hit for databases: {}", conn_id);
                    return Ok(databases);
                }
                Err(anyhow::anyhow!("Cache miss"))
            })
            .await;

            if let Ok(databases) = result {
                return Ok(databases);
            }
        }

        // 缓存未命中，从数据库查询
        let conn_id = connection_id.clone();
        let databases = with_plugin_session!(self, cx, connection_id, |plugin, conn| {
            plugin.list_databases(&*conn).await
        })?;

        // 写入缓存
        if let Some(cache) = cache {
            let databases_clone = databases.clone();
            Tokio::spawn(cx, async move {
                cache.cache_databases(&conn_id, databases_clone).await;
                tracing::debug!("Cached databases for: {}", conn_id);
            })
            .detach();
        }

        Ok(databases)
    }

    /// List databases view
    pub async fn list_databases_view(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
    ) -> anyhow::Result<crate::types::ObjectView> {
        with_plugin_session!(self, cx, connection_id, |plugin, conn| {
            plugin.list_databases_view(&*conn).await
        })
    }

    pub fn capabilities(&self, database_type: &DatabaseType) -> DatabaseCapabilities {
        self.db_manager
            .get_plugin(database_type)
            .map(|plugin| plugin.capabilities())
            .unwrap_or_default()
    }

    /// List schemas in a database (with caching)
    pub async fn list_schemas(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
    ) -> anyhow::Result<Vec<String>> {
        // 获取缓存实例
        let cache = cx.update(|cx| cx.try_global::<GlobalNodeCache>().cloned());

        // 尝试从缓存获取
        if let Some(cache) = cache.clone() {
            let conn_id = connection_id.clone();
            let db = database.clone();
            let result = Tokio::spawn_result(cx, async move {
                if let Some(schemas) = cache.get_schemas(&conn_id, &db).await {
                    tracing::debug!("Cache hit for schemas: {}:{}", conn_id, db);
                    return Ok(schemas);
                }
                Err(anyhow::anyhow!("Cache miss"))
            })
            .await;

            if let Ok(schemas) = result {
                return Ok(schemas);
            }
        }

        // 缓存未命中，从数据库查询
        let conn_id = connection_id.clone();
        let db = database.clone();
        let schemas =
            with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
                plugin.list_schemas(&*conn, &database).await
            })?;

        // 写入缓存
        if let Some(cache) = cache {
            let schemas_clone = schemas.clone();
            Tokio::spawn(cx, async move {
                cache.cache_schemas(&conn_id, &db, schemas_clone).await;
                tracing::debug!("Cached schemas for: {}:{}", conn_id, db);
            })
            .detach();
        }

        Ok(schemas)
    }

    /// List tables (with caching)
    pub async fn list_tables(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
        schema: Option<String>,
    ) -> anyhow::Result<Vec<crate::types::TableInfo>> {
        // 获取缓存实例
        let cache = cx.update(|cx| cx.try_global::<GlobalNodeCache>().cloned());

        // 尝试从缓存获取
        if let Some(cache) = cache.clone() {
            let conn_id = connection_id.clone();
            let db = database.clone();
            let sch = schema.clone();
            let result = Tokio::spawn_result(cx, async move {
                if let Some(tables) = cache.get_tables(&conn_id, &db, sch.as_deref()).await {
                    tracing::debug!("Cache hit for tables: {}:{}:{:?}", conn_id, db, sch);
                    return Ok(tables);
                }
                Err(anyhow::anyhow!("Cache miss"))
            })
            .await;

            if let Ok(tables) = result {
                return Ok(tables);
            }
        }

        // 缓存未命中，从数据库查询
        let conn_id = connection_id.clone();
        let db = database.clone();
        let sch = schema.clone();
        let tables =
            with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
                plugin.list_tables(&*conn, &database, schema).await
            })?;

        // 写入缓存
        if let Some(cache) = cache {
            let tables_clone = tables.clone();
            Tokio::spawn(cx, async move {
                cache
                    .cache_tables(&conn_id, &db, sch.as_deref(), tables_clone)
                    .await;
                tracing::debug!("Cached tables for: {}:{}:{:?}", conn_id, db, sch);
            })
            .detach();
        }

        Ok(tables)
    }

    /// List tables view
    pub async fn list_tables_view(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
        schema: Option<String>,
    ) -> anyhow::Result<crate::types::ObjectView> {
        with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
            plugin.list_tables_view(&*conn, &database, schema).await
        })
    }

    /// List columns (with caching)
    pub async fn list_columns(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
        schema: Option<String>,
        table: String,
    ) -> anyhow::Result<Vec<crate::types::ColumnInfo>> {
        // 获取缓存实例
        let cache = cx.update(|cx| cx.try_global::<GlobalNodeCache>().cloned());

        // 尝试从缓存获取
        if let Some(cache) = cache.clone() {
            let conn_id = connection_id.clone();
            let db = database.clone();
            let sch = schema.clone();
            let tbl = table.clone();
            let result = Tokio::spawn_result(cx, async move {
                if let Some(columns) = cache.get_columns(&conn_id, &db, sch.as_deref(), &tbl).await
                {
                    tracing::debug!(
                        "Cache hit for columns: {}:{}:{:?}:{}",
                        conn_id,
                        db,
                        sch,
                        tbl
                    );
                    return Ok(columns);
                }
                Err(anyhow::anyhow!("Cache miss"))
            })
            .await;

            if let Ok(columns) = result {
                return Ok(columns);
            }
        }

        // 缓存未命中，从数据库查询
        let conn_id = connection_id.clone();
        let db = database.clone();
        let sch = schema.clone();
        let tbl = table.clone();
        let columns =
            with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
                plugin.list_columns(&*conn, &database, schema, &table).await
            })?;

        // 写入缓存
        if let Some(cache) = cache {
            let columns_clone = columns.clone();
            Tokio::spawn(cx, async move {
                cache
                    .cache_columns(&conn_id, &db, sch.as_deref(), &tbl, columns_clone)
                    .await;
                tracing::debug!("Cached columns for: {}:{}:{:?}:{}", conn_id, db, sch, tbl);
            })
            .detach();
        }

        Ok(columns)
    }

    /// List columns view
    pub async fn list_columns_view(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
        schema: Option<String>,
        table: String,
    ) -> anyhow::Result<crate::types::ObjectView> {
        with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
            plugin
                .list_columns_view(&*conn, &database, schema, &table)
                .await
        })
    }

    /// List indexes (with caching)
    pub async fn list_indexes(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
        schema: Option<String>,
        table: String,
    ) -> anyhow::Result<Vec<crate::types::IndexInfo>> {
        // 获取缓存实例
        let cache = cx.update(|cx| cx.try_global::<GlobalNodeCache>().cloned());

        // 尝试从缓存获取
        if let Some(cache) = cache.clone() {
            let conn_id = connection_id.clone();
            let db = database.clone();
            let sch = schema.clone();
            let tbl = table.clone();
            let result = Tokio::spawn_result(cx, async move {
                if let Some(indexes) = cache.get_indexes(&conn_id, &db, sch.as_deref(), &tbl).await
                {
                    tracing::debug!(
                        "Cache hit for indexes: {}:{}:{:?}:{}",
                        conn_id,
                        db,
                        sch,
                        tbl
                    );
                    return Ok(indexes);
                }
                Err(anyhow::anyhow!("Cache miss"))
            })
            .await;

            if let Ok(indexes) = result {
                return Ok(indexes);
            }
        }

        // 缓存未命中，从数据库查询
        let conn_id = connection_id.clone();
        let db = database.clone();
        let sch = schema.clone();
        let tbl = table.clone();
        let indexes =
            with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
                plugin.list_indexes(&*conn, &database, schema, &table).await
            })?;

        // 写入缓存
        if let Some(cache) = cache {
            let indexes_clone = indexes.clone();
            Tokio::spawn(cx, async move {
                cache
                    .cache_indexes(&conn_id, &db, sch.as_deref(), &tbl, indexes_clone)
                    .await;
                tracing::debug!("Cached indexes for: {}:{}:{:?}:{}", conn_id, db, sch, tbl);
            })
            .detach();
        }

        Ok(indexes)
    }

    /// List foreign keys (with caching)
    pub async fn list_foreign_keys(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
        schema: Option<String>,
        table: String,
    ) -> anyhow::Result<Vec<crate::types::ForeignKeyDefinition>> {
        let cache = cx.update(|cx| cx.try_global::<GlobalNodeCache>().cloned());
        if let Some(cache) = cache.clone() {
            let result = cached_foreign_keys(
                cx,
                cache,
                &connection_id,
                &database,
                schema.as_deref(),
                &table,
            )
            .await;
            if let Ok(foreign_keys) = result {
                return Ok(foreign_keys);
            }
        }

        let conn_id = connection_id.clone();
        let db = database.clone();
        let sch = schema.clone();
        let tbl = table.clone();
        let foreign_keys =
            with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
                plugin
                    .list_foreign_keys(&*conn, &database, schema, &table)
                    .await
            })?;

        if let Some(cache) = cache {
            let foreign_keys_clone = foreign_keys.clone();
            Tokio::spawn(cx, async move {
                cache
                    .cache_foreign_keys(&conn_id, &db, sch.as_deref(), &tbl, foreign_keys_clone)
                    .await;
            })
            .detach();
        }

        Ok(foreign_keys)
    }

    /// List views
    pub async fn list_views_view(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
    ) -> anyhow::Result<crate::types::ObjectView> {
        with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
            plugin.list_views_view(&*conn, &database).await
        })
    }

    /// List functions view
    pub async fn list_functions_view(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
    ) -> anyhow::Result<crate::types::ObjectView> {
        with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
            plugin.list_functions_view(&*conn, &database).await
        })
    }

    /// List functions
    pub async fn list_functions(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
    ) -> anyhow::Result<Vec<crate::types::FunctionInfo>> {
        with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
            plugin.list_functions(&*conn, &database).await
        })
    }

    /// List procedures view
    pub async fn list_procedures_view(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
    ) -> anyhow::Result<crate::types::ObjectView> {
        with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
            plugin.list_procedures_view(&*conn, &database).await
        })
    }

    /// List triggers view
    pub async fn list_triggers_view(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
    ) -> anyhow::Result<crate::types::ObjectView> {
        with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
            plugin.list_triggers_view(&*conn, &database).await
        })
    }

    /// List sequences view
    pub async fn list_sequences_view(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
    ) -> anyhow::Result<crate::types::ObjectView> {
        with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
            plugin.list_sequences_view(&*conn, &database).await
        })
    }

    /// List schemas view
    pub async fn list_schemas_view(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        database: String,
    ) -> anyhow::Result<crate::types::ObjectView> {
        with_plugin_session_db!(self, cx, connection_id, database.clone(), |plugin, conn| {
            plugin.list_schemas_view(&*conn, &database).await
        })
    }

    /// Load object view based on node type
    pub async fn load_object_view(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        node: DbNode,
    ) -> anyhow::Result<Option<crate::types::ObjectView>> {
        if node.node_type == DbNodeType::Connection && !node.children_loaded {
            info!(
                "[DB][Timing] load_object_view skipped connection_id={} node_id={} reason=connection_children_not_loaded",
                connection_id, node.id
            );
            return Ok(None);
        }

        let mut config = self
            .get_config(&connection_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", connection_id))?
            .clone();

        let target_database = node.get_database_name();
        if let Some(db) = target_database {
            config.database = Some(db);
        }

        let database = config.database.clone().unwrap_or_default();
        let schema = node.get_schema_name();
        let table = node.get_table_name().unwrap_or_default();
        let clone_self = self.clone();
        Tokio::spawn_result(cx, async move {
            let plugin = clone_self.get_plugin(&config.database_type)?;
            let session_id = clone_self
                .connection_manager
                .create_session(config.clone(), &clone_self.db_manager)
                .await?;

            // SessionGuard 保护：默认保守 Close，业务成功后切到 ReleaseForReuse
            let mut guard = SessionGuard::new(
                clone_self.connection_manager.clone(),
                session_id.clone(),
                SessionReleaseAction::Close,
            );

            let result = {
                let mut guard = clone_self
                    .connection_manager
                    .get_session_connection(&session_id)
                    .await?;
                let conn = guard
                    .connection()
                    .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;
                let view = match node.node_type {
                    DbNodeType::Connection => {
                        if node.children_loaded {
                            if plugin.capabilities().uses_schema_as_database {
                                plugin.list_schemas_view(&*conn, &database).await.ok()
                            } else {
                                plugin.list_databases_view(&*conn).await.ok()
                            }
                        } else {
                            None
                        }
                    }
                    DbNodeType::Database => {
                        if plugin.capabilities().supports_schema {
                            plugin.list_schemas_view(&*conn, &database).await.ok()
                        } else {
                            plugin.list_tables_view(&*conn, &database, None).await.ok()
                        }
                    }
                    DbNodeType::TablesFolder => plugin
                        .list_tables_view(&*conn, &database, schema)
                        .await
                        .ok(),
                    DbNodeType::Schema => plugin
                        .list_tables_view(&*conn, &database, schema)
                        .await
                        .ok(),
                    DbNodeType::Table | DbNodeType::ColumnsFolder => plugin
                        .list_columns_view(&*conn, &database, schema, &table)
                        .await
                        .ok(),
                    DbNodeType::ViewsFolder => plugin.list_views_view(&*conn, &database).await.ok(),
                    DbNodeType::FunctionsFolder => {
                        plugin.list_functions_view(&*conn, &database).await.ok()
                    }
                    DbNodeType::ProceduresFolder => {
                        plugin.list_procedures_view(&*conn, &database).await.ok()
                    }
                    DbNodeType::TriggersFolder => {
                        plugin.list_triggers_view(&*conn, &database).await.ok()
                    }
                    DbNodeType::SequencesFolder => {
                        plugin.list_sequences_view(&*conn, &database).await.ok()
                    }
                    _ => None,
                };
                Ok::<_, anyhow::Error>(view)
            };

            let action = SessionGuard::action_for(&result);
            guard.finish_with(action).await;

            result
        })
        .await
    }

    /// Get completion info
    pub fn get_completion_info(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
    ) -> anyhow::Result<crate::plugin::SqlCompletionInfo> {
        let _ = cx;
        if let Some(config) = self.get_config(&connection_id) {
            match self.get_plugin(&config.database_type) {
                Ok(plugin) => Ok(plugin.get_completion_info()),
                Err(_) => Ok(crate::plugin::SqlCompletionInfo::default()),
            }
        } else {
            Ok(crate::plugin::SqlCompletionInfo::default())
        }
    }

    /// Export data
    pub async fn export_data(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        config: ExportConfig,
    ) -> anyhow::Result<ExportResult> {
        self.export_data_with_progress(cx, connection_id, config, None)
            .await
    }

    /// Export data with progress callback
    pub async fn export_data_with_progress(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        config: ExportConfig,
        progress_tx: Option<ExportProgressSender>,
    ) -> anyhow::Result<ExportResult> {
        let db_config = self
            .get_config(&connection_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", connection_id))?;

        let clone_self = self.clone();
        Tokio::spawn_result(cx, async move {
            let plugin = clone_self.get_plugin(&db_config.database_type)?;
            let session_id = clone_self
                .connection_manager
                .create_session(db_config.clone(), &clone_self.db_manager)
                .await?;

            // SessionGuard 保护：默认保守 Close，业务成功后切到 ReleaseForReuse。
            // 覆盖 panic / future cancel / get_session_connection 失败 / 业务失败 四条泄漏路径
            let mut guard = SessionGuard::new(
                clone_self.connection_manager.clone(),
                session_id.clone(),
                SessionReleaseAction::Close,
            );

            let result = {
                let mut conn_guard = clone_self
                    .connection_manager
                    .get_session_connection(&session_id)
                    .await?;
                let conn = conn_guard
                    .connection()
                    .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;
                plugin
                    .export_data_with_progress(conn, &config, progress_tx)
                    .await
                    .map_err(|e| anyhow::anyhow!("{}", e))
            };

            // 单点决策：业务成功 → ReleaseForReuse；失败 → Close（防脏复用）
            let action = SessionGuard::action_for(&result);
            guard.finish_with(action).await;

            result
        })
        .await
    }

    /// Export data with progress callback (sync version for background tasks)
    ///
    /// 与 `export_data_with_progress` 同语义，但供已在 GPUI BackgroundExecutor 上的调用方使用：
    /// 内部用 `Tokio::spawn_result` 把 connect / 数据导出等需要 tokio runtime 的步骤
    /// 派发到 tokio runtime，避免在 GPUI BackgroundExecutor 上 `tokio::spawn_blocking`
    /// 或 `tokio::time::timeout` 找不到 reactor 而 panic。
    pub async fn export_data_with_progress_sync(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        config: ExportConfig,
        progress_tx: Option<ExportProgressSender>,
    ) -> anyhow::Result<ExportResult> {
        let db_config = self
            .get_config(&connection_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", connection_id))?;

        let clone_self = self.clone();
        Tokio::spawn_result(cx, async move {
            let plugin = clone_self.get_plugin(&db_config.database_type)?;
            let session_id = clone_self
                .connection_manager
                .create_session(db_config.clone(), &clone_self.db_manager)
                .await?;

            let mut guard = SessionGuard::new(
                clone_self.connection_manager.clone(),
                session_id.clone(),
                SessionReleaseAction::Close,
            );

            let result = {
                let mut conn_guard = clone_self
                    .connection_manager
                    .get_session_connection(&session_id)
                    .await?;
                let conn = conn_guard
                    .connection()
                    .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;
                plugin
                    .export_data_with_progress(conn, &config, progress_tx)
                    .await
                    .map_err(|e| anyhow::anyhow!("{}", e))
            };

            let action = SessionGuard::action_for(&result);
            guard.finish_with(action).await;

            result
        })
        .await
    }

    /// Import data
    pub async fn import_data(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        config: ImportConfig,
        data: String,
    ) -> anyhow::Result<ImportResult> {
        let db_config = self
            .get_config(&connection_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", connection_id))?;

        let clone_self = self.clone();
        Tokio::spawn_result(cx, async move {
            let session_id = clone_self
                .connection_manager
                .create_session(db_config.clone(), &clone_self.db_manager)
                .await?;

            let plugin = clone_self.get_plugin(&db_config.database_type)?;

            let mut guard = SessionGuard::new(
                clone_self.connection_manager.clone(),
                session_id.clone(),
                SessionReleaseAction::Close,
            );

            let result = {
                let mut conn_guard = clone_self
                    .connection_manager
                    .get_session_connection(&session_id)
                    .await?;
                let conn = conn_guard
                    .connection()
                    .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;
                plugin
                    .import_data(&*conn, &config, &data)
                    .await
                    .map_err(|e| anyhow::anyhow!("{}", e))
            };

            let action = SessionGuard::action_for(&result);
            guard.finish_with(action).await;

            result
        })
        .await
    }

    /// Import data with progress callback (sync version for background tasks)
    pub async fn import_data_with_progress_sync(
        &self,
        cx: &mut AsyncApp,
        connection_id: String,
        config: ImportConfig,
        data: String,
        file_name: &str,
        progress_tx: Option<crate::import_export::ImportProgressSender>,
    ) -> anyhow::Result<ImportResult> {
        let db_config = self
            .get_config(&connection_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", connection_id))?;

        let clone_self = self.clone();
        let file_name = file_name.to_string();
        Tokio::spawn_result(cx, async move {
            let plugin = clone_self.get_plugin(&db_config.database_type)?;
            let session_id = clone_self
                .connection_manager
                .create_session(db_config.clone(), &clone_self.db_manager)
                .await?;

            let mut guard = SessionGuard::new(
                clone_self.connection_manager.clone(),
                session_id.clone(),
                SessionReleaseAction::Close,
            );

            let result = {
                let mut conn_guard = clone_self
                    .connection_manager
                    .get_session_connection(&session_id)
                    .await?;
                let conn = conn_guard
                    .connection()
                    .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;
                plugin
                    .import_data_with_progress(conn, &config, &data, &file_name, progress_tx)
                    .await
                    .map_err(|e| anyhow::anyhow!("{}", e))
            };

            let action = SessionGuard::action_for(&result);
            guard.finish_with(action).await;

            result
        })
        .await
    }

    /// Pure async version of `list_tables` — can be called from any tokio context
    /// without `AsyncApp`. Skips `GlobalNodeCache`.
    pub async fn list_tables_direct(
        &self,
        connection_id: &str,
        database: &str,
        schema: Option<String>,
    ) -> anyhow::Result<Vec<crate::types::TableInfo>> {
        let config = self
            .get_config(connection_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", connection_id))?;
        let mut config = config.clone();
        config.database = Some(database.to_string());

        let plugin = self.get_plugin(&config.database_type)?;
        let session_id = self
            .connection_manager
            .create_session(config, &self.db_manager)
            .await?;

        let mut guard = SessionGuard::new(
            self.connection_manager.clone(),
            session_id.clone(),
            SessionReleaseAction::Close,
        );

        let result = {
            let mut conn_guard = self
                .connection_manager
                .get_session_connection(&session_id)
                .await?;
            let conn = conn_guard
                .connection()
                .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;
            plugin
                .list_tables(conn, database, schema)
                .await
                .map_err(|e| anyhow::anyhow!("{}", e))
        };

        let action = SessionGuard::action_for(&result);
        guard.finish_with(action).await;

        result
    }

    /// Pure async version of `list_columns` — can be called from any tokio context
    /// without `AsyncApp`. Skips `GlobalNodeCache`.
    pub async fn list_columns_direct(
        &self,
        connection_id: &str,
        database: &str,
        schema: Option<String>,
        table: &str,
    ) -> anyhow::Result<Vec<crate::types::ColumnInfo>> {
        let config = self
            .get_config(connection_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", connection_id))?;
        let mut config = config.clone();
        config.database = Some(database.to_string());

        let plugin = self.get_plugin(&config.database_type)?;
        let session_id = self
            .connection_manager
            .create_session(config, &self.db_manager)
            .await?;

        let mut guard = SessionGuard::new(
            self.connection_manager.clone(),
            session_id.clone(),
            SessionReleaseAction::Close,
        );

        let result = {
            let mut conn_guard = self
                .connection_manager
                .get_session_connection(&session_id)
                .await?;
            let conn = conn_guard
                .connection()
                .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;
            plugin
                .list_columns(conn, database, schema, table)
                .await
                .map_err(|e| anyhow::anyhow!("{}", e))
        };

        let action = SessionGuard::action_for(&result);
        guard.finish_with(action).await;

        result
    }

    /// Pure async SQL execution version — can be called from any tokio context
    /// without `AsyncApp`. Skips cache invalidation and notifier side effects.
    pub async fn execute_script_direct(
        &self,
        connection_id: &str,
        script: &str,
        database: Option<String>,
        schema: Option<String>,
        opts: Option<ExecOptions>,
    ) -> anyhow::Result<Vec<SqlResult>> {
        let mut config = self
            .get_config(connection_id)
            .ok_or_else(|| anyhow::anyhow!("Connection not found: {}", connection_id))?
            .clone();

        // Switch database through config override.
        if let Some(db) = database {
            config.database = Some(db);
        }

        let plugin = self.get_plugin(&config.database_type)?;
        let session_id = self
            .connection_manager
            .create_session(config, &self.db_manager)
            .await?;

        let opts = opts.unwrap_or_default();
        let result = {
            let mut guard = self
                .connection_manager
                .get_session_connection(&session_id)
                .await?;
            let conn = guard
                .connection()
                .ok_or_else(|| anyhow::anyhow!("Session connection not found"))?;

            if let Some(schema) = &schema {
                conn.switch_schema(schema)
                    .await
                    .map_err(|e| anyhow::anyhow!("Failed to switch schema: {}", e))?;
            }

            let result = conn.execute(plugin.as_ref(), script, opts.clone()).await;

            // 只有真的执行了写语句才清空行数缓存
            if let Ok(ref results) = result {
                if results_may_have_written(results) {
                    if let Some(count_cache) = plugin.table_count_cache() {
                        count_cache.clear();
                    }
                }
            }

            result
        };

        self.connection_manager.close_session(&session_id).await?;
        result
            .map(|mut r| {
                opts.truncate_results(&mut r);
                r
            })
            .map_err(|e| anyhow::anyhow!("{}", e))
    }
}

impl Default for GlobalDbState {
    fn default() -> Self {
        Self::new()
    }
}

impl Global for GlobalDbState {}

#[cfg(test)]
mod tests;
