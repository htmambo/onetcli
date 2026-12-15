use super::*;

#[tokio::test]
async fn only_synced_rows_receive_upload_timestamp() {
    let dir = temp_home_dir("status");
    let vault = Arc::new(MockVault::new());
    let engine = make_engine(setup_test_storage(&dir), "").with_opt_blob_vault(Some(vault.clone()));
    let repo = engine.storage.get::<ConnectionRepository>().unwrap();
    let active = insert_test_connection(&engine, "active", 10, None);
    let mut disabled = insert_test_connection(&engine, "private", 10, None);
    disabled.sync_enabled = false;
    repo.update_from_cloud(&disabled).unwrap();
    let result = engine.blob_sync().await.unwrap();
    assert_eq!(1, result.uploaded);
    let active = repo.get(active.id.unwrap()).unwrap().unwrap();
    assert!(active.last_synced_at > Some(10));
    let disabled = repo.get(disabled.id.unwrap()).unwrap().unwrap();
    assert_eq!(Some(10), disabled.last_synced_at);
    assert_eq!(0, engine.blob_sync().await.unwrap().uploaded);
}

#[tokio::test]
async fn local_read_error_keeps_remote_copy() {
    let dir = temp_home_dir("read-failure");
    let vault = Arc::new(MockVault::new());
    let engine = make_engine(setup_test_storage(&dir), "").with_opt_blob_vault(Some(vault.clone()));
    insert_test_connection(&engine, "active", 10, None);
    assert_eq!(1, engine.blob_sync().await.unwrap().uploaded);
    let before = vault.download(BUNDLE_KEY).await.unwrap().data;
    engine
        .storage
        .connection()
        .with_connection(|db| {
            db.execute("ALTER TABLE connections RENAME TO unavailable", [])?;
            Ok(())
        })
        .unwrap();
    assert!(!engine.blob_sync().await.unwrap().errors.is_empty());
    assert_eq!(before, vault.download(BUNDLE_KEY).await.unwrap().data);
}
#[tokio::test]
async fn blob_sync_surfaces_legacy_error_without_upload() {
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
    let foreign_envelope = crate::cloud_sync::bundle_aead::encrypt_bundle(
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
    let temp_home = temp_home_dir("seq-no-regress");
    let storage = setup_test_storage(&temp_home);
    let engine = make_engine(storage, "");
    let vault = Arc::new(MockVault::new());
    insert_test_connection(
        &engine,
        "local-newer",
        SyncEngine::current_timestamp() + 1,
        Some("local-connection"),
    );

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
    let envelope = crate::cloud_sync::bundle_aead::encrypt_bundle(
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
        .download_bundle_blob(&vault_dyn(&vault))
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
    let temp_home = temp_home_dir("migration-post-apply");
    let storage = setup_test_storage(&temp_home);

    // 旧格式中的连接参数本身就是 JSON 字符串。
    let legacy = SyncBundle {
        meta: BundleMeta {
            version: 1,
            timestamp: 0,
            type_timestamps: HashMap::new(),
            sequence: 0,
        },
        connections: Some(serde_json::json!([
            {"name": "legacy-conn", "connection_type": "Database", "params": "{}"}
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
    let plain = crate::cloud_sync::bundle_aead::decrypt_bundle(
        &envelope,
        "test-bundle-key",
        "",
        BUNDLE_KEY,
    )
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

#[tokio::test]
async fn invalid_records_are_retried_without_overwriting_cloud() {
    let vault = Arc::new(MockVault::new());
    let dir = temp_home_dir("invalid");
    let device = make_engine(setup_test_storage(&dir), "").with_opt_blob_vault(Some(vault.clone()));
    insert_test_connection(&device, "local", 2000, None);
    let plain = r#"{"meta":{"version":1,"timestamp":10,"sequence":3,"type_timestamps":{}},"connections":[{}]}"#;
    let data = encrypt_bundle(plain, "test-bundle-key", "", BUNDLE_KEY)
        .unwrap()
        .into_bytes();
    vault.upload(BUNDLE_KEY, data.clone()).await.unwrap();
    for _ in 0..2 {
        let result = device.blob_sync().await.unwrap();
        assert!(!result.errors.is_empty());
        assert_eq!(0, device.read_bundle_last_seen(BUNDLE_KEY).unwrap());
        assert_eq!(data, vault.download(BUNDLE_KEY).await.unwrap().data);
    }
}
