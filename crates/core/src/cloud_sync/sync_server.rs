//! sync_server 云端 API 客户端实现
//!
//! 面向独立部署的 `sync_server` REST 接口，
//! 提供账号密码登录、用户配置同步和同步项读写能力。

use crate::cloud_sync::client::*;
use crate::cloud_sync::models::*;
use crate::llm::ChatStream;
use async_trait::async_trait;
use futures::AsyncReadExt;
use gpui::http_client::{AsyncBody, HttpClient, Method, Request, StatusCode};
use llm_connector::ChatRequest;
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, RwLock};
use tokio::sync::Mutex as AsyncMutex;
use tracing::{debug, error, info};
use url::Url;

// The server caps a full sync page at 4 MiB before the response envelope.
const SYNC_ITEMS_RESPONSE_BYTES: u64 = 5 * 1024 * 1024;
const SMALL_RESPONSE_BYTES: u64 = 256 * 1024;

/// sync_server 客户端配置
#[derive(Debug, Clone)]
pub struct SyncServerConfig {
    /// 服务根地址，例如 http://127.0.0.1:8787
    pub base_url: String,
}

#[derive(Debug, Clone)]
struct AuthState {
    access_token: Option<String>,
    refresh_token: Option<String>,
    user_id: Option<String>,
    expires_at: i64,
}

#[derive(Debug, Deserialize)]
struct ApiEnvelope<T> {
    data: T,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncPage {
    data: Vec<SyncServerSyncItemPayload>,
    #[serde(default)]
    next_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApiErrorEnvelope {
    error: ApiErrorBody,
}

#[derive(Debug, Deserialize)]
struct ApiErrorBody {
    message: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncServerPublicUser {
    id: String,
    email: String,
    nickname: Option<String>,
    role: String,
    status: String,
    created_at: String,
    updated_at: String,
    last_login_at: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncServerSessionPayload {
    token: String,
    refresh_token: String,
    expires_at: String,
    user: SyncServerPublicUser,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncServerConfigPayload {
    key_verification: String,
    key_version: u32,
    updated_at: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncServerSyncItemPayload {
    id: String,
    owner_id: String,
    data_type: String,
    #[serde(default)]
    name: String,
    encrypted_data: String,
    key_version: u32,
    checksum: String,
    version: u32,
    created_at: String,
    updated_at: String,
    deleted_at: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PasswordAuthRequest<'a> {
    email: &'a str,
    password: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RefreshRequest<'a> {
    refresh_token: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SaveConfigRequest<'a> {
    key_verification: &'a str,
    key_version: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateSyncItemRequest<'a> {
    id: Option<&'a str>,
    data_type: &'a str,
    name: &'a str,
    encrypted_data: &'a str,
    key_version: u32,
    checksum: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateSyncItemRequest<'a> {
    name: &'a str,
    encrypted_data: &'a str,
    key_version: u32,
    checksum: &'a str,
    version: u32,
    deleted_at: Option<String>,
}

/// sync_server 根地址安全校验结果（6.5）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaseUrlSecurity {
    /// 校验通过（HTTPS，或 HTTP 但目标是回环地址）
    Ok,
    /// 校验通过但目标是非回环地址的明文 HTTP（凭据/数据明文传输）
    InsecureHttpWarning,
    /// 校验不通过（URL 无效，或严格 HTTPS 模式下拒绝明文 HTTP）
    Rejected(String),
}

/// sync_server 客户端
pub struct SyncServerClient {
    base_url: RwLock<String>,
    http: Arc<dyn HttpClient>,
    auth_state: RwLock<AuthState>,
    refresh_lock: AsyncMutex<()>,
    on_session_expired: RwLock<Option<SessionExpiredCallback>>,
    on_token_refreshed: RwLock<Option<TokenRefreshedCallback>>,
}

impl SyncServerClient {
    /// 创建新的 sync_server 客户端
    pub fn new(config: SyncServerConfig, http: Arc<dyn HttpClient>) -> Self {
        Self {
            base_url: RwLock::new(Self::normalize_base_url(&config.base_url)),
            http,
            auth_state: RwLock::new(AuthState {
                access_token: None,
                refresh_token: None,
                user_id: None,
                expires_at: 0,
            }),
            refresh_lock: AsyncMutex::new(()),
            on_session_expired: RwLock::new(None),
            on_token_refreshed: RwLock::new(None),
        }
    }

    /// 规范化 sync_server 根地址。
    pub fn normalize_base_url(value: &str) -> String {
        value.trim().trim_end_matches('/').to_string()
    }

    /// 检查 sync_server 根地址是否为有效的 HTTP/HTTPS URL。
    pub fn is_valid_base_url(value: &str) -> bool {
        let normalized = Self::normalize_base_url(value);
        if normalized.is_empty() {
            return false;
        }

        match Url::parse(&normalized) {
            Ok(url) => matches!(url.scheme(), "http" | "https") && url.has_host(),
            Err(_) => false,
        }
    }

    /// 判断 URL 主机是否为回环地址（localhost / 127.0.0.0-127.255.255.255 / ::1）
    ///
    /// 仅接受精确 `localhost` 与 IP 字面量：`*.localhost` 依赖 RFC 6761 解析语义，
    /// 在未特判该后缀的解析环境（搜索域/通配 DNS）下可解析到远端主机，
    /// 放行明文 HTTP 会把主密钥明文送出网，故不放行。
    fn is_loopback_host(url: &Url) -> bool {
        match url.host() {
            Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            // IPv4-mapped IPv6（如 ::ffff:127.0.0.1）按映射后的 IPv4 判定
            Some(url::Host::Ipv6(ip)) => {
                ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v| v.is_loopback())
            }
            None => false,
        }
    }

    /// sync_server 根地址安全校验（6.5）
    ///
    /// - `strict_https`：严格 HTTPS 模式。开启后非回环地址的明文 HTTP 直接拒绝；
    ///   关闭时仅返回警告（`InsecureHttpWarning`），由调用方决定是否提示用户。
    /// - 回环地址（localhost / 127.x / ::1）始终允许 HTTP（本地开发/自托管网关）。
    /// - 主密钥、访问令牌等敏感数据经此通道明文传输的风险对非回环 HTTP 不可接受。
    pub fn validate_base_url_security(value: &str, strict_https: bool) -> BaseUrlSecurity {
        let normalized = Self::normalize_base_url(value);
        if normalized.is_empty() {
            return BaseUrlSecurity::Rejected("地址不能为空".to_string());
        }

        let Ok(url) = Url::parse(&normalized) else {
            return BaseUrlSecurity::Rejected("URL 格式无效".to_string());
        };

        if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
            return BaseUrlSecurity::Rejected("仅支持 http/https 且必须包含主机名".to_string());
        }

        if url.scheme() == "https" {
            return BaseUrlSecurity::Ok;
        }

        // 明文 HTTP：仅回环地址放行
        if Self::is_loopback_host(&url) {
            return BaseUrlSecurity::Ok;
        }

        if strict_https {
            BaseUrlSecurity::Rejected(
                "严格 HTTPS 模式已开启：非回环地址不允许使用明文 HTTP（同步凭据与数据会明文传输）"
                    .to_string(),
            )
        } else {
            BaseUrlSecurity::InsecureHttpWarning
        }
    }

    /// 返回当前根地址。
    fn base_url(&self) -> String {
        self.base_url
            .read()
            .map(|value| value.clone())
            .unwrap_or_default()
    }

    /// 检查当前根地址是否有效。
    pub fn has_valid_base_url(&self) -> bool {
        Self::is_valid_base_url(&self.base_url())
    }

    /// 更新当前根地址，返回值表示是否发生变化。
    pub fn set_base_url(&self, value: impl AsRef<str>) -> bool {
        let normalized = Self::normalize_base_url(value.as_ref());
        if let Ok(mut base_url) = self.base_url.write() {
            if *base_url == normalized {
                return false;
            }
            *base_url = normalized;
            return true;
        }

        false
    }

    /// 设置会话过期回调
    pub fn set_session_expired_callback(&self, callback: SessionExpiredCallback) {
        if let Ok(mut cb) = self.on_session_expired.write() {
            *cb = Some(callback);
        }
    }

    /// 设置自动刷新成功回调
    pub fn set_token_refreshed_callback(&self, callback: TokenRefreshedCallback) {
        if let Ok(mut cb) = self.on_token_refreshed.write() {
            *cb = Some(callback);
        }
    }

    /// 设置认证状态（包含过期时间）
    pub fn set_auth_with_expiry(
        &self,
        access_token: String,
        refresh_token: String,
        user_id: String,
        expires_at: i64,
    ) {
        if let Ok(mut state) = self.auth_state.write() {
            state.access_token = Some(access_token);
            state.refresh_token = Some(refresh_token);
            state.user_id = Some(user_id);
            state.expires_at = expires_at;
        }
    }

    /// 清除认证状态
    pub fn clear_auth(&self) {
        if let Ok(mut state) = self.auth_state.write() {
            state.access_token = None;
            state.refresh_token = None;
            state.user_id = None;
            state.expires_at = 0;
        }
    }

    fn notify_session_expired(&self) {
        // 在读锁内 clone 出回调并立即释放锁，再调用回调。回调可能执行阻塞 I/O
        // （如写鉴权文件到磁盘），不应在持有回调槽位锁的情况下运行。
        let callback: Option<SessionExpiredCallback> = self
            .on_session_expired
            .read()
            .ok()
            .and_then(|cb| cb.as_ref().cloned());
        if let Some(callback) = callback {
            callback();
        }
    }

    fn notify_token_refreshed(&self, auth: &AuthResponse) {
        let callback: Option<TokenRefreshedCallback> = self
            .on_token_refreshed
            .read()
            .ok()
            .and_then(|cb| cb.as_ref().cloned());
        if let Some(callback) = callback {
            callback(auth.clone());
        }
    }

    fn get_access_token(&self) -> Option<String> {
        self.auth_state
            .read()
            .ok()
            .and_then(|state| state.access_token.clone())
    }

    fn get_refresh_token(&self) -> Option<String> {
        self.auth_state
            .read()
            .ok()
            .and_then(|state| state.refresh_token.clone())
    }

    fn get_user_id(&self) -> Option<String> {
        self.auth_state
            .read()
            .ok()
            .and_then(|state| state.user_id.clone())
    }

    fn api_url(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.base_url().trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    fn common_headers(&self) -> Vec<(&'static str, String)> {
        vec![("Accept", "application/json".to_string())]
    }

    fn auth_headers(&self) -> Result<Vec<(&'static str, String)>, CloudApiError> {
        let token = self
            .get_access_token()
            .ok_or(CloudApiError::NotAuthenticated)?;

        let mut headers = self.common_headers();
        headers.push(("Authorization", format!("Bearer {}", token)));
        Ok(headers)
    }

    fn build_request(
        &self,
        method: Method,
        url: &str,
        headers: Vec<(&'static str, String)>,
        body: Option<Vec<u8>>,
    ) -> Result<Request<AsyncBody>, CloudApiError> {
        let mut builder = Request::builder().method(method).uri(url);

        if body.is_some() {
            builder = builder.header("Content-Type", "application/json");
        }

        for (key, value) in headers {
            builder = builder.header(key, value);
        }

        let body = body.map(AsyncBody::from).unwrap_or_else(AsyncBody::empty);
        builder
            .body(body)
            .map_err(|error| CloudApiError::NetworkError(error.to_string()))
    }

    async fn send_request(
        &self,
        request: Request<AsyncBody>,
    ) -> Result<(StatusCode, Vec<u8>), CloudApiError> {
        let method = request.method().clone();
        let uri = request.uri().to_string();
        let is_sync_item_response = request.uri().path().contains("/api/v1/sync/items");

        debug!("[sync_server] request start: {} {}", method, uri);

        let response = self.http.send(request).await.map_err(|error| {
            error!(
                "[sync_server] request failed: {} {} - {}",
                method, uri, error
            );
            CloudApiError::NetworkError(error.to_string())
        })?;

        let status = response.status();
        let budget = if status.is_success() && is_sync_item_response {
            SYNC_ITEMS_RESPONSE_BYTES
        } else {
            SMALL_RESPONSE_BYTES
        };
        let mut bytes = Vec::new();
        response
            .into_body()
            .take(budget + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|error| {
                CloudApiError::NetworkError(
                    t!("CloudSync.read_response_failed", error = error.to_string()).to_string(),
                )
            })?;
        if bytes.len() as u64 > budget {
            let error = format!("response exceeds {budget} bytes");
            return Err(CloudApiError::NetworkError(
                t!("CloudSync.read_response_failed", error = error).to_string(),
            ));
        }

        debug!(
            "[sync_server] request done: {} {} -> {}",
            method, uri, status
        );
        Ok((status, bytes))
    }

    async fn send_json<T: serde::de::DeserializeOwned>(
        &self,
        method: Method,
        url: &str,
        headers: Vec<(&'static str, String)>,
        body: Option<Vec<u8>>,
    ) -> Result<(StatusCode, Result<T, String>), CloudApiError> {
        let request = self.build_request(method, url, headers, body)?;
        let (status, response_bytes) = self.send_request(request).await?;
        let result = serde_json::from_slice(&response_bytes)
            .map_err(|_| String::from_utf8_lossy(&response_bytes).to_string());
        Ok((status, result))
    }

    async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        headers: Vec<(&'static str, String)>,
    ) -> Result<(StatusCode, Result<T, String>), CloudApiError> {
        self.send_json(Method::GET, url, headers, None).await
    }

    async fn post_json<T: serde::de::DeserializeOwned, B: serde::Serialize>(
        &self,
        url: &str,
        headers: Vec<(&'static str, String)>,
        body: &B,
    ) -> Result<(StatusCode, Result<T, String>), CloudApiError> {
        let body_bytes = serde_json::to_vec(body)
            .map_err(|error| CloudApiError::ParseError(error.to_string()))?;
        self.send_json(Method::POST, url, headers, Some(body_bytes))
            .await
    }

    async fn put_json<T: serde::de::DeserializeOwned, B: serde::Serialize>(
        &self,
        url: &str,
        headers: Vec<(&'static str, String)>,
        body: &B,
    ) -> Result<(StatusCode, Result<T, String>), CloudApiError> {
        let body_bytes = serde_json::to_vec(body)
            .map_err(|error| CloudApiError::ParseError(error.to_string()))?;
        self.send_json(Method::PUT, url, headers, Some(body_bytes))
            .await
    }

    async fn delete_json<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        headers: Vec<(&'static str, String)>,
    ) -> Result<(StatusCode, Result<T, String>), CloudApiError> {
        self.send_json(Method::DELETE, url, headers, None).await
    }

    async fn get_json_with_retry<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
    ) -> Result<(StatusCode, Result<T, String>), CloudApiError> {
        if self.is_token_expiring_soon() {
            self.ensure_token_valid().await?;
        }

        let headers = self.auth_headers()?;
        let (status, result) = self.get_json(url, headers).await?;
        if status == StatusCode::UNAUTHORIZED {
            self.refresh_current_session().await?;
            let retry_headers = self.auth_headers()?;
            let (retry_status, retry_result) = self.get_json(url, retry_headers).await?;
            if retry_status == StatusCode::UNAUTHORIZED {
                self.clear_auth();
                self.notify_session_expired();
                return Err(CloudApiError::NotAuthenticated);
            }
            return Ok((retry_status, retry_result));
        }

        Ok((status, result))
    }

    async fn post_json_with_retry<T: serde::de::DeserializeOwned, B: serde::Serialize>(
        &self,
        url: &str,
        body: &B,
    ) -> Result<(StatusCode, Result<T, String>), CloudApiError> {
        if self.is_token_expiring_soon() {
            self.ensure_token_valid().await?;
        }

        let headers = self.auth_headers()?;
        let (status, result) = self.post_json(url, headers, body).await?;
        if status == StatusCode::UNAUTHORIZED {
            self.refresh_current_session().await?;
            let retry_headers = self.auth_headers()?;
            let (retry_status, retry_result) = self.post_json(url, retry_headers, body).await?;
            if retry_status == StatusCode::UNAUTHORIZED {
                self.clear_auth();
                self.notify_session_expired();
                return Err(CloudApiError::NotAuthenticated);
            }
            return Ok((retry_status, retry_result));
        }

        Ok((status, result))
    }

    async fn put_json_with_retry<T: serde::de::DeserializeOwned, B: serde::Serialize>(
        &self,
        url: &str,
        body: &B,
    ) -> Result<(StatusCode, Result<T, String>), CloudApiError> {
        if self.is_token_expiring_soon() {
            self.ensure_token_valid().await?;
        }

        let headers = self.auth_headers()?;
        let (status, result) = self.put_json(url, headers, body).await?;
        if status == StatusCode::UNAUTHORIZED {
            self.refresh_current_session().await?;
            let retry_headers = self.auth_headers()?;
            let (retry_status, retry_result) = self.put_json(url, retry_headers, body).await?;
            if retry_status == StatusCode::UNAUTHORIZED {
                self.clear_auth();
                self.notify_session_expired();
                return Err(CloudApiError::NotAuthenticated);
            }
            return Ok((retry_status, retry_result));
        }

        Ok((status, result))
    }

    async fn delete_json_with_retry<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
    ) -> Result<(StatusCode, Result<T, String>), CloudApiError> {
        if self.is_token_expiring_soon() {
            self.ensure_token_valid().await?;
        }

        let headers = self.auth_headers()?;
        let (status, result) = self.delete_json(url, headers).await?;
        if status == StatusCode::UNAUTHORIZED {
            self.refresh_current_session().await?;
            let retry_headers = self.auth_headers()?;
            let (retry_status, retry_result) = self.delete_json(url, retry_headers).await?;
            if retry_status == StatusCode::UNAUTHORIZED {
                self.clear_auth();
                self.notify_session_expired();
                return Err(CloudApiError::NotAuthenticated);
            }
            return Ok((retry_status, retry_result));
        }

        Ok((status, result))
    }

    fn is_token_expiring_soon(&self) -> bool {
        if let Ok(state) = self.auth_state.read() {
            if state.expires_at == 0 {
                return false;
            }

            let now = chrono::Utc::now().timestamp();
            return state.expires_at <= now + 60;
        }

        false
    }

    async fn ensure_token_valid(&self) -> Result<(), CloudApiError> {
        if self.is_token_expiring_soon() {
            self.refresh_current_session().await?;
        }

        Ok(())
    }

    async fn refresh_current_session(&self) -> Result<AuthResponse, CloudApiError> {
        let _guard = self.refresh_lock.lock().await;
        let refresh_token = self
            .get_refresh_token()
            .ok_or(CloudApiError::NotAuthenticated)?;

        match self.refresh_with_token(&refresh_token).await {
            Ok(auth) => {
                self.notify_token_refreshed(&auth);
                Ok(auth)
            }
            Err(error) => {
                if error.is_auth_error() {
                    self.clear_auth();
                    self.notify_session_expired();
                }
                Err(error)
            }
        }
    }

    async fn refresh_with_token(&self, refresh_token: &str) -> Result<AuthResponse, CloudApiError> {
        let url = self.api_url("/api/v1/auth/refresh");
        let headers = self.common_headers();
        let body = RefreshRequest { refresh_token };
        let (status, result) = self
            .post_json::<ApiEnvelope<SyncServerSessionPayload>, _>(&url, headers, &body)
            .await?;

        if status.is_success() {
            let payload = result.map_err(CloudApiError::ParseError)?.data;
            let auth = self.map_auth_response(payload);
            self.set_auth_with_expiry(
                auth.access_token.clone(),
                auth.refresh_token.clone(),
                auth.user_id.clone(),
                auth.expires_at,
            );
            return Ok(auth);
        }

        Err(CloudApiError::AuthenticationFailed(
            Self::extract_error_message(result.err(), &t!("CloudSync.refresh_session_failed")),
        ))
    }

    fn map_auth_response(&self, payload: SyncServerSessionPayload) -> AuthResponse {
        let expires_at = parse_rfc3339_to_seconds(&payload.expires_at);
        let SyncServerSessionPayload {
            token,
            refresh_token,
            user,
            ..
        } = payload;

        let _ = (
            &user.role,
            &user.status,
            &user.updated_at,
            &user.last_login_at,
        );

        AuthResponse {
            user_id: user.id,
            email: user.email,
            access_token: token,
            refresh_token,
            expires_at,
        }
    }

    fn map_user_info(user: SyncServerPublicUser) -> UserInfo {
        let _ = (
            &user.role,
            &user.status,
            &user.updated_at,
            &user.last_login_at,
        );
        UserInfo {
            id: user.id,
            email: user.email,
            nickname: user.nickname.filter(|nickname| !nickname.trim().is_empty()),
            username: None,
            avatar_url: None,
            created_at: parse_rfc3339_to_seconds(&user.created_at),
        }
    }

    fn map_user_config(payload: SyncServerConfigPayload, user_id: String) -> CloudUserConfig {
        CloudUserConfig {
            user_id,
            key_verification: payload.key_verification,
            key_version: payload.key_version,
            updated_at: parse_rfc3339_to_millis(&payload.updated_at),
        }
    }

    fn map_sync_item(payload: SyncServerSyncItemPayload) -> CloudSyncData {
        let SyncServerSyncItemPayload {
            id,
            owner_id,
            data_type,
            name,
            encrypted_data,
            key_version,
            checksum,
            version,
            created_at: _created_at,
            updated_at,
            deleted_at,
        } = payload;

        CloudSyncData {
            id,
            owner_id,
            data_type,
            name,
            encrypted_data,
            key_version,
            checksum,
            version,
            updated_at: parse_rfc3339_to_millis(&updated_at),
            deleted_at: deleted_at.as_deref().map(parse_rfc3339_to_millis),
        }
    }

    fn unsupported(message: &str) -> CloudApiError {
        CloudApiError::ServerError(message.to_string())
    }

    fn extract_error_message(raw: Option<String>, default: &str) -> String {
        let Some(raw) = raw else {
            return default.to_string();
        };

        if let Ok(payload) = serde_json::from_str::<ApiErrorEnvelope>(&raw) {
            return payload.error.message;
        }

        if raw.trim().is_empty() {
            default.to_string()
        } else {
            raw
        }
    }
}

#[async_trait]
impl CloudApiClient for SyncServerClient {
    async fn sign_in_with_password(
        &self,
        email: &str,
        password: &str,
    ) -> Result<AuthResponse, CloudApiError> {
        let url = self.api_url("/api/v1/auth/login");
        let headers = self.common_headers();
        let body = PasswordAuthRequest { email, password };
        let (status, result) = self
            .post_json::<ApiEnvelope<SyncServerSessionPayload>, _>(&url, headers, &body)
            .await?;

        if status.is_success() {
            let payload = result.map_err(CloudApiError::ParseError)?.data;
            let auth = self.map_auth_response(payload);
            self.set_auth_with_expiry(
                auth.access_token.clone(),
                auth.refresh_token.clone(),
                auth.user_id.clone(),
                auth.expires_at,
            );
            info!("[sync_server] 密码登录成功: user_id={}", auth.user_id);
            return Ok(auth);
        }

        Err(CloudApiError::AuthenticationFailed(
            Self::extract_error_message(result.err(), &t!("CloudSync.login_failed")),
        ))
    }

    async fn sign_up(&self, email: &str, password: &str) -> Result<AuthResponse, CloudApiError> {
        let url = self.api_url("/api/v1/auth/register");
        let headers = self.common_headers();
        let body = PasswordAuthRequest { email, password };
        let (status, result) = self
            .post_json::<ApiEnvelope<SyncServerSessionPayload>, _>(&url, headers, &body)
            .await?;

        if status.is_success() {
            let payload = result.map_err(CloudApiError::ParseError)?.data;
            let auth = self.map_auth_response(payload);
            self.set_auth_with_expiry(
                auth.access_token.clone(),
                auth.refresh_token.clone(),
                auth.user_id.clone(),
                auth.expires_at,
            );
            info!("[sync_server] 注册并登录成功: user_id={}", auth.user_id);
            return Ok(auth);
        }

        Err(CloudApiError::AuthenticationFailed(
            Self::extract_error_message(result.err(), &t!("CloudSync.register_failed")),
        ))
    }

    async fn sign_out(&self) -> Result<(), CloudApiError> {
        let Some(_) = self.get_access_token() else {
            self.clear_auth();
            return Ok(());
        };

        let url = self.api_url("/api/v1/auth/logout");
        let result = self
            .post_json_with_retry::<ApiEnvelope<serde_json::Value>, _>(&url, &serde_json::json!({}))
            .await;

        self.clear_auth();
        result.map(|_| ())
    }

    async fn get_current_user(&self) -> Result<Option<UserInfo>, CloudApiError> {
        if self.get_access_token().is_none() {
            return Ok(None);
        }

        let url = self.api_url("/api/v1/auth/me");
        match self
            .get_json_with_retry::<ApiEnvelope<SyncServerPublicUser>>(&url)
            .await
        {
            Ok((status, result)) if status.is_success() => {
                let payload = result.map_err(CloudApiError::ParseError)?.data;
                Ok(Some(Self::map_user_info(payload)))
            }
            Ok((_status, result)) => Err(CloudApiError::ServerError(Self::extract_error_message(
                result.err(),
                &t!("CloudSync.get_current_user_failed"),
            ))),
            Err(CloudApiError::NotAuthenticated) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn refresh_token(&self, refresh_token: &str) -> Result<AuthResponse, CloudApiError> {
        let auth = self.refresh_with_token(refresh_token).await?;
        self.notify_token_refreshed(&auth);
        Ok(auth)
    }

    async fn get_user_config(&self) -> Result<Option<CloudUserConfig>, CloudApiError> {
        let url = self.api_url("/api/v1/sync/config");
        let (status, result) = self
            .get_json_with_retry::<ApiEnvelope<Option<SyncServerConfigPayload>>>(&url)
            .await?;

        if status.is_success() {
            let payload = result.map_err(CloudApiError::ParseError)?.data;
            let user_id = self.get_user_id().unwrap_or_default();
            return Ok(payload.map(|config| Self::map_user_config(config, user_id)));
        }

        Err(CloudApiError::ServerError(Self::extract_error_message(
            result.err(),
            &t!("CloudSync.get_user_config_failed"),
        )))
    }

    async fn save_user_config(&self, config: &CloudUserConfig) -> Result<(), CloudApiError> {
        let url = self.api_url("/api/v1/sync/config");
        let body = SaveConfigRequest {
            key_verification: &config.key_verification,
            key_version: config.key_version,
        };
        let (status, result) = self
            .put_json_with_retry::<ApiEnvelope<SyncServerConfigPayload>, _>(&url, &body)
            .await?;

        if status.is_success() {
            return Ok(());
        }

        Err(CloudApiError::ServerError(Self::extract_error_message(
            result.err(),
            &t!("CloudSync.save_user_config_failed"),
        )))
    }

    async fn list_models(&self) -> Result<Vec<String>, CloudApiError> {
        Ok(Vec::new())
    }

    async fn list_sync_data(
        &self,
        data_type: Option<&str>,
        since: Option<i64>,
    ) -> Result<Vec<CloudSyncData>, CloudApiError> {
        let base = self.api_url("/api/v1/sync/items");
        let mut params = vec!["limit=100".to_string()];
        if let Some(kind) = data_type {
            params.push(format!("dataType={}", urlencoding::encode(kind)));
        }
        if let Some(since) = since {
            params.push(format!("since={since}"));
        }
        let base = format!("{base}?{}", params.join("&"));
        let mut url = base.clone();
        let mut items = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut restarts = 0;
        loop {
            let (status, result) = self.get_json_with_retry::<SyncPage>(&url).await?;
            if status == StatusCode::CONFLICT && restarts < 2 {
                restarts += 1;
                items.clear();
                seen.clear();
                url = base.clone();
                continue;
            }
            if !status.is_success() {
                return Err(CloudApiError::ServerError(Self::extract_error_message(
                    result.err(),
                    &t!("CloudSync.list_sync_data_failed"),
                )));
            }
            let page = result.map_err(CloudApiError::ParseError)?;
            items.extend(page.data.into_iter().map(Self::map_sync_item));
            let Some(cursor) = page.next_cursor else {
                return Ok(items);
            };
            if seen.len() >= 1000 || !seen.insert(cursor.clone()) {
                return Err(CloudApiError::ParseError(
                    "sync cursor did not advance".into(),
                ));
            }
            url = format!("{base}&cursor={}", urlencoding::encode(&cursor));
        }
    }

    async fn create_sync_data(&self, data: &CloudSyncData) -> Result<CloudSyncData, CloudApiError> {
        let url = self.api_url("/api/v1/sync/items");
        let body = CreateSyncItemRequest {
            id: (!data.id.is_empty()).then_some(data.id.as_str()),
            data_type: &data.data_type,
            name: &data.name,
            encrypted_data: &data.encrypted_data,
            key_version: data.key_version,
            checksum: &data.checksum,
        };
        let (status, result) = self
            .post_json_with_retry::<ApiEnvelope<SyncServerSyncItemPayload>, _>(&url, &body)
            .await?;

        if status.is_success() || status == StatusCode::CREATED {
            let payload = result.map_err(CloudApiError::ParseError)?.data;
            return Ok(Self::map_sync_item(payload));
        }

        Err(CloudApiError::ServerError(Self::extract_error_message(
            result.err(),
            &t!("CloudSync.create_sync_data_failed"),
        )))
    }

    async fn update_sync_data(&self, data: &CloudSyncData) -> Result<CloudSyncData, CloudApiError> {
        let url = self.api_url(&format!("/api/v1/sync/items/{}", data.id));
        let body = UpdateSyncItemRequest {
            name: &data.name,
            encrypted_data: &data.encrypted_data,
            key_version: data.key_version,
            checksum: &data.checksum,
            version: data.version,
            deleted_at: data.deleted_at.map(format_millis_to_rfc3339),
        };
        let (status, result) = self
            .put_json_with_retry::<ApiEnvelope<SyncServerSyncItemPayload>, _>(&url, &body)
            .await?;

        if status.is_success() {
            let payload = result.map_err(CloudApiError::ParseError)?.data;
            return Ok(Self::map_sync_item(payload));
        }

        if status == StatusCode::CONFLICT {
            return Err(CloudApiError::Conflict(Self::extract_error_message(
                result.err(),
                &t!("CloudSync.sync_data_version_conflict"),
            )));
        }

        Err(CloudApiError::ServerError(Self::extract_error_message(
            result.err(),
            &t!("CloudSync.update_sync_data_failed"),
        )))
    }

    async fn delete_sync_data(&self, id: &str) -> Result<(), CloudApiError> {
        let url = self.api_url(&format!("/api/v1/sync/items/{}", id));
        let (status, result) = self
            .delete_json_with_retry::<ApiEnvelope<serde_json::Value>>(&url)
            .await?;

        if status.is_success() {
            return Ok(());
        }

        if status == StatusCode::CONFLICT {
            return Err(CloudApiError::Conflict(Self::extract_error_message(
                result.err(),
                &t!("CloudSync.delete_sync_data_failed"),
            )));
        }

        Err(CloudApiError::ServerError(Self::extract_error_message(
            result.err(),
            &t!("CloudSync.delete_sync_data_failed"),
        )))
    }

    async fn chat(&self, _request: &ChatRequest) -> Result<String, CloudApiError> {
        Err(Self::unsupported(&t!(
            "CloudSync.cloud_ai_chat_unsupported"
        )))
    }

    async fn chat_stream(&self, _request: &ChatRequest) -> Result<ChatStream, CloudApiError> {
        Err(Self::unsupported(&t!(
            "CloudSync.cloud_ai_chat_unsupported"
        )))
    }
}

fn parse_rfc3339_to_seconds(value: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|dt| dt.timestamp())
        .unwrap_or(0)
}

fn parse_rfc3339_to_millis(value: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0)
}

fn format_millis_to_rfc3339(value: i64) -> String {
    chrono::DateTime::from_timestamp_millis(value)
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_else(|| chrono::Utc::now().to_rfc3339())
}

#[cfg(test)]
mod tests {
    use super::SyncServerClient;

    #[test]
    fn normalize_base_url_trims_spaces_and_trailing_slashes() {
        assert_eq!(
            SyncServerClient::normalize_base_url(" https://example.com/api/ "),
            "https://example.com/api"
        );
    }

    #[test]
    fn is_valid_base_url_requires_http_or_https() {
        assert!(SyncServerClient::is_valid_base_url("http://127.0.0.1:8787"));
        assert!(SyncServerClient::is_valid_base_url(
            "https://example.com/api"
        ));
        assert!(!SyncServerClient::is_valid_base_url(""));
        assert!(!SyncServerClient::is_valid_base_url("127.0.0.1:8787"));
        assert!(!SyncServerClient::is_valid_base_url("ftp://example.com"));
    }

    #[test]
    fn validate_base_url_security_accepts_https_and_loopback_http() {
        use super::BaseUrlSecurity;
        assert_eq!(
            SyncServerClient::validate_base_url_security("https://example.com", false),
            BaseUrlSecurity::Ok
        );
        // 回环地址 HTTP 始终放行
        assert_eq!(
            SyncServerClient::validate_base_url_security("http://localhost:8787", false),
            BaseUrlSecurity::Ok
        );
        assert_eq!(
            SyncServerClient::validate_base_url_security("http://127.0.0.1:8787", true),
            BaseUrlSecurity::Ok
        );
        assert_eq!(
            SyncServerClient::validate_base_url_security("http://[::1]:8787", true),
            BaseUrlSecurity::Ok
        );
        // IPv4-mapped IPv6 回环（::ffff:127.0.0.1）按映射后的 IPv4 判定
        assert_eq!(
            SyncServerClient::validate_base_url_security("http://[::ffff:127.0.0.1]:8787", true),
            BaseUrlSecurity::Ok
        );
        // *.localhost 不再按回环放行：在未特判 RFC 6761 的解析环境下
        // 可能解析到远端主机（宽松模式降级为警告，严格模式拒绝）
        assert_eq!(
            SyncServerClient::validate_base_url_security("http://myapp.localhost", false),
            BaseUrlSecurity::InsecureHttpWarning
        );
        assert!(matches!(
            SyncServerClient::validate_base_url_security("http://myapp.localhost", true),
            BaseUrlSecurity::Rejected(_)
        ));
    }

    #[test]
    fn validate_base_url_security_warns_on_plain_http_without_strict() {
        use super::BaseUrlSecurity;
        assert_eq!(
            SyncServerClient::validate_base_url_security("http://sync.example.com", false),
            BaseUrlSecurity::InsecureHttpWarning
        );
        // 严格模式下同一地址被拒绝
        assert!(matches!(
            SyncServerClient::validate_base_url_security("http://sync.example.com", true),
            BaseUrlSecurity::Rejected(_)
        ));
    }

    #[test]
    fn validate_base_url_security_rejects_invalid_input() {
        use super::BaseUrlSecurity;
        assert!(matches!(
            SyncServerClient::validate_base_url_security("", false),
            BaseUrlSecurity::Rejected(_)
        ));
        assert!(matches!(
            SyncServerClient::validate_base_url_security("127.0.0.1:8787", false),
            BaseUrlSecurity::Rejected(_)
        ));
        assert!(matches!(
            SyncServerClient::validate_base_url_security("ftp://example.com", false),
            BaseUrlSecurity::Rejected(_)
        ));
    }
}

#[cfg(test)]
#[path = "sync_server_tests.rs"]
mod paging_tests;
