use super::*;

impl HomePage {
    /// 触发云端同步
    ///
    /// 使用 SyncEngine 执行同步，包括：
    /// 1. 检查密钥状态，如果未解锁则自动弹出输入对话框
    /// 2. 计算同步计划（上传、下载、冲突检测）
    /// 3. 执行同步操作
    /// 4. 更新本地状态
    pub(super) fn trigger_sync(&mut self, cx: &mut Context<Self>) {
        let backend =
            one_core::cloud_sync::create_backend(&AppSettings::global(cx).sync_backend_type);

        // sync_server 后端需要校验 URL 和登录状态
        if backend.requires_url() && !self.auth_service.has_valid_sync_server_url() {
            let message = t!("Home.sync_server_url_required").to_string();
            self.cloud_error = Some(message.clone());
            self.set_sync_feedback(SyncFeedbackLevel::Warning, message);
            if let Some(feedback) = &self.sync_feedback {
                Self::push_sync_notification(feedback, cx);
            }
            cx.notify();
            return;
        }

        if backend.requires_login() && self.current_user.is_none() {
            let message = t!("Home.cloud_need_login").to_string();
            self.cloud_error = Some(message.clone());
            self.set_sync_feedback(SyncFeedbackLevel::Warning, message);
            if let Some(feedback) = &self.sync_feedback {
                Self::push_sync_notification(feedback, cx);
            }
            cx.notify();
            return;
        }

        if !self.pending_conflicts.is_empty() {
            let message = t!(
                "Home.conflict_tooltip",
                count = self.pending_conflicts.len()
            )
            .to_string();
            self.cloud_error = Some(message.clone());
            self.set_sync_feedback(SyncFeedbackLevel::Warning, message);
            if let Some(feedback) = &self.sync_feedback {
                Self::push_sync_notification(feedback, cx);
            }
            cx.notify();
            return;
        }

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        Self::spawn_sync_decrypt_health_log(
            &storage,
            t!("HomeSync.scene_routine_sync").to_string(),
            cx,
        );

        if self.syncing {
            self.sync_requested = true;
            return;
        }

        self.syncing = true;
        self.sync_requested = false;
        self.cloud_error = None;
        self.set_sync_feedback(SyncFeedbackLevel::Info, t!("Home.syncing").to_string());
        cx.notify();

        let cloud_client = self.auth_service.cloud_client();
        let sync_service = self.cloud_sync_service.clone();

        if let Some(user) = &self.current_user {
            if let Ok(mut service) = sync_service.write() {
                service.set_logged_in(user.id.clone());
            } else {
                tracing::warn!("{}", t!("HomeAuth.sync_service_lock_lost"));
            }
        }

        let engine = sync_backend::configure_engine(
            SyncEngine::new(cloud_client, sync_service, storage),
            AppSettings::global(cx),
            cx.http_client(),
        );

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let result = engine.sync().await;

            _ = this.update(cx, |this, cx| {
                this.syncing = false;
                let sync_requested = this.sync_requested;
                match result {
                    Ok(stats) => {
                        let feedback = Self::summarize_sync_result(&stats);
                        tracing::info!(
                            "{}",
                            t!(
                                "HomeSync.trace_sync_completed",
                                uploaded = stats.uploaded,
                                downloaded = stats.downloaded,
                                conflicts = stats.conflicts.len()
                            )
                        );
                        this.cloud_error = None;

                        // 如果有冲突，保存并显示冲突解决对话框
                        if !stats.conflicts.is_empty() {
                            tracing::warn!(
                                "{}",
                                t!(
                                    "HomeSync.trace_sync_has_conflicts",
                                    count = stats.conflicts.len()
                                )
                            );
                            this.pending_conflicts = stats.conflicts;
                        }

                        // 如果有错误，显示第一个错误
                        if !stats.errors.is_empty() {
                            this.cloud_error = Some(stats.errors.join("; "));
                        }

                        this.sync_feedback = Some(feedback.clone());
                        Self::push_sync_notification(&feedback, cx);

                        // 刷新首页本地数据，确保部分失败时界面仍与已落库数据一致
                        this.refresh_local_home_data(cx);
                    }
                    Err(e) => {
                        tracing::error!(
                            "{}",
                            t!("HomeSync.trace_sync_failed", error = e.to_string())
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

    /// 同步前记录本地连接解密状态，用于提示哪些连接会被引擎按连接粒度跳过。
    ///
    /// 该检查会全表扫描并逐条试解密，连接数多时是百毫秒级 CPU 开销，
    /// 因此放到后台线程执行，不占用 UI 线程。
    pub(super) fn spawn_sync_decrypt_health_log(
        storage: &one_core::storage::StorageManager,
        scene: String,
        cx: &mut Context<Self>,
    ) {
        let storage = storage.clone();
        cx.background_spawn(async move {
            let Some(repo) = storage.get::<ConnectionRepository>() else {
                tracing::warn!(
                    "{}",
                    t!("HomeSync.trace_decryption_health_no_repo", scene = scene)
                );
                return;
            };
            match repo.list_sync_decrypt_failures() {
                Ok(failures) if !failures.is_empty() => {
                    let preview = failures
                        .iter()
                        .take(5)
                        .map(|(id, name)| format!("{}:{}", id, name))
                        .collect::<Vec<_>>()
                        .join(", ");
                    tracing::warn!(
                        "{}",
                        t!(
                            "HomeSync.trace_decryption_health_header",
                            count = failures.len(),
                            preview = preview
                        )
                    );
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(
                        "{}",
                        t!(
                            "HomeSync.trace_decryption_health_failed",
                            scene = scene,
                            error = e.to_string()
                        )
                    );
                }
            }
        })
        .detach();
    }
}
