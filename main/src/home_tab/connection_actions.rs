use super::*;

impl HomePage {
    pub(super) fn confirm_edit_connection(
        &mut self,
        conn_id: i64,
        conn_name: String,
        db_type: Option<DatabaseType>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 外部驱动已移除：存量 External 连接不可编辑，仅可删除
        if db_type == Some(DatabaseType::External) {
            window.push_notification(t!("Home.external_driver_unsupported").to_string(), cx);
            return;
        }

        let is_active = cx.global::<ActiveConnections>().is_active(conn_id);

        if is_active {
            window.open_dialog(cx, move |dialog, _window, _cx| {
                dialog
                    .title(t!("Connection.in_use_title").to_string().into_any_element())
                    .child(
                        t!("Connection.in_use_cannot_edit", conn_name = conn_name)
                            .to_string()
                            .into_any_element(),
                    )
                    .alert()
            });
        } else if let Some(db_type) = db_type {
            self.editing_connection_id = Some(conn_id);
            self.show_connection_form(db_type, window, cx);
        }
    }

    pub(super) fn confirm_delete_connection(
        &mut self,
        conn_id: i64,
        conn_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_active = cx.global::<ActiveConnections>().is_active(conn_id);
        let view = cx.entity().clone();

        if is_active {
            window.open_dialog(cx, move |dialog, _window, _cx| {
                dialog
                    .title(t!("Connection.in_use_title").to_string().into_any_element())
                    .child(
                        t!("Connection.in_use_cannot_delete", conn_name = conn_name)
                            .to_string()
                            .into_any_element(),
                    )
                    .alert()
            });
        } else {
            window.open_dialog(cx, move |dialog, _window, _cx| {
                let view_clone = view.clone();
                dialog
                    .title(t!("Common.delete").to_string().into_any_element())
                    .child(
                        t!("Connection.delete_confirm", conn_name = conn_name)
                            .to_string()
                            .into_any_element(),
                    )
                    .confirm()
                    .on_ok(move |_, _, cx| {
                        let _ = view_clone.update(cx, |this, cx| {
                            this.delete_connection(conn_id, cx);
                        });
                        true
                    })
            });
        }
    }

    pub(super) fn duplicate_connection_and_open_editor(
        &mut self,
        source: &StoredConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 外部驱动已移除：存量 External 连接不可复制（复制后也无法打开编辑器）
        let is_external_database = source.connection_type == ConnectionType::Database
            && matches!(
                source.to_db_connection().map(|p| p.database_type),
                Ok(DatabaseType::External)
            );
        if is_external_database {
            window.push_notification(t!("Home.external_driver_unsupported").to_string(), cx);
            return;
        }

        if !self.ensure_master_key_ready_for_new_connection(window, cx) {
            return;
        }

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        let Some(repo) = storage.get::<ConnectionRepository>() else {
            window.open_dialog(cx, move |dialog, _window, _cx| {
                dialog
                    .title(t!("Common.error_info").to_string().into_any_element())
                    .child(
                        t!(
                            "Home.duplicate_connection_failed",
                            error = t!("HomeStatus.connection_repository_missing").to_string()
                        )
                        .to_string()
                        .into_any_element(),
                    )
                    .alert()
            });
            return;
        };

        let mut duplicated = source.clone();
        duplicated.id = None;
        duplicated.sort_order = None;
        duplicated.cloud_id = None;
        duplicated.last_synced_at = None;
        duplicated.created_at = None;
        duplicated.updated_at = None;
        duplicated.owner_id = self
            .current_user
            .as_ref()
            .map(|user| user.id.clone())
            .or_else(|| source.owner_id.clone());

        match repo.insert(&mut duplicated) {
            Ok(_) => {
                self.connections.push(duplicated.clone());
                self.selected_connection_id = duplicated.id;
                self.load_connections(cx);
                cx.notify();
                self.open_existing_connection_editor(duplicated, window, cx);
            }
            Err(error) => {
                let error_message = t!(
                    "Home.duplicate_connection_failed",
                    error = error.to_string()
                )
                .to_string();
                window.open_dialog(cx, move |dialog, _window, _cx| {
                    dialog
                        .title(t!("Common.error_info").to_string().into_any_element())
                        .child(error_message.clone().into_any_element())
                        .alert()
                });
            }
        }
    }
}
