use super::*;
use gpui::http_client::{HttpClient, Url};
use one_core::cloud_sync::{WebDavConfig, WebDavVault, create_backend, webdav_adapter::WebDavAuth};

pub(super) fn can_sync(backend_type: &str, logged_in: bool) -> bool {
    logged_in || !create_backend(backend_type).requires_login()
}

impl HomePage {
    pub(super) fn can_auto_sync(&self, cx: &App) -> bool {
        let settings = AppSettings::global(cx);
        crypto::has_master_key()
            && can_sync(&settings.sync_backend_type, self.current_user.is_some())
    }
}

fn blob_vault(settings: &AppSettings, http: Arc<dyn HttpClient>) -> Option<Arc<dyn BlobVault>> {
    match settings.sync_backend_type.as_str() {
        "webdav" => webdav_vault(settings, http),
        "github_gist" => github_gist_vault(settings, http),
        "google_drive" => google_drive_vault(settings, http),
        "onedrive" => onedrive_vault(settings, http),
        _ => None,
    }
}

fn webdav_vault(settings: &AppSettings, http: Arc<dyn HttpClient>) -> Option<Arc<dyn BlobVault>> {
    let config = settings.webdav_config.as_ref()?;
    let endpoint = Url::parse(config.endpoint.trim()).ok()?;
    if !matches!(endpoint.scheme(), "http" | "https")
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
    {
        return None;
    }
    let auth = match config.auth_type.as_str() {
        "basic" => WebDavAuth::Basic {
            username: config.username.clone(),
            password: config.password.clone(),
        },
        "bearer" if !config.bearer_token.trim().is_empty() => WebDavAuth::Bearer {
            token: config.bearer_token.trim().to_owned(),
        },
        _ => return None,
    };
    let mut path = endpoint.clone();
    path.set_path("/");
    for segment in config.vault_path.split('/').filter(|part| !part.is_empty()) {
        if matches!(segment, "." | "..") {
            return None;
        }
        path.path_segments_mut().ok()?.push(segment);
    }
    let config = WebDavConfig {
        endpoint: endpoint.to_string(),
        auth,
        vault_path: path.path().trim_matches('/').to_owned(),
    };
    Some(Arc::new(WebDavVault::new(config, http)))
}

fn github_gist_vault(
    settings: &AppSettings,
    http: Arc<dyn HttpClient>,
) -> Option<Arc<dyn BlobVault>> {
    let gist_cfg = settings.gist_config.as_ref()?;
    if gist_cfg.client_id.is_empty() {
        return None;
    }

    let mut vault = GithubGistVault::new(http);
    if let Some(gist_id) = gist_cfg.gist_id.clone().filter(|id| !id.is_empty()) {
        vault = vault.with_gist_id(gist_id);
    }
    if let Some(tokens) = gist_cfg.tokens.clone() {
        vault = vault.with_tokens(tokens);
    }

    Some(Arc::new(vault))
}

fn google_drive_vault(
    settings: &AppSettings,
    http: Arc<dyn HttpClient>,
) -> Option<Arc<dyn BlobVault>> {
    let gd_cfg = settings.google_drive_config.as_ref()?;
    if gd_cfg.client_id.is_empty() || gd_cfg.client_secret.is_empty() {
        return None;
    }

    let vault = GoogleDriveVault::new(http);
    let vault: Arc<GoogleDriveVault> = if let Some(tokens) = gd_cfg.tokens.clone() {
        vault.with_tokens(tokens)
    } else {
        Arc::new(vault)
    };
    if let Some(folder_id) = gd_cfg.folder_id.clone() {
        let wrapped = (*vault).with_folder_id(folder_id);
        return Some(wrapped);
    }
    Some(vault)
}

fn onedrive_vault(settings: &AppSettings, http: Arc<dyn HttpClient>) -> Option<Arc<dyn BlobVault>> {
    let od_cfg = settings.onedrive_config.as_ref()?;
    if od_cfg.client_id.is_empty() {
        return None;
    }

    let inner = OneDriveVault::new(http);
    if let Some(tokens) = od_cfg.tokens.clone() {
        Some(inner.with_tokens(tokens))
    } else {
        Some(Arc::new(inner))
    }
}

pub(super) fn configure_engine(
    engine: SyncEngine,
    settings: &AppSettings,
    http: Arc<dyn HttpClient>,
) -> SyncEngine {
    engine
        .with_backend(one_core::cloud_sync::create_backend(
            &settings.sync_backend_type,
        ))
        .with_opt_blob_vault(blob_vault(settings, http))
        .with_allow_legacy_bundle_migration(settings.sync_allow_legacy_bundle_migration)
}

#[cfg(test)]
mod tests;
