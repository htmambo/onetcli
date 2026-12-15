use super::*;
use crate::cloud_sync::sync_type::SyncableItem;
use crate::storage::traits::Repository;
use crate::storage::{
    Certificate, CertificateRepository, ConnectionRepository, StoredConnection, Workspace,
    WorkspaceRepository,
};

#[derive(Default)]
pub(super) struct Merge {
    pub downloaded: usize,
    pub upload: bool,
    pub retained: HashSet<String>,
    known: HashSet<String>,
    previous_counts: HashMap<String, usize>,
    clean: bool,
}

impl SyncEngine {
    pub(super) fn apply_snapshot(
        &self,
        local: &Snapshot,
        mut remote: Snapshot,
        clean: bool,
        known: HashSet<String>,
        previous: Option<&Baseline>,
    ) -> Result<Merge, SyncError> {
        let mut merge = Merge {
            clean,
            known,
            ..Merge::default()
        };
        if let Some(previous) = previous {
            for (local_hash, content) in &previous.shared {
                merge.known.insert(local_hash.clone());
                *merge.previous_counts.entry(content.clone()).or_default() += 1;
            }
        }
        let workspaces = self.blob_repo::<WorkspaceRepository>()?;
        let certificates = self.blob_repo::<CertificateRepository>()?;
        let connections = self.blob_repo::<ConnectionRepository>()?;
        let groups = merge.rows(&local.workspaces, remote.workspaces, workspaces.as_ref())?;
        let certs = merge.rows(
            &local.certificates,
            remote.certificates,
            certificates.as_ref(),
        )?;
        for conn in &mut remote.connections {
            conn.workspace_id =
                conn.workspace_id
                    .map(|id| {
                        groups.get(&id).copied().ok_or_else(|| {
                            storage_error(t!("CloudSync.workspace_not_found", id = id))
                        })
                    })
                    .transpose()?
                    .flatten();
            remap_credentials(conn, &certs)?;
        }
        merge.rows(&local.connections, remote.connections, connections.as_ref())?;
        Ok(merge)
    }
}

pub(super) fn remap_credentials(
    conn: &mut StoredConnection,
    ids: &HashMap<i64, Option<i64>>,
) -> Result<(), SyncError> {
    let Ok(mut params) = serde_json::from_str::<serde_json::Value>(&conn.params) else {
        return Ok(());
    };
    let mut changed = false;
    for key in ["credential_ref", "ssh_tunnel_credential_ref"] {
        let Some(reference) = params.get_mut(key) else {
            continue;
        };
        let Some(old) = reference.get("local_id").and_then(|id| id.as_i64()) else {
            continue;
        };
        let mapped = ids.get(&old).copied().flatten();
        if mapped != Some(old) {
            reference["local_id"] = mapped.into();
            changed = true;
        }
    }
    if changed {
        conn.params = serde_json::to_string(&params).map_err(storage_error)?;
    }
    Ok(())
}

trait BlobRow: SyncableItem + Serialize {
    type Repo: Repository<Entity = Self>;
    fn fallback(&self) -> (String, Option<i64>, String);
    fn save(&mut self, repo: &Self::Repo) -> anyhow::Result<i64>;
}

impl Merge {
    fn rows<T: BlobRow>(
        &mut self,
        local: &[T],
        remote: Vec<T>,
        repo: &T::Repo,
    ) -> Result<HashMap<i64, Option<i64>>, SyncError> {
        let mut index = HashMap::new();
        // 快照按 ID 升序排列，同名项从栈尾取出时仍须保持原顺序。
        for row in local.iter().rev() {
            index
                .entry(identity(row))
                .or_insert_with(Vec::new)
                .push(row);
        }
        let mut ids = HashMap::new();
        for mut row in remote {
            let source_id = row.local_id();
            let existing = index.get_mut(&identity(&row)).and_then(Vec::pop);
            // 已同步的内容仍在云端，但本机已删除。按出现次数抵扣，保留额外的同名新增项。
            let unchanged = self
                .previous_counts
                .get_mut(&snapshot::content_hash(&row)?)
                .is_some_and(|count| {
                    let available = *count > 0;
                    *count = count.saturating_sub(1);
                    available
                });
            if existing.is_none() && unchanged && !self.clean {
                self.upload = true;
                if let Some(source) = source_id {
                    ids.insert(source, None);
                }
                continue;
            }
            row.set_local_id(existing.and_then(SyncableItem::local_id));
            let id = if let Some(existing) = existing
                && !self.should_update(existing, &row, unchanged)?
            {
                existing
                    .local_id()
                    .ok_or_else(|| storage_error("missing row id"))?
            } else {
                self.downloaded += 1;
                row.save(repo).map_err(storage_error)?
            };
            if let Some(source) = source_id {
                ids.insert(source, Some(id));
            }
        }
        // 确认曾经同步且内容未变时，只保留本地副本，避免级联删除关联数据。
        for row in index.into_values().flatten() {
            let hash = snapshot::fingerprint(row)?;
            if self.known.contains(&hash) {
                self.retained.insert(hash);
            } else {
                self.upload = true;
            }
        }
        Ok(ids)
    }

    fn should_update<T: BlobRow>(
        &mut self,
        local: &T,
        remote: &T,
        remote_unchanged: bool,
    ) -> Result<bool, SyncError> {
        let comparable = |item: &T| -> Result<serde_json::Value, SyncError> {
            let mut value = serde_json::to_value(item).map_err(storage_error)?;
            value["created_at"] = serde_json::Value::Null;
            Ok(value)
        };
        if comparable(local)? == comparable(remote)? {
            return Ok(false);
        }
        if self.clean || self.known.contains(&snapshot::fingerprint(local)?) {
            return Ok(true);
        }
        if remote_unchanged {
            self.upload = true;
            return Ok(false);
        }
        if remote.updated_at() > local.updated_at() {
            return Ok(true);
        }
        if local.updated_at() == remote.updated_at() {
            return Err(storage_error(t!("CloudSync.conflict_both_modified")));
        }
        self.upload = true;
        Ok(false)
    }
}

fn identity<T: BlobRow>(row: &T) -> (Option<String>, Option<(String, Option<i64>, String)>) {
    match row.cloud_id() {
        Some(id) => (Some(id.to_owned()), None),
        None => (None, Some(row.fallback())),
    }
}

impl BlobRow for StoredConnection {
    type Repo = ConnectionRepository;
    fn fallback(&self) -> (String, Option<i64>, String) {
        (
            self.name.clone(),
            self.workspace_id,
            self.connection_type.to_string(),
        )
    }
    fn save(&mut self, repo: &Self::Repo) -> anyhow::Result<i64> {
        self.last_synced_at = Some(SyncEngine::current_timestamp());
        if let Some(id) = self.id {
            repo.update_from_cloud(self)?;
            Ok(id)
        } else {
            repo.insert_from_cloud(self)
        }
    }
}

impl BlobRow for Workspace {
    type Repo = WorkspaceRepository;
    fn fallback(&self) -> (String, Option<i64>, String) {
        (self.name.clone(), None, String::new())
    }
    fn save(&mut self, repo: &Self::Repo) -> anyhow::Result<i64> {
        self.last_synced_at = Some(SyncEngine::current_timestamp());
        if let Some(id) = self.id {
            repo.update_from_cloud(self)?;
            Ok(id)
        } else {
            repo.insert(self)
        }
    }
}

impl BlobRow for Certificate {
    type Repo = CertificateRepository;
    fn fallback(&self) -> (String, Option<i64>, String) {
        (self.name.clone(), None, self.kind.to_string())
    }
    fn save(&mut self, repo: &Self::Repo) -> anyhow::Result<i64> {
        self.last_synced_at = Some(SyncEngine::current_timestamp());
        if let Some(id) = self.id {
            repo.update_from_cloud(self)?;
            Ok(id)
        } else {
            repo.insert_from_cloud(self)
        }
    }
}
