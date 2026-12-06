//! 用户认证模块
//!
//! 提供云端认证集成，包括登录、登出、会话持久化等功能。

use std::sync::Arc;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::App;
use gpui::http_client::HttpClient;

/// 全局静态会话过期标志
///
/// 用于在客户端回调中（无法访问 GPUI 全局状态时）通知 UI 层会话已过期。
/// UI 层定期检查此标志，若为 true 则弹出登录对话框。
static SESSION_EXPIRED: AtomicBool = AtomicBool::new(false);
use one_core::cloud_sync::{
    AuthResponse, CloudApiClient, CloudApiError, SessionExpiredCallback, UserInfo,
    sync_server::{SyncServerClient, SyncServerConfig as SyncServerClientConfig},
};
use rust_i18n::t;
use tracing::{info, warn};

use crate::setting_tab::AppSettings;

// ============================================================================
// 全局认证服务
// ============================================================================

/// 全局认证服务包装器
#[derive(Clone)]
pub struct GlobalAuthService(pub Arc<AuthService>);

impl gpui::Global for GlobalAuthService {}

/// 初始化全局认证服务
pub fn init(cx: &mut App, settings: &AppSettings) {
    let http = cx.http_client();
    let service = Arc::new(AuthService::new_with_http(http, settings, cx));
    cx.set_global(GlobalAuthService(service));
}

/// 获取全局认证服务
pub fn get_auth_service(cx: &App) -> Arc<AuthService> {
    cx.global::<GlobalAuthService>().0.clone()
}

/// 检查会话是否已过期（并重置标志）
///
/// UI 层在 render 或定时器中调用此方法检测会话过期。
/// 返回 true 表示会话已过期，需要弹出登录对话框。
pub fn check_and_reset_session_expired() -> bool {
    let expired = SESSION_EXPIRED.swap(false, Ordering::SeqCst);
    if expired {
        warn!("{}", t!("AuthSession.session_expired_flag_detected"));
    }
    expired
}

// ============================================================================
// 认证服务
// ============================================================================

/// 认证服务，管理云端客户端和用户状态
pub struct AuthService {
    cloud_client: RwLock<Arc<SyncServerClient>>,
}

impl AuthService {
    fn configure_client(cloud_client: &Arc<SyncServerClient>) {
        // 设置会话过期回调：刷新 token 失败时通过静态标志通知 UI
        let callback: SessionExpiredCallback = Arc::new(|| {
            warn!("{}", t!("AuthSession.session_expired_callback_fired"));
            SESSION_EXPIRED.store(true, Ordering::SeqCst);
        });
        cloud_client.set_session_expired_callback(callback);

        // 设置 token 刷新回调：确保自动刷新后的最新 refresh token 能落盘持久化
        cloud_client.set_token_refreshed_callback(Arc::new(|auth_resp| {
            save_auth_data(
                &auth_resp.access_token,
                &auth_resp.refresh_token,
                &auth_resp.user_id,
                auth_resp.expires_at,
            );
            info!(
                "{}",
                t!(
                    "AuthSession.refresh_token_persisted",
                    user_id = auth_resp.user_id,
                    expires_at = auth_resp.expires_at
                )
            );
        }));
    }

    fn current_client(&self) -> Arc<SyncServerClient> {
        self.cloud_client
            .read()
            .expect("AuthService client lock poisoned")
            .clone()
    }

    /// 获取云端 API 客户端
    ///
    /// 用于访问云端数据同步功能。
    pub fn cloud_client(&self) -> Arc<dyn CloudApiClient> {
        self.current_client()
    }

    /// 使用配置和 HttpClient 创建认证服务
    fn new_with_http(http: Arc<dyn HttpClient>, settings: &AppSettings, _cx: &App) -> Self {
        let sync_server_base_url = SyncServerClient::normalize_base_url(&settings.sync_server_url);
        if SyncServerClient::is_valid_base_url(&sync_server_base_url) {
            info!(
                "{}",
                t!(
                    "AuthSession.using_sync_server_backend",
                    url = sync_server_base_url
                )
            );
        } else {
            warn!("{}", t!("AuthSession.sync_server_url_invalid"));
        }
        let cloud_client = Arc::new(SyncServerClient::new(
            SyncServerClientConfig {
                base_url: sync_server_base_url,
            },
            http,
        ));
        Self::configure_client(&cloud_client);

        Self {
            cloud_client: RwLock::new(cloud_client),
        }
    }

    pub fn replace_http_client(&self, http: Arc<dyn HttpClient>, settings: &AppSettings) {
        let sync_server_base_url = SyncServerClient::normalize_base_url(&settings.sync_server_url);
        let next_client = Arc::new(SyncServerClient::new(
            SyncServerClientConfig {
                base_url: sync_server_base_url,
            },
            http,
        ));
        Self::configure_client(&next_client);

        if let Some((access_token, refresh_token, user_id, expires_at)) = load_auth_data() {
            next_client.set_auth_with_expiry(access_token, refresh_token, user_id, expires_at);
        }

        if let Ok(mut guard) = self.cloud_client.write() {
            *guard = next_client;
        }
    }

    /// 检查是否已配置有效的 sync_server 地址。
    pub fn has_valid_sync_server_url(&self) -> bool {
        self.current_client().has_valid_base_url()
    }

    /// 返回“必须先配置同步地址”的提示文案。
    pub fn sync_server_url_required_message(&self) -> String {
        t!("Auth.sync_server_url_required").to_string()
    }

    /// 确保当前已配置有效的 sync_server 地址。
    pub fn ensure_sync_server_url_configured(&self) -> Result<(), String> {
        if self.has_valid_sync_server_url() {
            Ok(())
        } else {
            Err(self.sync_server_url_required_message())
        }
    }

    /// 更新 sync_server 地址，返回值表示是否发生变化。
    pub fn update_sync_server_url(&self, value: &str) -> bool {
        let normalized = SyncServerClient::normalize_base_url(value);
        let changed = self.current_client().set_base_url(&normalized);
        if !changed {
            return false;
        }

        self.current_client().clear_auth();
        clear_auth_data();

        if !SyncServerClient::is_valid_base_url(&normalized) {
            //     info!("sync_server 地址已更新: {}", normalized);
            // } else {
            warn!(
                "{}",
                t!(
                    "AuthSession.sync_server_url_updated_invalid",
                    value = normalized
                )
            );
        }

        true
    }

    /// 尝试恢复会话
    pub async fn try_restore_session(&self) -> Option<UserInfo> {
        if let Err(message) = self.ensure_sync_server_url_configured() {
            warn!(
                "{}",
                t!("AuthSession.skip_restore_session", message = message)
            );
            return None;
        }

        info!("{}", t!("AuthSession.restore_session_started"));
        let auth_data = load_auth_data();
        let Some((access_token, refresh_token, user_id, expires_at)) = auth_data else {
            warn!("{}", t!("AuthSession.restore_session_no_local_data"));
            return None;
        };
        info!(
            "{}",
            t!(
                "AuthSession.local_auth_data_loaded",
                user_id = user_id,
                expires_at = expires_at
            )
        );

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        let needs_refresh = expires_at <= now + 60;
        info!(
            "{}",
            t!(
                "AuthSession.token_expiry_check",
                now = now,
                expires_at = expires_at,
                diff = expires_at - now,
                needs_refresh = needs_refresh
            )
        );

        let cloud_client = self.current_client();

        if needs_refresh {
            info!(
                "{}",
                t!(
                    "AuthSession.token_needs_refresh",
                    now = now,
                    expires_at = expires_at
                )
            );
            const MAX_RETRIES: u32 = 3;
            let mut last_error = None;
            for attempt in 1..=MAX_RETRIES {
                match cloud_client.refresh_token(&refresh_token).await {
                    Ok(auth_resp) => {
                        save_auth_data(
                            &auth_resp.access_token,
                            &auth_resp.refresh_token,
                            &auth_resp.user_id,
                            auth_resp.expires_at,
                        );
                        info!(
                            "{}",
                            t!(
                                "AuthSession.token_refresh_succeeded",
                                user_id = auth_resp.user_id,
                                expires_at = auth_resp.expires_at
                            )
                        );
                        last_error = None;
                        break;
                    }
                    Err(error) => {
                        if error.is_auth_error() {
                            warn!(
                                "{}",
                                t!("AuthSession.token_refresh_auth_failed", error = error)
                            );
                            cloud_client.clear_auth();
                            clear_auth_data();
                            return None;
                        }

                        warn!(
                            "{}",
                            t!(
                                "AuthSession.token_refresh_failed_retry",
                                current = attempt,
                                max = MAX_RETRIES,
                                error = error
                            )
                        );
                        last_error = Some(error);
                        if attempt < MAX_RETRIES {
                            smol::Timer::after(std::time::Duration::from_secs(attempt as u64))
                                .await;
                        }
                    }
                }
            }

            if let Some(error) = last_error {
                warn!(
                    "{}",
                    t!("AuthSession.token_refresh_retries_exhausted", error = error)
                );
                return None;
            }
        } else {
            cloud_client.set_auth_with_expiry(
                access_token,
                refresh_token.clone(),
                user_id,
                expires_at,
            );
            info!(
                "{}",
                t!(
                    "AuthSession.token_valid_remaining",
                    remaining = expires_at - now
                )
            );
        }

        match cloud_client.get_current_user().await {
            Ok(Some(user)) => {
                info!(
                    "{}",
                    t!(
                        "AuthSession.restore_session_succeeded",
                        user_id = user.id,
                        email = user.email
                    )
                );
                Some(user)
            }
            Ok(None) => {
                warn!("{}", t!("AuthSession.restore_session_user_info_empty"));
                cloud_client.clear_auth();
                clear_auth_data();
                None
            }
            Err(error) => {
                if error.is_auth_error() {
                    warn!(
                        "{}",
                        t!("AuthSession.restore_session_auth_error", error = error)
                    );
                    cloud_client.clear_auth();
                    clear_auth_data();
                } else {
                    warn!(
                        "{}",
                        t!("AuthSession.restore_session_user_info_error", error = error)
                    );
                }
                None
            }
        }
    }

    /// 登出
    pub async fn sign_out(&self) {
        info!("{}", t!("AuthSession.user_signed_out"));
        let _ = self.cloud_client().sign_out().await;
        self.current_client().clear_auth();
        clear_auth_data();
    }

    async fn finish_auth(&self, auth_resp: AuthResponse) -> Result<UserInfo, String> {
        save_auth_data(
            &auth_resp.access_token,
            &auth_resp.refresh_token,
            &auth_resp.user_id,
            auth_resp.expires_at,
        );

        match self.cloud_client().get_current_user().await {
            Ok(Some(user)) => Ok(user),
            Ok(None) => {
                let email = auth_resp.email;
                Ok(UserInfo {
                    id: auth_resp.user_id,
                    email: email.clone(),
                    nickname: Some(email),
                    username: None,
                    avatar_url: None,
                    created_at: 0,
                })
            }
            Err(error) => Err(error.to_string()),
        }
    }

    /// 使用邮箱密码登录
    pub async fn login_with_password(
        &self,
        email: &str,
        password: &str,
    ) -> Result<UserInfo, String> {
        self.ensure_sync_server_url_configured()?;
        let auth_resp = self
            .cloud_client()
            .sign_in_with_password(email, password)
            .await
            .map_err(|error| error.to_string())?;
        self.finish_auth(auth_resp).await
    }

    /// 使用邮箱密码注册
    pub async fn sign_up_with_password(
        &self,
        email: &str,
        password: &str,
    ) -> Result<UserInfo, String> {
        self.ensure_sync_server_url_configured()?;
        let auth_resp = self
            .cloud_client()
            .sign_up(email, password)
            .await
            .map_err(|error| match error {
                CloudApiError::EmailConfirmationRequired(email) => {
                    t!("Auth.email_confirmation_required", email = email).to_string()
                }
                other => other.to_string(),
            })?;
        self.finish_auth(auth_resp).await
    }
}

// ============================================================================
// 认证持久化
// ============================================================================

/// 获取认证数据存储路径
fn get_auth_file_path() -> Option<std::path::PathBuf> {
    dirs::data_dir().map(|p| p.join("omnihub").join("auth.json"))
}

/// 保存认证数据到本地
pub fn save_auth_data(access_token: &str, refresh_token: &str, user_id: &str, expires_at: i64) {
    if let Some(path) = get_auth_file_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        let data = serde_json::json!({
            "access_token": access_token,
            "refresh_token": refresh_token,
            "user_id": user_id,
            "expires_at": expires_at,
        });

        if let Ok(json) = serde_json::to_string(&data) {
            match crate::secure_file::write_private_file(&path, json.as_bytes()) {
                Ok(()) => info!(
                    "{}",
                    t!(
                        "AuthSession.auth_data_saved",
                        user_id = user_id,
                        expires_at = expires_at,
                        path = path.display()
                    )
                ),
                Err(error) => warn!("{}", t!("AuthSession.auth_data_save_failed", error = error)),
            }
        }
    } else {
        warn!("{}", t!("AuthSession.auth_data_path_missing"));
    }
}

/// 从本地加载认证数据
pub fn load_auth_data() -> Option<(String, String, String, i64)> {
    let path = get_auth_file_path()?;
    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                warn!(
                    "{}",
                    t!(
                        "AuthSession.auth_data_read_failed",
                        error = error,
                        path = path.display()
                    )
                );
            }
            return None;
        }
    };
    let data: serde_json::Value = serde_json::from_str(&content).ok()?;

    let access_token = data.get("access_token")?.as_str()?.to_string();
    let refresh_token = data.get("refresh_token")?.as_str()?.to_string();
    let user_id = data.get("user_id")?.as_str()?.to_string();
    let expires_at = data.get("expires_at").and_then(|v| v.as_i64()).unwrap_or(0);

    info!(
        "{}",
        t!(
            "AuthSession.local_auth_data_loaded_detail",
            user_id = user_id,
            expires_at = expires_at,
            token_len = access_token.len(),
            refresh_token_len = refresh_token.len()
        )
    );

    Some((access_token, refresh_token, user_id, expires_at))
}

/// 清除本地认证数据
pub fn clear_auth_data() {
    if let Some(path) = get_auth_file_path() {
        match std::fs::remove_file(&path) {
            Ok(()) => info!(
                "{}",
                t!("AuthSession.local_auth_data_cleared", path = path.display())
            ),
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    warn!(
                        "{}",
                        t!("AuthSession.local_auth_data_clear_failed", error = error)
                    );
                }
            }
        }
    }
}

// ============================================================================
// 登录/注册对话框
// ============================================================================

/// 密码认证动作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordAuthAction {
    Login,
    SignUp,
}
