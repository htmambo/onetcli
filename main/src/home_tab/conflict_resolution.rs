use super::*;

impl HomePage {
    /// 使用单独的策略解决每个冲突
    pub(super) fn resolve_conflicts_individually(
        &mut self,
        strategies: std::collections::HashMap<String, ConflictResolution>,
        cx: &mut Context<Self>,
    ) {
        if self.pending_conflicts.is_empty() {
            return;
        }

        tracing::info!(
            "{}",
            t!(
                "HomeSync.trace_resolve_individual",
                count = self.pending_conflicts.len()
            )
        );

        if self.syncing {
            self.sync_requested = true;
            return;
        }

        let conflicts = self.pending_conflicts.clone();
        let cloud_client = self.auth_service.cloud_client();
        let sync_service = self.cloud_sync_service.clone();

        if let Some(user) = &self.current_user {
            if let Ok(mut service) = sync_service.write() {
                service.set_logged_in(user.id.clone());
            } else {
                tracing::warn!("{}", t!("HomeAuth.conflict_service_lock_lost"));
            }
        }

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        Self::spawn_sync_decrypt_health_log(
            &storage,
            t!("HomeSync.scene_individual_conflict").to_string(),
            cx,
        );
        self.syncing = true;
        self.sync_requested = false;
        self.cloud_error = None;
        cx.notify();

        let engine = sync_backend::configure_engine(
            SyncEngine::new(cloud_client, sync_service, storage),
            AppSettings::global(cx),
            cx.http_client(),
        );

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            // 使用策略映射应用冲突解决方案
            let result = engine
                .apply_conflict_resolutions(conflicts, strategies)
                .await;

            _ = this.update(cx, |this, cx| {
                this.syncing = false;
                let sync_requested = this.sync_requested;
                match result {
                    Ok(stats) => {
                        let feedback = Self::build_conflict_resolution_feedback(&stats);
                        if stats.errors.is_empty() && stats.conflicts.is_empty() {
                            tracing::info!("{}", t!("HomeSync.trace_resolve_completed"));
                            this.pending_conflicts.clear();
                        } else {
                            tracing::warn!(
                                "{}",
                                t!(
                                    "HomeSync.trace_resolve_partial",
                                    remaining = stats.conflicts.len(),
                                    errors = stats.errors.len()
                                )
                            );
                            this.pending_conflicts = stats.conflicts.clone();
                        }
                        this.cloud_error = if stats.errors.is_empty() {
                            None
                        } else {
                            Some(stats.errors.join("; "))
                        };
                        this.sync_feedback = Some(feedback.clone());
                        Self::push_sync_notification(&feedback, cx);
                        this.refresh_local_home_data(cx);
                    }
                    Err(e) => {
                        tracing::error!(
                            "{}",
                            t!("HomeSync.trace_resolve_failed", error = e.to_string())
                        );
                        let message = format!("{}：{}", t!("Home.sync_failed"), e);
                        this.cloud_error = Some(e.to_string());
                        this.set_sync_feedback(SyncFeedbackLevel::Error, message);
                        if let Some(feedback) = &this.sync_feedback {
                            Self::push_sync_notification(feedback, cx);
                        }
                    }
                }
                if sync_requested && this.pending_conflicts.is_empty() && this.cloud_error.is_none()
                {
                    this.sync_requested = false;
                    this.trigger_sync(cx);
                } else {
                    this.sync_requested = false;
                }
                cx.notify();
            });
        })
        .detach();
    }
}
