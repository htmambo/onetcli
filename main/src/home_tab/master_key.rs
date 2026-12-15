use super::*;

impl HomePage {
    pub(crate) fn ensure_master_key_ready_for_new_connection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_master_key_ready_for_new_connection() {
            return true;
        }

        self.show_encryption_key_dialog(window, cx);
        false
    }

    pub(crate) fn is_master_key_ready_for_new_connection(&self) -> bool {
        crypto::has_master_key()
    }

    pub(super) fn ensure_master_key_ready_for_saved_connections(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.saved_connections_locked() {
            return true;
        }

        self.show_encryption_key_dialog(window, cx);
        false
    }

    pub(super) fn saved_connections_locked(&self) -> bool {
        crypto::has_repo_password_set() && !crypto::has_master_key()
    }

    pub(super) fn show_encryption_key_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.master_key_dialog_open {
            return;
        }
        self.master_key_dialog_open = true;

        let view = cx.entity();
        let has_password_set = crypto::has_repo_password_set();
        let has_key_in_memory = crypto::has_master_key();
        let is_first_setup = !has_password_set;
        let is_change_mode = has_password_set && has_key_in_memory;
        // S2 后：主密钥不再长期驻留静态变量；raw_master_key_for_sync 内部已 fallback
        // 到 key_storage 后端读取，无需在调用方再做二次回退。
        let initial_master_key = crypto::raw_master_key_for_sync();

        let key_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx)
                .placeholder(t!("Encryption.repo_password_placeholder"))
                .masked(true);

            if let Some(ref value) = initial_master_key {
                // 预填到 UI：转成 SharedString 避免生命周期问题。
                // 注意：这里会有一次 String 副本（S2 接受，因为仅 UI 预填路径，
                // 不参与加解密数据通路）。
                state = state.default_value(SharedString::new(value.to_string()));
            }

            state
        });

        let error_message = cx.new(|_| Option::<String>::None);

        let key_input_for_ok = key_input.clone();
        let error_msg_for_ok = error_message.clone();

        let key_input_for_render = key_input.clone();
        let error_msg_for_render = error_message.clone();

        let dialog_title = if is_first_setup {
            t!("Encryption.set_repo_password")
        } else if is_change_mode {
            t!("Encryption.change_repo_password")
        } else {
            t!("Encryption.unlock_repo_password")
        };

        window.open_dialog(cx, move |dialog, _window, cx| {
            let key_input_ok = key_input_for_ok.clone();
            let error_msg_ok = error_msg_for_ok.clone();

            dialog
                .title(dialog_title.to_string())
                .width(px(450.))
                .confirm()
                .on_ok(move |_, _window, cx| {
                    let input_key = key_input_ok.read(cx).text().to_string();

                    if input_key.is_empty() {
                        error_msg_ok.update(cx, |msg, cx| {
                            *msg = Some(t!("Encryption.key_empty").to_string());
                            cx.notify();
                        });
                        return false;
                    }

                    if is_first_setup {
                        crypto::set_master_key(&input_key);
                        return true;
                    }

                    if is_change_mode {
                        let old_key = match crypto::raw_master_key_for_sync() {
                            Some(key) if !key.is_empty() => key.to_string(),
                            _ => {
                                error_msg_ok.update(cx, |msg, cx| {
                                    *msg = Some(t!("Encryption.password_incorrect").to_string());
                                    cx.notify();
                                });
                                return false;
                            }
                        };

                        if input_key != old_key {
                            match crypto::change_master_key(&old_key, &input_key, &input_key) {
                                Ok(()) => {
                                    let storage = cx.global::<GlobalStorageState>().storage.clone();
                                    // 重加密全部连接 = 逐条解密 + 重加密 + DB 写，
                                    // 连接数多时是秒级开销，放到 tokio 线程池执行。
                                    let error_msg_for_task = error_msg_ok.clone();
                                    cx.spawn(async move |cx| {
                                        use one_core::gpui_tokio::Tokio;

                                        let result =
                                            Tokio::spawn_result(cx, async move {
                                                re_encrypt_all_connections(&storage)
                                            })
                                            .await;
                                        match result {
                                            Ok(count) => {
                                                tracing::info!(
                                                    "{}",
                                                    t!(
                                                        "HomeSession.re_encrypt_local_connections_succeeded",
                                                        count = count
                                                    )
                                                );
                                            }
                                            Err(e) => {
                                                tracing::error!(
                                                    "{}",
                                                    t!(
                                                        "HomeSession.re_encrypt_local_connections_failed",
                                                        error = e.to_string()
                                                    )
                                                );
                                                cx.update(|cx| {
                                                    error_msg_for_task.update(cx, |msg, cx| {
                                                        *msg = Some(e.to_string());
                                                        cx.notify();
                                                    });
                                                });
                                            }
                                        }
                                    })
                                    .detach();
                                }
                                Err(e) => {
                                    error_msg_ok.update(cx, |msg, cx| {
                                        *msg = Some(e.to_string());
                                        cx.notify();
                                    });
                                    return false;
                                }
                            }
                        }

                        return true;
                    }

                    match crypto::verify_and_set_master_key(&input_key) {
                        Ok(()) => true,
                        Err(_) => {
                            error_msg_ok.update(cx, |msg, cx| {
                                *msg = Some(t!("Encryption.password_incorrect").to_string());
                                cx.notify();
                            });
                            false
                        }
                    }
                })
                .on_close({
                    let view_for_sync = view.clone();
                    move |_window, _result, cx| {
                        view_for_sync.update(cx, |this, cx| {
                            this.master_key_dialog_open = false;
                            if crypto::has_master_key() {
                                // A1：主密钥就绪后对存量明文敏感字段做一次性重加密。
                                // 幂等且无版本门（每次解锁都跑）：过渡期内老客户端
                                // 仍可能经云同步把明文写回本地，重复扫描才能收敛。
                                let storage = cx.global::<GlobalStorageState>().storage.clone();
                                match one_core::storage::sensitive_migration::migrate_encrypt_existing_sensitive_fields(&storage) {
                                    Ok((cert_n, conn_n)) => {
                                        tracing::info!(
                                            target: "sensitive_migration",
                                            cert_rows = cert_n,
                                            conn_rows = conn_n,
                                            "A1 敏感字段迁移完成"
                                        );
                                    }
                                    Err(e) => {
                                        // 迁移失败不阻塞解锁流程，下次解锁重试
                                        tracing::error!(
                                            target: "sensitive_migration",
                                            error = %e,
                                            "A1 敏感字段迁移失败"
                                        );
                                    }
                                }
                                // 密钥已就绪后刷新连接列表，修复启动时序导致的空密码回显
                                this.load_connections(cx);
                                if this.can_auto_sync(cx) {
                                    tracing::info!(
                                        "{}",
                                        t!("HomeSession.master_key_unlock_succeeded_auto_sync")
                                    );
                                    this.trigger_sync(cx);
                                }
                            }
                        });
                    }
                })
                .child(
                    v_flex()
                        .gap_4()
                        .p_4()
                        .bg(cx.theme().background)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .text_sm()
                                        .flex_shrink_0()
                                        .w(px(80.))
                                        .child(t!("Encryption.repo_password_label").to_string()),
                                )
                                .child(Input::new(&key_input_for_render).mask_toggle().w_full()),
                        )
                        .child(
                            v_flex()
                                .gap_2()
                                .child(
                                    div().text_base().font_weight(FontWeight::SEMIBOLD).child(
                                        t!("Encryption.remember_password_title").to_string(),
                                    ),
                                )
                                .child(div().text_sm().child(
                                    t!("Encryption.remember_password_detail_local").to_string(),
                                ))
                                .child(div().text_sm().text_color(cx.theme().warning).child(
                                    t!("Encryption.remember_password_detail_cloud").to_string(),
                                )),
                        )
                        .when_some(error_msg_for_render.read(cx).clone(), |this, msg| {
                            this.child(div().text_sm().text_color(cx.theme().danger).child(msg))
                        }),
                )
        });
    }
}
