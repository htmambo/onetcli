use super::*;

impl HomePage {
    pub(super) fn apply_connection_manual_order(
        &mut self,
        workspace_id: Option<i64>,
        ordered_connection_ids: &[i64],
    ) {
        for (sort_order, connection_id) in ordered_connection_ids.iter().enumerate() {
            if let Some(connection) = self.connections.iter_mut().find(|connection| {
                connection.id == Some(*connection_id) && connection.workspace_id == workspace_id
            }) {
                connection.sort_order = Some(sort_order as i64);
            }
        }
    }

    pub(super) fn reorder_connections_manually_at(
        &mut self,
        workspace_id: Option<i64>,
        dragged_connection_id: i64,
        target_connection_id: i64,
        position: ManualInsertPosition,
        cx: &mut Context<Self>,
    ) {
        if dragged_connection_id == target_connection_id {
            return;
        }

        let mut ordered_connection_ids =
            ordered_connection_ids_for_workspace(&self.connections, workspace_id);

        let Some(source_index) = ordered_connection_ids
            .iter()
            .position(|connection_id| *connection_id == dragged_connection_id)
        else {
            return;
        };
        let Some(target_index) = ordered_connection_ids
            .iter()
            .position(|connection_id| *connection_id == target_connection_id)
        else {
            return;
        };

        move_item_relative_to_target(
            &mut ordered_connection_ids,
            source_index,
            target_index,
            position,
        );
        self.apply_connection_manual_order(workspace_id, &ordered_connection_ids);
        self.connection_drop_preview = None;
        cx.notify();

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            use one_core::gpui_tokio::Tokio;

            let storage_for_task = storage.clone();
            let result = Tokio::spawn_result(cx, async move {
                let repo = storage_for_task
                    .get::<ConnectionRepository>()
                    .ok_or_else(|| anyhow::anyhow!("ConnectionRepository not found"))?;
                repo.reorder_within_workspace(workspace_id, &ordered_connection_ids)
            })
            .await;

            match result {
                Ok(()) => {
                    _ = this.update(cx, |this, cx| {
                        if this.can_auto_sync(cx) {
                            this.trigger_sync(cx);
                        }
                    });
                }
                Err(error) => {
                    _ = this.update(cx, |this, cx| {
                        this.load_connections(cx);
                        let message = t!("Home.manual_sort_save_failed", error = error.to_string())
                            .to_string();
                        this.set_sync_feedback(SyncFeedbackLevel::Error, message);
                        if let Some(feedback) = &this.sync_feedback {
                            Self::push_sync_notification(feedback, cx);
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    pub(super) fn apply_connection_workspace_move_plan(
        &mut self,
        connection_id: i64,
        plan: &ConnectionWorkspaceMovePlan,
    ) {
        if let Some(connection) = self
            .connections
            .iter_mut()
            .find(|connection| connection.id == Some(connection_id))
        {
            connection.workspace_id = plan.target_workspace_id;
        }
        self.apply_connection_manual_order(plan.source_workspace_id, &plan.source_connection_ids);
        self.apply_connection_manual_order(plan.target_workspace_id, &plan.target_connection_ids);
    }

    pub(super) fn move_connection_with_plan(
        &mut self,
        connection_id: i64,
        plan: ConnectionWorkspaceMovePlan,
        cx: &mut Context<Self>,
    ) {
        self.clear_manual_drop_preview(cx);
        self.apply_connection_workspace_move_plan(connection_id, &plan);
        cx.notify();

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let result = (|| -> anyhow::Result<StoredConnection> {
                let repo = storage
                    .get::<ConnectionRepository>()
                    .ok_or_else(|| anyhow::anyhow!("ConnectionRepository not found"))?;
                repo.move_across_workspaces(
                    connection_id,
                    plan.source_workspace_id,
                    plan.target_workspace_id,
                    &plan.source_connection_ids,
                    &plan.target_connection_ids,
                )?;
                repo.get(connection_id)?.ok_or_else(|| {
                    anyhow::anyhow!(
                        t!("HomeSession.connection_updated_lost", id = connection_id).to_string()
                    )
                })
            })();

            match result {
                Ok(updated_connection) => {
                    _ = this.update(cx, |this, cx| {
                        if let Some(position) = this
                            .connections
                            .iter()
                            .position(|connection| connection.id == updated_connection.id)
                        {
                            this.connections[position] = updated_connection.clone();
                        } else {
                            this.connections.push(updated_connection.clone());
                        }

                        emit_connection_event(
                            ConnectionDataEvent::ConnectionUpdated {
                                connection: updated_connection,
                            },
                            cx,
                        );
                        cx.notify();
                    });
                }
                Err(error) => {
                    _ = this.update(cx, |this, cx| {
                        this.load_connections(cx);
                        let message = t!("Home.manual_sort_save_failed", error = error.to_string())
                            .to_string();
                        this.set_sync_feedback(SyncFeedbackLevel::Error, message);
                        if let Some(feedback) = &this.sync_feedback {
                            Self::push_sync_notification(feedback, cx);
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    pub(super) fn move_connection_to_workspace_at(
        &mut self,
        connection_id: i64,
        target_workspace_id: i64,
        target_connection_id: i64,
        position: ManualInsertPosition,
        cx: &mut Context<Self>,
    ) {
        let Some(plan) = plan_connection_move_to_workspace_position(
            &self.connections,
            connection_id,
            Some(target_workspace_id),
            target_connection_id,
            position,
        ) else {
            self.clear_manual_drop_preview(cx);
            return;
        };

        self.move_connection_with_plan(connection_id, plan, cx);
    }

    pub(super) fn move_connection_to_workspace_end(
        &mut self,
        connection_id: i64,
        target_workspace_id: i64,
        cx: &mut Context<Self>,
    ) {
        let Some(plan) = plan_connection_move_to_workspace_end(
            &self.connections,
            connection_id,
            Some(target_workspace_id),
        ) else {
            self.clear_manual_drop_preview(cx);
            return;
        };

        self.move_connection_with_plan(connection_id, plan, cx);
    }
}
