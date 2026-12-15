#[cfg(target_os = "macos")]
use super::TerminalView;
use super::{
    DEFAULT_FONT_SIZE, UnbracketedPasteHazard, alt_screen_scroll_arrow,
    detect_unbracketed_paste_hazard, encode_mouse_modifiers, has_trailing_line_continuation,
    has_unterminated_shell_quote, history_prompt_available, history_prompt_dropdown_origin,
    history_prompt_overlay_bounds, mouse_button_code, multiline_non_empty_line_count,
    preserve_theme_typography, sgr_mouse_button_report, sgr_mouse_mode_enabled,
    sgr_mouse_wheel_report, should_defer_inline_history_prompt_input_to_text_system,
    should_defer_sgr_left_press, should_dismiss_history_prompt_for_keystroke,
    should_dismiss_history_prompt_for_mouse, should_dismiss_history_prompt_for_scroll,
    should_extend_selection_on_shift_click, should_reset_history_prompt_for_terminal_event,
    should_scroll_to_bottom_on_user_input, should_start_selection_from_pending_sgr_press,
    take_whole_scroll_lines, trim_recovery_content_to_recent_chars,
};
use crate::history_prompt::{HistoryPromptAccept, HistoryPromptState};
use crate::theme::TerminalTheme;
use alacritty_terminal::index::{Column, Line, Point as AlacPoint};
use alacritty_terminal::term::TermMode;
#[cfg(target_os = "macos")]
use gpui::TestAppContext;
use gpui::{Bounds, Keystroke, Modifiers, MouseButton, Point, SharedString, px, size};
use std::cell::Cell as StdCell;
#[cfg(target_os = "macos")]
use std::{
    thread,
    time::{Duration, Instant},
};
#[cfg(target_os = "macos")]
use terminal::LocalConfig;
use terminal::terminal::{TerminalConnectionKind, TerminalModelEvent};

mod activity;
mod history;
mod keyboard_and_mouse;
mod paste;
mod scroll_and_theme;
