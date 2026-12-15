use super::*;

impl HomePage {
    pub(super) fn render_connections_grid(
        &self,
        connections: &[&StoredConnection],
        workspace_id: Option<i64>,
        selected_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let manual_sort_mode = Self::is_manual_sort_mode(cx);
        let last_connection_id = connections.last().and_then(|connection| connection.id);
        let visible_connection_ids = connections
            .iter()
            .filter_map(|connection| connection.id)
            .collect::<Vec<_>>();
        let overlay_preview_bounds = self
            .connection_card_overlay_preview_bounds(workspace_id, &visible_connection_ids)
            .filter(|_| manual_sort_mode && cx.has_active_drag());
        let view = cx.entity().clone();
        let mut container = div()
            .flex()
            .flex_wrap()
            .w_full()
            .gap_3()
            .relative()
            .on_prepaint(move |bounds, _, cx| {
                view.update(cx, |this, _| {
                    this.update_connection_grid_bounds(workspace_id, bounds);
                });
            })
            .when(manual_sort_mode, |this| {
                let visible_connection_ids = visible_connection_ids.clone();
                this.on_drag_move(cx.listener(
                    move |this, drag: &DragMoveEvent<DragConnection>, _, cx| {
                        if !drag.bounds.contains(&drag.event.position) {
                            return;
                        }

                        let drag_connection = drag.drag(cx);
                        let is_same_workspace = drag_connection.workspace_id == workspace_id;
                        let is_cross_workspace = can_drop_connection_on_workspace(
                            drag_connection.workspace_id,
                            workspace_id,
                        );
                        if !is_same_workspace && !is_cross_workspace {
                            return;
                        }

                        if let Some(preview) = this.preview_for_connection_card_gap(
                            &visible_connection_ids,
                            workspace_id,
                            drag_connection.connection_id,
                            drag.event.position,
                        ) {
                            this.update_connection_drop_preview(
                                preview.workspace_id,
                                preview.target_connection_id,
                                preview.position,
                                preview.edge,
                                cx,
                            );
                        } else if is_cross_workspace && let Some(target) = workspace_id {
                            this.update_connection_workspace_drop_target(target, cx);
                        }
                    },
                ))
                .on_drop(cx.listener(
                    move |this, drag: &DragConnection, _, cx| {
                        if let Some(target) = workspace_id
                            && can_drop_connection_on_workspace(drag.workspace_id, workspace_id)
                        {
                            let preview = this
                                .connection_drop_preview
                                .filter(|preview| preview.workspace_id == workspace_id);
                            cx.stop_propagation();
                            if let Some(preview) = preview {
                                this.move_connection_to_workspace_at(
                                    drag.connection_id,
                                    target,
                                    preview.target_connection_id,
                                    preview.position,
                                    cx,
                                );
                            } else {
                                this.move_connection_to_workspace_end(
                                    drag.connection_id,
                                    target,
                                    cx,
                                );
                            }
                            return;
                        }
                        if drag.workspace_id != workspace_id {
                            return;
                        }
                        cx.stop_propagation();

                        let Some(preview) = this
                            .connection_drop_preview
                            .filter(|preview| preview.workspace_id == workspace_id)
                        else {
                            return;
                        };

                        this.reorder_connections_manually_at(
                            workspace_id,
                            drag.connection_id,
                            preview.target_connection_id,
                            preview.position,
                            cx,
                        );
                    },
                ))
            });

        for conn in connections.iter().copied() {
            let should_render_placeholder = should_render_dragging_connection_placeholder(
                manual_sort_mode,
                cx.has_active_drag(),
                self.dragging_connection_id,
                conn.id,
            );
            container = container.child(div().w(px(240.0)).flex_shrink_0().child(
                if should_render_placeholder {
                    div().w_full().h(px(60.0)).rounded_lg().into_any_element()
                } else {
                    self.render_connection_card(conn, workspace_id, selected_id, cx)
                },
            ));
        }

        if let Some(overlay_preview_bounds) = overlay_preview_bounds {
            container = container
                .child(self.render_connection_card_overlay_indicator(overlay_preview_bounds, cx));
        }

        if manual_sort_mode && cx.has_active_drag() {
            if let Some(last_connection_id) = last_connection_id {
                let zone_active = self.connection_drop_preview
                    == Some(ConnectionDropPreview {
                        workspace_id,
                        target_connection_id: last_connection_id,
                        position: ManualInsertPosition::After,
                        edge: ManualDropIndicatorEdge::Right,
                    })
                    && cx.has_active_drag();
                container = container.child(
                    div().w(px(240.0)).flex_shrink_0().child(
                        div()
                            .w_full()
                            .h(px(60.0))
                            .rounded_lg()
                            .relative()
                            .overflow_hidden()
                            .on_drag_move(cx.listener(
                                move |this, drag: &DragMoveEvent<DragConnection>, _, cx| {
                                    if !drag.bounds.contains(&drag.event.position) {
                                        return;
                                    }

                                    let drag_connection = drag.drag(cx);
                                    if drag_connection.connection_id == last_connection_id {
                                        this.clear_manual_drop_preview(cx);
                                        return;
                                    }
                                    if !can_drop_connection_on_connection_target(
                                        drag_connection.connection_id,
                                        drag_connection.workspace_id,
                                        last_connection_id,
                                        workspace_id,
                                    ) {
                                        return;
                                    }

                                    this.update_connection_drop_preview(
                                        workspace_id,
                                        last_connection_id,
                                        ManualInsertPosition::After,
                                        ManualDropIndicatorEdge::Right,
                                        cx,
                                    );
                                },
                            ))
                            .drag_over::<DragConnection>(move |this, drag, _, cx| {
                                if !can_drop_connection_on_connection_target(
                                    drag.connection_id,
                                    drag.workspace_id,
                                    last_connection_id,
                                    workspace_id,
                                ) {
                                    this
                                } else {
                                    this.border_1()
                                        .border_color(cx.theme().drag_border)
                                        .bg(cx.theme().drop_target.opacity(0.25))
                                }
                            })
                            .on_drop(cx.listener(move |this, drag: &DragConnection, _, cx| {
                                if !can_drop_connection_on_connection_target(
                                    drag.connection_id,
                                    drag.workspace_id,
                                    last_connection_id,
                                    workspace_id,
                                ) {
                                    return;
                                }
                                cx.stop_propagation();
                                if drag.workspace_id == workspace_id {
                                    this.reorder_connections_to_end_manually(
                                        workspace_id,
                                        drag.connection_id,
                                        last_connection_id,
                                        cx,
                                    );
                                } else if let Some(workspace_id) = workspace_id {
                                    this.move_connection_to_workspace_at(
                                        drag.connection_id,
                                        workspace_id,
                                        last_connection_id,
                                        ManualInsertPosition::After,
                                        cx,
                                    );
                                }
                            }))
                            .child(
                                div()
                                    .w_full()
                                    .h_full()
                                    .rounded_lg()
                                    .border_2()
                                    .border_dashed()
                                    .border_color(cx.theme().drag_border.opacity(if zone_active {
                                        1.0
                                    } else {
                                        0.45
                                    }))
                                    .bg(cx.theme().drop_target.opacity(if zone_active {
                                        0.24
                                    } else {
                                        0.12
                                    }))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(div().w(px(56.0)).h(px(6.0)).rounded_full().bg(
                                        cx.theme().drag_border.opacity(if zone_active {
                                            0.85
                                        } else {
                                            0.4
                                        }),
                                    )),
                            ),
                    ),
                );
            }
        }
        container
    }
}
