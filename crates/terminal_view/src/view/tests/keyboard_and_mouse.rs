use super::*;

#[test]
fn shift_left_click_extends_existing_terminal_selection_only() {
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    let none = Modifiers::default();

    assert!(should_extend_selection_on_shift_click(
        MouseButton::Left,
        shift,
        true
    ));
    assert!(!should_extend_selection_on_shift_click(
        MouseButton::Left,
        shift,
        false
    ));
    assert!(!should_extend_selection_on_shift_click(
        MouseButton::Left,
        none,
        true
    ));
    assert!(!should_extend_selection_on_shift_click(
        MouseButton::Right,
        shift,
        true
    ));
}

#[test]
fn terminal_selection_has_window_mouse_up_fallback() {
    let source = include_str!("../../view.rs");

    assert!(source.matches("handle_window_mouse_up").count() >= 2);
    assert!(source.contains("window.on_mouse_event({"));
}

#[test]
fn take_whole_scroll_lines_preserves_fractional_remainder() {
    let mut accumulated = 0.4;
    assert_eq!(take_whole_scroll_lines(&mut accumulated), 0);
    assert!((accumulated - 0.4).abs() < f32::EPSILON);

    accumulated += 0.8;
    assert_eq!(take_whole_scroll_lines(&mut accumulated), 1);
    assert!((accumulated - 0.2).abs() < 0.0001);
}

#[test]
fn take_whole_scroll_lines_handles_negative_accumulation() {
    let mut accumulated = -0.45;
    assert_eq!(take_whole_scroll_lines(&mut accumulated), 0);
    assert!((accumulated + 0.45).abs() < f32::EPSILON);

    accumulated -= 0.8;
    assert_eq!(take_whole_scroll_lines(&mut accumulated), -1);
    assert!((accumulated + 0.25).abs() < 0.0001);
}

#[test]
fn alt_screen_scroll_arrow_maps_positive_lines_to_up() {
    assert_eq!(alt_screen_scroll_arrow(1, false), Some("\x1b[A"));
    assert_eq!(alt_screen_scroll_arrow(1, true), Some("\x1bOA"));
}

#[test]
fn terminal_keybindings_bind_ctrl_zero_to_reset_font() {
    let source = include_str!("../../view.rs");
    let binding = format!("{}{}", r#"KeyBinding::new("ctrl-0", "#, "ResetFont");

    assert!(source.contains(&binding));
}

#[test]
fn terminal_keybindings_bind_clear_screen_shortcut() {
    let source = include_str!("../../view.rs");

    assert!(source.contains("TERMINAL_CLEAR_SCREEN_SHORTCUT"));
    assert!(source.contains("ClearScreen"));
}

#[test]
fn terminal_context_menu_exposes_clear_screen() {
    let source = include_str!("../../view.rs");

    assert!(source.contains("ContextMenu.clear_screen_with_shortcut"));
    assert!(source.contains("this.clear_screen(&ClearScreen, window, cx)"));
}

#[test]
fn terminal_reset_font_size_matches_default_font_size() {
    assert_eq!(DEFAULT_FONT_SIZE, 13.0);
}

#[test]
fn terminal_theme_source_defines_font_settings() {
    let source = include_str!("../../theme.rs");

    assert!(source.contains("pub font_size"));
    assert!(source.contains("pub font_family"));
    assert!(source.contains("pub font_fallbacks"));
    assert!(source.contains("pub line_height_scale"));
}

#[test]
fn sgr_mouse_wheel_report_maps_positive_lines_to_wheel_up() {
    assert_eq!(
        sgr_mouse_wheel_report(1, 4, 2).as_deref(),
        Some("\x1b[<64;5;3M")
    );
}

#[test]
fn sgr_mouse_wheel_report_maps_negative_lines_to_wheel_down() {
    assert_eq!(
        sgr_mouse_wheel_report(-1, 4, 2).as_deref(),
        Some("\x1b[<65;5;3M")
    );
    assert_eq!(sgr_mouse_wheel_report(0, 4, 2), None);
}

#[test]
fn sgr_mouse_button_report_uses_capital_m_on_press() {
    // 左键按下，列 0、行 0 -> 转 1-based
    let s = sgr_mouse_button_report(0, 0, 0, true);
    assert_eq!(s, "\x1b[<0;1;1M");
}

#[test]
fn sgr_mouse_button_report_uses_lowercase_m_on_release() {
    let s = sgr_mouse_button_report(2, 9, 4, false);
    // 右键 (button=2) 释放在 1-based col=10 row=5
    assert_eq!(s, "\x1b[<2;10;5m");
}

#[test]
fn sgr_mouse_button_report_supports_modifier_encoded_buttons() {
    // 左键 + shift (4) + ctrl (16) -> button=20
    let s = sgr_mouse_button_report(20, 0, 0, true);
    assert_eq!(s, "\x1b[<20;1;1M");
}

#[test]
fn sgr_mouse_button_report_supports_drag_button_codes() {
    // 拖动事件：button + 32（xterm 拖动位）
    // 左键拖动 = 32
    let s = sgr_mouse_button_report(32, 7, 11, true);
    assert_eq!(s, "\x1b[<32;8;12M");
}

#[test]
fn mouse_button_code_maps_three_main_buttons() {
    assert_eq!(mouse_button_code(MouseButton::Left), Some(0));
    assert_eq!(mouse_button_code(MouseButton::Middle), Some(1));
    assert_eq!(mouse_button_code(MouseButton::Right), Some(2));
}

#[test]
fn encode_mouse_modifiers_packs_shift_alt_control() {
    let none = Modifiers::default();
    assert_eq!(encode_mouse_modifiers(none), 0);

    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    assert_eq!(encode_mouse_modifiers(shift), 4);

    let alt = Modifiers {
        alt: true,
        ..Default::default()
    };
    assert_eq!(encode_mouse_modifiers(alt), 8);

    let ctrl = Modifiers {
        control: true,
        ..Default::default()
    };
    assert_eq!(encode_mouse_modifiers(ctrl), 16);

    let all = Modifiers {
        shift: true,
        alt: true,
        control: true,
        ..Default::default()
    };
    assert_eq!(encode_mouse_modifiers(all), 28);
}

#[test]
fn sgr_mouse_mode_enabled_requires_sgr_and_mouse_reporting() {
    assert!(!sgr_mouse_mode_enabled(TermMode::SGR_MOUSE));
    assert!(!sgr_mouse_mode_enabled(TermMode::MOUSE_REPORT_CLICK));
    assert!(sgr_mouse_mode_enabled(
        TermMode::SGR_MOUSE | TermMode::MOUSE_REPORT_CLICK
    ));
}

#[test]
fn should_defer_sgr_left_press_only_for_plain_left_mouse_in_sgr_mode() {
    let mode = TermMode::SGR_MOUSE | TermMode::MOUSE_REPORT_CLICK;
    let none = Modifiers::default();
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    let control = Modifiers {
        control: true,
        ..Default::default()
    };
    let alt = Modifiers {
        alt: true,
        ..Default::default()
    };
    let platform = Modifiers {
        platform: true,
        ..Default::default()
    };

    assert!(should_defer_sgr_left_press(MouseButton::Left, none, mode));
    assert!(!should_defer_sgr_left_press(MouseButton::Right, none, mode));
    assert!(!should_defer_sgr_left_press(MouseButton::Left, shift, mode));
    assert!(!should_defer_sgr_left_press(
        MouseButton::Left,
        control,
        mode
    ));
    assert!(!should_defer_sgr_left_press(MouseButton::Left, alt, mode));
    assert!(!should_defer_sgr_left_press(
        MouseButton::Left,
        platform,
        mode
    ));
    assert!(!should_defer_sgr_left_press(
        MouseButton::Left,
        none,
        TermMode::default()
    ));
}

#[test]
fn pending_sgr_press_starts_selection_after_mouse_reaches_another_cell() {
    let start = AlacPoint::new(Line(1), Column(1));
    assert!(!should_start_selection_from_pending_sgr_press(start, start));
    assert!(should_start_selection_from_pending_sgr_press(
        start,
        AlacPoint::new(Line(1), Column(2))
    ));
    assert!(should_start_selection_from_pending_sgr_press(
        start,
        AlacPoint::new(Line(2), Column(1))
    ));
}
