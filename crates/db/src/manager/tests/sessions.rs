use super::*;

#[test]
fn test_db_manager_registers_mysql_plugin() -> anyhow::Result<()> {
    let plugin = DbManager::default().get_plugin(&DatabaseType::MySQL)?;

    anyhow::ensure!(plugin.name() == DatabaseType::MySQL);
    Ok(())
}

#[test]
fn test_cached_children_ready_allows_empty_children() {
    let node = DbNode::new(
        "node-id",
        "node",
        DbNodeType::Table,
        "conn-id".to_string(),
        DatabaseType::SQLite,
    )
    .with_children_loaded(true);

    assert!(GlobalDbState::cached_children_ready(&node));
}

#[test]
fn test_cached_children_ready_blocks_unloaded_children() {
    let node = DbNode::new(
        "node-id",
        "node",
        DbNodeType::Table,
        "conn-id".to_string(),
        DatabaseType::SQLite,
    );

    assert!(!GlobalDbState::cached_children_ready(&node));
}

#[tokio::test]
async fn ping_returns_error_for_sql_error_result() {
    let connection = MockConnection::new(test_config("conn1"), false);

    assert!(connection.ping().await.is_err());
}

#[tokio::test]
async fn try_acquire_session_discards_idle_session_when_ping_fails() -> anyhow::Result<()> {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("conn1");
    let session = ConnectionSession::new(
        Box::new(MockConnection::new(config.clone(), false)),
        "conn1:session:1".to_string(),
        false,
    );

    manager
        .sessions
        .write()
        .await
        .entry(config.id.clone())
        .or_default()
        .push(Arc::new(AsyncMutex::new(session)));

    let acquired = manager.try_acquire_session(&config).await?;
    let remaining = manager.list_sessions(&config.id).await;

    anyhow::ensure!(acquired.is_none());
    anyhow::ensure!(remaining.is_empty());
    Ok(())
}

#[tokio::test]
async fn release_session_closes_marked_sessions_instead_of_idling() -> anyhow::Result<()> {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let mut config = test_config("mysql-conn");
    config.database_type = DatabaseType::MySQL;
    let disconnect_count = Arc::new(AtomicUsize::new(0));
    let mut session = ConnectionSession::new(
        Box::new(MockConnection::with_disconnect_count(
            config.clone(),
            true,
            Arc::clone(&disconnect_count),
        )),
        "mysql-conn:session:1".to_string(),
        true,
    );
    session.mark_in_use();

    manager
        .sessions
        .write()
        .await
        .entry(config.id.clone())
        .or_default()
        .push(Arc::new(AsyncMutex::new(session)));

    manager.release_session("mysql-conn:session:1").await?;

    anyhow::ensure!(disconnect_count.load(Ordering::SeqCst) == 1);
    anyhow::ensure!(manager.list_sessions(&config.id).await.is_empty());
    Ok(())
}

#[tokio::test]
async fn release_session_for_reuse_keeps_transaction_session_idle() -> anyhow::Result<()> {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let mut config = test_config("mysql-transaction");
    config.database_type = DatabaseType::MySQL;
    let disconnect_count = Arc::new(AtomicUsize::new(0));
    let mut session = ConnectionSession::new(
        Box::new(MockConnection::with_disconnect_count(
            config.clone(),
            true,
            Arc::clone(&disconnect_count),
        )),
        "mysql-transaction:session:1".to_string(),
        true,
    );
    session.mark_in_use();

    manager
        .sessions
        .write()
        .await
        .entry(config.id.clone())
        .or_default()
        .push(Arc::new(AsyncMutex::new(session)));

    manager
        .release_session_for_reuse("mysql-transaction:session:1")
        .await?;

    let sessions = manager.list_sessions(&config.id).await;
    anyhow::ensure!(disconnect_count.load(Ordering::SeqCst) == 0);
    anyhow::ensure!(sessions.len() == 1);
    anyhow::ensure!(!sessions[0].in_use);
    Ok(())
}

#[tokio::test]
async fn try_acquire_session_waits_for_busy_close_on_release_session_before_returning_none()
-> anyhow::Result<()> {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let mut config = test_config("mysql-busy");
    config.database_type = DatabaseType::MySQL;
    let mut session = ConnectionSession::new(
        Box::new(MockConnection::new(config.clone(), true)),
        "mysql-busy:session:1".to_string(),
        true,
    );
    session.mark_in_use();

    manager
        .sessions
        .write()
        .await
        .entry(config.id.clone())
        .or_default()
        .push(Arc::new(AsyncMutex::new(session)));

    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let release_manager = manager.clone();
    let close_task = tokio::spawn(async move {
        release_rx.await?;
        release_manager
            .close_session("mysql-busy:session:1")
            .await?;
        Ok::<_, anyhow::Error>(())
    });

    let acquire_manager = manager.clone();
    let acquire_config = config.clone();
    let acquire_task =
        tokio::spawn(async move { acquire_manager.try_acquire_session(&acquire_config).await });

    tokio::time::sleep(Duration::from_millis(20)).await;
    anyhow::ensure!(
        !acquire_task.is_finished(),
        "busy close-on-release session should not allow opening a second physical connection"
    );

    anyhow::ensure!(release_tx.send(()).is_ok());
    close_task.await??;
    let acquired = acquire_task.await??;

    // 会话被 close 后池中无可用连接，应返回 None（而不是在 busy 时立刻 None 去开第二连接）。
    anyhow::ensure!(acquired.is_none());
    Ok(())
}
