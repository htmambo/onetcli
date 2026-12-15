use super::*;

impl TerminalView {
    /// Get all available themes
    pub fn available_themes() -> Vec<TerminalTheme> {
        TerminalTheme::all()
    }

    /// 设置字体大小
    pub fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let clamped = size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        let current = f32::from(self.current_theme.font_size);
        if (current - clamped).abs() < f32::EPSILON {
            return;
        }
        let _ = update_settings(cx, move |settings| {
            settings.font_size = clamped;
        });
    }

    pub fn apply_terminal_settings(
        &mut self,
        font_size: f32,
        font_family: impl Into<SharedString>,
        font_ligatures_enabled: bool,
        line_height_scale: f32,
        auto_copy: bool,
        autocomplete_enabled: bool,
        middle_click_paste: bool,
        sync_path: bool,
        vim_scroll_to_arrow_keys: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 字体大小
        let clamped = font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        let current = f32::from(self.current_theme.font_size);
        if (current - clamped).abs() >= f32::EPSILON {
            self.current_theme.font_size = px(clamped);
            self.font_size = self.current_theme.font_size;
            self.line_height = self.current_theme.line_height();
        }

        let font_family = font_family.into();
        if self.current_theme.font_family != font_family {
            self.current_theme.font_family = font_family;
        }
        self.font_ligatures_enabled = font_ligatures_enabled;

        let clamped_line_height =
            line_height_scale.clamp(MIN_LINE_HEIGHT_SCALE, MAX_LINE_HEIGHT_SCALE);
        if (self.current_theme.line_height_scale - clamped_line_height).abs() >= f32::EPSILON {
            self.current_theme.line_height_scale = clamped_line_height;
            self.line_height = self.current_theme.line_height();
        }

        self.auto_copy_on_select = auto_copy;
        self.apply_autocomplete_enabled(autocomplete_enabled, cx);
        if !self.history_prompt_enabled(cx) {
            self.suggestion_debounce.take();
            self.hide_history_prompt_dropdown();
            self.dismiss_history_prompt_matches();
        }
        self.middle_click_paste = middle_click_paste;
        self.vim_scroll_to_arrow_keys = vim_scroll_to_arrow_keys;

        self.terminal.update(cx, |terminal, _cx| {
            terminal.set_sync_path_with_terminal(sync_path);
        });

        let theme = self.current_theme.clone();
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.update_current_theme(&theme, window, cx);
            sidebar.set_auto_copy(auto_copy, cx);
            sidebar.set_middle_click_paste(middle_click_paste, cx);
            sidebar.set_vim_scroll_to_arrow_keys(vim_scroll_to_arrow_keys, cx);
            sidebar.set_sync_path_enabled(sync_path, cx);
        });

        cx.notify();
    }

    pub(super) fn apply_settings_snapshot(
        &mut self,
        settings: &TerminalSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_terminal_settings(
            settings.font_size,
            self.current_theme.font_family.clone(),
            self.font_ligatures_enabled,
            self.current_theme.line_height_scale,
            settings.auto_copy,
            settings.enable_autocomplete,
            settings.middle_click_paste,
            settings.sync_path_with_terminal,
            settings.vim_scroll_to_arrow_keys,
            window,
            cx,
        );
        self.apply_cursor_blink(settings.cursor_blink, window, cx);
        self.apply_confirm_multiline_paste(settings.confirm_multiline_paste, cx);
        self.apply_confirm_high_risk_command(settings.confirm_high_risk_command, cx);
        self.apply_custom_highlight_rules(&settings.custom_highlights, cx);
    }

    pub(super) fn apply_custom_highlight_rules(
        &mut self,
        rules: &[TerminalHighlightRule],
        cx: &mut Context<Self>,
    ) {
        if let Some(addon) = self
            .addon_manager
            .get_as_mut::<CustomHighlightAddon>("custom_highlights")
        {
            addon.set_rules(rules);
        }
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_custom_highlights(rules.to_vec(), cx);
        });
        cx.notify();
    }

    /// 应用主题（不 emit 事件，用于跨 tab 同步）
    pub fn apply_theme(
        &mut self,
        theme: &TerminalTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_theme_state(theme, window, cx);
    }

    /// 应用光标闪烁（不 emit 事件，用于跨 tab 同步）
    pub fn apply_cursor_blink(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cursor_blink_enabled = enabled;
        if enabled {
            if self.focus_handle.is_focused(window) {
                self.blink_manager.update(cx, BlinkCursor::start);
            }
        } else {
            self.blink_manager.update(cx, BlinkCursor::stop);
        }
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_cursor_blink(enabled, cx);
        });
        cx.notify();
    }

    /// 应用多行粘贴确认（不 emit 事件，用于跨 tab 同步）
    pub fn apply_confirm_multiline_paste(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.confirm_multiline_paste = enabled;
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_confirm_multiline_paste(enabled, cx);
        });
        cx.notify();
    }

    /// 应用高危命令确认（不 emit 事件，用于跨 tab 同步）
    pub fn apply_confirm_high_risk_command(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.confirm_high_risk_command = enabled;
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_confirm_high_risk_command(enabled, cx);
        });
        cx.notify();
    }

    pub fn apply_local_restore_state(
        &mut self,
        state: &LocalTerminalRestoreState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let font_size = state
            .font_size
            .unwrap_or_else(|| f32::from(self.current_theme.font_size));
        let font_family = state
            .font_family
            .as_deref()
            .filter(|family| !family.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.current_theme.font_family.to_string());
        let font_ligatures = state.font_ligatures.unwrap_or(self.font_ligatures_enabled);
        let line_height_scale = state
            .line_height_scale
            .unwrap_or(self.current_theme.line_height_scale);
        let auto_copy = state.auto_copy.unwrap_or(self.auto_copy_on_select);
        let middle_click_paste = state.middle_click_paste.unwrap_or(self.middle_click_paste);

        self.apply_terminal_settings(
            font_size,
            font_family,
            font_ligatures,
            line_height_scale,
            auto_copy,
            self.autocomplete_enabled,
            middle_click_paste,
            false,
            self.vim_scroll_to_arrow_keys,
            window,
            cx,
        );

        if let Some(theme_name) = state.theme_name.as_deref() {
            self.apply_theme_override_by_name(theme_name, window, cx);
        } else {
            self.theme_override_name = None;
        }

        self.apply_cursor_blink(state.cursor_blink.unwrap_or(false), window, cx);
        self.apply_confirm_multiline_paste(state.confirm_multiline_paste.unwrap_or(true), cx);
        self.apply_confirm_high_risk_command(state.confirm_high_risk_command.unwrap_or(true), cx);
    }

    pub fn sync_sidebar_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let theme = self.current_theme.clone();
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.update_current_theme(&theme, window, cx);
        });
    }

    pub fn set_auto_copy(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.auto_copy_on_select == enabled {
            return;
        }
        let _ = update_settings(cx, move |settings| {
            settings.auto_copy = enabled;
        });
    }

    pub fn apply_autocomplete_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.autocomplete_enabled == enabled {
            return;
        }
        self.autocomplete_enabled = enabled;
        if !enabled {
            self.suggestion_debounce.take();
            self.dismiss_history_prompt();
            self.hide_history_prompt_dropdown();
            self.dismiss_history_prompt_matches();
        }
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_autocomplete_enabled(enabled, cx);
        });
        cx.notify();
    }

    pub fn set_autocomplete_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.autocomplete_enabled == enabled {
            return;
        }
        let _ = update_settings(cx, move |settings| {
            settings.enable_autocomplete = enabled;
        });
        cx.emit(TerminalViewEvent::AutocompleteChanged { enabled });
    }

    pub fn set_middle_click_paste(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.middle_click_paste == enabled {
            return;
        }
        let _ = update_settings(cx, move |settings| {
            settings.middle_click_paste = enabled;
        });
    }

    pub fn set_vim_scroll_to_arrow_keys(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.vim_scroll_to_arrow_keys == enabled {
            return;
        }
        let _ = update_settings(cx, move |settings| {
            settings.vim_scroll_to_arrow_keys = enabled;
        });
    }
}
