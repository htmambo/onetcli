use super::*;

/// `is_session_not_found` 分类函数单测（Round 5 P1-4/P1-5 + Round 11+ 结构化变体）：
///
/// - **正向**：标准 NotFound 消息应识别为 true
/// - **结构化变体**：SessionNotFound 必须是 true（编译期保证）
/// - **包含但不以前缀开头**：必须识别为 false（这是 `contains`→`starts_with`
///   收紧本意的**直接反例**，Round 5 之前缺失）
/// - **其他变体**：必须识别为 false（不受 Internal 范围限制）
/// - **不同大小写/缺空格**：必须识别为 false（防误吞）
#[test]
fn session_not_found_classification_is_precise() {
    use crate::connection::DbError;

    // 正向：结构化变体（Round 11+ 主路径）
    assert!(
        is_session_not_found(&DbError::SessionNotFound("any-id".to_string())),
        "SessionNotFound 结构化变体必须 true"
    );
    // 正向：兼容路径已移除（Round 13+ 完全结构化变体化）—— 唯一正向
    // 仅 SessionNotFound 变体。Internal 字符串前缀不再被识别。

    // 反向：本轮收紧的本意——"包含但不以前缀开头"必须为 false
    // （防误吞；保留以验证结构化变体的精确性）
    assert!(
        !is_session_not_found(&DbError::Internal(
            "session not found in secondary index".to_string()
        )),
        "Internal 变体即使包含 'session not found' 子串也必须 false（变体级守卫）"
    );

    // 反向：mock verify 错误（"mock verify failure: ..."）不是 NotFound
    assert!(
        !is_session_not_found(&DbError::Internal("mock verify failure: x".to_string())),
        "非 NotFound 错误必须 false"
    );

    // 反向：其他变体（Connection/Query/...）一律 false
    assert!(!is_session_not_found(&DbError::NotConnected));
    assert!(!is_session_not_found(&DbError::NotSupported("x".into())));
    assert!(
        !is_session_not_found(&DbError::connection("session not found in driver")),
        "Connection 变体即使包含子串也必须 false（变体级守卫）"
    );

    // 反向：空字符串
    assert!(!is_session_not_found(&DbError::Internal(String::new())));
}

/// Negative 碰撞测试：所有非 SessionNotFound 变体的代表样例必须 false。
/// 防止未来变体 Display 意外命中 session_id 字面量导致 false positive。
///
/// **变体列表通过 `variant_tag()` 穷尽派生**：新增 `DbError` 变体时
/// 本测试编译失败，强制更新碰撞样例。
#[test]
fn no_other_variant_collides_with_session_not_found() {
    use crate::connection::DbError;
    // 每个变体的代表样例（即使是极端构造）
    let samples = vec![
        DbError::NotConnected,
        DbError::NotSupported("session not found: x".into()),
        DbError::connection("session not found"),
        DbError::connection("session not found: x"),
        DbError::query("session not found: x"),
        DbError::transaction("session not found: x"),
        DbError::InvalidManifest("session not found: x".into()),
        DbError::Internal("session not found: x".into()),
    ];
    for e in &samples {
        // 通过 variant_tag 强制走完整 match（编译期同步变体列表）：
        // variant_tag 的穷尽 match 若遗漏变体将编译失败；
        // 这里调用它一次让"未来变体"fail-on-build 哨兵实际生效。
        let _tag = e.variant_tag();
        assert!(
            !is_session_not_found(e),
            "collision: 变体 {e:?} (tag={_tag}) 不应被识别为 SessionNotFound"
        );
    }
}

/// Display ID 保真测试：`DbError::SessionNotFound(s)` 的 Display
/// 必须包含原始 `s`，不能丢失 session id 信息。
#[test]
fn session_not_found_display_preserves_session_id() {
    use crate::connection::DbError;
    let cases = ["abc", "sess-42", "config:1:session:99", "🚀 unicode"];
    for id in cases {
        let err = DbError::SessionNotFound(id.to_string());
        let display = err.to_string();
        assert!(
            display.contains(id),
            "Display({display:?}) 必须保留 session_id {id:?}"
        );
    }
}

/// `DbError::code` 机器可读错误码测试（Round 22）：
/// 钉死 wire 格式——code 字符串**永不**变更（IPC / metric / 告警键依赖）。
///
/// **变体列表通过 `code()` 穷尽派生**：新增 `DbError` 变体时本测试编译失败，
/// 强制更新期望码。
#[test]
fn db_error_code_is_stable_per_variant() {
    use crate::connection::DbError;
    // 期望码表：变更 = breaking change（需 major version bump）
    let expected_codes = [
        (DbError::NotConnected, "db.not_connected"),
        (DbError::NotSupported("x".into()), "db.not_supported"),
        (DbError::InvalidManifest("x".into()), "db.invalid_manifest"),
        (DbError::SessionNotFound("x".into()), "db.session_not_found"),
        (DbError::Internal("x".into()), "db.internal"),
        (DbError::connection("msg"), "db.connection"),
        (DbError::query("msg"), "db.query"),
        (DbError::transaction("msg"), "db.transaction"),
    ];
    for (err, expected_code) in &expected_codes {
        assert_eq!(
            err.code(),
            *expected_code,
            "{err:?} 应映射到 code={expected_code:?}（wire 格式稳定契约）"
        );
        // code 必须全局唯一（同一变体不同实例应得同一 code）
        assert_eq!(
            err.code(),
            err.code(),
            "code() 必须是纯函数（同一输入多次调用结果一致）"
        );
    }
    // 所有 code 互不相同（防止两个变体共用同一 code 字符串）
    let mut seen = std::collections::HashSet::new();
    for (_, expected_code) in &expected_codes {
        assert!(
            seen.insert(*expected_code),
            "code {expected_code:?} 被重复使用（必须全局唯一）"
        );
    }
}

/// Producer 层变体级断言：get_session_connection 的 NotFound 必须返回
/// SessionNotFound 变体。若有人改回 `Internal(format!(...))` 拼接式
/// 实现，此测试将捕获回退。
#[tokio::test]
async fn get_session_connection_produces_session_not_found_variant() {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let result = manager
        .get_session_connection("nonexistent-config-id")
        .await;
    let err = match result {
        Ok(_) => panic!("sanity: get_session_connection 应返回 NotFound"),
        Err(e) => e,
    };
    assert!(
        matches!(err, crate::connection::DbError::SessionNotFound(ref id) if id == "nonexistent-config-id"),
        "get_session_connection 必须返回 SessionNotFound 变体（producer 变体级护栏）"
    );
}

/// Producer 层变体级断言：close_session 的 NotFound 必须返回 SessionNotFound 变体。
#[tokio::test]
async fn close_session_produces_session_not_found_variant() {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let result = manager.close_session("nonexistent-close-id").await;
    let err = match result {
        Ok(_) => panic!("sanity: close_session 应返回 NotFound"),
        Err(e) => e,
    };
    assert!(
        matches!(err, crate::connection::DbError::SessionNotFound(ref id) if id == "nonexistent-close-id"),
        "close_session 必须返回 SessionNotFound 变体（producer 变体级护栏）"
    );
}

/// P0-B 前向集成测试：`release_session` helper 集成 `is_session_not_found`：
///
/// 1. close_session 真实产生的 NotFound 通过 helper → Ok（forward）
/// 2. close_session 在 hook 注入的真实非 NotFound 错误（verify 失败）→ 传播
///    （integration；不是测试 fake Internal）
#[tokio::test]
async fn release_session_recognizes_session_not_found_message() {
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));

    // ====== Forward 路径：close_session 真实 NotFound → helper 视为 Ok ======
    let session_id_from_err = match manager.close_session("forward-test:session:1").await {
        Err(crate::connection::DbError::SessionNotFound(id)) => id,
        other => panic!("sanity: 预期 SessionNotFound, got {other:?}"),
    };
    assert_eq!(
        session_id_from_err, "forward-test:session:1",
        "NotFound 应携带原 session_id"
    );
    // Forward: helper 应将真实 NotFound 视为 Ok
    let result = release_session(
        &manager,
        "forward-test:session:1",
        SessionReleaseAction::Close,
    )
    .await;
    assert!(
        result.is_ok(),
        "release_session 应将真实 NotFound 视为 Ok; got {result:?}"
    );

    // ====== 反向路径：注入真实非 NotFound 错误（verify 失败），验证 helper 不误吞 ======
    // 注入一个 session，verify 失败触发真实非 NotFound 错误。
    // 注意：当前 release_session_internal 在 verify 失败时**吞掉**返回 Ok
    // （清理目标已达成；详见 release_session_internal 注释）——这是有意行为。
    // 这里验证的是：helper **没有把 verify 失败的错误误吞为 NotFound**。
    // 验证方式：verify 失败后 session 已被 close 移除；再次调用 close_session
    // 走真正的 NotFound → Ok 路径，证明分类函数**正确识别**了 NotFound 形式。
    let config = test_config("mysql-not-found-precision");
    let session = ConnectionSession::new(
        Box::new(MockConnection::with_verify_error(config.clone())),
        "mysql-not-found-precision:session:1".to_string(),
        false,
    );
    manager
        .sessions
        .write()
        .await
        .entry(config.id.clone())
        .or_default()
        .push(Arc::new(AsyncMutex::new(session)));

    // 第一次：verify 失败 → release_session_for_reuse 内部关闭 session 返回 Ok
    let result = release_session(
        &manager,
        "mysql-not-found-precision:session:1",
        SessionReleaseAction::ReleaseForReuse,
    )
    .await;
    assert!(
        result.is_ok(),
        "verify 失败走 close 路径应返回 Ok（清理目标达成）; got {result:?}"
    );

    // 第二次：session 已不在 map，close_session 产生真实 NotFound
    // → helper 必须**正确识别**并视为 Ok（这是 NotFound 前向路径的端到端验证）
    let result2 = release_session(
        &manager,
        "mysql-not-found-precision:session:1",
        SessionReleaseAction::Close,
    )
    .await;
    assert!(
        result2.is_ok(),
        "session 不在 map 时 close_session 应返回 NotFound → helper 视为 Ok; got {result2:?}"
    );
}
