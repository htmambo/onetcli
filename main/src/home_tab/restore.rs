use super::*;

impl HomePage {
    pub(crate) fn skip_pending_connection_restore(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ref snapshot) = self.pending_connection_restore_snapshot {
            self.kill_skipped_pty_sessions(snapshot, None, cx);
        }
        self.clear_connection_restore_state();

        // 跳过时恢复到标签恢复前的原始活动标签
        if let Some(index) = self.saved_active_tab_index {
            self.tab_container
                .update(cx, |tc, cx| tc.set_active_index(index, window, cx));
        }

        cx.notify();
    }

    /// 检查是否存在待处理的连接恢复快照
    pub fn has_pending_connection_restore_snapshot(&self) -> bool {
        self.pending_connection_restore_snapshot.is_some()
    }

    pub(crate) fn set_saved_active_tab_index(&mut self, index: Option<usize>) {
        self.saved_active_tab_index = index;
    }

    pub(crate) fn restore_saved_connection_sessions(
        &mut self,
        selected_snapshot_ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self.pending_connection_restore_snapshot.clone() else {
            return;
        };

        let selected_snapshot_ids = selected_snapshot_ids
            .iter()
            .cloned()
            .collect::<HashSet<_>>();

        self.kill_skipped_pty_sessions(&snapshot, Some(&selected_snapshot_ids), cx);

        let resolved_items = resolve_restore_items(&snapshot, &self.connections, &self.workspaces);

        // 仅清理状态，不涉及标签页操作（避免嵌套 update 导致 panic）
        self.clear_connection_restore_state();

        for item in resolved_items
            .into_iter()
            .filter(|item| selected_snapshot_ids.contains(&item.snapshot_id))
        {
            self.restore_connection_restore_item(item, window, cx);
        }

        cx.notify();
    }

    pub(super) fn kill_skipped_pty_sessions(
        &self,
        snapshot: &one_core::connection_restore::ConnectionRestoreSnapshot,
        selected_ids: Option<&std::collections::HashSet<String>>,
        cx: &App,
    ) {
        use one_core::connection_restore::ConnectionRestoreKind;
        let session_ids: Vec<String> = snapshot
            .items
            .iter()
            .filter(|item| item.kind == ConnectionRestoreKind::LocalTerminal)
            .filter(|item| selected_ids.map_or(true, |ids| !ids.contains(&item.snapshot_id)))
            .filter_map(|item| item.local_terminal.as_ref()?.pty_session_id.clone())
            .collect();
        if !session_ids.is_empty() {
            // 清理请求需要连接 PTY host（最多 3s 重试），放到后台；失败仍按原语义忽略。
            cx.background_executor()
                .spawn(async move {
                    smol::unblock(move || terminal::kill_detached_sessions(session_ids)).await;
                })
                .detach();
        }
    }

    pub(super) fn restore_connection_without_session(
        &mut self,
        item: ResolvedConnectionRestoreItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match item.kind {
            ConnectionRestoreKind::LocalTerminal => {
                let _ = item.local_terminal;
                self.open_local_terminal(None, "home", window, cx);
            }
            ConnectionRestoreKind::SshTerminal => {
                if let Some(connection) = item.connection {
                    self.open_ssh_terminal(connection, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.ssh_missing_connection"));
                }
            }
            ConnectionRestoreKind::SerialTerminal => {
                // 串口功能已移除，存量记录跳过恢复
                tracing::info!("{}", t!("HomeRestore.serial_skipped_removed"));
            }
            ConnectionRestoreKind::Sftp => {
                if let Some(connection) = item.connection {
                    self.open_sftp_view(connection, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.sftp_missing_connection"));
                }
            }
            ConnectionRestoreKind::Database => {
                if let Some(connection) = item.connection {
                    self.add_item_to_tab(&connection, None, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.database_missing_connection"));
                }
            }
            ConnectionRestoreKind::DatabaseWorkspace => {
                if let Some(connection) = item.connection {
                    self.add_item_to_tab(&connection, item.workspace, window, cx);
                } else {
                    tracing::warn!(
                        "{}",
                        t!("HomeRestore.database_workspace_missing_connection")
                    );
                }
            }
            ConnectionRestoreKind::Redis => {
                if let Some(connection) = item.connection {
                    self.open_redis_tab(connection, None, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.redis_missing_connection"));
                }
            }
            ConnectionRestoreKind::RedisWorkspace => {
                if let Some(connection) = item.connection {
                    self.open_redis_tab(connection, item.workspace, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.redis_workspace_missing_connection"));
                }
            }
            ConnectionRestoreKind::MongoDb => {
                if let Some(connection) = item.connection {
                    self.open_mongodb_tab(connection, None, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.mongodb_missing_connection"));
                }
            }
            ConnectionRestoreKind::MongoDbWorkspace => {
                if let Some(connection) = item.connection {
                    self.open_mongodb_tab(connection, item.workspace, window, cx);
                } else {
                    tracing::warn!("{}", t!("HomeRestore.mongodb_workspace_missing_connection"));
                }
            }
        }
    }
}
