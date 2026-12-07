use super::provider_requests::{WritePermit, provider_io};
use anyhow::{Context as _, Result};
use one_core::llm::{storage::ProviderRepository, types::ProviderConfig};
use one_core::storage::{StorageManager, traits::Repository};
use std::sync::Mutex;

pub(super) enum ProviderAction {
    Delete(i64),
    SetDefault(i64, bool),
    SetEnabled(i64, bool),
    Save(Box<ProviderConfig>, bool),
}

// The lock is acquired on a worker, never while handling UI events. It also
// serializes writes from separate settings windows.
static SETTINGS_WRITES: Mutex<()> = Mutex::new(());

pub(super) async fn load(storage: StorageManager) -> Result<Vec<ProviderConfig>> {
    provider_io(move || {
        storage
            .get::<ProviderRepository>()
            .context("Provider repository unavailable")?
            .list()
    })
    .await
}

pub(super) async fn mutate(
    storage: StorageManager,
    action: ProviderAction,
    permit: WritePermit,
) -> Result<()> {
    provider_io(move || {
        // Keep the busy permit until the actual I/O ends, even if its UI future
        // is dropped while the blocking worker continues.
        let _permit = permit;
        let _lock = SETTINGS_WRITES
            .lock()
            .map_err(|_| anyhow::anyhow!("Provider settings lock poisoned"))?;
        let repo = storage
            .get::<ProviderRepository>()
            .context("Provider repository unavailable")?;
        apply(&repo, action)
    })
    .await
}

fn apply(repo: &ProviderRepository, action: ProviderAction) -> Result<()> {
    match action {
        ProviderAction::Delete(id) => repo.delete_with_pending_cloud_deletion(id).map(|_| ()),
        ProviderAction::SetDefault(id, value) => {
            let mut config = repo.get(id)?.context("Provider no longer exists")?;
            config.is_default = value;
            clear_other_defaults(repo, &config)?;
            repo.update(&config)
        }
        ProviderAction::SetEnabled(id, value) => {
            let mut config = repo.get(id)?.context("Provider no longer exists")?;
            config.enabled = value;
            repo.update(&config)
        }
        ProviderAction::Save(mut config, update) => {
            if update {
                let current = repo.get(config.id)?.context("Provider no longer exists")?;
                // Retain fields absent from the form, including sync metadata.
                config.cloud_id = current.cloud_id;
                config.last_synced_at = current.last_synced_at;
                config.sync_enabled = current.sync_enabled;
                config.created_at = current.created_at;
                config.enabled = current.enabled;
                config.max_tokens = current.max_tokens;
                config.temperature = current.temperature;
                config.thinking_budget = current.thinking_budget;
            }
            clear_other_defaults(repo, &config)?;
            if update {
                repo.update(&config)
            } else {
                repo.insert(&mut config).map(|_| ())
            }
        }
    }
}

fn clear_other_defaults(repo: &ProviderRepository, config: &ProviderConfig) -> Result<()> {
    if config.is_default {
        for mut item in repo.list()? {
            if item.id != config.id && item.is_default {
                item.is_default = false;
                repo.update(&item)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "provider_operations_tests.rs"]
mod tests;
