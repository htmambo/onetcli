// Test setup and assertions should fail fast instead of masking regressions.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

#[test]
fn duplicate_theme_snapshot_does_not_request_refresh() {
    let dir = std::env::temp_dir().join(format!("omnihub-theme-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("custom.jsonc");
    fs::write(&file, r##"{"name":"custom","themes":[{"name":"Custom","mode":"dark","is_default":true,"colors":{"background":"#101010"}}]}"##).unwrap();
    let first = load_theme_snapshot(&dir).unwrap();
    let mut registry = ThemeRegistry::default();
    registry.init_default_themes();
    assert!(registry.needs_snapshot(&first));
    registry.apply_snapshot(first);
    assert_eq!(registry.default_dark_theme().name.as_ref(), "Custom");
    assert!(!registry.needs_snapshot(&load_theme_snapshot(&dir).unwrap()));
    fs::remove_file(file).unwrap();
    let deleted = load_theme_snapshot(&dir).unwrap();
    assert!(registry.needs_snapshot(&deleted));
    registry.apply_snapshot(deleted);
    assert!(registry.get_by_name("Custom").is_none());
    assert!(!registry.has_custom_themes);
    assert_ne!(registry.default_dark_theme().name.as_ref(), "Custom");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn theme_events_ignore_unrelated_files_and_accept_rename() {
    use notify::{
        Event, EventKind,
        event::{ModifyKind, RenameMode},
    };
    assert!(!is_theme_event(
        &Event::new(EventKind::Modify(ModifyKind::Any)).add_path("notes.txt".into())
    ));
    assert!(is_theme_event(
        &Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
            .add_path("theme.json.tmp".into())
            .add_path("theme.json".into())
    ));
    assert!(!is_theme_event(
        &Event::new(EventKind::Access(notify::event::AccessKind::Any))
            .add_path("theme.json".into())
    ));
}

#[test]
fn queued_theme_event_burst_is_coalesced() {
    smol::block_on(async {
        let (tx, rx) = smol::channel::bounded(100);
        for _ in 0..100 {
            tx.send(()).await.unwrap();
        }
        assert!(next_theme_change(&rx, std::time::Duration::ZERO).await);
        assert!(rx.is_empty());
        drop(tx);
        assert!(!next_theme_change(&rx, std::time::Duration::ZERO).await);
    });
}
