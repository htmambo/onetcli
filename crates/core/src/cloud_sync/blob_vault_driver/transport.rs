use super::*;

impl SyncEngine {
    /// bundle 防回滚水位（last_seen sequence）的本地持久化键
    fn bundle_sequence_kv_key(bundle_key: &str) -> String {
        format!("cloud_sync.bundle_seq:{bundle_key}")
    }

    /// 读取本地持久化的 bundle last_seen 序列号（无记录返回 0）
    pub(super) fn read_bundle_last_seen(&self, bundle_key: &str) -> Result<u64, SyncError> {
        let repo = self.blob_repo::<crate::storage::KeyValueRepository>()?;
        let value = repo
            .get_by_key(&Self::bundle_sequence_kv_key(bundle_key))
            .map_err(|e| SyncError::StorageError(e.to_string()))?;
        let Some(raw) = value else {
            return Ok(0);
        };
        raw.parse::<u64>().map_err(storage_error)
    }

    /// 持久化 bundle last_seen 序列号
    fn write_bundle_last_seen(&self, bundle_key: &str, sequence: u64) -> Result<(), SyncError> {
        let repo = self.blob_repo::<crate::storage::KeyValueRepository>()?;
        repo.set(
            &Self::bundle_sequence_kv_key(bundle_key),
            &sequence.to_string(),
        )
        .map_err(|e| SyncError::StorageError(e.to_string()))
    }

    /// 应用成功后推进本地防回滚水位（只增不减）
    pub(super) fn persist_bundle_last_seen(&self, sequence: u64) -> Result<(), SyncError> {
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
    pub(super) fn sync_master_key(&self) -> Result<zeroize::Zeroizing<String>, SyncError> {
        self.ensure_unlocked()?;
        let crypto = self
            .crypto_service
            .read()
            .map_err(|_| SyncError::NotUnlocked)?;
        crypto
            .select_decrypt_key()
            .map_err(|_| SyncError::NotUnlocked)
    }

    /// 下载并解析云端 bundle（V2 AEAD 信封）
    ///
    /// - V2 信封：AEAD 解密（AAD 绑定 owner + 存储键）+ 序列号防回滚检查
    /// - 旧版明文 JSON：仅在显式迁移开关开启时接受（`is_legacy = true`，
    ///   调用方应用成功后须立即重加密上传），否则返回结构化错误
    pub(super) async fn download_bundle_blob(
        &self,
        vault: &Arc<dyn BlobVault>,
    ) -> Result<Option<DownloadedBundle>, SyncError> {
        let blob = match vault.download(BUNDLE_KEY).await {
            Ok(blob) => blob,
            Err(crate::cloud_sync::client::CloudApiError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(SyncError::NetworkError(e.to_string())),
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
    pub(super) async fn upload_bundle(
        &self,
        vault: &Arc<dyn BlobVault>,
        mut bundle: SyncBundle,
    ) -> Result<usize, SyncError> {
        let last_seen = self.read_bundle_last_seen(BUNDLE_KEY)?;
        bundle.meta.sequence = last_seen
            .checked_add(1)
            .ok_or_else(|| SyncError::DataFormatError("bundle sequence exhausted".into()))?;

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
}
