use std::path::PathBuf;

use gpui::{App, AppContext, Window};
use gpui_component::WindowExt;
use one_core::gpui_tokio::Tokio;
use rust_i18n::t;

use crate::setting_tab::AppSettings;
use one_core::config::UpdateConfig;

pub(crate) mod bounded;
mod custom_api;
mod dialog;
pub(crate) mod download;
pub(crate) mod extract;
mod github_release;
mod install;
mod network;
pub(crate) mod release_auth;
pub(crate) mod trust;
pub(crate) mod util;

use custom_api::{
    fetch_update_info, select_download_url, select_fallback_download_url, select_sha256,
};
use dialog::show_update_dialog;
use github_release::{fetch_github_release, fetch_github_sha256, github_release_to_dialog_info};
use install::{apply_update_helper, cleanup_stale_update_backups};
use network::check_network_connectivity;
use util::parse_version;

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const APPLY_UPDATE_FLAG: &str = "--apply-update";

/// 检测当前是否以 `cargo run` 方式运行（开发模式）。
/// 原理：若当前可执行文件位于 workspace 的 `target/` 目录下，则判定为开发模式。
fn is_dev_mode() -> bool {
    let Ok(exe_path) = std::env::current_exe() else {
        return false;
    };
    let Some(target_dir) = exe_path.parent().and_then(|p| {
        p.ancestors()
            .find(|path| path.file_name().and_then(|name| name.to_str()) == Some("target"))
    }) else {
        return false;
    };
    let Some(workspace_dir) = target_dir.parent() else {
        return false;
    };
    workspace_dir.join("Cargo.toml").is_file()
}

/// 当前使用的更新源。修改此常量即可切换更新渠道。
const ACTIVE_UPDATE_SOURCE: UpdateSource = UpdateSource::GitHub;

/// 更新源类型
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdateSource {
    /// 通过 GitHub Releases 检查更新
    GitHub,
    /// 通过自建 API 检查更新（需配置 OMNIHUB_UPDATE_URL）
    #[allow(dead_code)]
    CustomApi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdateCheckTrigger {
    Automatic,
    Manual,
}

enum UpdateCheckOutcome {
    ShowDialog(UpdateDialogInfo),
    NotifyNoUpdate,
    NotifyFailure(String),
    Silent,
}

#[derive(Clone, Debug)]
pub(crate) struct UpdateDialogInfo {
    current_version: String,
    latest_version: String,
    download_url: Option<String>,
    fallback_download_url: Option<String>,
    expected_sha256: Option<String>,
    signature_expires_at: Option<u64>,
    /// 发布页面 URL，方便用户手动下载
    release_page_url: Option<String>,
}

impl UpdateDialogInfo {
    pub(crate) fn download_urls(&self) -> Vec<String> {
        let mut urls = Vec::new();
        push_unique_url(&mut urls, self.download_url.clone());
        push_unique_url(&mut urls, self.fallback_download_url.clone());
        urls
    }
}

fn push_unique_url(urls: &mut Vec<String>, url: Option<String>) {
    let Some(url) = url.filter(|url| !url.trim().is_empty()) else {
        return;
    };
    if !urls.contains(&url) {
        urls.push(url);
    }
}

pub fn handle_update_command() -> bool {
    let mut args = std::env::args().skip(1);
    let Some(flag) = args.next() else {
        cleanup_stale_update_backups();
        return false;
    };

    if flag != APPLY_UPDATE_FLAG {
        cleanup_stale_update_backups();
        return false;
    }

    let Some(download_path) = args.next().map(PathBuf::from) else {
        tracing::error!("{}", t!("UpdateCheck.apply_update_flag_missing_path"));
        return true;
    };

    let target_path = args
        .next()
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| download_path.clone());

    if let Err(err) = apply_update_helper(&download_path, &target_path) {
        tracing::error!("{}", t!("UpdateInstall.update_failed", err = err));
    }

    true
}

pub fn schedule_update_check(window: &mut Window, cx: &mut App) {
    if is_dev_mode() {
        tracing::info!("开发模式，跳过自动更新检查");
        return;
    }

    if !should_run_update_check(
        UpdateCheckTrigger::Automatic,
        AppSettings::global(cx).auto_update,
    ) {
        return;
    }

    run_update_check(window, cx, UpdateCheckTrigger::Automatic);
}

pub fn check_for_updates_manually(window: &mut Window, cx: &mut App) {
    run_update_check(window, cx, UpdateCheckTrigger::Manual);
}

fn run_update_check(window: &mut Window, cx: &mut App, trigger: UpdateCheckTrigger) {
    let config = UpdateConfig::get();
    let http_client = cx.http_client();
    let current_version = CURRENT_VERSION.to_string();
    let update_task = Tokio::spawn(cx, async move {
        perform_update_check(config, http_client, current_version, trigger).await
    });

    window
        .spawn(cx, async move |cx| {
            let outcome = match update_task.await {
                Ok(outcome) => outcome,
                Err(err) => {
                    let message =
                        t!("UpdateCheck.task_join_failed", err = err.to_string()).to_string();
                    tracing::warn!("{}", message);
                    notify_failure_if_needed(trigger, message, cx);
                    return;
                }
            };

            match outcome {
                UpdateCheckOutcome::ShowDialog(info) => {
                    show_update_dialog_on_active_window(info, cx)
                }
                UpdateCheckOutcome::NotifyNoUpdate => notify_no_update_if_needed(trigger, cx),
                UpdateCheckOutcome::NotifyFailure(err) => {
                    notify_failure_if_needed(trigger, err, cx)
                }
                UpdateCheckOutcome::Silent => {}
            }
        })
        .detach();
}

async fn perform_update_check(
    config: UpdateConfig,
    http_client: std::sync::Arc<dyn gpui::http_client::HttpClient>,
    current_version: String,
    trigger: UpdateCheckTrigger,
) -> UpdateCheckOutcome {
    let source = ACTIVE_UPDATE_SOURCE;

    // 网络连通性检查：直接探测对应更新源，而非第三方地址
    let connectivity_url = match source {
        UpdateSource::GitHub => network::GITHUB_API_HOST,
        UpdateSource::CustomApi => config.update_url.as_str(),
    };
    if let Err(err) = check_network_connectivity(http_client.clone(), connectivity_url).await {
        tracing::warn!("{}: {}", t!("Update.network_check_failed"), err);
        return failure_outcome(trigger, err);
    }

    match source {
        UpdateSource::GitHub => {
            match fetch_github_dialog_info(http_client, &current_version).await {
                Ok(Some(info)) => UpdateCheckOutcome::ShowDialog(info),
                Ok(None) => no_update_outcome(trigger),
                Err(err) => {
                    tracing::warn!("{}", t!("UpdateCheck.github_check_failed", err = err));
                    failure_outcome(trigger, err)
                }
            }
        }
        UpdateSource::CustomApi => {
            match fetch_custom_dialog_info(&config, http_client, &current_version).await {
                Ok(Some(info)) => UpdateCheckOutcome::ShowDialog(info),
                Ok(None) => no_update_outcome(trigger),
                Err(err) => {
                    tracing::warn!("{}", t!("UpdateCheck.custom_check_failed", err = err));
                    failure_outcome(trigger, err)
                }
            }
        }
    }
}

fn should_run_update_check(trigger: UpdateCheckTrigger, auto_update_enabled: bool) -> bool {
    matches!(trigger, UpdateCheckTrigger::Manual) || auto_update_enabled
}

fn notify_no_update_if_needed(trigger: UpdateCheckTrigger, cx: &mut gpui::AsyncApp) {
    if trigger == UpdateCheckTrigger::Manual {
        push_notification_on_active_window(t!("Update.already_up_to_date").to_string(), cx);
    }
}

fn notify_failure_if_needed(trigger: UpdateCheckTrigger, err: String, cx: &mut gpui::AsyncApp) {
    if trigger == UpdateCheckTrigger::Manual {
        push_notification_on_active_window(format!("{}: {}", t!("Update.check_failed"), err), cx);
    }
}

fn no_update_outcome(trigger: UpdateCheckTrigger) -> UpdateCheckOutcome {
    if trigger == UpdateCheckTrigger::Manual {
        UpdateCheckOutcome::NotifyNoUpdate
    } else {
        UpdateCheckOutcome::Silent
    }
}

fn failure_outcome(trigger: UpdateCheckTrigger, err: String) -> UpdateCheckOutcome {
    if trigger == UpdateCheckTrigger::Manual {
        UpdateCheckOutcome::NotifyFailure(err)
    } else {
        UpdateCheckOutcome::Silent
    }
}

async fn fetch_github_dialog_info(
    http_client: std::sync::Arc<dyn gpui::http_client::HttpClient>,
    current_version: &str,
) -> Result<Option<UpdateDialogInfo>, String> {
    let release = fetch_github_release(http_client.clone()).await?;
    let latest_version = parse_version(&release.tag_name).ok_or_else(|| {
        t!(
            "UpdateCheck.version_unparseable",
            version = release.tag_name.clone()
        )
        .to_string()
    })?;
    let current_semver = parse_version(current_version).ok_or_else(|| {
        t!(
            "UpdateCheck.current_version_unparseable",
            version = current_version
        )
        .to_string()
    })?;

    if latest_version <= current_semver {
        return Ok(None);
    }

    let mut info = github_release_to_dialog_info(&release, current_version)
        .map_err(|err| t!("UpdateGithub.convert_failed", err = err).to_string())?;
    // GitHub 渠道必须提供当前平台 SHA256；缺失时禁止安装，避免下载源被替换后无校验落地。
    let sha256 = fetch_github_sha256(http_client.clone(), &release)
        .await
        .ok_or_else(|| t!("UpdateGithub.sha256sums_unavailable").to_string())?;
    info.signature_expires_at = release_auth::authorize_release(
        http_client,
        info.download_url.as_deref().ok_or("missing release URL")?,
        "omnihub",
        &info.latest_version,
        current_version,
        &sha256,
    )
    .await?;
    info.expected_sha256 = Some(sha256);
    Ok(Some(info))
}

async fn fetch_custom_dialog_info(
    config: &UpdateConfig,
    http_client: std::sync::Arc<dyn gpui::http_client::HttpClient>,
    current_version: &str,
) -> Result<Option<UpdateDialogInfo>, String> {
    if !config.is_valid() {
        return Err(t!("UpdateCheck.custom_api_url_missing").to_string());
    }

    let response = fetch_update_info(http_client.clone(), &config.update_url).await?;
    let latest_version = parse_version(&response.version).ok_or_else(|| {
        t!(
            "UpdateCheck.version_unparseable",
            version = response.version.clone()
        )
        .to_string()
    })?;
    let current_semver = parse_version(current_version).ok_or_else(|| {
        t!(
            "UpdateCheck.current_version_unparseable",
            version = current_version
        )
        .to_string()
    })?;

    if latest_version <= current_semver {
        return Ok(None);
    }

    let sha256 = select_sha256(&response)
        .ok_or_else(|| t!("UpdateGithub.sha256sums_unavailable").to_string())?;

    let download_url = select_download_url(&response, config.download_url.clone());
    let signature_expires_at = release_auth::authorize_release(
        http_client,
        download_url.as_deref().ok_or("missing release URL")?,
        "omnihub",
        &response.version,
        current_version,
        &sha256,
    )
    .await?;
    Ok(Some(UpdateDialogInfo {
        current_version: current_version.to_string(),
        latest_version: response.version.clone(),
        download_url,
        fallback_download_url: select_fallback_download_url(&response),
        expected_sha256: Some(sha256),
        signature_expires_at,
        release_page_url: None,
    }))
}

fn show_update_dialog_on_active_window(info: UpdateDialogInfo, cx: &mut gpui::AsyncApp) {
    let _ = cx.update(|cx| {
        if let Some(window_id) = cx.active_window() {
            let _ = cx.update_window(window_id, |_, window, cx| {
                show_update_dialog(info.clone(), window, cx);
            });
        }
    });
}

fn push_notification_on_active_window(message: String, cx: &mut gpui::AsyncApp) {
    let _ = cx.update(|cx| {
        if let Some(window_id) = cx.active_window() {
            let _ = cx.update_window(window_id, |_, window, cx| {
                window.push_notification(message.clone(), cx);
            });
        }
    });
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use anyhow::{Result, anyhow};
    use futures::FutureExt;
    use gpui::http_client::{self, AsyncBody, HttpClient, Url, http};

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) struct CapturedRequest {
        pub method: http::Method,
        pub uri: String,
        pub user_agent: Option<String>,
    }

    pub(crate) struct FakeHttpClient {
        responses: Mutex<VecDeque<Result<http_client::Response<AsyncBody>>>>,
        requests: Mutex<Vec<CapturedRequest>>,
    }

    impl FakeHttpClient {
        pub(crate) fn new(responses: Vec<Result<http_client::Response<AsyncBody>>>) -> Self {
            Self {
                responses: Mutex::new(VecDeque::from(responses)),
                requests: Mutex::new(Vec::new()),
            }
        }

        pub(crate) fn take_requests(&self) -> Vec<CapturedRequest> {
            self.requests.lock().expect("requests 锁失败").clone()
        }

        pub(crate) fn response(
            status: u16,
            body: &str,
        ) -> Result<http_client::Response<AsyncBody>> {
            http::Response::builder()
                .status(status)
                .body(AsyncBody::from(body.as_bytes().to_vec()))
                .map_err(|err| anyhow!("构建响应失败: {}", err))
        }
    }

    impl HttpClient for FakeHttpClient {
        fn proxy(&self) -> Option<&Url> {
            None
        }

        fn user_agent(&self) -> Option<&http::HeaderValue> {
            None
        }

        fn send(
            &self,
            req: http::Request<AsyncBody>,
        ) -> futures::future::BoxFuture<'static, Result<http_client::Response<AsyncBody>>> {
            let captured = CapturedRequest {
                method: req.method().clone(),
                uri: req.uri().to_string(),
                user_agent: req
                    .headers()
                    .get(http::header::USER_AGENT)
                    .and_then(|value| value.to_str().ok())
                    .map(ToOwned::to_owned),
            };
            self.requests
                .lock()
                .expect("requests 锁失败")
                .push(captured);

            let result = self
                .responses
                .lock()
                .expect("responses 锁失败")
                .pop_front()
                .unwrap_or_else(|| Err(anyhow!("缺少 fake response")));

            async move { result }.boxed()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{UpdateCheckTrigger, fetch_github_dialog_info, should_run_update_check};
    use std::sync::Arc;

    use crate::update::github_release::expected_archive_name_for;
    use crate::update::test_support::FakeHttpClient;

    #[tokio::test]
    async fn github_dialog_requires_sha256() {
        let archive = expected_archive_name_for(std::env::consts::OS, std::env::consts::ARCH);
        let release_json = format!(
            r#"{{"tag_name":"v1.2.3","assets":[{{"name":"{archive}","browser_download_url":"https://example.test/update"}}]}}"#
        );
        let client = Arc::new(FakeHttpClient::new(vec![
            FakeHttpClient::response(200, &release_json),
            FakeHttpClient::response(404, ""),
        ]));
        let error = fetch_github_dialog_info(client, "0.1.0")
            .await
            .expect_err("缺少 sha256sums 时必须阻止更新");
        assert!(
            error.contains("sha256sums") || error.contains("SHA256"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn manual_check_bypasses_auto_update_switch() {
        assert!(should_run_update_check(UpdateCheckTrigger::Manual, false));
    }

    #[test]
    fn automatic_check_still_respects_auto_update_switch() {
        assert!(!should_run_update_check(
            UpdateCheckTrigger::Automatic,
            false
        ));
        assert!(should_run_update_check(UpdateCheckTrigger::Automatic, true));
    }
}
