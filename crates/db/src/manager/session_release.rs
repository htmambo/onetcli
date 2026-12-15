use super::*;

impl ConnectionManager {
    pub(crate) async fn release_session(&self, session_id: &str) -> Result<(), DbError> {
        self.release_session_internal(session_id, true).await
    }

    pub(super) async fn release_session_for_reuse(&self, session_id: &str) -> Result<(), DbError> {
        self.release_session_internal(session_id, false).await
    }

    pub(super) async fn release_session_internal(
        &self,
        session_id: &str,
        close_idle_file_connection: bool,
    ) -> Result<(), DbError> {
        // Phase 1: locate the Arc and mark the session as Closing under the
        // global write lock. Closing blocks new get_session_connection callers
        // and prevents try_acquire_session from claiming a stale connection
        // before verify_and_sync_database has run.
        let (arc, config_id, should_close) = {
            let mut sessions = self.sessions.write().await;
            let mut found: Option<(Arc<AsyncMutex<ConnectionSession>>, String, bool)> = None;

            for (config_id, list) in sessions.iter_mut() {
                let Some(pos) = list.iter().position(|s| {
                    s.try_lock()
                        .map(|g| g.session_id == session_id)
                        .unwrap_or(false)
                }) else {
                    continue;
                };
                let arc = Arc::clone(&list[pos]);
                // A second try_lock on the same Arc from the same task is
                // guaranteed to succeed (no reentrancy on tokio Mutex and we
                // already dropped the first peek guard). If it fails the
                // session is being concurrently released/closed — treat as
                // idempotent and let the closer win.
                let mut guard = match arc.try_lock() {
                    Ok(g) => g,
                    Err(_) => return Ok(()),
                };
                if guard.state != SessionState::Active {
                    // Already closing/closed: idempotent release.
                    drop(guard);
                    return Ok(());
                }
                guard.state = SessionState::Closing;
                let needs_close = guard.close_on_release && close_idle_file_connection;
                drop(guard);
                found = Some((arc, config_id.clone(), needs_close));
                break;
            }
            match found {
                Some(pair) => pair,
                None => return Err(DbError::SessionNotFound(session_id.to_string())),
            }
        };
        // Global write lock dropped here.

        // Phase 2: run verify_and_sync_database outside any global lock.
        let verify_result = {
            let mut guard = arc.lock().await;
            guard.verify_and_sync_database().await
        };

        // Phase 3: decide close vs reuse, update the map.
        if let Err(e) = verify_result {
            // 可观测性：递增 verify 失败计数（Round 28）
            let prev_count = self.verify_failure_count.fetch_add(1, Ordering::Relaxed);
            warn!(
                session_id = %session_id,
                verify_failure_count = prev_count + 1,
                "Session {} database check failed, closing connection: {e}",
                session_id
            );
            // Remove the now-closing session from the map (if still present)
            // and disconnect it. Other sessions in the same config stay.
            {
                let mut sessions = self.sessions.write().await;
                if let Some(list) = sessions.get_mut(&config_id) {
                    list.retain(|s| {
                        s.try_lock()
                            .map(|g| g.session_id != session_id)
                            .unwrap_or(true)
                    });
                }
            }
            let mut guard = arc.lock().await;
            guard.close().await;
            // verify 失败时**吞掉错误**返回 Ok：清理目标（关闭连接、
            // 从 map 移除）已达成，错误属运维诊断信息（日志/metric 的职责），
            // 不是 release 操作本身的失败。调用方无法处置此错误——重试
            // session 已不存在；回滚业务早已提交——只会成为误报。
            // 与 Drop 兜底路径行为一致（Drop 也只能日志吞掉）。
            return Ok(());
        }

        if should_close {
            // Remove from the map and close the connection.
            {
                let mut sessions = self.sessions.write().await;
                if let Some(list) = sessions.get_mut(&config_id) {
                    list.retain(|s| {
                        s.try_lock()
                            .map(|g| g.session_id != session_id)
                            .unwrap_or(true)
                    });
                }
            }
            let mut guard = arc.lock().await;
            guard.close().await;
            return Ok(());
        }

        // Reuse: re-activate and mark idle. If the session was already
        // removed (e.g. by concurrent cleanup), close it instead.
        {
            let sessions = self.sessions.read().await;
            let still_present = sessions
                .get(&config_id)
                .map(|list| {
                    list.iter().any(|s| {
                        s.try_lock()
                            .map(|g| g.session_id == session_id)
                            .unwrap_or(false)
                    })
                })
                .unwrap_or(false);
            if !still_present {
                drop(sessions);
                let mut guard = arc.lock().await;
                guard.close().await;
                return Ok(());
            }
        }
        let mut guard = arc.lock().await;
        // Phase 3: best-effort rollback before returning session to pool.
        // 防止未提交事务状态泄漏到下一个使用者（脏连接复用）。
        // 失败仅 warn，不阻塞 release（连接可能已损坏或不支持 ROLLBACK）。
        if let Err(e) = guard.connection.rollback_if_active().await {
            warn!(
                "Best-effort rollback failed for session {}: {} — releasing anyway",
                session_id, e
            );
        }
        guard.state = SessionState::Active;
        guard.release();
        debug!("Session {} released", session_id);
        Ok(())
    }

    /// Close a specific session
    pub(crate) async fn close_session(&self, session_id: &str) -> Result<(), DbError> {
        // Phase 1: locate the Arc and mark Closing under the global write lock.
        let (arc, config_id) = {
            let mut sessions = self.sessions.write().await;
            let mut found: Option<(Arc<AsyncMutex<ConnectionSession>>, String)> = None;
            for (config_id, list) in sessions.iter_mut() {
                let Some(pos) = list.iter().position(|s| {
                    s.try_lock()
                        .map(|g| g.session_id == session_id)
                        .unwrap_or(false)
                }) else {
                    continue;
                };
                let arc = Arc::clone(&list[pos]);
                if let Ok(mut guard) = arc.try_lock() {
                    if guard.state == SessionState::Closed {
                        drop(guard);
                        return Ok(());
                    }
                    guard.state = SessionState::Closing;
                }
                // Whether or not try_lock succeeded, the session must be
                // removed from the map so no new caller can claim it.
                list.remove(pos);
                found = Some((arc, config_id.clone()));
                break;
            }
            match found {
                Some(pair) => pair,
                None => return Err(DbError::SessionNotFound(session_id.to_string())),
            }
        };

        // Phase 2: drop the global lock, then close outside.
        let mut guard = arc.lock().await;
        guard.close().await;
        // Cleanup empty config entry.
        {
            let mut sessions = self.sessions.write().await;
            if let Some(list) = sessions.get(&config_id) {
                if list.is_empty() {
                    sessions.remove(&config_id);
                }
            }
        }
        Ok(())
    }
}
