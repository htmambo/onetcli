use super::*;
use crate::storage::traits::Repository;
use crate::storage::{
    Certificate, CertificateRepository, ConnectionRepository, StoredConnection, Workspace,
    WorkspaceRepository,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(super) fn fingerprint(item: &impl Serialize) -> Result<String, SyncError> {
    let mut hasher = Sha256::new();
    serde_json::to_writer(&mut hasher, item).map_err(storage_error)?;
    Ok(format!("{:x}", hasher.finalize()))
}

pub(super) fn content_hash(item: &impl Serialize) -> Result<String, SyncError> {
    let mut value = serde_json::to_value(item).map_err(storage_error)?;
    value["id"] = Value::Null;
    value["created_at"] = Value::Null;
    fingerprint(&value)
}

fn partition_rows<T: Serialize>(
    rows: &mut Vec<T>,
    retained: &mut HashSet<String>,
    shared: &mut HashMap<String, String>,
    previous: &HashSet<String>,
) -> Result<(), SyncError> {
    let mut upload = Vec::with_capacity(rows.len());
    for row in rows.drain(..) {
        let hash = fingerprint(&row)?;
        if previous.contains(&hash) {
            retained.insert(hash);
        } else {
            shared.insert(hash, content_hash(&row)?);
            upload.push(row);
        }
    }
    *rows = upload;
    Ok(())
}

#[derive(Serialize, Default)]
pub(super) struct Snapshot {
    pub connections: Vec<StoredConnection>,
    pub workspaces: Vec<Workspace>,
    pub certificates: Vec<Certificate>,
}

impl SyncEngine {
    pub(super) fn local_snapshot(&self) -> Result<Snapshot, SyncError> {
        let mut rows = Snapshot {
            connections: self
                .blob_repo::<ConnectionRepository>()?
                .list()
                .map_err(storage_error)?,
            workspaces: self
                .blob_repo::<WorkspaceRepository>()?
                .list()
                .map_err(storage_error)?,
            certificates: self
                .blob_repo::<CertificateRepository>()?
                .list()
                .map_err(storage_error)?,
        };
        rows.connections.retain(|row| row.sync_enabled);
        rows.certificates.retain(|row| row.sync_enabled);
        rows.normalize();
        Ok(rows)
    }

    #[cfg(test)]
    pub(super) fn build_local_bundle(&self) -> Result<SyncBundle, SyncError> {
        self.local_snapshot()?.to_bundle(&self.sync_master_key()?)
    }
}

impl Snapshot {
    // 排序、同步时间与每次加密生成的随机数都不能造成虚假的本地编辑。
    fn normalize(&mut self) {
        self.connections.sort_by_key(|row| row.id);
        self.workspaces.sort_by_key(|row| row.id);
        self.certificates.sort_by_key(|row| row.id);
        for row in &mut self.connections {
            row.last_synced_at = None;
        }
        for row in &mut self.workspaces {
            row.last_synced_at = None;
        }
        for row in &mut self.certificates {
            row.last_synced_at = None;
        }
    }

    pub(super) fn digest(&self) -> Result<String, SyncError> {
        fingerprint(self)
    }

    pub(super) fn prepare_upload(
        &mut self,
        retained: &mut HashSet<String>,
    ) -> Result<HashMap<String, String>, SyncError> {
        let previous = std::mem::take(retained);
        let mut shared = HashMap::new();
        self.project_references(&previous)?;
        partition_rows(&mut self.workspaces, retained, &mut shared, &previous)?;
        partition_rows(&mut self.certificates, retained, &mut shared, &previous)?;
        partition_rows(&mut self.connections, retained, &mut shared, &previous)?;
        Ok(shared)
    }

    // 上传和下一轮合并必须用同一组可同步的引用，否则按工作空间匹配时会重复导入。
    pub(super) fn project_references(
        &mut self,
        retained: &HashSet<String>,
    ) -> Result<(), SyncError> {
        let mut groups = HashSet::new();
        for row in &self.workspaces {
            if let Some(id) = row.id
                && (retained.is_empty() || !retained.contains(&fingerprint(row)?))
            {
                groups.insert(id);
            }
        }
        let mut certs = HashMap::new();
        for row in &self.certificates {
            if let Some(id) = row.id
                && (retained.is_empty() || !retained.contains(&fingerprint(row)?))
            {
                certs.insert(id, Some(id));
            }
        }
        for conn in &mut self.connections {
            // 分组与连接同时移除时，保留原始摘要才能识别本机副本。
            if !retained.is_empty() && retained.contains(&fingerprint(conn)?) {
                continue;
            }
            conn.workspace_id = conn.workspace_id.filter(|id| groups.contains(id));
            apply::remap_credentials(conn, &certs)?;
        }
        Ok(())
    }

    pub(super) fn mark_uploaded(&self, engine: &SyncEngine) -> Result<(), SyncError> {
        // 上传期间可能有新的编辑，只标记本次快照中的记录。
        let now = Some(SyncEngine::current_timestamp());
        let connections = engine.blob_repo::<ConnectionRepository>()?;
        let workspaces = engine.blob_repo::<WorkspaceRepository>()?;
        let certificates = engine.blob_repo::<CertificateRepository>()?;
        for row in &self.connections {
            if let Some(id) = row.id {
                connections
                    .update_sync_status(id, row.cloud_id.clone(), now)
                    .map_err(storage_error)?;
            }
        }
        for row in &self.workspaces {
            if let Some(id) = row.id {
                workspaces
                    .update_sync_status(id, row.cloud_id.clone(), now)
                    .map_err(storage_error)?;
            }
        }
        for row in &self.certificates {
            if let Some(id) = row.id {
                certificates
                    .update_sync_status(id, row.cloud_id.clone(), now)
                    .map_err(storage_error)?;
            }
        }
        Ok(())
    }

    pub(super) fn from_bundle(bundle: SyncBundle, key: &str) -> Result<Self, SyncError> {
        if bundle.meta.version != 1 {
            return Err(SyncError::DataFormatError(
                "unsupported bundle version".into(),
            ));
        }
        let mut rows = Self {
            connections: decode_rows(bundle.connections, key)?,
            workspaces: decode_rows(bundle.workspaces, key)?,
            certificates: decode_rows(bundle.certificates, key)?,
        };
        rows.normalize();
        Ok(rows)
    }

    pub(super) fn to_bundle(&self, key: &str) -> Result<SyncBundle, SyncError> {
        let type_timestamps = HashMap::from([
            (
                "connection".into(),
                self.connections
                    .iter()
                    .filter_map(|r| r.updated_at)
                    .max()
                    .unwrap_or_default(),
            ),
            (
                "workspace".into(),
                self.workspaces
                    .iter()
                    .filter_map(|r| r.updated_at)
                    .max()
                    .unwrap_or_default(),
            ),
            (
                "certificate".into(),
                self.certificates
                    .iter()
                    .filter_map(|r| r.updated_at)
                    .max()
                    .unwrap_or_default(),
            ),
        ]);
        Ok(SyncBundle {
            meta: BundleMeta {
                timestamp: SyncEngine::current_timestamp(),
                type_timestamps,
                ..BundleMeta::default()
            },
            connections: Some(encode_rows(&self.connections, key)?),
            workspaces: Some(serde_json::to_value(&self.workspaces).map_err(storage_error)?),
            certificates: Some(encode_rows(&self.certificates, key)?),
        })
    }
}

fn encode_rows(rows: impl Serialize, key: &str) -> Result<Value, SyncError> {
    let mut value = serde_json::to_value(rows).map_err(storage_error)?;
    for row in value.as_array_mut().into_iter().flatten() {
        let json = serde_json::to_string(&row["params"]).map_err(storage_error)?;
        row["params"] = Value::String(crate::crypto::encrypt_with_key(&json, key));
    }
    Ok(value)
}

fn decode_rows<T: serde::de::DeserializeOwned>(
    value: Option<Value>,
    key: &str,
) -> Result<Vec<T>, SyncError> {
    let Some(mut value) = value else {
        return Ok(Vec::new());
    };
    for row in value.as_array_mut().into_iter().flatten() {
        let Some(encoded) = row["params"]
            .as_str()
            .filter(|s| crate::crypto::is_encrypted(s))
        else {
            continue;
        };
        let json = crate::crypto::decrypt_with_key(encoded, key)?;
        row["params"] = serde_json::from_str(&json).map_err(storage_error)?;
    }
    serde_json::from_value(value).map_err(storage_error)
}
