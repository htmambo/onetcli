use anyhow::Result;
use rusqlite::{Connection, OpenFlags};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const DEFAULT_POOL_SIZE: usize = 4;

struct PoolInner {
    connections: Vec<Connection>,
    path: PathBuf,
    total: usize,
    max: usize,
}

pub struct SqliteConnection {
    inner: Arc<Mutex<PoolInner>>,
    available: Arc<Condvar>,
    foreground: Option<Arc<ForegroundConnection>>,
}

struct ForegroundConnection {
    thread: std::thread::ThreadId,
    state: Mutex<ForegroundState>,
}

enum ForegroundState {
    Ready(Connection),
    Leased,
    Invalid,
}

impl Clone for SqliteConnection {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            available: Arc::clone(&self.available),
            foreground: self.foreground.clone(),
        }
    }
}

pub struct PooledConnection<'a> {
    conn: Option<Connection>,
    pool: &'a SqliteConnection,
    foreground: bool,
}

impl Deref for PooledConnection<'_> {
    type Target = Connection;

    #[allow(
        clippy::expect_used,
        reason = "A live lease owns its connection; only Drop takes it after all borrows end"
    )]
    fn deref(&self) -> &Self::Target {
        self.conn.as_ref().expect("connection already returned")
    }
}

impl DerefMut for PooledConnection<'_> {
    #[allow(
        clippy::expect_used,
        reason = "A live lease owns its connection; only Drop takes it after all borrows end"
    )]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.conn.as_mut().expect("connection already returned")
    }
}

impl Drop for PooledConnection<'_> {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            // 不把未完成事务交给下一个借用者；回滚失败则丢弃连接。
            let reusable = conn.is_autocommit() || conn.execute_batch("ROLLBACK").is_ok();
            if self.foreground {
                let next = if reusable {
                    ForegroundState::Ready(conn)
                } else {
                    // Close the failed connection before allowing a replacement.
                    drop(conn);
                    ForegroundState::Invalid
                };
                if let Some(slot) = &self.pool.foreground {
                    if let Ok(mut state) = slot.state.lock() {
                        *state = next;
                    }
                }
                return;
            }
            if let Ok(mut guard) = self.pool.inner.lock() {
                if reusable {
                    guard.connections.push(conn);
                } else {
                    guard.total -= 1;
                }
                self.pool.available.notify_one();
            }
        }
    }
}

fn create_connection(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_FULL_MUTEX,
    )?;

    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )?;

    Ok(conn)
}

impl SqliteConnection {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_pool_size(path, DEFAULT_POOL_SIZE)
    }

    pub fn open_with_pool_size(path: impl AsRef<Path>, pool_size: usize) -> Result<Self> {
        anyhow::ensure!(pool_size > 0, "pool size must be positive");
        let path = path.as_ref().to_path_buf();
        let mut connections = Vec::with_capacity(pool_size);

        for _ in 0..pool_size {
            connections.push(create_connection(&path)?);
        }

        Ok(Self {
            inner: Arc::new(Mutex::new(PoolInner {
                connections,
                path,
                total: pool_size,
                max: pool_size,
            })),
            available: Arc::new(Condvar::new()),
            foreground: None,
        })
    }

    /// Reserve one existing connection for legacy synchronous UI repositories.
    /// Background work cannot exhaust it; total connections remain bounded.
    pub(crate) fn reserve_foreground(&mut self) -> Result<()> {
        let mut state = self
            .inner
            .lock()
            .map_err(|e| anyhow::anyhow!("lock poisoned: {e}"))?;
        anyhow::ensure!(
            state.max > 1 && self.foreground.is_none(),
            "invalid foreground reservation"
        );
        let conn = state
            .connections
            .pop()
            .ok_or_else(|| anyhow::anyhow!("pool already in use"))?;
        state.max -= 1;
        state.total -= 1;
        self.foreground = Some(Arc::new(ForegroundConnection {
            thread: std::thread::current().id(),
            state: Mutex::new(ForegroundState::Ready(conn)),
        }));
        Ok(())
    }

    fn get_connection(&self) -> Result<PooledConnection<'_>> {
        if let Some(slot) = &self.foreground {
            if slot.thread == std::thread::current().id() {
                let mut state = slot
                    .state
                    .lock()
                    .map_err(|e| anyhow::anyhow!("lock poisoned: {e}"))?;
                let conn = match std::mem::replace(&mut *state, ForegroundState::Leased) {
                    ForegroundState::Ready(conn) => conn,
                    ForegroundState::Leased => {
                        anyhow::bail!("foreground SQLite connection already borrowed")
                    }
                    ForegroundState::Invalid => {
                        drop(state);
                        // Only the reserved slot is recreated. Worker pool counters
                        // and capacity are unaffected, including after an open error.
                        let replacement = self
                            .inner
                            .lock()
                            .map_err(|e| anyhow::anyhow!("lock poisoned: {e}"))
                            .map(|inner| inner.path.clone())
                            .and_then(|path| create_connection(&path));
                        match replacement {
                            Ok(conn) => conn,
                            Err(error) => {
                                *slot
                                    .state
                                    .lock()
                                    .map_err(|e| anyhow::anyhow!("lock poisoned: {e}"))? =
                                    ForegroundState::Invalid;
                                return Err(error);
                            }
                        }
                    }
                };
                return Ok(PooledConnection {
                    conn: Some(conn),
                    pool: self,
                    foreground: true,
                });
            }
        }
        self.get_connection_with_timeout(Duration::from_secs(5))
    }

    fn get_connection_with_timeout(&self, timeout: Duration) -> Result<PooledConnection<'_>> {
        let deadline = Instant::now() + timeout;
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| anyhow::anyhow!("lock poisoned: {e}"))?;
        loop {
            if let Some(conn) = guard.connections.pop() {
                return Ok(PooledConnection {
                    conn: Some(conn),
                    pool: self,
                    foreground: false,
                });
            }
            if guard.total < guard.max {
                guard.total += 1;
                let path = guard.path.clone();
                drop(guard);
                match create_connection(&path) {
                    Ok(conn) => {
                        return Ok(PooledConnection {
                            conn: Some(conn),
                            pool: self,
                            foreground: false,
                        });
                    }
                    Err(error) => {
                        let mut state = self
                            .inner
                            .lock()
                            .map_err(|e| anyhow::anyhow!("lock poisoned: {e}"))?;
                        state.total -= 1;
                        self.available.notify_one();
                        return Err(error);
                    }
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            anyhow::ensure!(!remaining.is_zero(), "SQLite connection checkout timed out");
            let (state, _) = self
                .available
                .wait_timeout(guard, remaining)
                .map_err(|e| anyhow::anyhow!("lock poisoned: {e}"))?;
            guard = state;
        }
    }

    /// Blocking checkout and SQLite I/O. Call from a blocking worker, never a UI
    /// callback. Do not nest checkout on the same pool while holding a lease.
    pub fn with_connection<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T>,
    {
        let conn = self.get_connection()?;
        f(&conn)
    }

    pub fn with_connection_mut<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut Connection) -> Result<T>,
    {
        let mut conn = self.get_connection()?;
        f(&mut conn)
    }
}

#[cfg(test)]
mod pool_tests {
    // Test setup and assertions should fail fast instead of masking regressions.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    #[allow(
        unsafe_code,
        reason = "Test-only SQLite authorizer injects rollback failure without enabling hooks"
    )]
    fn deny_transaction_statements(conn: &Connection) {
        unsafe extern "C" fn deny(
            _: *mut std::ffi::c_void,
            action: std::ffi::c_int,
            _: *const std::ffi::c_char,
            _: *const std::ffi::c_char,
            _: *const std::ffi::c_char,
            _: *const std::ffi::c_char,
        ) -> std::ffi::c_int {
            if action == rusqlite::ffi::SQLITE_TRANSACTION {
                rusqlite::ffi::SQLITE_DENY
            } else {
                rusqlite::ffi::SQLITE_OK
            }
        }
        // SAFETY: conn is a live, exclusively leased connection and its raw handle
        // is used only for this synchronous registration. The static callback
        // captures no data, never dereferences pointers and cannot unwind. SQLite
        // retains no Rust borrow or caller-owned data through the null context.
        let result = unsafe {
            rusqlite::ffi::sqlite3_set_authorizer(conn.handle(), Some(deny), std::ptr::null_mut())
        };
        assert_eq!(result, rusqlite::ffi::SQLITE_OK);
    }

    #[test]
    fn foreground_rollback_failure_discards_dirty_connection_and_recovers() {
        let directory = tempfile::tempdir().unwrap();
        let mut pool =
            SqliteConnection::open_with_pool_size(directory.path().join("pool.db"), 4).unwrap();
        pool.reserve_foreground().unwrap();
        let held = pool.get_connection().unwrap();
        held.execute_batch("CREATE TABLE t(v); BEGIN; INSERT INTO t VALUES(1)")
            .unwrap();
        deny_transaction_statements(&held);
        assert!(held.execute_batch("ROLLBACK").is_err());
        assert!(!held.is_autocommit());
        drop(held);
        let recovered = pool
            .get_connection()
            .expect("failed foreground rollback must be recoverable");
        assert!(recovered.foreground);
        assert!(recovered.is_autocommit());
        assert_eq!(
            recovered
                .query_row("SELECT COUNT(*) FROM t", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert!(
            pool.get_connection().is_err(),
            "a live UI lease must never be replaced"
        );
        let state = pool.inner.lock().unwrap();
        assert_eq!((state.max, state.total, state.connections.len()), (3, 3, 3));
    }

    #[test]
    fn failed_foreground_reopen_can_be_retried_without_consuming_worker_capacity() {
        let mut pool = SqliteConnection::open_with_pool_size(":memory:", 4).unwrap();
        pool.reserve_foreground().unwrap();
        let held = pool.get_connection().unwrap();
        held.execute_batch("BEGIN").unwrap();
        deny_transaction_statements(&held);
        drop(held);
        pool.inner.lock().unwrap().path = PathBuf::from("/dev/null/not-a-database");
        assert!(pool.get_connection().is_err());
        pool.inner.lock().unwrap().path = PathBuf::from(":memory:");
        let recovered = pool
            .get_connection()
            .expect("failed open must leave the slot retryable");
        assert!(recovered.foreground);
        let state = pool.inner.lock().unwrap();
        assert_eq!((state.max, state.total, state.connections.len()), (3, 3, 3));
    }

    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[test]
    fn saturated_workers_cannot_make_foreground_wait_for_checkout() {
        let mut pool = SqliteConnection::open_with_pool_size(":memory:", 2).unwrap();
        pool.reserve_foreground().unwrap();
        let background = pool.get_connection_with_timeout(Duration::ZERO).unwrap();
        assert!(pool.get_connection_with_timeout(Duration::ZERO).is_err());
        let foreground = pool.get_connection().unwrap();
        assert!(foreground.foreground);
        // Nested UI borrowing must fail immediately instead of deadlocking.
        assert!(pool.get_connection().is_err());
        drop(foreground);
        drop(background);
        assert!(pool.get_connection().is_ok());
        assert_eq!(pool.inner.lock().unwrap().total, 1);
    }
    #[test]
    fn reservation_thread_identity_survives_clone_and_recovery() {
        let mut pool = SqliteConnection::open_with_pool_size(":memory:", 4).unwrap();
        pool.reserve_foreground().unwrap();
        let foreground = pool.get_connection().unwrap();
        let worker_pool = pool.clone();
        std::thread::spawn(move || {
            let lease = worker_pool.get_connection().unwrap();
            assert!(
                !lease.foreground,
                "cloned pools must still identify worker threads"
            );
        })
        .join()
        .unwrap();
        foreground.execute_batch("BEGIN").unwrap();
        deny_transaction_statements(&foreground);
        drop(foreground);
        let workers: Vec<_> = (0..3)
            .map(|_| pool.get_connection_with_timeout(Duration::ZERO).unwrap())
            .collect();
        assert!(pool.get_connection_with_timeout(Duration::ZERO).is_err());
        let recovered = pool.get_connection().unwrap();
        assert!(recovered.foreground);
        assert!(pool.get_connection().is_err());
        drop(recovered);
        drop(workers);
        assert_eq!(pool.inner.lock().unwrap().connections.len(), 3);
    }

    #[test]
    fn concurrent_checkouts_are_bounded() {
        let pool = SqliteConnection::open_with_pool_size(":memory:", 2).unwrap();
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let pool = &pool;
                let active = &active;
                let peak = &peak;
                scope.spawn(move || {
                    pool.with_connection(|_| {
                        let count = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(count, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(30));
                        active.fetch_sub(1, Ordering::SeqCst);
                        Ok(())
                    })
                    .unwrap()
                });
            }
        });
        assert!(peak.load(Ordering::SeqCst) <= 2);
        assert_eq!(pool.inner.lock().unwrap().connections.len(), 2);
    }
    #[test]
    fn exhausted_pool_times_out_then_wakes_after_return() {
        let pool = SqliteConnection::open_with_pool_size(":memory:", 1).unwrap();
        let held = pool.get_connection().unwrap();
        assert!(
            pool.get_connection_with_timeout(Duration::from_millis(10))
                .is_err()
        );
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            let pool = &pool;
            let task = scope.spawn(move || {
                tx.send(()).unwrap();
                pool.with_connection(|_| Ok(())).unwrap();
            });
            rx.recv().unwrap();
            drop(held);
            task.join().unwrap();
        });
    }
    #[test]
    fn failed_replacement_releases_reserved_slot() {
        let pool = SqliteConnection::open_with_pool_size(":memory:", 1).unwrap();
        {
            let mut state = pool.inner.lock().unwrap();
            state.connections.clear();
            state.total = 0;
            state.path = PathBuf::from("/dev/null/not-a-database");
        }
        assert!(pool.get_connection().is_err());
        assert_eq!(pool.inner.lock().unwrap().total, 0);
    }
    #[test]
    fn returning_connection_rolls_back_unfinished_transaction() {
        let pool = SqliteConnection::open_with_pool_size(":memory:", 1).unwrap();
        pool.with_connection(|c| {
            c.execute_batch("CREATE TABLE t(v); BEGIN; INSERT INTO t VALUES(1)")?;
            Ok(())
        })
        .unwrap();
        pool.with_connection(|c| {
            assert!(c.is_autocommit());
            assert_eq!(
                c.query_row("SELECT COUNT(*) FROM t", [], |r| r.get::<_, i64>(0))?,
                0
            );
            Ok(())
        })
        .unwrap();
    }
}
