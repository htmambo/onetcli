use super::*;

impl HomePage {
    pub(super) fn set_sync_feedback(
        &mut self,
        level: SyncFeedbackLevel,
        message: impl Into<String>,
    ) {
        self.sync_feedback = Some(SyncFeedback {
            level,
            message: message.into(),
        });
    }

    pub(super) fn summarize_sync_result(result: &one_core::cloud_sync::SyncResult) -> SyncFeedback {
        let mut summary_parts = Vec::new();
        if result.uploaded > 0 {
            summary_parts
                .push(t!("HomeSync.summary_uploaded", count = result.uploaded).to_string());
        }
        if result.downloaded > 0 {
            summary_parts
                .push(t!("HomeSync.summary_downloaded", count = result.downloaded).to_string());
        }
        if result.deleted > 0 {
            summary_parts.push(t!("HomeSync.summary_deleted", count = result.deleted).to_string());
        }

        let summary = if summary_parts.is_empty() {
            t!("Home.sync_completed_no_changes").to_string()
        } else {
            t!(
                "Home.sync_completed_summary",
                summary = summary_parts.join("，")
            )
            .to_string()
        };

        let mut issues = Vec::new();
        if !result.conflicts.is_empty() {
            issues
                .push(t!("Home.sync_issues_conflicts", count = result.conflicts.len()).to_string());
        }
        if !result.errors.is_empty() {
            issues.push(
                t!(
                    "Home.sync_issues_errors",
                    count = result.errors.len(),
                    error = result.errors[0].as_str()
                )
                .to_string(),
            );
        }

        if issues.is_empty() {
            let level = if summary_parts.is_empty() {
                SyncFeedbackLevel::Info
            } else {
                SyncFeedbackLevel::Success
            };
            SyncFeedback {
                level,
                message: summary,
            }
        } else {
            SyncFeedback {
                level: SyncFeedbackLevel::Warning,
                message: t!(
                    "Home.sync_completed_with_issues",
                    summary = summary,
                    issues = issues.join("；")
                )
                .to_string(),
            }
        }
    }

    pub(super) fn build_conflict_resolution_feedback(
        result: &one_core::cloud_sync::SyncResult,
    ) -> SyncFeedback {
        if result.errors.is_empty() {
            SyncFeedback {
                level: SyncFeedbackLevel::Success,
                message: t!("Home.sync_conflicts_resolved").to_string(),
            }
        } else {
            SyncFeedback {
                level: SyncFeedbackLevel::Warning,
                message: t!(
                    "Home.sync_conflicts_resolved_with_issues",
                    count = result.errors.len(),
                    error = result.errors[0].as_str()
                )
                .to_string(),
            }
        }
    }

    pub(super) fn push_sync_notification(feedback: &SyncFeedback, cx: &mut Context<Self>) {
        let notification = match feedback.level {
            SyncFeedbackLevel::Info => {
                gpui_component::notification::Notification::info(feedback.message.clone())
            }
            SyncFeedbackLevel::Success => {
                gpui_component::notification::Notification::success(feedback.message.clone())
            }
            SyncFeedbackLevel::Warning => {
                // 同步警告通常伴随潜在问题，除了通知外还在日志中显式输出以引起注意
                // tracing::warn!(target: "sync", "{}", feedback.message);
                gpui_component::notification::Notification::warning(feedback.message.clone())
            }
            SyncFeedbackLevel::Error => {
                // 同步错误通常伴随严重问题，除了通知外还在日志中显式输出以引起注意
                // tracing::error!(target: "sync", "{}", feedback.message);
                gpui_component::notification::Notification::error(feedback.message.clone())
            }
        }
        .title(t!("Home.sync"))
        .id::<SyncResultNotification>();

        if let Some(window_id) = cx.active_window() {
            let _ = cx.update_window(window_id, move |_, window, cx| {
                window.push_notification(notification, cx);
            });
        }
    }
}
