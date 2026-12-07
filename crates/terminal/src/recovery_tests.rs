// Test setup and assertions must fail fast if their prerequisites are violated.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::{
    GpuiEventProxy, TermConfig, TermDimensions, serialize_term_for_recovery,
    serialize_term_for_recovery_counted,
};
use alacritty_terminal::{
    grid::Dimensions,
    term::Term,
    vte::ansi::{Processor, StdSyncHandler},
};
use tokio::sync::mpsc::unbounded_channel;

fn terminal_with_history(history: usize, output: &[u8]) -> Term<GpuiEventProxy> {
    let (tx, _rx) = unbounded_channel();
    let mut term = Term::new(
        TermConfig {
            scrolling_history: history,
            ..Default::default()
        },
        &TermDimensions { cols: 24, rows: 4 },
        GpuiEventProxy::new(tx),
    );
    Processor::<StdSyncHandler>::new().advance(&mut term, output);
    term
}

#[test]
fn recovery_tail_visits_only_requested_rows_in_large_history() {
    let output = (0..100_000)
        .map(|i| format!("line-{i}\r\n"))
        .collect::<String>();
    let term = terminal_with_history(100_000, output.as_bytes());
    let (content, visited) = serialize_term_for_recovery_counted(&term, 200, 0);
    assert!(term.history_size() > 99_000);
    assert_eq!(visited, 200);
    let content = content.unwrap();
    assert!(content.starts_with("line-99801\r\n"));
    assert!(content.ends_with("line-99999"));
}

#[test]
fn recovery_tail_preserves_wide_combining_wrap_and_filter_order() {
    let term = terminal_with_history(100, "before\r\n中文e\u{301} 🦀\r\n123456789012345678901234wrapped\r\ntype omnihub_prompt_hook\r\nlast\r\n".as_bytes());
    assert_eq!(
        serialize_term_for_recovery(&term, 4, 0).as_deref(),
        Some("中文e\u{301} 🦀\r\nwrapped\r\nlast")
    );
    assert_eq!(
        serialize_term_for_recovery(&term, 10, 2).as_deref(),
        Some("wrapped\r\nlast")
    );
    // Preserve existing out-of-range from_line behavior for persisted callers.
    assert_eq!(
        serialize_term_for_recovery(&term, 3, usize::MAX),
        serialize_term_for_recovery(&term, 3, 0)
    );
}

#[test]
fn recovery_ignores_alternate_screen_and_zero_limit() {
    let mut term = terminal_with_history(10, b"content");
    assert_eq!(serialize_term_for_recovery_counted(&term, 0, 0), (None, 0));
    Processor::<StdSyncHandler>::new().advance(&mut term, b"\x1b[?1049hsecret");
    assert_eq!(serialize_term_for_recovery_counted(&term, 10, 0), (None, 0));
}
