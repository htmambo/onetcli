// Test setup and assertions should fail fast instead of masking regressions.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::{ProviderAction, apply};
use one_core::llm::{storage::ProviderRepository, types::ProviderConfig};
use one_core::storage::{StorageManager, traits::Repository};

fn repository() -> (tempfile::TempDir, ProviderRepository) {
    let directory = tempfile::tempdir().unwrap();
    let storage = StorageManager::with_path(&directory.path().join("providers.db")).unwrap();
    (directory, ProviderRepository::new(storage.connection()))
}

#[test]
fn save_keeps_sync_metadata_that_the_form_does_not_edit() {
    let (_directory, repo) = repository();
    let mut config = ProviderConfig {
        name: "before".into(),
        model: "test".into(),
        cloud_id: Some("cloud-provider".into()),
        last_synced_at: Some(42),
        sync_enabled: false,
        created_at: 12,
        enabled: false,
        max_tokens: Some(8192),
        temperature: Some(0.2),
        thinking_budget: Some(1024),
        ..Default::default()
    };
    repo.insert(&mut config).unwrap();
    let edited = ProviderConfig {
        id: config.id,
        name: "after".into(),
        model: "test".into(),
        ..Default::default()
    };
    apply(&repo, ProviderAction::Save(Box::new(edited), true)).unwrap();
    let actual = repo.get(config.id).unwrap().unwrap();
    assert_eq!(actual.name, "after");
    assert_eq!(actual.cloud_id, config.cloud_id);
    assert_eq!(actual.last_synced_at, config.last_synced_at);
    assert_eq!(actual.sync_enabled, config.sync_enabled);
    assert_eq!(actual.created_at, config.created_at);
    assert_eq!(actual.enabled, config.enabled);
    assert_eq!(actual.max_tokens, config.max_tokens);
    assert_eq!(actual.temperature, config.temperature);
    assert_eq!(actual.thinking_budget, config.thinking_budget);
}

#[test]
fn saving_an_editor_for_a_deleted_provider_reports_an_error() {
    let (_directory, repo) = repository();
    let mut config = ProviderConfig {
        name: "deleted".into(),
        model: "test".into(),
        ..Default::default()
    };
    repo.insert(&mut config).unwrap();
    repo.delete(config.id).unwrap();
    assert!(apply(&repo, ProviderAction::Save(Box::new(config), true)).is_err());
}

#[test]
fn toggles_preserve_latest_credentials_and_default_selection() {
    let (_directory, repo) = repository();
    let mut first = ProviderConfig {
        name: "first".into(),
        model: "test".into(),
        is_default: true,
        ..Default::default()
    };
    let mut second = ProviderConfig {
        name: "second".into(),
        model: "test".into(),
        api_key: Some("test-only-key".into()),
        ..Default::default()
    };
    repo.insert(&mut first).unwrap();
    repo.insert(&mut second).unwrap();
    second.name = "latest name".into();
    repo.update(&second).unwrap();
    apply(&repo, ProviderAction::SetEnabled(second.id, false)).unwrap();
    apply(&repo, ProviderAction::SetDefault(second.id, true)).unwrap();
    let actual = repo.get(second.id).unwrap().unwrap();
    assert_eq!(actual.name, second.name);
    assert_eq!(actual.api_key, second.api_key);
    assert!(!actual.enabled);
    assert!(actual.is_default);
    assert!(!repo.get(first.id).unwrap().unwrap().is_default);
}

#[test]
fn delete_registers_cloud_tombstone_through_repository() {
    let directory = tempfile::tempdir().unwrap();
    let storage = StorageManager::with_path(&directory.path().join("providers.db")).unwrap();
    let repo = ProviderRepository::new(storage.connection());
    let mut config = ProviderConfig {
        name: "delete".into(),
        model: "test".into(),
        cloud_id: Some("delete-cloud-id".into()),
        ..Default::default()
    };
    repo.insert(&mut config).unwrap();
    apply(&repo, ProviderAction::Delete(config.id)).unwrap();
    assert!(repo.get(config.id).unwrap().is_none());
    let count: i64 = storage.connection().with_connection(|conn| {
        Ok(conn.query_row("SELECT count(*) FROM pending_cloud_deletions WHERE cloud_id = 'delete-cloud-id' AND entity_type = 'llm_provider'", [], |row| row.get(0))?)
    }).unwrap();
    assert_eq!(count, 1);
}

#[test]
fn background_save_and_load_release_busy_state_after_io() {
    use super::super::provider_requests::ProviderRequests;
    let directory = tempfile::tempdir().unwrap();
    let storage = StorageManager::with_path(&directory.path().join("providers.db")).unwrap();
    storage.register(ProviderRepository::new(storage.connection()));
    let requests = ProviderRequests::default();
    let permit = requests.start_write().unwrap();
    let config = ProviderConfig {
        name: "background".into(),
        model: "test".into(),
        ..Default::default()
    };
    smol::block_on(super::mutate(
        storage.clone(),
        ProviderAction::Save(Box::new(config), false),
        permit,
    ))
    .unwrap();
    assert!(!requests.busy());
    let rows = smol::block_on(super::load(storage)).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "background");
}
