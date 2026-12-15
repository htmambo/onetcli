use super::*;

impl HomePage {
    pub(super) fn open_existing_connection_editor(
        &mut self,
        connection: StoredConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match connection.connection_type {
            ConnectionType::SshSftp => {
                let config = SshFormWindowConfig {
                    editing_connection: Some(connection),
                    workspaces: self.workspaces.clone(),
                };

                open_popup_window(
                    window,
                    PopupWindowOptions::new(t!("SSH.edit").to_string()).size(700.0, 650.0),
                    move |window, cx| cx.new(|cx| SshFormWindow::new(config, window, cx)),
                    cx,
                );
            }
            ConnectionType::Database => {
                let Some(db_type) = connection.to_db_connection().ok().map(|p| p.database_type)
                else {
                    window.open_dialog(cx, move |dialog, _window, _cx| {
                        dialog
                            .title(t!("Common.error_info").to_string().into_any_element())
                            .child(
                                t!(
                                    "Home.duplicate_connection_failed",
                                    error = t!("HomeStatus.database_type_unrecognized").to_string()
                                )
                                .to_string()
                                .into_any_element(),
                            )
                            .alert()
                    });
                    return;
                };

                let config = ConnectionFormWindowConfig {
                    db_type,
                    editing_connection: Some(connection),
                    workspaces: self.workspaces.clone(),
                };

                open_popup_window(
                    window,
                    PopupWindowOptions::new(
                        t!("Connection.edit", db_type = db_type.as_str()).to_string(),
                    )
                    .size(700.0, 650.0),
                    move |window, cx| cx.new(|cx| ConnectionFormWindow::new(config, window, cx)),
                    cx,
                );
            }
            ConnectionType::Redis => {
                let config = RedisFormWindowConfig {
                    editing_connection: Some(connection),
                    workspaces: self.workspaces.clone(),
                    ssh_connections: self
                        .connections
                        .iter()
                        .filter(|connection| connection.connection_type == ConnectionType::SshSftp)
                        .cloned()
                        .collect(),
                };

                open_popup_window(
                    window,
                    PopupWindowOptions::new(t!("Connection.edit", db_type = "Redis").to_string())
                        .size(700.0, 650.0),
                    move |window, cx| cx.new(|cx| RedisFormWindow::new(config, window, cx)),
                    cx,
                );
            }
            ConnectionType::MongoDB => {
                let config = MongoFormWindowConfig {
                    editing_connection: Some(connection),
                    workspaces: self.workspaces.clone(),
                };

                open_popup_window(
                    window,
                    PopupWindowOptions::new(t!("Connection.edit", db_type = "MongoDB").to_string())
                        .size(700.0, 520.0),
                    move |window, cx| cx.new(|cx| MongoFormWindow::new(config, window, cx)),
                    cx,
                );
            }
            ConnectionType::PortForwarding => {
                let ssh_connections = self
                    .connections
                    .iter()
                    .filter(|connection| connection.connection_type == ConnectionType::SshSftp)
                    .cloned()
                    .collect();
                let config = PortForwardingFormWindowConfig {
                    editing_connection: Some(connection),
                    ssh_connections,
                    workspaces: self.workspaces.clone(),
                };

                open_popup_window(
                    window,
                    PopupWindowOptions::new(t!("PortForwarding.edit").to_string())
                        .size(700.0, 520.0),
                    move |window, cx| {
                        cx.new(|cx| PortForwardingFormWindow::new(config, window, cx))
                    },
                    cx,
                );
            }
            ConnectionType::Rdp => {
                let config = RemoteDesktopFormWindowConfig {
                    protocol: RemoteDesktopProtocol::Rdp,
                    editing_connection: Some(connection),
                    workspaces: self.workspaces.clone(),
                };
                open_popup_window(
                    window,
                    PopupWindowOptions::new(
                        t!("RemoteDesktopForm.title_edit", protocol = "RDP").to_string(),
                    )
                    .size(700.0, 560.0),
                    move |window, cx| cx.new(|cx| RemoteDesktopFormWindow::new(config, window, cx)),
                    cx,
                );
            }
            ConnectionType::Vnc => {
                let config = RemoteDesktopFormWindowConfig {
                    protocol: RemoteDesktopProtocol::Vnc,
                    editing_connection: Some(connection),
                    workspaces: self.workspaces.clone(),
                };
                open_popup_window(
                    window,
                    PopupWindowOptions::new(
                        t!("RemoteDesktopForm.title_edit", protocol = "VNC").to_string(),
                    )
                    .size(700.0, 560.0),
                    move |window, cx| cx.new(|cx| RemoteDesktopFormWindow::new(config, window, cx)),
                    cx,
                );
            }
            _ => {}
        }
    }

    pub(super) fn delete_connection(&mut self, conn_id: i64, cx: &mut Context<Self>) {
        let storage = cx.global::<GlobalStorageState>().storage.clone();

        let cloud_id = self
            .connections
            .iter()
            .find(|c| c.id == Some(conn_id))
            .and_then(|c| c.cloud_id.clone());

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            use one_core::gpui_tokio::Tokio;
            use one_core::storage::traits::Repository;

            // 同步 SQLite 写放到 tokio 线程池：写锁竞争时 busy_timeout 可达 5 秒，
            // 不能占用 UI 线程。
            let storage_for_task = storage.clone();
            let result = Tokio::spawn_result(cx, async move {
                let repo = storage_for_task
                    .get::<ConnectionRepository>()
                    .ok_or_else(|| anyhow::anyhow!("ConnectionRepository not found"))?;
                repo.delete(conn_id)
            })
            .await;

            match result {
                Ok(_) => {
                    Self::queue_pending_cloud_deletion(&storage, cloud_id.as_deref(), "connection");
                    _ = this.update(cx, |this, cx| {
                        this.connections.retain(|c| c.id != Some(conn_id));
                        if this.selected_connection_id == Some(conn_id) {
                            this.selected_connection_id = None;
                        }
                        emit_connection_event(
                            ConnectionDataEvent::ConnectionDeleted {
                                connection_id: conn_id,
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
                Err(_e) => {
                    tracing::error!("{}", t!("HomeSession.connection_repo_not_found"));
                }
            }
        })
        .detach();
    }
}
