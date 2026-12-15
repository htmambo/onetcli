use super::*;

impl HomePage {
    pub(super) fn render_connections_list(
        &self,
        connections: &[&StoredConnection],
        workspace_id: Option<i64>,
        selected_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        const CONNECTION_LIST_GAP_HEIGHT: f32 = 8.0;
        let manual_sort_mode = Self::is_manual_sort_mode(cx);
        let last_connection_id = connections.last().and_then(|connection| connection.id);
        let mut container = v_flex().w_full().gap_0();

        for (index, conn) in connections.iter().copied().enumerate() {
            if index > 0 {
                if manual_sort_mode && let Some(target_connection_id) = conn.id {
                    let zone_active = self.connection_drop_preview
                        == Some(ConnectionDropPreview {
                            workspace_id,
                            target_connection_id,
                            position: ManualInsertPosition::Before,
                            edge: ManualDropIndicatorEdge::Top,
                        })
                        && cx.has_active_drag();
                    container = container.child(
                        div()
                            .w_full()
                            .h(px(CONNECTION_LIST_GAP_HEIGHT))
                            .rounded_lg()
                            .relative()
                            .overflow_hidden()
                            .on_drag_move(cx.listener(
                                move |this, drag: &DragMoveEvent<DragConnection>, _, cx| {
                                    if !drag.bounds.contains(&drag.event.position) {
                                        return;
                                    }

                                    let drag_connection = drag.drag(cx);
                                    if drag_connection.connection_id == target_connection_id {
                                        this.clear_manual_drop_preview(cx);
                                        return;
                                    }
                                    if !can_drop_connection_on_connection_target(
                                        drag_connection.connection_id,
                                        drag_connection.workspace_id,
                                        target_connection_id,
                                        workspace_id,
                                    ) {
                                        return;
                                    }

                                    this.update_connection_drop_preview(
                                        workspace_id,
                                        target_connection_id,
                                        ManualInsertPosition::Before,
                                        ManualDropIndicatorEdge::Top,
                                        cx,
                                    );
                                },
                            ))
                            .drag_over::<DragConnection>(move |this, drag, _, cx| {
                                if !can_drop_connection_on_connection_target(
                                    drag.connection_id,
                                    drag.workspace_id,
                                    target_connection_id,
                                    workspace_id,
                                ) {
                                    this
                                } else {
                                    this.bg(cx.theme().drop_target.opacity(0.2))
                                }
                            })
                            .on_drop(cx.listener(move |this, drag: &DragConnection, _, cx| {
                                if !can_drop_connection_on_connection_target(
                                    drag.connection_id,
                                    drag.workspace_id,
                                    target_connection_id,
                                    workspace_id,
                                ) {
                                    return;
                                }
                                cx.stop_propagation();
                                if drag.workspace_id == workspace_id {
                                    this.reorder_connections_manually_at(
                                        workspace_id,
                                        drag.connection_id,
                                        target_connection_id,
                                        ManualInsertPosition::Before,
                                        cx,
                                    );
                                } else if let Some(workspace_id) = workspace_id {
                                    this.move_connection_to_workspace_at(
                                        drag.connection_id,
                                        workspace_id,
                                        target_connection_id,
                                        ManualInsertPosition::Before,
                                        cx,
                                    );
                                }
                            }))
                            .when(cx.has_active_drag() || zone_active, |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .left_3()
                                        .right_3()
                                        .top(px((CONNECTION_LIST_GAP_HEIGHT - 2.0) / 2.0))
                                        .h(px(2.0))
                                        .rounded_full()
                                        .bg(cx.theme().drag_border.opacity(if zone_active {
                                            1.0
                                        } else {
                                            0.45
                                        })),
                                )
                            }),
                    );
                } else {
                    container = container.child(div().w_full().h(px(CONNECTION_LIST_GAP_HEIGHT)));
                }
            }

            container = container.child(self.render_connection_list_item(
                conn,
                workspace_id,
                selected_id,
                cx,
            ));
        }

        let show_tail_slot = should_render_connection_grid_tail_slot(
            manual_sort_mode,
            cx.has_active_drag(),
            self.connection_drop_preview
                .map(|preview| preview.workspace_id),
            workspace_id,
        );

        if show_tail_slot {
            if let Some(last_connection_id) = last_connection_id {
                let zone_active = self.connection_drop_preview
                    == Some(ConnectionDropPreview {
                        workspace_id,
                        target_connection_id: last_connection_id,
                        position: ManualInsertPosition::After,
                        edge: ManualDropIndicatorEdge::Bottom,
                    })
                    && cx.has_active_drag();
                container = container.child(
                    div()
                        .w_full()
                        .min_h(px(28.0))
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
                                    ManualDropIndicatorEdge::Bottom,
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
                                this.bg(cx.theme().drop_target.opacity(0.25))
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
                        .when(cx.has_active_drag() || zone_active, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .left_3()
                                    .right_3()
                                    .top(px(13.0))
                                    .h(px(2.0))
                                    .rounded_full()
                                    .bg(cx.theme().drag_border.opacity(if zone_active {
                                        1.0
                                    } else {
                                        0.45
                                    })),
                            )
                        }),
                );
            }
        }

        container
    }
}
