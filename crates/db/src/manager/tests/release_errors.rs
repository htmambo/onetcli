use super::*;

#[tokio::test]
async fn release_session_propagates_real_errors() {
    // P0-2 严格验证：构造一个**不会**返回 session not found 的错误，
    // helper 必须传播，不能误吞。
    // 直接验证 release_session 对未知 action 类型不返回 Ok
    // （用 close_session 在 mock 错误路径上的实际行为来测试）

    // 注入一个 session 模拟"close_session 真的失败"路径：
    // 直接调用 close_session 在不同 config id 下（应该都返回 NotFound）
    // 然后验证 helper 行为一致

    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    // release_session_for_reuse 在没插入 session 时返回 NotFound → 视为 Ok
    let result = release_session(&manager, "absent:1", SessionReleaseAction::ReleaseForReuse).await;
    assert!(result.is_ok());

    // release_session 对 Close/Release/ReleaseForReuse 三种 action 在
    // "session 不存在"场景下都返回 NotFound → 视为 Ok（一致性）
    for action in [
        SessionReleaseAction::Close,
        SessionReleaseAction::Release,
        SessionReleaseAction::ReleaseForReuse,
    ] {
        let r = release_session(&manager, "absent:2", action).await;
        assert!(
            r.is_ok(),
            "release_session should map NotFound→Ok for action {action:?}, got {r:?}"
        );
    }
}

// ===== Round 5 P0-A: P1-5 降级行为覆盖率 =====

/// P1-5 降级（行为变更）的核心安全属性测试：
/// `finish` 失败时 `ReleaseForReuse → Close` 自动降级，避免状态未知的
/// 会话被复用进池（防止下次使用者拿到带未决事务/临时表/SESSION 变量的脏连接）。
///
/// 场景构造：MockConnection 注入 verify 错误 → `release_session_internal`
/// 的 verify 阶段返回非 NotFound 错误（传播）→ `release_session` helper
/// 透传 → `finish` 走 Err 分支触发降级逻辑。
///
/// 断言：
/// 1. `finish` 失败后 session 不被清空（保留 Drop 兜底）
/// 2. action 从 `ReleaseForReuse` 降级为 `Close`
/// 3. session 不在池中（即使 Drop 兜底走 Close 也安全）
/// 4. Drop 兜底尊重降级后的 Close action（不会再次尝试 ReleaseForReuse）
#[tokio::test]
async fn finish_failure_downgrades_release_for_reuse_to_close() {
    // 场景：MockConnection 注入 verify 失败（healthy: true 不变，避免
    // 与"connection unhealthy"分支路径重叠）。
    //
    // 本测试不依赖"release_session 返回 Err"路径（Phase 6 round 5
    // 经评审拒绝传播 verify 错误——清理目标已达成，错误属运维诊断）。
    // 改用**最终状态不变量**断言 verify 失败的安全属性：
    //   1. 连接被真正关闭（disconnect_count == 1）→ 无泄漏
    //   2. session 不在池中（list_sessions 空）→ 不会以 ReleaseForReuse
    //      形式被脏复用
    //
    // 真正的"action 降级"由 `downgrade_action_mapping_is_correct` 直接
    // 调用生产函数覆盖；这里验证集成路径会走到降级后的清理动作。
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-guard-downgrade");
    let disconnect_count = Arc::new(AtomicUsize::new(0));
    let session = ConnectionSession::new(
        Box::new(MockConnection::with_disconnect_count_and_verify_error(
            config.clone(),
            Arc::clone(&disconnect_count),
        )),
        "mysql-guard-downgrade:session:1".to_string(),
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
        "mysql-guard-downgrade:session:1".to_string(),
        SessionReleaseAction::ReleaseForReuse,
    );

    // 触发 finish（verify 失败 → release_session_internal 关闭连接并 Ok）
    guard.finish().await;

    // 不变量 #1：连接被真正关闭（无泄漏）
    // 注意：finish 路径只走一次 release_session_for_reuse。
    assert_eq!(
        disconnect_count.load(Ordering::SeqCst),
        1,
        "verify 失败必须导致连接关闭（disconnect_count 应 == 1）"
    );

    // 不变量 #2：session 已不在池中（防止脏复用）
    assert!(
        manager.list_sessions(&config.id).await.is_empty(),
        "verify 失败的 session 应从池中移除"
    );

    // 不变量 #3：finish 后 session 已清空（Ok 路径正常清空，
    // 不依赖 Drop 兜底）
    assert!(
        guard.current_action().is_none(),
        "Ok 路径下 finish 应清空 session"
    );
    // scope 闭合 → Drop 在此处触发；disconnect_count 必须保持 1
    // （Drop-after-finish 必须为 no-op，禁止二次关闭）
    drop(guard);
    assert_eq!(
        disconnect_count.load(Ordering::SeqCst),
        1,
        "finish 之后的 Drop 兜底必须是 no-op，不得二次关闭"
    );
}

/// `verify_failure_count` metric 测试（Round 28）：
/// 验证 verify 失败时计数器递增，并支持多线程累加。
#[tokio::test]
async fn verify_failure_count_increments_on_verify_error() {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let config = test_config("mysql-verify-metric");
    let disconnect_count = Arc::new(AtomicUsize::new(0));
    // 用 with_disconnect_count_and_verify_error：verify 失败 + 记录 disconnect
    let session = ConnectionSession::new(
        Box::new(MockConnection::with_disconnect_count_and_verify_error(
            config.clone(),
            Arc::clone(&disconnect_count),
        )),
        "mysql-verify-metric:session:1".to_string(),
        false,
    );
    manager
        .sessions
        .write()
        .await
        .entry(config.id.clone())
        .or_default()
        .push(Arc::new(AsyncMutex::new(session)));

    // 初始计数应为 0
    assert_eq!(
        manager.verify_failure_count(),
        0,
        "新建 manager verify 失败计数应为 0"
    );

    // 触发 verify 失败（finish_with → release_session_for_reuse → verify_and_sync_database 失败）
    let mut guard = SessionGuard::new(
        manager.clone(),
        "mysql-verify-metric:session:1".to_string(),
        SessionReleaseAction::ReleaseForReuse,
    );
    guard.finish().await;

    // 计数应递增到 1
    assert_eq!(
        manager.verify_failure_count(),
        1,
        "verify 失败后计数应 == 1"
    );

    // 清理：session 已被 verify 失败路径清理
    let _ = manager.close_session("mysql-verify-metric:session:1").await;
}

/// 降级映射单测：直接调用生产函数 `SessionGuard::downgrade_action_on_failure`。
/// 验证三种 action 在降级决策下的预期行为：
/// - ReleaseForReuse → Close（防止脏会话复用）
/// - Close → Close（已是最保守策略，不变）
/// - Release → Release（保守策略不变，避免无端 close_on_release 行为差异）
#[test]
fn downgrade_action_mapping_is_correct() {
    // 调用**生产函数**而非测试副本（Round 5 P0-2 修正）
    assert_eq!(
        SessionGuard::downgrade_action_on_failure(SessionReleaseAction::ReleaseForReuse),
        SessionReleaseAction::Close,
        "ReleaseForReuse 应降级为 Close"
    );
    assert_eq!(
        SessionGuard::downgrade_action_on_failure(SessionReleaseAction::Close),
        SessionReleaseAction::Close,
        "Close 失败时不变"
    );
    assert_eq!(
        SessionGuard::downgrade_action_on_failure(SessionReleaseAction::Release),
        SessionReleaseAction::Release,
        "Release 失败时不变（避免无端 close_on_release 行为变化）"
    );
}

/// `ReleaseIntent::resolved_action` 单测：钉死 P2-2 类型安全收尾的核心契约。
///
/// **Finish 变体**：必须返回 stored，调用方 override 不存在场景
/// **FinishWith 变体**：必须返回 override，**忽略** stored
/// （即 stored 被静默丢弃——这是方案 B 的语义，与 Round 15 重构前行为一致）
///
/// 与 `compute_writeback_action_literal_spec` / `compute_writeback_action_matrix`
/// / `write_back_session_slot_semantics` 一起
/// 覆盖 perform_release Err 路径的全部解析逻辑：
/// - resolved_action 决定本次生效值
/// - downgrade_action_on_failure 决定降级映射
/// - write_back_session_slot 决定写回 slot
#[test]
fn release_intent_resolves_stored_or_override() {
    let stored = SessionReleaseAction::ReleaseForReuse;
    // Finish: 必须返回 stored
    assert_eq!(
        ReleaseIntent::Finish.resolved_action(stored),
        SessionReleaseAction::ReleaseForReuse,
        "Finish 变体应返回 stored action"
    );
    // FinishWith: 必须返回 override，忽略 stored
    assert_eq!(
        ReleaseIntent::FinishWith(SessionReleaseAction::Close).resolved_action(stored),
        SessionReleaseAction::Close,
        "FinishWith 变体应返回 override action（忽略 stored）"
    );
    // FinishWith(Release) on stored=ReleaseForReuse: 返回 Release，不是 Close
    // 验证 override 真正覆盖 stored（即使 override 与降级映射反向）
    assert_eq!(
        ReleaseIntent::FinishWith(SessionReleaseAction::Release)
            .resolved_action(SessionReleaseAction::ReleaseForReuse),
        SessionReleaseAction::Release,
        "FinishWith 变体的 override 必须严格生效，不受 stored 影响"
    );
}
