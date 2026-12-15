use super::*;

#[test]
fn user_input_scroll_clears_pending_offset_even_when_already_at_bottom() {
    let pending_display_offset = StdCell::new(Some(12));

    assert!(!should_scroll_to_bottom_on_user_input(
        0,
        &pending_display_offset
    ));
    assert_eq!(pending_display_offset.take(), None);
}

#[test]
fn user_input_scroll_requests_bottom_when_terminal_is_scrolled_up() {
    let pending_display_offset = StdCell::new(Some(12));

    assert!(should_scroll_to_bottom_on_user_input(
        5,
        &pending_display_offset
    ));
    assert_eq!(pending_display_offset.take(), None);
}

#[test]
fn preserve_theme_typography_keeps_current_font_configuration() {
    let current = TerminalTheme::ocean()
        .with_font_size(18.0)
        .with_font_family("Fira Code")
        .with_font_fallbacks(vec![SharedString::from("Noto Sans Mono CJK SC")])
        .with_line_height_scale(1.8);
    let target = TerminalTheme::paper();

    let merged = preserve_theme_typography(&current, &target);

    assert_eq!(merged.name, target.name);
    assert_eq!(merged.background, target.background);
    assert_eq!(merged.foreground, target.foreground);
    assert_eq!(f32::from(merged.font_size), 18.0);
    assert_eq!(merged.font_family, SharedString::from("Fira Code"));
    assert_eq!(
        merged.font_fallbacks,
        vec![SharedString::from("Noto Sans Mono CJK SC")]
    );
    assert!((merged.line_height_scale - 1.8).abs() < f32::EPSILON);
}
