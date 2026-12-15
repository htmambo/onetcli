use super::*;

impl SftpView {
    pub(super) fn start_upload_task(
        &mut self,
        task_id: usize,
        local_path: PathBuf,
        remote_path: String,
        is_dir: bool,
        remote_dir: String,
        shared_progress: Arc<SharedProgress>,
        cx: &mut Context<Self>,
    ) {
        let pool = self.transfer_client_pool.clone();
        let cancelled = shared_progress.cancelled.clone();
        let progress_for_callback = shared_progress.clone();
        let remote_dir_for_result = remote_dir.clone();

        if is_dir {
            shared_progress.scanning.store(true, Ordering::Relaxed);
            shared_progress.transferred.store(0, Ordering::Relaxed);
            shared_progress.total.store(0, Ordering::Relaxed);
            shared_progress.speed.store(0, Ordering::Relaxed);
        } else {
            shared_progress.scanning.store(false, Ordering::Relaxed);
        }

        let upload_task = Tokio::spawn(cx, async move {
            let client = acquire_transfer_client(pool.clone()).await?;
            let upload_result = {
                let mut client_guard = client.lock().await;
                if is_dir {
                    client_guard
                        .upload_dir_with_progress(
                            local_path.to_string_lossy().as_ref(),
                            &remote_path,
                            cancelled.clone(),
                            progress_for_callback.dir_callback(),
                        )
                        .await
                } else {
                    client_guard
                        .upload_with_progress(
                            local_path.to_string_lossy().as_ref(),
                            &remote_path,
                            cancelled.clone(),
                            progress_for_callback.file_callback(),
                        )
                        .await
                }
            };

            let entries_option = if upload_result.is_ok() {
                let mut client_guard = client.lock().await;
                client_guard.list_dir(&remote_dir).await.ok()
            } else {
                None
            };

            release_transfer_client(pool, client).await;
            Ok::<_, anyhow::Error>((upload_result, entries_option))
        });

        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let (upload_result, entries_option) = match upload_task.await {
                Ok(Ok((upload_result, entries_option))) => (upload_result, entries_option),
                Ok(Err(error)) => (Err(error), None),
                Err(error) => (Err(anyhow::Error::new(error)), None),
            };

            let should_refresh = upload_result.is_ok();

            let _ = this.update(cx, |this, cx| {
                this.update_task_state_from_result(task_id, upload_result, cx);
                this.schedule_transfers(cx);
                cx.notify();
            });

            if !should_refresh {
                return;
            }

            let _ = this.update(cx, |this, cx| {
                if !should_apply_remote_listing(&this.remote_current_path, &remote_dir_for_result) {
                    return;
                }

                let Some(entries) = entries_option else {
                    return;
                };

                let mut sorted_entries = entries;
                sorted_entries.sort_by(|a, b| {
                    if a.is_dir == b.is_dir {
                        a.name.to_lowercase().cmp(&b.name.to_lowercase())
                    } else if a.is_dir {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
                });
                let items: Vec<FileItem> = sorted_entries
                    .into_iter()
                    .map(|e| FileItem {
                        name: e.name,
                        size: e.size,
                        modified: e.modified,
                        is_dir: e.is_dir,
                        permissions: format_permissions(e.permissions, e.is_dir),
                    })
                    .collect();

                this.remote_panel.update(cx, |panel, cx| {
                    panel.set_items(items, cx);
                });
            });
        })
        .detach();
    }

    pub(super) fn start_download_task(
        &mut self,
        task_id: usize,
        remote_path: String,
        local_path: PathBuf,
        is_dir: bool,
        local_dir: PathBuf,
        shared_progress: Arc<SharedProgress>,
        cx: &mut Context<Self>,
    ) {
        let pool = self.transfer_client_pool.clone();
        let local_panel = self.local_panel.clone();
        let cancelled = shared_progress.cancelled.clone();
        let progress_for_callback = shared_progress.clone();

        if is_dir {
            shared_progress.scanning.store(true, Ordering::Relaxed);
            shared_progress.transferred.store(0, Ordering::Relaxed);
            shared_progress.total.store(0, Ordering::Relaxed);
            shared_progress.speed.store(0, Ordering::Relaxed);
        } else {
            shared_progress.scanning.store(false, Ordering::Relaxed);
        }

        let download_task = Tokio::spawn(cx, async move {
            let client = acquire_transfer_client(pool.clone()).await?;
            let download_result = {
                let mut client_guard = client.lock().await;
                if is_dir {
                    client_guard
                        .download_dir_with_progress(
                            &remote_path,
                            local_path.to_string_lossy().as_ref(),
                            cancelled.clone(),
                            progress_for_callback.dir_callback(),
                        )
                        .await
                } else {
                    client_guard
                        .download_with_progress(
                            &remote_path,
                            local_path.to_string_lossy().as_ref(),
                            cancelled.clone(),
                            progress_for_callback.file_callback(),
                        )
                        .await
                }
            };

            release_transfer_client(pool, client).await;
            Ok::<_, anyhow::Error>(download_result)
        });

        cx.spawn(async move |this, cx| {
            let download_result = match download_task.await {
                Ok(Ok(result)) => result,
                Ok(Err(error)) => Err(error),
                Err(error) => Err(anyhow::Error::new(error)),
            };

            let should_refresh = download_result.is_ok();

            let _ = this.update(cx, |this, cx| {
                this.update_task_state_from_result(task_id, download_result, cx);
                this.schedule_transfers(cx);
                cx.notify();
            });

            if !should_refresh {
                return;
            }

            if let Ok(dir_entries) = std::fs::read_dir(&local_dir) {
                let mut entries = Vec::new();
                for entry in dir_entries.flatten() {
                    if let Ok(metadata) = entry.metadata() {
                        let is_dir = metadata.is_dir();
                        entries.push(LocalFileEntry {
                            name: entry.file_name().to_string_lossy().to_string(),
                            size: metadata.len(),
                            modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                            is_dir,
                            permissions: format_local_permissions(&metadata, is_dir),
                        });
                    }
                }
                entries.sort_by(|a, b| {
                    if a.is_dir == b.is_dir {
                        a.name.to_lowercase().cmp(&b.name.to_lowercase())
                    } else if a.is_dir {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
                });
                let items: Vec<FileItem> = entries
                    .into_iter()
                    .map(|e| FileItem {
                        name: e.name,
                        size: e.size,
                        modified: e.modified,
                        is_dir: e.is_dir,
                        permissions: e.permissions,
                    })
                    .collect();
                let local_dir_for_result = local_dir.clone();
                let _ = this.update(cx, |this, cx| {
                    if !should_apply_local_listing(&this.local_current_path, &local_dir_for_result)
                    {
                        return;
                    }

                    let _ = local_panel.update(cx, |panel, cx| {
                        panel.set_items(items, cx);
                    });
                });
            }
        })
        .detach();
    }
}
