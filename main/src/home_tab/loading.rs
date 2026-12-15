use super::*;

impl HomePage {
    pub(super) fn load_workspaces(&mut self, cx: &mut Context<Self>) {
        let storage = cx.global::<GlobalStorageState>().storage.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            use one_core::gpui_tokio::Tokio;
            use one_core::storage::WorkspaceRepository;
            use one_core::storage::traits::Repository;

            // 同步 SQLite 查询放到 tokio 线程池，避免阻塞 UI 线程
            // （WAL 模式下单次查询虽快，但写锁竞争时 busy_timeout 可达 5 秒）。
            let result = Tokio::spawn_result(cx, async move {
                let repo = storage
                    .get::<WorkspaceRepository>()
                    .ok_or_else(|| anyhow::anyhow!("WorkspaceRepository not found"))?;
                repo.list()
            })
            .await;

            match result {
                Ok(workspaces) => {
                    _ = this.update(cx, |this, cx| {
                        this.workspaces = workspaces;
                        this.workspaces_loaded = true;
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::error!("Task join error: {}", e);
                }
            }
        })
        .detach();
    }

    pub(super) fn load_connections(&mut self, cx: &mut Context<Self>) {
        // 主密钥仍在后台恢复：此时「无密钥」不代表锁定，等恢复完成后再统一加载。
        if self.master_key_restore_pending {
            return;
        }

        if self.saved_connections_locked() {
            tracing::warn!("{}", t!("HomeSession.master_key_locked_postpone_load"));
            self.connections.clear();
            cx.notify();
            return;
        }

        let storage = cx.global::<GlobalStorageState>().storage.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            use one_core::gpui_tokio::Tokio;
            use one_core::storage::ConnectionRepository;
            use one_core::storage::traits::Repository;

            // 同步 SQLite 查询 + 逐条参数解密放到 tokio 线程池：
            // 连接数较多时解密本身即是毫秒级 CPU 占用，不应占用 UI 线程。
            let result = Tokio::spawn_result(cx, async move {
                let repo = storage
                    .get::<ConnectionRepository>()
                    .ok_or_else(|| anyhow::anyhow!("ConnectionRepository not found"))?;
                repo.list()
            })
            .await;

            match result {
                Ok(connections) => {
                    _ = this.update(cx, |this, cx| {
                        this.connections = connections;
                        this.connections_loaded = true;
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::error!("Task join error: {}", e);
                }
            }
        })
        .detach();
    }

    pub(super) fn refresh_local_home_data(&mut self, cx: &mut Context<Self>) {
        self.load_workspaces(cx);
        self.load_connections(cx);
        let settings = crate::setting_tab::AppSettings::reload_global_from_disk(cx);

        cx.defer(move |cx| {
            let Some(home) = cx.try_global::<crate::omnihub_app::GlobalHomePage>() else {
                return;
            };
            let Some(window_id) = cx.active_window() else {
                return;
            };

            let home_page = home.home_page.clone();
            let _ = cx.update_window(window_id, move |_, window, cx| {
                home_page.update(cx, |home_page, cx| {
                    home_page.apply_app_settings(&settings, window, cx);
                });
            });
        });
    }

    pub(super) fn maybe_prompt_connection_restore(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.connection_restore_prompt_opened
            || !self.workspaces_loaded
            || !self.connections_loaded
        {
            return;
        }

        let Some(snapshot) = self.pending_connection_restore_snapshot.clone() else {
            return;
        };

        // 后台探测完成：拿到 window 后统一决策（空条目跳过，否则打开恢复对话框）。
        if let Some(items) = self.connection_restore_probed_items.take() {
            self.connection_restore_prompt_opened = true;
            let home_page = cx.entity();
            window.defer(cx, move |window, cx| {
                if items.is_empty() {
                    // 避免在 render 阶段直接清理状态，延后到窗口事件循环中执行。
                    let _ = home_page.update(cx, |home, cx| {
                        home.skip_pending_connection_restore(window, cx);
                    });
                } else {
                    open_connection_restore_dialog(home_page, items, window, cx);
                }
            });
            return;
        }

        if self.connection_restore_probe_pending {
            return;
        }

        // PTY 探测包含 socket 连接（最多 3s 重试）与逐会话 500ms 轮询，
        // 放到后台执行，避免首帧渲染被阻塞。
        self.connection_restore_probe_pending = true;
        let mut resolved_items =
            resolve_restore_items(&snapshot, &self.connections, &self.workspaces);
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let items = smol::unblock(move || {
                crate::connection_restore::probe_pty_sessions(&mut resolved_items);
                resolved_items
            })
            .await;
            _ = this.update(cx, |this, cx| {
                this.connection_restore_probe_pending = false;
                // 恢复流程已被清理（用户已跳过/已恢复）时，丢弃迟到的探测结果。
                if this.pending_connection_restore_snapshot.is_none() {
                    return;
                }
                this.connection_restore_probed_items = Some(items);
                cx.notify();
            });
        })
        .detach();
    }

    /// 仅清理连接恢复快照状态，不涉及标签页操作
    pub(super) fn clear_connection_restore_state(&mut self) {
        self.pending_connection_restore_snapshot = None;
        self.connection_restore_prompt_opened = false;
        self.connection_restore_probe_pending = false;
        self.connection_restore_probed_items = None;
        crate::connection_restore::clear_pending_connection_restore_snapshot();
    }
}
