use super::*;

impl TerminalView {
    pub fn reconnect(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.reconnect_internal(false, cx);
    }

    pub fn reconnect_with_auto_accept_keys(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reconnect_internal(true, cx);
    }

    pub(super) fn reconnect_internal(&mut self, auto_accept_keys: bool, cx: &mut Context<Self>) {
        // 必须在 terminal.reconnect 之前取工作目录：reconnect 会 reset_terminal_surface，
        // 清空 current_working_dir。
        let working_dir = self
            .terminal
            .read(cx)
            .current_working_dir()
            .map(str::to_string);
        self.terminal.update(cx, |terminal, cx| {
            if auto_accept_keys {
                terminal.reconnect_with_auto_accept_keys(cx);
            } else {
                terminal.reconnect(cx);
            }
        });
        self.spawn_post_reconnect_sidebar_sync(working_dir, cx);
    }

    /// B3：用户确认"信任新主机并连接"。写入 known_hosts 由终端模型完成，
    /// 成功后沿用与 reconnect 相同的 sidebar（文件管理器/监控）重连逻辑。
    pub fn trust_new_host_and_reconnect(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let working_dir = self
            .terminal
            .read(cx)
            .current_working_dir()
            .map(str::to_string);
        self.terminal.update(cx, |terminal, cx| {
            terminal.trust_new_host_and_reconnect(cx);
        });
        self.spawn_post_reconnect_sidebar_sync(working_dir, cx);
    }

    /// 重连成功后同步 sidebar 的文件管理器与服务器监控面板。
    pub(super) fn spawn_post_reconnect_sidebar_sync(
        &self,
        working_dir: Option<String>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            loop {
                let state = match this.update(cx, |this, cx| {
                    this.terminal.read(cx).connection_state().clone()
                }) {
                    Ok(state) => state,
                    Err(_) => break,
                };

                match state {
                    ConnectionState::Connected => {
                        let _ = this.update(cx, |this, cx| {
                            this.sidebar.update(cx, |sidebar, cx| {
                                sidebar.reconnect_file_manager(working_dir.clone(), cx);
                                sidebar.reconnect_server_monitor(cx);
                            });
                        });
                        break;
                    }
                    ConnectionState::Disconnected { .. } => break,
                    ConnectionState::Connecting => {
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                    }
                }
            }
        })
        .detach();
    }
}
