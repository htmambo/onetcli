use super::*;

#[test]
fn compare_connections_sorts_by_name_ascending() {
    let mut items = vec![
        make_connection(1, "zeta", 10, 30, 2),
        make_connection(2, "alpha", 20, 10, 1),
        make_connection(3, "Beta", 30, 20, 0),
    ];

    items.sort_by(|a, b| {
        compare_connections(
            a,
            b,
            ConnectionListSortField::Name,
            ConnectionListSortOrder::Ascending,
        )
    });

    let names: Vec<_> = items.into_iter().map(|item| item.name).collect();
    assert_eq!(names, vec!["alpha", "Beta", "zeta"]);
}

#[test]
fn compare_connections_sorts_by_updated_at_descending() {
    let mut items = vec![
        make_connection(1, "alpha", 10, 100, 2),
        make_connection(2, "beta", 20, 300, 1),
        make_connection(3, "gamma", 30, 200, 0),
    ];

    items.sort_by(|a, b| {
        compare_connections(
            a,
            b,
            ConnectionListSortField::UpdatedAt,
            ConnectionListSortOrder::Descending,
        )
    });

    let ids: Vec<_> = items.into_iter().map(|item| item.id).collect();
    assert_eq!([Some(2), Some(3), Some(1)], ids.as_slice());
}

#[test]
fn compare_connections_sorts_by_created_at_ascending() {
    let mut items = vec![
        make_connection(1, "alpha", 30, 100, 2),
        make_connection(2, "beta", 10, 300, 1),
        make_connection(3, "gamma", 20, 200, 0),
    ];

    items.sort_by(|a, b| {
        compare_connections(
            a,
            b,
            ConnectionListSortField::CreatedAt,
            ConnectionListSortOrder::Ascending,
        )
    });

    let ids: Vec<_> = items.into_iter().map(|item| item.id).collect();
    assert_eq!([Some(2), Some(3), Some(1)], ids.as_slice());
}

#[test]
fn compare_connections_sorts_by_manual_order() {
    let mut items = vec![
        make_connection(1, "alpha", 30, 100, 2),
        make_connection(2, "beta", 10, 300, 0),
        make_connection(3, "gamma", 20, 200, 1),
    ];

    items.sort_by(|a, b| {
        compare_connections(
            a,
            b,
            ConnectionListSortField::Manual,
            ConnectionListSortOrder::Descending,
        )
    });

    let ids: Vec<_> = items.into_iter().map(|item| item.id).collect();
    assert_eq!([Some(2), Some(3), Some(1)], ids.as_slice());
}

#[test]
fn can_drop_connection_on_workspace_rejects_same_workspace_and_empty_target() {
    assert!(!can_drop_connection_on_workspace(Some(7), Some(7)));
    assert!(can_drop_connection_on_workspace(Some(7), Some(9)));
    assert!(can_drop_connection_on_workspace(None, Some(9)));
    assert!(!can_drop_connection_on_workspace(Some(7), None));
}

#[test]
fn plan_connection_move_to_workspace_position_inserts_before_target_and_compacts_source() {
    let mut source_first = make_connection(1, "source-a", 10, 10, 0);
    source_first.workspace_id = Some(7);
    let mut moving = make_connection(2, "moving", 20, 20, 1);
    moving.workspace_id = Some(7);
    let mut source_last = make_connection(3, "source-b", 30, 30, 2);
    source_last.workspace_id = Some(7);
    let mut target_first = make_connection(4, "target-a", 40, 40, 0);
    target_first.workspace_id = Some(9);
    let mut target_last = make_connection(5, "target-b", 50, 50, 1);
    target_last.workspace_id = Some(9);

    let Some(plan) = plan_connection_move_to_workspace_position(
        &[source_first, moving, source_last, target_first, target_last],
        2,
        Some(9),
        5,
        ManualInsertPosition::Before,
    ) else {
        panic!("应生成跨工作区插入计划")
    };

    assert_eq!(plan.source_workspace_id, Some(7));
    assert_eq!(plan.target_workspace_id, Some(9));
    assert_eq!(plan.source_connection_ids, vec![1, 3]);
    assert_eq!(plan.target_connection_ids, vec![4, 2, 5]);
}

#[test]
fn plan_connection_move_to_workspace_end_appends_to_target_end() {
    let mut moving = make_connection(2, "moving", 20, 20, 0);
    moving.workspace_id = Some(7);
    let mut target_first = make_connection(4, "target-a", 40, 40, 0);
    target_first.workspace_id = Some(9);
    let mut target_last = make_connection(5, "target-b", 50, 50, 1);
    target_last.workspace_id = Some(9);

    let Some(plan) =
        plan_connection_move_to_workspace_end(&[moving, target_first, target_last], 2, Some(9))
    else {
        panic!("应生成跨工作区末尾移动计划")
    };

    assert_eq!(plan.source_workspace_id, Some(7));
    assert_eq!(plan.target_workspace_id, Some(9));
    assert!(plan.source_connection_ids.is_empty());
    assert_eq!(plan.target_connection_ids, vec![4, 5, 2]);
}

#[test]
fn should_render_connection_grid_tail_slot_only_when_workspace_preview_matches() {
    assert!(should_render_connection_grid_tail_slot(
        true,
        true,
        Some(Some(7)),
        Some(7)
    ));
    assert!(!should_render_connection_grid_tail_slot(
        true,
        true,
        Some(Some(9)),
        Some(7)
    ));
    assert!(!should_render_connection_grid_tail_slot(
        true,
        false,
        Some(Some(7)),
        Some(7)
    ));
}

#[test]
fn should_render_dragging_connection_placeholder_only_for_active_dragged_item() {
    assert!(should_render_dragging_connection_placeholder(
        true,
        true,
        Some(11),
        Some(11)
    ));
    assert!(!should_render_dragging_connection_placeholder(
        true,
        true,
        Some(11),
        Some(12)
    ));
    assert!(!should_render_dragging_connection_placeholder(
        true,
        false,
        Some(11),
        Some(11)
    ));
}

#[test]
fn move_item_relative_to_target_moves_before_target() {
    let mut items = vec![1, 2, 3, 4];

    move_item_relative_to_target(&mut items, 3, 1, ManualInsertPosition::Before);

    assert_eq!(items, vec![1, 4, 2, 3]);
}

#[test]
fn move_item_relative_to_target_moves_after_target() {
    let mut items = vec![1, 2, 3, 4];

    move_item_relative_to_target(&mut items, 0, 2, ManualInsertPosition::After);

    assert_eq!(items, vec![2, 3, 1, 4]);
}
