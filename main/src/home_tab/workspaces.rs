use super::*;

impl HomePage {
    pub(crate) fn handle_save_workspace(
        &mut self,
        workspace_id: Option<i64>,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let storage = cx.global::<GlobalStorageState>().storage.clone();
        let editing_id = workspace_id;

        let mut workspace = if let Some(id) = editing_id {
            // 编辑模式：从现有工作区更新
            let mut ws = self
                .workspaces
                .iter()
                .find(|w| w.id == Some(id))
                .cloned()
                .unwrap_or_else(|| Workspace::new(name.clone()));
            ws.name = name;
            ws
        } else {
            // 新建模式
            Workspace::new(name)
        };

        let editing_id_for_task = editing_id;
        cx.spawn(async move |this, cx| {
            use one_core::gpui_tokio::Tokio;
            use one_core::storage::traits::Repository;

            // 同步 SQLite 写放到 tokio 线程池，避免 UI 线程在写锁竞争时阻塞。
            let result = Tokio::spawn_result(cx, async move {
                let repo = storage
                    .get::<WorkspaceRepository>()
                    .ok_or_else(|| anyhow::anyhow!("WorkspaceRepository not found"))?;

                if editing_id_for_task.is_some() {
                    repo.update(&mut workspace)?;
                } else {
                    repo.insert(&mut workspace)?;
                }

                Ok(workspace)
            })
            .await;

            match result {
                Ok(workspace) => {
                    _ = this.update(cx, |this, cx| {
                        let workspace_id = workspace.id.unwrap_or(0);
                        if let Some(editing_id) = editing_id {
                            if let Some(pos) = this
                                .workspaces
                                .iter()
                                .position(|w| w.id == Some(editing_id))
                            {
                                this.workspaces[pos] = workspace;
                            }
                            emit_connection_event(
                                ConnectionDataEvent::WorkspaceUpdated { workspace_id },
                                cx,
                            );
                        } else {
                            this.workspaces.push(workspace);
                            emit_connection_event(
                                ConnectionDataEvent::WorkspaceCreated { workspace_id },
                                cx,
                            );
                        }
                        // 兜底触发一次自动同步，避免当前页对自身工作区事件未回流时漏同步。
                        if this.can_auto_sync(cx) {
                            tracing::info!("{}", t!("HomeSession.workspace_saved_auto_sync"));
                            this.trigger_sync(cx);
                        }
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::error!(
                        "{}",
                        t!("HomeSession.workspace_save_failed", error = e.to_string())
                    );
                }
            }
        })
        .detach();
    }

    pub(crate) fn delete_workspace(
        &mut self,
        workspace_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workspace = self
            .workspaces
            .iter()
            .find(|w| w.id == Some(workspace_id))
            .cloned();
        let Some(workspace) = workspace else {
            return;
        };
        let workspace_name = workspace.name.clone();
        let workspace_connections: Vec<StoredConnection> = self
            .connections
            .iter()
            .filter(|connection| connection.workspace_id == Some(workspace_id))
            .cloned()
            .collect();

        let view = cx.entity().clone();
        if workspace_connections.is_empty() {
            window.open_dialog(cx, move |dialog, _window, _cx| {
                let view_clone = view.clone();
                dialog
                    .title(t!("Workspace.delete").to_string().into_any_element())
                    .child(
                        t!("Workspace.delete_confirm", workspace_name = workspace_name)
                            .to_string()
                            .into_any_element(),
                    )
                    .confirm()
                    .on_ok(move |_, _window, cx| {
                        let _ = view_clone.update(cx, |this, cx| {
                            this.handle_delete_workspace(workspace_id, cx);
                        });
                        true
                    })
            });
            return;
        }

        window.open_dialog(cx, move |dialog, _window, _cx| {
            let view_for_confirm = view.clone();
            dialog
                .title(t!("Workspace.delete").to_string().into_any_element())
                .child(
                    v_flex().gap_2().child(
                        t!(
                            "Workspace.delete_has_connections",
                            workspace_name = workspace_name,
                            count = workspace_connections.len()
                        )
                        .to_string()
                        .into_any_element(),
                    ),
                )
                .footer(move |_ok, cancel, window, cx| {
                    vec![
                        cancel(window, cx),
                        Button::new(format!("workspace-delete-{}", workspace_id))
                            .label(t!("Workspace.delete_move_to_unassigned").to_string())
                            .with_variant(ButtonVariant::Primary)
                            .on_click({
                                let view_for_confirm = view_for_confirm.clone();
                                move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = view_for_confirm.update(cx, |this, cx| {
                                        this.handle_delete_workspace(workspace_id, cx);
                                    });
                                }
                            })
                            .into_any_element(),
                    ]
                })
                .overlay_closable(false)
                .close_button(true)
        });
    }

    pub(super) fn handle_delete_workspace(&mut self, workspace_id: i64, cx: &mut Context<Self>) {
        let storage = cx.global::<GlobalStorageState>().storage.clone();
        let workspace = self
            .workspaces
            .iter()
            .find(|item| item.id == Some(workspace_id))
            .cloned();
        let Some(workspace) = workspace else {
            return;
        };
        let workspace_connections: Vec<StoredConnection> = self
            .connections
            .iter()
            .filter(|connection| connection.workspace_id == Some(workspace_id))
            .cloned()
            .collect();

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            use one_core::gpui_tokio::Tokio;
            use one_core::storage::traits::Repository;

            // 逐条更新连接 + 删除工作区都是同步 SQLite 写，放到 tokio 线程池：
            // 写锁竞争时 busy_timeout 可达 5 秒，不能占用 UI 线程。
            let storage_for_task = storage.clone();
            let connections_for_task = workspace_connections.clone();
            let result = Tokio::spawn_result(cx, async move {
                let connection_repo = storage_for_task
                    .get::<ConnectionRepository>()
                    .ok_or_else(|| anyhow::anyhow!("ConnectionRepository not found"))?;
                let workspace_repo = storage_for_task
                    .get::<WorkspaceRepository>()
                    .ok_or_else(|| anyhow::anyhow!("WorkspaceRepository not found"))?;

                let mut updated_connections = Vec::new();
                for connection in &connections_for_task {
                    let mut updated_connection = connection.clone();
                    updated_connection.workspace_id = None;
                    updated_connection.sort_order = None;
                    connection_repo.update(&updated_connection).map_err(|e| {
                        anyhow::anyhow!(t!(
                            "HomeSession.workspace_delete_move_failed",
                            error = e.to_string()
                        ))
                    })?;
                    updated_connections.push(updated_connection);
                }

                workspace_repo.delete(workspace_id).map_err(|e| {
                    anyhow::anyhow!(t!(
                        "HomeSession.workspace_delete_failed",
                        error = e.to_string()
                    ))
                })?;

                Ok(updated_connections)
            })
            .await;

            let updated_connections = match result {
                Ok(updated_connections) => updated_connections,
                Err(e) => {
                    tracing::error!("{}", e);
                    return;
                }
            };

            Self::queue_pending_workspace_deletion(&storage, &workspace, &workspace_connections);

            _ = this.update(cx, |this, cx| {
                this.workspaces.retain(|w| w.id != Some(workspace_id));
                this.filtered_workspace_ids.remove(&workspace_id);

                for updated_connection in updated_connections {
                    if let Some(position) = this
                        .connections
                        .iter()
                        .position(|connection| connection.id == updated_connection.id)
                    {
                        this.connections[position] = updated_connection.clone();
                    }
                    emit_connection_event(
                        ConnectionDataEvent::ConnectionUpdated {
                            connection: updated_connection,
                        },
                        cx,
                    );
                }

                emit_connection_event(ConnectionDataEvent::WorkspaceDeleted { workspace_id }, cx);
                if this.can_auto_sync(cx) {
                    tracing::info!("{}", t!("HomeSession.workspace_deleted_auto_sync"));
                    this.trigger_sync(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
