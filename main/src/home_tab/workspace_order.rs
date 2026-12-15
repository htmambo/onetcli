use super::*;

impl HomePage {
    pub(super) fn reorder_workspaces_to_end_manually(
        &mut self,
        dragged_workspace_id: i64,
        last_workspace_id: i64,
        cx: &mut Context<Self>,
    ) {
        if dragged_workspace_id == last_workspace_id {
            self.clear_manual_drop_preview(cx);
            return;
        }

        self.reorder_workspaces_manually(
            dragged_workspace_id,
            last_workspace_id,
            ManualInsertPosition::After,
            cx,
        );
    }

    pub(super) fn reorder_connections_to_end_manually(
        &mut self,
        workspace_id: Option<i64>,
        dragged_connection_id: i64,
        last_connection_id: i64,
        cx: &mut Context<Self>,
    ) {
        if dragged_connection_id == last_connection_id {
            self.clear_manual_drop_preview(cx);
            return;
        }

        self.reorder_connections_manually_at(
            workspace_id,
            dragged_connection_id,
            last_connection_id,
            ManualInsertPosition::After,
            cx,
        );
    }

    pub(super) fn apply_workspace_manual_order(&mut self, ordered_workspace_ids: &[i64]) {
        for (sort_order, workspace_id) in ordered_workspace_ids.iter().enumerate() {
            if let Some(workspace) = self
                .workspaces
                .iter_mut()
                .find(|workspace| workspace.id == Some(*workspace_id))
            {
                workspace.sort_order = Some(sort_order as i64);
            }
        }
    }

    pub(super) fn reorder_workspaces_manually(
        &mut self,
        dragged_workspace_id: i64,
        target_workspace_id: i64,
        position: ManualInsertPosition,
        cx: &mut Context<Self>,
    ) {
        if dragged_workspace_id == target_workspace_id {
            return;
        }

        let mut ordered: Vec<_> = self
            .workspaces
            .iter()
            .filter_map(|workspace| workspace.id.map(|id| (id, workspace)))
            .collect();
        ordered.sort_by(|(_, left), (_, right)| {
            compare_workspaces(
                left,
                right,
                ConnectionListSortField::Manual,
                ConnectionListSortOrder::Ascending,
            )
        });
        let mut ordered_workspace_ids: Vec<_> = ordered.into_iter().map(|(id, _)| id).collect();

        let Some(source_index) = ordered_workspace_ids
            .iter()
            .position(|workspace_id| *workspace_id == dragged_workspace_id)
        else {
            return;
        };
        let Some(target_index) = ordered_workspace_ids
            .iter()
            .position(|workspace_id| *workspace_id == target_workspace_id)
        else {
            return;
        };

        move_item_relative_to_target(
            &mut ordered_workspace_ids,
            source_index,
            target_index,
            position,
        );
        self.apply_workspace_manual_order(&ordered_workspace_ids);
        self.workspace_drop_preview = None;
        cx.notify();

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            use one_core::gpui_tokio::Tokio;

            let storage_for_task = storage.clone();
            let result = Tokio::spawn_result(cx, async move {
                let repo = storage_for_task
                    .get::<WorkspaceRepository>()
                    .ok_or_else(|| anyhow::anyhow!("WorkspaceRepository not found"))?;
                repo.reorder(&ordered_workspace_ids)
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
                        this.load_workspaces(cx);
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
}
