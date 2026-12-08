// Test setup and assertions should fail fast instead of masking regressions.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::{SyncServerClient, SyncServerConfig};
use crate::cloud_sync::client::{CloudApiClient, CloudApiError};
use gpui::http_client::{AsyncBody, FakeHttpClient, Method, Response, StatusCode};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use url::Url;

type ObservedRequests = Arc<Mutex<Vec<Url>>>;

fn scripted_client(replies: Vec<(StatusCode, Value)>) -> (SyncServerClient, ObservedRequests) {
    let replies = Arc::new(Mutex::new(VecDeque::from(replies)));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let observed = requests.clone();
    let http = FakeHttpClient::create(move |request| {
        assert_eq!(request.method(), Method::GET);
        assert_eq!(
            request.headers()["Authorization"],
            "Bearer test-access-token"
        );
        let url = Url::parse(&request.uri().to_string()).unwrap();
        assert_eq!(url.path(), "/api/v1/sync/items");
        observed.lock().unwrap().push(url);
        let reply = replies.lock().unwrap().pop_front();
        async move {
            let (status, body) = reply.expect("unexpected extra HTTP request");
            Ok(Response::builder()
                .status(status)
                .body(AsyncBody::from(body.to_string()))
                .unwrap())
        }
    });
    let client = SyncServerClient::new(
        SyncServerConfig {
            base_url: "https://sync.example.test".into(),
        },
        http,
    );
    client.set_auth_with_expiry(
        "test-access-token".into(),
        "test-refresh-token".into(),
        "owner".into(),
        i64::MAX,
    );
    (client, requests)
}

fn page(ids: &[&str], cursor: Option<&str>) -> (StatusCode, Value) {
    let items: Vec<_> = ids.iter().map(|id| json!({
        "id": id, "ownerId": "owner", "dataType": "connection", "name": id,
        "encryptedData": "test-ciphertext", "keyVersion": 1, "checksum": "test-checksum", "version": 1,
        "createdAt": "2026-12-01T00:00:00Z", "updatedAt": "2026-12-02T00:00:00Z", "deletedAt": null
    })).collect();
    (StatusCode::OK, json!({"data": items, "nextCursor": cursor}))
}

fn conflict() -> (StatusCode, Value) {
    (
        StatusCode::CONFLICT,
        json!({"error": {"message": "snapshot changed"}}),
    )
}

fn query(url: &Url) -> HashMap<String, String> {
    url.query_pairs().into_owned().collect()
}

#[test]
fn multiple_pages_keep_filters_and_return_every_item_in_order() {
    let first_cursor = "cursor/+?=& next";
    let (client, requests) = scripted_client(vec![
        page(&["a", "b"], Some(first_cursor)),
        page(&["c"], Some("page-3")),
        page(&["d"], None),
    ]);
    let rows = smol::block_on(
        client.list_sync_data(Some("connection/custom & type"), Some(1700000000123)),
    )
    .unwrap();
    assert_eq!(
        rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        ["a", "b", "c", "d"]
    );
    assert_eq!(rows[0].encrypted_data, "test-ciphertext");
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for (index, request) in requests.iter().enumerate() {
        let params = query(request);
        assert_eq!(params.get("limit").map(String::as_str), Some("100"));
        assert_eq!(
            params.get("dataType").map(String::as_str),
            Some("connection/custom & type")
        );
        assert_eq!(
            params.get("since").map(String::as_str),
            Some("1700000000123")
        );
        assert_eq!(
            params.get("cursor").map(String::as_str),
            [None, Some(first_cursor), Some("page-3")][index]
        );
        assert_eq!(
            request.query_pairs().count(),
            if index == 0 { 3 } else { 4 }
        );
    }
}

#[test]
fn conflict_restarts_from_first_page_and_discards_previous_snapshot() {
    let (client, requests) = scripted_client(vec![
        page(&["old"], Some("same-cursor")),
        conflict(),
        page(&["new-a"], Some("same-cursor")),
        page(&["new-b"], None),
    ]);
    let rows = smol::block_on(client.list_sync_data(Some("llm_provider"), Some(42))).unwrap();
    assert_eq!(
        rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        ["new-a", "new-b"]
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    for (index, request) in requests.iter().enumerate() {
        let params = query(request);
        assert_eq!(
            params.get("dataType").map(String::as_str),
            Some("llm_provider")
        );
        assert_eq!(params.get("since").map(String::as_str), Some("42"));
        assert_eq!(
            params.get("cursor").map(String::as_str),
            if index % 2 == 0 {
                None
            } else {
                Some("same-cursor")
            }
        );
    }
}

#[test]
fn repeated_cursor_returns_error_without_requesting_another_page() {
    let (client, requests) =
        scripted_client(vec![page(&["a"], Some("loop")), page(&["b"], Some("loop"))]);
    let result = smol::block_on(client.list_sync_data(None, None));
    assert!(
        matches!(result, Err(CloudApiError::ParseError(message)) if message.contains("cursor"))
    );
    assert_eq!(requests.lock().unwrap().len(), 2);
}

#[test]
fn conflicts_restart_at_most_twice_across_the_entire_listing() {
    let (client, requests) = scripted_client(vec![
        page(&["one"], Some("one")),
        conflict(),
        page(&["two"], Some("two")),
        conflict(),
        page(&["three"], Some("three")),
        conflict(),
    ]);
    let result = smol::block_on(client.list_sync_data(None, None));
    assert!(
        matches!(result, Err(CloudApiError::ServerError(message)) if message == "snapshot changed")
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    assert_eq!(
        requests
            .iter()
            .filter(|url| !query(url).contains_key("cursor"))
            .count(),
        3
    );
}

#[test]
fn sync_page_larger_than_response_budget_returns_a_network_error() {
    let (_, mut body) = page(&["large"], None);
    body["data"][0]["encryptedData"] = json!("X".repeat(5 * 1024 * 1024));
    let (client, requests) = scripted_client(vec![(StatusCode::OK, body)]);
    let result = smol::block_on(client.list_sync_data(None, None));
    assert!(matches!(result, Err(CloudApiError::NetworkError(_))));
    assert_eq!(requests.lock().unwrap().len(), 1);
}
