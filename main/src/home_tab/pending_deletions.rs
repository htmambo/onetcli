use super::*;

impl HomePage {
    pub(super) fn queue_pending_cloud_deletion(
        storage: &one_core::storage::StorageManager,
        cloud_id: Option<&str>,
        entity_type: &str,
    ) {
        let Some(cloud_id) = cloud_id else {
            return;
        };

        let Some(pending_repo) = storage.get::<PendingCloudDeletionRepository>() else {
            tracing::error!(
                "{}",
                t!(
                    "HomeCloudDeletion.entity_pending_missing_repo",
                    entity = entity_type
                )
            );
            return;
        };

        match pending_repo.add(cloud_id, entity_type) {
            Ok(()) => {
                tracing::info!(
                    "{}",
                    t!(
                        "HomeCloudDeletion.entity_pending_registered",
                        entity = entity_type,
                        cloud_id = cloud_id
                    )
                );
            }
            Err(error) => {
                tracing::error!(
                    "{}",
                    t!(
                        "HomeCloudDeletion.entity_pending_failed",
                        entity = entity_type,
                        cloud_id = cloud_id,
                        error = error.to_string()
                    )
                );
            }
        }
    }

    pub(super) fn queue_pending_workspace_deletion(
        storage: &one_core::storage::StorageManager,
        workspace: &Workspace,
        affected_connections: &[StoredConnection],
    ) {
        let Some(cloud_id) = workspace.cloud_id.as_deref() else {
            return;
        };

        let Some(pending_repo) = storage.get::<PendingCloudDeletionRepository>() else {
            tracing::error!("{}", t!("HomeCloudDeletion.workspace_pending_missing_repo"));
            return;
        };

        let metadata = PendingCloudDeletionMetadata {
            workspace_local_id: workspace.id,
            affected_connection_ids: affected_connections
                .iter()
                .filter_map(|connection| connection.id)
                .collect(),
        };

        match pending_repo.add_with_context(
            cloud_id,
            "workspace",
            workspace.last_synced_at,
            Some(&metadata),
        ) {
            Ok(()) => {
                tracing::info!(
                    "{}",
                    t!(
                        "HomeCloudDeletion.workspace_pending_registered",
                        cloud_id = cloud_id
                    )
                );
            }
            Err(error) => {
                tracing::error!(
                    "{}",
                    t!(
                        "HomeCloudDeletion.workspace_pending_failed",
                        cloud_id = cloud_id,
                        error = error.to_string()
                    )
                );
            }
        }
    }
}
