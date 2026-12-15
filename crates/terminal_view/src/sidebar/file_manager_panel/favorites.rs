use super::*;

impl FileManagerPanel {
    pub(super) fn is_current_path_favorite(&self) -> bool {
        let Some(path) = normalize_sftp_favorite_path(&self.current_path) else {
            return false;
        };
        self.favorite_paths.iter().any(|existing| existing == &path)
    }

    pub(super) fn toggle_current_favorite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = normalize_sftp_favorite_path(&self.current_path) else {
            return;
        };
        let Some(repo) = Self::favorite_path_repository(cx) else {
            window.push_notification(
                Notification::error(
                    t!(
                        "FileManager.favorite_save_failed",
                        error = "SftpFavoritePathRepository not found"
                    )
                    .to_string(),
                ),
                cx,
            );
            return;
        };

        let is_favorite = self.is_current_path_favorite();
        let result = if is_favorite {
            repo.remove_path(&self.favorite_connection_key, &path)
        } else {
            repo.add_path(
                self.favorite_connection_id,
                &self.favorite_connection_key,
                &path,
            )
        };

        match result {
            Ok(false) => return,
            Ok(true) => {}
            Err(error) => {
                window.push_notification(
                    Notification::error(
                        t!("FileManager.favorite_save_failed", error = error).to_string(),
                    ),
                    cx,
                );
                return;
            }
        }

        self.refresh_favorite_paths(cx);
        let message = if is_favorite {
            t!("FileManager.favorite_removed").to_string()
        } else {
            t!("FileManager.favorite_added").to_string()
        };
        window.push_notification(Notification::success(message), cx);
        cx.notify();
    }

    pub(super) fn add_favorite_path(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = normalize_sftp_favorite_path(path) else {
            return;
        };
        let Some(repo) = Self::favorite_path_repository(cx) else {
            window.push_notification(
                Notification::error(
                    t!(
                        "FileManager.favorite_save_failed",
                        error = "SftpFavoritePathRepository not found"
                    )
                    .to_string(),
                ),
                cx,
            );
            return;
        };

        match repo.add_path(
            self.favorite_connection_id,
            &self.favorite_connection_key,
            &path,
        ) {
            Ok(false) => return,
            Ok(true) => {
                self.refresh_favorite_paths(cx);
                window.push_notification(
                    Notification::success(t!("FileManager.favorite_added").to_string()),
                    cx,
                );
                cx.notify();
            }
            Err(error) => {
                window.push_notification(
                    Notification::error(
                        t!("FileManager.favorite_save_failed", error = error).to_string(),
                    ),
                    cx,
                );
            }
        }
    }

    pub(super) fn refresh_favorite_paths(&mut self, cx: &mut Context<Self>) {
        self.favorite_paths = Self::load_favorite_paths(&self.favorite_connection_key, cx);
    }

    pub(super) fn load_favorite_paths(connection_key: &str, cx: &mut Context<Self>) -> Vec<String> {
        let Some(repo) = Self::favorite_path_repository(cx) else {
            tracing::error!("SftpFavoritePathRepository not found");
            return Vec::new();
        };

        match repo.list_paths(connection_key) {
            Ok(paths) => paths,
            Err(error) => {
                tracing::error!("Failed to load SFTP favorite paths: {}", error);
                Vec::new()
            }
        }
    }

    pub(super) fn favorite_path_repository(
        cx: &mut Context<Self>,
    ) -> Option<Arc<SftpFavoritePathRepository>> {
        let storage = cx.global::<GlobalStorageState>().storage.clone();
        storage.get::<SftpFavoritePathRepository>()
    }

    pub(super) fn remove_favorite_path(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = Self::favorite_path_repository(cx) else {
            window.push_notification(
                Notification::error(
                    t!(
                        "FileManager.favorite_save_failed",
                        error = "SftpFavoritePathRepository not found"
                    )
                    .to_string(),
                ),
                cx,
            );
            return;
        };

        match repo.remove_path(&self.favorite_connection_key, path) {
            Ok(false) => return,
            Ok(true) => {
                self.refresh_favorite_paths(cx);
                if self.favorite_editing_path.as_deref() == Some(path) {
                    self.favorite_editing_path = None;
                }
                window.push_notification(
                    Notification::success(t!("FileManager.favorite_removed").to_string()),
                    cx,
                );
                cx.notify();
            }
            Err(error) => {
                window.push_notification(
                    Notification::error(
                        t!("FileManager.favorite_save_failed", error = error).to_string(),
                    ),
                    cx,
                );
            }
        }
    }

    pub(super) fn start_favorite_path_editing(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.favorite_editing_path = Some(path.clone());
        self.favorite_edit_input.update(cx, |state, cx| {
            state.set_value(&path, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn cancel_favorite_path_editing(&mut self, cx: &mut Context<Self>) {
        if self.favorite_editing_path.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn save_editing_favorite_path(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(old_path) = self.favorite_editing_path.clone() else {
            return;
        };
        let new_path = self.favorite_edit_input.read(cx).text().to_string();
        let Some(repo) = Self::favorite_path_repository(cx) else {
            window.push_notification(
                Notification::error(
                    t!(
                        "FileManager.favorite_save_failed",
                        error = "SftpFavoritePathRepository not found"
                    )
                    .to_string(),
                ),
                cx,
            );
            return;
        };

        match repo.update_path(&self.favorite_connection_key, &old_path, &new_path) {
            Ok(false) => return,
            Ok(true) => {
                self.favorite_editing_path = None;
                self.refresh_favorite_paths(cx);
                window.push_notification(
                    Notification::success(t!("FileManager.favorite_updated").to_string()),
                    cx,
                );
                cx.notify();
            }
            Err(error) => {
                window.push_notification(
                    Notification::error(
                        t!("FileManager.favorite_save_failed", error = error).to_string(),
                    ),
                    cx,
                );
            }
        }
    }
}
