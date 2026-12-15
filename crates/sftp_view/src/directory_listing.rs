use super::*;

impl SftpView {
    pub(super) fn refresh_local_dir(&mut self, cx: &mut Context<Self>) {
        self.refresh_local_dir_inner(None, cx);
    }

    pub(super) fn refresh_local_dir_with_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_local_dir_inner(Some(window), cx);
    }

    pub(super) fn refresh_local_dir_inner(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let mut entries = Vec::new();

        tracing::info!("Refreshing local directory: {:?}", self.local_current_path);

        let path = self.local_current_path.clone();
        self.local_panel.update(cx, |panel, cx| {
            panel.set_current_path(path.to_string_lossy().to_string(), cx);
        });
        cx.notify();

        match std::fs::read_dir(&self.local_current_path) {
            Ok(dir_entries) => {
                for entry in dir_entries.flatten() {
                    if let Ok(metadata) = entry.metadata() {
                        let is_dir = metadata.is_dir();
                        entries.push(FileItem {
                            name: entry.file_name().to_string_lossy().to_string(),
                            size: metadata.len(),
                            modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                            is_dir,
                            permissions: format_local_permissions(&metadata, is_dir),
                        });
                    }
                }

                tracing::info!("Found {} local entries", entries.len());
            }
            Err(e) => {
                tracing::error!("Failed to read local directory: {}", e);
                if let Some(window) = window {
                    window.push_notification(
                        Notification::error(t!("Error.read_dir_failed", error = e)),
                        cx,
                    );
                }
            }
        }

        self.local_panel.update(cx, |panel, cx| {
            panel.set_items(entries, cx);
        });
    }

    pub(super) fn refresh_remote_dir(&mut self, cx: &mut Context<Self>) {
        self.refresh_remote_dir_inner(None, cx);
    }

    pub(super) fn refresh_remote_dir_with_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_remote_dir_inner(Some(window), cx);
    }

    pub(super) fn refresh_remote_dir_inner(
        &mut self,
        _window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.sftp_client.clone() else {
            tracing::warn!("Cannot refresh remote dir: client not connected");
            return;
        };

        let path = self.remote_current_path.clone();
        tracing::info!("Refreshing remote directory: {}", path);
        let remote_panel = self.remote_panel.clone();

        self.remote_loading = true;
        self.remote_panel.update(cx, |panel, cx| {
            panel.set_current_path(path.clone(), cx);
        });
        cx.notify();

        let listed_path = path.clone();
        let task = Tokio::spawn(cx, async move {
            let mut client = client.lock().await;
            client.list_dir(&path).await
        });

        let view = cx.entity().downgrade();
        cx.spawn(async move |_entity: WeakEntity<Self>, cx: &mut AsyncApp| {
            match task.await {
                Ok(Ok(entries)) => {
                    tracing::info!("Found {} remote entries", entries.len());
                    let items: Vec<FileItem> = entries
                        .into_iter()
                        .map(|e| FileItem {
                            name: e.name,
                            size: e.size,
                            modified: e.modified,
                            is_dir: e.is_dir,
                            permissions: format_permissions(e.permissions, e.is_dir),
                        })
                        .collect();
                    let _ = view.update(cx, |this, cx| {
                        if should_apply_remote_listing(&this.remote_current_path, &listed_path) {
                            this.remote_last_listed_path = Some(listed_path.clone());
                            let _ = remote_panel.update(cx, |panel, cx| {
                                panel.set_items(items, cx);
                            });
                        }
                    });
                }
                Ok(Err(e)) => {
                    let _ = view.update(cx, |this, cx| {
                        if should_apply_remote_listing(&this.remote_current_path, &listed_path) {
                            tracing::error!("Failed to list remote directory: {}", e);
                            this.revert_remote_path_after_listing_failure(&listed_path, cx);
                            this.push_notification(
                                Notification::error(t!("Error.read_dir_failed", error = e)),
                                cx,
                            );
                        }
                    });
                }
                Err(e) => {
                    let _ = view.update(cx, |this, cx| {
                        if should_apply_remote_listing(&this.remote_current_path, &listed_path) {
                            tracing::error!("Task error: {}", e);
                            this.revert_remote_path_after_listing_failure(&listed_path, cx);
                            this.push_notification(
                                Notification::error(t!("Error.read_dir_failed", error = e)),
                                cx,
                            );
                        }
                    });
                }
            }
            let _ = view.update(cx, |this, cx| {
                this.remote_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// 列举失败时回退到最近一次成功展示的路径，
    /// 避免路径栏停留在不可达目录、而文件列表仍显示旧内容。
    pub(super) fn revert_remote_path_after_listing_failure(
        &mut self,
        failed_path: &str,
        cx: &mut Context<Self>,
    ) {
        if self.remote_current_path != failed_path {
            return;
        }
        let Some(last_listed) = self.remote_last_listed_path.clone() else {
            return;
        };

        self.remote_current_path = last_listed.clone();
        match self
            .remote_history
            .iter()
            .rposition(|path| path == &last_listed)
        {
            Some(pos) => {
                self.remote_history.truncate(pos + 1);
                self.remote_history_index = pos;
            }
            None => {
                // 历史中已不含该路径（如导航结果乱序），丢弃失败项后补回
                self.remote_history.truncate(self.remote_history_index);
                self.remote_history.push(last_listed.clone());
                self.remote_history_index = self.remote_history.len() - 1;
            }
        }
        self.remote_panel.update(cx, |panel, cx| {
            panel.set_current_path(last_listed, cx);
        });
        cx.notify();
    }
}
