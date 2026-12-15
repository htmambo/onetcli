use super::*;

impl SftpView {
    pub(super) fn on_local_item_double_click(
        &mut self,
        name: String,
        is_dir: bool,
        cx: &mut Context<Self>,
    ) {
        if name == ".." {
            self.go_up_local(cx);
        } else if is_dir {
            self.local_current_path.push(&name);
            self.push_local_history(self.local_current_path.clone());
            self.refresh_local_dir(cx);
        }
        cx.notify();
    }

    pub(super) fn on_remote_item_double_click(
        &mut self,
        name: String,
        _full_path: String,
        is_dir: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if name == ".." {
            self.go_up_remote(cx);
        } else if is_dir {
            self.remote_current_path = join_remote_path(&self.remote_current_path, &name);
            self.push_remote_history(self.remote_current_path.clone());
            self.refresh_remote_dir(cx);
        }
        cx.notify();
    }

    pub(super) fn navigate_local_to(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.local_current_path = path;
        self.push_local_history(self.local_current_path.clone());
        self.refresh_local_dir(cx);
        cx.notify();
    }

    pub(super) fn navigate_remote_to(&mut self, path: String, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.remote_current_path = path;
        self.push_remote_history(self.remote_current_path.clone());
        self.refresh_remote_dir(cx);
        cx.notify();
    }

    pub(super) fn on_local_path_changed(&mut self, path: String, cx: &mut Context<Self>) {
        self.local_current_path = PathBuf::from(&path);
        self.push_local_history(self.local_current_path.clone());
        self.refresh_local_dir(cx);
        cx.notify();
    }

    pub(super) fn on_remote_path_changed(&mut self, path: String, cx: &mut Context<Self>) {
        self.remote_current_path = path;
        self.push_remote_history(self.remote_current_path.clone());
        self.refresh_remote_dir(cx);
        cx.notify();
    }

    pub(super) fn go_up_local(&mut self, cx: &mut Context<Self>) {
        if let Some(parent) = self
            .local_current_path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
        {
            self.local_current_path = parent.to_path_buf();
            self.push_local_history(self.local_current_path.clone());
            self.refresh_local_dir(cx);
            cx.notify();
        }
    }

    pub(super) fn go_up_remote(&mut self, cx: &mut Context<Self>) {
        if self.remote_current_path != "." && self.remote_current_path != "/" {
            if let Some(pos) = self.remote_current_path.rfind('/') {
                self.remote_current_path = self.remote_current_path[..pos].to_string();
                if self.remote_current_path.is_empty() {
                    self.remote_current_path = "/".to_string();
                }
            } else {
                self.remote_current_path = ".".to_string();
            }
            self.push_remote_history(self.remote_current_path.clone());
            self.refresh_remote_dir(cx);
            cx.notify();
        }
    }

    pub(super) fn push_local_history(&mut self, path: PathBuf) {
        if self.local_history_index + 1 < self.local_history.len() {
            self.local_history.truncate(self.local_history_index + 1);
        }
        if self.local_history.last() != Some(&path) {
            self.local_history.push(path);
            self.local_history_index = self.local_history.len() - 1;
        }
    }

    pub(super) fn push_remote_history(&mut self, path: String) {
        if self.remote_history_index + 1 < self.remote_history.len() {
            self.remote_history.truncate(self.remote_history_index + 1);
        }
        if self.remote_history.last() != Some(&path) {
            self.remote_history.push(path);
            self.remote_history_index = self.remote_history.len() - 1;
        }
    }

    pub(super) fn go_back_local(&mut self, cx: &mut Context<Self>) {
        if self.local_history_index > 0 {
            self.local_history_index -= 1;
            self.local_current_path = self.local_history[self.local_history_index].clone();
            self.refresh_local_dir(cx);
            cx.notify();
        }
    }

    pub(super) fn go_forward_local(&mut self, cx: &mut Context<Self>) {
        if self.local_history_index + 1 < self.local_history.len() {
            self.local_history_index += 1;
            self.local_current_path = self.local_history[self.local_history_index].clone();
            self.refresh_local_dir(cx);
            cx.notify();
        }
    }

    pub(super) fn go_back_remote(&mut self, cx: &mut Context<Self>) {
        if self.remote_history_index > 0 {
            self.remote_history_index -= 1;
            self.remote_current_path = self.remote_history[self.remote_history_index].clone();
            self.refresh_remote_dir(cx);
            cx.notify();
        }
    }

    pub(super) fn go_forward_remote(&mut self, cx: &mut Context<Self>) {
        if self.remote_history_index + 1 < self.remote_history.len() {
            self.remote_history_index += 1;
            self.remote_current_path = self.remote_history[self.remote_history_index].clone();
            self.refresh_remote_dir(cx);
            cx.notify();
        }
    }

    pub(super) fn can_go_back_local(&self) -> bool {
        self.local_history_index > 0
    }

    pub(super) fn can_go_forward_local(&self) -> bool {
        self.local_history_index + 1 < self.local_history.len()
    }

    pub(super) fn can_go_back_remote(&self) -> bool {
        self.remote_history_index > 0
    }

    pub(super) fn can_go_forward_remote(&self) -> bool {
        self.remote_history_index + 1 < self.remote_history.len()
    }

    pub(super) fn start_local_path_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.local_path_editing = true;
        let path = self.local_current_path.to_string_lossy().to_string();
        self.local_path_input.update(cx, |state, cx| {
            state.set_value(&path, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn start_remote_path_editing(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remote_path_editing = true;
        let remote_path = self.remote_current_path.clone();
        self.remote_path_input.update(cx, |state, cx| {
            state.set_value(&remote_path, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn confirm_local_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let new_path = self.local_path_input.read(cx).text().to_string();
        self.local_path_editing = false;
        if !new_path.is_empty() {
            let path = PathBuf::from(&new_path);
            if path.exists() && path.is_dir() {
                self.local_current_path = path;
                self.refresh_local_dir(cx);
            } else {
                let error_msg = format!(
                    "Error: ENOENT: no such file or directory, lstat '{}'",
                    new_path
                );
                window.open_dialog(cx, move |dialog, _, _| {
                    dialog.title("Error").child(error_msg.clone()).alert()
                });
            }
        }
        cx.notify();
    }

    pub(super) fn confirm_remote_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let new_path = self.remote_path_input.read(cx).text().to_string();
        self.remote_path_editing = false;
        if !new_path.is_empty() && new_path != self.remote_current_path {
            self.remote_current_path = new_path;
            self.push_remote_history(self.remote_current_path.clone());
            self.refresh_remote_dir_with_window(window, cx);
        }
        cx.notify();
    }

    pub(super) fn cancel_local_path_editing(&mut self, cx: &mut Context<Self>) {
        self.local_path_editing = false;
        cx.notify();
    }

    pub(super) fn cancel_remote_path_editing(&mut self, cx: &mut Context<Self>) {
        self.remote_path_editing = false;
        cx.notify();
    }
}
