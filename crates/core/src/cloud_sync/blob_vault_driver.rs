//! BlobVault 后端同步驱动
//!
//! 通过文件级存储后端（GitHub Gist、WebDAV、OneDrive、Google Drive 等）进行同步。
//! 不依赖 sync_server REST API，直接通过 `BlobVault` trait 操作文件。
//!
//! ## 差异点（与 sync_server 对比）
//! - 不需要用户登录态
//! - 不需要团队列表
//! - 不需要云端密钥配置同步
//! - 数据以加密 bundle blob 形式存储（所有类型打包为一个 blob）

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::blob_vault::BlobVault;
use super::bundle_aead::{
    BUNDLE_ENVELOPE_PREFIX_V2, BundleAeadError, decrypt_bundle, encrypt_bundle,
    looks_like_legacy_plaintext,
};
use super::engine::SyncEngine;
use super::models::SyncResult;
use super::service::SyncError;
use rust_i18n::t;

/// 云端 bundle 元信息（存储在 blob 头部）
#[derive(Debug, Clone, Serialize, Deserialize)]
struct BundleMeta {
    /// bundle 版本（用于将来格式升级）
    version: u32,
    /// 创建/更新时间戳（秒）
    timestamp: i64,
    /// 各类型数据的最后更新时间（用于增量判断）
    type_timestamps: HashMap<String, i64>,
    /// bundle 单调递增序列号（防回滚/重放，客户端侧 best-effort）。
    ///
    /// 每次上传 = 本地持久化 last_seen + 1；下载时若 sequence < last_seen 则拒绝。
    /// BlobVault（Gist 等）没有服务端版本保证，该检查依赖客户端持久化状态，
    /// 属于 best-effort 防护（6.1）。
    #[serde(default)]
    sequence: u64,
}

impl Default for BundleMeta {
    fn default() -> Self {
        Self {
            version: 1,
            timestamp: 0,
            type_timestamps: HashMap::new(),
            sequence: 0,
        }
    }
}

// bundle AEAD 的 AAD owner 兜底候选说明：客户端先以当前登录 owner_id
// 尝试解密，失败后回退到空 owner（兼容登录前加密的 bundle）。回退不会削弱
// 防护——攻击者无法影响客户端的 owner 上下文，跨用户 bundle 两个候选都会
// 解密失败。

/// 下载结果（含是否为待迁移的旧明文 bundle 标记）
#[derive(Debug)]
struct DownloadedBundle {
    bundle: SyncBundle,
    /// true 表示来自旧版明文（V1）数据，应用成功后必须立即重加密上传
    is_legacy: bool,
}

/// 完整的同步 bundle（加密前的明文）
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SyncBundle {
    meta: BundleMeta,
    /// 连接数据：StoredConnection 数组
    connections: Option<serde_json::Value>,
    /// 工作空间数据：Workspace 数组
    workspaces: Option<serde_json::Value>,
    /// 凭证数据：Certificate 数组
    certificates: Option<serde_json::Value>,
}

/// Gist 存储使用的 blob key
const BUNDLE_KEY: &str = "omnihub-vault.bundle";

impl SyncEngine {
    /// BlobVault 后端同步流程
    pub(crate) async fn blob_sync(&self) -> Result<SyncResult, SyncError> {
        let vault = self.blob_vault.as_ref().ok_or_else(|| {
            SyncError::NetworkError(t!("CloudSync.blob_backend_not_configured").to_string())
        })?;

        // tracing::info!("[Blob同步] 后端类型: {}", vault.backend_type());

        // 确保加密服务已解锁
        self.ensure_unlocked()?;

        let mut result = SyncResult::default();
        // 云端 bundle 存在但不可读（legacy 明文/解密失败/回放拒绝/格式错误）时
        // 抑制上传：此时云端数据不可知，盲目上传本地数据可能覆盖云端唯一副本；
        // 由用户显式决策（迁移开关/重置云端）后再同步。
        let mut suppress_upload = false;

        // 1. 尝试下载云端 bundle
        let mut cloud_sequence: u64 = 0;
        let cloud_bundle = match self.download_bundle_blob(vault).await {
            Ok(Some(bundle)) => {
                cloud_sequence = bundle.bundle.meta.sequence;
                Some(bundle)
            }
            Ok(None) => None,
            Err(e) => {
                suppress_upload = true;
                if matches!(e, SyncError::LegacyPlaintextBundle) {
                    result
                        .errors
                        .push(t!("CloudSync.legacy_plaintext_bundle").to_string());
                } else {
                    result.errors.push(
                        t!("CloudSync.apply_cloud_data_failed", error = e.to_string()).to_string(),
                    );
                }
                None
            }
        };

        // 2. 构建本地 bundle
        let local_bundle = self.build_local_bundle()?;
        let local_timestamp = SyncEngine::current_timestamp();

        // 3. 决定同步方向
        let cloud_ts = cloud_bundle
            .as_ref()
            .map(|d| d.bundle.meta.timestamp)
            .unwrap_or(0);

        let mut migrated_legacy = false;

        // 下载成功即推进本地防回滚水位（只增不减）：即使本地较新不 apply，
        // 也保证后续上传序列号 > 云端序列号，避免其他设备以 BundleReplayRejected
        // 拒绝新 bundle 造成数据分叉。
        if cloud_sequence > 0 {
            if let Err(e) = self.persist_bundle_last_seen(cloud_sequence) {
                result.errors.push(
                    t!("CloudSync.apply_cloud_data_failed", error = e.to_string()).to_string(),
                );
            }
        }

        if cloud_ts > 0 && cloud_ts >= local_timestamp {
            // 云端更新，下载并应用
            if let Some(downloaded) = cloud_bundle {
                migrated_legacy = downloaded.is_legacy;
                match self.apply_bundle(&downloaded.bundle) {
                    Ok((applied, _)) => {
                        result.downloaded = applied;
                    }
                    Err(e) => {
                        result.errors.push(
                            t!("CloudSync.apply_cloud_data_failed", error = e.to_string())
                                .to_string(),
                        );
                    }
                }
            }
        }

        // 4. 上传本地数据（本地更新/首次同步，或旧明文迁移成功后立即重加密）
        if !suppress_upload
            && (cloud_ts == 0
                || cloud_ts < local_timestamp
                || (migrated_legacy && result.errors.is_empty()))
        {
            // 迁移路径上传 apply 云端数据后的最新本地状态（而非 apply 前的旧快照），
            // 保证重加密上传的 bundle 包含刚被恢复的数据。
            let bundle_to_upload = if migrated_legacy && result.errors.is_empty() {
                self.build_local_bundle()?
            } else {
                local_bundle
            };
            match self
                .upload_bundle(vault, bundle_to_upload, local_timestamp)
                .await
            {
                Ok(uploaded) => {
                    result.uploaded = uploaded;
                }
                Err(e) => {
                    result.errors.push(
                        t!("CloudSync.upload_cloud_failed", error = e.to_string()).to_string(),
                    );
                }
            }
        }

        // 5. 更新本地同步状态
        if result.errors.is_empty() {
            self.update_local_sync_status()?;
        }

        Ok(result)
    }

    // ========================================================================
    // Bundle 构建
    // ========================================================================

    /// 对证书数组中的 params 字段加密
    fn encrypt_certificate_params(&self, certs: &serde_json::Value) -> serde_json::Value {
        if let Some(arr) = certs.as_array() {
            // Acquire the read guard once for the whole batch.
            let crypto = self.crypto_service.read().ok();
            let key = crypto.as_ref().and_then(|c| c.select_encrypt_key().ok());
            let encrypted: Vec<serde_json::Value> = arr
                .iter()
                .map(|cert| {
                    let mut cert = cert.clone();
                    if let (Some(key), Some(params)) = (key, cert.get("params")) {
                        if let Ok(json) = serde_json::to_string(params) {
                            let encrypted = crate::crypto::encrypt_with_key(&json, key);
                            if let Some(obj) = cert.as_object_mut() {
                                obj.insert(
                                    "params".to_string(),
                                    serde_json::Value::String(encrypted),
                                );
                            }
                        }
                    }
                    cert
                })
                .collect();
            serde_json::Value::Array(encrypted)
        } else {
            certs.clone()
        }
    }

    /// 对连接数组中的 params 字段加密
    fn encrypt_connection_params(&self, conns: &serde_json::Value) -> serde_json::Value {
        if let Some(arr) = conns.as_array() {
            let crypto = self.crypto_service.read().ok();
            let key = crypto.as_ref().and_then(|c| c.select_encrypt_key().ok());
            let encrypted: Vec<serde_json::Value> = arr
                .iter()
                .map(|conn| {
                    let mut conn = conn.clone();
                    if let (Some(key), Some(params)) = (key, conn.get("params")) {
                        if let Ok(json) = serde_json::to_string(params) {
                            let encrypted = crate::crypto::encrypt_with_key(&json, key);
                            if let Some(obj) = conn.as_object_mut() {
                                obj.insert(
                                    "params".to_string(),
                                    serde_json::Value::String(encrypted),
                                );
                            }
                        }
                    }
                    conn
                })
                .collect();
            serde_json::Value::Array(encrypted)
        } else {
            conns.clone()
        }
    }

    /// 对连接数组中的 params 字段解密
    fn decrypt_connection_params(&self, conns: &serde_json::Value) -> serde_json::Value {
        if let Some(arr) = conns.as_array() {
            let crypto = self.crypto_service.read().ok();
            let key = crypto.as_ref().and_then(|c| c.select_decrypt_key().ok());
            let decrypted: Vec<serde_json::Value> = arr
                .iter()
                .map(|conn| {
                    let mut conn = conn.clone();
                    if let (Some(key), Some(params_str)) =
                        (key.as_deref(), conn.get("params").and_then(|v| v.as_str()))
                    {
                        if let Ok(json) = crate::crypto::decrypt_with_key(params_str, key) {
                            if let Ok(params) = serde_json::from_str::<serde_json::Value>(&json) {
                                if let Some(obj) = conn.as_object_mut() {
                                    obj.insert("params".to_string(), params);
                                }
                            }
                        }
                    }
                    conn
                })
                .collect();
            serde_json::Value::Array(decrypted)
        } else {
            conns.clone()
        }
    }

    /// 对证书数组中的 params 字段解密
    fn decrypt_certificate_params(&self, certs: &serde_json::Value) -> serde_json::Value {
        if let Some(arr) = certs.as_array() {
            let crypto = self.crypto_service.read().ok();
            let key = crypto.as_ref().and_then(|c| c.select_decrypt_key().ok());
            let decrypted: Vec<serde_json::Value> = arr
                .iter()
                .map(|cert| {
                    let mut cert = cert.clone();
                    if let (Some(key), Some(params_str)) =
                        (key.as_deref(), cert.get("params").and_then(|v| v.as_str()))
                    {
                        if let Ok(json) = crate::crypto::decrypt_with_key(params_str, key) {
                            if let Ok(params) = serde_json::from_str::<serde_json::Value>(&json) {
                                if let Some(obj) = cert.as_object_mut() {
                                    obj.insert("params".to_string(), params);
                                }
                            }
                        }
                    }
                    cert
                })
                .collect();
            serde_json::Value::Array(decrypted)
        } else {
            certs.clone()
        }
    }

    fn build_local_bundle(&self) -> Result<SyncBundle, SyncError> {
        use crate::storage::traits::Repository;

        // 获取各类型数据为 JSON Value
        let connections: Option<serde_json::Value> = self
            .storage
            .get::<crate::storage::ConnectionRepository>()
            .and_then(|repo| repo.list().ok())
            .map(|conns| serde_json::to_value(&conns).unwrap_or_default())
            .map(|json_val| self.encrypt_connection_params(&json_val));

        let workspaces: Option<serde_json::Value> = self
            .storage
            .get::<crate::storage::WorkspaceRepository>()
            .and_then(|repo| repo.list().ok())
            .map(|wss| serde_json::to_value(&wss).unwrap_or_default());

        let certificates: Option<serde_json::Value> = self
            .storage
            .get::<crate::storage::CertificateRepository>()
            .and_then(|repo| repo.list().ok())
            .map(|certs| serde_json::to_value(&certs).unwrap_or_default())
            .map(|json_val| self.encrypt_certificate_params(&json_val));

        // 计算各类型的最大更新时间
        let mut type_timestamps = HashMap::new();
        if let Some(ref val) = connections {
            if let Some(arr) = val.as_array() {
                let max_ts = arr
                    .iter()
                    .filter_map(|v| v.get("updated_at").and_then(|v| v.as_i64()))
                    .max()
                    .unwrap_or(0);
                type_timestamps.insert("connection".to_string(), max_ts);
            }
        }
        if let Some(ref val) = workspaces {
            if let Some(arr) = val.as_array() {
                let max_ts = arr
                    .iter()
                    .filter_map(|v| v.get("updated_at").and_then(|v| v.as_i64()))
                    .max()
                    .unwrap_or(0);
                type_timestamps.insert("workspace".to_string(), max_ts);
            }
        }
        if let Some(ref val) = certificates {
            if let Some(arr) = val.as_array() {
                let max_ts = arr
                    .iter()
                    .filter_map(|v| v.get("updated_at").and_then(|v| v.as_i64()))
                    .max()
                    .unwrap_or(0);
                type_timestamps.insert("certificate".to_string(), max_ts);
            }
        }

        Ok(SyncBundle {
            meta: BundleMeta {
                version: 1,
                timestamp: SyncEngine::current_timestamp(),
                type_timestamps,
                // 占位值：真实序列号在 upload_bundle 内按 last_seen + 1 分配
                sequence: 0,
            },
            connections,
            workspaces,
            certificates,
        })
    }

    // ========================================================================
    // Blob 上传/下载
    // ========================================================================

    /// bundle 防回滚水位（last_seen sequence）的本地持久化键
    fn bundle_sequence_kv_key(bundle_key: &str) -> String {
        format!("cloud_sync.bundle_seq:{bundle_key}")
    }

    /// 读取本地持久化的 bundle last_seen 序列号（无记录返回 0）
    fn read_bundle_last_seen(&self, bundle_key: &str) -> Result<u64, SyncError> {
        let Some(repo) = self.storage.get::<crate::storage::KeyValueRepository>() else {
            return Ok(0);
        };
        let value = repo
            .get_by_key(&Self::bundle_sequence_kv_key(bundle_key))
            .map_err(|e| SyncError::StorageError(e.to_string()))?;
        let Some(raw) = value else {
            return Ok(0);
        };
        match raw.parse::<u64>() {
            Ok(sequence) => Ok(sequence),
            Err(_) => {
                // 水位解析失败不能静默归零：防回滚保护会无声失效，必须告警
                tracing::warn!("[Blob同步] bundle 水位解析失败，防回滚水位重置为 0: {raw}");
                Ok(0)
            }
        }
    }

    /// 持久化 bundle last_seen 序列号
    fn write_bundle_last_seen(&self, bundle_key: &str, sequence: u64) -> Result<(), SyncError> {
        let Some(repo) = self.storage.get::<crate::storage::KeyValueRepository>() else {
            // 无 KV 仓库时跳过持久化（防回滚水位退化为会话内变量）
            return Ok(());
        };
        repo.set(
            &Self::bundle_sequence_kv_key(bundle_key),
            &sequence.to_string(),
        )
        .map_err(|e| SyncError::StorageError(e.to_string()))
    }

    /// 应用成功后推进本地防回滚水位（只增不减）
    fn persist_bundle_last_seen(&self, sequence: u64) -> Result<(), SyncError> {
        if sequence == 0 {
            return Ok(());
        }
        let current = self.read_bundle_last_seen(BUNDLE_KEY)?;
        if sequence > current {
            self.write_bundle_last_seen(BUNDLE_KEY, sequence)?;
        }
        Ok(())
    }

    /// 获取 bundle AEAD 的 owner 候选列表（当前 owner 优先，空 owner 兜底）
    fn bundle_owner_candidates(&self) -> Vec<String> {
        let owner = self
            .crypto_service
            .read()
            .map(|service| service.owner_id().to_string())
            .unwrap_or_default();
        if owner.is_empty() {
            vec![owner]
        } else {
            vec![owner, String::new()]
        }
    }

    /// 获取当前同步主密钥（未解锁报错）
    fn sync_master_key(&self) -> Result<String, SyncError> {
        self.ensure_unlocked()?;
        let crypto = self
            .crypto_service
            .read()
            .map_err(|_| SyncError::NotUnlocked)?;
        crypto
            .select_decrypt_key()
            .map(|key| key.to_string())
            .map_err(|_| SyncError::NotUnlocked)
    }

    /// 下载并解析云端 bundle（V2 AEAD 信封）
    ///
    /// - V2 信封：AEAD 解密（AAD 绑定 owner + 存储键）+ 序列号防回滚检查
    /// - 旧版明文 JSON：仅在显式迁移开关开启时接受（`is_legacy = true`，
    ///   调用方应用成功后须立即重加密上传），否则返回结构化错误
    async fn download_bundle_blob(
        &self,
        vault: &Arc<dyn BlobVault>,
    ) -> Result<Option<DownloadedBundle>, SyncError> {
        let blob = match vault.download(BUNDLE_KEY).await {
            Ok(blob) => blob,
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("不存在") || msg.contains("not found") || msg.contains("404") {
                    // 云端无 bundle（首次同步）：返回 None，不视为错误
                    return Ok(None);
                }
                return Err(SyncError::NetworkError(e.to_string()));
            }
        };

        let raw = String::from_utf8_lossy(&blob.data).to_string();
        let is_envelope = raw.starts_with(BUNDLE_ENVELOPE_PREFIX_V2);

        let plaintext = if is_envelope {
            // V2 AEAD 信封：依次尝试 owner 候选（主密钥一次取出，避免循环内重复加锁）
            let master_key = self.sync_master_key()?;
            let mut decrypted = None;
            let mut last_err = BundleAeadError::DecryptionFailed;
            for owner in self.bundle_owner_candidates() {
                match decrypt_bundle(&raw, &master_key, &owner, BUNDLE_KEY) {
                    Ok(plain) => {
                        decrypted = Some(plain);
                        break;
                    }
                    Err(e) => last_err = e,
                }
            }
            decrypted.ok_or_else(|| {
                tracing::warn!("[Blob同步] bundle AEAD 解密失败: {last_err}");
                SyncError::DataFormatError(
                    t!(
                        "CloudSync.bundle_decrypt_failed",
                        error = last_err.to_string()
                    )
                    .to_string(),
                )
            })?
        } else if looks_like_legacy_plaintext(&blob.data) {
            // 旧版明文 bundle：仅显式迁移信任流程可接受
            if !self.allow_legacy_bundle_migration {
                return Err(SyncError::LegacyPlaintextBundle);
            }
            tracing::info!("[Blob同步] 检测到旧版明文 bundle，本次同步将迁移为 V2 AEAD 信封");
            raw
        } else {
            return Err(SyncError::StorageError(
                t!(
                    "CloudSync.bundle_deserialize_failed",
                    error = "unrecognized bundle format"
                )
                .to_string(),
            ));
        };

        let bundle: SyncBundle = serde_json::from_str(&plaintext).map_err(|e| {
            SyncError::StorageError(
                t!("CloudSync.bundle_deserialize_failed", error = e.to_string()).to_string(),
            )
        })?;

        // 序列号防回滚：云端序列号早于本地已应用水位 → 拒绝（疑似回滚/重放）
        let last_seen = self.read_bundle_last_seen(BUNDLE_KEY)?;
        if last_seen > 0 && bundle.meta.sequence < last_seen {
            tracing::warn!(
                "[Blob同步] bundle 序列号回退: cloud={} < last_seen={last_seen}，拒绝应用",
                bundle.meta.sequence
            );
            return Err(SyncError::BundleReplayRejected);
        }

        Ok(Some(DownloadedBundle {
            bundle,
            is_legacy: !is_envelope,
        }))
    }

    /// AEAD 加密并上传 bundle 到云端
    ///
    /// 序列号 = 本地 last_seen + 1（last_seen 已在下载成功时推进至云端序列号，
    /// 保证新 bundle 序列号严格大于云端已见过的最大值）；上传成功后推进本地水位。
    async fn upload_bundle(
        &self,
        vault: &Arc<dyn BlobVault>,
        mut bundle: SyncBundle,
        _timestamp: i64,
    ) -> Result<usize, SyncError> {
        let last_seen = self.read_bundle_last_seen(BUNDLE_KEY)?;
        bundle.meta.sequence = last_seen + 1;

        let plaintext = serde_json::to_string(&bundle).map_err(|e| {
            SyncError::StorageError(
                t!("CloudSync.bundle_serialize_failed", error = e.to_string()).to_string(),
            )
        })?;

        let master_key = self.sync_master_key()?;
        let owner = self
            .crypto_service
            .read()
            .map(|service| service.owner_id().to_string())
            .unwrap_or_default();

        let envelope = encrypt_bundle(&plaintext, &master_key, &owner, BUNDLE_KEY)
            .map_err(|e| SyncError::CryptoError(e.into()))?;

        // 上传
        vault
            .upload(BUNDLE_KEY, envelope.into_bytes())
            .await
            .map_err(|e| SyncError::NetworkError(e.to_string()))?;

        // 上传成功后推进本地水位
        self.write_bundle_last_seen(BUNDLE_KEY, bundle.meta.sequence)?;

        // 计算上传项数
        let mut count = 0;
        if let Some(ref val) = bundle.connections {
            count += val.as_array().map(|v| v.len()).unwrap_or(0);
        }
        if let Some(ref val) = bundle.workspaces {
            count += val.as_array().map(|v| v.len()).unwrap_or(0);
        }
        if let Some(ref val) = bundle.certificates {
            count += val.as_array().map(|v| v.len()).unwrap_or(0);
        }

        Ok(count)
    }

    // ========================================================================
    // Bundle 应用（从云端恢复到本地）
    // ========================================================================

    fn apply_bundle(&self, bundle: &SyncBundle) -> Result<(usize, usize), SyncError> {
        use crate::storage::traits::Repository;

        let mut downloaded = 0;
        let mut updated = 0;

        // 恢复连接
        if let Some(ref val) = bundle.connections {
            let decrypted_conns = self.decrypt_connection_params(val);
            let cloud_connections: Vec<crate::storage::StoredConnection> =
                serde_json::from_value(decrypted_conns).map_err(|e| {
                    SyncError::StorageError(
                        t!(
                            "CloudSync.connection_data_parse_failed",
                            error = e.to_string()
                        )
                        .to_string(),
                    )
                })?;

            let repo = self
                .storage
                .get::<crate::storage::ConnectionRepository>()
                .ok_or_else(|| {
                    SyncError::StorageError("ConnectionRepository not found".to_string())
                })?;

            let local_connections = repo.list().map_err(|e| {
                SyncError::StorageError(
                    t!(
                        "CloudSync.get_local_connections_failed",
                        error = e.to_string()
                    )
                    .to_string(),
                )
            })?;

            let local_by_cloud_id: HashMap<String, &crate::storage::StoredConnection> =
                local_connections
                    .iter()
                    .filter_map(|c| c.cloud_id.as_ref().map(|id| (id.clone(), c)))
                    .collect();

            let local_by_name: HashMap<&str, &crate::storage::StoredConnection> = local_connections
                .iter()
                .map(|c| (c.name.as_str(), c))
                .collect();

            for cloud_conn in &cloud_connections {
                let cloud_id = cloud_conn.cloud_id.as_deref();

                if let Some(cloud_id) = cloud_id {
                    if let Some(local) = local_by_cloud_id.get(cloud_id) {
                        let local: &crate::storage::StoredConnection = *local;
                        // 已有对应 cloud_id 的本地连接，比较更新时间
                        let cloud_updated = cloud_conn.updated_at.unwrap_or(0);
                        let local_updated = local.updated_at.unwrap_or(0);

                        if cloud_updated > local_updated {
                            // 云端更新，更新本地
                            let mut updated_conn = local.clone();
                            updated_conn.name = cloud_conn.name.clone();
                            updated_conn.params = cloud_conn.params.clone();
                            updated_conn.workspace_id = cloud_conn.workspace_id;
                            updated_conn.selected_databases = cloud_conn.selected_databases.clone();
                            updated_conn.remark = cloud_conn.remark.clone();
                            updated_conn.owner_id = cloud_conn.owner_id.clone();
                            updated_conn.updated_at = cloud_conn.updated_at;
                            updated_conn.last_synced_at = Some(SyncEngine::current_timestamp());

                            repo.update(&updated_conn).map_err(|e| {
                                SyncError::StorageError(
                                    t!("CloudSync.update_connection_failed", error = e.to_string())
                                        .to_string(),
                                )
                            })?;
                            updated += 1;
                        }
                        // 否则保留本地版本
                    } else {
                        // 云端有但本地没有，新建
                        let mut new_conn = cloud_conn.clone();
                        new_conn.id = None;
                        new_conn.last_synced_at = Some(SyncEngine::current_timestamp());
                        repo.insert(&mut new_conn).map_err(|e| {
                            SyncError::StorageError(
                                t!("CloudSync.create_connection_failed", error = e.to_string())
                                    .to_string(),
                            )
                        })?;
                        downloaded += 1;
                    }
                } else if !local_by_name.contains_key(cloud_conn.name.as_str()) {
                    // 无 cloud_id 且本地无同名，新建
                    let mut new_conn = cloud_conn.clone();
                    new_conn.id = None;
                    new_conn.cloud_id = None;
                    new_conn.last_synced_at = Some(SyncEngine::current_timestamp());
                    repo.insert(&mut new_conn).map_err(|e| {
                        SyncError::StorageError(
                            t!("CloudSync.create_connection_failed", error = e.to_string())
                                .to_string(),
                        )
                    })?;
                    downloaded += 1;
                }
            }
        }

        // 恢复工作空间
        if let Some(ref val) = bundle.workspaces {
            let cloud_workspaces: Vec<crate::storage::Workspace> =
                serde_json::from_value(val.clone()).map_err(|e| {
                    SyncError::StorageError(
                        t!(
                            "CloudSync.workspace_data_parse_failed",
                            error = e.to_string()
                        )
                        .to_string(),
                    )
                })?;

            let repo = self
                .storage
                .get::<crate::storage::WorkspaceRepository>()
                .ok_or_else(|| {
                    SyncError::StorageError("WorkspaceRepository not found".to_string())
                })?;

            let local_workspaces = repo.list().map_err(|e| {
                SyncError::StorageError(
                    t!(
                        "CloudSync.get_local_workspaces_failed",
                        error = e.to_string()
                    )
                    .to_string(),
                )
            })?;

            let local_by_cloud_id: HashMap<String, &crate::storage::Workspace> = local_workspaces
                .iter()
                .filter_map(|w| w.cloud_id.as_ref().map(|id| (id.clone(), w)))
                .collect();

            for cloud_ws in &cloud_workspaces {
                if let Some(cloud_id) = &cloud_ws.cloud_id {
                    if let Some(local) = local_by_cloud_id.get(cloud_id) {
                        let local: &crate::storage::Workspace = *local;
                        let cloud_updated = cloud_ws.updated_at.unwrap_or(0);
                        let local_updated = local.updated_at.unwrap_or(0);

                        if cloud_updated > local_updated {
                            let mut updated_ws = local.clone();
                            updated_ws.name = cloud_ws.name.clone();
                            updated_ws.updated_at = cloud_ws.updated_at;
                            updated_ws.last_synced_at = Some(SyncEngine::current_timestamp());
                            repo.update_from_cloud(&updated_ws).map_err(|e| {
                                SyncError::StorageError(
                                    t!("CloudSync.update_workspace_failed", error = e.to_string())
                                        .to_string(),
                                )
                            })?;
                            updated += 1;
                        }
                    } else {
                        let mut new_ws = cloud_ws.clone();
                        new_ws.id = None;
                        new_ws.last_synced_at = Some(SyncEngine::current_timestamp());
                        repo.insert(&mut new_ws).map_err(|e| {
                            SyncError::StorageError(
                                t!("CloudSync.create_workspace_failed", error = e.to_string())
                                    .to_string(),
                            )
                        })?;
                        downloaded += 1;
                    }
                }
            }
        }

        // 恢复凭证
        if let Some(ref val) = bundle.certificates {
            let decrypted_certs = self.decrypt_certificate_params(val);
            let cloud_certs: Vec<crate::storage::Certificate> =
                serde_json::from_value(decrypted_certs).map_err(|e| {
                    SyncError::StorageError(
                        t!(
                            "CloudSync.certificate_data_parse_failed",
                            error = e.to_string()
                        )
                        .to_string(),
                    )
                })?;

            let repo = self
                .storage
                .get::<crate::storage::CertificateRepository>()
                .ok_or_else(|| {
                    SyncError::StorageError("CertificateRepository not found".to_string())
                })?;

            let local_certs = repo.list().map_err(|e| {
                SyncError::StorageError(
                    t!(
                        "CloudSync.get_local_certificates_failed",
                        error = e.to_string()
                    )
                    .to_string(),
                )
            })?;

            let local_by_cloud_id: HashMap<String, &crate::storage::Certificate> = local_certs
                .iter()
                .filter_map(|c| c.cloud_id.as_ref().map(|id| (id.clone(), c)))
                .collect();

            for cloud_cert in &cloud_certs {
                if let Some(cloud_id) = &cloud_cert.cloud_id {
                    if let Some(local) = local_by_cloud_id.get(cloud_id) {
                        let local: &crate::storage::Certificate = *local;
                        let cloud_updated = cloud_cert.updated_at.unwrap_or(0);
                        let local_updated = local.updated_at.unwrap_or(0);

                        if cloud_updated > local_updated {
                            let mut updated_cert = local.clone();
                            updated_cert.name = cloud_cert.name.clone();
                            updated_cert.kind = cloud_cert.kind;
                            updated_cert.params = cloud_cert.params.clone();
                            updated_cert.remark = cloud_cert.remark.clone();
                            updated_cert.updated_at = cloud_cert.updated_at;
                            updated_cert.last_synced_at = Some(SyncEngine::current_timestamp());

                            repo.update(&updated_cert).map_err(|e| {
                                SyncError::StorageError(
                                    t!(
                                        "CloudSync.update_certificate_failed",
                                        error = e.to_string()
                                    )
                                    .to_string(),
                                )
                            })?;
                            updated += 1;
                        }
                    } else {
                        let mut new_cert = cloud_cert.clone();
                        new_cert.id = None;
                        new_cert.last_synced_at = Some(SyncEngine::current_timestamp());
                        repo.insert(&mut new_cert).map_err(|e| {
                            SyncError::StorageError(
                                t!("CloudSync.create_certificate_failed", error = e.to_string())
                                    .to_string(),
                            )
                        })?;
                        downloaded += 1;
                    }
                }
            }
        }

        Ok((downloaded, updated))
    }

    // ========================================================================
    // 同步状态更新
    // ========================================================================

    fn update_local_sync_status(&self) -> Result<(), SyncError> {
        use crate::storage::traits::Repository;

        let now = Some(SyncEngine::current_timestamp());

        // 更新连接的同步时间
        if let Some(repo) = self.storage.get::<crate::storage::ConnectionRepository>() {
            if let Ok(conns) = repo.list() {
                for conn in conns {
                    if conn.sync_enabled {
                        if let Some(id) = conn.id {
                            let _ = repo.update_sync_status(id, conn.cloud_id.clone(), now);
                        }
                    }
                }
            }
        }

        // 更新工作空间的同步时间
        if let Some(repo) = self.storage.get::<crate::storage::WorkspaceRepository>() {
            if let Ok(wss) = repo.list() {
                for ws in wss {
                    if let Some(id) = ws.id {
                        let _ = repo.update_sync_status(id, ws.cloud_id.clone(), now);
                    }
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]
    // test_env_lock 有意持有跨 await：串行化对 HOME 环境变量的修改，
    // 持锁期间同测试内的其他任务不会并发触碰 HOME。
    #![allow(clippy::await_holding_lock)]

    use super::*;
    use crate::cloud_sync::blob_vault::BlobMeta;
    use crate::cloud_sync::client::CloudApiError;
    use crate::cloud_sync::service::CloudSyncService;
    use crate::storage::{
        CertificateRepository, ConnectionRepository, KeyValueRepository, WorkspaceRepository,
    };
    use async_trait::async_trait;
    use std::path::PathBuf;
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
                None => Err(CloudApiError::NotFound("not found".to_string())),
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

    fn setup_test_storage(temp_home: &PathBuf) -> crate::storage::StorageManager {
        let previous_home = std::env::var_os("HOME");
        // SAFETY: 测试隔离 HOME，防止触碰真实用户目录（仓库测试规约）
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("HOME", temp_home);
        }

        let storage =
            crate::storage::StorageManager::new().expect("should create isolated storage manager");
        storage.register(ConnectionRepository::new(storage.connection()));
        storage.register(WorkspaceRepository::new(storage.connection()));
        storage.register(CertificateRepository::new(storage.connection()));
        storage.register(KeyValueRepository::new(storage.connection()));

        if let Some(value) = previous_home {
            #[allow(unsafe_code)]
            unsafe {
                std::env::set_var("HOME", value);
            }
        } else {
            #[allow(unsafe_code)]
            unsafe {
                std::env::remove_var("HOME");
            }
        }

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

    /// 测试串行锁：setup_test_storage 修改 HOME 环境变量，必须与其它触碰
    /// HOME 的测试互斥（与 engine.rs 测试同模式）。
    fn test_env_lock() -> &'static std::sync::Mutex<()> {
        static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
        LOCK.get_or_init(|| std::sync::Mutex::new(()))
    }

    /// 将具体 MockVault 向上转型为 trait object（Arc<T> → Arc<dyn Trait> 隐式协变）
    fn vault_dyn(vault: &Arc<MockVault>) -> Arc<dyn BlobVault> {
        vault.clone()
    }

    fn temp_home_dir(tag: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock should be after epoch")
            .as_nanos();
        std::env::temp_dir().join(format!("one-core-blob-driver-{tag}-{unique}"))
    }

    #[tokio::test]
    async fn upload_produces_aead_envelope_and_roundtrips() {
        let _env_guard = test_env_lock()
            .lock()
            .expect("test env mutex should not be poisoned");
        let temp_home = temp_home_dir("roundtrip");
        let storage = setup_test_storage(&temp_home);
        let engine = make_engine(storage.clone(), "user-1");
        let vault = Arc::new(MockVault::new());

        let bundle = engine.build_local_bundle().unwrap();
        let uploaded = engine
            .upload_bundle(&vault_dyn(&vault), bundle, 0)
            .await
            .expect("upload should succeed");
        assert_eq!(uploaded, 0); // 空数据

        // 云端必须是 V2 信封，且不含明文 JSON（锁作用域内完成断言，避免与
        // 后续 download 的再次加锁形成自死锁）
        {
            let blobs = vault
                .blobs
                .lock()
                .expect("mock vault mutex should not be poisoned");
            let data = blobs.get(BUNDLE_KEY).expect("bundle should be uploaded");
            let raw = String::from_utf8(data.clone()).unwrap();
            assert!(raw.starts_with(BUNDLE_ENVELOPE_PREFIX_V2));
            assert!(!raw.contains("type_timestamps"));
        }

        // 下载解密回环
        let downloaded = engine
            .download_bundle_blob(&&vault_dyn(&vault))
            .await
            .expect("download should succeed")
            .expect("bundle should exist");
        assert!(!downloaded.is_legacy);
        assert_eq!(downloaded.bundle.meta.sequence, 1);
    }

    #[tokio::test]
    async fn sequence_increments_monotonically() {
        let _env_guard = test_env_lock()
            .lock()
            .expect("test env mutex should not be poisoned");
        let temp_home = temp_home_dir("sequence");
        let storage = setup_test_storage(&temp_home);
        let engine = make_engine(storage.clone(), "");
        let vault = Arc::new(MockVault::new());

        let b1 = engine.build_local_bundle().unwrap();
        engine
            .upload_bundle(&vault_dyn(&vault), b1, 0)
            .await
            .unwrap();
        let b2 = engine.build_local_bundle().unwrap();
        engine
            .upload_bundle(&vault_dyn(&vault), b2, 0)
            .await
            .unwrap();

        let downloaded = engine
            .download_bundle_blob(&&vault_dyn(&vault))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(downloaded.bundle.meta.sequence, 2);
    }

    #[tokio::test]
    async fn replayed_older_sequence_is_rejected() {
        let _env_guard = test_env_lock()
            .lock()
            .expect("test env mutex should not be poisoned");
        let temp_home = temp_home_dir("replay");
        let storage = setup_test_storage(&temp_home);
        let engine = make_engine(storage.clone(), "");
        let vault = Arc::new(MockVault::new());

        // 上传两次 → sequence 2
        let b1 = engine.build_local_bundle().unwrap();
        engine
            .upload_bundle(&vault_dyn(&vault), b1, 0)
            .await
            .unwrap();
        let b2 = engine.build_local_bundle().unwrap();
        engine
            .upload_bundle(&vault_dyn(&vault), b2, 0)
            .await
            .unwrap();

        // 攻击者用 sequence 1 的旧备份覆盖云端（用旧客户端或篡改工具重新加密）
        let old_plain = serde_json::to_string(&SyncBundle {
            meta: BundleMeta {
                version: 1,
                timestamp: 999,
                type_timestamps: HashMap::new(),
                sequence: 1,
            },
            connections: None,
            workspaces: None,
            certificates: None,
        })
        .unwrap();
        let old_envelope = super::super::bundle_aead::encrypt_bundle(
            &old_plain,
            "test-bundle-key",
            "",
            BUNDLE_KEY,
        )
        .unwrap();
        vault
            .blobs
            .lock()
            .expect("mock vault mutex should not be poisoned")
            .insert(BUNDLE_KEY.to_string(), old_envelope.into_bytes());

        let err = engine
            .download_bundle_blob(&&vault_dyn(&vault))
            .await
            .expect_err("replayed bundle must be rejected");
        assert!(matches!(err, SyncError::BundleReplayRejected));
    }

    #[tokio::test]
    async fn legacy_plaintext_requires_explicit_migration() {
        let _env_guard = test_env_lock()
            .lock()
            .expect("test env mutex should not be poisoned");
        let temp_home = temp_home_dir("legacy");
        let storage = setup_test_storage(&temp_home);

        // 默认（开关关闭）：结构化拒绝
        let engine = make_engine(storage.clone(), "");
        let vault = Arc::new(MockVault::new());
        vault
            .blobs
            .lock()
            .expect("mock vault mutex should not be poisoned")
            .insert(
                BUNDLE_KEY.to_string(),
                br#"{"meta":{"version":1,"timestamp":500,"type_timestamps":{}}}"#.to_vec(),
            );
        let err = engine
            .download_bundle_blob(&&vault_dyn(&vault))
            .await
            .expect_err("legacy plaintext must be rejected without migration flag");
        assert!(matches!(err, SyncError::LegacyPlaintextBundle));

        // 显式迁移开关打开：接受并标记 is_legacy
        let engine_migration = make_engine(storage, "");
        let engine_migration = engine_migration.with_allow_legacy_bundle_migration(true);
        let downloaded = engine_migration
            .download_bundle_blob(&&vault_dyn(&vault))
            .await
            .unwrap()
            .unwrap();
        assert!(downloaded.is_legacy);
        // 旧明文无 sequence（serde default = 0），不触发防回滚拒绝
        assert_eq!(downloaded.bundle.meta.sequence, 0);
    }

    #[tokio::test]
    async fn download_rejects_wrong_owner_envelope() {
        let _env_guard = test_env_lock()
            .lock()
            .expect("test env mutex should not be poisoned");
        let temp_home = temp_home_dir("wrong-owner");
        let storage = setup_test_storage(&temp_home);

        // user-1 加密上传
        let engine = make_engine(storage, "user-1");
        let vault = Arc::new(MockVault::new());
        let bundle = engine.build_local_bundle().unwrap();
        engine
            .upload_bundle(&vault_dyn(&vault), bundle, 0)
            .await
            .unwrap();

        // user-2 的引擎解密必须失败（AAD 绑定 owner_id，防跨用户重放）
        let other_storage = setup_test_storage(&temp_home_dir("wrong-owner-other"));
        let other_engine = make_engine(other_storage, "user-2");
        let err = other_engine
            .download_bundle_blob(&&vault_dyn(&vault))
            .await
            .expect_err("envelope of another owner must not decrypt");
        assert!(matches!(err, SyncError::DataFormatError(_)));
    }

    #[tokio::test]
    async fn blob_sync_surfaces_legacy_error_without_upload() {
        let _env_guard = test_env_lock()
            .lock()
            .expect("test env mutex should not be poisoned");
        let temp_home = temp_home_dir("legacy-no-upload");
        let storage = setup_test_storage(&temp_home);
        let engine = make_engine(storage, "");

        let legacy_vault = Arc::new(MockVault::new());
        legacy_vault
            .blobs
            .lock()
            .expect("mock vault mutex should not be poisoned")
            .insert(
                BUNDLE_KEY.to_string(),
                br#"{"meta":{"version":1,"timestamp":500,"type_timestamps":{}}}"#.to_vec(),
            );
        let engine = engine.with_opt_blob_vault(Some(legacy_vault));

        let result = engine.blob_sync().await.expect("blob_sync should run");
        assert!(
            result
                .errors
                .iter()
                .any(|e| e.contains("明文") || e.contains("plaintext")),
            "legacy plaintext error should surface, got: {:?}",
            result.errors
        );
        assert_eq!(
            result.uploaded, 0,
            "must not overwrite cloud with local data"
        );
    }

    #[tokio::test]
    async fn blob_sync_suppresses_upload_on_decrypt_failure() {
        let _env_guard = test_env_lock()
            .lock()
            .expect("test env mutex should not be poisoned");
        let temp_home = temp_home_dir("decrypt-no-upload");
        let storage = setup_test_storage(&temp_home);
        let engine = make_engine(storage, "");

        // 云端 bundle 用其他主密钥加密（AEAD 解密必然失败）
        let foreign_vault = Arc::new(MockVault::new());
        let foreign_plain = serde_json::to_string(&SyncBundle {
            meta: BundleMeta {
                version: 1,
                timestamp: 999,
                type_timestamps: HashMap::new(),
                sequence: 7,
            },
            connections: None,
            workspaces: None,
            certificates: None,
        })
        .unwrap();
        let foreign_envelope = super::super::bundle_aead::encrypt_bundle(
            &foreign_plain,
            "some-other-master-key",
            "",
            BUNDLE_KEY,
        )
        .unwrap();
        foreign_vault
            .blobs
            .lock()
            .expect("mock vault mutex should not be poisoned")
            .insert(BUNDLE_KEY.to_string(), foreign_envelope.into_bytes());
        let engine = engine.with_opt_blob_vault(Some(foreign_vault));

        let result = engine.blob_sync().await.expect("blob_sync should run");
        assert!(
            !result.errors.is_empty(),
            "decrypt failure should surface as error, got: {:?}",
            result.errors
        );
        assert_eq!(
            result.uploaded, 0,
            "unreadable cloud bundle must not be overwritten by local data"
        );
    }

    #[tokio::test]
    async fn upload_sequence_never_regresses_below_cloud() {
        let _env_guard = test_env_lock()
            .lock()
            .expect("test env mutex should not be poisoned");
        let temp_home = temp_home_dir("seq-no-regress");
        let storage = setup_test_storage(&temp_home);
        let engine = make_engine(storage, "");
        let vault = Arc::new(MockVault::new());

        // 云端已有 sequence 5 的 bundle，但时间戳较旧（本地将判定为本地更新，
        // 不 apply 云端数据）
        let cloud_plain = serde_json::to_string(&SyncBundle {
            meta: BundleMeta {
                version: 1,
                timestamp: 1000,
                type_timestamps: HashMap::new(),
                sequence: 5,
            },
            connections: None,
            workspaces: None,
            certificates: None,
        })
        .unwrap();
        let envelope = super::super::bundle_aead::encrypt_bundle(
            &cloud_plain,
            "test-bundle-key",
            "",
            BUNDLE_KEY,
        )
        .unwrap();
        vault
            .blobs
            .lock()
            .expect("mock vault mutex should not be poisoned")
            .insert(BUNDLE_KEY.to_string(), envelope.into_bytes());
        let engine = engine.with_opt_blob_vault(Some(vault.clone()));

        let result = engine.blob_sync().await.expect("blob_sync should run");
        assert!(
            result.errors.is_empty(),
            "unexpected errors: {:?}",
            result.errors
        );

        // 上传的 bundle 序列号必须 > 云端 5（否则其他设备会以回放拒绝，造成分叉）
        let downloaded = engine
            .download_bundle_blob(&&vault_dyn(&vault))
            .await
            .expect("download should succeed")
            .expect("bundle should exist");
        assert!(
            downloaded.bundle.meta.sequence > 5,
            "uploaded sequence must exceed cloud sequence 5, got {}",
            downloaded.bundle.meta.sequence
        );
    }

    #[tokio::test]
    async fn migration_uploads_post_apply_state() {
        let _env_guard = test_env_lock()
            .lock()
            .expect("test env mutex should not be poisoned");
        let temp_home = temp_home_dir("migration-post-apply");
        let storage = setup_test_storage(&temp_home);

        // 旧明文 bundle：含一条连接，时间戳取未来 1 分钟（保证 cloud_ts >= local
        // 触发 apply + 迁移重加密路径）
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock should be after epoch")
            .as_millis() as i64;
        let legacy = SyncBundle {
            meta: BundleMeta {
                version: 1,
                timestamp: now_ms + 60_000,
                type_timestamps: HashMap::new(),
                sequence: 0,
            },
            connections: Some(serde_json::json!([
                {"name": "legacy-conn", "connection_type": "Database", "params": "legacy-params"}
            ])),
            workspaces: None,
            certificates: None,
        };
        let legacy_plain = serde_json::to_string(&legacy).unwrap();

        let engine = make_engine(storage, "");
        let engine = engine.with_allow_legacy_bundle_migration(true);
        let legacy_vault = Arc::new(MockVault::new());
        legacy_vault
            .blobs
            .lock()
            .expect("mock vault mutex should not be poisoned")
            .insert(BUNDLE_KEY.to_string(), legacy_plain.into_bytes());
        let engine = engine.with_opt_blob_vault(Some(legacy_vault.clone()));

        let result = engine.blob_sync().await.expect("blob_sync should run");
        assert!(
            result.errors.is_empty(),
            "unexpected errors: {:?}",
            result.errors
        );
        assert!(
            result.downloaded > 0,
            "legacy connection should be applied, got: {}",
            result.downloaded
        );

        // 云端 bundle 必须已重加密为 V2 信封，且包含 apply 后的数据
        // （而非 apply 前构建的本地空快照）
        let blob = legacy_vault
            .blobs
            .lock()
            .expect("mock vault mutex should not be poisoned")
            .get(BUNDLE_KEY)
            .expect("bundle should be re-uploaded")
            .clone();
        let envelope = String::from_utf8(blob).unwrap();
        assert!(envelope.starts_with(BUNDLE_ENVELOPE_PREFIX_V2));
        let plain =
            super::super::bundle_aead::decrypt_bundle(&envelope, "test-bundle-key", "", BUNDLE_KEY)
                .unwrap();
        let uploaded: SyncBundle = serde_json::from_str(&plain).unwrap();
        let conns = uploaded
            .connections
            .expect("uploaded bundle must contain applied connections");
        let arr = conns.as_array().expect("connections should be an array");
        assert!(
            arr.iter()
                .any(|c| c.get("name").and_then(|v| v.as_str()) == Some("legacy-conn")),
            "uploaded bundle must include the applied legacy connection, got: {arr:?}"
        );
    }
}
