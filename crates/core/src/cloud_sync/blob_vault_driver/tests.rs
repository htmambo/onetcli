#![allow(clippy::expect_used, clippy::unwrap_used)]
use super::*;
use crate::cloud_sync::blob_vault::BlobMeta;
use crate::cloud_sync::client::CloudApiError;
use crate::cloud_sync::service::CloudSyncService;
use crate::storage::traits::Repository;
use crate::storage::{
    CertificateRepository, ConnectionRepository, ConnectionType, KeyValueRepository,
    StoredConnection, WorkspaceRepository,
};
use async_trait::async_trait;
use std::sync::Mutex;
use zeroize::Zeroizing;

/// 内存 Mock BlobVault：模拟 Gist 等文件存储
struct MockVault {
    blobs: Mutex<HashMap<String, Vec<u8>>>,
    /// 下载失败注入（模拟网络错误/404）
    fail_download: bool,
}

impl MockVault {
    fn new() -> Self {
        Self {
            blobs: Mutex::new(HashMap::new()),
            fail_download: false,
        }
    }
}

#[async_trait]
impl BlobVault for MockVault {
    async fn upload(&self, key: &str, data: Vec<u8>) -> Result<BlobMeta, CloudApiError> {
        self.blobs
            .lock()
            .expect("mock vault mutex should not be poisoned")
            .insert(key.to_string(), data);
        Ok(BlobMeta {
            key: key.to_string(),
            size: 0,
            updated_at: 0,
        })
    }

    async fn download(
        &self,
        key: &str,
    ) -> Result<crate::cloud_sync::blob_vault::Blob, CloudApiError> {
        if self.fail_download {
            return Err(CloudApiError::NotFound("not found".to_string()));
        }
        let blobs = self
            .blobs
            .lock()
            .expect("mock vault mutex should not be poisoned");
        match blobs.get(key) {
            Some(data) => Ok(crate::cloud_sync::blob_vault::Blob {
                key: key.to_string(),
                data: data.clone(),
                updated_at: 0,
            }),
            None => Err(CloudApiError::NotFound(key.to_string())),
        }
    }

    async fn delete(&self, key: &str) -> Result<(), CloudApiError> {
        self.blobs
            .lock()
            .expect("mock vault mutex should not be poisoned")
            .remove(key);
        Ok(())
    }

    async fn exists(&self, key: &str) -> Result<bool, CloudApiError> {
        Ok(self
            .blobs
            .lock()
            .expect("mock vault mutex should not be poisoned")
            .contains_key(key))
    }

    async fn list(&self, _prefix: Option<&str>) -> Result<Vec<BlobMeta>, CloudApiError> {
        Ok(Vec::new())
    }

    fn backend_type(&self) -> &'static str {
        "mock"
    }
}

fn setup_test_storage(directory: &tempfile::TempDir) -> crate::storage::StorageManager {
    let storage = crate::storage::StorageManager::with_path(&directory.path().join("test.db"))
        .expect("should create isolated storage manager");
    storage.register(ConnectionRepository::new(storage.connection()));
    storage.register(WorkspaceRepository::new(storage.connection()));
    storage.register(CertificateRepository::new(storage.connection()));
    storage.register(KeyValueRepository::new(storage.connection()));

    storage
}

/// 内存 Mock CloudApiClient（blob 同步路径不触达 REST API）
struct StubCloudClient;

use crate::cloud_sync::client::CloudApiClient;
use crate::cloud_sync::models::{CloudSyncData, CloudUserConfig};
use crate::llm::{ChatRequest, ChatStream};

#[async_trait]
impl CloudApiClient for StubCloudClient {
    async fn sign_in_with_password(
        &self,
        _email: &str,
        _password: &str,
    ) -> Result<crate::cloud_sync::client::AuthResponse, CloudApiError> {
        Err(CloudApiError::NotFound("not implemented".to_string()))
    }

    async fn sign_up(
        &self,
        _email: &str,
        _password: &str,
    ) -> Result<crate::cloud_sync::client::AuthResponse, CloudApiError> {
        Err(CloudApiError::NotFound("not implemented".to_string()))
    }

    async fn sign_out(&self) -> Result<(), CloudApiError> {
        Ok(())
    }

    async fn get_current_user(
        &self,
    ) -> Result<Option<crate::cloud_sync::client::UserInfo>, CloudApiError> {
        Ok(None)
    }

    async fn refresh_token(
        &self,
        _refresh_token: &str,
    ) -> Result<crate::cloud_sync::client::AuthResponse, CloudApiError> {
        Err(CloudApiError::NotFound("not implemented".to_string()))
    }

    async fn get_user_config(&self) -> Result<Option<CloudUserConfig>, CloudApiError> {
        Ok(None)
    }

    async fn save_user_config(&self, _config: &CloudUserConfig) -> Result<(), CloudApiError> {
        Ok(())
    }

    async fn list_models(&self) -> Result<Vec<String>, CloudApiError> {
        Ok(Vec::new())
    }

    async fn list_sync_data(
        &self,
        _data_type: Option<&str>,
        _since: Option<i64>,
    ) -> Result<Vec<CloudSyncData>, CloudApiError> {
        Ok(Vec::new())
    }

    async fn create_sync_data(
        &self,
        _data: &CloudSyncData,
    ) -> Result<CloudSyncData, CloudApiError> {
        Err(CloudApiError::NotFound("not implemented".to_string()))
    }

    async fn update_sync_data(
        &self,
        _data: &CloudSyncData,
    ) -> Result<CloudSyncData, CloudApiError> {
        Err(CloudApiError::NotFound("not implemented".to_string()))
    }

    async fn delete_sync_data(&self, _id: &str) -> Result<(), CloudApiError> {
        Ok(())
    }

    async fn chat(&self, _request: &ChatRequest) -> Result<String, CloudApiError> {
        Err(CloudApiError::NotFound("not implemented".to_string()))
    }

    async fn chat_stream(&self, _request: &ChatRequest) -> Result<ChatStream, CloudApiError> {
        Err(CloudApiError::NotFound("not implemented".to_string()))
    }
}

fn make_engine(storage: crate::storage::StorageManager, owner: &str) -> SyncEngine {
    let mut service = CloudSyncService::new();
    service.set_master_key_directly(Zeroizing::new("test-bundle-key".to_string()));
    if !owner.is_empty() {
        service.set_logged_in(owner.to_string());
    }
    SyncEngine::new(
        Arc::new(StubCloudClient),
        Arc::new(std::sync::RwLock::new(service)),
        storage,
    )
}

/// 将具体 MockVault 向上转型为 trait object（Arc<T> → Arc<dyn Trait> 隐式协变）
fn vault_dyn(vault: &Arc<MockVault>) -> Arc<dyn BlobVault> {
    vault.clone()
}

fn temp_home_dir(tag: &str) -> tempfile::TempDir {
    tempfile::Builder::new().prefix(tag).tempdir().unwrap()
}

fn insert_test_connection(
    engine: &SyncEngine,
    name: &str,
    updated_at: i64,
    cloud_id: Option<&str>,
) -> StoredConnection {
    let repository = engine
        .storage
        .get::<ConnectionRepository>()
        .expect("connection repository should be registered");
    let mut connection = StoredConnection {
        id: None,
        name: name.to_string(),
        connection_type: ConnectionType::Database,
        params: "{}".to_string(),
        sort_order: None,
        workspace_id: None,
        selected_databases: None,
        remark: None,
        sync_enabled: true,
        cloud_id: cloud_id.map(str::to_string),
        last_synced_at: None,
        created_at: None,
        updated_at: Some(updated_at),
        owner_id: None,
    };
    repository
        .insert_from_cloud(&mut connection)
        .expect("valid connection should be inserted");
    connection
}

mod deletions;
mod devices;
mod envelope;
mod errors;
