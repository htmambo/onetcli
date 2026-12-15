use super::*;

impl HomePage {
    pub(super) fn render_workspace_view(
        &self,
        search_query_lower: &str,
        selected_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        const WORKSPACE_GAP_HEIGHT: f32 = 12.0;
        let manual_sort_mode = Self::is_manual_sort_mode(cx);
        let mut workspaces_with_connections: Vec<(&Workspace, Vec<&StoredConnection>)> =
            Vec::with_capacity(self.workspaces.len());
        workspaces_with_connections.extend(
            self.workspaces
                .iter()
                .filter(|ws| {
                    if self.filtered_workspace_ids.is_empty() {
                        return true;
                    }
                    match ws.id {
                        Some(id) => self.filtered_workspace_ids.contains(&id),
                        None => true,
                    }
                })
                .map(|ws| {
                    let conn_list: Vec<&StoredConnection> = self
                        .connections
                        .iter()
                        .filter(|conn| conn.workspace_id == ws.id)
                        .filter(|conn| self.match_connection(conn, search_query_lower))
                        .filter(|conn| self.match_connection_type(conn))
                        .collect();
                    let conn_list = self.sort_connections_for_display(conn_list, cx);
                    (ws, conn_list)
                }),
        );

        let sort_field = Self::connection_list_sort_field(cx);
        let sort_order = Self::connection_list_sort_order(cx);
        workspaces_with_connections
            .sort_by(|(a, _), (b, _)| compare_workspaces(a, b, sort_field, sort_order));
        let visible_workspaces: Vec<_> = workspaces_with_connections
            .into_iter()
            .filter(|(_, connections)| !connections.is_empty())
            .collect();
        let last_visible_workspace_id = visible_workspaces
            .last()
            .and_then(|(workspace, _)| workspace.id);

        let unassigned_connections = self.sort_connections_for_display(
            self.connections
                .iter()
                .filter(|conn| conn.workspace_id.is_none())
                .filter(|conn| self.match_connection(conn, search_query_lower))
                .filter(|conn| self.match_connection_type(conn))
                .collect(),
            cx,
        );

        div()
            .id("home-content")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle)
            .p_3()
            .child({
                let mut container = v_flex().gap_0().w_full();

                for (index, (workspace, connections)) in visible_workspaces.iter().enumerate() {
                    if index > 0 {
                        if manual_sort_mode && let Some(target_workspace_id) = workspace.id {
                            let zone_active = self.workspace_drop_preview
                                == Some(WorkspaceDropPreview {
                                    target_workspace_id,
                                    position: ManualInsertPosition::Before,
                                })
                                && cx.has_active_drag();
                            container = container.child(
                                div()
                                    .w_full()
                                    .h(px(WORKSPACE_GAP_HEIGHT))
                                    .rounded_lg()
                                    .relative()
                                    .overflow_hidden()
                                    .on_drag_move(cx.listener(
                                        move |this, drag: &DragMoveEvent<DragWorkspace>, _, cx| {
                                            if !drag.bounds.contains(&drag.event.position) {
                                                return;
                                            }

                                            let drag_workspace = drag.drag(cx);
                                            if drag_workspace.workspace_id == target_workspace_id {
                                                this.clear_manual_drop_preview(cx);
                                                return;
                                            }

                                            this.update_workspace_drop_preview(
                                                target_workspace_id,
                                                ManualInsertPosition::Before,
                                                cx,
                                            );
                                        },
                                    ))
                                    .drag_over::<DragWorkspace>(move |this, drag, _, cx| {
                                        if drag.workspace_id == target_workspace_id {
                                            this
                                        } else {
                                            this.bg(cx.theme().drop_target.opacity(0.2))
                                        }
                                    })
                                    .on_drop(cx.listener(
                                        move |this, drag: &DragWorkspace, _, cx| {
                                            cx.stop_propagation();
                                            this.reorder_workspaces_manually(
                                                drag.workspace_id,
                                                target_workspace_id,
                                                ManualInsertPosition::Before,
                                                cx,
                                            );
                                        },
                                    ))
                                    .when(cx.has_active_drag() || zone_active, |this| {
                                        this.child(
                                            div()
                                                .absolute()
                                                .left_3()
                                                .right_3()
                                                .top(px((WORKSPACE_GAP_HEIGHT - 2.0) / 2.0))
                                                .h(px(2.0))
                                                .rounded_full()
                                                .bg(cx
                                                    .theme()
                                                    .drag_border
                                                    .opacity(if zone_active { 1.0 } else { 0.45 })),
                                        )
                                    }),
                            );
                        } else {
                            container = container.child(div().w_full().h(px(WORKSPACE_GAP_HEIGHT)));
                        }
                    }

                    container = container.child(self.render_workspace_section(
                        workspace,
                        connections,
                        selected_id,
                        cx,
                    ));
                }

                if manual_sort_mode {
                    if let Some(last_workspace_id) = last_visible_workspace_id {
                        let zone_active = self.workspace_drop_preview
                            == Some(WorkspaceDropPreview {
                                target_workspace_id: last_workspace_id,
                                position: ManualInsertPosition::After,
                            })
                            && cx.has_active_drag();
                        container = container.child(
                            div()
                                .w_full()
                                .min_h(px(36.0))
                                .rounded_lg()
                                .relative()
                                .overflow_hidden()
                                .on_drag_move(cx.listener(
                                    move |this, drag: &DragMoveEvent<DragWorkspace>, _, cx| {
                                        if !drag.bounds.contains(&drag.event.position) {
                                            return;
                                        }

                                        let drag_workspace = drag.drag(cx);
                                        if drag_workspace.workspace_id == last_workspace_id {
                                            this.clear_manual_drop_preview(cx);
                                            return;
                                        }

                                        this.update_workspace_drop_preview(
                                            last_workspace_id,
                                            ManualInsertPosition::After,
                                            cx,
                                        );
                                    },
                                ))
                                .drag_over::<DragWorkspace>(move |this, drag, _, cx| {
                                    if drag.workspace_id == last_workspace_id {
                                        this
                                    } else {
                                        this.bg(cx.theme().drop_target.opacity(0.25))
                                    }
                                })
                                .on_drop(cx.listener(move |this, drag: &DragWorkspace, _, cx| {
                                    cx.stop_propagation();
                                    this.reorder_workspaces_to_end_manually(
                                        drag.workspace_id,
                                        last_workspace_id,
                                        cx,
                                    );
                                }))
                                .when(cx.has_active_drag() || zone_active, |this| {
                                    this.child(
                                        div()
                                            .absolute()
                                            .left_3()
                                            .right_3()
                                            .top(px(17.0))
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

                // 如果用户没有设置工作区，直接显示连接列表；否则显示未分配工作区
                if !unassigned_connections.is_empty() {
                    let has_workspaces = self.workspaces.iter().any(|ws| ws.id.is_some());
                    if has_workspaces {
                        if !manual_sort_mode && !visible_workspaces.is_empty() {
                            container = container.child(div().w_full().h(px(WORKSPACE_GAP_HEIGHT)));
                        }
                        container = container.child(self.render_unassigned_section(
                            &unassigned_connections,
                            selected_id,
                            cx,
                        ));
                    } else {
                        container = container.child(self.render_connections_collection(
                            &unassigned_connections,
                            None,
                            selected_id,
                            cx,
                        ));
                    }
                }

                container
            })
    }
}
