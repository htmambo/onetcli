use super::*;
#[tokio::test]
async fn upload_produces_aead_envelope_and_roundtrips() {
    let temp_home = temp_home_dir("roundtrip");
    let storage = setup_test_storage(&temp_home);
    let engine = make_engine(storage.clone(), "user-1");
    let vault = Arc::new(MockVault::new());

    let bundle = engine.build_local_bundle().unwrap();
    let uploaded = engine
        .upload_bundle(&vault_dyn(&vault), bundle)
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
        .download_bundle_blob(&vault_dyn(&vault))
        .await
        .expect("download should succeed")
        .expect("bundle should exist");
    assert!(!downloaded.is_legacy);
    assert_eq!(downloaded.bundle.meta.sequence, 1);
}

#[tokio::test]
async fn sequence_increments_monotonically() {
    let temp_home = temp_home_dir("sequence");
    let storage = setup_test_storage(&temp_home);
    let engine = make_engine(storage.clone(), "");
    let vault = Arc::new(MockVault::new());

    let b1 = engine.build_local_bundle().unwrap();
    engine.upload_bundle(&vault_dyn(&vault), b1).await.unwrap();
    let b2 = engine.build_local_bundle().unwrap();
    engine.upload_bundle(&vault_dyn(&vault), b2).await.unwrap();

    let downloaded = engine
        .download_bundle_blob(&vault_dyn(&vault))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(downloaded.bundle.meta.sequence, 2);
}

#[tokio::test]
async fn replayed_older_sequence_is_rejected() {
    let temp_home = temp_home_dir("replay");
    let storage = setup_test_storage(&temp_home);
    let engine = make_engine(storage.clone(), "");
    let vault = Arc::new(MockVault::new());

    // 上传两次 → sequence 2
    let b1 = engine.build_local_bundle().unwrap();
    engine.upload_bundle(&vault_dyn(&vault), b1).await.unwrap();
    let b2 = engine.build_local_bundle().unwrap();
    engine.upload_bundle(&vault_dyn(&vault), b2).await.unwrap();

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
    let old_envelope = crate::cloud_sync::bundle_aead::encrypt_bundle(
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
        .download_bundle_blob(&vault_dyn(&vault))
        .await
        .expect_err("replayed bundle must be rejected");
    assert!(matches!(err, SyncError::BundleReplayRejected));
}

#[tokio::test]
async fn legacy_plaintext_requires_explicit_migration() {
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
        .download_bundle_blob(&vault_dyn(&vault))
        .await
        .expect_err("legacy plaintext must be rejected without migration flag");
    assert!(matches!(err, SyncError::LegacyPlaintextBundle));

    // 显式迁移开关打开：接受并标记 is_legacy
    let engine_migration = make_engine(storage, "");
    let engine_migration = engine_migration.with_allow_legacy_bundle_migration(true);
    let downloaded = engine_migration
        .download_bundle_blob(&vault_dyn(&vault))
        .await
        .unwrap()
        .unwrap();
    assert!(downloaded.is_legacy);
    // 旧明文无 sequence（serde default = 0），不触发防回滚拒绝
    assert_eq!(downloaded.bundle.meta.sequence, 0);
}

#[tokio::test]
async fn download_rejects_wrong_owner_envelope() {
    let temp_home = temp_home_dir("wrong-owner");
    let storage = setup_test_storage(&temp_home);

    // user-1 加密上传
    let engine = make_engine(storage, "user-1");
    let vault = Arc::new(MockVault::new());
    let bundle = engine.build_local_bundle().unwrap();
    engine
        .upload_bundle(&vault_dyn(&vault), bundle)
        .await
        .unwrap();

    // user-2 的引擎解密必须失败（AAD 绑定 owner_id，防跨用户重放）
    let wrong_owner_other_dir = temp_home_dir("wrong_owner_other");
    let other_storage = setup_test_storage(&wrong_owner_other_dir);
    let other_engine = make_engine(other_storage, "user-2");
    let err = other_engine
        .download_bundle_blob(&vault_dyn(&vault))
        .await
        .expect_err("envelope of another owner must not decrypt");
    assert!(matches!(err, SyncError::DataFormatError(_)));
}
