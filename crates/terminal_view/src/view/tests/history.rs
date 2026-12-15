use super::*;

#[test]
fn history_prompt_requires_global_autocomplete_switch() {
    let mode = TermMode::empty();

    assert!(!history_prompt_available(
        true,
        TerminalConnectionKind::Local,
        mode,
        true,
    ));
    assert!(!history_prompt_available(
        false,
        TerminalConnectionKind::Local,
        mode,
        true,
    ));
}

#[test]
fn history_prompt_only_remains_available_for_ssh() {
    let mode = TermMode::empty();

    assert!(!history_prompt_available(
        true,
        TerminalConnectionKind::Local,
        mode,
        true,
    ));
    assert!(!history_prompt_available(
        true,
        TerminalConnectionKind::Local,
        mode,
        true,
    ));
    assert!(history_prompt_available(
        true,
        TerminalConnectionKind::Ssh,
        mode,
        true,
    ));
}

#[test]
fn history_prompt_requires_active_shell_prompt_input() {
    let mode = TermMode::empty();
    assert!(!history_prompt_available(
        true,
        TerminalConnectionKind::Ssh,
        mode,
        false,
    ));
    assert!(history_prompt_available(
        true,
        TerminalConnectionKind::Ssh,
        mode,
        true,
    ));
}

#[test]
fn history_prompt_disables_in_terminal_application_mode() {
    let mode = TermMode::MOUSE_MODE;
    assert!(!history_prompt_available(
        true,
        TerminalConnectionKind::Ssh,
        mode,
        true,
    ));
}

#[test]
fn history_prompt_dropdown_flips_above_when_cursor_is_near_bottom() {
    let terminal_bounds = Bounds::new(Point::new(px(12.0), px(12.0)), size(px(800.0), px(280.0)));
    let line_height = px(20.0);
    let cursor_line = 11;
    let cursor_top = terminal_bounds.origin.y + line_height * cursor_line as f32;

    let origin = history_prompt_dropdown_origin(
        terminal_bounds,
        px(8.0),
        line_height,
        cursor_line,
        24,
        6,
        false,
    );

    assert!(origin.y < cursor_top);
    assert!(origin.y >= terminal_bounds.origin.y);
}

#[test]
fn history_prompt_overlay_bounds_reset_origin_for_local_overlay_positioning() {
    let terminal_bounds = Bounds::new(Point::new(px(96.0), px(144.0)), size(px(800.0), px(280.0)));

    let overlay_bounds = history_prompt_overlay_bounds(terminal_bounds);

    assert_eq!(overlay_bounds.origin, Point::new(px(0.0), px(0.0)));
    assert_eq!(overlay_bounds.size, terminal_bounds.size);
}

#[test]
fn history_prompt_accepts_selected_suggestion_suffix() {
    let mut state = HistoryPromptState::from_input("git st");
    state.set_matches(vec!["git status".to_string()]);

    let accepted = state.accept_selected_suggestion();

    assert_eq!(
        accepted,
        Some(HistoryPromptAccept::AppendSuffix("atus".to_string()))
    );
    assert_eq!(state.input(), "git status");
}

#[test]
fn history_prompt_navigation_restores_original_input() {
    let mut state = HistoryPromptState::from_input("git");
    state.set_matches(vec![
        "git status".to_string(),
        "git stash".to_string(),
        "git switch".to_string(),
    ]);

    assert_eq!(state.navigate_previous().as_deref(), Some("git status"));
    assert_eq!(state.navigate_previous().as_deref(), Some("git stash"));
    assert_eq!(state.navigate_next().as_deref(), Some("git status"));
    assert_eq!(state.navigate_next().as_deref(), Some("git"));
}

#[test]
fn history_prompt_keeps_query_prefix_while_browsing_matches() {
    let mut state = HistoryPromptState::from_input("git s");
    state.set_matches(vec![
        "git status".to_string(),
        "git stash".to_string(),
        "git switch".to_string(),
    ]);

    assert_eq!(state.query_input(), "git s");
    assert_eq!(state.navigate_previous().as_deref(), Some("git status"));
    assert_eq!(state.query_input(), "git s");
    assert_eq!(state.navigate_previous().as_deref(), Some("git stash"));
    assert_eq!(state.query_input(), "git s");
}

#[test]
fn history_prompt_invalidates_multiline_paste() {
    let mut state = HistoryPromptState::from_input("git");

    state.apply_paste("status\nlog");

    assert!(!state.is_valid());
    assert_eq!(state.input(), "");

    state.append_text("c");

    assert_eq!(state.input(), "c");
    assert!(state.matches().is_empty());
}

#[test]
fn history_prompt_dismiss_keeps_current_input() {
    let mut state = HistoryPromptState::from_input("git s");
    state.set_matches(vec!["git status".to_string(), "git stash".to_string()]);

    state.dismiss_matches();

    assert_eq!(state.input(), "git s");
    assert_eq!(state.query_input(), "git s");
    assert!(state.matches().is_empty());
}

#[test]
fn history_prompt_dismisses_on_non_linear_inline_keys() -> anyhow::Result<()> {
    for key in ["left", "ctrl-a", "ctrl-e", "alt-backspace"] {
        anyhow::ensure!(
            should_dismiss_history_prompt_for_keystroke(&Keystroke::parse(key)?),
            "{key}"
        );
    }
    Ok(())
}

#[test]
fn history_prompt_keeps_tracking_for_linear_typing_keys() -> anyhow::Result<()> {
    for key in ["a", "space", "backspace", "down"] {
        anyhow::ensure!(
            !should_dismiss_history_prompt_for_keystroke(&Keystroke::parse(key)?),
            "{key}"
        );
    }
    Ok(())
}

#[test]
fn printable_inline_input_is_deferred_to_text_system() -> anyhow::Result<()> {
    for key in ["a", "shift-a", "space"] {
        anyhow::ensure!(
            should_defer_inline_history_prompt_input_to_text_system(&Keystroke::parse(key)?),
            "{key}"
        );
    }
    Ok(())
}

#[test]
fn special_keys_still_bypass_text_system_defer() -> anyhow::Result<()> {
    for key in ["backspace", "left", "ctrl-a"] {
        anyhow::ensure!(
            !should_defer_inline_history_prompt_input_to_text_system(&Keystroke::parse(key)?),
            "{key}"
        );
    }
    Ok(())
}

#[test]
fn history_prompt_dismisses_on_mouse_interaction() {
    assert!(should_dismiss_history_prompt_for_mouse(MouseButton::Left));
    assert!(should_dismiss_history_prompt_for_mouse(MouseButton::Middle));
    assert!(should_dismiss_history_prompt_for_mouse(MouseButton::Right));
}

#[test]
fn history_prompt_dismisses_on_scroll_navigation() {
    assert!(should_dismiss_history_prompt_for_scroll(1));
    assert!(should_dismiss_history_prompt_for_scroll(-2));
    assert!(!should_dismiss_history_prompt_for_scroll(0));
}

#[test]
fn history_prompt_resets_on_shell_input_start_event() {
    assert!(should_reset_history_prompt_for_terminal_event(
        &TerminalModelEvent::InputStart
    ));
    assert!(should_reset_history_prompt_for_terminal_event(
        &TerminalModelEvent::PromptStart
    ));
    assert!(should_reset_history_prompt_for_terminal_event(
        &TerminalModelEvent::CommandStart
    ));
    assert!(!should_reset_history_prompt_for_terminal_event(
        &TerminalModelEvent::Wakeup
    ));
}
