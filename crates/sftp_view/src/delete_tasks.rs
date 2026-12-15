use super::*;

impl SftpView {
    pub(super) fn start_local_delete_task(
        &mut self,
        task_id: usize,
        entries: Vec<FileItem>,
        local_dir: PathBuf,
        shared_progress: Arc<SharedProgress>,
        cx: &mut Context<Self>,
    ) {
        let progress_for_task = shared_progress.clone();
        let cancelled = shared_progress.cancelled.clone();
        let view = cx.entity().clone();

        let task = Tokio::spawn(cx, async move {
            let mut delete_errors: Vec<String> = Vec::new();

            for (idx, entry) in entries.iter().enumerate() {
                if cancelled.load(Ordering::Relaxed) {
                    return Err(anyhow::Error::from(TransferCancelled));
                }

                let path = local_dir.join(&entry.name);

                if let Ok(mut guard) = progress_for_task.current_file.write() {
                    *guard = Some(entry.name.clone());
                }
                progress_for_task
                    .current_file_transferred
                    .store(0, Ordering::Relaxed);
                progress_for_task
                    .current_file_total
                    .store(1, Ordering::Relaxed);

                let result = if entry.is_dir {
                    std::fs::remove_dir_all(&path)
                } else {
                    std::fs::remove_file(&path)
                };

                if let Err(error) = result {
                    tracing::error!("Failed to delete {}: {}", path.display(), error);
                    delete_errors.push(format!("{}: {}", entry.name, error));
                }

                progress_for_task
                    .transferred
                    .store((idx + 1) as u64, Ordering::Relaxed);
                progress_for_task
                    .current_file_transferred
                    .store(1, Ordering::Relaxed);
            }

            Ok::<_, anyhow::Error>(delete_errors)
        });

        cx.spawn(async move |_this, cx| {
            let delete_result = match task.await {
                Ok(Ok(errors)) => Ok(errors),
                Ok(Err(error)) => Err(error),
                Err(error) => Err(anyhow::Error::new(error)),
            };

            let _ = view.update(cx, |this, cx| {
                match delete_result {
                    Ok(errors) => {
                        if let Some(task) = this
                            .transfer_queue
                            .tasks
                            .iter_mut()
                            .find(|task| task.id == task_id)
                        {
                            task.state = if errors.is_empty() {
                                TransferTaskState::Completed
                            } else {
                                TransferTaskState::Failed
                            };
                        }

                        if !errors.is_empty() {
                            let error_msg = if errors.len() == 1 {
                                t!("Error.delete_failed", error = errors[0]).to_string()
                            } else {
                                t!("Error.delete_n_failed", count = errors.len()).to_string()
                            };
                            this.push_notification(Notification::error(error_msg), cx);
                        }
                    }
                    Err(error) => {
                        this.update_task_state_from_result(task_id, Err(error), cx);
                    }
                }

                this.refresh_local_dir(cx);
                this.schedule_transfers(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn start_remote_delete_task(
        &mut self,
        task_id: usize,
        entries: Vec<FileItem>,
        remote_dir: String,
        shared_progress: Arc<SharedProgress>,
        cx: &mut Context<Self>,
    ) {
        let pool = self.transfer_client_pool.clone();
        let progress_for_task = shared_progress.clone();
        let cancelled = shared_progress.cancelled.clone();
        let view = cx.entity().clone();

        let task = Tokio::spawn(cx, async move {
            let client = acquire_transfer_client(pool.clone()).await?;
            let mut delete_errors: Vec<String> = Vec::new();

            for entry in entries.iter() {
                if cancelled.load(Ordering::Relaxed) {
                    release_transfer_client(pool, client).await;
                    return Err(anyhow::Error::from(TransferCancelled));
                }

                let path = join_remote_path(&remote_dir, &entry.name);
                let result = if entry.is_dir {
                    progress_for_task.scanning.store(true, Ordering::Relaxed);
                    progress_for_task.transferred.store(0, Ordering::Relaxed);
                    progress_for_task.total.store(0, Ordering::Relaxed);
                    progress_for_task
                        .current_file_transferred
                        .store(0, Ordering::Relaxed);
                    progress_for_task
                        .current_file_total
                        .store(0, Ordering::Relaxed);
                    if let Ok(mut guard) = progress_for_task.current_file.write() {
                        *guard = None;
                    }
                    let mut client_guard = client.lock().await;
                    client_guard
                        .delete_recursive(
                            &path,
                            cancelled.clone(),
                            progress_for_task.dir_callback(),
                        )
                        .await
                } else {
                    progress_for_task.scanning.store(false, Ordering::Relaxed);
                    if let Ok(mut guard) = progress_for_task.current_file.write() {
                        *guard = Some(entry.name.clone());
                    }
                    progress_for_task
                        .current_file_transferred
                        .store(0, Ordering::Relaxed);
                    progress_for_task
                        .current_file_total
                        .store(1, Ordering::Relaxed);

                    let mut client_guard = client.lock().await;
                    let result = client_guard.delete(&path, false).await;

                    progress_for_task
                        .transferred
                        .fetch_add(1, Ordering::Relaxed);
                    progress_for_task
                        .current_file_transferred
                        .store(1, Ordering::Relaxed);

                    result
                };

                if let Err(error) = result {
                    if error.downcast_ref::<TransferCancelled>().is_some() {
                        release_transfer_client(pool, client).await;
                        return Err(error);
                    }

                    tracing::error!("Failed to delete {}: {}", path, error);
                    delete_errors.push(format!("{}: {}", entry.name, error));
                }
            }

            release_transfer_client(pool, client).await;
            Ok::<_, anyhow::Error>(delete_errors)
        });

        cx.spawn(async move |_this, cx| {
            let delete_result = match task.await {
                Ok(Ok(result)) => Ok(result),
                Ok(Err(error)) => Err(error),
                Err(error) => Err(anyhow::Error::new(error)),
            };

            let _ = view.update(cx, |this, cx| {
                let mut should_refresh = true;
                match delete_result {
                    Ok(delete_errors) => {
                        if let Some(task) = this
                            .transfer_queue
                            .tasks
                            .iter_mut()
                            .find(|task| task.id == task_id)
                        {
                            task.state = if delete_errors.is_empty() {
                                TransferTaskState::Completed
                            } else {
                                TransferTaskState::Failed
                            };
                        }

                        if !delete_errors.is_empty() {
                            let error_msg = if delete_errors.len() == 1 {
                                t!("Error.delete_failed", error = delete_errors[0]).to_string()
                            } else {
                                t!("Error.delete_n_failed", count = delete_errors.len()).to_string()
                            };
                            this.push_notification(Notification::error(error_msg), cx);
                        }
                    }
                    Err(error) => {
                        if Self::is_transfer_cancelled(&error) {
                            should_refresh = false;
                        }
                        this.update_task_state_from_result(task_id, Err(error), cx);
                    }
                }

                if should_refresh {
                    this.refresh_remote_dir(cx);
                }
                this.schedule_transfers(cx);
                cx.notify();
            });
        })
        .detach();
    }
}
