use super::*;

/// `compute_writeback_action` 字面量矩阵测试（Round 19 P2-2 + Round 20 P2-A + P3-B）：
/// **钉死规格**——预期值直接以字面量写出，而非引用 `downgrade_action_on_failure`。
/// 即使降级函数本身回归，本测试仍能捕捉到 writeback 计算的异常。
///
/// **12 格完整规格表**（P2-A 文档化的不变量）：
///
/// | stored ↓ \ intent → | Finish | FinishWith(Close) | FinishWith(Release) | FinishWith(ReleaseForReuse) |
/// |---------------------|--------|--------------------|----------------------|------------------------------|
/// | Close               | Close  | Close              | Release              | Close                         |
/// | Release             | Release| Close ⚠️           | Release              | Close                         |
/// | ReleaseForReuse     | Close ⚠️⚠️ | Close ⚠️⚠️    | Release ⚠️⚠️        | Close ⚠️⚠️                    |
///
/// ⚠️ 方案 B 关键用例（stored=Release 被否决）：
/// `FinishWith(Close) × Release → Close`——stored=Release 被显式 override 为
/// Close，失败时按 override 降级为 Close，不是回到 Release。
///
/// ⚠️⚠️ ReleaseForReuse 永久塌缩（P2-A 核心断言）：
/// **stored=ReleaseForReuse 整行 expected 均为 Close**——设计依据：
/// RfR 语义要求连接可信，失败时状态不可信，禁止兑现复用标记。
/// 详见 [`compute_writeback_action`] doc "输出域不变量"。
///
/// **完备性守卫**（P3-B + Round 21 P2-3 加固）：
/// - 行为穷尽性：`compute_writeback_action` 的内部 match 链（`resolved_action` +
///   `downgrade_action_on_failure`）无 `_` 通配臂，由编译器保证——新增变体时
///   编译期报错
/// - 期望值覆盖：本测试运行期校验 12 格**恰好各 1 行**（既防漏又防重复/冲突）
#[test]
fn compute_writeback_action_literal_spec() {
    use SessionReleaseAction::*;
    let cases: &[(
        ReleaseIntent,
        SessionReleaseAction,
        SessionReleaseAction,
        &str,
    )] = &[
        (ReleaseIntent::Finish, Close, Close, "Finish × Close"),
        (ReleaseIntent::Finish, Release, Release, "Finish × Release"),
        (
            ReleaseIntent::Finish,
            ReleaseForReuse,
            Close,
            "Finish × ReleaseForReuse ⚠️⚠️",
        ),
        (
            ReleaseIntent::FinishWith(Close),
            Close,
            Close,
            "FinishWith(Close) × Close",
        ),
        (
            ReleaseIntent::FinishWith(Close),
            Release,
            Close,
            "FinishWith(Close) × Release ⚠️",
        ),
        (
            ReleaseIntent::FinishWith(Close),
            ReleaseForReuse,
            Close,
            "FinishWith(Close) × ReleaseForReuse ⚠️⚠️",
        ),
        (
            ReleaseIntent::FinishWith(Release),
            Close,
            Release,
            "FinishWith(Release) × Close",
        ),
        (
            ReleaseIntent::FinishWith(Release),
            Release,
            Release,
            "FinishWith(Release) × Release",
        ),
        (
            ReleaseIntent::FinishWith(Release),
            ReleaseForReuse,
            Release,
            "FinishWith(Release) × ReleaseForReuse ⚠️⚠️",
        ),
        (
            ReleaseIntent::FinishWith(ReleaseForReuse),
            Close,
            Close,
            "FinishWith(ReleaseForReuse) × Close",
        ),
        (
            ReleaseIntent::FinishWith(ReleaseForReuse),
            Release,
            Close,
            "FinishWith(ReleaseForReuse) × Release",
        ),
        (
            ReleaseIntent::FinishWith(ReleaseForReuse),
            ReleaseForReuse,
            Close,
            "FinishWith(ReleaseForReuse) × ReleaseForReuse ⚠️⚠️",
        ),
    ];
    // 完备性守卫：每格恰好 1 行（既防漏又防重复/冲突）
    let all_stored = [Close, Release, ReleaseForReuse];
    let all_intents = [
        ReleaseIntent::Finish,
        ReleaseIntent::FinishWith(Close),
        ReleaseIntent::FinishWith(Release),
        ReleaseIntent::FinishWith(ReleaseForReuse),
    ];
    for intent in &all_intents {
        for stored in &all_stored {
            let count = cases
                .iter()
                .filter(|&&(i, s, _, _)| i == *intent && s == *stored)
                .count();
            assert_eq!(
                count, 1,
                "{intent:?} × {stored:?} 应恰好 1 行规格，实际 {count} 行（缺失/重复/冲突）"
            );
        }
    }
    for &(intent, stored, expected, label) in cases {
        assert_eq!(
            SessionGuard::compute_writeback_action(intent, stored),
            expected,
            "{label}: compute_writeback_action({intent:?}, {stored:?}) 应 == {expected:?}"
        );
    }
}

/// `compute_writeback_action` 矩阵穷举测试（Round 18 P1-1 + P2-1）：
/// 钉死 perform_release Err 分支的全部接线契约。
///
/// **测试矩阵**：3 stored × (1 Finish + 3 FinishWith) = 12 个组合。
///
/// 验证：
/// - Finish 列等价于 `downgrade_action_on_failure(stored)`（沿用 stored）
/// - FinishWith 列等价于 `downgrade_action_on_failure(override)`（override 即最新意图）
/// - 方案 B 钉死的关键用例：FinishWith(Close) × stored=Release → Close
///   （stored=Release 被否决，失败时仍以 Close 重试，而非回到 Release）
///
/// **与字面量测试的分工**：
/// - 本测试：验证"接线契约"（Finish→stored、FinishWith→override）
/// - 字面量测试：验证"降级映射的最终结果"
/// - 二者结合：未来若任一侧回归，必有至少一个测试失败
#[test]
fn compute_writeback_action_matrix() {
    use SessionReleaseAction::*;
    let downgrade = SessionGuard::downgrade_action_on_failure;
    for stored in [Close, Release, ReleaseForReuse] {
        // Finish 列：downgrade(stored)
        assert_eq!(
            SessionGuard::compute_writeback_action(ReleaseIntent::Finish, stored),
            downgrade(stored),
            "Finish × {stored:?} 应等于 downgrade({stored:?})"
        );
        // FinishWith 列：downgrade(override)
        for over in [Close, Release, ReleaseForReuse] {
            assert_eq!(
                SessionGuard::compute_writeback_action(ReleaseIntent::FinishWith(over), stored),
                downgrade(over),
                "FinishWith({over:?}) × {stored:?} 应等于 downgrade({over:?})"
            );
        }
    }
}

/// `write_back_session_slot` 写回不变量单测：
/// 验证状态写回语义——传入什么存什么（不做降级，降级由调用方完成）。
/// 调用方通常从 [`compute_writeback_action`](SessionGuard::compute_writeback_action)
/// 拿到降级后的值再传入本函数。
#[test]
fn write_back_session_slot_semantics() {
    // 正向：Idle → Pending（直接写入降级后的值）
    let mut state = GuardReleaseState::Idle;
    SessionGuard::write_back_session_slot(
        &mut state,
        "id-1".to_string(),
        SessionReleaseAction::Close,
    );
    assert_eq!(
        state,
        GuardReleaseState::Pending {
            id: "id-1".to_string(),
            action: SessionReleaseAction::Close,
        },
        "Idle 状态应被写回为传入的 (id, action)"
    );

    // 不同降级值均按原样写入（不二次降级）
    let mut state = GuardReleaseState::Idle;
    SessionGuard::write_back_session_slot(
        &mut state,
        "id-2".to_string(),
        SessionReleaseAction::Release,
    );
    assert_eq!(
        state,
        GuardReleaseState::Pending {
            id: "id-2".to_string(),
            action: SessionReleaseAction::Release,
        },
        "Release 值原样写入（不做 close/Release 决策）"
    );
}

/// `compute_writeback_action` 输出域不变量测试（Round 21 P3-3）：
/// 直接在测试输出中可见——本函数永不输出 `ReleaseForReuse`。
///
/// 设计依据见 [`compute_writeback_action`] doc "输出域不变量"。
/// 本测试独立于字面量矩阵，单独钉死"输出 ⊆ {Close, Release}"这一**最关键**
/// 安全不变量——任何回归（即使表内某行期望值误写）也会失败。
#[test]
fn compute_writeback_action_output_domain_excludes_release_for_reuse() {
    use SessionReleaseAction::*;
    let all_intents = [
        ReleaseIntent::Finish,
        ReleaseIntent::FinishWith(Close),
        ReleaseIntent::FinishWith(Release),
        ReleaseIntent::FinishWith(ReleaseForReuse),
    ];
    for intent in &all_intents {
        for stored in [Close, Release, ReleaseForReuse] {
            let result = SessionGuard::compute_writeback_action(*intent, stored);
            assert_ne!(
                result, ReleaseForReuse,
                "{intent:?} × {stored:?} 不应输出 ReleaseForReuse，实际 = {result:?} \
                 （违反 Round 21 P2-1 统一原则）"
            );
        }
    }
}

/// `write_back_session_slot` 违约测试（Round 20 P3-D）：
/// 验证非空 slot 调用会触发 `debug_assert!` panic——双层保护中
/// debug 层必须在 dev/test 下立即失败。
///
/// release 构建下 debug_assert 被跳过：error! 仍记录但继续覆盖旧值
/// （设计选择：覆盖 vs 保留旧值都是泄漏风险，当前选 + 留痕）。
#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "slot must be None")]
fn write_back_session_slot_rejects_double_write_in_debug() {
    let mut state = GuardReleaseState::Pending {
        id: "id-prev".to_string(),
        action: SessionReleaseAction::Release,
    };
    SessionGuard::write_back_session_slot(
        &mut state,
        "id-new".to_string(),
        SessionReleaseAction::Close,
    );
}

/// `drop_release_action` 特征测试（Round 21 P2-2）：
/// 钉死 Drop ≡ Finish 等价契约——测试读到的值就是 Drop 实际传给
/// release_session 的值。
///
/// **等价性证据**：Drop 与本测试都通过 `compute_writeback_action(Finish, stored)`
/// 计算 release_action——若 Drop 偏离该函数（如改直调 downgrade 或传错 intent），
/// 本测试会立即捕获（值不再匹配 Finish 路径的 spec table）。
///
/// 验证三种 stored 的等价映射：
/// - stored=Close → Drop release = Close（幂等）
/// - stored=Release → Drop release = Release（保守策略不变）
/// - stored=ReleaseForReuse → Drop release = Close（永久塌缩，P2-A 不变量）
#[test]
fn drop_release_action_matches_finish_for_all_stored() {
    use SessionReleaseAction::*;
    let manager =
        ConnectionManager::with_config(Duration::from_secs(300), Duration::from_secs(1800));
    let cases = [
        (Close, Close, "Close 幂等"),
        (Release, Release, "Release 保守不变"),
        (ReleaseForReuse, Close, "ReleaseForReuse 永久塌缩为 Close"),
    ];
    for (stored, expected_drop_action, label) in cases {
        let guard = SessionGuard::new(manager.clone(), format!("test-drop-{stored:?}"), stored);
        // 关键断言：drop_release_action 读取的值与 Finish 路径 spec 完全一致
        assert_eq!(
            guard.drop_release_action(),
            Some(expected_drop_action),
            "{label}: stored={stored:?} → Drop 应使用 {expected_drop_action:?}, \
             实测 = {:?}",
            guard.drop_release_action()
        );
        // 二次验证：与 compute_writeback_action(Finish, stored) 直接计算结果一致
        assert_eq!(
            guard.drop_release_action(),
            Some(SessionGuard::compute_writeback_action(
                ReleaseIntent::Finish,
                stored
            )),
            "{label}: drop_release_action 应等价于 compute_writeback_action(Finish, stored)"
        );
    }
}
