use gpui::{App, Entity, Window};
use one_core::connection_restore::ConnectionRestoreSnapshot;
use one_core::tab_container::{TabContainer, TabContentRegistry};
use one_core::tab_persistence::load_tab_state;

/// 启动恢复产物：活动标签索引 + 待恢复连接快照。
pub struct StartupTabRestore {
    pub active_index: usize,
    pub pending_snapshot: Option<ConnectionRestoreSnapshot>,
}

/// 加载启动时标签布局，并跳过连接恢复占位标签。
///
/// 同一份已解析的 `tab_state.json` 同时用于「生成待恢复快照」与「加载标签布局」，
/// 避免启动期把大文件读取并反序列化两次。
pub fn load_startup_tabs_without_connection_restore(
    tab_container: &Entity<TabContainer>,
    registry: &TabContentRegistry,
    window: &mut Window,
    cx: &mut App,
) -> anyhow::Result<StartupTabRestore> {
    let mut state = load_tab_state()?;

    // 必须在 strip 之前生成快照：strip 会移除可恢复标签，而快照需要它们的连接信息。
    let pending_snapshot = crate::connection_restore::pending_snapshot_from_tab_state(&state);

    crate::connection_restore::strip_restorable_tabs_from_tab_state(&mut state);

    let active_index = state.active_index;
    if !state.tabs.is_empty() {
        tab_container.update(cx, |container, cx| {
            container.load(state, registry, window, cx);
        });
    }

    Ok(StartupTabRestore {
        active_index,
        pending_snapshot,
    })
}
