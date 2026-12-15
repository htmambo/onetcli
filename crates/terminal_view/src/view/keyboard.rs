use super::*;

impl TerminalView {
    pub(super) fn write_to_pty(&mut self, data: Vec<u8>, cx: &mut Context<Self>) {
        // 使用 scrollbar snapshot 获取 display_offset，避免独立加锁
        let display_offset = self.scrollbar_handle.snapshot().display_offset;
        if should_scroll_to_bottom_on_user_input(
            display_offset,
            &self.scrollbar_handle.future_display_offset,
        ) {
            self.terminal.update(cx, |terminal, _| {
                terminal
                    .term()
                    .lock()
                    .scroll_display(alacritty_terminal::grid::Scroll::Bottom);
            });
        }
        self.terminal.read(cx).write_user_input(&data);
    }

    pub(super) fn commit_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if !text.is_empty() {
            if self.history_prompt_enabled(cx) {
                self.apply_inline_input_to_history_prompt(text, cx);
            }
            self.write_to_pty(text.as_bytes().to_vec(), cx);
        }
    }

    pub(super) fn set_marked_text(
        &mut self,
        text: String,
        range: Option<std::ops::Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        // Wayland preedit 不携带 marked range（恒为 None），若原样存储，
        // gpui 的 get_ime_area 会因 marked_text_range 返回 None 而跳过
        // set_cursor_rectangle，输入法候选窗回退到窗口左上角。
        // 这里补一个范围仅为让 marked_text_range 返回 Some，
        // 实际 IME 定位由 bounds_for_range 按终端光标位置计算。
        let marked_range = range.or_else(|| (!text.is_empty()).then_some(0..text.len()));
        self.ime_state = Some(ImeState { marked_range });
        cx.notify();
    }

    pub(super) fn clear_marked_text(&mut self, cx: &mut Context<Self>) {
        if self.ime_state.is_some() {
            self.ime_state = None;
            cx.notify();
        }
    }

    pub(super) fn marked_text_range(&self) -> Option<std::ops::Range<usize>> {
        self.ime_state
            .as_ref()
            .and_then(|state| state.marked_range.clone())
    }

    pub(super) fn handle_key_event(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 输入时暂停闪烁
        if self.cursor_blink_enabled {
            self.blink_manager.update(cx, BlinkCursor::pause);
        }

        #[cfg(target_os = "macos")]
        if event.keystroke.modifiers.platform && event.keystroke.key == "v" {
            self.paste(&Paste, _window, cx);
            return;
        }

        #[cfg(not(target_os = "macos"))]
        if event.keystroke.modifiers.control
            && event.keystroke.modifiers.shift
            && event.keystroke.key == "v"
        {
            self.paste(&Paste, _window, cx);
            return;
        }

        #[cfg(target_os = "macos")]
        if event.keystroke.modifiers.platform && event.keystroke.key == "c" {
            self.copy(&Copy, _window, cx);
            return;
        }

        #[cfg(not(target_os = "macos"))]
        if event.keystroke.modifiers.control
            && event.keystroke.modifiers.shift
            && event.keystroke.key == "c"
        {
            self.copy(&Copy, _window, cx);
            return;
        }

        let mode = self.terminal.read(cx).mode();

        if mode.contains(TermMode::VI) {
            self.hide_history_prompt_dropdown();
            self.handle_vi_key_event(event, cx);
            return;
        }

        let modifiers = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        tracing::debug!(
            target: "terminal.history_prompt",
            reason = "key_event",
            key,
            modifiers = ?modifiers,
            shell_mode = ?mode,
            "terminal key event"
        );

        if modifiers.control && !modifiers.alt && !modifiers.platform && key == "r" {
            if self.start_history_search(cx) {
                return;
            }
        }

        if self.history_prompt.mode() == HistoryPromptMode::Search {
            if !self.history_prompt_enabled(cx) {
                self.hide_history_prompt_dropdown();
            } else if !modifiers.control && !modifiers.alt && !modifiers.platform {
                match key {
                    "up" if self.try_navigate_history_prompt(false, cx) => return,
                    "down" if self.try_navigate_history_prompt(true, cx) => return,
                    "right" | "enter" if self.try_accept_history_prompt(cx) => return,
                    "backspace" => {
                        self.history_prompt.backspace();
                        self.refresh_history_prompt_matches(cx);
                        cx.notify();
                        return;
                    }
                    "escape" => {
                        self.exit_history_search(cx);
                        return;
                    }
                    "space" => {
                        self.history_prompt.append_text(" ");
                        self.refresh_history_prompt_matches(cx);
                        cx.notify();
                        return;
                    }
                    _ if key.len() == 1 => {
                        self.history_prompt.append_text(key);
                        self.history_prompt.show_dropdown();
                        self.refresh_history_prompt_matches(cx);
                        cx.notify();
                        return;
                    }
                    _ => {
                        self.hide_history_prompt_dropdown();
                    }
                }
            } else {
                self.hide_history_prompt_dropdown();
            }
        }

        if modifiers.control && !modifiers.alt && !modifiers.platform {
            match key {
                "u" | "c" => self.clear_history_prompt(),
                // Ctrl+Right: 逐词接受建议
                "right" if self.try_accept_next_word_history_prompt(cx) => return,
                _ if should_dismiss_history_prompt_for_keystroke(&event.keystroke) => {
                    self.dismiss_history_prompt();
                }
                _ => self.hide_history_prompt_dropdown(),
            }
        }

        if !modifiers.control && !modifiers.alt && !modifiers.platform {
            match key {
                "up" if self.try_navigate_history_prompt(false, cx) => return,
                "down" if self.try_navigate_history_prompt(true, cx) => return,
                "right" if self.try_accept_history_prompt(cx) => return,
                "backspace" => {
                    if self.history_prompt_enabled(cx) {
                        self.history_prompt.backspace();
                        self.refresh_history_prompt_matches(cx);
                    }
                }
                "enter" => {
                    if self.try_accept_history_prompt(cx) {
                        return;
                    }
                    if self.connection_kind(cx) == TerminalConnectionKind::Local
                        && self.history_prompt.is_valid()
                    {
                        let command = self.history_prompt.input().to_string();
                        self.terminal.update(cx, |terminal, cx| {
                            terminal.record_command(&command, cx);
                        });
                    }
                    self.clear_history_prompt();
                }
                "left" | "home" | "end" | "delete" => {
                    self.dismiss_history_prompt();
                }
                "pageup" | "pagedown" => {
                    self.dismiss_history_prompt();
                }
                "escape" => {
                    self.dismiss_history_prompt();
                    return;
                }
                _ => {
                    if should_defer_inline_history_prompt_input_to_text_system(&event.keystroke) {
                        // 普通文本输入统一走 EntityInputHandler::replace_text_in_range -> commit_text，
                        // 避免 keydown 与文本系统各自追加一次，导致 history_prompt 双写。
                    } else if should_dismiss_history_prompt_for_keystroke(&event.keystroke) {
                        self.dismiss_history_prompt();
                    }
                }
            }
        } else if modifiers.alt && !modifiers.control && !modifiers.platform {
            // Alt+F: 逐词接受建议（emacs 风格）
            if key == "f" && self.try_accept_next_word_history_prompt(cx) {
                return;
            }
            self.dismiss_history_prompt();
        } else {
            self.dismiss_history_prompt();
        }

        if let Some(esc_str) = crate::keys::to_esc_str(&event.keystroke, &mode, false) {
            let bytes = match esc_str {
                Cow::Borrowed(s) => s.as_bytes().to_vec(),
                Cow::Owned(s) => s.into_bytes(),
            };
            self.write_to_pty(bytes, cx);
        }
    }
}
