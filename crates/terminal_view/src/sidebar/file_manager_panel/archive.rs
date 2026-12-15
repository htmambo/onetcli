use super::*;

impl FileManagerPanel {
    pub(super) fn extract_archive(
        &mut self,
        name: String,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_extract.is_some() {
            window.push_notification(Notification::info(t!("FileManager.extract_running")), cx);
            return;
        }

        let Some(command) =
            build_remote_extract_command(&path, &name, ExtractConflictAction::Overwrite)
        else {
            window.push_notification(
                Notification::error(t!("FileManager.extract_unsupported")),
                cx,
            );
            return;
        };
        let Some(check_command) = build_remote_extract_conflict_check_command(&path, &name) else {
            window.push_notification(
                Notification::error(t!("FileManager.extract_unsupported")),
                cx,
            );
            return;
        };

        let session_manager = self.session_manager.clone();
        let view = cx.entity().clone();
        let task = Tokio::spawn(cx, async move {
            remote_extract_has_conflict(session_manager, &check_command).await
        });

        window
            .spawn(cx, async move |cx| match task.await {
                Ok(Ok(has_conflict)) => {
                    let _ = view.update_in(cx, |this, window, cx| {
                        if has_conflict {
                            this.show_extract_conflict_dialog(name, path, command, window, cx);
                        } else {
                            this.start_extract_archive(name, path, command, window, cx);
                        }
                    });
                }
                Ok(Err(error)) => {
                    let message = t!("FileManager.extract_check_failed", error = error).to_string();
                    let _ = view.update_in(cx, |_this, window, cx| {
                        window.push_notification(Notification::error(message), cx);
                    });
                }
                Err(error) => {
                    let message = t!("FileManager.extract_check_failed", error = error).to_string();
                    let _ = view.update_in(cx, |_this, window, cx| {
                        window.push_notification(Notification::error(message), cx);
                    });
                }
            })
            .detach();
    }

    pub(super) fn show_extract_conflict_dialog(
        &mut self,
        name: String,
        path: String,
        overwrite_command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(skip_command) =
            build_remote_extract_command(&path, &name, ExtractConflictAction::SkipExisting)
        else {
            window.push_notification(
                Notification::error(t!("FileManager.extract_unsupported")),
                cx,
            );
            return;
        };

        let view = cx.entity().clone();
        window.open_dialog(cx, move |dialog, _window, _cx| {
            let view_skip = view.clone();
            let view_overwrite = view.clone();
            let skip_name = name.clone();
            let skip_path = path.clone();
            let overwrite_name = name.clone();
            let overwrite_path = path.clone();
            let skip_command = skip_command.clone();
            let overwrite_command = overwrite_command.clone();

            dialog
                .title(t!("FileManager.extract_conflict_title").to_string())
                .w(px(380.))
                .child(div().text_sm().child(t!(
                    "FileManager.extract_conflict_message",
                    name = name.clone()
                )))
                .child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("extract-cancel")
                                .label(t!("Common.cancel").to_string())
                                .ghost()
                                .on_click(|_, window, cx| {
                                    window.close_dialog(cx);
                                }),
                        )
                        .child(
                            Button::new("extract-skip-existing")
                                .label(t!("FileManager.extract_skip_existing").to_string())
                                .ghost()
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = view_skip.update(cx, |this, cx| {
                                        this.start_extract_archive(
                                            skip_name.clone(),
                                            skip_path.clone(),
                                            skip_command.clone(),
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .child(
                            Button::new("extract-overwrite")
                                .label(t!("Conflict.overwrite").to_string())
                                .primary()
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = view_overwrite.update(cx, |this, cx| {
                                        this.start_extract_archive(
                                            overwrite_name.clone(),
                                            overwrite_path.clone(),
                                            overwrite_command.clone(),
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        ),
                )
        });
    }

    pub(super) fn start_extract_archive(
        &mut self,
        name: String,
        _path: String,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_extract.is_some() {
            window.push_notification(Notification::info(t!("FileManager.extract_running")), cx);
            return;
        }

        self.active_extract = Some(ActiveExtract { name: name.clone() });
        cx.notify();

        let session_manager = self.session_manager.clone();
        let view = cx.entity().clone();
        let task = Tokio::spawn(cx, async move {
            exec_remote_command(session_manager, &command).await
        });

        window
            .spawn(cx, async move |cx| match task.await {
                Ok(Ok(_)) => {
                    let _ = view.update_in(cx, |this, window, cx| {
                        this.active_extract = None;
                        window.push_notification(
                            Notification::success(t!("FileManager.extract_success")),
                            cx,
                        );
                        this.refresh_dir(cx);
                    });
                }
                Ok(Err(error)) => {
                    let message = t!("FileManager.extract_failed", error = error).to_string();
                    let _ = view.update_in(cx, |this, window, cx| {
                        this.active_extract = None;
                        window.push_notification(Notification::error(message), cx);
                    });
                }
                Err(error) => {
                    let message = t!("FileManager.extract_failed", error = error).to_string();
                    let _ = view.update_in(cx, |this, window, cx| {
                        this.active_extract = None;
                        window.push_notification(Notification::error(message), cx);
                    });
                }
            })
            .detach();
    }
}
