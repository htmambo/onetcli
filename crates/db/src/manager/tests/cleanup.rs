use super::*;

#[test]
fn guard_release_state_idle_default() {
    let manager = ConnectionManager::new();
    let guard = SessionGuard {
        manager,
        state: GuardReleaseState::Idle,
    };
    assert_eq!(GuardReleaseState::Idle, *guard.release_state());
}

#[test]
fn guard_release_state_pending_after_new() {
    let manager = ConnectionManager::new();
    let guard = SessionGuard::new(
        manager,
        "state-test:session:1".to_string(),
        SessionReleaseAction::ReleaseForReuse,
    );
    assert_eq!(
        GuardReleaseState::Pending {
            id: "state-test:session:1".to_string(),
            action: SessionReleaseAction::ReleaseForReuse,
        },
        *guard.release_state()
    );
}

/// finish Ok 路径：Pending → Released（session 清空 + last_release_id 记录）
#[tokio::test]
async fn guard_release_state_released_after_finish() {
    let manager = ConnectionManager::new();
    let mut guard = SessionGuard::new(
        manager,
        "state-finish:session:1".to_string(),
        SessionReleaseAction::Release,
    );
    set_test_release_result(Ok(()));
    guard.finish().await;
    assert_eq!(
        GuardReleaseState::Released {
            id: "state-finish:session:1".to_string(),
        },
        *guard.release_state()
    );
}

/// finish Err 路径：仍为 Pending，且 action 已降级（RfR → Close），
/// 保留 Drop 兜底——这正是枚举化要钉死的"Pending 未完成"语义。
#[tokio::test]
async fn guard_release_state_pending_preserved_after_finish_err() {
    let manager = ConnectionManager::new();
    let mut guard = SessionGuard::new(
        manager,
        "state-err:session:1".to_string(),
        SessionReleaseAction::ReleaseForReuse,
    );
    set_test_release_result(Err(DbError::connection("simulated failure")));
    guard.finish().await;
    assert_eq!(
        GuardReleaseState::Pending {
            id: "state-err:session:1".to_string(),
            action: SessionReleaseAction::Close,
        },
        *guard.release_state()
    );
}

/// 三变体派生映射的 round-trip 钉死：字段组合 ↔ 状态一一对应。
#[test]
fn guard_release_state_maps_all_field_combinations() {
    let manager = ConnectionManager::new();
    let mk = |state| SessionGuard {
        manager: manager.clone(),
        state,
    };
    assert_eq!(
        GuardReleaseState::Idle,
        *mk(GuardReleaseState::Idle).release_state()
    );
    assert_eq!(
        GuardReleaseState::Pending {
            id: "a".to_string(),
            action: SessionReleaseAction::Close,
        },
        *mk(GuardReleaseState::Pending {
            id: "a".to_string(),
            action: SessionReleaseAction::Close,
        })
        .release_state()
    );
    assert_eq!(
        GuardReleaseState::Released {
            id: "b".to_string(),
        },
        *mk(GuardReleaseState::Released {
            id: "b".to_string(),
        })
        .release_state()
    );
}

#[test]
fn results_may_have_written_纯查询返回false() {
    let results = vec![SqlResult::Query(QueryResult {
        sql: "SELECT 1".to_string(),
        columns: vec![],
        column_meta: vec![],
        rows: vec![],
        elapsed_ms: 1,
        truncated: false,
    })];
    assert!(!results_may_have_written(&results));
}

/// 出现写语句或错误语句时按"可能写入"处理
#[test]
fn results_may_have_written_写语句与错误返回true() {
    let exec = vec![SqlResult::Exec(ExecResult {
        sql: "UPDATE t SET a = 1".to_string(),
        rows_affected: 1,
        elapsed_ms: 1,
        message: None,
    })];
    assert!(results_may_have_written(&exec));

    let error = vec![SqlResult::Error(SqlErrorInfo {
        sql: "INSERT INTO t VALUES (1)".to_string(),
        message: "违反约束".to_string(),
    })];
    assert!(results_may_have_written(&error));
}
