use super::*;

impl HomePage {
    pub(super) fn restore_connection_restore_item(
        &mut self,
        item: ResolvedConnectionRestoreItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !AppSettings::global(cx).restore_session_content {
            self.restore_connection_without_session(item, window, cx);
            return;
        }

        let ResolvedConnectionRestoreItem {
            kind,
            connection,
            workspace,
            active_connection_id,
            local_terminal,
            ssh_terminal,
            ..
        } = item;

        match kind {
            ConnectionRestoreKind::LocalTerminal => {
                if let Some(local_terminal) = local_terminal {
                    self.restore_local_terminal(local_terminal, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.local_terminal_missing_state"));
                }
            }
            ConnectionRestoreKind::SshTerminal => {
                if let Some(connection) = connection {
                    self.open_ssh_terminal_with_state(
                        connection,
                        ssh_terminal.as_ref(),
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!("{}", t!("HomeRestore.ssh_missing_connection"));
                }
            }
            ConnectionRestoreKind::SerialTerminal => {
                // 串口功能已移除，存量记录跳过恢复
                tracing::info!("{}", t!("HomeRestore.serial_skipped_removed"));
            }
            ConnectionRestoreKind::Sftp => {
                if let Some(connection) = connection {
                    self.open_sftp_view(connection, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.sftp_missing_connection"));
                }
            }
            ConnectionRestoreKind::Database => {
                if let Some(connection) = connection {
                    self.restore_database_tab(
                        &connection,
                        None,
                        false,
                        active_connection_id,
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!("{}", t!("HomeRestore.database_missing_connection"));
                }
            }
            ConnectionRestoreKind::DatabaseWorkspace => {
                if let Some(connection) = connection {
                    self.restore_database_tab(
                        &connection,
                        workspace,
                        true,
                        active_connection_id,
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!(
                        "{}",
                        t!("HomeRestore.database_workspace_missing_connection")
                    );
                }
            }
            ConnectionRestoreKind::Redis => {
                if let Some(connection) = connection {
                    self.restore_redis_tab(
                        connection,
                        None,
                        false,
                        active_connection_id,
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!("{}", t!("HomeRestore.redis_missing_connection"));
                }
            }
            ConnectionRestoreKind::RedisWorkspace => {
                if let Some(connection) = connection {
                    self.restore_redis_tab(
                        connection,
                        workspace,
                        true,
                        active_connection_id,
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!("{}", t!("HomeRestore.redis_workspace_missing_connection"));
                }
            }
            ConnectionRestoreKind::MongoDb => {
                if let Some(connection) = connection {
                    self.restore_mongodb_tab(
                        connection,
                        None,
                        false,
                        active_connection_id,
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!("{}", t!("HomeRestore.mongodb_missing_connection"));
                }
            }
            ConnectionRestoreKind::MongoDbWorkspace => {
                if let Some(connection) = connection {
                    self.restore_mongodb_tab(
                        connection,
                        workspace,
                        true,
                        active_connection_id,
                        window,
                        cx,
                    );
                } else {
                    tracing::warn!("{}", t!("HomeRestore.mongodb_workspace_missing_connection"));
                }
            }
        }
    }
}
