use super::*;

fn make_card_bounds(x: f32, y: f32) -> Bounds<Pixels> {
    Bounds::new(gpui::point(px(x), px(y)), gpui::size(px(100.0), px(80.0)))
}

#[test]
fn preview_for_connection_card_gap_prefers_horizontal_gap() {
    let preview = preview_for_connection_card_gap_from_bounds(
        Some(7),
        gpui::point(px(120.0), px(40.0)),
        &[
            (11, make_card_bounds(0.0, 0.0)),
            (12, make_card_bounds(140.0, 0.0)),
        ],
    );

    assert_eq!(
        preview,
        Some(ConnectionDropPreview {
            workspace_id: Some(7),
            target_connection_id: 11,
            position: ManualInsertPosition::After,
            edge: ManualDropIndicatorEdge::Right,
        })
    );
}

#[test]
fn preview_for_connection_card_gap_prefers_vertical_gap() {
    let preview = preview_for_connection_card_gap_from_bounds(
        Some(7),
        gpui::point(px(50.0), px(90.0)),
        &[
            (11, make_card_bounds(0.0, 0.0)),
            (12, make_card_bounds(0.0, 100.0)),
        ],
    );

    assert_eq!(
        preview,
        Some(ConnectionDropPreview {
            workspace_id: Some(7),
            target_connection_id: 11,
            position: ManualInsertPosition::After,
            edge: ManualDropIndicatorEdge::Bottom,
        })
    );
}

#[test]
fn preview_for_connection_card_gap_returns_none_inside_card() {
    let preview = preview_for_connection_card_gap_from_bounds(
        Some(7),
        gpui::point(px(40.0), px(30.0)),
        &[
            (11, make_card_bounds(0.0, 0.0)),
            (12, make_card_bounds(140.0, 0.0)),
        ],
    );

    assert_eq!(preview, None);
}

#[test]
fn connection_card_slot_anchor_index_maps_after_to_next_slot() {
    let anchor_index = connection_card_slot_anchor_index(
        ConnectionDropPreview {
            workspace_id: Some(7),
            target_connection_id: 22,
            position: ManualInsertPosition::After,
            edge: ManualDropIndicatorEdge::Right,
        },
        &[11, 22, 33],
    );

    assert_eq!(anchor_index, Some(2));
}

#[test]
fn connection_card_slot_indicator_bounds_for_same_row_center_between_cards() {
    let bounds = connection_card_slot_indicator_bounds(
        make_card_bounds(140.0, 30.0),
        Some(make_card_bounds(0.0, 30.0)),
    );

    assert_eq!(bounds.origin.x, px(114.0));
    assert_eq!(bounds.origin.y, px(38.0));
    assert_eq!(bounds.size.width, px(12.0));
    assert_eq!(bounds.size.height, px(64.0));
}

#[test]
fn connection_card_slot_indicator_bounds_for_next_row_centers_between_rows() {
    let bounds = connection_card_slot_indicator_bounds(
        make_card_bounds(0.0, 100.0),
        Some(make_card_bounds(240.0, 0.0)),
    );

    assert_eq!(bounds.origin.x, px(8.0));
    assert_eq!(bounds.origin.y, px(84.0));
    assert_eq!(bounds.size.width, px(84.0));
    assert_eq!(bounds.size.height, px(12.0));
}
