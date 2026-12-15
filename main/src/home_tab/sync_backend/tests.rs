use super::*;
use crate::setting_tab::WebDavSettings;
use gpui::http_client::{AsyncBody, FakeHttpClient, Response};

#[test]
fn only_server_backends_require_a_server_session() {
    for backend in ["github_gist", "webdav", "google_drive", "onedrive"] {
        assert!(can_sync(backend, false), "{backend}");
    }
    for backend in ["sync_server", "unknown"] {
        assert!(!can_sync(backend, false));
        assert!(can_sync(backend, true));
    }
}

#[test]
fn webdav_creates_missing_directory_before_retrying_upload() {
    let settings = AppSettings {
        sync_backend_type: "webdav".into(),
        webdav_config: Some(WebDavSettings {
            endpoint: "https://example.test/dav/".into(),
            ..WebDavSettings::default()
        }),
        ..AppSettings::default()
    };
    let http = crate::update::test_support::FakeHttpClient::new(
        [409, 201, 201]
            .map(|code| crate::update::test_support::FakeHttpClient::response(code, ""))
            .into(),
    );
    let http = Arc::new(http);
    let Some(vault) = blob_vault(&settings, http.clone()) else {
        panic!("应使用设置中的 WebDAV 服务")
    };
    assert!(smol::block_on(vault.upload("file", vec![1])).is_ok());
    let requests = http.take_requests();
    assert_eq!(3, requests.len());
    assert_eq!("MKCOL", requests[1].method.as_str());
    assert_eq!("https://example.test/dav/ONetCli-vault", requests[1].uri);
    assert_eq!(requests[0], requests[2]);
}

#[test]
fn webdav_uses_selected_auth_and_configured_directory() {
    for (auth, header) in [("basic", "Basic dTpw"), ("bearer", "Bearer example")] {
        let settings = AppSettings {
            sync_backend_type: "webdav".into(),
            webdav_config: Some(WebDavSettings {
                endpoint: "https://dav.example.test/files/".into(),
                vault_path: "/my vault/".into(),
                auth_type: auth.into(),
                username: "u".into(),
                password: "p".into(),
                bearer_token: "example".into(),
            }),
            ..AppSettings::default()
        };
        let http = FakeHttpClient::create(move |request| async move {
            assert_eq!(request.headers()["Authorization"], header);
            assert_eq!(request.uri().path(), "/files/my%20vault/data.bundle");
            Ok(Response::builder().body(AsyncBody::from("content"))?)
        });
        let Some(vault) = blob_vault(&settings, http) else {
            panic!("应使用设置中的 WebDAV 服务")
        };
        let Ok(data) = smol::block_on(vault.download("data.bundle")) else {
            panic!("应能下载同步数据")
        };
        assert_eq!(data.data, b"content");
    }
}
