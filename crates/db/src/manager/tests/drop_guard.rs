use super::*;

/// Drop 兜底对 ReleaseForReuse 的降级路径（Round 7 P1-1 修复验证）
///
/// 场景：guard 持有 ReleaseForReuse 复用意图，但 panic/cancel 导致
/// finish 完全未调用 → Drop 必须将 action 降级为 Close，**禁止脏会话
/// 复用进池**。
#[tokio::test]
async fn drop_without_finish_with_reuse_intent_downgrades_to_close() {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-drop-reuse-downgrade");
    let disconnect_count = Arc::new(AtomicUsize::new(0));
    let session = ConnectionSession::new(
        Box::new(MockConnection::with_disconnect_count(
            config.clone(),
            true,
            Arc::clone(&disconnect_count),
        )),
        "mysql-drop-reuse-downgrade:session:1".to_string(),
        false,
    );
    manager
        .sessions
        .write()
        .await
        .entry(config.id.clone())
        .or_default()
        .push(Arc::new(AsyncMutex::new(session)));

    {
        let _guard = SessionGuard::new(
            manager.clone(),
            "mysql-drop-reuse-downgrade:session:1".to_string(),
            SessionReleaseAction::ReleaseForReuse, // 复用意图
        );
        // 故意不调 finish；Drop 必须降级为 Close
    }

    // 轮询**最终可观测状态本身**（disconnect_count + list_sessions），
    // 避免轮询中间信号后再断言终态的顺序竞态。
    // 超时 5s（CI 慢机负载下 2s 偏紧）。
    // **统一时钟域**：用 `tokio::time::Instant` 与 `tokio::time::sleep`
    // 保持一致，避免 std::time 与 tokio::time 混用导致的不可预期行为
    // （paused-time 下 tokio mock 时钟被冻结，std 真实时钟继续推进，
    // deadline 判据可能虚假失效）。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let count = disconnect_count.load(Ordering::SeqCst);
        let list_empty = manager.list_sessions(&config.id).await.is_empty();
        if count >= 1 && list_empty {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "release task did not settle within 5s (count={count}, list_empty={list_empty})"
            );
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }

    // Drop 降级生效：session 不应留在池中（无脏复用）
    assert!(
        manager.list_sessions(&config.id).await.is_empty(),
        "Drop 兜底必须将 ReleaseForReuse 降级为 Close，session 不应留在池中"
    );
    assert_eq!(
        disconnect_count.load(Ordering::SeqCst),
        1,
        "Drop 降级后 Close action 必须触发连接断开"
    );
}

/// Phase 6: 多线程并发 release 竞态测试
///
/// 场景：多个 task 并发调用 `release_session_for_reuse` 同一 session，
/// 验证 release_session_internal 的 Arc 锁 + 状态检查机制无死锁/双重释放。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_release_session_for_reuse_no_double_release() -> anyhow::Result<()> {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-concurrent-release");
    let disconnect_count = Arc::new(AtomicUsize::new(0));
    let session = ConnectionSession::new(
        Box::new(MockConnection::with_disconnect_count(
            config.clone(),
            true,
            Arc::clone(&disconnect_count),
        )),
        "mysql-concurrent-release:session:1".to_string(),
        false,
    );
    manager
        .sessions
        .write()
        .await
        .entry(config.id.clone())
        .or_default()
        .push(Arc::new(AsyncMutex::new(session)));

    // 10 个 task 并发 release；helper 把 NotFound 映射为 Ok，
    // 所以所有任务最终都返回 Ok（幂等）。同时验证无死锁。
    let mut handles = Vec::new();
    for _ in 0..10 {
        let mgr = manager.clone();
        let sid = "mysql-concurrent-release:session:1".to_string();
        handles.push(tokio::spawn(async move {
            // 通过 helper（顶层 release_session 不存在，直接调用 release_session_for_reuse
            // + 局部 NotFound 处理）
            match mgr.release_session_for_reuse(&sid).await {
                Ok(()) => Ok(()),
                Err(crate::connection::DbError::SessionNotFound(_)) => Ok(()),
                Err(e) => Err(e),
            }
        }));
    }
    for h in handles {
        h.await??;
    }

    // 关键不变量：session 仍在池中（被 ReleaseForReuse 复用进池），
    // disconnect_count == 0（ReleaseForReuse 不关闭连接）。
    anyhow::ensure!(
        disconnect_count.load(Ordering::SeqCst) == 0,
        "ReleaseForReuse 不应关闭连接；多次并发 release 不应导致多重关闭"
    );
    let acquired = manager
        .get_session_connection("mysql-concurrent-release:session:1")
        .await;
    anyhow::ensure!(
        acquired.is_ok(),
        "ReleaseForReuse 后 session 应在池中可复用"
    );
    Ok(())
}

/// Phase 6: rollback_if_active 在 ReleaseForReuse 路径被调用
/// （防止未提交事务状态泄漏到下一个使用者）
#[tokio::test]
async fn release_session_for_reuse_calls_rollback_if_active() -> anyhow::Result<()> {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-reuse-rollback");

    // 计数器：跟踪 ROLLBACK 调用次数
    let rollback_count = Arc::new(AtomicUsize::new(0));
    let session = ConnectionSession::new(
        Box::new(MockConnectionWithRollback {
            config: config.clone(),
            rollback_count: Arc::clone(&rollback_count),
        }),
        "mysql-reuse-rollback:session:1".to_string(),
        false,
    );
    manager
        .sessions
        .write()
        .await
        .entry(config.id.clone())
        .or_default()
        .push(Arc::new(AsyncMutex::new(session)));

    // ReleaseForReuse 路径：rollback_if_active 应被调用 1 次
    manager
        .release_session_for_reuse("mysql-reuse-rollback:session:1")
        .await?;

    anyhow::ensure!(
        rollback_count.load(Ordering::SeqCst) == 1,
        "ReleaseForReuse 路径必须调用 rollback_if_active"
    );
    Ok(())
}

#[test]
fn leaked_session_count_initial_zero() {
    let manager = ConnectionManager::new();
    assert_eq!(0, manager.leaked_session_count());
}

#[test]
fn mark_session_leaked_sync_is_idempotent() {
    let manager = ConnectionManager::new();
    manager.mark_session_leaked_sync("leak:session:1".to_string());
    manager.mark_session_leaked_sync("leak:session:1".to_string());
    assert_eq!(1, manager.leaked_session_count());
}

/// Drop 在无 tokio runtime 时（如 std::thread 同步析构）应标记泄漏，
/// 而不是仅 warn 后等 idle timeout 兜底。
#[test]
fn drop_without_runtime_marks_leaked_session() {
    let manager = ConnectionManager::new();
    let dropped_manager = manager.clone();
    // 模拟 runtime 外析构：普通 std::thread 内 drop guard
    std::thread::spawn(move || {
        let guard = SessionGuard::new(
            dropped_manager,
            "leak-drop:session:1".to_string(),
            SessionReleaseAction::Close,
        );
        drop(guard);
    })
    .join()
    .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
    assert_eq!(1, manager.leaked_session_count());
}

/// cleanup_expired_sessions Phase 0 应优先清理被标记泄漏的 session：
/// 即使 session 未 idle 过期（刚 mark_in_use），也会被强制 close 并移出池。
#[tokio::test]
async fn cleanup_prioritizes_leaked_sessions() {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-leak-cleanup");
    let disconnect_count = Arc::new(AtomicUsize::new(0));
    let session = ConnectionSession::new(
        Box::new(MockConnection::with_disconnect_count(
            config.clone(),
            true,
            Arc::clone(&disconnect_count),
        )),
        "mysql-leak-cleanup:session:1".to_string(),
        true,
    );
    {
        let mut s = session;
        s.mark_in_use();
        manager
            .sessions
            .write()
            .await
            .entry(config.id.clone())
            .or_default()
            .push(Arc::new(AsyncMutex::new(s)));
    }

    manager.mark_session_leaked_sync("mysql-leak-cleanup:session:1".to_string());
    assert_eq!(1, manager.leaked_session_count());

    manager.cleanup_expired_sessions().await;

    assert_eq!(
        0,
        manager.leaked_session_count(),
        "泄漏标记应被 Phase 0 消费"
    );
    assert_eq!(
        1,
        disconnect_count.load(Ordering::SeqCst),
        "泄漏 session 应被强制 close（即使未 idle 过期）"
    );
    let sessions = manager.list_sessions(&config.id).await;
    assert_eq!(0, sessions.len(), "泄漏 session 应被移出池");
}

// ---- Round 31：GuardReleaseState 派生视图测试 ----
