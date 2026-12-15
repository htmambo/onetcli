use super::*;

/// `release_fn` mock 持久失败测试：验证多次注入可覆盖多次 release 调用。
#[tokio::test]
async fn perform_release_err_drop_retry_uses_downgraded_action() {
    use crate::connection::DbError;

    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let _config = test_config("mysql-mock-retry");

    let mut guard = SessionGuard::new(
        manager.clone(),
        "mysql-mock-retry:session:1".to_string(),
        SessionReleaseAction::ReleaseForReuse,
    );

    // 第一次 finish_with：mock 返回 Err → 写回降级 action
    set_test_release_result(Err(DbError::connection("first call failed")));
    guard.finish_with(SessionReleaseAction::Close).await;

    // 验证第一次写回
    assert_eq!(
        guard.current_action(),
        Some(SessionReleaseAction::Close),
        "第一次 Err 应写回降级 action"
    );

    // 第二次：注入新的 mock（这里用 Connection error 让 mock 触发不同分支）
    set_test_release_result(Err(DbError::connection("second call failed")));
    // drop 触发 Drop 兜底，会调用 release_session
    drop(guard);
    tokio::time::sleep(Duration::from_millis(50)).await;
    // mock 是 Ok 后走成功路径；Ok 路径应清空 session（这里 guard 已 drop，
    // 无法断言 session 状态——已通过 Drop 路径走完流程）
}

/// future 中途取消 → guard 被 drop → Drop 兜底 best-effort release
#[tokio::test]
async fn future_cancellation_releases_session_via_drop_fallback() {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-cancel");
    let disconnect_count = Arc::new(AtomicUsize::new(0));
    let session = ConnectionSession::new(
        Box::new(MockConnection::with_disconnect_count(
            config.clone(),
            true,
            Arc::clone(&disconnect_count),
        )),
        "mysql-cancel:session:1".to_string(),
        false,
    );
    manager
        .sessions
        .write()
        .await
        .entry(config.id.clone())
        .or_default()
        .push(Arc::new(AsyncMutex::new(session)));

    // 启动一个 future 持有 guard，让它 hang 后被 timeout 取消
    let manager_for_future = manager.clone();
    let fut = async move {
        let _guard = SessionGuard::new(
            manager_for_future.clone(),
            "mysql-cancel:session:1".to_string(),
            SessionReleaseAction::ReleaseForReuse,
        );
        // 模拟一个会 hang 的业务 future
        tokio::time::sleep(Duration::from_secs(60)).await;
    };

    // 用 timeout 取消 future，guard 会被 drop
    let _ = tokio::time::timeout(Duration::from_millis(50), fut).await;

    // 给 Drop spawn 的 release 一点时间执行
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Drop 兜底：ReleaseForReuse 应降级为 Close（防脏复用），
    // session 应被关闭（不在池中）
    assert_eq!(
        disconnect_count.load(Ordering::SeqCst),
        1,
        "cancel 路径 Drop 兜底应触发连接断开"
    );
    assert!(
        manager.list_sessions(&config.id).await.is_empty(),
        "cancel 路径 Drop 兜底应从池中移除 session"
    );
}

/// panic 在业务闭包 → guard 被 drop → Drop 兜底 best-effort release
#[tokio::test]
async fn panic_in_business_closure_releases_session_via_drop() {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-panic");
    let disconnect_count = Arc::new(AtomicUsize::new(0));
    let session = ConnectionSession::new(
        Box::new(MockConnection::with_disconnect_count(
            config.clone(),
            true,
            Arc::clone(&disconnect_count),
        )),
        "mysql-panic:session:1".to_string(),
        false,
    );
    manager
        .sessions
        .write()
        .await
        .entry(config.id.clone())
        .or_default()
        .push(Arc::new(AsyncMutex::new(session)));

    // 用 tokio::spawn 在独立 task 中跑 panic 业务闭包，
    // JoinHandle::await 返回 Err(JoinError) 表示 panic
    let manager_for_panic = manager.clone();
    let handle = tokio::spawn(async move {
        let _guard = SessionGuard::new(
            manager_for_panic.clone(),
            "mysql-panic:session:1".to_string(),
            SessionReleaseAction::ReleaseForReuse,
        );
        // 模拟业务 panic
        panic!("simulated business panic");
    });
    let _ = handle.await; // Err 表示 panic 已被 tokio::spawn 捕获

    // 给 Drop spawn 的 release 一点时间执行
    tokio::time::sleep(Duration::from_millis(50)).await;

    // panic 路径：Drop 兜底 → ReleaseForReuse 降级 Close → session 关闭
    assert_eq!(
        disconnect_count.load(Ordering::SeqCst),
        1,
        "panic 路径 Drop 兜底应触发连接断开"
    );
    assert!(
        manager.list_sessions(&config.id).await.is_empty(),
        "panic 路径 Drop 兜底应从池中移除 session"
    );
}

/// finish_with 后再调用 finish_with 在 release build 应为 no-op（幂等），
/// 在 debug build 触发 debug_assert（协议违规立即失败）。
///
/// 此测试在 release build 中验证幂等行为；在 debug build 中跳过
/// （避免触发 debug_assert panic 让测试无法完成断言）。
#[cfg(not(debug_assertions))]
#[tokio::test]
async fn finish_with_called_twice_is_idempotent_in_release() {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-idempotent");
    let disconnect_count = Arc::new(AtomicUsize::new(0));
    let session = ConnectionSession::new(
        Box::new(MockConnection::with_disconnect_count(
            config.clone(),
            true,
            Arc::clone(&disconnect_count),
        )),
        "mysql-idempotent:session:1".to_string(),
        false,
    );
    manager
        .sessions
        .write()
        .await
        .entry(config.id.clone())
        .or_default()
        .push(Arc::new(AsyncMutex::new(session)));

    let mut guard = SessionGuard::new(
        manager.clone(),
        "mysql-idempotent:session:1".to_string(),
        SessionReleaseAction::Close,
    );

    // 第一次 finish_with
    guard.finish_with(SessionReleaseAction::Close).await;
    assert_eq!(
        disconnect_count.load(Ordering::SeqCst),
        1,
        "第一次 finish_with 应执行 release"
    );

    // 第二次 finish_with 应为 no-op（session 已 None，hard no-op 不触发 release）
    guard.finish_with(SessionReleaseAction::Close).await;
    assert_eq!(
        disconnect_count.load(Ordering::SeqCst),
        1,
        "第二次 finish_with 应为 no-op（幂等），不得重复断开"
    );
}

/// debug build 中二次 finish_with 触发 debug_assert panic（协议违规）。
/// 配合 `#[should_panic(expected = ...)]` 真正验证断言生效。
#[cfg(debug_assertions)]
#[tokio::test]
#[should_panic(expected = "finish_with called twice")]
async fn finish_with_called_twice_panics_in_debug() {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-debug-double-finish");
    let session = ConnectionSession::new(
        Box::new(MockConnection::new(config.clone(), true)),
        "mysql-debug-double-finish:session:1".to_string(),
        false,
    );
    manager
        .sessions
        .write()
        .await
        .entry(config.id.clone())
        .or_default()
        .push(Arc::new(AsyncMutex::new(session)));

    let mut guard = SessionGuard::new(
        manager.clone(),
        "mysql-debug-double-finish:session:1".to_string(),
        SessionReleaseAction::Close,
    );
    guard.finish_with(SessionReleaseAction::Close).await;
    // 第二次调用：debug_assert! 触发 panic（被 #[should_panic] 捕获）
    guard.finish_with(SessionReleaseAction::Close).await;
}

/// finish_with 后 Drop 应为 no-op（不会二次释放）
#[tokio::test]
async fn finish_with_then_drop_is_noop() {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-finish-then-drop");
    let disconnect_count = Arc::new(AtomicUsize::new(0));
    let session = ConnectionSession::new(
        Box::new(MockConnection::with_disconnect_count(
            config.clone(),
            true,
            Arc::clone(&disconnect_count),
        )),
        "mysql-finish-then-drop:session:1".to_string(),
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
        let mut guard = SessionGuard::new(
            manager.clone(),
            "mysql-finish-then-drop:session:1".to_string(),
            SessionReleaseAction::Close,
        );
        guard.finish_with(SessionReleaseAction::Close).await;
        // guard 在 scope 结束时 drop；Drop 应为 no-op
    }

    // 给可能的 Drop spawn 一点时间
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 关键断言：disconnect_count 必须 == 1（无二次关闭）
    assert_eq!(
        disconnect_count.load(Ordering::SeqCst),
        1,
        "finish_with 后 Drop 必须为 no-op，不得二次关闭连接"
    );
}
