use super::*;

impl ConnectionManager {
    /// Remove all sessions for a connection config
    pub async fn remove_all_sessions(&self, config_id: &str) {
        // Phase 1: take the whole Vec of Arcs out of the map.
        let arcs: Vec<Arc<AsyncMutex<ConnectionSession>>> = {
            let mut sessions = self.sessions.write().await;
            sessions.remove(config_id).unwrap_or_default()
        };
        if arcs.is_empty() {
            return;
        }
        info!("Closing {} sessions for config: {}", arcs.len(), config_id);
        // Phase 2: mark each as Closing, then close outside the global lock.
        for arc in &arcs {
            if let Ok(mut g) = arc.try_lock() {
                if g.state == SessionState::Active {
                    g.state = SessionState::Closing;
                }
            }
        }
        for arc in arcs {
            let mut guard = arc.lock().await;
            guard.close().await;
        }
    }

    /// Clean up expired sessions
    pub(super) async fn cleanup_expired_sessions(&self) {
        let idle_timeout = self.idle_timeout;
        let max_lifetime = self.max_lifetime;

        // Phase 0（Round 30）：优先清理泄漏 session（Drop 在无 runtime 内时标记）
        let leaked_cleaned = self.cleanup_leaked_sessions().await;
        if leaked_cleaned > 0 {
            info!(
                "Cleanup: removed {} leaked session(s) (Drop'd outside tokio runtime)",
                leaked_cleaned
            );
        }

        // Phase 1: collect expired Arcs and remove them from the map.
        let to_close: Vec<(String, Arc<AsyncMutex<ConnectionSession>>)> = {
            let mut sessions = self.sessions.write().await;
            let mut collected: Vec<(String, Arc<AsyncMutex<ConnectionSession>>)> = Vec::new();
            for (config_id, list) in sessions.iter_mut() {
                let mut i = 0;
                while i < list.len() {
                    let expired = {
                        if let Ok(guard) = list[i].try_lock() {
                            guard.is_expired(idle_timeout)
                                || guard.is_lifetime_expired(max_lifetime)
                        } else {
                            false
                        }
                    };
                    if expired {
                        let arc = list.remove(i);
                        if let Ok(mut g) = arc.try_lock() {
                            g.state = SessionState::Closing;
                        }
                        collected.push((config_id.clone(), arc));
                    } else {
                        i += 1;
                    }
                }
            }
            sessions.retain(|_, list| !list.is_empty());
            collected
        };

        // Phase 2: close each outside the global lock.
        for (config_id, arc) in to_close {
            let mut guard = arc.lock().await;
            warn!(
                "Closing expired session {} for config {} (in_use: {}, idle: {}s, lifetime: {}s)",
                guard.session_id,
                config_id,
                guard.in_use,
                guard.last_active.elapsed().as_secs(),
                guard.created_at.elapsed().as_secs()
            );
            guard.close().await;
        }

        // 记录当前剩余会话数，便于监控资源占用
        let sessions = self.sessions.read().await;
        let total: usize = sessions.values().map(|l| l.len()).sum();
        let in_use: usize = sessions
            .values()
            .flat_map(|l| l.iter())
            .filter_map(|s| s.try_lock().ok())
            .filter(|g| g.in_use)
            .count();
        tracing::debug!(
            "连接池清理完成：剩余会话 {}（其中使用中 {}）",
            total,
            in_use
        );
    }
}
