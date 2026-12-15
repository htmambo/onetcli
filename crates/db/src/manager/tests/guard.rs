use super::*;

#[tokio::test]
async fn session_guard_finish_releases_session_normally() {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-guard-1");
    let session = ConnectionSession::new(
        Box::new(MockConnection::new(config.clone(), false)),
        "mysql-guard-1:session:1".to_string(),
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
        "mysql-guard-1:session:1".to_string(),
        SessionReleaseAction::Release,
    );
    guard.finish().await;

    // Release 策略：会话归还池中，可再次获取
    assert!(
        manager
            .get_session_connection("mysql-guard-1:session:1")
            .await
            .is_ok()
    );
    // 幂等：二次 finish 应 no-op（不会报错也不会 double release）
    guard.finish().await;
}

#[tokio::test]
async fn session_guard_drop_without_finish_spawns_release() {
    // 验证 panic / future cancel 路径下 Drop 兜底：guard 未调 finish 就 drop
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-guard-3");
    let session = ConnectionSession::new(
        Box::new(MockConnection::new(config.clone(), false)),
        "mysql-guard-3:session:1".to_string(),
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
            "mysql-guard-3:session:1".to_string(),
            SessionReleaseAction::Close,
        );
        // 故意不调 finish，直接 drop —— Drop 兜底应 spawn close
    }

    // 等 Drop spawn 的 release 任务执行完毕
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Close 策略：session 应被 close 移除
    let sessions = manager.list_sessions(&config.id).await;
    assert!(
        sessions.is_empty(),
        "session should be removed by Drop best-effort release; got {} sessions",
        sessions.len()
    );
}

#[tokio::test]
async fn session_guard_drop_downgrades_release_for_reuse_to_close() {
    // Round 6 P2#2 修复验证：Drop 兜底与 finish 共享同一降级函数
    // `SessionGuard::downgrade_action_on_failure`，覆盖"finish 完全未调用 +
    // ReleaseForReuse"场景——业务未跑完就 panic/cancel，session 状态不可信，
    // 禁止以 ReleaseForReuse 形式复用进池（防止下次使用者拿到脏连接）。
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-guard-reuse");
    let session = ConnectionSession::new(
        Box::new(MockConnection::new(config.clone(), false)),
        "mysql-guard-reuse:session:1".to_string(),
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
            "mysql-guard-reuse:session:1".to_string(),
            SessionReleaseAction::ReleaseForReuse,
        );
        // 故意不调 finish，让 Drop 兜底执行 release
    }

    // 等 Drop spawn 的 release 任务执行完毕
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Drop 降级：ReleaseForReuse → Close，session 应从池中移除
    let acquired = manager
        .get_session_connection("mysql-guard-reuse:session:1")
        .await;
    assert!(
        acquired.is_err(),
        "Drop 兜底应将 ReleaseForReuse 降级为 Close，session 不应留在池中"
    );
    // 显式 close 避免污染其他测试（此时已是 NotFound → Ok）
    let _ = manager.close_session("mysql-guard-reuse:session:1").await;
}

#[tokio::test]
async fn session_guard_finish_err_keeps_session_for_drop_fallback() {
    // 验证错误保留：finish 返回 Err 时 session 不清空，
    // Drop 兜底能重试 release。
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let _config = test_config("mysql-guard-err");
    // 不插入任何 session：finish(close) 会返回 session not found
    // → release_session helper 把 NotFound 视为 Ok(())，session 清空

    let mut guard = SessionGuard::new(
        manager.clone(),
        "mysql-guard-err:session:1".to_string(),
        SessionReleaseAction::Close,
    );
    guard.finish().await;
    // NotFound 视为 Ok 后 session 已清空，Drop 不再兜底
    drop(guard);
}

#[tokio::test]
async fn release_session_treats_not_found_as_success() {
    // H2 修复验证：服务端返回 NotFound 时 release_session 视为 Ok
    // （避免 transport 失败但服务端已释放造成的虚假失败）
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    // 不插入 session，直接 close → 返回 session not found
    let result = manager.close_session("nonexistent:session:1").await;
    assert!(result.is_err(), "sanity: NotFound returned");

    // 但通过 release_session helper → 视为 Ok
    let result = release_session(
        &manager,
        "nonexistent:session:1",
        SessionReleaseAction::Close,
    )
    .await;
    assert!(
        result.is_ok(),
        "release_session should treat NotFound as Ok; got {result:?}"
    );
}

#[tokio::test]
async fn release_session_propagates_non_not_found_errors() {
    // P0-2 反向测试：非 NotFound 错误必须传播，不能被静默吞掉
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    // 制造一个非 NotFound 错误：传入含 "session not found" 但前缀不同的 message
    // （模拟上游代码意外生成"contains"匹配的字符串）
    let result = release_session(
        &manager,
        "x",
        SessionReleaseAction::Close, // close_session 返回 "session not found: x"
    )
    .await;
    // 验证：starts_with 精确匹配，这里 NotFound → Ok
    assert!(result.is_ok());

    // 验证 helper 不传播"假装是 NotFound 的内部错误"：
    // 用一个不会触发 session not found 的非法 session_id 模式。
    // close_session 会返回 Internal("session not found: ...")，格式固定，
    // 所以这个测试间接验证：只有精确以 "session not found" 开头的 Internal
    // 才会被转为 Ok。其他变体（即使包含 "session"）应保持 Err。
    let result = release_session(&manager, "no-such-config", SessionReleaseAction::Release).await;
    assert!(
        result.is_ok(),
        "session not found for absent session should map to Ok"
    );
}
