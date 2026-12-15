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

use std::collections::{HashMap, HashSet};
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
use crate::storage::KeyValueRepository;
use rust_i18n::t;
use snapshot::Snapshot;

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

mod apply;
mod snapshot;
#[cfg(test)]
mod tests;
mod transport;

fn storage_error(error: impl std::fmt::Display) -> SyncError {
    SyncError::StorageError(error.to_string())
}

#[derive(Serialize, Deserialize)]
struct Baseline {
    sequence: u64,
    local: String,
    remote: String,
    // 本机行摘要 -> 排除本机 ID、创建时间后的跨设备内容摘要。
    #[serde(default)]
    shared: HashMap<String, String>,
    #[serde(default)]
    retained: HashSet<String>,
}

impl SyncEngine {
    fn blob_repo<R: Send + Sync + 'static>(&self) -> Result<Arc<R>, SyncError> {
        self.storage
            .get::<R>()
            .ok_or_else(|| storage_error(format!("{} not found", std::any::type_name::<R>())))
    }

    pub(crate) async fn blob_sync(&self) -> Result<SyncResult, SyncError> {
        let vault = self.blob_vault.as_ref().ok_or_else(|| {
            SyncError::NetworkError(t!("CloudSync.blob_backend_not_configured").to_string())
        })?;
        self.ensure_unlocked()?;
        let mut result = SyncResult::default();
        let key = format!(
            "cloud_sync.bundle_state:{}:{BUNDLE_KEY}",
            vault.backend_type()
        );
        let repo = self.blob_repo::<KeyValueRepository>()?;
        let previous = repo
            .get_by_key(&key)
            .map_err(storage_error)?
            .map(|value| serde_json::from_str::<Baseline>(&value))
            .transpose()
            .map_err(storage_error)?;
        let next = match self
            .sync_snapshot(vault, previous.as_ref(), &mut result)
            .await
        {
            Ok(Some(next)) => next,
            Ok(None) => return Ok(result),
            Err(error) => {
                result.errors.push(match error {
                    SyncError::LegacyPlaintextBundle => {
                        t!("CloudSync.legacy_plaintext_bundle").to_string()
                    }
                    _ => t!(
                        "CloudSync.apply_cloud_data_failed",
                        error = error.to_string()
                    )
                    .to_string(),
                });
                return Ok(result);
            }
        };
        repo.set(&key, &serde_json::to_string(&next).map_err(storage_error)?)
            .map_err(storage_error)?;
        Ok(result)
    }

    async fn sync_snapshot(
        &self,
        vault: &Arc<dyn BlobVault>,
        previous: Option<&Baseline>,
        result: &mut SyncResult,
    ) -> Result<Option<Baseline>, SyncError> {
        let downloaded = self.download_bundle_blob(vault).await?;
        let mut local = self.local_snapshot()?;
        let mut digest = local.digest()?;
        let mut retained = previous.map(|old| old.retained.clone()).unwrap_or_default();
        if let Some(downloaded) = downloaded {
            let sequence = downloaded.bundle.meta.sequence;
            let complete = downloaded.bundle.connections.is_some()
                && downloaded.bundle.workspaces.is_some()
                && downloaded.bundle.certificates.is_some();
            let remote = Snapshot::from_bundle(downloaded.bundle, &self.sync_master_key()?)?;
            let remote_digest = remote.digest()?;
            let same_remote =
                previous.is_some_and(|old| old.sequence == sequence && old.remote == remote_digest);
            let clean = previous.is_some_and(|old| old.local == digest);
            if same_remote && clean && !downloaded.is_legacy {
                return Ok(None);
            }

            // 只在云端版本完全一致时直接上传，避免将旧设备的快照覆盖到新版本。
            if !same_remote || downloaded.is_legacy {
                let shared = previous
                    .filter(|old| complete && !downloaded.is_legacy && sequence > old.sequence);
                local.project_references(&retained)?;
                let merged = self.apply_snapshot(&local, remote, clean, retained, shared)?;
                retained = merged.retained;
                result.downloaded = merged.downloaded;
                self.persist_bundle_last_seen(sequence)?;
                local = self.local_snapshot()?;
                digest = local.digest()?;
                if !downloaded.is_legacy && (clean || !merged.upload) {
                    let shared = local.prepare_upload(&mut retained)?;
                    return Ok(Some(Baseline {
                        sequence,
                        local: digest,
                        remote: remote_digest,
                        shared,
                        retained,
                    }));
                }
            }
        }
        let shared = local.prepare_upload(&mut retained)?;
        let remote = local.digest()?;
        let bundle = local.to_bundle(&self.sync_master_key()?)?;
        match self.upload_bundle(vault, bundle).await {
            Ok(count) => result.uploaded = count,
            Err(error) => {
                result.errors.push(
                    t!("CloudSync.upload_cloud_failed", error = error.to_string()).to_string(),
                );
                return Ok(None);
            }
        }
        if self.local_snapshot()?.digest()? == digest {
            local.mark_uploaded(self)?;
        }
        Ok(Some(Baseline {
            sequence: self.read_bundle_last_seen(BUNDLE_KEY)?,
            local: digest,
            remote,
            shared,
            retained,
        }))
    }
}
