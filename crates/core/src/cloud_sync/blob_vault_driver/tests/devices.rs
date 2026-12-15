use super::*;

#[tokio::test]
async fn independent_additions_are_merged_before_upload() {
    let vault = Arc::new(MockVault::new());
    let first_dir = temp_home_dir("first");
    let second_dir = temp_home_dir("second");
    let first =
        make_engine(setup_test_storage(&first_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let second =
        make_engine(setup_test_storage(&second_dir), "").with_opt_blob_vault(Some(vault.clone()));
    insert_test_connection(&first, "shared", 1000, None);
    assert_eq!(1, first.blob_sync().await.unwrap().uploaded);
    assert_eq!(1, second.blob_sync().await.unwrap().downloaded);
    insert_test_connection(&first, "first", 2000, None);
    insert_test_connection(&second, "second", 3000, None);
    assert_eq!(2, first.blob_sync().await.unwrap().uploaded);
    let result = second.blob_sync().await.unwrap();
    assert!(result.errors.is_empty(), "{result:?}");
    assert_eq!((1, 3), (result.downloaded, result.uploaded));
    assert_eq!(1, first.blob_sync().await.unwrap().downloaded);
    for device in [&first, &second] {
        let repo = device.storage.get::<ConnectionRepository>().unwrap();
        let mut names: Vec<_> = repo
            .list()
            .unwrap()
            .into_iter()
            .map(|row| row.name)
            .collect();
        names.sort();
        assert_eq!(["first", "second", "shared"], names.as_slice());
        let result = device.blob_sync().await.unwrap();
        assert!(result.errors.is_empty());
        assert_eq!((0, 0), (result.downloaded, result.uploaded));
    }
}
#[tokio::test]
async fn empty_device_restores_existing_bundle_before_uploading() {
    let source_dir = temp_home_dir("source");
    let source = make_engine(setup_test_storage(&source_dir), "");
    let vault = Arc::new(MockVault::new());
    insert_test_connection(
        &source,
        "remote-only",
        SyncEngine::current_timestamp(),
        Some("remote-connection"),
    );
    let bundle = source.build_local_bundle().unwrap();
    source
        .upload_bundle(&vault_dyn(&vault), bundle)
        .await
        .unwrap();
    let device_dir = temp_home_dir("device");
    let device = make_engine(setup_test_storage(&device_dir), "")
        .with_backend(crate::cloud_sync::create_backend("webdav"))
        .with_opt_blob_vault(Some(vault.clone()));
    let result = device.sync().await.unwrap();
    assert!(result.errors.is_empty(), "sync errors: {:?}", result.errors);
    let remote = device
        .download_bundle_blob(&vault_dyn(&vault))
        .await
        .unwrap()
        .unwrap();
    assert_eq!("remote-only", remote.bundle.connections.unwrap()[0]["name"]);
    assert_eq!(1, result.downloaded, "sync result: {result:?}");
}

#[tokio::test]
async fn restoring_cloud_records_does_not_make_them_local_edits() {
    let source_dir = temp_home_dir("restore-source");
    let source = make_engine(setup_test_storage(&source_dir), "");
    let vault = Arc::new(MockVault::new());
    insert_test_connection(&source, "old-remote", 1_000, Some("old-remote-id"));
    let bundle = source.build_local_bundle().unwrap();
    source
        .upload_bundle(&vault_dyn(&vault), bundle)
        .await
        .unwrap();

    let device_dir = temp_home_dir("restore-device");
    let device = make_engine(setup_test_storage(&device_dir), "")
        .with_backend(crate::cloud_sync::create_backend("webdav"))
        .with_opt_blob_vault(Some(vault.clone()));

    let first_sync = device.sync().await.unwrap();
    assert!(first_sync.errors.is_empty(), "{:?}", first_sync.errors);
    assert_eq!(1, first_sync.downloaded);
    let connections = device.storage.get::<ConnectionRepository>().unwrap();
    assert_eq!(Some(1_000), connections.list().unwrap()[0].updated_at);

    let second_sync = device.sync().await.unwrap();
    assert!(second_sync.errors.is_empty(), "{:?}", second_sync.errors);
    assert_eq!(0, second_sync.uploaded);
    assert_eq!(0, second_sync.downloaded);
}

#[tokio::test]
async fn previously_synced_device_can_upload_partial_deletions() {
    let source_dir = temp_home_dir("partial-delete-source");
    let source = make_engine(setup_test_storage(&source_dir), "");
    let vault = Arc::new(MockVault::new());
    insert_test_connection(&source, "older-connection", 1_000, Some("older-id"));
    insert_test_connection(&source, "newer-connection", 2_000, Some("newer-id"));
    let bundle = source.build_local_bundle().unwrap();
    source
        .upload_bundle(&vault_dyn(&vault), bundle)
        .await
        .unwrap();

    let device_dir = temp_home_dir("partial-delete-device");
    let device = make_engine(setup_test_storage(&device_dir), "")
        .with_backend(crate::cloud_sync::create_backend("webdav"))
        .with_opt_blob_vault(Some(vault.clone()));
    let first_sync = device.sync().await.unwrap();
    assert!(first_sync.errors.is_empty(), "{:?}", first_sync.errors);

    let repository = device.storage.get::<ConnectionRepository>().unwrap();
    let older_connection = repository
        .list()
        .unwrap()
        .into_iter()
        .find(|connection| connection.name == "older-connection")
        .unwrap();
    repository.delete(older_connection.id.unwrap()).unwrap();

    let result = device.sync().await.unwrap();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let cloud = device
        .download_bundle_blob(&vault_dyn(&vault))
        .await
        .unwrap()
        .unwrap();
    let names = cloud.bundle.connections.unwrap();
    assert_eq!(1, names.as_array().unwrap().len());
    assert_eq!("newer-connection", names[0]["name"]);
}

#[tokio::test]
async fn previously_synced_empty_device_can_upload_its_deletions() {
    let deleted_source_dir = temp_home_dir("deleted_source");
    let source = make_engine(setup_test_storage(&deleted_source_dir), "");
    let vault = Arc::new(MockVault::new());
    insert_test_connection(
        &source,
        "locally-deleted",
        SyncEngine::current_timestamp(),
        Some("deleted-connection"),
    );
    let bundle = source.build_local_bundle().unwrap();
    source
        .upload_bundle(&vault_dyn(&vault), bundle)
        .await
        .unwrap();

    let deleted_device_dir = temp_home_dir("deleted_device");
    let device = make_engine(setup_test_storage(&deleted_device_dir), "");
    let device = device
        .with_backend(crate::cloud_sync::create_backend("webdav"))
        .with_opt_blob_vault(Some(vault.clone()));

    assert_eq!(1, device.sync().await.unwrap().downloaded);
    let repo = device.storage.get::<ConnectionRepository>().unwrap();
    repo.delete(repo.list().unwrap()[0].id.unwrap()).unwrap();
    assert!(device.sync().await.unwrap().errors.is_empty());
    let remote = device
        .download_bundle_blob(&vault_dyn(&vault))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        Some(&serde_json::json!([])),
        remote.bundle.connections.as_ref()
    );
}

#[tokio::test]
async fn same_second_edits_reach_other_devices() {
    let vault = Arc::new(MockVault::new());
    let source_dir = temp_home_dir("source");
    let device_dir = temp_home_dir("device");
    let source =
        make_engine(setup_test_storage(&source_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let device =
        make_engine(setup_test_storage(&device_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let mut item = insert_test_connection(&source, "example", 1000, None);
    assert_eq!(1, source.blob_sync().await.unwrap().uploaded);
    assert_eq!(1, device.blob_sync().await.unwrap().downloaded);
    item.remark = Some("changed".into());
    source
        .storage
        .get::<ConnectionRepository>()
        .unwrap()
        .update_from_cloud(&item)
        .unwrap();
    assert_eq!(1, source.blob_sync().await.unwrap().uploaded);
    let result = device.blob_sync().await.unwrap();
    let rows = device
        .storage
        .get::<ConnectionRepository>()
        .unwrap()
        .list()
        .unwrap();
    assert_eq!(1, rows.len());
    assert_eq!(Some("changed"), rows[0].remark.as_deref());
    assert_eq!(1, result.downloaded);
}

#[tokio::test]
async fn workspace_and_certificate_without_cloud_ids_are_restored() {
    use crate::storage::{Certificate, Workspace};
    let vault = Arc::new(MockVault::new());
    let source_dir = temp_home_dir("source");
    let device_dir = temp_home_dir("device");
    let source =
        make_engine(setup_test_storage(&source_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let device =
        make_engine(setup_test_storage(&device_dir), "").with_opt_blob_vault(Some(vault.clone()));
    let workspaces = source.storage.get::<WorkspaceRepository>().unwrap();
    let mut workspace = Workspace::new("group".into());
    let removed = workspaces
        .insert(&mut Workspace::new("removed".into()))
        .unwrap();
    workspaces.delete(removed).unwrap();
    workspaces.insert(&mut workspace).unwrap();
    let mut cert: Certificate = serde_json::from_value(serde_json::json!({
        "name":"cert", "kind":"UsernamePassword", "params":{"username":"example"}
    }))
    .unwrap();
    let certificates = source.storage.get::<CertificateRepository>().unwrap();
    let removed = certificates.insert(&mut cert).unwrap();
    certificates.delete(removed).unwrap();
    cert.updated_at = Some(500);
    certificates.insert(&mut cert).unwrap();
    assert_eq!(cert.created_at, cert.updated_at);
    cert.updated_at = Some(500);
    certificates.update_from_cloud(&cert).unwrap();
    let mut conn = insert_test_connection(&source, "db", 1000, None);
    conn.params = serde_json::json!({"credential_ref": {"local_id": cert.id}}).to_string();
    conn.workspace_id = workspace.id;
    source
        .storage
        .get::<ConnectionRepository>()
        .unwrap()
        .update_from_cloud(&conn)
        .unwrap();
    assert_eq!(3, source.blob_sync().await.unwrap().uploaded);
    let result = device.blob_sync().await.unwrap();
    assert!(result.errors.is_empty(), "{result:?}");
    assert_eq!(3, result.downloaded);
    let local_ws = device
        .storage
        .get::<WorkspaceRepository>()
        .unwrap()
        .list()
        .unwrap();
    let local_db = device
        .storage
        .get::<ConnectionRepository>()
        .unwrap()
        .list()
        .unwrap();
    assert_eq!("group", local_ws[0].name);
    assert_eq!(local_ws[0].id, local_db[0].workspace_id);
    let certs = device
        .storage
        .get::<CertificateRepository>()
        .unwrap()
        .list()
        .unwrap();
    assert_eq!(1, certs.len());
    let params: serde_json::Value = serde_json::from_str(&local_db[0].params).unwrap();
    assert_eq!(certs[0].id, params["credential_ref"]["local_id"].as_i64());
    assert_eq!(Some(500), certs[0].updated_at);
}

#[tokio::test]
async fn missing_remote_bundle_is_a_first_sync() {
    let first_sync_dir = temp_home_dir("first_sync");
    let storage = setup_test_storage(&first_sync_dir);
    let vault = Arc::new(MockVault::new());
    let engine = make_engine(storage, "")
        .with_backend(crate::cloud_sync::create_backend("webdav"))
        .with_opt_blob_vault(Some(vault.clone()));
    let result = engine.sync().await.expect("首次同步");
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert!(vault.blobs.lock().expect("存储锁").contains_key(BUNDLE_KEY));
}
