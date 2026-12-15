use super::*;

impl HomePage {
    pub(super) fn is_manual_sort_mode(cx: &App) -> bool {
        Self::connection_list_sort_field(cx) == ConnectionListSortField::Manual
    }

    pub(super) fn clear_manual_drop_preview(&mut self, cx: &mut Context<Self>) {
        let had_preview = self.workspace_drop_preview.take().is_some()
            || self.connection_drop_preview.take().is_some()
            || self.connection_workspace_drop_target.take().is_some();
        if had_preview {
            cx.notify();
        }
    }

    pub(super) fn update_workspace_drop_preview(
        &mut self,
        target_workspace_id: i64,
        position: ManualInsertPosition,
        cx: &mut Context<Self>,
    ) {
        let next_preview = Some(WorkspaceDropPreview {
            target_workspace_id,
            position,
        });
        if self.workspace_drop_preview == next_preview
            && self.connection_drop_preview.is_none()
            && self.connection_workspace_drop_target.is_none()
        {
            return;
        }

        self.workspace_drop_preview = next_preview;
        self.connection_drop_preview = None;
        self.connection_workspace_drop_target = None;
        cx.notify();
    }

    pub(super) fn update_connection_drop_preview(
        &mut self,
        workspace_id: Option<i64>,
        target_connection_id: i64,
        position: ManualInsertPosition,
        edge: ManualDropIndicatorEdge,
        cx: &mut Context<Self>,
    ) {
        let next_preview = Some(ConnectionDropPreview {
            workspace_id,
            target_connection_id,
            position,
            edge,
        });
        if self.connection_drop_preview == next_preview
            && self.workspace_drop_preview.is_none()
            && self.connection_workspace_drop_target.is_none()
        {
            return;
        }

        self.connection_drop_preview = next_preview;
        self.workspace_drop_preview = None;
        self.connection_workspace_drop_target = None;
        cx.notify();
    }

    pub(super) fn update_connection_workspace_drop_target(
        &mut self,
        target_workspace_id: i64,
        cx: &mut Context<Self>,
    ) {
        let next_target = Some(target_workspace_id);
        if self.connection_workspace_drop_target == next_target
            && self.workspace_drop_preview.is_none()
            && self.connection_drop_preview.is_none()
        {
            return;
        }

        self.connection_workspace_drop_target = next_target;
        self.workspace_drop_preview = None;
        self.connection_drop_preview = None;
        cx.notify();
    }

    pub(super) fn set_dragging_connection_id(
        &mut self,
        connection_id: i64,
        cx: &mut Context<Self>,
    ) {
        if self.dragging_connection_id == Some(connection_id) {
            return;
        }

        self.dragging_connection_id = Some(connection_id);
        cx.notify();
    }

    pub(super) fn render_manual_drop_indicator(
        position: ManualInsertPosition,
        cx: &App,
    ) -> AnyElement {
        let edge = match position {
            ManualInsertPosition::Before => ManualDropIndicatorEdge::Top,
            ManualInsertPosition::After => ManualDropIndicatorEdge::Bottom,
        };
        Self::render_manual_drop_indicator_for_edge(edge, cx)
    }

    pub(super) fn render_manual_drop_indicator_for_edge(
        edge: ManualDropIndicatorEdge,
        cx: &App,
    ) -> AnyElement {
        let indicator = div().absolute().rounded_full().bg(cx.theme().drag_border);

        match edge {
            ManualDropIndicatorEdge::Top => indicator.left_3().right_3().top_0().h(px(3.0)),
            ManualDropIndicatorEdge::Bottom => indicator.left_3().right_3().bottom_0().h(px(3.0)),
            ManualDropIndicatorEdge::Left => indicator.left_0().top_3().bottom_3().w(px(3.0)),
            ManualDropIndicatorEdge::Right => indicator.right_0().top_3().bottom_3().w(px(3.0)),
        }
        .into_any_element()
    }

    pub(super) fn render_connection_card_overlay_indicator(
        &self,
        bounds: Bounds<Pixels>,
        cx: &App,
    ) -> AnyElement {
        div()
            .absolute()
            .left(bounds.origin.x)
            .top(bounds.origin.y)
            .w(bounds.size.width)
            .h(bounds.size.height)
            .rounded_lg()
            .border_2()
            .border_dashed()
            .border_color(cx.theme().drag_border)
            .bg(cx.theme().drop_target.opacity(0.16))
            .into_any_element()
    }

    pub(super) fn update_workspace_drag_preview_size(
        &mut self,
        workspace_id: i64,
        size: DragPreviewSize,
    ) {
        self.workspace_drag_preview_sizes.insert(workspace_id, size);
    }

    pub(super) fn update_connection_list_drag_preview_size(
        &mut self,
        connection_id: i64,
        size: DragPreviewSize,
    ) {
        self.connection_list_drag_preview_sizes
            .insert(connection_id, size);
    }

    pub(super) fn update_connection_card_drag_preview_size(
        &mut self,
        connection_id: i64,
        size: DragPreviewSize,
    ) {
        self.connection_card_drag_preview_sizes
            .insert(connection_id, size);
    }

    pub(super) fn update_connection_card_bounds(
        &mut self,
        connection_id: i64,
        bounds: Bounds<Pixels>,
    ) {
        self.connection_card_bounds.insert(connection_id, bounds);
    }

    pub(super) fn update_connection_grid_bounds(
        &mut self,
        workspace_id: Option<i64>,
        bounds: Bounds<Pixels>,
    ) {
        self.connection_grid_bounds.insert(workspace_id, bounds);
    }

    pub(super) fn preview_for_connection_card_gap(
        &self,
        visible_connection_ids: &[i64],
        workspace_id: Option<i64>,
        dragged_connection_id: i64,
        position: Point<Pixels>,
    ) -> Option<ConnectionDropPreview> {
        let visible_card_bounds = visible_connection_ids
            .iter()
            .filter_map(|&connection_id| {
                if connection_id == dragged_connection_id {
                    return None;
                }

                self.connection_card_bounds
                    .get(&connection_id)
                    .copied()
                    .map(|bounds| (connection_id, bounds))
            })
            .collect::<Vec<_>>();

        preview_for_connection_card_gap_from_bounds(workspace_id, position, &visible_card_bounds)
    }

    pub(super) fn connection_card_overlay_preview_bounds(
        &self,
        workspace_id: Option<i64>,
        visible_connection_ids: &[i64],
    ) -> Option<Bounds<Pixels>> {
        let preview = self
            .connection_drop_preview
            .filter(|preview| preview.workspace_id == workspace_id)?;
        let grid_bounds = self.connection_grid_bounds.get(&workspace_id).copied()?;
        let card_bounds = visible_connection_ids
            .iter()
            .filter_map(|connection_id| {
                self.connection_card_bounds
                    .get(connection_id)
                    .copied()
                    .map(|bounds| (*connection_id, bounds))
            })
            .collect::<Vec<_>>();

        connection_card_overlay_preview_bounds_from_bounds(
            preview,
            visible_connection_ids,
            grid_bounds,
            &card_bounds,
        )
    }
}
