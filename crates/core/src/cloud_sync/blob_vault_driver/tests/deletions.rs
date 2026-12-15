use super::*;

#[tokio::test]
async fn retained_workspace_and_certificate_do_not_leave_dangling_references() {
    use crate::storage::{Certificate, Workspace};
    let vault = Arc::new(MockVault::new());
    let first_dir = temp_home_dir("first");
    let second_dir = temp_home_dir("second");
    let first =
        make_engine(setup_test_storage(&first_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let second =
        make_engine(setup_test_storage(&second_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let groups = first.storage.get::<WorkspaceRepository>().unwrap();
    let certificates = first.storage.get::<CertificateRepository>().unwrap();
    let mut cert: Certificate = serde_json::from_value(serde_json::json!({
        "name":"cert", "kind":"UsernamePassword", "params":{}
    }))
    .unwrap();
    let cert_id = certificates.insert(&mut cert).unwrap();
    let group_id = groups.insert(&mut Workspace::new("group".into())).unwrap();
    assert_eq!(2, sync(&first).await.uploaded);
    assert_eq!(2, sync(&second).await.downloaded);
    let groups = second.storage.get::<WorkspaceRepository>().unwrap();
    let certificates = second.storage.get::<CertificateRepository>().unwrap();
    groups
        .delete(groups.list().unwrap()[0].id.unwrap())
        .unwrap();
    certificates
        .delete(certificates.list().unwrap()[0].id.unwrap())
        .unwrap();
    sync(&second).await;
    sync(&first).await;
    let mut conn = insert_test_connection(&first, "new", 1000, None);
    conn.workspace_id = Some(group_id);
    conn.params = serde_json::json!({"credential_ref":{"local_id":cert_id}}).to_string();
    first
        .storage
        .get::<ConnectionRepository>()
        .unwrap()
        .update_from_cloud(&conn)
        .unwrap();
    assert_eq!(1, sync(&first).await.uploaded);
    let remote = first
        .download_bundle_blob(&vault_dyn(&vault))
        .await
        .unwrap()
        .unwrap();
    let rows = Snapshot::from_bundle(remote.bundle, "test-bundle-key").unwrap();
    let params: serde_json::Value = serde_json::from_str(&rows.connections[0].params).unwrap();
    assert!(params["credential_ref"]["local_id"].is_null());
    assert_eq!(None, rows.connections[0].workspace_id);
    assert_eq!(1, sync(&second).await.downloaded);
    insert_test_connection(&second, "other", 1000, None);
    assert_eq!(2, sync(&second).await.uploaded);
    assert_eq!(1, sync(&first).await.downloaded);
    let repo = first.storage.get::<ConnectionRepository>().unwrap();
    let local = repo.get(conn.id.unwrap()).unwrap().unwrap();
    assert_eq!(conn.workspace_id, local.workspace_id);
    assert_eq!(conn.params, local.params);
    assert_eq!(2, repo.list().unwrap().len());
}

async fn sync(engine: &SyncEngine) -> SyncResult {
    let result = engine.blob_sync().await.unwrap();
    assert!(result.errors.is_empty(), "{result:?}");
    result
}

#[tokio::test]
async fn removing_a_group_and_its_connection_together_keeps_both_out_of_uploads() {
    let vault = Arc::new(MockVault::new());
    let first_dir = temp_home_dir("first");
    let second_dir = temp_home_dir("second");
    let first =
        make_engine(setup_test_storage(&first_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let second =
        make_engine(setup_test_storage(&second_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let groups = first.storage.get::<WorkspaceRepository>().unwrap();
    let id = groups
        .insert(&mut crate::storage::Workspace::new("group".into()))
        .unwrap();
    let mut conn = insert_test_connection(&first, "removed", 1000, None);
    conn.workspace_id = Some(id);
    first
        .storage
        .get::<ConnectionRepository>()
        .unwrap()
        .update_from_cloud(&conn)
        .unwrap();
    assert_eq!(2, sync(&first).await.uploaded);
    assert_eq!(2, sync(&second).await.downloaded);
    let repo = second.storage.get::<ConnectionRepository>().unwrap();
    let groups = second.storage.get::<WorkspaceRepository>().unwrap();
    repo.delete(repo.list().unwrap()[0].id.unwrap()).unwrap();
    groups
        .delete(groups.list().unwrap()[0].id.unwrap())
        .unwrap();
    sync(&second).await;
    sync(&first).await;
    insert_test_connection(&first, "new", 1000, None);
    assert_eq!(1, sync(&first).await.uploaded);
    assert_eq!(1, sync(&second).await.downloaded);
    assert_eq!("new", repo.list().unwrap()[0].name);
}

async fn check_deletion(sync_before_add: bool) {
    let vault = Arc::new(MockVault::new());
    let first_dir = temp_home_dir("first");
    let second_dir = temp_home_dir("second");
    let first =
        make_engine(setup_test_storage(&first_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let second =
        make_engine(setup_test_storage(&second_dir), "").with_opt_blob_vault(Some(vault.clone()));
    insert_test_connection(&first, "removed", 1000, None);
    insert_test_connection(&first, "kept", 1000, Some("kept"));
    assert_eq!(2, sync(&first).await.uploaded);
    assert_eq!(2, sync(&second).await.downloaded);
    let repo = second.storage.get::<ConnectionRepository>().unwrap();
    let removed = repo
        .list()
        .unwrap()
        .into_iter()
        .find(|r| r.name == "removed")
        .unwrap();
    repo.delete(removed.id.unwrap()).unwrap();
    assert_eq!(1, sync(&second).await.uploaded);
    if sync_before_add {
        assert_eq!(0, sync(&first).await.uploaded);
    }
    insert_test_connection(&first, "added", 1000, None);
    assert_eq!(2, sync(&first).await.uploaded);
    assert_eq!(1, sync(&second).await.downloaded);
    let mut names = repo
        .list()
        .unwrap()
        .into_iter()
        .map(|r| r.name)
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(["added", "kept"], names.as_slice());
    assert_eq!(0, sync(&first).await.uploaded);
    let source = first.storage.get::<ConnectionRepository>().unwrap();
    let mut copy = source
        .list()
        .unwrap()
        .into_iter()
        .find(|row| row.name == "removed")
        .unwrap();
    copy.remark = Some("edited".into());
    source.update_from_cloud(&copy).unwrap();
    assert_eq!(3, sync(&first).await.uploaded);
    assert_eq!(1, sync(&second).await.downloaded);
    assert!(
        repo.list()
            .unwrap()
            .iter()
            .any(|row| row.remark.as_deref() == Some("edited"))
    );
}

#[tokio::test]
async fn later_addition_does_not_restore_a_remote_deletion() {
    check_deletion(true).await;
}

#[tokio::test]
async fn concurrent_addition_does_not_restore_a_remote_deletion() {
    check_deletion(false).await;
}

#[tokio::test]
async fn remote_addition_does_not_restore_pending_local_deletion() {
    let vault = Arc::new(MockVault::new());
    let first_dir = temp_home_dir("first");
    let second_dir = temp_home_dir("second");
    let first =
        make_engine(setup_test_storage(&first_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let second =
        make_engine(setup_test_storage(&second_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let repo = first.storage.get::<ConnectionRepository>().unwrap();
    let old = insert_test_connection(&first, "not-synced", 1000, None);
    repo.delete(old.id.unwrap()).unwrap();
    let removed = insert_test_connection(&first, "removed", 1000, None);
    assert_eq!(1, sync(&first).await.uploaded);
    assert_eq!(1, sync(&second).await.downloaded);
    repo.delete(removed.id.unwrap()).unwrap();
    insert_test_connection(&second, "added", 1000, None);
    assert_eq!(2, sync(&second).await.uploaded);
    let result = sync(&first).await;
    assert_eq!((1, 1), (result.downloaded, result.uploaded));
    let rows = repo.list().unwrap();
    assert_eq!(1, rows.len());
    assert_eq!("added", rows[0].name);
}

#[tokio::test]
async fn pending_same_second_edit_survives_an_unrelated_remote_deletion() {
    let vault = Arc::new(MockVault::new());
    let first_dir = temp_home_dir("first");
    let second_dir = temp_home_dir("second");
    let first =
        make_engine(setup_test_storage(&first_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let second =
        make_engine(setup_test_storage(&second_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let removed = insert_test_connection(&first, "removed", 1000, Some("removed"));
    insert_test_connection(&first, "edited", 1000, None);
    assert_eq!(2, sync(&first).await.uploaded);
    assert_eq!(2, sync(&second).await.downloaded);
    let source = first.storage.get::<ConnectionRepository>().unwrap();
    source.delete(removed.id.unwrap()).unwrap();
    assert_eq!(1, sync(&first).await.uploaded);
    let repo = second.storage.get::<ConnectionRepository>().unwrap();
    let mut edited = repo
        .list()
        .unwrap()
        .into_iter()
        .find(|r| r.name == "edited")
        .unwrap();
    edited.remark = Some("new".into());
    repo.update_from_cloud(&edited).unwrap();
    assert_eq!(1, sync(&second).await.uploaded);
    assert_eq!(1, sync(&first).await.downloaded);
    let rows = source.list().unwrap();
    assert_eq!(1, rows.len());
    assert_eq!(Some("new"), rows[0].remark.as_deref());
}
